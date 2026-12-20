//! Lowering of expanded nodes to [`SNode`]s: parses colors, fills in defaults,
//! checks values and lowers animations.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::diag::{Diagnostic, Severity};
use crate::model::{
    Backdrop, BoxSpec, Clip, ClipKind, Effect, Fill, Fit, Gradient, Node, ScaleSpec, Shadow,
    Stroke, Transition, TransitionKind,
};
use crate::scene::{
    Rgba, SActive, SAudio, SBackdrop, SBox, SCaptions, SClip, SCommon, SEffect, SFill, SKind,
    SNode, SShadow, SStop, SStroke, SText, STransform, STransition, SVideo, EFFECT_LIMIT,
};
use crate::syntax::{parse_color, validate_path_data};
use crate::time::{Fps, Ticks};

use super::anim::{Lowering, Target};
use super::flatten::Entry;
use super::times::{media_spec, Times};

pub(crate) struct Lower<'a> {
    pub entries: &'a [Entry],
    pub times: &'a Times,
    pub fonts: &'a BTreeMap<String, String>,
    pub fps: Fps,
    pub diags: &'a mut Vec<Diagnostic>,
}

/// Builds every node; index `i` of the result is entry `i`.
pub(crate) fn lower_all(l: &mut Lower<'_>) -> Vec<Option<SNode>> {
    let n = l.entries.len();
    let mut built: Vec<Option<SNode>> = (0..n).map(|_| None).collect();
    // Children come after their parent in the arena, so walking backwards has
    // every child built before its parent.
    for i in (0..n).rev() {
        let children: Vec<SNode> = l.entries[i]
            .children
            .iter()
            .filter_map(|&c| built[c].take())
            .collect();
        built[i] = Some(l.node(i, children));
    }
    built
}

