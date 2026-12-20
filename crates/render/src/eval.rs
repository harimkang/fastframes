//! Evaluating animated properties at a point in time.

use fastframes_doc::{
    AnimValue, EffectField, Prop, Rgba, SAnim, SBackdrop, SClip, SCommon, SEffect, SFill, SKind,
    SNode, SShadow, SStroke, SWiggle, Ticks, EFFECT_LIMIT, REPEAT_FOREVER, TICKS_PER_SECOND,
};

use crate::ease::{ease, wiggle_noise};
use crate::stack::ChildBox;

/// The value of `prop` at `local` ticks from the node start.
///
/// Among the keyed animations of `prop`, the last one whose first key is at
/// or before `local` decides; before any has started, the first one's first
/// value holds. Without them the static value is the base. Every wiggle of
/// `prop` running at `local` is then added to a number; the caller clamps
/// the sum to the property's range.
pub fn value_at(anims: &[SAnim], prop: Prop, local: Ticks, static_value: AnimValue) -> AnimValue {
    let base = keyed_value_at(anims, prop, local, static_value);
    let AnimValue::Number(n) = base else {
        return base;
    };
    let mut shake = 0.0f64;
    for w in anims
        .iter()
        .filter(|a| a.prop == prop)
        .filter_map(|a| a.wiggle.as_ref())
    {
        shake += wiggle_offset(w, local);
    }
    if shake == 0.0 {
        base
    } else {
        AnimValue::Number((f64::from(n) + shake) as f32)
    }
}

/// What wiggle `w` adds at `local` ticks from the node start:
/// `amp * n(tau * freq) * env(tau)` within its span, exactly 0 outside.
pub(crate) fn wiggle_offset(w: &SWiggle, local: Ticks) -> f64 {
    let rel = local.0.saturating_sub(w.start.0);
    if rel < 0 || rel >= w.dur.0 {
        return 0.0;
    }
    let tps = TICKS_PER_SECOND as f64;
    let (tau, dur) = (rel as f64 / tps, w.dur.0 as f64 / tps);
    let env = if w.fade > 0.0 {
        smoothstep(tau / w.fade) * smoothstep((dur - tau) / w.fade)
    } else {
        1.0
    };
    w.amp * f64::from(wiggle_noise(w.seed, tau * w.freq)) * env
}

/// The number `prop` has at `local` without its wiggles (`v` when it has no
/// keyed animation), and the sum of the amplitudes of the wiggles of `prop`
/// running then: the value stays within `base ± reach`.
pub(crate) fn wiggle_span(anims: &[SAnim], prop: Prop, local: Ticks, v: f32) -> (f32, f32) {
    let base = number(keyed_value_at(anims, prop, local, AnimValue::Number(v)), v);
    let reach = anims
        .iter()
        .filter(|a| a.prop == prop)
        .filter_map(|a| a.wiggle.as_ref())
        .filter(|w| w.start <= local && local.0 < w.start.0.saturating_add(w.dur.0))
        .map(|w| w.amp)
        .sum::<f64>();
    (base, reach as f32)
}

