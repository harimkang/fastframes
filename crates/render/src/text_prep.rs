//! Check-time text preparation: loading the declared fonts, laying out every
//! text node and caption cue once, fitting text to its box, and building
//! glyph outlines.
//!
//! Problems found here are the layout-stage diagnostics `Renderer::new`
//! reports.

use std::collections::BTreeMap;
use std::sync::Arc;

use fastframes_doc::{
    Align as DocAlign, BreakMode as DocBreak, Category, Diagnostic, Fps, Overflow, Prop, SAnim,
    SKind, SNode, STextProps, Scene, Severity, Skipped, Target as DiagTarget, Ticks,
    TICKS_PER_SECOND,
};
use fastframes_text::{
    layout, Align, BreakMode, FontDb, FontId, OutlineSink, TextError, TextLayout, TextStyle,
};
use serde_json::json;
use tiny_skia::{Path, PathBuilder};

use crate::cache::Fnv;

/// Slack when comparing laid-out text with its box, in pixels.
const FIT_EPS: f32 = 0.01;

/// One laid-out piece of text: the text of a `text` node, or one cue.
#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub layout: Arc<TextLayout>,
    /// The font size after any shrinking.
    pub size: f32,
    /// Hash of everything the layout depends on.
    pub key: u128,
}

/// The prepared text of one node.
#[derive(Clone, Debug)]
pub(crate) struct Prepared {
    pub fonts: Vec<FontId>,
    /// One block for `text`, one per cue for `captions`.
    pub blocks: Vec<Block>,
    /// `size` or `box.w` is animated: lay out again at each frame.
    pub dynamic: bool,
}

/// Fonts, glyph outlines and the prepared text of every node of a scene.
pub(crate) struct TextEngine {
    pub db: FontDb,
    /// Hash of the font names and data.
    pub fonts_key: u128,
    /// Glyph outlines in font units, y down; `None` for glyphs without one.
    glyphs: BTreeMap<(u32, u16), Option<Path>>,
    nodes: BTreeMap<String, Prepared>,
}

impl TextEngine {
    pub fn prepared(&self, id: &str) -> Option<&Prepared> {
        self.nodes.get(id)
    }

    /// The outline of `glyph` in font units with y growing downwards.
    pub fn glyph(&self, font: FontId, glyph: u16) -> Option<std::borrow::Cow<'_, Path>> {
        match self.glyphs.get(&(font.0, glyph)) {
            Some(p) => p.as_ref().map(std::borrow::Cow::Borrowed),
            // A layout made at render time may use a glyph not seen at check
            // time; build it on the spot.
            None => outline(&self.db, font, glyph).map(std::borrow::Cow::Owned),
        }
    }

    pub fn units_per_em(&self, font: FontId) -> f32 {
        self.db.units_per_em(font) as f32
    }

    /// Lays out `text` for a frame of a node whose size or width is animated.
    pub fn relayout(
        &self,
        text: &str,
        props: &STextProps,
        fonts: &[FontId],
        size: f32,
        w: f32,
        h: Option<f32>,
    ) -> Option<Block> {
        match fit_text(self, text, props, fonts, size, w, h) {
            Fitted::Fits(b) | Fitted::Shrunk(b) | Fitted::Overflows(b) => Some(b),
            Fitted::Failed(_) => None,
        }
    }
}

