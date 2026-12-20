//! Lowering of `animate` lists to keyframe lists.

use serde_json::Value;

use crate::diag::Diagnostic;
use crate::model::{Anim, AnimAt, KeyframeAnim, Prop, Tween, WiggleAnim};
use crate::model::{AnimRepeat, MAX_ANIM_REPEAT};
use crate::scene::{
    AnimValue, Easing, SAnim, SClip, SCommon, SKey, SKind, SStroke, STextProps, SWiggle,
    EFFECT_LIMIT, REPEAT_FOREVER,
};
use crate::syntax::{is_wiggle_freq, parse_color, parse_easing, MAX_WIGGLE_AMP, MAX_WIGGLE_FREQ};
use crate::time::{parse_local_at, Fps, LocalAt, Ticks};

use super::flatten::Entry;

/// What an animation may touch and what its omitted `from` means.
pub(crate) enum Target<'a> {
    /// A node's own animations.
    Node {
        common: &'a SCommon,
        kind: &'a SKind,
    },
    /// A stagger's per-unit animations: opacity and transform only, starting
    /// from the neutral values.
    Stagger,
}

pub(crate) fn kind_name(kind: &SKind) -> &'static str {
    match kind {
        SKind::Rect { .. } => "rect",
        SKind::Ellipse { .. } => "ellipse",
        SKind::Path { .. } => "path",
        SKind::Text(_) => "text",
        SKind::Captions(_) => "captions",
        SKind::Image { .. } => "image",
        SKind::Video(_) => "video",
        SKind::Audio(_) => "audio",
        SKind::Html(_) => "html",
        SKind::Group { .. } => "group",
        SKind::Repeat(_) => "repeat",
        SKind::Stack(_) => "stack",
        SKind::External { .. } => "external",
    }
}

fn is_transform_prop(prop: Prop) -> bool {
    matches!(
        prop,
        Prop::TransformTranslateX
            | Prop::TransformTranslateY
            | Prop::TransformScale
            | Prop::TransformScaleX
            | Prop::TransformScaleY
            | Prop::TransformRotate
    )
}

fn text_props(kind: &SKind) -> Option<&STextProps> {
    match kind {
        SKind::Text(t) => Some(&t.props),
        SKind::Captions(c) => Some(&c.props),
        _ => None,
    }
}

/// The node's stroke, on shapes, stacks and text.
fn stroke_of(kind: &SKind) -> Option<&SStroke> {
    match kind {
        SKind::Rect { stroke, .. } | SKind::Ellipse { stroke, .. } | SKind::Path { stroke, .. } => {
            stroke.as_ref()
        }
        SKind::Stack(st) => st.stroke.as_ref(),
        _ => text_props(kind).and_then(|p| p.stroke.as_ref()),
    }
}

/// Shapes and stacks: nodes whose stroke follows an outline, so it can be
/// dashed and trimmed.
fn is_shape(kind: &SKind) -> bool {
    matches!(
        kind,
        SKind::Rect { .. } | SKind::Ellipse { .. } | SKind::Path { .. } | SKind::Stack(_)
    )
}

fn has_shadow(kind: &SKind) -> bool {
    match kind {
        SKind::Rect { shadow, .. } | SKind::Ellipse { shadow, .. } | SKind::Path { shadow, .. } => {
            shadow.is_some()
        }
        SKind::Stack(st) => st.shadow.is_some(),
        _ => text_props(kind).is_some_and(|p| p.shadow.is_some()),
    }
}

