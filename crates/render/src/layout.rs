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
use crate::stack::{arrange, fixed_size, wiggle_growth, ChildBox};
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
    /// How far, in canvas pixels along x and along y, the wiggles running
    /// at this frame can carry `bounds` at their peaks: those of the node's
    /// position, size, rotation or scale, of its groups', and, inside a
    /// stack, the size wiggles that move it there (see [`sibling_reach`]).
    /// An estimate from the wiggles' full amplitudes; `[0, 0]` without such
    /// wiggles.
    pub wiggle_reach: [f32; 2],
    /// How far, in canvas pixels to the left, up, right and down, a wiggle
    /// in a wrapping stack around the node can carry it by moving it to
    /// another line, on top of `wiggle_reach`. Unlike the reach this is one
    /// sided: such a node stays within its stack's box. `[0; 4]` unless a
    /// wiggle can change where a wrapping stack breaks its lines.
    pub wiggle_shift: [f32; 4],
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
    kind.type_name()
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
            reach: [0.0; 2],
            pivots: Vec::new(),
            shift: [0.0; 4],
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
    /// The wiggle reach the node gets from around it (enclosing groups and
    /// stacks), in canvas pixels along x and y.
    reach: [f32; 2],
    /// Wiggling turns and scales of the enclosing nodes: each moves a point
    /// of the node by its `k` times the point's distance from its origin.
    pivots: Vec<Pivot>,
    /// One-sided moves from wrapping stacks around the node, in canvas
    /// pixels: left, up, right, down (see [`NodeBox::wiggle_shift`]).
    shift: [f32; 4],
}

/// A wiggle that turns or scales what it holds about a point.
#[derive(Clone, Copy, Debug)]
struct Pivot {
    /// The point turned or scaled about, in canvas pixels.
    origin: [f32; 2],
    /// How far a point can move, per pixel of its distance from `origin`.
    k: f32,
    /// The part of `k` that comes from scaling: how much larger, at most,
    /// a distance under this pivot can get.
    scale: f32,
    /// How far `origin` itself can move (a size wiggle moves an origin set
    /// as a fraction of the box): every arm may be that much longer.
    slack: f32,
}

/// How much the wiggling turns and scales of `pivots` can turn a vector
/// (radians, summed) and make it longer (a factor).
fn pivot_turn(pivots: &[Pivot]) -> (f32, f32) {
    let turn = pivots.iter().map(|p| (p.k - p.scale).max(0.0)).sum::<f32>();
    let grow = 1.0 + pivots.iter().map(|p| p.scale).sum::<f32>();
    (turn, grow)
}

/// `v` (canvas pixels along x and y) when wiggling turns or scales of
/// `pivots` apply: the matrix that carried `v` to the canvas is only the
/// one at the sampled frame. Turning by `a` radians moves a vector's tip
/// by at most `a` times its length, so each axis gains that much (up to
/// the length itself), and scaling makes it longer.
fn under_pivots(v: [f32; 2], pivots: &[Pivot]) -> [f32; 2] {
    if pivots.is_empty() || v == [0.0; 2] {
        return v;
    }
    let (turn, grow) = pivot_turn(pivots);
    let h = v[0].hypot(v[1]);
    v.map(|a| {
        let r = (a + h * turn).min(h) * grow;
        if r.is_finite() {
            r
        } else {
            f32::MAX
        }
    })
}

/// The farthest corner of `bounds` from `origin`, in pixels.
fn arm(bounds: [f32; 4], origin: [f32; 2]) -> f32 {
    [bounds[0], bounds[2]]
        .iter()
        .flat_map(|x| [bounds[1], bounds[3]].map(|y| (x - origin[0]).hypot(y - origin[1])))
        .fold(0.0f32, f32::max)
}

/// How far along x and y a move of up to `v[0]` along x and `v[1]` along y
/// in the space `m` maps from can go after `m`.
fn map_reach(m: &Transform, v: [f32; 2]) -> [f32; 2] {
    let r = [
        m.sx.abs() * v[0] + m.kx.abs() * v[1],
        m.ky.abs() * v[0] + m.sy.abs() * v[1],
    ];
    r.map(|x| if x.is_finite() { x } else { f32::MAX })
}