/// `3x^2 - 2x^3` of `x` clamped to `0..=1`.
fn smoothstep(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// [`value_at`] without wiggles.
fn keyed_value_at(anims: &[SAnim], prop: Prop, local: Ticks, static_value: AnimValue) -> AnimValue {
    let mut first: Option<&SAnim> = None;
    let mut current: Option<&SAnim> = None;
    for a in anims
        .iter()
        .filter(|a| a.prop == prop && !a.keys.is_empty())
    {
        first.get_or_insert(a);
        if a.keys[0].t <= local {
            current = Some(a);
        }
    }
    match (current, first) {
        (Some(a), _) => sample_repeating(a, local),
        (None, Some(a)) => a.keys[0].value,
        (None, None) => static_value,
    }
}

/// Samples an animation that has started, playing it again as its `repeat`
/// says. Each play spans the first to the last key; with `yoyo` every
/// odd-numbered play runs backwards. After the last play the value holds
/// where that play ended.
fn sample_repeating(a: &SAnim, local: Ticks) -> AnimValue {
    let Some(repeat) = a.repeat else {
        return sample(a, local);
    };
    let (first, last) = (a.keys[0].t, a.keys[a.keys.len() - 1].t);
    let span = last.0 - first.0;
    if span <= 0 {
        return sample(a, local);
    }
    let plays = if repeat == REPEAT_FOREVER {
        i64::MAX
    } else {
        i64::from(repeat) + 1
    };
    let rel = local.0.saturating_sub(first.0).max(0);
    let (play, within) = (rel / span, rel % span);
    let backward = |k: i64| a.yoyo && k % 2 == 1;
    if play >= plays {
        return if backward(plays - 1) {
            a.keys[0].value
        } else {
            a.keys[a.keys.len() - 1].value
        };
    }
    let t = if backward(play) {
        last.0 - within
    } else {
        first.0 + within
    };
    sample(a, Ticks(t))
}

/// Samples one animation that has started; past its last key it holds.
fn sample(a: &SAnim, local: Ticks) -> AnimValue {
    let keys = &a.keys;
    // The first key after `local`; the segment ends there.
    let Some(i) = keys.iter().position(|k| k.t > local) else {
        return keys[keys.len() - 1].value;
    };
    if i == 0 {
        return keys[0].value;
    }
    let (k0, k1) = (&keys[i - 1], &keys[i]);
    let span = (k1.t.0 - k0.t.0) as f64;
    let p = if span > 0.0 {
        ((local.0 - k0.t.0) as f64 / span) as f32
    } else {
        1.0
    };
    lerp(k0.value, k1.value, ease(&k1.ease, p))
}

fn lerp(a: AnimValue, b: AnimValue, p: f32) -> AnimValue {
    match (a, b) {
        (AnimValue::Number(a), AnimValue::Number(b)) => AnimValue::Number(a + (b - a) * p),
        (AnimValue::Color(a), AnimValue::Color(b)) => AnimValue::Color(lerp_color(a, b, p)),
        // Mixed kinds cannot come out of the resolver; switch at the end.
        _ => {
            if p >= 1.0 {
                b
            } else {
                a
            }
        }
    }
}

/// Per-channel interpolation of non-premultiplied sRGB bytes, rounding half
/// away from zero and clamping overshoot.
fn lerp_color(a: Rgba, b: Rgba, p: f32) -> Rgba {
    let mut out = [0u8; 4];
    for c in 0..4 {
        let (x, y) = (a[c] as f32, b[c] as f32);
        out[c] = (x + (y - x) * p).round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn number(v: AnimValue, fallback: f32) -> f32 {
    match v {
        AnimValue::Number(n) if n.is_finite() => n,
        _ => fallback,
    }
}

fn color(v: AnimValue, fallback: Rgba) -> Rgba {
    match v {
        AnimValue::Color(c) => c,
        AnimValue::Number(_) => fallback,
    }
}

/// A clip shape with every value resolved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ClipShape {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
    },
    Ellipse {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Path(String),
}

/// Every geometric and paint property of a node at one time, with animations
/// applied. Sizes are resolved against the parent.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NodeState {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    /// For text without a box height, the height of the laid-out text.
    pub h: f32,
    /// The height comes from text layout rather than the box.
    pub auto_h: bool,
    pub translate: [f32; 2],
    pub scale: [f32; 2],
    /// Degrees, clockwise.
    pub rotate: f32,
    pub origin: [f32; 2],
    /// Clamped to `0..=1`.
    pub opacity: f32,
    pub clip: Option<ClipShape>,
    /// Shape fill, or the text color; an animated fill is always solid.
    pub fill: Option<SFill>,
    pub radius: f32,
    pub shadow: Option<SShadow>,
    /// The node's effects with animations applied and clamped to range.
    pub effects: Vec<SEffect>,
    pub backdrop: Option<SBackdrop>,
    /// The stroke of a shape or text node with animations applied.
    pub stroke: Option<SStroke>,
    /// A repeat's step between copies, `[x, y, rotate, scale, opacity]`,
    /// with animations applied and clamped to range; the identity step for
    /// every other node.
    pub offset: [f32; 5],
}

impl NodeState {
    /// Whether the node can put any pixel on screen at all.
    pub fn is_degenerate(&self) -> bool {
        !(self.w > 0.0 && (self.h > 0.0 || self.auto_h))
            || self.scale[0] == 0.0
            || self.scale[1] == 0.0
            || self.opacity <= 0.0
            || match &self.clip {
                Some(ClipShape::Rect { w, h, .. } | ClipShape::Ellipse { w, h, .. }) => {
                    !(*w > 0.0 && *h > 0.0)
                }
                _ => false,
            }
    }
}

/// The node's own box size at `t` on each axis where its box gives one
/// (statically or by an animation); `None` where it does not.
pub(crate) fn explicit_size(node: &SNode, t: Ticks) -> [Option<f32>; 2] {
    let local = Ticks(t.0 - node.start.0);
    let c = &node.common;
    let anims = &c.anims;
    let axis = |v: Option<f32>, prop: Prop| {
        if v.is_none() && !has_anim(anims, prop) {
            return None;
        }
        let v0 = v.unwrap_or(0.0);
        Some(number(
            value_at(anims, prop, local, AnimValue::Number(v0)),
            v0,
        ))
    };
    [axis(c.boxx.w, Prop::BoxW), axis(c.boxx.h, Prop::BoxH)]
}

/// Whether the node sizes itself to its content on each axis that its box
/// leaves open: text (width and height), captions (height) and stacks.
fn content_axes(node: &SNode) -> [bool; 2] {
    match node.kind {
        SKind::Text(_) | SKind::Stack(_) => [true, true],
        SKind::Captions(_) => [false, true],
        _ => [false, false],
    }
}

/// Evaluates `node` at absolute scene time `t` inside a parent of size
/// `parent`.
///
/// A node that sizes itself to its content (text, stacks) takes `content`,
/// its content size `[w, h]`, on each axis its box leaves open, or 0 when
/// it is not known yet. A stack child gets its box from the stack instead:
/// `over` replaces its `box` (position and size); a motion path still
/// moves it.
pub(crate) fn node_state(
    node: &SNode,
    t: Ticks,
    parent: [f32; 2],
    over: Option<&ChildBox>,
    content: Option<[f32; 2]>,
) -> NodeState {
    let local = Ticks(t.0 - node.start.0);
    let c: &SCommon = &node.common;
    let anims = &c.anims;
    let num = |prop: Prop, v: f32| number(value_at(anims, prop, local, AnimValue::Number(v)), v);

    let open = content_axes(node);
    let auto = [
        open[0] && c.boxx.w.is_none() && !has_anim(anims, Prop::BoxW),
        open[1] && c.boxx.h.is_none() && !has_anim(anims, Prop::BoxH),
    ];
    // Text: the height comes from the laid-out text.
    let auto_h =
        over.is_none() && auto[1] && matches!(node.kind, SKind::Text(_) | SKind::Captions(_));
    let fallback = |axis: usize| {
        if auto[axis] {
            content.map_or(0.0, |s| s[axis])
        } else {
            parent[axis]
        }
    };
    let (w, h) = match over {
        Some(b) => (b.w, b.h),
        None => (
            num(Prop::BoxW, c.boxx.w.unwrap_or_else(|| fallback(0))),
            num(Prop::BoxH, c.boxx.h.unwrap_or_else(|| fallback(1))),
        ),
    };

    let sx = num(Prop::TransformScale, c.transform.scale[0]);
    let sy = num(Prop::TransformScale, c.transform.scale[1]);
    let scale = [
        num(Prop::TransformScaleX, sx),
        num(Prop::TransformScaleY, sy),
    ];

    let clip = c.clip.as_ref().map(|clip| match clip {
        SClip::Rect {
            x,
            y,
            w: cw,
            h: ch,
            radius,
        } => ClipShape::Rect {
            x: num(Prop::ClipX, *x),
            y: num(Prop::ClipY, *y),
            w: num(Prop::ClipW, cw.unwrap_or(w)),
            h: num(Prop::ClipH, ch.unwrap_or(h)),
            radius: num(Prop::ClipRadius, *radius).max(0.0),
        },
        SClip::Ellipse { x, y, w: cw, h: ch } => ClipShape::Ellipse {
            x: num(Prop::ClipX, *x),
            y: num(Prop::ClipY, *y),
            w: num(Prop::ClipW, cw.unwrap_or(w)),
            h: num(Prop::ClipH, ch.unwrap_or(h)),
        },
        SClip::Path { d } => ClipShape::Path(d.clone()),
    });

    let (fill, radius, shadow) = match &node.kind {
        SKind::Rect {
            fill,
            radius,
            shadow,
            ..
        } => (
            shape_fill(anims, local, fill),
            num(Prop::Radius, *radius),
            shape_shadow(anims, local, shadow),
        ),
        SKind::Ellipse { fill, shadow, .. } | SKind::Path { fill, shadow, .. } => (
            shape_fill(anims, local, fill),
            0.0,
            shape_shadow(anims, local, shadow),
        ),
        SKind::Image { radius, .. } => (None, num(Prop::Radius, *radius), None),
        SKind::Stack(st) => (
            shape_fill(anims, local, &st.fill),
            num(Prop::Radius, st.radius),
            shape_shadow(anims, local, &st.shadow),
        ),
        // Text: the fill is always a solid color.
        SKind::Text(fastframes_doc::SText { props, .. })
        | SKind::Captions(fastframes_doc::SCaptions { props, .. }) => (
            Some(SFill::Solid(color(
                value_at(anims, Prop::Fill, local, AnimValue::Color(props.fill)),
                props.fill,
            ))),
            0.0,
            shape_shadow(anims, local, &props.shadow),
        ),
        _ => (None, 0.0, None),
    };

    let (mut x, mut y) = match over {
        Some(b) => (b.x, b.y),
        None => (num(Prop::BoxX, c.boxx.x), num(Prop::BoxY, c.boxx.y)),
    };
    let mut rotate = num(Prop::TransformRotate, c.transform.rotate);
    let origin = c.transform.origin;
    if let Some(m) = &c.motion {
        let progress = num(Prop::MotionProgress, m.progress).clamp(0.0, 1.0);
        if let Some((p, angle)) = crate::motion::motion_point(m, progress) {
            // The origin point lands on the path: box.x/y give way to it.
            x = p[0] - origin[0] * w;
            y = p[1] - origin[1] * h;
            if m.rotate {
                rotate += angle;
            }
        }
    }

    NodeState {
        x,
        y,
        w,
        h,
        auto_h,
        translate: [
            num(Prop::TransformTranslateX, c.transform.translate[0]),
            num(Prop::TransformTranslateY, c.transform.translate[1]),
        ],
        scale,
        rotate,
        origin,
        opacity: num(Prop::Opacity, c.opacity).clamp(0.0, 1.0),
        clip,
        fill,
        radius: radius.max(0.0),
        shadow,
        effects: effects_at(anims, local, &c.effects),
        backdrop: c.backdrop.map(|b| backdrop_at(anims, local, b)),
        stroke: stroke_of(&node.kind).map(|st| stroke_at(anims, local, st)),
        offset: match &node.kind {
            SKind::Repeat(r) => offset_at(anims, local, r.offset),
            _ => [0.0, 0.0, 0.0, 1.0, 1.0],
        },
    }
}

/// A repeat's offset at `local`: scale and opacity are clamped to their
/// ranges, positions and angles to [`EFFECT_LIMIT`].
fn offset_at(anims: &[SAnim], local: Ticks, offset: [f32; 5]) -> [f32; 5] {
    let props = [
        Prop::OffsetX,
        Prop::OffsetY,
        Prop::OffsetRotate,
        Prop::OffsetScale,
        Prop::OffsetOpacity,
    ];
    let ranges = [
        (-EFFECT_LIMIT, EFFECT_LIMIT),
        (-EFFECT_LIMIT, EFFECT_LIMIT),
        (-EFFECT_LIMIT, EFFECT_LIMIT),
        (0.0, EFFECT_LIMIT),
        (0.0, 1.0),
    ];
    let mut out = offset;
    for k in 0..5 {
        let v = number(
            value_at(anims, props[k], local, AnimValue::Number(offset[k])),
            offset[k],
        );
        out[k] = ranged(v, Some(ranges[k]));
    }
    out
}

fn stroke_of(kind: &SKind) -> Option<&SStroke> {
    match kind {
        SKind::Rect { stroke, .. } | SKind::Ellipse { stroke, .. } | SKind::Path { stroke, .. } => {
            stroke.as_ref()
        }
        SKind::Stack(st) => st.stroke.as_ref(),
        SKind::Text(t) => t.props.stroke.as_ref(),
        SKind::Captions(c) => c.props.stroke.as_ref(),
        _ => None,
    }
}

/// The stroke at `local`; trims are clamped to `0..=1` and the width to
/// zero or more.
fn stroke_at(anims: &[SAnim], local: Ticks, st: &SStroke) -> SStroke {
    let mut out = st.clone();
    if anims.is_empty() {
        return out;
    }
    let num = |prop: Prop, v: f32| number(value_at(anims, prop, local, AnimValue::Number(v)), v);
    out.width = num(Prop::StrokeWidth, st.width).max(0.0);
    out.color = color(
        value_at(anims, Prop::StrokeColor, local, AnimValue::Color(st.color)),
        st.color,
    );
    out.dash_offset = num(Prop::StrokeDashOffset, st.dash_offset);
    for (k, prop) in [
        Prop::StrokeTrimStart,
        Prop::StrokeTrimEnd,
        Prop::StrokeTrimOffset,
    ]
    .into_iter()
    .enumerate()
    {
        out.trim[k] = num(prop, st.trim[k]).clamp(0.0, 1.0);
    }
    out
}

/// A number animated within `range`: easing overshoot is clamped.
fn ranged(v: f32, range: Option<(f32, f32)>) -> f32 {
    match range {
        Some((lo, hi)) => v.clamp(lo, hi),
        None => v,
    }
}

fn effects_at(anims: &[SAnim], local: Ticks, effects: &[SEffect]) -> Vec<SEffect> {
    if anims.is_empty() {
        return effects.to_vec();
    }
    effects
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let i = i as u8;
            let num = |f: EffectField, v: f32| {
                let n = number(
                    value_at(anims, Prop::Effect(i, f), local, AnimValue::Number(v)),
                    v,
                );
                ranged(n, e.range(f))
            };
            match *e {
                SEffect::Blur(r) => SEffect::Blur(num(EffectField::Radius, r)),
                SEffect::Brightness(a) => SEffect::Brightness(num(EffectField::Amount, a)),
                SEffect::Contrast(a) => SEffect::Contrast(num(EffectField::Amount, a)),
                SEffect::Saturate(a) => SEffect::Saturate(num(EffectField::Amount, a)),
                SEffect::Grayscale(a) => SEffect::Grayscale(num(EffectField::Amount, a)),
                SEffect::Invert(a) => SEffect::Invert(num(EffectField::Amount, a)),
                SEffect::Sepia(a) => SEffect::Sepia(num(EffectField::Amount, a)),
                SEffect::HueRotate(d) => SEffect::HueRotate(num(EffectField::Deg, d)),
                SEffect::DropShadow(s) => SEffect::DropShadow(SShadow {
                    dx: num(EffectField::Dx, s.dx),
                    dy: num(EffectField::Dy, s.dy),
                    blur: num(EffectField::Blur, s.blur),
                    color: color(
                        value_at(
                            anims,
                            Prop::Effect(i, EffectField::Color),
                            local,
                            AnimValue::Color(s.color),
                        ),
                        s.color,
                    ),
                }),
            }
        })
        .collect()
}

