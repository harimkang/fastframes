//! Node geometry: local transforms, canvas-space bounds and the per-frame
//! box list used by lint and inspection tools.

use fastframes_doc::{
    Fps, Prop, SCaptions, SFill, SKind, SNode, SStack, SText, Scene, StackAlign, StackDirection,
    StackJustify, Ticks, TICKS_PER_SECOND,
};
use tiny_skia::Transform;

use crate::effects::effects_spread;
use crate::eval::{node_state, wiggle_span, NodeState};
use crate::repeat::{copy_shows, copy_time, copy_transform};
use crate::stack::{arrange, fixed_size, ChildBox};
use crate::text_draw::text_state;
use crate::text_prep::TextEngine;

/// Where a node is at one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeBox {
    pub id: String,
    /// The node type as written in documents (`rect`, `group`, ...).
    pub kind: &'static str,
    /// Index of the track the node (or its top-level ancestor) is on.
    pub track: usize,
    /// Whether the node can put pixels on the canvas: its effective opacity is
    /// above zero and neither it nor an ancestor has a zero size or scale.
    /// Being outside the canvas does not make a node invisible; compare
    /// `bounds` with the canvas for that.
    pub visible: bool,
    /// Effective opacity: the node's own times every ancestor's.
    pub opacity: f32,
    /// `[x0, y0, x1, y1]` in canvas pixels of the transformed box, grown to
    /// cover everything a text node draws (glyphs, stroke, shadow, plates,
    /// stagger offsets). A text box without a height is as tall as its text.
    pub bounds: [f32; 4],
    /// The node's fill at this frame with animations applied: the shape fill
    /// of `rect`, `ellipse` and `path`, the (solid) text color of `text` and
    /// `captions`; `None` for everything else and for shapes without a fill.
    pub fill: Option<SFill>,
    /// Text layout facts of text and captions; `None` for other nodes and
    /// for captions without an active cue.
    pub text: Option<TextBox>,
    /// How far, in canvas pixels, the node's `effects` carry what it draws
    /// past its bounds (blurs and drop shadows together); 0 without effects.
    pub effects_reach: f32,
    /// How far, in canvas pixels, the wiggles running at this frame on the
    /// node's position, size, rotation or scale (and its groups') can carry
    /// `bounds` at their peaks: an estimate from the wiggles' full
    /// amplitudes; 0 without such wiggles.
    pub wiggle_reach: f32,
}

/// Laid-out text facts of a text or captions node at one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBox {
    /// Number of laid-out lines.
    pub lines: u32,
    /// The font size used after any shrinking.
    pub size: f32,
    /// `size` as drawn on the canvas: scaled by the node's transform and its
    /// ancestors' (the geometric mean of the two axis scales).
    pub rendered_size: f32,
    /// `[x0, y0, x1, y1]` in canvas pixels of the laid-out text block (the
    /// bounding box of the block rectangle under the node transform).
    pub content: [f32; 4],
    /// `[x0, y0, x1, y1]` in canvas pixels of everything the text's
    /// `background` plates cover (the union of all line plates); `None`
    /// without a background or without text.
    pub plate: Option<[f32; 4]>,
    /// The content exceeds the box; only possible with `overflow: "visible"`.
    pub overflow: bool,
}

/// The document name of a node type.
pub fn kind_name(kind: &SKind) -> &'static str {
    match kind {
        SKind::Rect { .. } => "rect",
        SKind::Ellipse { .. } => "ellipse",
        SKind::Path { .. } => "path",
        SKind::Text(_) => "text",
        SKind::Captions(_) => "captions",
        SKind::Image { .. } => "image",
        SKind::Video(_) => "video",
        SKind::Audio(_) => "audio",
        SKind::Group { .. } => "group",
        SKind::Repeat(_) => "repeat",
        SKind::Stack(_) => "stack",
        SKind::External { .. } => "external",
    }
}

/// Scene time sampled by `frame`: `frame * den / num` seconds in exact
/// integer tick math (floored when a frame is not a whole number of ticks).
pub fn frame_time(fps: Fps, frame: u64) -> Ticks {
    if fps.num == 0 {
        return Ticks(0);
    }
    let t = frame as i128 * fps.den as i128 * TICKS_PER_SECOND as i128 / fps.num as i128;
    Ticks(t.min(i64::MAX as i128) as i64)
}