/// Builds the text engine for `scene` with the supplied fonts, adding the
/// layout diagnostics to `diags`.
pub(crate) fn prepare(
    scene: &Scene,
    fonts: &[(String, Arc<Vec<u8>>)],
    diags: &mut Vec<Diagnostic>,
    skipped: &mut Vec<Skipped>,
) -> TextEngine {
    let mut db = FontDb::new();
    let mut h = Fnv::new();
    for name in scene.fonts.keys() {
        let target = Some(DiagTarget {
            kind: "font".into(),
            id: name.clone(),
        });
        let path = format!("/assets/fonts/{}", pointer_escape(name));
        let Some((_, data)) = fonts.iter().find(|(n, _)| n == name) else {
            diags.push(Diagnostic {
                code: "font_not_loaded".into(),
                severity: Severity::Error,
                category: Category::Structure,
                path,
                target,
                message: format!("font \"{name}\" is declared but was not loaded"),
                next: vec![format!(
                    "Make sure the file `{}` exists and is passed to the renderer.",
                    scene.fonts[name]
                )],
                fix: None,
                at: None,
            });
            continue;
        };
        match db.add(name, data.clone()) {
            Ok(_) => {
                h.str(name);
                h.bulk(data);
            }
            Err(e) => diags.push(Diagnostic {
                code: "invalid_font".into(),
                severity: Severity::Error,
                category: Category::Structure,
                path,
                target,
                message: format!("font \"{name}\" cannot be used: {e}"),
                next: vec!["Use an OpenType (.otf) or TrueType (.ttf) font file.".into()],
                fix: None,
                at: None,
            }),
        }
    }
    let mut engine = TextEngine {
        db,
        fonts_key: h.finish(),
        glyphs: BTreeMap::new(),
        nodes: BTreeMap::new(),
    };
    let fonts_ok = !diags.iter().any(|d| d.severity == Severity::Error);
    let fps = scene.canvas.fps;
    for track in &scene.tracks {
        for node in &track.nodes {
            prepare_node(&mut engine, node, fps, fonts_ok, diags, skipped);
        }
    }
    // Outlines of every glyph the prepared layouts use, built once.
    let mut wanted: Vec<(FontId, u16)> = Vec::new();
    for p in engine.nodes.values() {
        for b in &p.blocks {
            wanted.extend(b.layout.glyphs.iter().map(|g| (g.font, g.id)));
        }
    }
    for (font, id) in wanted {
        if let std::collections::btree_map::Entry::Vacant(e) = engine.glyphs.entry((font.0, id)) {
            e.insert(outline(&engine.db, font, id));
        }
    }
    engine
}

fn pointer_escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

