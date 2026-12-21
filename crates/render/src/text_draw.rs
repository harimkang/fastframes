//! Drawing text and captions at one frame: picking the laid-out block,
//! placing it in the box, stagger and active-word transforms, and painting
//! shadow, background plates, stroke and fill into a cached leaf.

use std::cell::RefCell;

use fastframes_doc::{
    AnimValue, Overflow, Prop, Rgba, SAnim, SBackground, SFill, SKind, SNode, SShadow, SStroke,
    STextProps, StaggerUnit, Ticks, VAlign,
};
use fastframes_text::{ColorKind, FontId};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Shader, Stroke, Transform};

use crate::blur::{draw_shadow, spread, ShadowSpec};
use crate::cache::{draw_leaf, Fnv, FrameCache};
use crate::eval::{explicit_size, node_state, value_at, NodeState};
use crate::layout::{rect_bounds, TextBox};
use crate::paint::{color, shader, IRect, Target};
use crate::raster::rect_path;
use crate::stack::ChildBox;
use crate::text_prep::{node_runs, Block, TextEngine};
use crate::RenderError;

/// Largest gap or overlap, in pixels, between two decoration rectangles that are
/// still drawn as one.
const SEAM_EPS: f32 = 0.001;

/// One glyph ready to paint.
#[derive(Clone, Debug)]
struct GlyphDraw {
    font: FontId,
    id: u16,
    kind: ColorKind,
    /// Font units (y down) to box space.
    ts: Transform,
    /// The text color; the foreground of color glyphs.
    color: Rgba,
    /// The opacity of the glyph's stagger unit.
    opacity: f32,
    unit: u32,
    /// Font units per pixel of the glyph's font size, for stroke widths.
    units_per_px: f32,
    /// Start of the glyph's cluster in the text.
    byte: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecoKind {
    Highlight,
    Underline,
    Strike,
}

/// A highlight, underline or strikeout rectangle of a run of glyphs.
#[derive(Clone, Debug)]
struct Deco {
    kind: DecoKind,
    /// `[x0, y0, x1, y1]` in box space before `place`.
    rect: [f32; 4],
    /// The unit (and active-word) transform of its glyphs, in box space.
    place: Transform,
    color: Rgba,
    opacity: f32,
}

/// A text or captions node evaluated at one frame.
#[derive(Clone, Debug)]
pub(crate) struct TextFrame {
    block: Block,
    /// Top of the text block in box space.
    offset_y: f32,
    stroke: Option<SStroke>,
    shadow: Option<SShadow>,
    background: Option<SBackground>,
    glyphs: Vec<GlyphDraw>,
    decos: Vec<Deco>,
    /// The smallest size of a glyph with ink (whitespace does not count).
    ink_size: Option<f32>,
    /// Box-space bounds of the glyphs (stroke included), if any is visible.
    ink: Option<[f32; 4]>,
    /// Box-space plate rectangles and their corner radius.
    plates: Vec<[f32; 4]>,
    plate_radius: f32,
    /// The content exceeds the box (only in `visible` mode).
    overflow: bool,
    /// The block shown (0 for `text`, the cue for `captions`).
    index: usize,
    /// Why the text cannot be drawn at this frame: laid out again at an
    /// animated size, some of it has no font that can draw it.
    failure: Option<String>,
}

fn grow(b: [f32; 4], r: f32) -> [f32; 4] {
    [b[0] - r, b[1] - r, b[2] + r, b[3] + r]
}

fn union(a: Option<[f32; 4]>, b: [f32; 4]) -> Option<[f32; 4]> {
    Some(match a {
        Some(a) => [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ],
        None => b,
    })
}

fn num(anims: &[SAnim], prop: Prop, local: Ticks, v: f32) -> f32 {
    match value_at(anims, prop, local, AnimValue::Number(v)) {
        AnimValue::Number(n) if n.is_finite() => n,
        _ => v,
    }
}

/// `translate(t) . [center] rotate . scale [-center]`, like a node's own
/// transform.
fn about(center: [f32; 2], translate: [f32; 2], rotate: f32, scale: [f32; 2]) -> Transform {
    let (cx, cy) = (center[0], center[1]);
    Transform::from_translate(translate[0] + cx, translate[1] + cy)
        .pre_concat(rotation(rotate))
        .pre_scale(scale[0], scale[1])
        .pre_translate(-cx, -cy)
}

/// Clockwise rotation by `degrees`, exact at multiples of 90.
fn rotation(degrees: f32) -> Transform {
    let d = (degrees as f64) % 360.0;
    let d = if d < 0.0 { d + 360.0 } else { d };
    let (cos, sin) = match d {
        0.0 => (1.0, 0.0),
        90.0 => (0.0, 1.0),
        180.0 => (-1.0, 0.0),
        270.0 => (0.0, -1.0),
        _ => {
            let r = d.to_radians();
            (libm::cos(r) as f32, libm::sin(r) as f32)
        }
    };
    Transform::from_row(cos, sin, -sin, cos, 0.0, 0.0)
}

fn props_of(node: &SNode) -> Option<&STextProps> {
    match &node.kind {
        SKind::Text(t) => Some(&t.props),
        SKind::Captions(c) => Some(&c.props),
        _ => None,
    }
}

/// Evaluates a text or captions node at scene time `t` inside a parent of
/// `parent` size. A box side the node does not give is as long as the laid
/// out text. Inside a stack, `over` is the box the stack gives it. The frame
/// is `None` when nothing is shown (no active cue, or no prepared layout).
pub(crate) fn text_state(
    engine: &TextEngine,
    node: &SNode,
    t: Ticks,
    parent: [f32; 2],
    over: Option<&ChildBox>,
) -> (NodeState, Option<TextFrame>) {
    let s0 = node_state(node, t, parent, over, None);
    let width = over.and_then(|o| o.text_width);
    let Some(frame) = frame(engine, node, t, &s0, width) else {
        return (s0, None);
    };
    let l = &frame.block.layout;
    let s = if over.is_none() {
        node_state(node, t, parent, None, Some([l.width, l.height]))
    } else {
        s0
    };
    (s, Some(frame))
}

/// The index of the block shown at `local` (the cue of captions) and the
/// active word of a cue; `None` between cues.
fn shown(node: &SNode, local: Ticks) -> Option<(usize, Option<usize>)> {
    match &node.kind {
        SKind::Text(_) => Some((0, None)),
        SKind::Captions(c) => {
            let k = c
                .cues
                .iter()
                .position(|cue| cue.start <= local && local < cue.end)?;
            let cue = &c.cues[k];
            let word = cue
                .words
                .iter()
                .position(|w| w.start <= local && local < w.end);
            Some((k, word))
        }
        _ => None,
    }
}

/// The laid-out block a text or captions node shows at scene time `t`,
/// laid out in `width` (`None`: as wide as its widest line) and fitted to
/// `height` when given. `None` when nothing is shown.
pub(crate) fn text_block(
    engine: &TextEngine,
    node: &SNode,
    t: Ticks,
    width: Option<f32>,
    height: Option<f32>,
    size: Option<f32>,
) -> Option<Block> {
    laid_block(engine, node, t, width, height, size).map(|(b, _)| b)
}

/// [`text_block`], and why it is empty when the text cannot be laid out at
/// this frame's size (then the block is empty). `size` replaces the font
/// size the node has at `t` (checks lay text out at its wiggle's peak).
fn laid_block(
    engine: &TextEngine,
    node: &SNode,
    t: Ticks,
    width: Option<f32>,
    height: Option<f32>,
    size: Option<f32>,
) -> Option<(Block, Option<String>)> {
    let props = props_of(node)?;
    let prepared = engine.prepared(&node.id)?;
    let local = Ticks(t.0 - node.start.0);
    let (index, _) = shown(node, local)?;
    if !prepared.dynamic && size.is_none() {
        if width == prepared.width {
            return Some((prepared.blocks.get(index)?.clone(), None));
        }
        // Text a stack stretches, measured at its natural width.
        if let (None, Some(b)) = (width, &prepared.natural) {
            return Some((b.clone(), None));
        }
    }
    let size = size.unwrap_or_else(|| num(&node.common.anims, Prop::Size, local, props.size));
    let pieces = node_runs(node, &prepared.fonts);
    let (_, runs) = pieces.get(index)?;
    Some(
        match engine.relayout(&node.id, index, runs, props, size, width, height) {
            Ok(b) => {
                // A color glyph refused at this size that preparing drew:
                // drawing it with another font would change the text's look
                // on some frames only, so the frame fails instead.
                let before = |c: char| {
                    prepared.blocks.get(index).is_some_and(|p| {
                        p.layout.warnings.iter().any(
                            |w| matches!(w, fastframes_text::TextWarning::ColorFallback { ch, .. } if *ch == c),
                        )
                    })
                };
                let switched: Vec<(char, fastframes_text::ColorProblem)> = b
                    .layout
                    .warnings
                    .iter()
                    .filter_map(|w| match w {
                        fastframes_text::TextWarning::ColorFallback { ch, problem, .. }
                            if !before(*ch) =>
                        {
                            Some((*ch, *problem))
                        }
                        _ => None,
                    })
                    .collect();
                let failure = (!switched.is_empty()).then(|| {
                    format!(
                        "at {} px, {}",
                        crate::text_prep::size_px(size),
                        crate::text_prep::switch_reason(&switched)
                    )
                });
                (b, failure)
            }
            Err(e) => (
                Block {
                    layout: std::sync::Arc::new(fastframes_text::TextLayout {
                        width: 0.0,
                        height: 0.0,
                        lines: Vec::new(),
                        glyphs: Vec::new(),
                        words: 0,
                        chars: 0,
                        warnings: Vec::new(),
                    }),
                    size,
                    key: 0,
                },
                Some(format!(
                    "at {} px, {}",
                    crate::text_prep::size_px(size),
                    crate::text_prep::missing_reason(&e)
                )),
            ),
        },
    )
}

/// The width text is laid out in at `t`: the stack's when it stretches the
/// text, else the node's own `box.w`, else none.
pub(crate) fn layout_width(node: &SNode, t: Ticks, stretched: Option<f32>) -> Option<f32> {
    stretched.or(explicit_size(node, t)[0])
}

fn frame(
    engine: &TextEngine,
    node: &SNode,
    t: Ticks,
    s: &NodeState,
    stretched: Option<f32>,
) -> Option<TextFrame> {
    let props = props_of(node)?;
    let prepared = engine.prepared(&node.id)?;
    let local = Ticks(t.0 - node.start.0);

    // The block shown now, and the active word of a cue.
    let (index, active_word) = shown(node, local)?;
    let height = explicit_size(node, t)[1];
    let (block, failure) = laid_block(
        engine,
        node,
        t,
        layout_width(node, t, stretched),
        height,
        None,
    )?;
    let l = &block.layout;
    // Per run: color, whether it follows the node fill, decorations, and the
    // primary font.
    struct RunLook {
        fill: Rgba,
        inherits: bool,
        underline: bool,
        strike: bool,
        highlight: Option<Rgba>,
        font: FontId,
    }
    let looks: Vec<RunLook> = match &node.kind {
        SKind::Text(tx) => tx
            .spans
            .iter()
            .zip(&prepared.fonts)
            .map(|(sp, f)| RunLook {
                fill: sp.fill,
                inherits: sp.inherits_fill,
                underline: sp.underline,
                strike: sp.strike,
                highlight: sp.highlight,
                font: f[0],
            })
            .collect(),
        _ => vec![RunLook {
            fill: props.fill,
            inherits: true,
            underline: props.underline,
            strike: props.strike,
            highlight: props.highlight,
            font: prepared.fonts[0][0],
        }],
    };

    let box_h = if s.auto_h { l.height } else { s.h };
    let offset_y = match props.valign {
        VAlign::Top => 0.0,
        VAlign::Middle => (box_h - l.height) / 2.0,
        VAlign::Bottom => box_h - l.height,
    };
    let fill = match &s.fill {
        Some(SFill::Solid(c)) => *c,
        _ => props.fill,
    };
    let (active_fill, active_scale) = match &node.kind {
        SKind::Captions(c) => match (c.active, active_word) {
            (Some(a), Some(_)) => (a.fill.unwrap_or(fill), a.scale.unwrap_or(1.0)),
            _ => (fill, 1.0),
        },
        _ => (fill, 1.0),
    };
    let stagger = match &node.kind {
        SKind::Text(tx) => tx.stagger.as_ref(),
        _ => None,
    };

    // Glyphs in box space before unit transforms, with their ink boxes.
    let mut line_of = vec![0u32; l.glyphs.len()];
    for (li, line) in l.lines.iter().enumerate() {
        for gi in line.glyphs.clone() {
            if let Some(slot) = line_of.get_mut(gi as usize) {
                *slot = li as u32;
            }
        }
    }
    struct Base {
        font: FontId,
        id: u16,
        kind: ColorKind,
        run: usize,
        ts: Transform,
        ink: Option<[f32; 4]>,
        unit: u32,
        word: u32,
        byte: u32,
        units_per_px: f32,
        /// Pixels per font unit.
        k: f32,
    }
    let mut bases = Vec::with_capacity(l.glyphs.len());
    for (gi, g) in l.glyphs.iter().enumerate() {
        let upem = engine.units_per_em(g.font);
        let k = g.size / upem;
        let ts = Transform::from_row(k, 0.0, 0.0, k, g.x, g.y + offset_y);
        let ink = engine
            .glyph_bounds(g.font, g.id, g.color)
            .map(|b| rect_bounds(&ts, b[0], b[1], b[2] - b[0], b[3] - b[1]));
        let unit = match stagger.map(|st| st.unit) {
            Some(StaggerUnit::Char) => g.char_index,
            Some(StaggerUnit::Word) => g.word_index,
            Some(StaggerUnit::Line) => line_of[gi],
            None => 0,
        };
        bases.push(Base {
            font: g.font,
            id: g.id,
            kind: g.color,
            run: (g.run as usize).min(looks.len().saturating_sub(1)),
            ts,
            ink,
            unit,
            word: g.word_index,
            byte: g.byte,
            units_per_px: if k > 0.0 { 1.0 / k } else { 0.0 },
            k,
        });
    }

    // Per-unit transforms and opacities.
    let units = bases.iter().map(|b| b.unit + 1).max().unwrap_or(0) as usize;
    let mut unit_ts = vec![Transform::identity(); units];
    let mut unit_op = vec![1.0f32; units];
    if let Some(st) = stagger {
        let mut boxes: Vec<Option<[f32; 4]>> = vec![None; units];
        for b in &bases {
            if let Some(ink) = b.ink {
                boxes[b.unit as usize] = union(boxes[b.unit as usize], ink);
            }
        }
        for (i, bx) in boxes.iter().enumerate() {
            let lt = Ticks(local.0.saturating_sub((i as i64).saturating_mul(st.each.0)));
            let a = &st.anims;
            unit_op[i] = num(a, Prop::Opacity, lt, 1.0).clamp(0.0, 1.0);
            let sc = num(a, Prop::TransformScale, lt, 1.0);
            let scale = [
                num(a, Prop::TransformScaleX, lt, sc),
                num(a, Prop::TransformScaleY, lt, sc),
            ];
            let translate = [
                num(a, Prop::TransformTranslateX, lt, 0.0),
                num(a, Prop::TransformTranslateY, lt, 0.0),
            ];
            let rotate = num(a, Prop::TransformRotate, lt, 0.0);
            let c = bx.map_or([0.0, 0.0], |b| [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]);
            unit_ts[i] = about(c, translate, rotate, scale);
        }
    }
    let active_ts = match active_word {
        Some(k) if active_scale != 1.0 => {
            let bx = bases
                .iter()
                .filter(|b| b.word as usize == k)
                .filter_map(|b| b.ink)
                .fold(None, union);
            bx.map(|b| {
                about(
                    [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0],
                    [0.0, 0.0],
                    0.0,
                    [active_scale, active_scale],
                )
            })
        }
        _ => None,
    };

    // `stroke.width` and `stroke.color` may be animated.
    let stroke = s
        .stroke
        .clone()
        .filter(|st| st.width > 0.0 && st.color[3] > 0);
    // How far the stroke reaches past the outline (miters reach furthest).
    let reach = stroke.as_ref().map_or(0.0, crate::stroke::reach);
    let mut glyphs = Vec::with_capacity(bases.len());
    let mut ink: Option<[f32; 4]> = None;
    let color_of = |b: &Base, is_active: bool| {
        let look = &looks[b.run];
        if is_active {
            active_fill
        } else if look.inherits {
            fill
        } else {
            look.fill
        }
    };
    let places: Vec<Transform> = bases
        .iter()
        .map(|b| {
            let mut ts = unit_ts[b.unit as usize];
            if active_word.is_some_and(|k| b.word as usize == k) {
                if let Some(a) = active_ts {
                    ts = ts.pre_concat(a);
                }
            }
            ts
        })
        .collect();
    for (b, place) in bases.iter().zip(&places) {
        let is_active = active_word.is_some_and(|k| b.word as usize == k);
        let opacity = unit_op[b.unit as usize];
        let ts = place.pre_concat(b.ts);
        let scale_ok = ts.sx * ts.sy - ts.kx * ts.ky != 0.0;
        if opacity <= 0.0 || !scale_ok || !crate::layout::is_finite(&ts) {
            continue;
        }
        let Some(pb) = engine.glyph_bounds(b.font, b.id, b.kind) else {
            continue;
        };
        // Color glyphs are not stroked.
        let reach = if b.kind == ColorKind::Outline {
            reach
        } else {
            0.0
        };
        let g = grow(
            rect_bounds(&ts, pb[0], pb[1], pb[2] - pb[0], pb[3] - pb[1]),
            // A stroke scales with the unit transform; bound it generously.
            reach
                * ts.sx
                    .abs()
                    .max(ts.sy.abs())
                    .max(ts.kx.abs())
                    .max(ts.ky.abs())
                / b.k.max(f32::MIN_POSITIVE),
        );
        ink = union(ink, g);
        glyphs.push(GlyphDraw {
            font: b.font,
            id: b.id,
            kind: b.kind,
            ts,
            color: color_of(b, is_active),
            opacity,
            unit: b.unit,
            units_per_px: b.units_per_px,
            byte: b.byte,
        });
    }

    // Highlights, underlines and strikeouts: per line, one rectangle per
    // cluster from its left edge to the next cluster on its right when that is
    // of the same run (or its own right edge), merged while the clusters share a
    // transform and opacity. Lines are in visual order, so a run that a direction
    // change splits gets one rectangle per piece. A cluster's edges are those of
    // its glyphs: a mark or dot may come before its base.
    let mut decos: Vec<Deco> = Vec::new();
    for line in &l.lines {
        let line_start = decos.len();
        let line_end = line.x + line.width;
        let range = line.glyphs.start as usize..(line.glyphs.end as usize).min(bases.len());
        let cluster_end = |from: usize| {
            let mut end = from + 1;
            while end < range.end && l.glyphs[end].byte == l.glyphs[from].byte {
                end += 1;
            }
            end
        };
        let left_of = |from: usize, end: usize| {
            l.glyphs[from..end]
                .iter()
                .map(|g| g.x)
                .fold(f32::INFINITY, f32::min)
        };
        let mut gi = range.start;
        while gi < range.end {
            let b = &bases[gi];
            let g = &l.glyphs[gi];
            // The cluster: glyphs sharing this source byte.
            let end = cluster_end(gi);
            let next_same_run = end < range.end && bases[end].run == b.run;
            // Trailing whitespace of a right-to-left line sits before `line.x`.
            let x0 = left_of(gi, end).max(line.x);
            let x1 = if next_same_run {
                left_of(end, cluster_end(end))
            } else {
                l.glyphs[gi..end]
                    .iter()
                    .map(|g| g.x + g.advance)
                    .fold(f32::NEG_INFINITY, f32::max)
            }
            .min(line_end);
            let look = &looks[b.run];
            let opacity = unit_op[b.unit as usize];
            if x1 > x0
                && opacity > 0.0
                && (look.underline || look.strike || look.highlight.is_some())
            {
                let is_active = active_word.is_some_and(|k| b.word as usize == k);
                let color = color_of(b, is_active);
                let place = places[gi];
                let k = g.size / engine.units_per_em(look.font);
                let baseline = line.baseline + offset_y;
                let mut push = |kind: DecoKind, y0: f32, y1: f32, color: Rgba| {
                    // The latest rectangle of this kind on the line: one that
                    // ends where this one starts (within rounding) grows, so a
                    // decoration over a visual segment is one rectangle without
                    // seams.
                    if let Some(prev) = decos[line_start..]
                        .iter_mut()
                        .rev()
                        .find(|d| d.kind == kind)
                    {
                        if prev.color == color
                            && prev.opacity == opacity
                            && prev.place == place
                            && (prev.rect[2] - x0).abs() <= SEAM_EPS
                            && prev.rect[1] == y0
                            && prev.rect[3] == y1
                        {
                            prev.rect[2] = prev.rect[2].max(x1);
                            return;
                        }
                    }
                    decos.push(Deco {
                        kind,
                        rect: [x0, y0, x1, y1],
                        place,
                        color,
                        opacity,
                    });
                };
                if let Some(hl) = look.highlight {
                    let m = engine.db.metrics(look.font);
                    push(
                        DecoKind::Highlight,
                        baseline - m.ascender as f32 * k,
                        baseline - m.descender as f32 * k,
                        hl,
                    );
                }
                let d = engine.db.decoration_metrics(look.font);
                if look.underline {
                    let y0 = baseline - d.underline_position * k;
                    push(
                        DecoKind::Underline,
                        y0,
                        y0 + d.underline_thickness * k,
                        color,
                    );
                }
                if look.strike {
                    let y0 = baseline - d.strike_position * k;
                    push(DecoKind::Strike, y0, y0 + d.strike_thickness * k, color);
                }
            }
            gi = end;
        }
    }
    decos.retain(|d| crate::layout::is_finite(&d.place) && d.rect.iter().all(|v| v.is_finite()));
    for d in &decos {
        let r = d.rect;
        ink = union(
            ink,
            rect_bounds(&d.place, r[0], r[1], r[2] - r[0], r[3] - r[1]),
        );
    }

    let ink_size = l
        .glyphs
        .iter()
        .zip(&bases)
        .filter(|(_, b)| b.ink.is_some())
        .map(|(g, _)| g.size)
        .reduce(f32::min);

    // Background plates.
    let mut plates = Vec::new();
    let mut plate_radius = 0.0;
    let background = props.background.clone();
    if let Some(bg) = &background {
        plate_radius = bg.radius;
        let p = bg.padding;
        let lines: Vec<_> = l.lines.iter().filter(|ln| ln.width > 0.0).collect();
        match bg.mode {
            fastframes_doc::BackgroundMode::Line => {
                for ln in &lines {
                    let y = offset_y + ln.top;
                    plates.push([ln.x - p, y - p, ln.x + ln.width + p, y + ln.height + p]);
                }
            }
            fastframes_doc::BackgroundMode::Block => {
                if let (Some(first), Some(last)) = (lines.first(), lines.last()) {
                    let x0 = lines.iter().fold(f32::INFINITY, |m, ln| m.min(ln.x));
                    let x1 = lines
                        .iter()
                        .fold(f32::NEG_INFINITY, |m, ln| m.max(ln.x + ln.width));
                    plates.push([
                        x0 - p,
                        offset_y + first.top - p,
                        x1 + p,
                        offset_y + last.top + last.height + p,
                    ]);
                }
            }
        }
    }

    let overflow = props.overflow == Overflow::Visible
        && (l.lines.iter().any(|ln| ln.width > s.w + 0.01) || (!s.auto_h && l.height > s.h + 0.01));
    Some(TextFrame {
        block,
        offset_y,
        stroke,
        shadow: s.shadow.filter(|sh| sh.color[3] > 0),
        background,
        glyphs,
        decos,
        ink_size,
        ink,
        plates,
        plate_radius,
        overflow,
        index,
        failure,
    })
}

fn shadow_sigma(sh: &SShadow, m: &Transform) -> f32 {
    let det = (m.sx * m.sy - m.kx * m.ky).abs();
    sh.blur / 2.0 * det.sqrt()
}

impl TextFrame {
    fn plate_bounds(&self) -> Option<[f32; 4]> {
        self.plates.iter().fold(None, |a, p| union(a, *p))
    }

