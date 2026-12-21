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
    /// The scale an animated `size` falls to under the node's own size (1
    /// when it does not shrink).
    pub low: f32,
    /// Glyphs at the same position up to whole pixels draw the same raster:
    /// nothing scales, turns or moves glyphs apart from one another.
    pub exact: bool,
    /// Copies of the node a frame can draw (repeats).
    pub copies: f64,
    /// When its copies show: each entry a group of copies and the scene
    /// times (ticks, end excluded) they can show in.
    pub shows: Vec<Show>,
    pub causes: Vec<Cause>,
    /// The node or a parent has effects: its glyphs may be drawn on a layer
    /// larger than the canvas.
    pub effects: bool,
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
            low: 1.0,
            exact: true,
            copies: 1.0,
            shows: vec![Show {
                shift: [0, 0],
                window: [i64::MIN, i64::MAX],
                copies: 1.0,
            }],
            causes: Vec::new(),
            effects: false,
            uneven: false,
        }
    }
}

/// Copies of a node that show at the same times.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Show {
    /// How much later than the node's own times they show (ticks, least and
    /// most): repeat delays.
    pub shift: [i64; 2],
    /// Scene times (ticks, end excluded) outside which they do not show:
    /// the times of the node and its parents, each moved by its shift.
    pub window: [i64; 2],
    pub copies: f64,
}

/// Groups of copies kept apart per node; more are merged.
const MOST_SHOWS: usize = 64;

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
pub(crate) fn span(anims: &[SAnim], prop: Prop, range: (f32, f32)) -> (f32, f32) {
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
        format!("its {} \"{}\"'s ", node.kind.type_name(), node.id)
    };
    let hint = if text {
        "lower its `transform.scale`".to_string()
    } else {
        format!(
            "lower the `transform.scale` of {} \"{}\"",
            node.kind.type_name(),
            node.id
        )
    };
    let mut here = outer.clone();
    here.effects |= !c.effects.is_empty();
    for s in &mut here.shows {
        s.window = [
            s.window[0].max(node.start.0.saturating_add(s.shift[0])),
            s.window[1].min(node.end.0.saturating_add(s.shift[1])),
        ];
    }
    here.shows.retain(|s| s.window[0] < s.window[1]);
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
            copies.shows = repeat_shows(&here.shows, n, r.delay.0);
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