/// Whether `node` is on screen at scene time `t`: `start <= t < end`.
pub fn is_active(node: &SNode, t: Ticks) -> bool {
    node.start <= t && t < node.end
}

/// `(cos, sin)` of `degrees`, exact at multiples of 90.
pub(crate) fn cos_sin(degrees: f32) -> (f32, f32) {
    let d = (degrees as f64) % 360.0;
    let d = if d < 0.0 { d + 360.0 } else { d };
    if d == 0.0 {
        return (1.0, 0.0);
    }
    if d == 90.0 {
        return (0.0, 1.0);
    }
    if d == 180.0 {
        return (-1.0, 0.0);
    }
    if d == 270.0 {
        return (0.0, -1.0);
    }
    let r = d.to_radians();
    (libm::cos(r) as f32, libm::sin(r) as f32)
}

/// The node's transform relative to its parent's content origin:
/// `translate(box.x + tx, box.y + ty) . [origin] rotate . scale [-origin]`.
pub(crate) fn local_transform(s: &NodeState) -> Transform {
    let (ox, oy) = (s.origin[0] * s.w, s.origin[1] * s.h);
    let (cos, sin) = cos_sin(s.rotate);
    let (sx, sy) = (s.scale[0], s.scale[1]);
    // R . S as a 2x2 matrix [[a, c], [b, d]].
    let (a, b, c, d) = (cos * sx, sin * sx, -sin * sy, cos * sy);
    // The origin maps to itself: t = origin - (R S) origin.
    let tx = s.x + s.translate[0] + ox - (a * ox + c * oy);
    let ty = s.y + s.translate[1] + oy - (b * ox + d * oy);
    Transform::from_row(a, b, c, d, tx, ty)
}

pub(crate) fn is_finite(t: &Transform) -> bool {
    [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]
        .iter()
        .all(|v| v.is_finite())
}

/// Canvas-space bounds of the rectangle `x, y, w, h` under `m`; all zero when
/// the result would not be finite.
pub(crate) fn rect_bounds(m: &Transform, x: f32, y: f32, w: f32, h: f32) -> [f32; 4] {
    let mut b = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for (px, py) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
        let cx = m.sx * px + m.kx * py + m.tx;
        let cy = m.ky * px + m.sy * py + m.ty;
        b[0] = b[0].min(cx);
        b[1] = b[1].min(cy);
        b[2] = b[2].max(cx);
        b[3] = b[3].max(cy);
    }
    if b.iter().all(|v| v.is_finite()) {
        b
    } else {
        [0.0; 4]
    }
}

/// Boxes of every node that is active at scene time `t`, in paint order.
pub(crate) fn layout(scene: &Scene, text: &TextEngine, t: Ticks) -> Vec<NodeBox> {
    layout_with(scene, text, t, &mut None)
}

/// What the layout found about one box beyond [`NodeBox`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BoxFacts {
    /// The node's box size `[w, h]` in its own units.
    pub size: [f32; 2],
    /// For a stack: how far its children reach past its inner main size.
    pub overflow: f32,
}

/// [`layout`], also collecting a [`BoxFacts`] per box (same order) when
/// `facts` is given.
pub(crate) fn layout_with(
    scene: &Scene,
    text: &TextEngine,
    t: Ticks,
    facts: &mut Option<Vec<BoxFacts>>,
) -> Vec<NodeBox> {
    let mut out = Vec::new();
    let canvas = [scene.canvas.width as f32, scene.canvas.height as f32];
    for (track, tr) in scene.tracks.iter().enumerate() {
        let ctx = Ctx {
            track,
            matrix: Transform::identity(),
            size: canvas,
            opacity: 1.0,
            visible: true,
            suffix: String::new(),
            reach: 0.0,
        };
        for node in &tr.nodes {
            walk(node, text, t, &ctx, None, &mut out, facts);
        }
    }
    out
}

struct Ctx {
    track: usize,
    matrix: Transform,
    size: [f32; 2],
    opacity: f32,
    visible: bool,
    /// Appended to every id: `#<copy>` for each repeat the node is inside,
    /// outermost first.
    suffix: String,
    /// The enclosing groups' wiggle reach, in canvas pixels.
    reach: f32,
}