fn prepare_node(
    engine: &mut TextEngine,
    node: &SNode,
    fps: Fps,
    fonts_ok: bool,
    diags: &mut Vec<Diagnostic>,
    skipped: &mut Vec<Skipped>,
) {
    if let Some(mask) = &node.common.mask {
        for m in &mask.nodes {
            prepare_node(engine, m, fps, fonts_ok, diags, skipped);
        }
    }
    let (props, texts): (&STextProps, Vec<(String, &str)>) = match &node.kind {
        SKind::Group { children, .. } | SKind::Repeat(fastframes_doc::SRepeat { children, .. }) => {
            for child in children {
                prepare_node(engine, child, fps, fonts_ok, diags, skipped);
            }
            return;
        }
        SKind::Text(t) => (&t.props, vec![("/text".to_string(), t.text.as_str())]),
        SKind::Captions(c) => (
            &c.props,
            c.cues
                .iter()
                .enumerate()
                .map(|(k, cue)| (format!("/cues/{k}/text"), cue.text.as_str()))
                .collect(),
        ),
        _ => return,
    };
    let d = Diags { node };
    let Some(w) = node.common.boxx.w else {
        diags.push(d.make(
            "missing_box_width",
            Severity::Error,
            "/box",
            format!(
                "{} \"{}\" has no `box.w`; text needs a width to wrap in",
                kind_word(node),
                node.id
            ),
            vec!["Give the node a `box.w`.".into()],
        ));
        return;
    };
    if !fonts_ok {
        // The font problems are already reported; laying out would only
        // repeat them.
        return;
    }
    let mut fonts = Vec::new();
    for name in std::iter::once(&props.font).chain(props.fallback.iter()) {
        match engine.db.id(name) {
            Some(id) => fonts.push(id),
            // The resolver reports undeclared fonts.
            None => return,
        }
    }
    let h = node.common.boxx.h;
    let dynamic = node
        .common
        .anims
        .iter()
        .any(|a| matches!(a.prop, Prop::Size | Prop::BoxW) && a.animates());
    let mut blocks = Vec::new();
    let mut failed = false;
    let mut shrunk: Vec<(usize, f32)> = Vec::new();
    for (k, (field, text)) in texts.iter().enumerate() {
        let at = cue_time(node, k);
        let cue = matches!(node.kind, SKind::Captions(_)).then_some(k);
        match fit_text(engine, text, props, &fonts, props.size, w, h) {
            Fitted::Fits(b) => blocks.push(b),
            Fitted::Shrunk(b) => {
                shrunk.push((k, b.size));
                blocks.push(b);
            }
            Fitted::Overflows(b) => {
                match props.overflow {
                    Overflow::Visible => {}
                    _ => {
                        failed = true;
                        let mut diag = d.overflow(props, &b, w, h, cue);
                        diag.at = at;
                        diags.push(diag);
                    }
                }
                blocks.push(b);
            }
            Fitted::Failed(e) => {
                failed = true;
                let mut diag = d.text_error(&e, field);
                diag.at = at;
                diags.push(diag);
            }
        }
    }
    // An animated height alone does not lay the text out again, so only the
    // `error` mode can be decided for it here.
    let animated_h = node
        .common
        .anims
        .iter()
        .any(|a| a.prop == Prop::BoxH && a.animates());
    let check_frames = match props.overflow {
        Overflow::Visible => false,
        Overflow::Error => dynamic || animated_h,
        Overflow::Shrink => dynamic,
    };
    if check_frames && !failed {
        let samples = dynamic_samples(node, fps);
        let found = dynamic_overflow(
            engine,
            node,
            props,
            &fonts,
            &texts,
            w,
            h,
            &samples.times,
            &d,
        );
        if let Some(diag) = found {
            failed = true;
            diags.push(diag);
        } else if samples.frames_checked < samples.frames {
            skipped.push(Skipped {
                check: "text_overflow".into(),
                target: Some(DiagTarget {
                    kind: "node".into(),
                    id: node.id.clone(),
                }),
                reason: format!(
                    "checked at {} of {} frames while it animates (every keyframe and up to {PER_SEGMENT} frames between two keyframes); an overflow between them may be missed",
                    samples.frames_checked, samples.frames
                ),
            });
        }
    }
    if !shrunk.is_empty() {
        let smallest = shrunk.iter().map(|s| s.1).fold(f32::INFINITY, f32::min);
        let message = match node.kind {
            SKind::Captions(_) => format!(
                "{} of {} cues of \"{}\" were shrunk to fit the box, the smallest from {} px to {} px",
                shrunk.len(),
                texts.len(),
                node.id,
                props.size,
                smallest
            ),
            _ => format!(
                "text of \"{}\" was shrunk from {} px to {} px to fit its box",
                node.id, props.size, smallest
            ),
        };
        diags.push(d.make(
            "text_shrunk",
            Severity::Warning,
            "/size",
            message,
            vec!["Shorten the text or enlarge the box to keep the full size.".into()],
        ));
    }
    if !failed {
        engine.nodes.insert(
            node.id.clone(),
            Prepared {
                fonts,
                blocks,
                dynamic,
            },
        );
    }
}

/// Most frames checked for overflow between two keyframes of `size`,
/// `box.w` or `box.h` (evenly spaced, the first and last included). Enough to
/// follow an overshooting ease; a segment with fewer frames is checked at
/// every one.
const PER_SEGMENT: u64 = 48;

/// `prop` at `local` without its wiggles, moved by their full amplitude in
/// direction `sign` (not below 0); the animated value without wiggles.
fn worst(anims: &[SAnim], prop: Prop, local: Ticks, v: f32, sign: f32) -> f32 {
    let (base, reach) = crate::eval::wiggle_span(anims, prop, local, v);
    let n = if reach > 0.0 {
        (base + sign * reach).max(0.0)
    } else {
        base
    };
    if n.is_finite() {
        n
    } else {
        v
    }
}