/// Animated properties whose wiggles [`wiggle_reach`] (with the stack and
/// repeat reaches in [`walk`]) takes into account: they move or grow what
/// a node draws.
pub(crate) const REACH_PROPS: [Prop; 17] = [
    Prop::BoxX,
    Prop::BoxY,
    Prop::BoxW,
    Prop::BoxH,
    Prop::TransformTranslateX,
    Prop::TransformTranslateY,
    Prop::TransformScale,
    Prop::TransformScaleX,
    Prop::TransformScaleY,
    Prop::TransformRotate,
    Prop::Size,
    Prop::MotionProgress,
    Prop::OffsetX,
    Prop::OffsetY,
    Prop::OffsetRotate,
    Prop::OffsetScale,
    Prop::Gap,
];

/// Numeric animated properties whose wiggles do not count toward the reach:
/// they change how a node looks inside or around its box, not where the box
/// is. Opacity, corner radius, clip, backdrop, dash and trim draw within the
/// box. Stroke width, shadow offset and blur, `offset.opacity` and the
/// numeric fields of `effects` change what is drawn past it, which the
/// off-canvas checks do not count at all. Listed in `docs/checks.md` under
/// "Sampled frames".
#[cfg(test)]
const NO_REACH_PROPS: [Prop; 19] = [
    Prop::Opacity,
    Prop::Radius,
    Prop::ClipX,
    Prop::ClipY,
    Prop::ClipW,
    Prop::ClipH,
    Prop::ClipRadius,
    Prop::ShadowDx,
    Prop::ShadowDy,
    Prop::ShadowBlur,
    Prop::BackdropBlur,
    Prop::BackdropBrightness,
    Prop::BackdropSaturate,
    Prop::StrokeWidth,
    Prop::StrokeDashOffset,
    Prop::StrokeTrimStart,
    Prop::StrokeTrimEnd,
    Prop::StrokeTrimOffset,
    Prop::OffsetOpacity,
];

/// Whether `node` has a wiggle on one of [`REACH_PROPS`].
fn moves_with_wiggle(node: &SNode) -> bool {
    node.common
        .anims
        .iter()
        .any(|a| a.wiggle.is_some() && REACH_PROPS.contains(&a.prop))
}

/// What the wiggles of one node can do to what it and its descendants draw.
struct Reach {
    /// Moves along x and y, in canvas pixels, the same for every point of
    /// the node and what it holds.
    moved: [f32; 2],
    /// Moves of the node's own edges as its size changes, along x and y.
    grown: [f32; 2],
    /// Moves of the node and what it holds along its own axes, as a size
    /// wiggle moves its transform origin: they turn with the node.
    swung: [f32; 2],
    /// Turning and scaling about its origin, for it and what it holds.
    pivot: Option<Pivot>,
    /// Moves of the node's own drawing only (text growing with `size`), in
    /// canvas pixels in any direction.
    own: f32,
}