/// The largest factor by which `m` stretches a length.
fn max_scale(m: &Transform) -> f32 {
    let a = (m.sx * m.sx + m.ky * m.ky).sqrt();
    let b = (m.kx * m.kx + m.sy * m.sy).sqrt();
    a.max(b)
}

/// How far, in canvas pixels, the wiggles of `node` running at `t` can move
/// what it draws, given its state `s`, its canvas `bounds`, its transform
/// origin `origin` in canvas pixels and the parent transform `parent`.
fn wiggle_reach(
    node: &SNode,
    t: Ticks,
    s: &NodeState,
    bounds: [f32; 4],
    origin: [f32; 2],
    parent: &Transform,
) -> f32 {
    let anims = &node.common.anims;
    if !anims.iter().any(|a| a.wiggle.is_some()) {
        return 0.0;
    }
    let local = Ticks(t.0 - node.start.0);
    let amp = |prop: Prop| wiggle_span(anims, prop, local, 0.0).1;
    // Turning or scaling about the origin moves no point of the bounds
    // further than its distance from the origin times the change.
    let arm = [bounds[0], bounds[2]]
        .iter()
        .flat_map(|x| [bounds[1], bounds[3]].map(|y| (x - origin[0]).hypot(y - origin[1])))
        .fold(0.0f32, f32::max);
    // Position and size move the box in parent space.
    let moved = amp(Prop::BoxX).max(amp(Prop::BoxW))
        + amp(Prop::BoxY).max(amp(Prop::BoxH))
        + amp(Prop::TransformTranslateX)
        + amp(Prop::TransformTranslateY);
    let mut reach = moved * max_scale(parent);
    // Turning by `a` degrees moves a point by at most `a` radians times
    // its distance from the origin.
    reach += amp(Prop::TransformRotate).to_radians() * arm;
    // Scaling by `a` more moves a point by `a / scale` of its distance.
    let scale = s.scale[0].abs().min(s.scale[1].abs()).max(0.05);
    let scaled =
        amp(Prop::TransformScale) + amp(Prop::TransformScaleX).max(amp(Prop::TransformScaleY));
    reach += scaled / scale * arm;
    // Text grows from where it is aligned, not from the origin, so a size
    // wiggle is taken over the whole diagonal.
    if let SKind::Text(SText { props, .. }) | SKind::Captions(SCaptions { props, .. }) = &node.kind
    {
        let diag = (bounds[2] - bounds[0]).hypot(bounds[3] - bounds[1]);
        reach += amp(Prop::Size) / props.size.max(1.0) * diag;
    }
    if reach.is_finite() {
        reach
    } else {
        f32::MAX
    }
}

/// For each child of `stack`, how far (in the stack's pixels) wiggles of
/// other sizes can move it at `t`: those of the siblings before it and of
/// the gaps between them with `justify: "start"`, of every sibling and gap
/// otherwise; plus the wiggles of the stack's own size, which move children
/// placed from its end, its center or across it.
fn sibling_reach(stack: &SNode, st: &SStack, boxes: &[Option<ChildBox>], t: Ticks) -> Vec<f32> {
    let amp =
        |n: &SNode, prop: Prop| wiggle_span(&n.common.anims, prop, Ticks(t.0 - n.start.0), 0.0).1;
    let (main, cross) = match st.direction {
        StackDirection::Row => (Prop::BoxW, Prop::BoxH),
        StackDirection::Column => (Prop::BoxH, Prop::BoxW),
    };
    let gap = amp(stack, Prop::Gap);
    let own_main = amp(stack, main);
    let own_cross = if st.align == StackAlign::Start {
        0.0
    } else {
        amp(stack, cross)
    };
    let kids: Vec<f32> = st
        .children
        .iter()
        .zip(boxes)
        .map(|(c, b)| if b.is_some() { amp(c, main) } else { 0.0 })
        .collect();
    let active = boxes.iter().filter(|b| b.is_some()).count();
    let all = kids.iter().sum::<f32>() + gap * active.saturating_sub(1) as f32 + own_main;
    let mut before = 0.0f32;
    let mut seen = 0usize;
    kids.iter()
        .zip(boxes)
        .map(|(&k, b)| {
            let along = match st.justify {
                StackJustify::Start => before + gap * seen as f32,
                _ => all,
            };
            if b.is_some() {
                before += k;
                seen += 1;
            }
            let r = along + own_cross;
            if r.is_finite() {
                r
            } else {
                f32::MAX
            }
        })
        .collect()
}

