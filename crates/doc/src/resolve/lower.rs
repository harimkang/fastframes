//! Lowering of expanded nodes to [`SNode`]s: parses colors, fills in defaults,
//! checks values and lowers animations.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::diag::{Category, Diagnostic, Severity};
use crate::model::Prop;
use crate::model::{
    Backdrop, BoxSpec, Clip, ClipKind, Effect, Fill, Fit, Gradient, MaskSpec, Motion, Node,
    Padding, RepeatNode, ScaleSpec, Shadow, StackAlign, StackDirection, StackNode, Stroke,
    StrokeCap, StrokeJoin, Transition, TransitionKind,
};
use crate::scene::{
    Rgba, SActive, SAudio, SBackdrop, SBox, SCaptions, SClip, SCommon, SEffect, SFill, SKind,
    SMask, SMotion, SNode, SRepeat, SShadow, SStack, SStop, SStroke, STransform, STransition,
    SVideo, EFFECT_LIMIT,
};
use crate::syntax::{parse_color, validate_path_data};
use crate::time::{Fps, Ticks};

use super::anim::{Lowering, Target};
use super::flatten::Entry;
use super::times::{media_spec, Times};

/// The most copies a repeat may draw.
pub(crate) const MAX_REPEAT_COUNT: u32 = 1000;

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
        let mut take = |list: &[usize]| -> Vec<SNode> {
            list.iter().filter_map(|&c| built[c].take()).collect()
        };
        let children = take(&l.entries[i].children);
        let mask_nodes = take(&l.entries[i].mask_children);
        built[i] = Some(l.node(i, children, mask_nodes));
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

    /// A shape stroke (`text: false`) or a text stroke, which takes no
    /// dash or trim and is round by default.
    fn stroke(&mut self, e: &Entry, field: &str, s: &Stroke, text: bool) -> SStroke {
        let color = self.color(e, &format!("{field}/color"), &s.color);
        let width = self.non_negative(e, &format!("{field}/width"), s.width, "stroke width");
        if text {
            for (name, present) in [
                ("dash", s.dash.is_some()),
                ("dash_offset", s.dash_offset.is_some()),
                ("trim", s.trim.is_some()),
            ] {
                if present {
                    let mut d = e.error(
                        "unsupported_text_stroke",
                        &format!("{field}/{name}"),
                        format!(
                            "`stroke.{name}` is not supported on text node \"{}\"; dashes and trims are for shapes",
                            e.id
                        ),
                        format!("Remove `stroke.{name}` from \"{}\".", e.id),
                    );
                    if !e.from_component {
                        d.fix = Some(vec![serde_json::json!({
                            "op": "set", "id": e.id, "path": format!("stroke.{name}"), "value": null
                        })]);
                    }
                    self.diags.push(d);
                }
            }
        }
        let dash = match &s.dash {
            Some(dash) if !text => self.dash(e, &format!("{field}/dash"), dash),
            _ => Vec::new(),
        };
        let dash_offset = match s.dash_offset {
            Some(v) if !text => self.finite(e, &format!("{field}/dash_offset"), v, "dash offset"),
            _ => 0.0,
        };
        let trim = match &s.trim {
            Some(t) if !text => {
                let mut part = |v: Option<f64>, name: &str, default: f32| {
                    v.map_or(default, |v| {
                        self.ranged(
                            e,
                            &format!("{field}/trim/{name}"),
                            v,
                            (0.0, 1.0),
                            &format!("trim {name}"),
                        )
                    })
                };
                [
                    part(t.start, "start", 0.0),
                    part(t.end, "end", 1.0),
                    part(t.offset, "offset", 0.0),
                ]
            }
            _ => [0.0, 1.0, 0.0],
        };
        let (cap, join) = if text {
            (StrokeCap::Round, StrokeJoin::Round)
        } else {
            (StrokeCap::Butt, StrokeJoin::Miter)
        };
        SStroke {
            color,
            width,
            cap: s.cap.unwrap_or(cap),
            join: s.join.unwrap_or(join),
            dash,
            dash_offset,
            trim,
            measured: Default::default(),
        }
    }

    /// A dash pattern: 1..=16 finite non-negative lengths with a positive sum.
    fn dash(&mut self, e: &Entry, field: &str, dash: &[f64]) -> Vec<f32> {
        let limit = f64::from(EFFECT_LIMIT);
        let why = if dash.is_empty() {
            Some("is empty".to_string())
        } else if dash.len() > 16 {
            Some(format!(
                "has {} entries; at most 16 are allowed",
                dash.len()
            ))
        } else if let Some(v) = dash
            .iter()
            .find(|v| !(v.is_finite() && (0.0..=limit).contains(*v)))
        {
            Some(format!(
                "has the length {}; lengths must be within 0..={}",
                super::compact(*v),
                super::compact(limit)
            ))
        } else if dash.iter().sum::<f64>() <= 0.0 {
            Some("has no length: its entries add up to 0".to_string())
        } else {
            None
        };
        match why {
            Some(why) => {
                self.err(
                    e,
                    "invalid_dash",
                    field,
                    format!("the dash pattern of \"{}\" {why}", e.id),
                    "Give 1 to 16 dash and gap lengths, at least one above zero, e.g. [12, 8].",
                );
                Vec::new()
            }
            None => dash.iter().map(|v| *v as f32).collect(),
        }
    }

    fn mask(&mut self, m: &MaskSpec, nodes: Vec<SNode>) -> SMask {
        SMask {
            kind: m.kind,
            invert: m.invert.unwrap_or(false),
            nodes,
        }
    }

    fn motion(&mut self, e: &Entry, m: &Motion) -> SMotion {
        if let Err(why) = validate_path_data(&m.path) {
            self.err(
                e,
                "invalid_path_data",
                "/motion/path",
                format!("motion path of \"{}\": {why}", e.id),
                "Write valid SVG path data with at most 10000 segments, e.g. \"M0 0 L100 0\".",
            );
        }
        SMotion {
            path: m.path.clone(),
            rotate: m.rotate.unwrap_or(false),
            progress: m.progress.map_or(0.0, |p| {
                self.ranged(e, "/motion/progress", p, (0.0, 1.0), "motion progress")
            }),
            measured: Default::default(),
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
        f.as_ref().map(|s| self.stroke(e, "/stroke", s, false))
    }

    pub(super) fn opt_text_stroke(&mut self, e: &Entry, f: &Option<Stroke>) -> Option<SStroke> {
        f.as_ref().map(|s| self.stroke(e, "/stroke", s, true))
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
                        "Write valid SVG path data with at most 10000 segments.",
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

    fn node(&mut self, i: usize, children: Vec<SNode>, mask_nodes: Vec<SNode>) -> SNode {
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
        let (effects, blend, backdrop, mask, motion) = if visual {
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
            let mask = c.mask.as_ref().map(|m| self.mask(m, mask_nodes));
            let motion = c.motion.as_ref().map(|m| self.motion(e, m));
            (effects, c.blend.unwrap_or_default(), backdrop, mask, motion)
        } else {
            (Vec::new(), Default::default(), None, None, None)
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
            mask,
            motion,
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
                        "Write valid SVG path data with at most 10000 segments, e.g. \"M0 0 L10 10 Z\".",
                    );
                }
                SKind::Path {
                    d: n.d.clone(),
                    fill: self.opt_fill(e, "/fill", &n.fill),
                    stroke: self.opt_stroke(e, &n.stroke),
                    shadow: self.opt_shadow(e, &n.shadow),
                }
            }
            Node::Text(n) => SKind::Text(self.text_node(e, n, duration)),
            Node::Captions(n) => {
                let props = self.text_props(e, &n.props);
                let cues = self.cues(e, &n.cues, duration, props.text_transform);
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
            Node::Repeat(n) => SKind::Repeat(self.repeat(e, n, children)),
            Node::Stack(n) => SKind::Stack(self.stack(e, n, children)),
            Node::External(n) => SKind::External {
                provider: n.provider.clone(),
                params: n.params.clone().unwrap_or(Value::Null),
            },
        }
    }

    // --- repeat -----------------------------------------------------------

    fn repeat(&mut self, e: &Entry, n: &RepeatNode, children: Vec<SNode>) -> SRepeat {
        if !(1..=MAX_REPEAT_COUNT).contains(&n.count) {
            self.err(
                e,
                "invalid_value",
                "/count",
                format!(
                    "count of repeat \"{}\" must be within 1..={MAX_REPEAT_COUNT}, got {}",
                    e.id, n.count
                ),
                &format!("Use a count from 1 to {MAX_REPEAT_COUNT}."),
            );
        }
        let limit = f64::from(EFFECT_LIMIT);
        let o = n.offset.as_ref();
        let get = |f: fn(&crate::model::RepeatOffset) -> Option<f64>| o.and_then(f);
        let offset = [
            get(|o| o.x).map_or(0.0, |v| self.finite(e, "/offset/x", v, "offset.x")),
            get(|o| o.y).map_or(0.0, |v| self.finite(e, "/offset/y", v, "offset.y")),
            get(|o| o.rotate).map_or(0.0, |v| {
                self.finite(e, "/offset/rotate", v, "offset.rotate")
            }),
            get(|o| o.scale).map_or(1.0, |v| {
                self.ranged(e, "/offset/scale", v, (0.0, limit), "offset.scale")
            }),
            get(|o| o.opacity).map_or(1.0, |v| {
                self.ranged(e, "/offset/opacity", v, (0.0, 1.0), "offset.opacity")
            }),
        ];
        let delay = n.delay.map_or(Ticks(0), |d| {
            self.ranged(e, "/delay", d, (0.0, super::MAX_SECONDS), "repeat delay");
            super::ticks(d.max(0.0))
        });
        SRepeat {
            count: n.count.clamp(1, MAX_REPEAT_COUNT),
            offset,
            delay,
            children,
        }
    }

    // --- stack ------------------------------------------------------------

    fn stack(&mut self, e: &Entry, n: &StackNode, children: Vec<SNode>) -> SStack {
        let limit = f64::from(EFFECT_LIMIT);
        let gap = n.gap.map_or(0.0, |g| {
            self.ranged(e, "/gap", g, (0.0, limit), "gap").max(0.0)
        });
        let side = |this: &mut Self, v: Option<f64>, field: &str| {
            v.map_or(0.0, |v| {
                this.ranged(e, field, v, (0.0, limit), "padding").max(0.0)
            })
        };
        let padding = match &n.padding {
            None => [0.0; 4],
            Some(Padding::All(v)) => [side(self, Some(*v), "/padding"); 4],
            Some(Padding::Sides(p)) => [
                side(self, p.top, "/padding/top"),
                side(self, p.right, "/padding/right"),
                side(self, p.bottom, "/padding/bottom"),
                side(self, p.left, "/padding/left"),
            ],
        };
        let radius = n
            .radius
            .map_or(0.0, |r| self.non_negative(e, "/radius", r, "radius"));
        let st = SStack {
            direction: n.direction.unwrap_or_default(),
            gap,
            padding,
            align: n.align.unwrap_or_default(),
            justify: n.justify.unwrap_or_default(),
            wrap: n.wrap.unwrap_or(false),
            fill: self.opt_fill(e, "/fill", &n.fill),
            stroke: self.opt_stroke(e, &n.stroke),
            radius,
            shadow: self.opt_shadow(e, &n.shadow),
            children,
        };
        self.check_stack_children(e, &st);
        st
    }

    /// Every child of a stack needs a size on each axis that the stack does
    /// not give it (`stack_child_needs_size`), and its main-axis box
    /// coordinate is ignored (`stack_child_offset_ignored`).
    fn check_stack_children(&mut self, e: &Entry, st: &SStack) {
        let row = st.direction == StackDirection::Row;
        // Axis 0 is x/w, axis 1 is y/h; the main axis is 0 in a row.
        let main = if row { 0 } else { 1 };
        let animated = |n: &SNode, p: Prop| {
            n.common
                .anims
                .iter()
                .any(|a| a.prop == p && !a.keys.is_empty())
        };
        for child in &st.children {
            let Some(ce) = e
                .children
                .iter()
                .map(|&c| &self.entries[c])
                .find(|ce| ce.id == child.id)
            else {
                continue;
            };
            let content = matches!(
                child.kind,
                SKind::Text(_) | SKind::Captions(_) | SKind::Stack(_)
            );
            let b = &child.common.boxx;
            let sized = [
                b.w.is_some() || animated(child, Prop::BoxW),
                b.h.is_some() || animated(child, Prop::BoxH),
            ];
            let missing: Vec<&str> = (0..2)
                .filter(|&axis| {
                    let stretched = axis != main && st.align == StackAlign::Stretch;
                    !sized[axis] && !content && !stretched
                })
                .map(|axis| if axis == 0 { "w" } else { "h" })
                .collect();
            if !missing.is_empty() && !matches!(child.kind, SKind::Audio(_)) {
                let fields = missing
                    .iter()
                    .map(|f| format!("`box.{f}`"))
                    .collect::<Vec<_>>()
                    .join(" and ");
                let mut next = format!("Give \"{}\" {fields}.", ce.id);
                let cross = if row { "h" } else { "w" };
                if missing.contains(&cross) && st.align != StackAlign::Stretch {
                    next.push_str(&format!(
                        " Or set `align` of stack \"{}\" to \"stretch\" so it takes the stack's {}.",
                        e.id,
                        if row { "height" } else { "width" }
                    ));
                }
                let mut d = ce.error(
                    "stack_child_needs_size",
                    "/box",
                    format!(
                        "{} \"{}\" in stack \"{}\" has no {fields}, and a {} has no size of its own to lay out with",
                        crate::resolve::checks::node_type(&ce.node),
                        ce.id,
                        e.id,
                        crate::resolve::checks::node_type(&ce.node),
                    ),
                    next,
                );
                d.category = Category::Layout;
                self.diags.push(d);
            }
            let (coord, prop, field) = if row {
                (b.x, Prop::BoxX, "x")
            } else {
                (b.y, Prop::BoxY, "y")
            };
            let anim = animated(child, prop);
            if coord != 0.0 || anim {
                let mut d = ce.error(
                    "stack_child_offset_ignored",
                    &format!("/box/{field}"),
                    format!(
                        "`box.{field}` of \"{}\" is ignored: stack \"{}\" places its children along {}",
                        ce.id,
                        e.id,
                        if row { "x" } else { "y" }
                    ),
                    format!(
                        "Remove `box.{field}` from \"{}\"; use `gap`, `padding` or `justify` on the stack, or `transform.translate` to nudge it.",
                        ce.id
                    ),
                );
                d.severity = Severity::Warning;
                d.category = Category::Layout;
                if !anim && !ce.from_component {
                    d.fix = Some(vec![serde_json::json!(
                        {"op": "set", "id": ce.id, "path": format!("box.{field}"), "value": null}
                    )]);
                }
                self.diags.push(d);
            }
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
