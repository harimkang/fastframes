//! Drawing text and captions at one frame: picking the laid-out block,
//! placing it in the box, stagger and active-word transforms, and painting
//! shadow, background plates, stroke and fill into a cached leaf.

use std::cell::RefCell;

use fastframes_doc::{
    AnimValue, Overflow, Prop, Rgba, SAnim, SBackground, SFill, SKind, SNode, SShadow, SStroke,
    STextProps, StaggerUnit, Ticks, VAlign,
};
use fastframes_text::FontId;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Shader, Stroke, Transform};

use crate::blur::{draw_shadow, spread, ShadowSpec};
use crate::cache::{draw_leaf, Fnv, FrameCache};
use crate::eval::{node_state, value_at, NodeState};
use crate::layout::{rect_bounds, TextBox};
use crate::paint::{color, shader, Target};
use crate::raster::rect_path;
use crate::text_prep::{Block, TextEngine};

/// One glyph ready to paint.
#[derive(Clone, Debug)]
struct GlyphDraw {
    font: FontId,
    id: u16,
    /// Font units (y down) to box space.
    ts: Transform,
    color: Rgba,
    /// The opacity of the glyph's stagger unit.
    opacity: f32,
    unit: u32,
    /// Font units per pixel of the glyph's font size, for stroke widths.
    units_per_px: f32,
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
    /// Box-space bounds of the glyphs (stroke included), if any is visible.
    ink: Option<[f32; 4]>,
    /// Box-space plate rectangles and their corner radius.
    plates: Vec<[f32; 4]>,
    plate_radius: f32,
    /// The content exceeds the box (only in `visible` mode).
    overflow: bool,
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
/// `parent` size. The state's height is the text block's height when the box
/// has none. The frame is `None` when nothing is shown (no active cue, or no
/// prepared layout).
pub(crate) fn text_state(
    engine: &TextEngine,
    node: &SNode,
    t: Ticks,
    parent: [f32; 2],
) -> (NodeState, Option<TextFrame>) {
    let s0 = node_state(node, t, parent, None);
    let Some(frame) = frame(engine, node, t, &s0) else {
        return (s0, None);
    };
    let s = if s0.auto_h {
        node_state(node, t, parent, Some(frame.block.layout.height))
    } else {
        s0
    };
    (s, Some(frame))
}

fn frame(engine: &TextEngine, node: &SNode, t: Ticks, s: &NodeState) -> Option<TextFrame> {
    let props = props_of(node)?;
    let prepared = engine.prepared(&node.id)?;
    let local = Ticks(t.0 - node.start.0);
    let anims = &node.common.anims;

    // The block shown now, and the active word of a cue.
    let (text, index, active_word) = match &node.kind {
        SKind::Text(tx) => (tx.text.as_str(), 0, None),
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
            (cue.text.as_str(), k, word)
        }
        _ => return None,
    };
    let block = if prepared.dynamic {
        let size = num(anims, Prop::Size, local, props.size);
        let h = if s.auto_h { None } else { Some(s.h) };
        engine.relayout(text, props, &prepared.fonts, size, s.w, h)?
    } else {
        prepared.blocks.get(index)?.clone()
    };
    let l = &block.layout;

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
        ts: Transform,
        ink: Option<[f32; 4]>,
        unit: u32,
        word: u32,
        units_per_px: f32,
    }
    let mut bases = Vec::with_capacity(l.glyphs.len());
    for (gi, g) in l.glyphs.iter().enumerate() {
        let upem = engine.units_per_em(g.font);
        let k = block.size / upem;
        let ts = Transform::from_row(k, 0.0, 0.0, k, g.x, g.y + offset_y);
        let ink = engine.glyph(g.font, g.id).map(|p| {
            let b = p.bounds();
            rect_bounds(&ts, b.left(), b.top(), b.width(), b.height())
        });
        let unit = match stagger.map(|st| st.unit) {
            Some(StaggerUnit::Char) => g.char_index,
            Some(StaggerUnit::Word) => g.word_index,
            Some(StaggerUnit::Line) => line_of[gi],
            None => 0,
        };
        bases.push(Base {
            font: g.font,
            id: g.id,
            ts,
            ink,
            unit,
            word: g.word_index,
            units_per_px: if k > 0.0 { 1.0 / k } else { 0.0 },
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
    for b in &bases {
        let is_active = active_word.is_some_and(|k| b.word as usize == k);
        let opacity = unit_op[b.unit as usize];
        let mut ts = unit_ts[b.unit as usize];
        if is_active {
            if let Some(a) = active_ts {
                ts = ts.pre_concat(a);
            }
        }
        let ts = ts.pre_concat(b.ts);
        let scale_ok = ts.sx * ts.sy - ts.kx * ts.ky != 0.0;
        if opacity <= 0.0 || !scale_ok || !crate::layout::is_finite(&ts) {
            continue;
        }
        let Some(path) = engine.glyph(b.font, b.id) else {
            continue;
        };
        let pb = path.bounds();
        let g = grow(
            rect_bounds(&ts, pb.left(), pb.top(), pb.width(), pb.height()),
            // A stroke scales with the unit transform; bound it generously.
            reach
                * ts.sx
                    .abs()
                    .max(ts.sy.abs())
                    .max(ts.kx.abs())
                    .max(ts.ky.abs())
                / (block.size / engine.units_per_em(b.font)).max(f32::MIN_POSITIVE),
        );
        ink = union(ink, g);
        glyphs.push(GlyphDraw {
            font: b.font,
            id: b.id,
            ts,
            color: if is_active { active_fill } else { fill },
            opacity,
            unit: b.unit,
            units_per_px: b.units_per_px,
        });
    }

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
        ink,
        plates,
        plate_radius,
        overflow,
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
            rendered_size: self.block.size * (m.sx * m.sy - m.kx * m.ky).abs().sqrt(),
            content: rect_bounds(m, c[0], c[1], c[2] - c[0], c[3] - c[1]),
            plate: self
                .plate_bounds()
                .map(|p| rect_bounds(m, p[0], p[1], p[2] - p[0], p[3] - p[1])),
            overflow: self.overflow,
        }
    }

    /// Draws the text placed by the canvas transform `m` into `target` with
    /// `opacity`, through the leaf cache.
    pub fn draw(
        &self,
        engine: &TextEngine,
        cache: &RefCell<FrameCache>,
        target: &mut Target,
        m: Transform,
        opacity: f32,
    ) {
        draw_leaf(
            cache,
            target,
            m,
            opacity,
            |mf| self.bounds(mf),
            |h| self.key(h),
            |leaf, mf| self.paint_leaf(engine, leaf, mf),
        );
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
            h.transform(&g.ts);
            h.bytes(&g.color);
            h.f32(g.opacity);
            h.u32(g.unit);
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
                self.paint_glyphs(engine, pm, to_buf.pre_concat(mf).pre_concat(offset));
            });
        }
        let ts = leaf.local(mf);
        self.paint_plates(&mut leaf.pixmap, ts);
        self.paint_glyphs(engine, &mut leaf.pixmap, ts);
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
        let opaque = |g: &&GlyphDraw| g.opacity >= 1.0;
        if let Some(st) = &self.stroke {
            for g in self.glyphs.iter().filter(opaque) {
                self.stroke_glyph(engine, pm, ts, g, st, 1.0);
            }
        }
        for g in self.glyphs.iter().filter(opaque) {
            fill_glyph(engine, pm, ts, g, g.opacity);
        }
        let faded: Vec<&GlyphDraw> = self.glyphs.iter().filter(|g| g.opacity < 1.0).collect();
        if faded.is_empty() {
            return;
        }
        let Some(st) = &self.stroke else {
            for g in faded {
                fill_glyph(engine, pm, ts, g, g.opacity);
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
                fill_glyph(engine, &mut layer, ts, g, 1.0);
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

fn fill_glyph(engine: &TextEngine, pm: &mut Pixmap, ts: Transform, g: &GlyphDraw, opacity: f32) {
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