fn walk(
    node: &SNode,
    text: &TextEngine,
    t: Ticks,
    ctx: &Ctx,
    over: Option<&ChildBox>,
    out: &mut Vec<NodeBox>,
    facts: &mut Option<Vec<BoxFacts>>,
) {
    if !is_active(node, t) || matches!(node.kind, SKind::Audio(_)) {
        return;
    }
    let mut arranged = None;
    let (s, frame) = match node.kind {
        SKind::Text(_) | SKind::Captions(_) => text_state(text, node, t, ctx.size, over),
        SKind::Stack(_) => {
            let a = arrange(node, t, text, fixed_size(node, t, over));
            let s = node_state(node, t, ctx.size, over, Some(a.size));
            arranged = Some(a);
            (s, None)
        }
        _ => (node_state(node, t, ctx.size, over, None), None),
    };
    let matrix = ctx.matrix.pre_concat(local_transform(&s));
    let opacity = ctx.opacity * s.opacity;
    let visible = ctx.visible && !s.is_degenerate() && is_finite(&matrix) && opacity > 0.0;
    let mut bounds = rect_bounds(&matrix, 0.0, 0.0, s.w.max(0.0), s.h.max(0.0));
    if let Some(ink) = frame.as_ref().and_then(|f| f.bounds(&matrix)) {
        if ink.iter().all(|v| v.is_finite()) {
            bounds = [
                bounds[0].min(ink[0]),
                bounds[1].min(ink[1]),
                bounds[2].max(ink[2]),
                bounds[3].max(ink[3]),
            ];
        }
    }
    let (ox, oy) = (s.origin[0] * s.w, s.origin[1] * s.h);
    let origin = [
        matrix.sx * ox + matrix.kx * oy + matrix.tx,
        matrix.ky * ox + matrix.sy * oy + matrix.ty,
    ];
    let reach = ctx.reach + wiggle_reach(node, t, &s, bounds, origin, &ctx.matrix);
    out.push(NodeBox {
        id: format!("{}{}", node.id, ctx.suffix),
        kind: kind_name(&node.kind),
        track: ctx.track,
        visible,
        opacity,
        bounds,
        fill: s.fill.clone(),
        text: frame.map(|f| f.text_box(&matrix)),
        effects_reach: effects_spread(&s.effects, &matrix),
        wiggle_reach: reach,
    });
    if let Some(f) = facts {
        f.push(BoxFacts {
            size: [s.w, s.h],
            overflow: arranged.as_ref().map_or(0.0, |a| a.overflow),
        });
    }
    match &node.kind {
        SKind::Stack(st) => {
            let boxes = arranged.as_ref().map_or(&[][..], |a| &a.children);
            let moves = sibling_reach(node, st, boxes, t);
            let scale = max_scale(&matrix);
            for ((child, b), extra) in st.children.iter().zip(boxes).zip(moves) {
                if let Some(b) = b {
                    let inner = Ctx {
                        track: ctx.track,
                        matrix,
                        size: [s.w, s.h],
                        opacity,
                        visible,
                        suffix: ctx.suffix.clone(),
                        reach: reach + extra * scale,
                    };
                    walk(child, text, t, &inner, Some(b), out, facts);
                }
            }
        }
        SKind::Group { children, .. } => {
            let inner = Ctx {
                track: ctx.track,
                matrix,
                size: [s.w, s.h],
                opacity,
                visible,
                suffix: ctx.suffix.clone(),
                reach,
            };
            for child in children {
                walk(child, text, t, &inner, None, out, facts);
            }
        }
        SKind::Repeat(r) => {
            let origin = [s.origin[0] * s.w, s.origin[1] * s.h];
            for i in 0..r.count {
                let (ct, copy_opacity) = copy_transform(r, s.offset, origin, i);
                let m = matrix.pre_concat(ct);
                let inner = Ctx {
                    track: ctx.track,
                    matrix: m,
                    size: [s.w, s.h],
                    opacity: opacity * copy_opacity,
                    visible: visible && copy_shows(copy_opacity) && is_finite(&m),
                    suffix: format!("{}#{i}", ctx.suffix),
                    reach,
                };
                let ct = copy_time(t, r.delay, i);
                for child in &r.children {
                    walk(child, text, ct, &inner, None, out, facts);
                }
            }
        }
        _ => {}
    }
}