/// What the wiggles of `node` running at `t` can do (see [`Reach`]), given
/// its state `s`, its canvas `bounds`, its transform origin `origin` in
/// canvas pixels, the parent transform `parent` and its own `matrix`.
fn wiggle_reach(
    node: &SNode,
    t: Ticks,
    s: &NodeState,
    bounds: [f32; 4],
    origin: [f32; 2],
    parent: &Transform,
    matrix: &Transform,
) -> Reach {
    let none = Reach {
        moved: [0.0; 2],
        grown: [0.0; 2],
        swung: [0.0; 2],
        pivot: None,
        own: 0.0,
    };
    let anims = &node.common.anims;
    if !moves_with_wiggle(node) {
        return none;
    }
    let local = Ticks(t.0 - node.start.0);
    let amp = |prop: Prop| wiggle_span(anims, prop, local, 0.0).1;
    // Position moves the box along its own axis in parent space.
    let at = [
        amp(Prop::BoxX) + amp(Prop::TransformTranslateX),
        amp(Prop::BoxY) + amp(Prop::TransformTranslateY),
    ];
    let mut moved = map_reach(parent, at);
    let mut swung = [0.0; 2];
    // Size moves the far edges along the node's own axes (turned with it).
    // When the node turns or scales, it also moves the transform origin,
    // which sits at a fraction of the box, and with it everything the node
    // holds.
    let size = [amp(Prop::BoxW), amp(Prop::BoxH)];
    // A rotate or scale wiggle passes through no turn and a scale of 1 at
    // every whole wiggle, so it counts as turned even where it is.
    let wiggles_turn = [
        Prop::TransformRotate,
        Prop::TransformScale,
        Prop::TransformScaleX,
        Prop::TransformScaleY,
    ]
    .into_iter()
    .any(|p| amp(p) > 0.0)
        || node.common.motion.as_ref().is_some_and(|m| m.rotate);
    let turned = s.rotate.rem_euclid(360.0) != 0.0 || s.scale != [1.0, 1.0] || wiggles_turn;
    let grown = map_reach(matrix, size);
    let mut slack = 0.0;
    if turned {
        // The origin moves in the parent; what the node holds swings back
        // about it along the node's own (turning) axes, like growth.
        let f = [s.origin[0] * size[0], s.origin[1] * size[1]];
        let (a, b) = (map_reach(parent, f), map_reach(matrix, f));
        moved = [moved[0] + a[0], moved[1] + a[1]];
        swung = b;
        slack = a[0].hypot(a[1]);
    }
    // A wiggle of `motion.progress` moves the origin along the path, at
    // most that fraction of its length; along a turning path it may face
    // any way, which moves a point by up to twice its distance from it.
    let mut k = 0.0;
    if let Some(m) = &node.common.motion {
        let d = amp(Prop::MotionProgress) * crate::motion::motion_length(m);
        let r = map_reach(parent, [d, d]);
        moved = [moved[0] + r[0], moved[1] + r[1]];
        if m.rotate && d > 0.0 {
            k += 2.0;
        }
    }
    // Turning by `a` degrees moves a point by at most `a` radians times
    // its distance from the origin; scaling by `a` more by `a / scale` of it.
    k += amp(Prop::TransformRotate).to_radians();
    let scale = s.scale[0].abs().min(s.scale[1].abs()).max(0.05);
    let scaled = (amp(Prop::TransformScale)
        + amp(Prop::TransformScaleX).max(amp(Prop::TransformScaleY)))
        / scale;
    k += scaled;
    // Text grows from where it is aligned, not from the origin, so a size
    // wiggle is taken over the whole diagonal.
    let mut own = 0.0;
    if let SKind::Text(SText { props, .. }) | SKind::Captions(SCaptions { props, .. }) = &node.kind
    {
        let diag = (bounds[2] - bounds[0]).hypot(bounds[3] - bounds[1]);
        own = amp(Prop::Size) / props.size.max(1.0) * diag;
    }
    let fin = |v: f32| if v.is_finite() { v } else { f32::MAX };
    Reach {
        moved: moved.map(fin),
        grown: grown.map(fin),
        swung: swung.map(fin),
        pivot: (k > 0.0).then_some(Pivot {
            origin,
            k: fin(k),
            scale: fin(scaled),
            slack: fin(slack),
        }),
        own: fin(own),
    }
}

/// How far the wiggles of the copies of repeat `node` (state `s`, transform
/// `matrix`) can move copy `i`: `offset.x`/`offset.y` wiggles add up over
/// the copies before it, and `offset.rotate`/`offset.scale` wiggles turn and
/// scale it about the repeat's origin `origin` (canvas pixels) as often.
fn copy_reach(
    node: &SNode,
    t: Ticks,
    s: &NodeState,
    matrix: &Transform,
    origin: [f32; 2],
    i: u32,
) -> ([f32; 2], Option<Pivot>) {
    let anims = &node.common.anims;
    if i == 0 || !moves_with_wiggle(node) {
        return ([0.0; 2], None);
    }
    let local = Ticks(t.0 - node.start.0);
    let amp = |prop: Prop| wiggle_span(anims, prop, local, 0.0).1;
    let (ax, ay, ar, as_) = (
        amp(Prop::OffsetX),
        amp(Prop::OffsetY),
        amp(Prop::OffsetRotate),
        amp(Prop::OffsetScale),
    );
    let n = i as f32;
    // Each step scales the steps after it; the largest scale a step can
    // have bounds how far the steps before copy `i` carry it.
    let g = (s.offset[3].abs() + as_).max(1.0);
    let steps: f32 = (0..i).map(|j| libm::powf(g, j as f32)).sum();
    let step = if s.offset[2] != 0.0 || ar > 0.0 {
        let d = ax.hypot(ay);
        [d, d]
    } else {
        [ax, ay]
    };
    let moved = map_reach(matrix, [step[0] * steps, step[1] * steps]);
    let sc = s.offset[3].abs().max(0.05);
    let scaled = libm::powf((sc + as_) / sc, n) - 1.0;
    let k = n * ar.to_radians() + scaled;
    let fin = |v: f32| if v.is_finite() { v } else { f32::MAX };
    (
        moved.map(fin),
        (k > 0.0).then_some(Pivot {
            origin,
            k: fin(k),
            scale: fin(scaled),
            slack: 0.0,
        }),
    )
}