impl Lower<'_> {
    pub(super) fn err(&mut self, e: &Entry, code: &str, field: &str, message: String, next: &str) {
        self.diags.push(e.error(code, field, message, next));
    }

    pub(super) fn color(&mut self, e: &Entry, field: &str, s: &str) -> Rgba {
        match parse_color(s) {
            Ok(c) => c,
            Err(why) => {
                self.err(
                    e,
                    "invalid_color",
                    field,
                    why,
                    "Write the color as #rgb, #rrggbb or #rrggbbaa.",
                );
                [0, 0, 0, 0]
            }
        }
    }

    /// A number that may not be negative.
    pub(super) fn non_negative(&mut self, e: &Entry, field: &str, v: f64, what: &str) -> f32 {
        if !(v.is_finite() && v >= 0.0) {
            self.err(
                e,
                "invalid_value",
                field,
                format!("{what} of \"{}\" must not be negative, got {v}", e.id),
                "Use zero or a positive number.",
            );
        }
        v as f32
    }

    pub(super) fn positive(&mut self, e: &Entry, field: &str, v: f64, what: &str) -> f32 {
        if !(v.is_finite() && v > 0.0) {
            self.err(
                e,
                "invalid_value",
                field,
                format!("{what} of \"{}\" must be above zero, got {v}", e.id),
                "Use a positive number.",
            );
        }
        v as f32
    }

    // --- paint ------------------------------------------------------------

    pub(super) fn fill(&mut self, e: &Entry, field: &str, fill: &Fill) -> SFill {
        match fill {
            Fill::Color(s) => SFill::Solid(self.color(e, field, s)),
            Fill::Gradient(Gradient::Linear { from, to, stops }) => SFill::Linear {
                from: [from[0] as f32, from[1] as f32],
                to: [to[0] as f32, to[1] as f32],
                stops: self.stops(e, field, stops),
            },
            Fill::Gradient(Gradient::Radial {
                center,
                radius,
                stops,
            }) => {
                let radius =
                    self.non_negative(e, &format!("{field}/radius"), *radius, "gradient radius");
                SFill::Radial {
                    center: [center[0] as f32, center[1] as f32],
                    radius,
                    stops: self.stops(e, field, stops),
                }
            }
        }
    }

    fn stops(
        &mut self,
        e: &Entry,
        field: &str,
        stops: &[crate::model::GradientStop],
    ) -> Vec<SStop> {
        if stops.is_empty() {
            self.err(
                e,
                "invalid_value",
                &format!("{field}/stops"),
                format!("a gradient on \"{}\" needs at least one stop", e.id),
                "Add stops {offset, color}.",
            );
        }
        let mut prev = 0.0f64;
        let mut out = Vec::with_capacity(stops.len());
        for (k, s) in stops.iter().enumerate() {
            let at = format!("{field}/stops/{k}");
            if !(0.0..=1.0).contains(&s.offset) || s.offset < prev {
                self.err(
                    e,
                    "invalid_value",
                    &format!("{at}/offset"),
                    format!(
                        "gradient stop offsets must be within 0..=1 and not decrease; got {} after {prev}",
                        s.offset
                    ),
                    "Sort the stops by offset within 0..=1.",
                );
            }
            prev = prev.max(s.offset);
            out.push(SStop {
                offset: s.offset as f32,
                color: self.color(e, &format!("{at}/color"), &s.color),
            });
        }
        out
    }

    fn stroke(&mut self, e: &Entry, field: &str, s: &Stroke) -> SStroke {
        SStroke {
            color: self.color(e, &format!("{field}/color"), &s.color),
            width: self.non_negative(e, &format!("{field}/width"), s.width, "stroke width"),
        }
    }

    fn shadow(&mut self, e: &Entry, field: &str, s: &Shadow) -> SShadow {
        SShadow {
            dx: s.dx as f32,
            dy: s.dy as f32,
            blur: self.non_negative(e, &format!("{field}/blur"), s.blur, "shadow blur"),
            color: self.color(e, &format!("{field}/color"), &s.color),
        }
    }

    fn opt_fill(&mut self, e: &Entry, field: &str, f: &Option<Fill>) -> Option<SFill> {
        f.as_ref().map(|f| self.fill(e, field, f))
    }

    pub(super) fn opt_stroke(&mut self, e: &Entry, f: &Option<Stroke>) -> Option<SStroke> {
        f.as_ref().map(|s| self.stroke(e, "/stroke", s))
    }

    pub(super) fn opt_shadow(&mut self, e: &Entry, f: &Option<Shadow>) -> Option<SShadow> {
        f.as_ref().map(|s| self.shadow(e, "/shadow", s))
    }

    /// A number within `lo..=hi`.
    fn ranged(&mut self, e: &Entry, field: &str, v: f64, (lo, hi): (f64, f64), what: &str) -> f32 {
        if !(v.is_finite() && (lo..=hi).contains(&v)) {
            self.err(
                e,
                "invalid_value",
                field,
                format!(
                    "{what} of \"{}\" must be within {lo}..={hi}, got {}",
                    e.id,
                    super::compact(v)
                ),
                &format!("Use a value from {lo} to {hi}."),
            );
        }
        v as f32
    }

    /// An offset or angle: any number up to [`EFFECT_LIMIT`] in size.
    fn finite(&mut self, e: &Entry, field: &str, v: f64, what: &str) -> f32 {
        let limit = f64::from(EFFECT_LIMIT);
        if !(v.is_finite() && v.abs() <= limit) {
            self.err(
                e,
                "invalid_value",
                field,
                format!(
                    "{what} of \"{}\" is too large: {}; the limit is {} either way",
                    e.id,
                    super::compact(v),
                    super::compact(limit)
                ),
                &format!("Use a value from -{0} to {0}.", super::compact(limit)),
            );
        }
        v as f32
    }

    // --- effects ----------------------------------------------------------

    fn effects(&mut self, e: &Entry, effects: &[Effect]) -> Vec<SEffect> {
        const BLUR: (f64, f64) = (0.0, 250.0);
        const GAIN: (f64, f64) = (0.0, 10.0);
        const UNIT: (f64, f64) = (0.0, 1.0);
        let mut out = Vec::with_capacity(effects.len());
        for (k, effect) in effects.iter().enumerate() {
            let at = format!("/effects/{k}");
            let amount = |this: &mut Self, a: f64, range, name: &str| {
                this.ranged(
                    e,
                    &format!("{at}/amount"),
                    a,
                    range,
                    &format!("{name} amount"),
                )
            };
            out.push(match effect {
                Effect::Blur { radius } => SEffect::Blur(self.ranged(
                    e,
                    &format!("{at}/radius"),
                    *radius,
                    BLUR,
                    "blur radius",
                )),
                Effect::Brightness { amount: a } => {
                    SEffect::Brightness(amount(self, *a, GAIN, "brightness"))
                }
                Effect::Contrast { amount: a } => {
                    SEffect::Contrast(amount(self, *a, GAIN, "contrast"))
                }
                Effect::Saturate { amount: a } => {
                    SEffect::Saturate(amount(self, *a, GAIN, "saturate"))
                }
                Effect::Grayscale { amount: a } => {
                    SEffect::Grayscale(amount(self, *a, UNIT, "grayscale"))
                }
                Effect::Invert { amount: a } => SEffect::Invert(amount(self, *a, UNIT, "invert")),
                Effect::Sepia { amount: a } => SEffect::Sepia(amount(self, *a, UNIT, "sepia")),
                Effect::HueRotate { deg } => {
                    SEffect::HueRotate(self.finite(e, &format!("{at}/deg"), *deg, "hue rotation"))
                }
                Effect::DropShadow {
                    dx,
                    dy,
                    blur,
                    color,
                } => SEffect::DropShadow(SShadow {
                    dx: self.finite(e, &format!("{at}/dx"), *dx, "drop shadow dx"),
                    dy: self.finite(e, &format!("{at}/dy"), *dy, "drop shadow dy"),
                    blur: self.ranged(e, &format!("{at}/blur"), *blur, BLUR, "drop shadow blur"),
                    color: self.color(e, &format!("{at}/color"), color),
                }),
            });
        }
        out
    }

    fn backdrop(&mut self, e: &Entry, b: &Backdrop) -> SBackdrop {
        let gain = |this: &mut Self, v: Option<f64>, name: &str| {
            v.map_or(1.0, |v| {
                this.ranged(
                    e,
                    &format!("/backdrop/{name}"),
                    v,
                    (0.0, 10.0),
                    &format!("backdrop {name}"),
                )
            })
        };
        SBackdrop {
            blur: self.ranged(e, "/backdrop/blur", b.blur, (0.0, 250.0), "backdrop blur"),
            brightness: gain(self, b.brightness, "brightness"),
            saturate: gain(self, b.saturate, "saturate"),
        }
    }

    // --- common -----------------------------------------------------------

    fn boxx(&mut self, e: &Entry) -> SBox {
        let spec = e.common().box_.clone().unwrap_or(BoxSpec {
            x: None,
            y: None,
            w: None,
            h: None,
        });
        let dim = |this: &mut Self, v: Option<f64>, field: &str, default: Option<f64>| {
            let v = v.or(default)?;
            Some(this.non_negative(e, &format!("/box/{field}"), v, &format!("box.{field}")))
        };
        let (cw, ch) = match e.comp_size {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        };
        SBox {
            x: spec.x.unwrap_or(0.0) as f32,
            y: spec.y.unwrap_or(0.0) as f32,
            w: dim(self, spec.w, "w", cw),
            h: dim(self, spec.h, "h", ch),
        }
    }

    fn transform(&mut self, e: &Entry) -> STransform {
        let t = e.common().transform.clone();
        let Some(t) = t else {
            return STransform {
                translate: [0.0, 0.0],
                scale: [1.0, 1.0],
                rotate: 0.0,
                origin: [0.5, 0.5],
            };
        };
        STransform {
            translate: t.translate.map_or([0.0, 0.0], |v| [v.x as f32, v.y as f32]),
            scale: match t.scale {
                None => [1.0, 1.0],
                Some(ScaleSpec::Uniform(s)) => [s as f32, s as f32],
                Some(ScaleSpec::Axes(v)) => [v.x as f32, v.y as f32],
            },
            rotate: t.rotate.unwrap_or(0.0) as f32,
            origin: t.origin.map_or([0.5, 0.5], |v| [v.x as f32, v.y as f32]),
        }
    }

    fn clip(&mut self, e: &Entry, c: &Clip) -> SClip {
        let bad = |this: &mut Self, field: &str, msg: String| {
            this.err(e, "invalid_value", field, msg, "Fix the clip shape.");
        };
        let size = |this: &mut Self, v: Option<f64>, field: &str| {
            v.map(|v| this.non_negative(e, &format!("/clip/{field}"), v, &format!("clip.{field}")))
        };
        match c.kind {
            ClipKind::Rect | ClipKind::Ellipse => {
                if c.d.is_some() {
                    bad(self, "/clip/d", "`d` is only for path clips".into());
                }
                let (x, y) = (c.x.unwrap_or(0.0) as f32, c.y.unwrap_or(0.0) as f32);
                let (w, h) = (size(self, c.w, "w"), size(self, c.h, "h"));
                if c.kind == ClipKind::Ellipse {
                    if c.radius.is_some() {
                        bad(
                            self,
                            "/clip/radius",
                            "ellipse clips have no `radius`".into(),
                        );
                    }
                    SClip::Ellipse { x, y, w, h }
                } else {
                    let radius = size(self, c.radius, "radius").unwrap_or(0.0);
                    SClip::Rect { x, y, w, h, radius }
                }
            }
            ClipKind::Path => {
                for (name, v) in [
                    ("x", c.x),
                    ("y", c.y),
                    ("w", c.w),
                    ("h", c.h),
                    ("radius", c.radius),
                ] {
                    if v.is_some() {
                        bad(
                            self,
                            &format!("/clip/{name}"),
                            format!("path clips take `d`, not `{name}`"),
                        );
                    }
                }
                let d = c.d.clone().unwrap_or_default();
                if let Err(why) = validate_path_data(&d) {
                    self.err(
                        e,
                        "invalid_path_data",
                        "/clip/d",
                        format!("clip path of \"{}\": {why}", e.id),
                        "Write valid SVG path data.",
                    );
                }
                SClip::Path { d }
            }
        }
    }

    fn transition(&mut self, e: &Entry, t: &Transition) -> STransition {
        if !(t.dur.is_finite() && t.dur > 0.0) {
            self.err(
                e,
                "non_positive_duration",
                "/transition/dur",
                format!(
                    "transition `dur` of \"{}\" must be above zero, got {}",
                    e.id, t.dur
                ),
                "Give the transition a positive `dur`.",
            );
        }
        if t.kind == TransitionKind::Crossfade && t.direction.is_some() {
            self.err(
                e,
                "invalid_value",
                "/transition/direction",
                "a crossfade has no direction".to_string(),
                "Remove `direction`, or use slide or wipe.",
            );
        }
        STransition {
            kind: t.kind,
            dur: self.fps.snap(super::ticks(t.dur)),
            direction: t.direction,
        }
    }

    // --- nodes ------------------------------------------------------------

    fn node(&mut self, i: usize, children: Vec<SNode>) -> SNode {
        let entries = self.entries;
        let e = &entries[i];
        let (start, end) = (self.times.start[i], self.times.end[i]);
        let duration = start.zip(end).map(|(s, en)| en - s);

        let opacity = e.common().opacity.unwrap_or(1.0);
        if !(0.0..=1.0).contains(&opacity) {
            self.err(
                e,
                "invalid_value",
                "/opacity",
                format!(
                    "opacity of \"{}\" must be within 0..=1, got {opacity}",
                    e.id
                ),
                "Use a value from 0 to 1.",
            );
        }
        let visual = super::checks::check_visual_fields(e, self.diags);
        let (effects, blend, backdrop) = if visual {
            let c = e.common();
            let effects = c
                .effects
                .as_deref()
                .map_or_else(Vec::new, |fx| self.effects(e, fx));
            let backdrop = c
                .backdrop
                .as_ref()
                .filter(|_| super::checks::has_outline(&e.node))
                .map(|b| self.backdrop(e, b));
            (effects, c.blend.unwrap_or_default(), backdrop)
        } else {
            (Vec::new(), Default::default(), None)
        };
        let mut common = SCommon {
            boxx: self.boxx(e),
            transform: self.transform(e),
            opacity: opacity as f32,
            clip: e.common().clip.as_ref().map(|c| self.clip(e, c)),
            anims: Vec::new(),
            effects,
            blend,
            backdrop,
        };
        let kind = self.kind(e, i, children, duration);

        if let (Some(duration), Some(anims)) = (duration, e.common().animate.as_ref()) {
            let lowering = Lowering {
                entry: e,
                base: "/animate".to_string(),
                duration,
                fps: self.fps,
                target: Target::Node {
                    common: &common,
                    kind: &kind,
                },
            };
            let lowered = lowering.lower(anims, self.diags);
            common.anims = lowered;
        }
        let transition = e
            .common()
            .transition
            .as_ref()
            .map(|t| self.transition(e, t));

        SNode {
            id: e.id.clone(),
            pointer: e.ptr.clone(),
            start: start.unwrap_or(Ticks(0)),
            end: end.unwrap_or(Ticks(0)),
            common,
            kind,
            transition,
        }
    }

    fn kind(
        &mut self,
        e: &Entry,
        i: usize,
        children: Vec<SNode>,
        duration: Option<Ticks>,
    ) -> SKind {
        match &e.node {
            Node::Rect(n) => {
                let radius = n
                    .radius
                    .map_or(0.0, |r| self.non_negative(e, "/radius", r, "radius"));
                SKind::Rect {
                    fill: self.opt_fill(e, "/fill", &n.fill),
                    stroke: self.opt_stroke(e, &n.stroke),
                    radius,
                    shadow: self.opt_shadow(e, &n.shadow),
                }
            }
            Node::Ellipse(n) => SKind::Ellipse {
                fill: self.opt_fill(e, "/fill", &n.fill),
                stroke: self.opt_stroke(e, &n.stroke),
                shadow: self.opt_shadow(e, &n.shadow),
            },
            Node::Path(n) => {
                if let Err(why) = validate_path_data(&n.d) {
                    self.err(
                        e,
                        "invalid_path_data",
                        "/d",
                        format!("path data of \"{}\": {why}", e.id),
                        "Write valid SVG path data, e.g. \"M0 0 L10 10 Z\".",
                    );
                }
                SKind::Path {
                    d: n.d.clone(),
                    fill: self.opt_fill(e, "/fill", &n.fill),
                    stroke: self.opt_stroke(e, &n.stroke),
                    shadow: self.opt_shadow(e, &n.shadow),
                }
            }
            Node::Text(n) => SKind::Text(SText {
                text: n.text.clone(),
                props: self.text_props(e, &n.props),
                stagger: n.stagger.as_ref().map(|s| self.stagger(e, s, duration)),
            }),
            Node::Captions(n) => {
                let props = self.text_props(e, &n.props);
                let cues = self.cues(e, &n.cues, duration);
                let active = n.active.as_ref().map(|a| SActive {
                    fill: a.fill.as_ref().map(|c| self.color(e, "/active/fill", c)),
                    scale: a
                        .scale
                        .map(|s| self.positive(e, "/active/scale", s, "active scale")),
                });
                SKind::Captions(SCaptions {
                    cues,
                    props,
                    active,
                })
            }
            Node::Image(n) => SKind::Image {
                src: n.src.clone(),
                fit: n.fit.unwrap_or(Fit::Cover),
                radius: n
                    .radius
                    .map_or(0.0, |r| self.non_negative(e, "/radius", r, "radius")),
            },
            Node::Video(n) => {
                let source_duration = self.times.source[i];
                self.check_media(e, source_duration, duration);
                let m = media_spec(&e.node);
                SKind::Video(SVideo {
                    src: n.src.clone(),
                    fit: n.fit.unwrap_or(Fit::Cover),
                    trim_in: super::ticks(m.as_ref().map_or(0.0, |m| m.trim_in)),
                    speed: n.speed.unwrap_or(1.0),
                    volume: n
                        .volume
                        .map_or(1.0, |v| self.non_negative(e, "/volume", v, "volume")),
                    muted: n.muted.unwrap_or(false),
                    source_duration,
                })
            }
            Node::Audio(n) => {
                let source_duration = self.times.source[i];
                self.check_media(e, source_duration, duration);
                let m = media_spec(&e.node);
                let fade = |this: &mut Self, v: Option<f64>, field: &str| {
                    v.map_or(Ticks(0), |v| {
                        this.non_negative(e, field, v, "fade");
                        super::ticks(v)
                    })
                };
                let fade_in = fade(self, n.fade_in, "/fade_in");
                let fade_out = fade(self, n.fade_out, "/fade_out");
                if let Some(d) = duration {
                    if fade_in + fade_out > d {
                        self.err(
                            e,
                            "invalid_value",
                            "/fade_out",
                            format!(
                                "the fades of \"{}\" ({:.3} s + {:.3} s) are longer than the clip ({:.3} s)",
                                e.id,
                                fade_in.seconds(),
                                fade_out.seconds(),
                                d.seconds()
                            ),
                            "Shorten `fade_in` and `fade_out`.",
                        );
                    }
                }
                SKind::Audio(SAudio {
                    src: n.src.clone(),
                    trim_in: super::ticks(m.as_ref().map_or(0.0, |m| m.trim_in)),
                    speed: n.speed.unwrap_or(1.0),
                    volume: n
                        .volume
                        .map_or(1.0, |v| self.non_negative(e, "/volume", v, "volume")),
                    fade_in,
                    fade_out,
                    source_duration,
                })
            }
            Node::Group(_) | Node::Component(_) => SKind::Group {
                children,
                component: e.component.clone(),
            },
            Node::External(n) => SKind::External {
                provider: n.provider.clone(),
                params: n.params.clone().unwrap_or(Value::Null),
            },
        }
    }

    // --- media ------------------------------------------------------------

    fn check_media(&mut self, e: &Entry, source: Option<Ticks>, duration: Option<Ticks>) {
        let Some(m) = media_spec(&e.node) else { return };
        let mut ok = true;
        if !(m.speed.is_finite() && (0.01..=100.0).contains(&m.speed)) {
            self.err(
                e,
                "invalid_value",
                "/speed",
                format!(
                    "speed of \"{}\" must be between 0.01 and 100, got {}",
                    e.id, m.speed
                ),
                "Use a speed from 0.01 to 100.",
            );
            ok = false;
        }
        let src_secs = source.map(Ticks::seconds);
        let eps = 1e-9;
        if !(m.trim_in.is_finite() && m.trim_in >= 0.0) || src_secs.is_some_and(|s| m.trim_in >= s)
        {
            self.err(
                e,
                "trim_out_of_range",
                "/trim/in",
                format!(
                    "`trim.in` of \"{}\" is {} s, outside the source (0..{} s)",
                    e.id,
                    m.trim_in,
                    src_secs.map_or("?".to_string(), |s| format!("{s:.3}"))
                ),
                "Start the trim inside the source.",
            );
            ok = false;
        }
        if let Some(out) = m.trim_out {
            if !(out.is_finite() && out > m.trim_in) || src_secs.is_some_and(|s| out > s + eps) {
                self.err(
                    e,
                    "trim_out_of_range",
                    "/trim/out",
                    format!(
                        "`trim.out` of \"{}\" is {out} s; it must be after `trim.in` ({} s) and within the source{}",
                        e.id,
                        m.trim_in,
                        src_secs.map_or(String::new(), |s| format!(" ({s:.3} s)"))
                    ),
                    "End the trim inside the source and after its start.",
                );
                ok = false;
            }
        }
        if !ok {
            return;
        }
        let (Some(d), Some(avail_end)) = (duration, m.trim_out.or(src_secs)) else {
            return;
        };
        let available = avail_end - m.trim_in;
        let needed = d.seconds() * m.speed;
        let frame = self.fps.frame_ticks().map_or(0.0, |f| Ticks(f).seconds());
        // The clip samples its source once per canvas frame; the last sample
        // is one canvas frame before the clip ends and must fall before the
        // end of the stream (so a clip whose length was snapped up to the
        // frame grid still fits). The render pre-flight applies the same
        // rule, see `fastframes_doc::media_runs_out`.
        if media_runs_out(m.trim_in, d.seconds() - frame, m.speed, avail_end) {
            let message = format!(
                "\"{}\" runs {:.3} s at speed {}, which needs {needed:.3} s of \"{}\", but only {available:.3} s remain after the trim",
                e.id,
                d.seconds(),
                m.speed,
                m.src
            );
            if matches!(e.node, Node::Audio(_)) {
                // Audio that runs out simply ends early; the rest is silence.
                let mut d = e.error(
                    "audio_shorter_than_clip",
                    "",
                    format!("{message}; the audio ends early and the rest of the clip is silent"),
                    "Shorten the clip, lower `speed`, or trim less from the start if the silence is not wanted.",
                );
                d.severity = Severity::Warning;
                self.diags.push(d);
            } else {
                self.err(
                    e,
                    "video_too_short",
                    "",
                    message,
                    "Shorten the clip, lower `speed`, or trim less from the start.",
                );
            }
        }
    }
}

/// Whether a media clip runs out of source: `true` when the last source
/// instant it samples, `trim_in + last_offset * speed` (`last_offset` being
/// the clip time of its last frame), is at or after `source_end` (seconds).
/// `check` and the render pre-flight both use this rule.
pub fn media_runs_out(trim_in: f64, last_offset: f64, speed: f64, source_end: f64) -> bool {
    trim_in + last_offset.max(0.0) * speed >= source_end - 1e-9
}