/// Where an animated text node is checked for overflow.
struct Samples {
    /// Times relative to the node's start.
    times: Vec<Ticks>,
    /// Frames the node is on screen.
    frames: u64,
    /// Of those, the frames in `times`.
    frames_checked: u64,
}

/// Times, relative to the node's start, at which an animated text node is
/// checked: every keyframe and wiggle start of `size`, `box.w` and `box.h`,
/// and between two breakpoints (the node's ends and those times) each frame,
/// or [`PER_SEGMENT`] evenly spaced frames when there are more. Wiggles are
/// taken at their full amplitude at each of these times.
fn dynamic_samples(node: &SNode, fps: Fps) -> Samples {
    let (start, end) = (node.start, node.end);
    let len = end.0 - start.0;
    let mut breaks: Vec<i64> = vec![0, len];
    for a in &node.common.anims {
        if matches!(a.prop, Prop::Size | Prop::BoxW | Prop::BoxH) {
            breaks.extend(
                a.keys
                    .iter()
                    .map(|k| k.t.0)
                    .chain(a.wiggle.iter().map(|w| w.start.0))
                    .filter(|t| (0..len).contains(t)),
            );
        }
    }
    breaks.sort();
    breaks.dedup();
    let mut times: Vec<Ticks> = breaks
        .iter()
        .filter(|t| **t < len)
        .map(|t| Ticks(*t))
        .collect();
    let mut frames = 0;
    let mut frames_checked = 0;
    if fps.num > 0 && len > 0 {
        let ft = |f: u64| crate::layout::frame_time(fps, f).0;
        // The first frame shown at or after scene time `t`.
        let first_at = |t: i64| {
            let mut f = fps.frame_of(Ticks(t));
            while ft(f) < t {
                f += 1;
            }
            f
        };
        for pair in breaks.windows(2) {
            let (a, b) = (start.0 + pair[0], start.0 + pair[1]);
            let (f0, f1) = (first_at(a), first_at(b));
            if f1 <= f0 {
                continue;
            }
            let n = f1 - f0;
            let picks = n.min(PER_SEGMENT);
            frames += n;
            frames_checked += picks;
            for j in 0..picks {
                let f = if picks == n {
                    f0 + j
                } else {
                    f0 + j * (n - 1) / (picks - 1).max(1)
                };
                times.push(Ticks(ft(f) - start.0));
            }
        }
    }
    times.sort();
    times.dedup();
    Samples {
        times,
        frames,
        frames_checked,
    }
}

