//! How large the glyphs of a text node can be drawn, from the document alone.
//!
//! A glyph is drawn at the text's size times every transform on the way to
//! the canvas: the node's own `transform`, those of its groups, stacks and
//! repeats (a repeat's copy `i` adds `offset.scale^i` and `i *
//! offset.rotate`), the scale of its stagger units and of the active word of
//! captions. Each factor is bounded over the node's whole life from its
//! static value, its keys (with the overshoot of their easing) and the full
//! amplitude of its wiggles, so a bound holds at every frame without
//! sampling frames.

use std::collections::BTreeMap;
use std::sync::Arc;

use fastframes_doc::{AnimValue, Easing, Prop, SAnim, SKind, SNode, Scene};

/// The rotations a glyph can be drawn at, in degrees.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Turn {
    /// Never rotated (or only by multiples of 360 degrees).
    None,
    /// One of these angles, every scale on the way being uniform.
    Angles(Vec<f32>),
    /// Any angle, or rotation mixed with uneven scaling.
    Any,
}

/// Distinct angles kept before a turn counts as any.
const MOST_ANGLES: usize = 16;

/// The largest scale a factor may reach before it counts as unbounded.
const MOST_SCALE: f32 = 1.0e6;

/// One thing that makes the glyphs larger or turns them, for messages.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cause {
    /// "its group \"g\"'s scale 1.6", "rotation".
    pub what: String,
    /// What to change: "lower the `transform.scale` of group \"g\"".
    pub hint: String,
}

/// The most a text node's glyphs can be scaled and turned on the way to the
/// canvas, beyond its own size.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reach {
    /// The most a length along x and along y grows, when nothing turns.
    pub axis: [f32; 2],
    /// The most any length grows.
    pub norm: f32,
    pub turn: Turn,
    /// The scale an animated `size` reaches over the node's own size (1
    /// when it does not grow).
    pub grow: f32,
    /// Glyphs at the same position up to whole pixels draw the same raster:
    /// nothing scales, turns or moves glyphs apart from one another.
    pub exact: bool,
    /// Copies of the node a frame can draw (repeats).
    pub copies: f64,
    /// How much later than the node's own times its last copy can show, in
    /// ticks (repeat delays).
    pub lag: i64,
    /// Scene times (ticks, end excluded) outside which no copy shows: the
    /// node's own times and those of its parents, later by the delays of the
    /// repeats between.
    pub window: [i64; 2],
    pub causes: Vec<Cause>,
    /// Some scale on the way is uneven or mirrored on one axis: with a
    /// rotation too, the glyphs can be sheared.
    uneven: bool,
}

impl Default for Reach {
    fn default() -> Self {
        Reach {
            axis: [1.0, 1.0],
            norm: 1.0,
            turn: Turn::None,
            grow: 1.0,
            exact: true,
            copies: 1.0,
            lag: 0,
            window: [i64::MIN, i64::MAX],
            causes: Vec::new(),
            uneven: false,
        }
    }
}

/// One step of the way: a node's transform, a repeat's copies, stagger
/// units or the active word.
struct Level {
    axis: [f32; 2],
    uniform: bool,
    turn: Turn,
    exact: bool,
}

impl Reach {
    fn then(&mut self, l: Level, whose: &str, what: &str, hint: &str) {
        let most = l.axis[0].max(l.axis[1]);
        self.axis = [
            (self.axis[0] * l.axis[0]).min(MOST_SCALE),
            (self.axis[1] * l.axis[1]).min(MOST_SCALE),
        ];
        self.norm = (self.norm * most).min(MOST_SCALE);
        self.uneven |= !l.uniform;
        self.exact &= l.exact;
        let turns = l.turn != Turn::None;
        self.turn = combine(&self.turn, &l.turn);
        if most > 1.0 {
            self.causes.push(Cause {
                what: format!("{whose}{what} {}", short(most)),
                hint: hint.to_string(),
            });
        }
        if turns {
            self.causes.push(Cause {
                what: format!("{whose}rotation"),
                hint: format!("turn {} less", whose.trim_end_matches("'s ")),
            });
        }
    }