/// Whether `prop` can be animated on this target.
fn check_prop(target: &Target<'_>, prop: Prop) -> Result<(), String> {
    let (common, kind) = match target {
        Target::Stagger => {
            return if prop == Prop::Opacity || is_transform_prop(prop) {
                Ok(())
            } else {
                Err("stagger animations may only animate `opacity` and `transform.*`".into())
            };
        }
        Target::Node { common, kind } => (*common, *kind),
    };
    let name = kind_name(kind);
    let not_for = |what: &str| {
        format!(
            "`{}` cannot be animated on a {name}: {what}",
            prop_name(prop)
        )
    };
    match prop {
        Prop::Opacity
        | Prop::BoxX
        | Prop::BoxY
        | Prop::BoxW
        | Prop::BoxH
        | Prop::TransformTranslateX
        | Prop::TransformTranslateY
        | Prop::TransformScale
        | Prop::TransformScaleX
        | Prop::TransformScaleY
        | Prop::TransformRotate => Ok(()),
        Prop::ClipX | Prop::ClipY | Prop::ClipW | Prop::ClipH => match common.clip {
            Some(SClip::Rect { .. } | SClip::Ellipse { .. }) => Ok(()),
            Some(SClip::Path { .. }) => Err(not_for("path clips have no x/y/w/h")),
            None => Err(not_for("the node has no `clip`")),
        },
        Prop::ClipRadius => match common.clip {
            Some(SClip::Rect { .. }) => Ok(()),
            Some(_) => Err(not_for("only rect clips have a radius")),
            None => Err(not_for("the node has no `clip`")),
        },
        Prop::Fill => match kind {
            SKind::Rect { fill, .. } | SKind::Ellipse { fill, .. } | SKind::Path { fill, .. } => {
                match fill {
                    None | Some(crate::scene::SFill::Solid(_)) => Ok(()),
                    Some(_) => Err(not_for("its fill is a gradient; only solid colors animate")),
                }
            }
            SKind::Stack(st) => match st.fill {
                None | Some(crate::scene::SFill::Solid(_)) => Ok(()),
                Some(_) => Err(not_for("its fill is a gradient; only solid colors animate")),
            },
            SKind::Text(_) | SKind::Captions(_) => Ok(()),
            _ => Err(not_for("it has no fill")),
        },
        Prop::Size => {
            if text_props(kind).is_some() {
                Ok(())
            } else {
                Err(not_for("only text and captions have a size"))
            }
        }
        Prop::Radius => match kind {
            SKind::Rect { .. } | SKind::Image { .. } | SKind::Stack(_) => Ok(()),
            _ => Err(not_for("only rect, image and stack have a radius")),
        },
        Prop::ShadowDx | Prop::ShadowDy | Prop::ShadowBlur | Prop::ShadowColor => {
            if has_shadow(kind) {
                Ok(())
            } else {
                Err(not_for("the node has no `shadow`"))
            }
        }
        Prop::BackdropBlur | Prop::BackdropBrightness | Prop::BackdropSaturate => {
            if common.backdrop.is_some() {
                Ok(())
            } else {
                Err(not_for("the node has no `backdrop`"))
            }
        }
        Prop::StrokeWidth | Prop::StrokeColor => match stroke_of(kind) {
            Some(_) => Ok(()),
            None => Err(not_for("the node has no `stroke`")),
        },
        Prop::StrokeDashOffset
        | Prop::StrokeTrimStart
        | Prop::StrokeTrimEnd
        | Prop::StrokeTrimOffset => {
            if !is_shape(kind) {
                Err(not_for(
                    "dash and trim are only for rect, ellipse, path and stack strokes",
                ))
            } else if stroke_of(kind).is_none() {
                Err(not_for("the node has no `stroke`"))
            } else {
                Ok(())
            }
        }
        Prop::MotionProgress => match common.motion {
            Some(_) => Ok(()),
            None => Err(not_for("the node has no `motion`")),
        },
        Prop::OffsetX
        | Prop::OffsetY
        | Prop::OffsetRotate
        | Prop::OffsetScale
        | Prop::OffsetOpacity => match kind {
            SKind::Repeat(_) => Ok(()),
            _ => Err(not_for("only repeat nodes have an `offset`")),
        },
        Prop::Gap => match kind {
            SKind::Stack(_) => Ok(()),
            _ => Err(not_for("only stack nodes have a `gap`")),
        },
        Prop::Effect(i, field) => match common.effects.get(i as usize) {
            None => Err(not_for(&format!(
                "the node has {} effect(s), so there is no effect {i}",
                common.effects.len()
            ))),
            Some(effect) if !effect.fields().contains(&field) => Err(not_for(&format!(
                "effect {i} is `{}`, which has no `{}`",
                effect.type_name(),
                field.name()
            ))),
            Some(_) => Ok(()),
        },
    }
}

pub(crate) fn prop_name(prop: Prop) -> String {
    prop.name()
}