    /// Canvas-space bounds of everything drawn under `m`.
    pub fn bounds(&self, m: &Transform) -> Option<[f32; 4]> {
        let own = match (self.ink, self.plate_bounds()) {
            (Some(i), p) => union(p, i),
            (None, p) => p,
        }?;
        let mut b = grow(
            rect_bounds(m, own[0], own[1], own[2] - own[0], own[3] - own[1]),
            1.0,
        );
        if let (Some(sh), Some(ink)) = (&self.shadow, self.ink) {
            let o = rect_bounds(
                m,
                ink[0] + sh.dx,
                ink[1] + sh.dy,
                ink[2] - ink[0],
                ink[3] - ink[1],
            );
            b = union(Some(b), grow(o, spread(shadow_sigma(sh, m)) + 1.0))?;
        }
        Some(b)
    }

    /// Box-space rectangle of the laid-out text block.
    fn content_box(&self) -> [f32; 4] {
        let l = &self.block.layout;
        let x0 = l.lines.iter().fold(f32::INFINITY, |m, ln| m.min(ln.x));
        let x1 = l
            .lines
            .iter()
            .fold(f32::NEG_INFINITY, |m, ln| m.max(ln.x + ln.width));
        let (x0, x1) = if x0 <= x1 { (x0, x1) } else { (0.0, 0.0) };
        [x0, self.offset_y, x1, self.offset_y + l.height]
    }