/// For a node whose `size` or `box.w` animates, the overflow at the first
/// checked frame where the text does not fit (with `shrink`: not even at
/// `min_size`), as render time would lay it out.
#[allow(clippy::too_many_arguments)]
fn dynamic_overflow(
    engine: &TextEngine,
    node: &SNode,
    props: &STextProps,
    fonts: &[FontId],
    texts: &[(String, &str)],
    w: f32,
    h: Option<f32>,
    samples: &[Ticks],
    d: &Diags<'_>,
) -> Option<Diagnostic> {
    let anims = &node.common.anims;
    let animated_h = anims.iter().any(|a| a.prop == Prop::BoxH && a.animates());
    let mut seen = std::collections::BTreeSet::new();
    for &local in samples {
        let (k, cue) = match &node.kind {
            SKind::Captions(c) => {
                // Between cues nothing is shown.
                let Some(k) = c
                    .cues
                    .iter()
                    .position(|cue| cue.start <= local && local < cue.end)
                else {
                    continue;
                };
                (k, Some(k))
            }
            _ => (0, None),
        };
        let Some((_, text)) = texts.get(k) else {
            continue;
        };
        // A wiggle can peak between the checked frames, so it is taken at
        // its full amplitude in the direction that fits worse: the text as
        // large and its box as small as the wiggles can make them.
        let size = worst(anims, Prop::Size, local, props.size, 1.0);
        let w_t = worst(anims, Prop::BoxW, local, w, -1.0);
        let h_t = if h.is_some() || animated_h {
            Some(worst(anims, Prop::BoxH, local, h.unwrap_or(0.0), -1.0))
        } else {
            None
        };
        if !seen.insert((k, size.to_bits(), w_t.to_bits(), h_t.map(f32::to_bits))) {
            continue;
        }
        let at = Some((node.start.0 + local.0) as f64 / TICKS_PER_SECOND as f64);
        match fit_text(engine, text, props, fonts, size, w_t, h_t) {
            Fitted::Overflows(b) => {
                let mut diag = d.overflow(props, &b, w_t, h_t, cue);
                diag.message = format!("{} (at {} px while it animates)", diag.message, b.size);
                diag.at = at;
                // When the text fits without its wiggles, no single checked
                // time shows the overflow: name the span the wiggles run in.
                if let Some((a, z)) = wiggle_window(node, local) {
                    let base =
                        |prop: Prop, v: f32| crate::eval::wiggle_span(anims, prop, local, v).0;
                    let h_b = h_t.map(|_| base(Prop::BoxH, h.unwrap_or(0.0)));
                    let size_b = base(Prop::Size, props.size);
                    let w_b = base(Prop::BoxW, w);
                    if matches!(
                        fit_text(engine, text, props, fonts, size_b, w_b, h_b),
                        Fitted::Fits(_) | Fitted::Shrunk(_)
                    ) {
                        let mut diag = d.overflow(props, &b, w_t, h_t, cue);
                        diag.message = format!(
                            "{} (at {} px while it wiggles between {a:.2} s and {z:.2} s)",
                            diag.message, b.size
                        );
                        diag.at = None;
                        return Some(diag);
                    }
                }
                return Some(diag);
            }
            Fitted::Failed(e) => {
                let mut diag = d.text_error(&e, "");
                diag.at = at;
                return Some(diag);
            }
            Fitted::Fits(_) | Fitted::Shrunk(_) => {}
        }
    }
    None
}

/// The scene seconds from the earliest start to the latest end of the
/// wiggles of `size`, `box.w` and `box.h` running at `local`.
fn wiggle_window(node: &SNode, local: Ticks) -> Option<(f64, f64)> {
    let secs = |t: i64| (node.start.0 + t) as f64 / TICKS_PER_SECOND as f64;
    node.common
        .anims
        .iter()
        .filter(|a| matches!(a.prop, Prop::Size | Prop::BoxW | Prop::BoxH))
        .filter_map(|a| a.wiggle.as_ref())
        .filter(|w| w.start <= local && local.0 < w.start.0 + w.dur.0)
        .map(|w| (secs(w.start.0), secs(w.start.0 + w.dur.0)))
        .reduce(|(a0, z0), (a1, z1)| (a0.min(a1), z0.max(z1)))
}

fn kind_word(node: &SNode) -> &'static str {
    match node.kind {
        SKind::Captions(_) => "captions",
        _ => "text",
    }
}

/// Scene time in seconds of cue `k` of a captions node.
fn cue_time(node: &SNode, k: usize) -> Option<f64> {
    match &node.kind {
        SKind::Captions(c) => c
            .cues
            .get(k)
            .map(|cue| (node.start.0 + cue.start.0) as f64 / TICKS_PER_SECOND as f64),
        _ => None,
    }
}

/// Diagnostics about one node.
struct Diags<'a> {
    node: &'a SNode,
}