/// For each child of `stack`, how far (in the stack's own pixels, along x
/// and y) size wiggles of other nodes can move it at `t`. Along the main
/// axis: how much the wiggles of the siblings placed before it (and of what
/// they lay out, and of `size` for text) can make them longer and the gaps
/// between them wider with `justify: "start"`; of every other sibling and
/// gap, and of the stack's own main size, otherwise. Across it, unless
/// `align` is `"start"`: the stack's own cross size wiggle, and, for a stack
/// sized by its content, the most any other sibling can grow across it.
/// A stack that wraps (`size` is its own) is handled by [`wrap_reach`].
/// Each child also gets a one-sided shift box (all zero here).
fn sibling_reach(
    stack: &SNode,
    st: &SStack,
    boxes: &[Option<ChildBox>],
    t: Ticks,
    engine: &TextEngine,
    size: [f32; 2],
) -> Vec<([f32; 2], [f32; 4])> {
    let amp =
        |n: &SNode, prop: Prop| wiggle_span(&n.common.anims, prop, Ticks(t.0 - n.start.0), 0.0).1;
    let (m, main, cross) = match st.direction {
        StackDirection::Row => (0, Prop::BoxW, Prop::BoxH),
        StackDirection::Column => (1, Prop::BoxH, Prop::BoxW),
    };
    let c = 1 - m;
    let gap = amp(stack, Prop::Gap);
    let own_main = amp(stack, main);
    let growth: Vec<[f32; 2]> = st
        .children
        .iter()
        .zip(boxes)
        .map(|(k, b)| {
            if b.is_some() {
                wiggle_growth(k, t, engine, m)
            } else {
                [0.0; 2]
            }
        })
        .collect();
    let active = boxes.iter().filter(|b| b.is_some()).count();
    let all =
        growth.iter().map(|g| g[m]).sum::<f32>() + gap * active.saturating_sub(1) as f32 + own_main;
    if st.wrap {
        return wrap_reach(st, boxes, &growth, size, [gap, own_main], amp(stack, cross));
    }
    let content_cross = match st.direction {
        StackDirection::Row => stack.common.boxx.h.is_none(),
        StackDirection::Column => stack.common.boxx.w.is_none(),
    };
    let mut before = 0.0f32;
    let mut seen = 0usize;
    growth
        .iter()
        .zip(boxes)
        .enumerate()
        .map(|(i, (g, b))| {
            let along = match st.justify {
                StackJustify::Start => before + gap * seen as f32,
                // Its own growth is in its own reach already.
                _ => all - g[m],
            };
            if b.is_some() {
                before += g[m];
                seen += 1;
            }
            let across = if st.align == StackAlign::Start {
                0.0
            } else {
                let others = if content_cross {
                    growth
                        .iter()
                        .enumerate()
                        .filter(|&(j, _)| j != i)
                        .map(|(_, o)| o[c])
                        .fold(0.0f32, f32::max)
                } else {
                    0.0
                };
                amp(stack, cross) + others
            };
            let mut r = [0.0; 2];
            r[m] = along;
            r[c] = across;
            (r.map(finite_reach), [0.0; 4])
        })
        .collect()
}

fn finite_reach(v: f32) -> f32 {
    if v.is_finite() {
        v.max(0.0)
    } else {
        f32::MAX
    }
}