    /// The turn after every level: uneven scaling with a rotation shears.
    fn finish(mut self) -> Self {
        if let Turn::Angles(a) = &self.turn {
            if a.iter().all(|d| *d == 0.0) {
                self.turn = Turn::None;
            }
        }
        if self.uneven && self.turn != Turn::None {
            self.turn = Turn::Any;
        }
        self
    }

    /// "after its group \"g\"'s scale 1.6 and rotation", or "" when nothing
    /// on the way makes the glyphs larger or turns them.
    pub fn after(&self) -> String {
        let mut whats: Vec<&str> = self
            .causes
            .iter()
            .map(|c| c.what.as_str())
            .collect::<Vec<_>>();
        whats.dedup();
        if self.grow > 1.0 {
            whats.insert(0, "its animated size");
        }
        match whats.len() {
            0 => String::new(),
            1 => format!(" after {}", whats[0]),
            n => format!(" after {} and {}", whats[..n - 1].join(", "), whats[n - 1]),
        }
    }

    /// What to change to draw smaller, for `next`.
    pub fn hints(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in &self.causes {
            if !out.contains(&c.hint) {
                out.push(c.hint.clone());
            }
        }
        out
    }
}

fn short(v: f32) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

fn combine(a: &Turn, b: &Turn) -> Turn {
    match (a, b) {
        (Turn::Any, _) | (_, Turn::Any) => Turn::Any,
        (Turn::None, t) | (t, Turn::None) => t.clone(),
        (Turn::Angles(x), Turn::Angles(y)) => {
            let mut out: Vec<f32> = Vec::new();
            for p in x {
                for q in y {
                    let d = (p + q).rem_euclid(360.0);
                    if !out.iter().any(|o| (o - d).abs() < 1e-3) {
                        out.push(d);
                        if out.len() > MOST_ANGLES {
                            return Turn::Any;
                        }
                    }
                }
            }
            Turn::Angles(out)
        }
    }
}