    /// Layout facts for inspection tools.
    pub fn text_box(&self, m: &Transform) -> TextBox {
        let c = self.content_box();
        TextBox {
            lines: self.block.layout.lines.len() as u32,
            size: self.block.size,
            // The smallest run with visible glyphs decides.
            rendered_size: self.ink_size.unwrap_or(self.block.size)
                * (m.sx * m.sy - m.kx * m.ky).abs().sqrt(),
            content: rect_bounds(m, c[0], c[1], c[2] - c[0], c[3] - c[1]),
            plate: self
                .plate_bounds()
                .map(|p| rect_bounds(m, p[0], p[1], p[2] - p[0], p[3] - p[1])),
            overflow: self.overflow,
        }
    }

    /// Draws the text of `node` placed by the canvas transform `m` into
    /// `target` with `opacity`, through the leaf cache. Text that cannot be
    /// drawn at this frame (see [`TextFrame::check_colors`]) is an error.
    pub fn draw(
        &self,
        engine: &TextEngine,
        node: &SNode,
        cache: &RefCell<FrameCache>,
        target: &mut Target,
        m: Transform,
        opacity: f32,
    ) -> Result<(), RenderError> {
        let problem = match &self.failure {
            Some(f) => Some(f.clone()),
            None => self.check_colors(engine, node, &m, target.rect()).err(),
        };
        if let Some(what) = problem {
            return Err(RenderError::MissingGlyph {
                id: node.id.clone(),
                what,
            });
        }
        #[cfg(test)]
        if engine.dry.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        draw_leaf(
            cache,
            target,
            m,
            opacity,
            |mf| self.bounds(mf),
            |h| self.key(h),
            |leaf, mf| self.paint_leaf(engine, leaf, mf),
        );
        Ok(())
    }