/// The range an animated value of `prop` must stay within, when it has one.
fn prop_range(target: &Target<'_>, prop: Prop) -> Option<(f32, f32)> {
    match (target, prop) {
        (_, Prop::Opacity) => Some((0.0, 1.0)),
        (Target::Node { common, .. }, Prop::Effect(i, field)) => {
            common.effects.get(i as usize)?.range(field)
        }
        (_, Prop::BackdropBlur) => Some((0.0, 250.0)),
        (
            _,
            Prop::StrokeTrimStart
            | Prop::StrokeTrimEnd
            | Prop::StrokeTrimOffset
            | Prop::MotionProgress,
        ) => Some((0.0, 1.0)),
        (_, Prop::BackdropBrightness | Prop::BackdropSaturate) => Some((0.0, 10.0)),
        (_, Prop::OffsetOpacity) => Some((0.0, 1.0)),
        (_, Prop::OffsetScale | Prop::Gap) => Some((0.0, EFFECT_LIMIT)),
        (_, Prop::OffsetX | Prop::OffsetY | Prop::OffsetRotate) => {
            Some((-EFFECT_LIMIT, EFFECT_LIMIT))
        }
        _ => None,
    }
}

/// The value `prop` has without animation, when there is one.
fn static_value(target: &Target<'_>, prop: Prop) -> Option<AnimValue> {
    let num = |v: f32| Some(AnimValue::Number(v));
    let (common, kind) = match target {
        Target::Stagger => {
            return match prop {
                Prop::Opacity
                | Prop::TransformScale
                | Prop::TransformScaleX
                | Prop::TransformScaleY => num(1.0),
                Prop::TransformTranslateX | Prop::TransformTranslateY | Prop::TransformRotate => {
                    num(0.0)
                }
                _ => None,
            };
        }
        Target::Node { common, kind } => (*common, *kind),
    };
    match prop {
        Prop::Opacity => num(common.opacity),
        Prop::BoxX => num(common.boxx.x),
        Prop::BoxY => num(common.boxx.y),
        Prop::BoxW => common.boxx.w.and_then(num),
        Prop::BoxH => common.boxx.h.and_then(num),
        Prop::TransformTranslateX => num(common.transform.translate[0]),
        Prop::TransformTranslateY => num(common.transform.translate[1]),
        Prop::TransformScale => {
            let s = common.transform.scale;
            (s[0] == s[1]).then_some(s[0]).and_then(num)
        }
        Prop::TransformScaleX => num(common.transform.scale[0]),
        Prop::TransformScaleY => num(common.transform.scale[1]),
        Prop::TransformRotate => num(common.transform.rotate),
        Prop::Fill => match kind {
            SKind::Rect { fill, .. } | SKind::Ellipse { fill, .. } | SKind::Path { fill, .. } => {
                match fill {
                    Some(crate::scene::SFill::Solid(c)) => Some(AnimValue::Color(*c)),
                    _ => None,
                }
            }
            SKind::Stack(st) => match st.fill {
                Some(crate::scene::SFill::Solid(c)) => Some(AnimValue::Color(c)),
                _ => None,
            },
            _ => text_props(kind).map(|p| AnimValue::Color(p.fill)),
        },
        Prop::Size => text_props(kind).and_then(|p| num(p.size)),
        Prop::Radius => match kind {
            SKind::Rect { radius, .. } | SKind::Image { radius, .. } => num(*radius),
            SKind::Stack(st) => num(st.radius),
            _ => None,
        },
        Prop::ClipX | Prop::ClipY | Prop::ClipW | Prop::ClipH | Prop::ClipRadius => {
            match (&common.clip, prop) {
                (Some(SClip::Rect { x, .. } | SClip::Ellipse { x, .. }), Prop::ClipX) => num(*x),
                (Some(SClip::Rect { y, .. } | SClip::Ellipse { y, .. }), Prop::ClipY) => num(*y),
                (Some(SClip::Rect { w, .. } | SClip::Ellipse { w, .. }), Prop::ClipW) => {
                    w.and_then(num)
                }
                (Some(SClip::Rect { h, .. } | SClip::Ellipse { h, .. }), Prop::ClipH) => {
                    h.and_then(num)
                }
                (Some(SClip::Rect { radius, .. }), Prop::ClipRadius) => num(*radius),
                _ => None,
            }
        }
        Prop::ShadowDx | Prop::ShadowDy | Prop::ShadowBlur | Prop::ShadowColor => {
            let shadow = match kind {
                SKind::Rect { shadow, .. }
                | SKind::Ellipse { shadow, .. }
                | SKind::Path { shadow, .. } => shadow.as_ref(),
                SKind::Stack(st) => st.shadow.as_ref(),
                _ => text_props(kind).and_then(|p| p.shadow.as_ref()),
            }?;
            match prop {
                Prop::ShadowDx => num(shadow.dx),
                Prop::ShadowDy => num(shadow.dy),
                Prop::ShadowBlur => num(shadow.blur),
                _ => Some(AnimValue::Color(shadow.color)),
            }
        }
        Prop::BackdropBlur => common.backdrop.and_then(|b| num(b.blur)),
        Prop::BackdropBrightness => common.backdrop.and_then(|b| num(b.brightness)),
        Prop::BackdropSaturate => common.backdrop.and_then(|b| num(b.saturate)),
        Prop::StrokeWidth => stroke_of(kind).and_then(|s| num(s.width)),
        Prop::StrokeColor => stroke_of(kind).map(|s| AnimValue::Color(s.color)),
        Prop::StrokeDashOffset => stroke_of(kind).and_then(|s| num(s.dash_offset)),
        Prop::StrokeTrimStart => stroke_of(kind).and_then(|s| num(s.trim[0])),
        Prop::StrokeTrimEnd => stroke_of(kind).and_then(|s| num(s.trim[1])),
        Prop::StrokeTrimOffset => stroke_of(kind).and_then(|s| num(s.trim[2])),
        Prop::MotionProgress => common.motion.as_ref().and_then(|m| num(m.progress)),
        Prop::OffsetX
        | Prop::OffsetY
        | Prop::OffsetRotate
        | Prop::OffsetScale
        | Prop::OffsetOpacity => match kind {
            SKind::Repeat(r) => num(r.offset[prop.offset_index()?]),
            _ => None,
        },
        Prop::Gap => match kind {
            SKind::Stack(st) => num(st.gap),
            _ => None,
        },
        Prop::Effect(i, field) => common.effects.get(i as usize)?.value(field),
    }
}