/// [`sibling_reach`] for a stack that wraps. `growth` is each child's
/// wiggle growth, `amps` the stack's `gap` and own main size wiggle
/// amplitudes and `cross_amp` its own cross size one.
///
/// While no wiggle can change where a line breaks, each line moves like a
/// stack that does not wrap, and a line further down also moves across by
/// how much taller the lines before it can get. When a wiggle can change a
/// break (a line can grow past the inner main size, or shrink enough for
/// the next line's first child to fit), a child may end up anywhere in the
/// stack's inner box: that is returned as a one-sided shift box in the
/// stack's pixels, `[left, up, right, down]` offsets with the first two at
/// most 0, so the child is never taken further out than the box.
fn wrap_reach(
    st: &SStack,
    boxes: &[Option<ChildBox>],
    growth: &[[f32; 2]],
    size: [f32; 2],
    amps: [f32; 2],
    cross_amp: f32,
) -> Vec<([f32; 2], [f32; 4])> {
    let [gap_amp, own_main] = amps;
    let (m, c) = match st.direction {
        StackDirection::Row => (0, 1),
        StackDirection::Column => (1, 0),
    };
    let [top, right, bottom, left] = st.padding;
    let pad_start = [left, top];
    let pad_sum = [left + right, top + bottom];
    let inner = (size[m] - pad_sum[m]).max(0.0);
    // Lines, in order: a child starts a new line where the main position
    // goes back.
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut last = f32::NEG_INFINITY;
    for (i, b) in boxes.iter().enumerate() {
        let Some(b) = b else { continue };
        let pos = [b.x, b.y][m];
        if lines.is_empty() || pos <= last {
            lines.push(Vec::new());
        }
        last = pos;
        lines.last_mut().unwrap().push(i);
    }
    let len = |i: usize| boxes[i].as_ref().map_or(0.0, |b| [b.w, b.h][m]);
    let line_len = |l: &[usize]| {
        l.iter().map(|&i| len(i)).sum::<f32>() + st.gap * l.len().saturating_sub(1) as f32
    };
    let line_growth = |l: &[usize]| {
        l.iter().map(|&i| growth[i][m]).sum::<f32>() + gap_amp * l.len().saturating_sub(1) as f32
    };
    const EPS: f32 = 0.01;
    let breaks_can_change = lines.iter().enumerate().any(|(k, l)| {
        let (base, g) = (line_len(l), line_growth(l));
        let grows_past = l.len() > 1 && base + g > inner - own_main + EPS;
        let takes_next = lines.get(k + 1).is_some_and(|next| {
            let first = next[0];
            base - g + (st.gap - gap_amp).max(0.0) + len(first) - growth[first][m]
                <= inner + own_main + EPS
        });
        grows_past || takes_next
    });
    let mut out = vec![([0.0; 2], [0.0; 4]); boxes.len()];
    if breaks_can_change {
        // Anywhere in the inner box, the lines as tall as all children.
        let total_cross: f32 = boxes
            .iter()
            .zip(growth)
            .filter_map(|(b, g)| b.as_ref().map(|b| [b.w, b.h][c] + g[c]))
            .sum::<f32>()
            + (st.gap + gap_amp) * boxes.iter().flatten().count().saturating_sub(1) as f32;
        let far = [pad_start[0], pad_start[1]];
        let mut end = [0.0; 2];
        end[m] = pad_start[m] + inner + own_main;
        end[c] = pad_start[c] + total_cross;
        for (i, b) in boxes.iter().enumerate() {
            let Some(b) = b else { continue };
            let (pos, ln) = ([b.x, b.y], [b.w, b.h]);
            let lo = [0, 1].map(|a| (far[a] - pos[a]).min(0.0));
            let hi = [0, 1].map(|a| (end[a] - pos[a] - ln[a]).max(0.0));
            out[i].1 = [lo[0], lo[1], hi[0], hi[1]].map(|v| {
                if v.is_finite() {
                    v
                } else {
                    f32::MAX.copysign(v)
                }
            });
        }
        return out;
    }
    // Each line as a stack that does not wrap; lines further down move by
    // how much taller the lines before them can get.
    let mut above = 0.0f32;
    for l in &lines {
        let all = line_growth(l) + own_main;
        let mut before = 0.0f32;
        for (seen, &i) in l.iter().enumerate() {
            let along = match st.justify {
                StackJustify::Start => before + gap_amp * seen as f32,
                _ => all - growth[i][m],
            };
            before += growth[i][m];
            let within = if st.align == StackAlign::Start {
                0.0
            } else {
                l.iter()
                    .filter(|&&j| j != i)
                    .map(|&j| growth[j][c])
                    .fold(0.0f32, f32::max)
                    + cross_amp
            };
            let mut r = [0.0; 2];
            r[m] = along;
            r[c] = above + within;
            out[i].0 = r.map(finite_reach);
        }
        above += l.iter().map(|&i| growth[i][c]).fold(0.0f32, f32::max) + gap_amp;
    }
    out
}