impl Diags<'_> {
    /// Nodes expanded from a component carry the instance's pointer and
    /// cannot be edited in the document.
    fn in_component(&self) -> bool {
        self.node.id.contains('/')
    }

    fn make(
        &self,
        code: &str,
        severity: Severity,
        field: &str,
        message: String,
        next: Vec<String>,
    ) -> Diagnostic {
        let path = if self.in_component() {
            self.node.pointer.clone()
        } else {
            format!("{}{}", self.node.pointer, field)
        };
        Diagnostic {
            code: code.into(),
            severity,
            category: Category::Layout,
            path,
            target: Some(DiagTarget {
                kind: "node".into(),
                id: self.node.id.clone(),
            }),
            message,
            next,
            fix: None,
            at: None,
        }
    }

    fn overflow(
        &self,
        props: &STextProps,
        b: &Block,
        w: f32,
        h: Option<f32>,
        cue: Option<usize>,
    ) -> Diagnostic {
        let l = &b.layout;
        let what = match cue {
            Some(k) => format!("cue {k} of \"{}\"", self.node.id),
            None => format!("text of \"{}\"", self.node.id),
        };
        let widest = l.lines.iter().fold(0.0f32, |m, ln| m.max(ln.width));
        let mut why = Vec::new();
        if widest > w + FIT_EPS {
            why.push(format!(
                "a line is {widest:.1} px wide but the box is {w} px wide"
            ));
        }
        if let Some(h) = h {
            if l.height > h + FIT_EPS {
                why.push(format!(
                    "the text is {:.1} px tall but the box is {h} px tall",
                    l.height
                ));
            }
        }
        let shrinking = props.overflow == Overflow::Shrink;
        let message = if shrinking {
            format!(
                "{what} does not fit its box even at min_size {} px: {}",
                b.size,
                why.join("; ")
            )
        } else {
            format!("{what} does not fit its box: {}", why.join("; "))
        };
        let mut next = Vec::new();
        if !shrinking {
            next.push("Set `overflow` to \"shrink\" to scale the text down to fit.".to_string());
        } else {
            next.push("Lower `min_size` so the text can shrink further.".to_string());
        }
        next.push("Shorten the text, or enlarge `box.w` / `box.h`.".to_string());
        let field = match cue {
            Some(k) if shrinking => format!("/cues/{k}/text"),
            // The node itself: `overflow` and `min_size` may be absent.
            _ => String::new(),
        };
        let mut d = self.make("text_overflow", Severity::Error, &field, message, next);
        if !shrinking && !self.in_component() {
            d.fix = Some(vec![json!({
                "op": "set", "id": self.node.id, "path": "overflow", "value": "shrink"
            })]);
        }
        d
    }

    fn text_error(&self, e: &TextError, field: &str) -> Diagnostic {
        match e {
            TextError::MissingGlyph { chars } => self.make(
                "missing_glyph",
                Severity::Error,
                field,
                format!(
                    "{} \"{}\" has characters no declared font can draw: {}",
                    kind_word(self.node),
                    self.node.id,
                    describe_chars(chars)
                ),
                vec![
                    "Remove the characters, or declare a font that has them and list it in `fallback`."
                        .into(),
                ],
            ),
            TextError::UnsupportedScript { script, chars } => self.make(
                "unsupported_script",
                Severity::Error,
                field,
                format!(
                    "{} \"{}\" uses the {script} script, which cannot be laid out yet: {}",
                    kind_word(self.node),
                    self.node.id,
                    describe_chars(chars)
                ),
                vec!["Remove the characters or write the text in a supported script.".into()],
            ),
            TextError::ControlCharacter { chars } => self.make(
                "control_character",
                Severity::Error,
                field,
                format!(
                    "{} \"{}\" contains control characters, which cannot be drawn: {}",
                    kind_word(self.node),
                    self.node.id,
                    describe_controls(chars)
                ),
                vec![
                    "Remove the characters; use \"\\n\" for a line break.".into(),
                ],
            ),
            TextError::InvalidStyle(m) | TextError::InvalidFont(m) => self.make(
                "invalid_value",
                Severity::Error,
                "",
                format!(
                    "{} \"{}\" cannot be laid out: {m}",
                    kind_word(self.node),
                    self.node.id
                ),
                vec!["Use a finite, positive `size`, `line_height` and `box.w`.".into()],
            ),
        }
    }
}