/// Why a value was rejected: a malformed color is `invalid_color`, a number
/// outside the range of an effect or backdrop field `invalid_value`, anything
/// else `invalid_keyframes`.
enum ValueError {
    Color(String),
    Range(String),
    Other(String),
}

fn anim_value(prop: Prop, v: &Value, range: Option<(f32, f32)>) -> Result<AnimValue, ValueError> {
    if prop.is_color() {
        let s = v.as_str().ok_or_else(|| {
            ValueError::Other(format!(
                "`{}` animates colors, but the value is {v}",
                prop_name(prop)
            ))
        })?;
        return parse_color(s)
            .map(AnimValue::Color)
            .map_err(ValueError::Color);
    }
    let n = v.as_f64().filter(|n| n.is_finite()).ok_or_else(|| {
        ValueError::Other(format!(
            "`{}` animates numbers, but the value is {v}",
            prop_name(prop)
        ))
    })?;
    if prop == Prop::Opacity && !(0.0..=1.0).contains(&n) {
        return Err(ValueError::Other(format!(
            "opacity must be within 0..=1, got {n}"
        )));
    }
    if let Some((lo, hi)) = range {
        if !(f64::from(lo)..=f64::from(hi)).contains(&n) {
            return Err(ValueError::Range(format!(
                "`{}` must be within {}..={}, got {}",
                prop.name(),
                super::compact(f64::from(lo)),
                super::compact(f64::from(hi)),
                super::compact(n)
            )));
        }
    }
    Ok(AnimValue::Number(n as f32))
}

pub(crate) struct Lowering<'a> {
    pub entry: &'a Entry,
    /// Pointer suffix of the animation list, e.g. `/animate`.
    pub base: String,
    /// The node's duration.
    pub duration: Ticks,
    pub fps: Fps,
    pub target: Target<'a>,
}