    /// Checks the color glyphs drawn under `m` into a target covering `t`
    /// (canvas pixels) against the budgets of [`crate::color_glyph`]: each
    /// raster on its own, and all distinct rasters together (a raster is
    /// reused for the same glyph, color and transform up to whole pixels, as
    /// drawing does). The text's own size is checked while preparing; this
    /// catches what scaling (the node's, its parents', stagger units', the
    /// active word's) adds.
    fn check_colors(
        &self,
        engine: &TextEngine,
        node: &SNode,
        m: &Transform,
        t: IRect,
    ) -> Result<(), String> {
        use crate::color_glyph::{flip, raster_extent, Anchors, GUARD_SLACK, RASTER_BYTES};
        let mut seen: Anchors<()> = Anchors::default();
        let mut kept = 0.0;
        let mut total = 0.0;
        let canvas = engine.canvas();
        let target = (t.w as f64, t.h as f64);
        // The largest pixels per em the node's reach allows its text (of a
        // single size).
        #[cfg(test)]
        fn reach_px(engine: &TextEngine, node: &SNode) -> f32 {
            let r = engine.reach(&node.id);
            props_of(node).map_or(f32::MAX, |p| p.size * r.grow.max(1.0) * r.norm)
        }
        for g in self.glyphs.iter().filter(|g| g.kind != ColorKind::Outline) {
            let dev = m.pre_concat(g.ts);
            let Some(b) = engine.glyph_bounds(g.font, g.id, g.kind) else {
                continue;
            };
            let r = rect_bounds(&dev, b[0], b[1], b[2] - b[0], b[3] - b[1]);
            if !r.iter().all(|v| v.is_finite()) {
                continue;
            }
            let full = [
                r[0].floor() - 1.0,
                r[1].floor() - 1.0,
                r[2].ceil() + 1.0,
                r[3].ceil() + 1.0,
            ];
            let (tx0, ty0) = (t.x as f32, t.y as f32);
            let (tx1, ty1) = (tx0 + t.w as f32, ty0 + t.h as f32);
            if full[2].min(tx1) <= full[0].max(tx0) || full[3].min(ty1) <= full[1].max(ty0) {
                continue;
            }
            // As drawing does: a glyph no larger than the canvas is drawn
            // whole and reused; a larger one where the target shows it.
            let whole = ((full[2] - full[0]) as f64) <= canvas.0
                && ((full[3] - full[1]) as f64) <= canvas.1;
            let (w, h) = raster_extent(
                (r[2] - r[0]) as f64,
                (r[3] - r[1]) as f64,
                if whole { canvas } else { target },
            );
            // A copy drawing reuses a raster of: the same glyph and transform
            // a whole number of pixels away.
            let key = crate::color_glyph::AnchorKey::new(g.font, g.id, g.kind, g.color, &dev);
            if whole && seen.find(&key, dev.tx, dev.ty).is_some() {
                continue;
            }
            // A bitmap that does not decode is never left out of a frame.
            if let ColorKind::Bitmap { strike_ppem } = g.kind {
                if engine.bitmap(g.font, g.id, strike_ppem).is_none() {
                    return Err(format!(
                        "the color glyph for {} has a damaged image",
                        self.describe_char(engine, node, g.byte)
                    ));
                }
            }
            let info = engine.color_info(g.font, g.id, g.kind);
            let e = info.estimate(&dev.pre_concat(flip()), w, h);
            if info.refused
                || e.cost > crate::color_glyph::GLYPH_BUDGET * GUARD_SLACK
                || e.bytes > crate::color_glyph::MAX_GLYPH_BYTES
            {
                // Device pixels per em.
                let scale = (dev.sx * dev.sy - dev.kx * dev.ky).abs().sqrt();
                let px = crate::text_prep::size_px(scale * engine.units_per_em(g.font));
                return Err(format!(
                    "the color glyph for {} is too complex to draw at {px} px",
                    self.describe_char(engine, node, g.byte)
                ));
            }
            #[cfg(test)]
            engine.note_scale(&node.id, reach_px(engine, node), &dev, g.font);
            // Drawing keeps rasters for reuse up to a byte budget.
            if whole && kept + 4.0 * w * h <= RASTER_BYTES as f64 {
                kept += 4.0 * w * h;
                seen.insert(key, dev.tx, dev.ty, ());
            }
            total += e.cost;
        }
        if self.shadow.is_some() {
            total *= 2.0;
        }
        if total > crate::color_glyph::NODE_BUDGET * GUARD_SLACK {
            return Err(
                "its color glyphs are too complex to draw together at this size and scale"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// The character at `byte` of the text this frame shows, described.
    fn describe_char(&self, engine: &TextEngine, node: &SNode, byte: u32) -> String {
        let c = engine.prepared(&node.id).and_then(|p| {
            let pieces = node_runs(node, &p.fonts);
            let (_, runs) = pieces.get(self.index)?;
            let text: String = runs.iter().map(|r| r.text).collect();
            text.get(byte as usize..)?.chars().next()
        });
        match c {
            Some(c) => format!("'{c}' U+{:04X}", c as u32),
            None => "a character".to_string(),
        }
    }

    fn key(&self, h: &mut Fnv) {
        h.str("text");
        h.u128(self.block.key);
        h.f32(self.offset_y);
        h.debug(&self.stroke);
        h.debug(&self.shadow);
        h.debug(&self.background);
        for g in &self.glyphs {
            h.u32(g.font.0);
            h.u32(g.id as u32);
            h.debug(&g.kind);
            h.transform(&g.ts);
            h.bytes(&g.color);
            h.f32(g.opacity);
            h.u32(g.unit);
        }
        h.u32(self.decos.len() as u32);
        for d in &self.decos {
            h.u8(d.kind as u8);
            for v in d.rect {
                h.f32(v);
            }
            h.transform(&d.place);
            h.bytes(&d.color);
            h.f32(d.opacity);
        }
    }

    /// Shadow, plates, stroke and fill, in that order, into the leaf.
    fn paint_leaf(&self, engine: &TextEngine, leaf: &mut Target, mf: Transform) {
        if let (Some(sh), Some(ink)) = (&self.shadow, self.ink) {
            let offset = Transform::from_translate(sh.dx, sh.dy);
            let spec = ShadowSpec {
                bounds: grow(
                    rect_bounds(
                        &mf.pre_concat(offset),
                        ink[0],
                        ink[1],
                        ink[2] - ink[0],
                        ink[3] - ink[1],
                    ),
                    1.0,
                ),
                sigma: shadow_sigma(sh, &mf),
                color: sh.color,
                opacity: 1.0,
                mask: None,
            };
            draw_shadow(leaf, &spec, |pm, to_buf| {
                let ts = to_buf.pre_concat(mf).pre_concat(offset);
                self.paint_decos(pm, ts, DecoKind::Underline);
                self.paint_glyphs(engine, pm, ts);
                self.paint_decos(pm, ts, DecoKind::Strike);
            });
        }
        let ts = leaf.local(mf);
        self.paint_plates(&mut leaf.pixmap, ts);
        self.paint_decos(&mut leaf.pixmap, ts, DecoKind::Highlight);
        self.paint_decos(&mut leaf.pixmap, ts, DecoKind::Underline);
        self.paint_glyphs(engine, &mut leaf.pixmap, ts);
        self.paint_decos(&mut leaf.pixmap, ts, DecoKind::Strike);
    }

    fn paint_decos(&self, pm: &mut Pixmap, ts: Transform, kind: DecoKind) {
        for d in self.decos.iter().filter(|d| d.kind == kind) {
            let r = d.rect;
            let Some(rect) = tiny_skia::Rect::from_ltrb(r[0], r[1], r[2], r[3]) else {
                continue;
            };
            let paint = Paint {
                shader: Shader::SolidColor(color(d.color, d.opacity)),
                anti_alias: true,
                ..Paint::default()
            };
            pm.fill_rect(rect, &paint, ts.pre_concat(d.place), None);
        }
    }

    fn paint_plates(&self, pm: &mut Pixmap, ts: Transform) {
        let (Some(bg), Some(all)) = (&self.background, self.plate_bounds()) else {
            return;
        };
        let mut pb = PathBuilder::new();
        for p in &self.plates {
            let r = self.plate_radius;
            if let Some(path) = rect_path(p[0] - all[0], p[1] - all[1], p[2] - p[0], p[3] - p[1], r)
            {
                pb.push_path(&path);
            }
        }
        let Some(path) = pb.finish() else {
            return;
        };
        let Some(sh) = shader(&bg.fill, all[2] - all[0], all[3] - all[1]) else {
            return;
        };
        let paint = Paint {
            shader: sh,
            anti_alias: true,
            ..Paint::default()
        };
        pm.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            ts.pre_translate(all[0], all[1]),
            None,
        );
    }

    /// Strokes then fills the glyphs. Units fading in or out are drawn into
    /// their own layer when stroked, so the stroke does not show through the
    /// translucent fill.
    fn paint_glyphs(&self, engine: &TextEngine, pm: &mut Pixmap, ts: Transform) {
        let rasters = &mut crate::color_glyph::Rasters::default();
        let opaque = |g: &&GlyphDraw| g.opacity >= 1.0;
        if let Some(st) = &self.stroke {
            for g in self.glyphs.iter().filter(opaque) {
                self.stroke_glyph(engine, pm, ts, g, st, 1.0);
            }
        }
        for g in self.glyphs.iter().filter(opaque) {
            fill_glyph(engine, pm, ts, g, g.opacity, rasters);
        }
        let faded: Vec<&GlyphDraw> = self.glyphs.iter().filter(|g| g.opacity < 1.0).collect();
        if faded.is_empty() {
            return;
        }
        let Some(st) = &self.stroke else {
            for g in faded {
                fill_glyph(engine, pm, ts, g, g.opacity, rasters);
            }
            return;
        };
        let Some(mut layer) = Pixmap::new(pm.width(), pm.height()) else {
            return;
        };
        let mut i = 0;
        while i < faded.len() {
            let unit = faded[i].unit;
            let opacity = faded[i].opacity;
            let mut j = i;
            while j < faded.len() && faded[j].unit == unit {
                j += 1;
            }
            layer.fill(tiny_skia::Color::TRANSPARENT);
            for g in &faded[i..j] {
                self.stroke_glyph(engine, &mut layer, ts, g, st, 1.0);
            }
            for g in &faded[i..j] {
                fill_glyph(engine, &mut layer, ts, g, 1.0, rasters);
            }
            let paint = PixmapPaint {
                opacity,
                ..PixmapPaint::default()
            };
            pm.draw_pixmap(0, 0, layer.as_ref(), &paint, Transform::identity(), None);
            i = j;
        }
    }

    fn stroke_glyph(
        &self,
        engine: &TextEngine,
        pm: &mut Pixmap,
        ts: Transform,
        g: &GlyphDraw,
        st: &SStroke,
        opacity: f32,
    ) {
        if g.kind != ColorKind::Outline {
            return;
        }
        let Some(path) = engine.glyph(g.font, g.id) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(color(st.color, opacity));
        let stroke = Stroke {
            width: st.width * g.units_per_px,
            line_join: crate::stroke::line_join(st.join),
            line_cap: crate::stroke::line_cap(st.cap),
            miter_limit: crate::stroke::MITER_LIMIT,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, ts.pre_concat(g.ts), None);
    }
}

fn fill_glyph(
    engine: &TextEngine,
    pm: &mut Pixmap,
    ts: Transform,
    g: &GlyphDraw,
    opacity: f32,
    rasters: &mut crate::color_glyph::Rasters,
) {
    if g.kind != ColorKind::Outline {
        crate::color_glyph::draw(
            engine,
            pm,
            g.font,
            g.id,
            g.kind,
            ts.pre_concat(g.ts),
            g.color,
            opacity,
            rasters,
        );
        return;
    }
    let Some(path) = engine.glyph(g.font, g.id) else {
        return;
    };
    let paint = Paint {
        shader: Shader::SolidColor(color(g.color, opacity)),
        anti_alias: true,
        ..Paint::default()
    };
    pm.fill_path(&path, &paint, FillRule::Winding, ts.pre_concat(g.ts), None);
}