/// `U+0001, U+007F`: control characters have no printable form.
fn describe_controls(chars: &[char]) -> String {
    chars
        .iter()
        .map(|c| format!("U+{:04X}", *c as u32))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `'😀' U+1F600, 'x' U+0078`.
fn describe_chars(chars: &[char]) -> String {
    chars
        .iter()
        .map(|c| format!("'{c}' U+{:04X}", *c as u32))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) enum Fitted {
    Fits(Block),
    Shrunk(Block),
    /// Does not fit (at `min_size` when shrinking).
    Overflows(Block),
    Failed(TextError),
}

fn fits(l: &TextLayout, w: f32, h: Option<f32>) -> bool {
    l.lines.iter().all(|ln| ln.width <= w + FIT_EPS) && h.is_none_or(|h| l.height <= h + FIT_EPS)
}

/// Lays out `text` at `size` in width `w` and applies the overflow mode:
/// `shrink` finds the largest size, in steps of 0.01 px, between `min_size`
/// (default half the size) and `size` that fits.
pub(crate) fn fit_text(
    engine: &TextEngine,
    text: &str,
    props: &STextProps,
    fonts: &[FontId],
    size: f32,
    w: f32,
    h: Option<f32>,
) -> Fitted {
    let at = |size: f32| -> Result<Block, TextError> {
        let style = TextStyle {
            fonts: fonts.to_vec(),
            size,
            line_height: props.line_height,
            letter_spacing: props.letter_spacing,
            align: match props.align {
                DocAlign::Left => Align::Left,
                DocAlign::Center => Align::Center,
                DocAlign::Right => Align::Right,
            },
            break_mode: match props.break_mode {
                DocBreak::Word => BreakMode::Word,
                DocBreak::Char => BreakMode::Char,
            },
        };
        let l = layout(&engine.db, text, &style, Some(w))?;
        let mut k = Fnv::new();
        k.u128(engine.fonts_key);
        k.str(text);
        for f in fonts {
            k.u32(f.0);
        }
        for v in [size, props.line_height, props.letter_spacing, w] {
            k.f32(v);
        }
        k.u8(style.align as u8);
        k.u8(style.break_mode as u8);
        Ok(Block {
            layout: Arc::new(l),
            size,
            key: k.finish(),
        })
    };
    let full = match at(size) {
        Ok(b) => b,
        Err(e) => return Fitted::Failed(e),
    };
    if fits(&full.layout, w, h) {
        return Fitted::Fits(full);
    }
    if props.overflow != Overflow::Shrink {
        return Fitted::Overflows(full);
    }
    let min = props.min_size.unwrap_or(size / 2.0).min(size);
    // Centipixel search range; the lower bound never exceeds `size`.
    let hi = (size * 100.0).floor() as i64;
    if hi < 1 {
        return Fitted::Overflows(full);
    }
    let lo = ((min * 100.0).ceil() as i64).clamp(1, hi);
    let smallest = match at(lo as f32 / 100.0) {
        Ok(b) => b,
        Err(e) => return Fitted::Failed(e),
    };
    if !fits(&smallest.layout, w, h) {
        return Fitted::Overflows(smallest);
    }
    let (mut lo, mut hi, mut best) = (lo, hi, smallest);
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        match at(mid as f32 / 100.0) {
            Ok(b) if fits(&b.layout, w, h) => {
                lo = mid;
                best = b;
            }
            Ok(_) => hi = mid - 1,
            Err(e) => return Fitted::Failed(e),
        }
    }
    Fitted::Shrunk(best)
}

/// Collects a glyph outline as a tiny-skia path, flipping y.
struct Flip(PathBuilder);

impl OutlineSink for Flip {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, -y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, -y1, x, -y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, -y1, x2, -y2, x, -y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

fn outline(db: &FontDb, font: FontId, glyph: u16) -> Option<Path> {
    let mut sink = Flip(PathBuilder::new());
    if !db.outline(font, glyph, &mut sink) {
        return None;
    }
    sink.0.finish()
}