/// The lowest and highest an easing goes over its segment (0 and 1 at the
/// ends; overshooting easings go beyond).
fn ease_bounds(e: &Easing) -> (f32, f32) {
    match *e {
        Easing::Linear | Easing::Steps(_) => (0.0, 1.0),
        // The curve stays inside the hull of its control points.
        Easing::CubicBezier { y1, y2, .. } => (y1.min(y2).min(0.0), y1.max(y2).max(1.0)),
        Easing::Ease(..) | Easing::Spring { .. } => {
            // Smooth curves: a fine sweep with a margin for what lies
            // between its points.
            let (mut lo, mut hi) = (0.0f32, 1.0f32);
            const N: u32 = 4096;
            for i in 1..N {
                let v = crate::ease::ease(e, i as f32 / N as f32);
                if v.is_finite() {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            let margin = 0.01 * (hi - lo);
            (lo - margin, hi + margin)
        }
    }
}

/// The range `prop` covers over the animations of `anims`, starting from
/// `range` (the value without them), widened by its wiggles.
fn span(anims: &[SAnim], prop: Prop, range: (f32, f32)) -> (f32, f32) {
    let (mut lo, mut hi) = range;
    let mut amp = 0.0f64;
    for a in anims.iter().filter(|a| a.prop == prop) {
        let num = |v: AnimValue| match v {
            AnimValue::Number(n) if n.is_finite() => Some(n),
            _ => None,
        };
        for (i, k) in a.keys.iter().enumerate() {
            let Some(b) = num(k.value) else { continue };
            lo = lo.min(b);
            hi = hi.max(b);
            if i > 0 {
                if let Some(p) = num(a.keys[i - 1].value) {
                    let (e0, e1) = ease_bounds(&k.ease);
                    for e in [e0, e1] {
                        let v = p + (b - p) * e;
                        if v.is_finite() {
                            lo = lo.min(v);
                            hi = hi.max(v);
                        }
                    }
                }
            }
        }
        amp += a.wiggle.map_or(0.0, |w| w.amp);
    }
    let amp = amp.min(MOST_SCALE as f64) as f32;
    (lo - amp, hi + amp)
}

fn animated(anims: &[SAnim], props: &[Prop]) -> bool {
    anims
        .iter()
        .any(|a| props.contains(&a.prop) && a.animates())
}

fn most(r: (f32, f32)) -> f32 {
    let m = r.0.abs().max(r.1.abs());
    if m.is_finite() {
        m.min(MOST_SCALE)
    } else {
        MOST_SCALE
    }
}

/// A transform's scale and rotation: `scale` and `rotate` static, animated
/// through `Prop::TransformScale` (both axes), `ScaleX`, `ScaleY` and
/// `Rotate`; `turns` adds rotation from elsewhere (a motion path).
fn transform_level(anims: &[SAnim], scale: [f32; 2], rotate: f32, turns: bool) -> Level {
    let sx = span(anims, Prop::TransformScale, (scale[0], scale[0]));
    let sy = span(anims, Prop::TransformScale, (scale[1], scale[1]));
    let sx = span(anims, Prop::TransformScaleX, sx);
    let sy = span(anims, Prop::TransformScaleY, sy);
    let scaled = animated(
        anims,
        &[
            Prop::TransformScale,
            Prop::TransformScaleX,
            Prop::TransformScaleY,
        ],
    );
    let uniform =
        scale[0] == scale[1] && !animated(anims, &[Prop::TransformScaleX, Prop::TransformScaleY]);
    let turn = if turns || animated(anims, &[Prop::TransformRotate]) {
        Turn::Any
    } else if rotate.rem_euclid(360.0) != 0.0 {
        Turn::Angles(vec![rotate.rem_euclid(360.0)])
    } else {
        Turn::None
    };
    Level {
        axis: [most(sx), most(sy)],
        uniform,
        exact: !scaled && scale == [1.0, 1.0] && turn == Turn::None,
        turn,
    }
}

fn kind_name(node: &SNode) -> &'static str {
    match node.kind {
        SKind::Group { .. } => "group",
        SKind::Repeat(_) => "repeat",
        SKind::Stack(_) => "stack",
        SKind::Captions(_) => "captions",
        SKind::Text(_) => "text",
        _ => "node",
    }
}

/// The reach of every text and captions node of `scene` (sizes not yet
/// grown: see [`Reach::grow`]).
pub(crate) fn reaches(scene: &Scene) -> BTreeMap<String, Reach> {
    let mut out = BTreeMap::new();
    for track in &scene.tracks {
        for node in &track.nodes {
            walk(node, &Reach::default(), &mut out);
        }
    }
    out
}

fn walk(node: &SNode, outer: &Reach, out: &mut BTreeMap<String, Reach>) {
    let c = &node.common;
    let text = matches!(node.kind, SKind::Text(_) | SKind::Captions(_));
    let whose = if text {
        "its own ".to_string()
    } else {
        format!("its {} \"{}\"'s ", kind_name(node), node.id)
    };
    let hint = if text {
        "lower its `transform.scale`".to_string()
    } else {
        format!(
            "lower the `transform.scale` of {} \"{}\"",
            kind_name(node),
            node.id
        )
    };
    let mut here = outer.clone();
    here.window = [
        here.window[0].max(node.start.0),
        here.window[1].min(node.end.0.saturating_add(here.lag)),
    ];
    let turns = c.motion.as_ref().is_some_and(|m| m.rotate);
    here.then(
        transform_level(&c.anims, c.transform.scale, c.transform.rotate, turns),
        &whose,
        "scale",
        &hint,
    );
    if let Some(mask) = &c.mask {
        for m in &mask.nodes {
            walk(m, &here, out);
        }
    }
    match &node.kind {
        SKind::Group { children, .. } => {
            for child in children {
                walk(child, &here, out);
            }
        }
        SKind::Stack(st) => {
            for child in &st.children {
                walk(child, &here, out);
            }
        }
        SKind::Repeat(r) => {
            let mut copies = here.clone();
            let n = r.count.max(1);
            let s = most(span(
                &c.anims,
                Prop::OffsetScale,
                (r.offset[3], r.offset[3]),
            ));
            let grows = if s > 1.0 {
                libm::powf(s, (n - 1) as f32).min(MOST_SCALE)
            } else {
                1.0
            };
            let step = r.offset[2].rem_euclid(360.0);
            let turn = if animated(&c.anims, &[Prop::OffsetRotate]) {
                Turn::Any
            } else if step == 0.0 || n == 1 {
                Turn::None
            } else {
                let mut angles: Vec<f32> = Vec::new();
                let mut any = false;
                for i in 0..n {
                    let d = (step * i as f32).rem_euclid(360.0);
                    if !angles.iter().any(|a| (a - d).abs() < 1e-3) {
                        angles.push(d);
                        if angles.len() > MOST_ANGLES {
                            any = true;
                            break;
                        }
                    }
                }
                if any {
                    Turn::Any
                } else {
                    Turn::Angles(angles)
                }
            };
            let exact = grows == 1.0
                && r.offset[3] == 1.0
                && turn == Turn::None
                && !animated(&c.anims, &[Prop::OffsetScale]);
            copies.then(
                Level {
                    axis: [grows, grows],
                    uniform: true,
                    turn,
                    exact,
                },
                &format!("its repeat \"{}\"'s ", node.id),
                "copies growing to",
                &format!("lower `offset.scale` or `count` of repeat \"{}\"", node.id),
            );
            copies.copies = (copies.copies * n as f64).min(1e9);
            copies.lag = copies
                .lag
                .saturating_add(r.delay.0.saturating_mul(n as i64 - 1).max(0));
            for child in &r.children {
                walk(child, &copies, out);
            }
        }
        SKind::Text(t) => {
            if let Some(st) = &t.stagger {
                let a = &st.anims;
                let sc = span(a, Prop::TransformScale, (1.0, 1.0));
                let sx = span(a, Prop::TransformScaleX, sc);
                let sy = span(a, Prop::TransformScaleY, sc);
                let moves = animated(
                    a,
                    &[
                        Prop::TransformScale,
                        Prop::TransformScaleX,
                        Prop::TransformScaleY,
                        Prop::TransformRotate,
                        Prop::TransformTranslateX,
                        Prop::TransformTranslateY,
                    ],
                );
                here.then(
                    Level {
                        axis: [most(sx), most(sy)],
                        uniform: !animated(a, &[Prop::TransformScaleX, Prop::TransformScaleY]),
                        turn: if animated(a, &[Prop::TransformRotate]) {
                            Turn::Any
                        } else {
                            Turn::None
                        },
                        exact: !moves,
                    },
                    "its stagger units' ",
                    "scale",
                    "lower the `scale` its `stagger` animates to",
                );
            }
            out.insert(node.id.clone(), here.finish());
        }
        SKind::Captions(cap) => {
            if let Some(s) = cap.active.and_then(|a| a.scale).filter(|s| *s != 1.0) {
                let m = s.abs().max(1.0);
                here.then(
                    Level {
                        axis: [m, m],
                        uniform: true,
                        turn: Turn::None,
                        exact: false,
                    },
                    "the active word's ",
                    "scale",
                    "lower `active.scale`",
                );
            }
            out.insert(node.id.clone(), here.finish());
        }
        _ => {}
    }
}

/// Shared default for nodes without a computed reach.
pub(crate) fn identity() -> Arc<Reach> {
    Arc::new(Reach::default())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    use fastframes_doc::{build_scene, BindInputs, Diagnostic, Loader, MediaKind};

    use crate::{FrameCache, NoAssets, Renderer};
    use fastframes_doc::SKind;

    struct NoFiles;

    impl Loader for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("no file {path}"))
        }

        fn media_duration(&self, _: &str, _: MediaKind) -> Option<f64> {
            None
        }
    }

    /// The generated color font `FFTestEmoji-<name>.ttf`.
    fn font(name: &str) -> Option<Arc<Vec<u8>>> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../text/tests/fonts")
            .join(format!("FFTestEmoji-{name}.ttf"));
        std::fs::read(path).ok().map(Arc::new)
    }

    /// A renderer and its warnings, or the errors.
    type Built = Result<(Renderer, Vec<Diagnostic>), Vec<Diagnostic>>;

    /// A 2048 x 2048 document of `clip` with `fonts` (name, fixture).
    fn build_with(clip: &str, fonts: &[(&str, &str)]) -> Option<Built> {
        let decl: Vec<String> = fonts
            .iter()
            .map(|(name, _)| format!(r#""{name}": {{"src": "{name}.ttf"}}"#))
            .collect();
        let json = format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 2048, "height": 2048, "fps": 30, "background": "#000000"}},
                "assets": {{"fonts": {{{}}}}},
                "tracks": [{{"id": "t", "clips": [{clip}]}}]}}"##,
            decl.join(", ")
        );
        let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
        let (scene, report) = build_scene(&raw, &BindInputs::default(), &NoFiles);
        let scene = scene.unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
        let mut data = Vec::new();
        for (name, fixture) in fonts {
            data.push((name.to_string(), font(fixture)?));
        }
        Some(
            Renderer::new(scene, data)
                .map(|(r, report)| (r, report.diagnostics))
                .map_err(|r| r.diagnostics),
        )
    }

    /// [`build_with`] font `emoji` being the gradients fixture: one of its
    /// glyphs can be drawn up to about 1,400 px.
    fn build(clip: &str) -> Option<Result<Renderer, Vec<Diagnostic>>> {
        build_with(clip, &[("emoji", "COLRv1Gradients")]).map(|r| r.map(|(r, _)| r))
    }

    /// One emoji at `size` px, `extra` added to the text node.
    fn emoji(size: u32, extra: &str) -> String {
        format!(
            r#"{{"type": "text", "id": "x", "dur": 0.5, "font": "emoji", "size": {size},
                 "box": {{"x": 0, "y": 0, "w": 2048}}, "text": "{}"{extra}}}"#,
            '\u{1F900}'
        )
    }

    /// Checks `clip`: a `missing_glyph` error (returned), or every frame
    /// passes the draw-time budget check (glyphs are not drawn, to keep the
    /// test quick).
    fn refused_or_renders(clip: &str) -> Option<Diagnostic> {
        let r = match build(clip)? {
            Ok(r) => r,
            Err(diags) => {
                return Some(
                    diags
                        .into_iter()
                        .find(|d| d.code == "missing_glyph")
                        .expect("refused for its color glyphs"),
                );
            }
        };
        r.text.dry.store(true, Ordering::Relaxed);
        for frame in 0..r.scene.frames {
            if let Err(e) = r.render_frame(frame, &NoAssets, &mut FrameCache::new(false)) {
                panic!("checked clean, but frame {frame} fails: {e}");
            }
        }
        None
    }

    #[test]
    fn an_animated_scale_is_checked_at_its_largest() {
        let anim =
            r#", "animate": [{"prop": "transform.scale", "from": 1, "to": 2.4, "dur": 0.5}]"#;
        let Some(d) = refused_or_renders(&emoji(800, anim)) else {
            panic!("accepted");
        };
        assert!(
            d.message.contains("at 1920 px after its own scale 2.4"),
            "{}",
            d.message
        );
        assert!(
            d.next.iter().any(|n| n.contains("`transform.scale`")),
            "{:?}",
            d.next
        );
        assert!(refused_or_renders(&emoji(500, anim)).is_none());
    }

    #[test]
    fn a_rotation_is_checked_at_its_widest() {
        // Near the limit, a turn makes the glyph's raster larger.
        for size in [1300, 1350, 1400] {
            for extra in [
                r#", "transform": {"rotate": 1}"#,
                r#", "transform": {"rotate": 45}"#,
                r#", "animate": [{"prop": "transform.rotate", "from": 0, "to": 45, "dur": 0.5}]"#,
            ] {
                if let Some(d) = refused_or_renders(&emoji(size, extra)) {
                    assert!(d.message.contains("rotation"), "{}", d.message);
                }
            }
        }
        let turn =
            r#", "animate": [{"prop": "transform.rotate", "from": 0, "to": 45, "dur": 0.5}]"#;
        assert!(refused_or_renders(&emoji(1400, turn)).is_some());
        assert!(refused_or_renders(&emoji(800, turn)).is_none());
    }

    #[test]
    fn stagger_units_are_checked_at_their_largest_scale() {
        let stagger = r#", "stagger": {"unit": "char", "each": 0.05, "animate": [
            {"prop": "transform.scale", "from": 1.7, "to": 1, "dur": 0.3}]}"#;
        let Some(d) = refused_or_renders(&emoji(1000, stagger)) else {
            panic!("accepted");
        };
        assert!(
            d.message.contains("stagger units' scale 1.7"),
            "{}",
            d.message
        );
        assert!(refused_or_renders(&emoji(700, stagger)).is_none());
    }

    #[test]
    fn the_active_caption_word_is_checked_at_its_scale() {
        let captions = |size: u32| {
            format!(
                r##"{{"type": "captions", "id": "c", "dur": 0.5, "font": "emoji", "size": {size},
                    "box": {{"x": 0, "y": 0, "w": 2048, "h": 2048}},
                    "active": {{"fill": "#ff0000", "scale": 1.7}},
                    "cues": [{{"text": "{e}", "start": 0, "end": 0.5,
                               "words": [{{"text": "{e}", "start": 0, "end": 0.5}}]}}]}}"##,
                e = '\u{1F900}'
            )
        };
        let Some(d) = refused_or_renders(&captions(1000)) else {
            panic!("accepted");
        };
        assert!(
            d.message.contains("active word's scale 1.7"),
            "{}",
            d.message
        );
        assert!(refused_or_renders(&captions(700)).is_none());
    }

    #[test]
    fn parents_scales_and_turns_are_named() {
        let group = |inner: &str| {
            format!(
                r#"{{"type": "group", "id": "g", "dur": 0.5,
                    "transform": {{"scale": 1.6, "rotate": 10}}, "children": [{inner}]}}"#
            )
        };
        let Some(d) = refused_or_renders(&group(&emoji(1000, ""))) else {
            panic!("accepted");
        };
        assert!(
            d.message.contains(
                "at 1600 px after its group \"g\"'s scale 1.6 and its group \"g\"'s rotation"
            ),
            "{}",
            d.message
        );
        assert!(
            d.next.iter().any(|n| n.contains("group \"g\"")),
            "{:?}",
            d.next
        );
        // Copies of a repeat grow by `offset.scale` each.
        let repeat = format!(
            r#"{{"type": "repeat", "id": "r", "dur": 0.5, "count": 3,
                "offset": {{"x": 10, "scale": 1.3}}, "children": [{}]}}"#,
            emoji(1000, "")
        );
        let Some(d) = refused_or_renders(&repeat) else {
            panic!("accepted");
        };
        assert!(
            d.message.contains("copies growing to 1.69"),
            "{}",
            d.message
        );
        assert!(refused_or_renders(&group(&emoji(600, ""))).is_none());
    }

    /// A glyph refused at the largest size an animation reaches is drawn
    /// from the next font at every frame, with a warning; the glyph does not
    /// change font in the middle of the animation.
    #[test]
    fn a_fallback_for_cost_holds_for_the_whole_animation() {
        let clip = format!(
            r#"{{"type": "text", "id": "x", "dur": 0.5, "font": ["heavy", "colr"], "size": 100,
                 "box": {{"x": 0, "y": 0, "w": 2048}}, "text": "{}",
                 "animate": [{{"prop": "size", "from": 100, "to": 2000, "dur": 0.5}}]}}"#,
            '\u{1F600}'
        );
        let fonts = [("heavy", "COLRv1Heavy"), ("colr", "COLRv1")];
        let Some(built) = build_with(&clip, &fonts) else {
            return;
        };
        let (r, diags) = built.unwrap_or_else(|d| panic!("{d:#?}"));
        let w = diags
            .iter()
            .find(|d| d.code == "color_glyph_fallback")
            .unwrap_or_else(|| panic!("{diags:#?}"));
        assert!(w.message.contains("U+1F600"), "{}", w.message);
        assert!(w.message.contains("in font \"heavy\""), "{}", w.message);
        assert!(w.message.contains("at 2000 px"), "{}", w.message);
        assert!(
            w.message.contains("font \"colr\" draws it"),
            "{}",
            w.message
        );
        // At its first frame (100 px, where the first font's glyph would
        // fit) the glyph is already the second font's.
        let p = r.text.prepared("x").unwrap();
        let colr = p.fonts[0][1];
        assert!(p.blocks[0].layout.glyphs.iter().all(|g| g.font == colr));
        let node = &r.scene.tracks[0].nodes[0];
        let SKind::Text(t) = &node.kind else {
            unreachable!()
        };
        let runs = crate::text_prep::node_runs(node, &p.fonts);
        for size in [100.0, 700.0, 1500.0, 2000.0] {
            let b = r
                .text
                .relayout("x", 0, &runs[0].1, &t.props, size, Some(2048.0), None)
                .unwrap();
            assert!(b.layout.glyphs.iter().all(|g| g.font == colr), "{size}");
        }
    }
}