/// The one-sided shift box `local` (`[min x, min y, max x, max y]` offsets
/// in a stack's pixels) under the linear part of `m`, as canvas distances
/// `[left, up, right, down]`.
fn map_shift(m: &Transform, local: [f32; 4]) -> [f32; 4] {
    if local == [0.0; 4] {
        return [0.0; 4];
    }
    let mut lo = [0.0f32; 2];
    let mut hi = [0.0f32; 2];
    for x in [local[0], local[2]] {
        for y in [local[1], local[3]] {
            let v = [m.sx * x + m.kx * y, m.ky * x + m.sy * y];
            for a in 0..2 {
                lo[a] = lo[a].min(v[a]);
                hi[a] = hi[a].max(v[a]);
            }
        }
    }
    [-lo[0], -lo[1], hi[0], hi[1]].map(finite_reach)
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
    let origin_canvas = [
        matrix.sx * ox + matrix.kx * oy + matrix.tx,
        matrix.ky * ox + matrix.sy * oy + matrix.ty,
    ];
    let origin = [
        matrix.sx * ox + matrix.kx * oy + matrix.tx,
        matrix.ky * ox + matrix.sy * oy + matrix.ty,
    ];
    let w = wiggle_reach(node, t, &s, bounds, origin, &ctx.matrix, &matrix);
    // Moves in the parent turn and scale with the wiggling pivots around
    // the node; growth along its own axes with its own pivot too.
    let moved = under_pivots(w.moved, &ctx.pivots);
    let mut pivots = ctx.pivots.clone();
    pivots.extend(w.pivot);
    let grown = under_pivots(w.grown, &pivots);
    let swung = under_pivots(w.swung, &pivots);
    // What reaches the node's children: the moves around it and its own.
    let carried = [
        ctx.reach[0] + moved[0] + swung[0],
        ctx.reach[1] + moved[1] + swung[1],
    ];
    let turned: f32 = pivots
        .iter()
        .map(|p| p.k * (arm(bounds, p.origin) + p.slack))
        .sum();
    let reach = [
        carried[0] + grown[0] + turned + w.own,
        carried[1] + grown[1] + turned + w.own,
    ]
    .map(|v| if v.is_finite() { v } else { f32::MAX });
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
        wiggle_shift: ctx
            .shift
            .map(|v| if v.is_finite() { v.max(0.0) } else { f32::MAX }),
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
            let moves = sibling_reach(node, st, boxes, t, text, [s.w, s.h]);
            for ((child, b), (extra, local_shift)) in st.children.iter().zip(boxes).zip(moves) {
                if let Some(b) = b {
                    let inner = Ctx {
                        track: ctx.track,
                        matrix,
                        size: [s.w, s.h],
                        opacity,
                        visible,
                        suffix: ctx.suffix.clone(),
                        reach: {
                            let e = under_pivots(map_reach(&matrix, extra), &pivots);
                            [carried[0] + e[0], carried[1] + e[1]]
                        },
                        pivots: pivots.clone(),
                        shift: {
                            let mut e = map_shift(&matrix, local_shift);
                            if !pivots.is_empty() && e != [0.0; 4] {
                                // Turned or scaled by a wiggle: each side
                                // gains the turn times the longest move,
                                // and grows with the scale.
                                let (turn, grow) = pivot_turn(&pivots);
                                let h = e[0].max(e[2]).hypot(e[1].max(e[3]));
                                e = e.map(|v| finite_reach((v + h * turn).min(h) * grow));
                            }
                            [0, 1, 2, 3].map(|k| ctx.shift[k] + e[k])
                        },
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
                reach: carried,
                pivots: pivots.clone(),
                shift: ctx.shift,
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
                let (moved, pivot) = copy_reach(node, t, &s, &matrix, origin_canvas, i);
                let moved = under_pivots(moved, &pivots);
                let mut copy_pivots = pivots.clone();
                copy_pivots.extend(pivot);
                let inner = Ctx {
                    track: ctx.track,
                    matrix: m,
                    size: [s.w, s.h],
                    opacity: opacity * copy_opacity,
                    visible: visible && copy_shows(copy_opacity) && is_finite(&m),
                    suffix: format!("{}#{i}", ctx.suffix),
                    reach: [carried[0] + moved[0], carried[1] + moved[1]],
                    pivots: copy_pivots,
                    shift: ctx.shift,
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

#[cfg(test)]
mod reach_tests {
    use fastframes_doc::Prop;

    use super::{NO_REACH_PROPS, REACH_PROPS};

    #[test]
    fn every_numeric_property_is_in_the_reach_or_listed_as_not() {
        for name in Prop::all_names() {
            let p = Prop::parse(&name).expect("names parse");
            if p.is_color() || matches!(p, Prop::Effect(..)) {
                // Colors cannot wiggle; effect fields are listed as a group.
                continue;
            }
            let reach = REACH_PROPS.contains(&p);
            let not = NO_REACH_PROPS.contains(&p);
            assert!(
                reach != not,
                "`{name}` must be in exactly one of REACH_PROPS and NO_REACH_PROPS"
            );
        }
    }
}