/// The groups of copies of a repeat's children: `n` copies of each of
/// `shows`, copy `i` later by `i * delay`. Copies are grouped so there are at
/// most [`MOST_SHOWS`] groups; a group shows for as long as any of its
/// copies.
fn repeat_shows(shows: &[Show], n: u32, delay: i64) -> Vec<Show> {
    let n = n.max(1) as i64;
    if delay <= 0 {
        return shows
            .iter()
            .map(|s| Show {
                copies: s.copies * n as f64,
                ..s.clone()
            })
            .collect();
    }
    let per = (MOST_SHOWS / shows.len().max(1)).max(1) as i64;
    // Copies in each group.
    let size = (n + per - 1) / per;
    let mut out = Vec::new();
    for s in shows {
        let mut first = 0i64;
        while first < n {
            let last = (first + size - 1).min(n - 1);
            out.push(Show {
                shift: [
                    s.shift[0].saturating_add(delay.saturating_mul(first)),
                    s.shift[1].saturating_add(delay.saturating_mul(last)),
                ],
                window: s.window,
                copies: s.copies * (last - first + 1) as f64,
            });
            first = last + 1;
        }
    }
    out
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
        build_on((2048, 2048), clip, fonts)
    }

    /// A document of `clip` on a canvas of `size`, with `fonts`.
    fn build_on(size: (u32, u32), clip: &str, fonts: &[(&str, &str)]) -> Option<Built> {
        Some(try_build_on(size, clip, fonts)?.unwrap_or_else(|d| panic!("{d:#?}")))
    }

    /// [`build_on`], or the errors of a document that is not valid.
    fn try_build_on(
        size: (u32, u32),
        clip: &str,
        fonts: &[(&str, &str)],
    ) -> Option<Result<Built, Vec<Diagnostic>>> {
        let decl: Vec<String> = fonts
            .iter()
            .map(|(name, _)| format!(r#""{name}": {{"src": "{name}.ttf"}}"#))
            .collect();
        let json = format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": {}, "height": {}, "fps": 30, "background": "#000000"}},
                "assets": {{"fonts": {{{}}}}},
                "tracks": [{{"id": "t", "clips": [{clip}]}}]}}"##,
            size.0,
            size.1,
            decl.join(", ")
        );
        let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
        let (scene, report) = build_scene(&raw, &BindInputs::default(), &NoFiles);
        let Some(scene) = scene else {
            return Some(Err(report.diagnostics));
        };
        let mut data = Vec::new();
        for (name, fixture) in fonts {
            data.push((name.to_string(), font(fixture)?));
        }
        Some(Ok(Renderer::new(scene, data)
            .map(|(r, report)| (r, report.diagnostics))
            .map_err(|r| r.diagnostics)))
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
        verdict(build(clip)?.map(|r| (r, Vec::new())), clip)
    }

    /// The color glyph error `built` was refused with, or `None` once every
    /// frame passed the draw-time check (glyphs are not drawn) with no
    /// glyph drawn larger than its node's reach allows.
    fn verdict(built: Built, doc: &str) -> Option<Diagnostic> {
        let r = match built {
            Ok((r, _)) => r,
            Err(diags) => {
                let codes: Vec<String> = diags.iter().map(|d| d.code.clone()).collect();
                return Some(
                    diags
                        .into_iter()
                        .find(|d| d.code == "missing_glyph" || d.code == "color_glyphs_too_heavy")
                        .unwrap_or_else(|| {
                            panic!("refused for its color glyphs ({codes:?}): {doc}")
                        }),
                );
            }
        };
        r.text.dry.store(true, Ordering::Relaxed);
        for frame in 0..r.scene.frames {
            if let Err(e) = r.render_frame(frame, &NoAssets, &mut FrameCache::new(false)) {
                panic!("checked clean, but frame {frame} fails: {e}\n{doc}");
            }
        }
        let over = r.text.over_scale.lock().unwrap();
        assert!(
            over.is_empty(),
            "drawn larger than its reach: {over:?}\n{doc}"
        );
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

    /// A group turned one way and its text the other draw the text upright,
    /// with a skew of rounding left over: checking and drawing both treat
    /// it as none. So do repeat copies turned back to where they started.
    #[test]
    fn turns_that_cancel_are_checked_as_drawn() {
        let flag = |rotate: &str| {
            format!(
                r#"{{"type": "group", "id": "g", "dur": 0.5, "transform": {{"scale": 100, "rotate": 10}},
                    "children": [{}]}}"#,
                emoji(300, &format!(r#", "transform": {{"rotate": {rotate}}}"#))
            )
        };
        for rotate in ["-10", "-9.9999999"] {
            if let Some(d) = refused_or_renders(&flag(rotate)) {
                assert_eq!(d.code, "missing_glyph");
            }
        }
        let copies = format!(
            r#"{{"type": "repeat", "id": "r", "dur": 0.5, "count": 3,
                "offset": {{"rotate": 180}}, "children": [{}]}}"#,
            emoji(1300, "")
        );
        assert!(refused_or_renders(&copies).is_none());
    }

    /// Effects draw into a layer that may reach past the canvas: checking
    /// sizes the glyph's raster on that layer, as drawing does.
    #[test]
    fn glyphs_on_effect_layers_are_checked_on_the_layer() {
        let big = r#"{"type": "text", "id": "x", "dur": 0.1, "font": "emoji", "size": 2000,
            "box": {"x": -300, "y": -300, "w": 3000}, "text": "EMOJI", "overflow": "visible"EFFECTS}"#
            .replace("EMOJI", "\u{1F900}");
        let blur = r#", "effects": [{"type": "blur", "radius": 250}]"#;
        let shadow =
            r##"[{"type": "drop_shadow", "dx": 0, "dy": 0, "blur": 250, "color": "#00000080"}]"##;
        let docs = [
            big.replace("EFFECTS", blur),
            format!(
                r#"{{"type": "group", "id": "g", "dur": 0.1, "effects": {shadow}, "children": [{}]}}"#,
                big.replace("EFFECTS", "")
            ),
            format!(
                r#"{{"type": "group", "id": "g", "dur": 0.1, "effects": [{{"type": "blur", "radius": 250}}], "children": [{}]}}"#,
                big.replace("EFFECTS", "")
            ),
        ];
        for doc in &docs {
            let built = build_on((1000, 1000), doc, &[("emoji", "COLRv1Gradients")]).unwrap();
            verdict(built, doc);
        }
    }

    /// The largest size of an overshooting `size` animation is bounded by
    /// its ease, not by the frames sampled: a spring from 10 to 790 px
    /// peaks near 1,474 px. A glyph refused at that size is refused by
    /// `check`, or drawn with the next font at every frame.
    #[test]
    fn an_overshooting_size_is_checked_at_its_peak() {
        let spring = |to: u32| {
            format!(
                r#", "animate": [{{"prop": "size", "from": 10, "to": {to}, "dur": 0.5,
                    "ease": {{"type": "spring", "stiffness": 170, "damping": 1, "mass": 1}}}}]"#
            )
        };
        let clip = emoji(10, &spring(790));
        let Some(d) = refused_or_renders(&clip) else {
            panic!("accepted");
        };
        assert!(
            d.message.contains("after its animated size"),
            "{}",
            d.message
        );
        let clip = format!(
            r#"{{"type": "text", "id": "x", "dur": 0.5, "font": ["heavy", "colr"], "size": 10,
                "box": {{"x": 0, "y": 0, "w": 2048}}, "text": "{}"{}}}"#,
            '\u{1F600}',
            spring(836)
        );
        let built = build_with(&clip, &[("heavy", "COLRv1Heavy"), ("colr", "COLRv1")]).unwrap();
        let Ok((_, warnings)) = &built else {
            panic!("refused");
        };
        assert!(
            warnings.iter().any(|w| w.code == "color_glyph_fallback"),
            "{warnings:?}"
        );
        assert!(verdict(built, &clip).is_none());
    }

    /// A glyph checked just under its limit is accepted at every sub-pixel
    /// position: checking and drawing pad its raster alike.
    #[test]
    fn a_glyph_at_its_limit_is_checked_at_every_sub_pixel_position() {
        let mut accepted = 0;
        for i in 0..32 {
            let clip = format!(
                r#"{{"type": "text", "id": "x", "dur": 0.04, "font": "emoji", "size": 1424.2313,
                    "box": {{"x": {}, "y": {}, "w": 2040}}, "text": "{}"}}"#,
                i as f32 / 32.0,
                (i * 7 % 32) as f32 / 32.0,
                '\u{1F900}'
            );
            if refused_or_renders(&clip).is_none() {
                accepted += 1;
            }
        }
        assert!(accepted == 0 || accepted == 32, "{accepted}");
    }

    /// An `html` node is a leaf with a box, like an image: text next to it
    /// in a stack is checked at its own size, and laid out beside it.
    #[test]
    fn text_beside_an_html_node_is_checked() {
        let stack = |size: u32| {
            format!(
                r#"{{"type": "stack", "id": "s", "dur": 0.5, "direction": "row", "gap": 10,
                    "box": {{"x": 0, "y": 0}}, "children": [
                    {{"type": "html", "id": "page", "src": "page.html", "dur": 0.5,
                      "box": {{"w": 300, "h": 200}}}},
                    {{"type": "text", "id": "x", "dur": 0.5, "font": "emoji", "size": {size},
                      "text": "{}"}}]}}"#,
                '\u{1F900}'
            )
        };
        let Some(Ok(r)) = build(&stack(500)) else {
            panic!("refused");
        };
        assert!(r.text.reach("x").shows.len() == 1);
        assert!(r.text.prepared("x").is_some());
        let Some(Err(d)) = build(&stack(2000)) else {
            panic!("accepted");
        };
        assert!(d.iter().any(|d| d.code == "missing_glyph"), "{d:#?}");
    }

    /// A small deterministic generator (xorshift).
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// A number in `lo..hi`.
        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * (self.next() % 1_000_000) as f64 / 1_000_000.0
        }

        fn chance(&mut self, p: f64) -> bool {
            self.range(0.0, 1.0) < p
        }

        fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[(self.next() % items.len() as u64) as usize]
        }
    }

    /// Random documents over what the reach models: nested groups, stacks
    /// and repeats with static, eased and wiggled transforms, stagger,
    /// captions, animated sizes and effects, near the limits of a glyph.
    struct Gen {
        rng: Rng,
        ids: u32,
    }

    const EASES: [&str; 7] = [
        r#""linear""#,
        r#""out-back""#,
        r#""in-out-back""#,
        r#""spring""#,
        r#""in-back""#,
        r#""cubic-bezier(0.3, -0.6, 0.7, 1.6)""#,
        r#"{"type": "spring", "stiffness": 300, "damping": 4}"#,
    ];

    impl Gen {
        fn id(&mut self, kind: &str) -> String {
            self.ids += 1;
            format!("{kind}{}", self.ids)
        }

        fn ease(&mut self) -> String {
            self.rng.pick(&EASES).to_string()
        }

        /// A tween of `prop` between two values of `lo..hi`.
        fn tween(&mut self, prop: &str, lo: f64, hi: f64) -> String {
            let (from, to) = (self.rng.range(lo, hi), self.rng.range(lo, hi));
            let at = self.rng.range(0.0, 0.2);
            let dur = self.rng.range(0.1, 0.4);
            let ease = self.ease();
            format!(
                r#"{{"prop": "{prop}", "from": {from:.3}, "to": {to:.3}, "at": {at:.3}, "dur": {dur:.3}, "ease": {ease}}}"#
            )
        }

        fn wiggle(&mut self, prop: &str, amp: f64) -> String {
            let amp = self.rng.range(amp / 10.0, amp);
            let freq = self.rng.range(1.0, 12.0);
            let seed = self.rng.next() % 100;
            format!(
                r#"{{"prop": "{prop}", "wiggle": {{"amp": {amp:.3}, "freq": {freq:.2}, "seed": {seed}}}}}"#
            )
        }

        /// Transform fields and animations of a node.
        fn motion(&mut self) -> (String, Vec<String>) {
            let mut fields = String::new();
            let mut anims = Vec::new();
            let mut t = Vec::new();
            let mut uneven = false;
            if self.rng.chance(0.4) {
                if self.rng.chance(0.3) {
                    uneven = true;
                    let (x, y) = (self.rng.range(0.3, 1.8), self.rng.range(0.3, 1.8));
                    t.push(format!(r#""scale": {{"x": {x:.3}, "y": {y:.3}}}"#));
                } else {
                    t.push(format!(r#""scale": {:.3}"#, self.rng.range(0.3, 2.0)));
                }
            }
            if self.rng.chance(0.4) {
                let r = *[0.0, 90.0, 180.0, -10.0, 10.0, 45.0, 1.0]
                    .get((self.rng.next() % 7) as usize)
                    .unwrap();
                t.push(format!(r#""rotate": {r}"#));
            }
            if !t.is_empty() {
                fields.push_str(&format!(r#", "transform": {{{}}}"#, t.join(", ")));
            }
            if self.rng.chance(0.3) {
                anims.push(self.tween("transform.scale", 0.2, 1.6));
            }
            if self.rng.chance(0.15) {
                let p = self.rng.pick(&["transform.scale.x", "transform.scale.y"]);
                anims.push(self.tween(p, 0.3, 1.6));
            }
            if self.rng.chance(0.2) {
                anims.push(self.tween("transform.rotate", -60.0, 60.0));
            }
            if self.rng.chance(0.15) {
                let p = if uneven {
                    "transform.scale.x"
                } else {
                    "transform.scale"
                };
                anims.push(self.wiggle(p, 0.5));
            }
            if self.rng.chance(0.15) {
                anims.push(self.wiggle("transform.rotate", 20.0));
            }
            if self.rng.chance(0.2) {
                anims.push(self.tween("box.x", -800.0, 1500.0));
            }
            if self.rng.chance(0.1) {
                let e = if self.rng.chance(0.5) {
                    r#"{"type": "blur", "radius": 120}"#
                } else {
                    r##"{"type": "drop_shadow", "dx": 30, "dy": 10, "blur": 200, "color": "#00000080"}"##
                };
                fields.push_str(&format!(r#", "effects": [{e}]"#));
            }
            (fields, anims)
        }

        fn animate(anims: &[String]) -> String {
            if anims.is_empty() {
                String::new()
            } else {
                format!(r#", "animate": [{}]"#, anims.join(", "))
            }
        }

        fn text(&mut self, in_stack: bool) -> String {
            let id = self.id("t");
            // Text that re-wraps is sized near the limit of a glyph, where
            // counting its rasters matters.
            let rewrap = self.rng.chance(0.3);
            let size = if rewrap {
                self.rng.range(900.0, 1450.0)
            } else {
                self.rng.range(150.0, 1500.0)
            };
            let glyphs = [
                "\u{1F900}",
                "\u{1F900}\u{1F900}",
                "\u{1F900}\n\u{1F900}",
                "\u{1F900}\u{1F900}\u{1F900}",
            ];
            let text = self.rng.pick(&glyphs).replace('\n', "\\n");
            // Widths around where the text wraps (a glyph is about an em
            // wide): animated across them, the text re-wraps.
            let width = |g: &mut Self| g.rng.range(0.8, 3.6) * size;
            let w = if rewrap { width(self) } else { 4000.0 };
            let place = if in_stack {
                String::new()
            } else {
                // Re-wrapping text mostly on the canvas, where it is drawn.
                let (lo, hi) = if rewrap {
                    (-200.0, 400.0)
                } else {
                    (-1200.0, 1800.0)
                };
                let (x, y) = (self.rng.range(lo, hi), self.rng.range(lo, hi));
                format!(r#", "box": {{"x": {x:.3}, "y": {y:.3}, "w": {w:.3}}}"#)
            };
            let (mut fields, mut anims) = if rewrap && self.rng.chance(0.5) {
                (String::new(), Vec::new())
            } else {
                self.motion()
            };
            if rewrap {
                if !in_stack {
                    let to = width(self);
                    let ease = self.ease();
                    anims.push(format!(
                        r#"{{"prop": "box.w", "from": {w:.3}, "to": {to:.3}, "dur": 0.5, "ease": {ease}}}"#
                    ));
                }
                let spacing = self.rng.pick(&["0", "0.5", "0.25", "0.37"]);
                let line = self.rng.pick(&["1.0", "1.0003", "1.5"]);
                fields.push_str(&format!(
                    r#", "letter_spacing": {spacing}, "line_height": {line}"#
                ));
                if self.rng.chance(0.5) {
                    fields.push_str(
                        r##", "shadow": {"dx": 3, "dy": 3, "blur": 0, "color": "#000000"}"##,
                    );
                }
            }
            if self.rng.chance(0.2) {
                anims.push(self.tween("size", size * 0.3, size * 1.1));
            }
            let mut extra = String::new();
            if self.rng.chance(0.15) {
                let stagger = self.tween("transform.scale", 0.3, 1.8);
                extra.push_str(&format!(
                    r#", "stagger": {{"unit": "char", "each": 0.1, "animate": [{stagger}]}}"#
                ));
            }
            if !in_stack && self.rng.chance(0.1) {
                let text = text.replace("\\n", "");
                let scale = self.rng.range(1.0, 1.8);
                return format!(
                    r##"{{"type": "captions", "id": "{id}", "dur": 0.6, "font": "emoji", "size": {size:.3}{place},
                        "active": {{"fill": "#ff0000", "scale": {scale:.3}}}{fields}{},
                        "cues": [{{"text": "{text}", "start": 0, "end": 0.6,
                                   "words": [{{"text": "{text}", "start": 0, "end": 0.6}}]}}]}}"##,
                    Self::animate(&anims)
                );
            }
            format!(
                r#"{{"type": "text", "id": "{id}", "dur": 0.6, "font": "emoji", "size": {size:.3}{place},
                    "text": "{text}", "overflow": "visible"{fields}{extra}{}}}"#,
                Self::animate(&anims)
            )
        }

        /// Heavy glyphs near the limit whose box width animates across the
        /// widths where they wrap: the layout, and the sub-pixel positions
        /// of its glyphs, change over time.
        fn rewrapping(&mut self) -> String {
            let id = self.id("w");
            // A whole number of pixels: lines a whole number apart.
            let size = self.rng.range(1100.0, 1450.0).round();
            let (narrow, wide) = (
                self.rng.range(1.0, 1.15) * size,
                self.rng.range(2.2, 3.3) * size,
            );
            let (from, to) = if self.rng.chance(0.5) {
                (narrow, wide)
            } else {
                (wide, narrow)
            };
            // Lines a whole number of pixels apart share rasters when the
            // text wraps one glyph per line; letter spacing moves glyphs on
            // one line to other sub-pixel positions.
            let spacing = self.rng.pick(&["0", "0.5", "0.37", "0.25"]);
            let line = if self.rng.chance(0.8) {
                "1.0"
            } else {
                "1.0003"
            };
            let shadow = if self.rng.chance(0.8) {
                r##", "shadow": {"dx": 3, "dy": 3, "blur": 0, "color": "#000000"}"##
            } else {
                ""
            };
            let (x, y) = (self.rng.range(0.0, 100.0), self.rng.range(0.0, 100.0));
            let text = "\u{1F900}\u{1F900}\u{1F900}";
            if self.rng.chance(0.3) {
                let sid = self.id("s");
                return format!(
                    r#"{{"type": "stack", "id": "{sid}", "dur": 0.6, "direction": "column", "align": "stretch",
                        "box": {{"x": {x:.2}, "y": {y:.2}, "w": {from:.2}}},
                        "animate": [{{"prop": "box.w", "from": {from:.2}, "to": {to:.2}, "dur": 0.5}}],
                        "children": [{{"type": "text", "id": "{id}", "dur": 0.6, "font": "emoji", "size": {size:.3},
                            "text": "{text}", "overflow": "visible", "letter_spacing": {spacing},
                            "line_height": {line}{shadow}}}]}}"#
                );
            }
            format!(
                r#"{{"type": "text", "id": "{id}", "dur": 0.6, "font": "emoji", "size": {size:.3},
                    "box": {{"x": {x:.2}, "y": {y:.2}, "w": {from:.2}}}, "text": "{text}", "overflow": "visible",
                    "letter_spacing": {spacing}, "line_height": {line}{shadow},
                    "animate": [{{"prop": "box.w", "from": {from:.2}, "to": {to:.2}, "dur": 0.5}}]}}"#
            )
        }

        /// Text that shrinks into its box, in and out of a stretching
        /// column, with a box or column width that may animate and a size
        /// that may too: it can be drawn at any size down to `min_size`. Its
        /// fonts include bitmap fonts with a damaged strike in that range.
        fn shrinking(&mut self) -> String {
            let id = self.id("k");
            let size = self.rng.range(40.0, 400.0).round();
            let min = (size * self.rng.range(0.1, 0.9)).round().max(1.0);
            let fonts = self.rng.pick(&[
                r#"["emoji"]"#,
                r#"["strikes", "colr"]"#,
                r#"["strikesL", "colr"]"#,
                r#"["strikes"]"#,
                r#"["strikesL"]"#,
                r#"["colr", "strikes"]"#,
            ]);
            let n = 1 + self.rng.next() % 12;
            let text = "\u{1F600}".repeat(n as usize);
            let (w, h) = (
                self.rng.range(0.5, 6.0) * size,
                self.rng.range(1.0, 2.5) * size,
            );
            let to = self.rng.range(0.3, 1.5) * w;
            let mut anims = Vec::new();
            if self.rng.chance(0.3) {
                anims.push(self.tween("size", size * 0.3, size * 1.2));
            }
            let (x, y) = (self.rng.range(0.0, 400.0), self.rng.range(0.0, 400.0));
            if self.rng.chance(0.5) {
                let sid = self.id("s");
                let width = if self.rng.chance(0.5) {
                    format!(
                        r#", "animate": [{{"prop": "box.w", "from": {w:.2}, "to": {to:.2}, "dur": 0.5}}]"#
                    )
                } else {
                    String::new()
                };
                return format!(
                    r#"{{"type": "stack", "id": "{sid}", "dur": 0.6, "direction": "column", "align": "stretch",
                        "box": {{"x": {x:.2}, "y": {y:.2}, "w": {w:.2}}}{width},
                        "children": [{{"type": "text", "id": "{id}", "dur": 0.6, "font": {fonts}, "size": {size},
                            "box": {{"h": {h:.2}}}, "text": "{text}", "overflow": "shrink", "min_size": {min}{}}}]}}"#,
                    Self::animate(&anims)
                );
            }
            if self.rng.chance(0.5) {
                anims.push(format!(
                    r#"{{"prop": "box.w", "from": {w:.2}, "to": {to:.2}, "dur": 0.5}}"#
                ));
            }
            format!(
                r#"{{"type": "text", "id": "{id}", "dur": 0.6, "font": {fonts}, "size": {size},
                    "box": {{"x": {x:.2}, "y": {y:.2}, "w": {w:.2}, "h": {h:.2}}}, "text": "{text}",
                    "overflow": "shrink", "min_size": {min}{}}}"#,
                Self::animate(&anims)
            )
        }

        fn node(&mut self, depth: u32) -> String {
            if depth == 0 && self.rng.chance(0.25) {
                return self.rewrapping();
            }
            if depth == 0 && self.rng.chance(0.2) {
                return self.shrinking();
            }
            let roll = self.rng.range(0.0, 1.0);
            if depth >= 3 || roll < 0.4 {
                return self.text(false);
            }
            let (fields, anims) = self.motion();
            let anims = Self::animate(&anims);
            if roll < 0.65 {
                let n = 1 + self.rng.next() % 2;
                let children: Vec<String> = (0..n).map(|_| self.node(depth + 1)).collect();
                let id = self.id("g");
                format!(
                    r#"{{"type": "group", "id": "{id}", "dur": 0.6{fields}{anims}, "children": [{}]}}"#,
                    children.join(", ")
                )
            } else if roll < 0.85 {
                let count = 1 + self.rng.next() % 4;
                let mut offset = vec![format!(r#""x": {:.2}"#, self.rng.range(-300.0, 300.0))];
                if self.rng.chance(0.5) {
                    let r = self.rng.pick(&["90", "180", "-180", "10", "0.5"]);
                    offset.push(format!(r#""rotate": {r}"#));
                }
                if self.rng.chance(0.5) {
                    offset.push(format!(r#""scale": {:.3}"#, self.rng.range(0.6, 1.4)));
                }
                let delay = if self.rng.chance(0.5) {
                    format!(r#", "delay": {:.2}"#, self.rng.range(0.05, 0.5))
                } else {
                    String::new()
                };
                let child = self.node(depth + 1);
                let id = self.id("r");
                format!(
                    r#"{{"type": "repeat", "id": "{id}", "dur": 0.6, "count": {count}{delay},
                        "offset": {{{}}}{fields}{anims}, "children": [{child}]}}"#,
                    offset.join(", ")
                )
            } else {
                let n = 1 + self.rng.next() % 2;
                let children: Vec<String> = (0..n).map(|_| self.text(true)).collect();
                let id = self.id("s");
                let (x, y) = (
                    self.rng.range(-600.0, 1200.0),
                    self.rng.range(-600.0, 1200.0),
                );
                let dir = self.rng.pick(&["row", "column"]);
                // A column stretching its text to an animated width.
                let stretch = if dir == "column" && self.rng.chance(0.5) {
                    let (from, to) = (self.rng.range(600.0, 4000.0), self.rng.range(600.0, 4000.0));
                    format!(
                        r#", "align": "stretch", "box": {{"x": {x:.2}, "y": {y:.2}, "w": {from:.2}}},
                           "animate": [{{"prop": "box.w", "from": {from:.2}, "to": {to:.2}, "dur": 0.5}}]"#
                    )
                } else {
                    format!(r#", "box": {{"x": {x:.2}, "y": {y:.2}}}{anims}"#)
                };
                format!(
                    r#"{{"type": "stack", "id": "{id}", "dur": 0.6, "direction": "{dir}", "gap": 10{stretch}{fields}, "children": [{}]}}"#,
                    children.join(", ")
                )
            }
        }
    }

    /// Runs `cases` random documents from `seed`: whatever `check` accepts,
    /// every frame passes the check made before drawing it, and no glyph is
    /// drawn larger than its node's reach. The numbers accepted and not
    /// valid or refused for another reason.
    fn random_documents(seed: u64, cases: u32) -> (u32, u32) {
        let (mut accepted, mut invalid) = (0, 0);
        let canvases = [(1000, 1000), (1080, 1920), (2048, 2048), (3840, 2160)];
        for case in 0..cases {
            // SplitMix64 of the seed and case: unrelated starting states.
            let mut z = seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add((case as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9));
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let mut g = Gen {
                rng: Rng(z | 1),
                ids: 0,
            };
            let canvas = canvases[(g.rng.next() % 4) as usize];
            let clip = g.node(0);
            let fonts = [
                ("emoji", "COLRv1Gradients"),
                ("colr", "COLRv1"),
                ("strikes", "sbixStrikes"),
                ("strikesL", "sbixStrikesLarge"),
            ];
            let built = match try_build_on(canvas, &clip, &fonts) {
                Some(Ok(b)) => b,
                Some(Err(d)) => {
                    invalid += 1;
                    eprintln!("case {case} is not valid: {}: {}", d[0].code, d[0].message);
                    continue;
                }
                None => return (0, 0),
            };
            // Refused for something else (text that overflows its box).
            if let Err(d) = &built {
                if !d
                    .iter()
                    .any(|d| d.code == "missing_glyph" || d.code == "color_glyphs_too_heavy")
                {
                    invalid += 1;
                    continue;
                }
            }
            if verdict(built, &format!("case {case} on {canvas:?}: {clip}")).is_none() {
                accepted += 1;
            }
        }
        (accepted, invalid)
    }

    #[test]
    fn random_documents_checked_clean_draw_every_frame() {
        if font("COLRv1Gradients").is_none() {
            return;
        }
        let (accepted, invalid) = random_documents(1, 32);
        assert!(
            accepted >= 8 && invalid <= 3,
            "{accepted} of 32 accepted, {invalid} not valid"
        );
    }

    /// More random documents: `cargo test -p fastframes-render --release
    /// random_documents_many -- --ignored` (2,000 by default; set
    /// `FASTFRAMES_RANDOM_CASES` and `FASTFRAMES_RANDOM_SEED` for others).
    #[test]
    #[ignore]
    fn random_documents_many() {
        let cases = std::env::var("FASTFRAMES_RANDOM_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2000);
        let seed = std::env::var("FASTFRAMES_RANDOM_SEED")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(7);
        let (accepted, invalid) = random_documents(seed, cases);
        eprintln!("{accepted} of {cases} accepted, {invalid} not valid");
    }
}