fn backdrop_at(anims: &[SAnim], local: Ticks, b: SBackdrop) -> SBackdrop {
    let num = |prop: Prop, v: f32, hi: f32| {
        number(value_at(anims, prop, local, AnimValue::Number(v)), v).clamp(0.0, hi)
    };
    SBackdrop {
        blur: num(Prop::BackdropBlur, b.blur, 250.0),
        brightness: num(Prop::BackdropBrightness, b.brightness, 10.0),
        saturate: num(Prop::BackdropSaturate, b.saturate, 10.0),
    }
}

pub(crate) fn has_anim(anims: &[SAnim], prop: Prop) -> bool {
    anims.iter().any(|a| a.prop == prop && a.animates())
}

fn shape_fill(anims: &[SAnim], local: Ticks, fill: &Option<SFill>) -> Option<SFill> {
    if !has_anim(anims, Prop::Fill) {
        return fill.clone();
    }
    let base = match fill {
        Some(SFill::Solid(c)) => *c,
        _ => [0, 0, 0, 0],
    };
    Some(SFill::Solid(color(
        value_at(anims, Prop::Fill, local, AnimValue::Color(base)),
        base,
    )))
}

fn shape_shadow(anims: &[SAnim], local: Ticks, shadow: &Option<SShadow>) -> Option<SShadow> {
    let s = (*shadow)?;
    let num = |prop: Prop, v: f32| number(value_at(anims, prop, local, AnimValue::Number(v)), v);
    Some(SShadow {
        dx: num(Prop::ShadowDx, s.dx),
        dy: num(Prop::ShadowDy, s.dy),
        blur: num(Prop::ShadowBlur, s.blur).max(0.0),
        color: color(
            value_at(anims, Prop::ShadowColor, local, AnimValue::Color(s.color)),
            s.color,
        ),
    })
}