impl Lowering<'_> {
    pub fn lower(&self, anims: &[Anim], diags: &mut Vec<Diagnostic>) -> Vec<SAnim> {
        let mut out = Vec::new();
        for (k, anim) in anims.iter().enumerate() {
            let at = format!("{}/{k}", self.base);
            let lowered = match anim {
                Anim::Tween(t) => self.tween(t, &at, diags),
                Anim::Keyframes(kf) => self.keyframes(kf, &at, diags),
                Anim::Wiggle(w) => {
                    // A wiggle shakes around a value: the static one, or a
                    // tween's or keyframes' of the same property.
                    let keyed = anims.iter().any(|a| match a {
                        Anim::Tween(t) => t.prop == w.prop,
                        Anim::Keyframes(kf) => kf.prop == w.prop,
                        Anim::Wiggle(_) => false,
                    });
                    self.wiggle(w, keyed, &at, diags)
                }
            };
            out.extend(lowered);
        }
        out
    }

    fn fail(
        &self,
        diags: &mut Vec<Diagnostic>,
        code: &str,
        field: String,
        message: String,
        next: &str,
    ) {
        let message = if code == "invalid_keyframes" {
            format!("animation of \"{}\": {message}", self.entry.id)
        } else {
            message
        };
        diags.push(self.entry.error(code, &field, message, next));
    }

    fn check_prop(&self, prop: Prop, at: &str, diags: &mut Vec<Diagnostic>) -> bool {
        match check_prop(&self.target, prop) {
            Ok(()) => true,
            Err(message) => {
                let next = match self.target {
                    Target::Stagger => "Animate `opacity` or a `transform.*` property.",
                    Target::Node { .. } => {
                        "Animate a property this node has, or add the static value first."
                    }
                };
                self.fail(
                    diags,
                    "invalid_anim_prop",
                    format!("{at}/prop"),
                    message,
                    next,
                );
                false
            }
        }
    }

    fn value(
        &self,
        prop: Prop,
        v: &Value,
        field: String,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<AnimValue> {
        match anim_value(prop, v, prop_range(&self.target, prop)) {
            Ok(v) => Some(v),
            Err(ValueError::Range(why)) => {
                self.fail(
                    diags,
                    "invalid_value",
                    field,
                    format!("animation of \"{}\": {why}", self.entry.id),
                    "Keep animated values within the property's range.",
                );
                None
            }
            Err(ValueError::Color(why)) => {
                self.fail(
                    diags,
                    "invalid_color",
                    field,
                    why,
                    "Write the color as #rgb, #rrggbb or #rrggbbaa.",
                );
                None
            }
            Err(ValueError::Other(why)) => {
                self.fail(
                    diags,
                    "invalid_keyframes",
                    field,
                    why,
                    "Fix the animated value.",
                );
                None
            }
        }
    }

    fn ease(
        &self,
        e: &Option<crate::model::Ease>,
        field: String,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Easing> {
        match e {
            None => Some(Easing::Linear),
            Some(e) => match parse_easing(e) {
                Ok(e) => Some(e),
                Err(why) => {
                    self.fail(
                        diags,
                        "invalid_keyframes",
                        field,
                        why,
                        "Use a valid easing.",
                    );
                    None
                }
            },
        }
    }

    /// Half a frame of slack: a node's end snaps to the frame grid, so an
    /// animation written against the unsnapped length may overshoot slightly.
    fn slack(&self) -> i64 {
        self.fps.frame_ticks().map_or(0, |f| f / 2)
    }

    fn in_range(&self, t: Ticks) -> Option<Ticks> {
        if t.0 < 0 {
            return None;
        }
        if t <= self.duration {
            return Some(t);
        }
        (t.0 <= self.duration.0 + self.slack()).then_some(self.duration)
    }

    fn tween(&self, t: &Tween, at: &str, diags: &mut Vec<Diagnostic>) -> Option<SAnim> {
        if !self.check_prop(t.prop, at, diags) {
            return None;
        }
        let mut ok = true;
        let to = self.value(t.prop, &t.to, format!("{at}/to"), diags);
        let from = match &t.from {
            Some(v) => self.value(t.prop, v, format!("{at}/from"), diags),
            None => {
                let s = static_value(&self.target, t.prop);
                if s.is_none() {
                    self.fail(
                        diags,
                        "invalid_keyframes",
                        at.to_string(),
                        format!("`{}` has no static value to start from", prop_name(t.prop)),
                        "Give the animation a `from` value.",
                    );
                }
                s
            }
        };
        let ease = self.ease(&t.ease, format!("{at}/ease"), diags);
        if !(t.dur.is_finite() && t.dur > 0.0) {
            self.fail(
                diags,
                "invalid_keyframes",
                format!("{at}/dur"),
                format!("animation `dur` must be above zero, got {}", t.dur),
                "Give the animation a positive `dur`.",
            );
            ok = false;
        }
        let start = match self.start(&t.at, at, diags) {
            Some(s) => s,
            None => {
                ok = false;
                None
            }
        };
        let (Some(to), Some(from), Some(ease), true) = (to, from, ease, ok) else {
            return None;
        };
        let Some(t0) = start else {
            self.fail(
                diags,
                "invalid_keyframes",
                format!("{at}/at"),
                "the animation starts before the node does".to_string(),
                "Use a start inside the node's duration.",
            );
            return None;
        };
        let t1 = t0 + super::ticks(t.dur);
        let (Some(t0), Some(t1)) = (self.in_range(t0), self.in_range(t1)) else {
            self.fail(
                diags,
                "invalid_keyframes",
                at.to_string(),
                format!(
                    "the animation runs from {:.3} s to {:.3} s, outside the node's 0..{:.3} s",
                    t0.seconds(),
                    t1.seconds(),
                    self.duration.seconds()
                ),
                "Shorten the animation, move it earlier, or lengthen the node.",
            );
            return None;
        };
        let keys = vec![
            SKey {
                t: t0,
                value: from,
                ease: Easing::Linear,
            },
            SKey {
                t: t1,
                value: to,
                ease,
            },
        ];
        let repeat = self.repeat(&t.repeat, at, &keys, diags).ok()?;
        Some(SAnim {
            prop: t.prop,
            keys,
            repeat,
            yoyo: t.yoyo.unwrap_or(false),
            wiggle: None,
        })
    }

    /// The lowered `repeat` of an animation with `keys`: `None` without one,
    /// [`REPEAT_FOREVER`] for `"forever"`. Repeating needs keys that span
    /// some time (`invalid_repeat`).
    fn repeat(
        &self,
        r: &Option<AnimRepeat>,
        at: &str,
        keys: &[SKey],
        diags: &mut Vec<Diagnostic>,
    ) -> Result<Option<u32>, ()> {
        let n = match r {
            None => return Ok(None),
            Some(AnimRepeat::Forever(_)) => REPEAT_FOREVER,
            Some(AnimRepeat::Times(n)) if *n > MAX_ANIM_REPEAT => {
                self.fail(
                    diags,
                    "invalid_value",
                    format!("{at}/repeat"),
                    format!(
                        "animation of \"{}\": `repeat` must be within 0..={MAX_ANIM_REPEAT} or \"forever\", got {n}",
                        self.entry.id
                    ),
                    "Use a smaller count, or \"forever\" to repeat until the node ends.",
                );
                return Err(());
            }
            Some(AnimRepeat::Times(n)) => *n,
        };
        let span = match (keys.first(), keys.last()) {
            (Some(a), Some(b)) => b.t - a.t,
            _ => Ticks(0),
        };
        if span.0 <= 0 {
            self.fail(
                diags,
                "invalid_repeat",
                format!("{at}/repeat"),
                format!(
                    "animation of \"{}\" repeats, but its keys span no time, so there is nothing to play again",
                    self.entry.id
                ),
                "Give the keyframes different times, or remove `repeat`.",
            );
            return Err(());
        }
        Ok(Some(n))
    }

    /// Resolves a local `at` to ticks from the node start; `None` when it
    /// lands before the node.
    fn local_at(&self, l: LocalAt) -> Option<Ticks> {
        let t = match l {
            LocalAt::Seconds(s) => super::ticks(s),
            LocalAt::FromStart(n) => super::ticks(n),
            LocalAt::FromEnd(n) => self.duration - super::ticks(n),
        };
        (t.0 >= 0).then_some(t)
    }

    fn keyframes(&self, kf: &KeyframeAnim, at: &str, diags: &mut Vec<Diagnostic>) -> Option<SAnim> {
        if !self.check_prop(kf.prop, at, diags) {
            return None;
        }
        if kf.keyframes.is_empty() {
            self.fail(
                diags,
                "invalid_keyframes",
                format!("{at}/keyframes"),
                "a keyframe animation needs at least one keyframe".to_string(),
                "Add keyframes {t, value}.",
            );
            return None;
        }
        let mut keys = Vec::with_capacity(kf.keyframes.len());
        let mut ok = true;
        let mut prev: Option<Ticks> = None;
        for (j, k) in kf.keyframes.iter().enumerate() {
            let kat = format!("{at}/keyframes/{j}");
            let value = self.value(kf.prop, &k.value, format!("{kat}/value"), diags);
            let ease = self.ease(&k.ease, format!("{kat}/ease"), diags);
            let t = if k.t.is_finite() {
                self.in_range(super::ticks(k.t))
            } else {
                None
            };
            match t {
                None => {
                    self.fail(
                        diags,
                        "invalid_keyframes",
                        format!("{kat}/t"),
                        format!(
                            "keyframe time {} s is outside the node's 0..{:.3} s",
                            k.t,
                            self.duration.seconds()
                        ),
                        "Keep keyframe times within the node's duration.",
                    );
                    ok = false;
                }
                Some(t) => {
                    if prev.is_some_and(|p| t < p) {
                        self.fail(
                            diags,
                            "invalid_keyframes",
                            format!("{kat}/t"),
                            format!("keyframe times must not go backwards: {} s comes after a later key", k.t),
                            "Sort the keyframes by `t`.",
                        );
                        ok = false;
                    }
                    prev = Some(t);
                    if let (Some(value), Some(ease)) = (value, ease) {
                        keys.push(SKey { t, value, ease });
                    } else {
                        ok = false;
                    }
                }
            }
            if value.is_none() || ease.is_none() {
                ok = false;
            }
        }
        if !ok {
            return None;
        }
        let repeat = self.repeat(&kf.repeat, at, &keys, diags).ok()?;
        Some(SAnim {
            prop: kf.prop,
            keys,
            repeat,
            yoyo: kf.yoyo.unwrap_or(false),
            wiggle: None,
        })
    }

    /// The start of an animation from its `at` (0 without one): `None` when
    /// `at` does not parse (reported), `Some(None)` when it lands before the
    /// node (for the caller to report).
    fn start(
        &self,
        a: &Option<AnimAt>,
        at: &str,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Option<Ticks>> {
        match a {
            None => Some(Some(Ticks(0))),
            Some(AnimAt::Seconds(s)) => Some(self.local_at(LocalAt::Seconds(*s))),
            Some(AnimAt::Expr(e)) => match parse_local_at(e) {
                Ok(l) => Some(self.local_at(l)),
                Err(why) => {
                    self.fail(
                        diags,
                        "invalid_keyframes",
                        format!("{at}/at"),
                        why,
                        "Write `at` as seconds, \"start + n\" or \"end - n\".",
                    );
                    None
                }
            },
        }
    }

    fn wiggle(
        &self,
        w: &WiggleAnim,
        keyed: bool,
        at: &str,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<SAnim> {
        if !self.check_prop(w.prop, at, diags) {
            return None;
        }
        let id = &self.entry.id;
        let name = prop_name(w.prop);
        if !w.prop.is_color() && !keyed && static_value(&self.target, w.prop).is_none() {
            if w.prop == Prop::TransformScale {
                self.fail(
                    diags,
                    "invalid_anim_prop",
                    format!("{at}/prop"),
                    format!(
                        "animation of \"{id}\": `transform.scale` wiggles a uniform scale, but the node's scale differs between x and y"
                    ),
                    "Wiggle `transform.scale.x` and `transform.scale.y` instead, or make the scale uniform.",
                );
                return None;
            }
            self.fail(
                diags,
                "invalid_anim_prop",
                format!("{at}/prop"),
                format!(
                    "animation of \"{id}\": `{name}` has no value to wiggle around: the node does not set it and no tween or keyframes animate it"
                ),
                &format!("Set `{name}` on the node, or remove the wiggle."),
            );
            return None;
        }
        if w.prop.is_color() {
            self.fail(
                diags,
                "invalid_anim_prop",
                format!("{at}/prop"),
                format!(
                    "animation of \"{id}\": `{}` is a color, and only numbers can wiggle",
                    prop_name(w.prop)
                ),
                "Wiggle a numeric property, or change the color with a tween or keyframes.",
            );
            return None;
        }
        let mut ok = true;
        let (amp, freq) = (w.wiggle.amp, w.wiggle.freq);
        if !(amp.is_finite() && amp > 0.0 && amp <= MAX_WIGGLE_AMP) {
            self.fail(
                diags,
                "invalid_value",
                format!("{at}/wiggle/amp"),
                format!(
                    "animation of \"{id}\": wiggle `amp` must be above 0 and at most {}, got {}",
                    super::compact(MAX_WIGGLE_AMP),
                    super::compact(amp)
                ),
                "Use a positive amplitude in the property's units, e.g. 3 (degrees) for `transform.rotate`.",
            );
            ok = false;
        }
        if !is_wiggle_freq(freq) {
            self.fail(
                diags,
                "invalid_value",
                format!("{at}/wiggle/freq"),
                format!(
                    "animation of \"{id}\": wiggle `freq` must be above 0 and at most {MAX_WIGGLE_FREQ} wiggles per second, got {}",
                    super::compact(freq)
                ),
                "Use a frequency above 0 and up to 60, e.g. 4.",
            );
            ok = false;
        }
        if let Some(d) = w.dur {
            if !(d.is_finite() && d > 0.0) {
                self.fail(
                    diags,
                    "invalid_keyframes",
                    format!("{at}/dur"),
                    format!("wiggle `dur` must be above zero, got {d}"),
                    "Give the wiggle a positive `dur`, or leave it out to shake until the node ends.",
                );
                ok = false;
            }
        }
        let start = self.start(&w.at, at, diags);
        let (Some(start), true) = (start, ok) else {
            return None;
        };
        let Some(t0) = start else {
            self.fail(
                diags,
                "invalid_keyframes",
                format!("{at}/at"),
                "the wiggle starts before the node does".to_string(),
                "Use a start inside the node's duration.",
            );
            return None;
        };
        let t1 = match w.dur {
            Some(d) => t0 + super::ticks(d),
            None => self.duration,
        };
        // Seconds to the millisecond, without trailing zeros.
        let secs = |t: Ticks| format!("{}", (t.seconds() * 1000.0).round() / 1000.0);
        let end = secs(self.duration);
        let Some(t0) = self.in_range(t0) else {
            self.fail(
                diags,
                "invalid_keyframes",
                format!("{at}/at"),
                format!(
                    "the wiggle starts at {} s, after the node ends at {end} s",
                    secs(t0)
                ),
                "Start the wiggle inside the node's duration.",
            );
            return None;
        };
        let Some(t1) = self.in_range(t1) else {
            self.fail(
                diags,
                "invalid_keyframes",
                format!("{at}/dur"),
                format!(
                    "the wiggle runs from {} s to {} s, past the node's end at {end} s",
                    secs(t0),
                    secs(t1)
                ),
                "Shorten the wiggle, move it earlier, or lengthen the node.",
            );
            return None;
        };
        if t1 <= t0 {
            self.fail(
                diags,
                "invalid_keyframes",
                format!("{at}/at"),
                "the wiggle starts where the node ends, so it has no time to run".to_string(),
                "Start the wiggle earlier.",
            );
            return None;
        }
        let dur = t1 - t0;
        let half = dur.seconds() / 2.0;
        let fade = match w.fade {
            None => (1.0 / freq).min(half),
            // A fade written as exactly half of `dur` may come out a hair
            // above half of the tick-rounded length.
            Some(f) if f.is_finite() && f >= 0.0 && f <= half + 1e-9 => f.min(half),
            Some(f) => {
                self.fail(
                    diags,
                    "invalid_value",
                    format!("{at}/fade"),
                    format!(
                        "animation of \"{id}\": wiggle `fade` must be at least 0 and at most half of its {} s, got {}",
                        super::compact(dur.seconds()),
                        super::compact(f)
                    ),
                    "Use a fade from 0 up to half of the wiggle's `dur`, or leave it out.",
                );
                return None;
            }
        };
        Some(SAnim {
            prop: w.prop,
            keys: Vec::new(),
            repeat: None,
            yoyo: false,
            wiggle: Some(SWiggle {
                start: t0,
                dur,
                amp,
                freq,
                seed: w.wiggle.seed.unwrap_or(0),
                fade,
            }),
        })
    }
}
