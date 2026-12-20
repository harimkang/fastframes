//! The pixel-free design lint.
//!
//! The lint looks at a scene the way a reviewer would look at a few frames,
//! without drawing any: it samples frames, asks [`Renderer::layout_at`] where
//! everything is and reads colors and sizes from the resolved scene. Every
//! finding is a warning; see `docs/checks.md` for the codes and thresholds.
//!
//! Sample frames of a node: `start + 60%` of its duration (the "settled"
//! frame, used by all checks), plus `start + 20%` and `start + 90%` for the
//! overlap check. A clip with a transition is sampled no earlier than the
//! first frame after its overlap window. Captions are laid out per cue, so
//! each cue is sampled at its own midpoint and reported at most once per code
//! (the worst cue).

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use fastframes_doc::{
    Category, Diagnostic, Fps, Prop, Report, SAnim, SFill, SKind, SNode, STextProps, Scene,
    Severity, Skipped, Target, Ticks, TICKS_PER_SECOND,
};
use serde_json::{json, Value};
use unicode_segmentation::UnicodeSegmentation;

use crate::layout::{frame_time, NodeBox};
use crate::Renderer;

/// A platform whose interface covers part of a vertical video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeZone {
    Shorts,
    Reels,
    Tiktok,
}

/// Safe-zone margins as fractions of the canvas size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Margins {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

/// The margins of `zone`. They approximate where each platform draws its
/// interface over the video and may change; this table is the single source
/// for the lint, the CLI and the documentation.
pub fn safe_zone_margins(zone: SafeZone) -> Margins {
    let (top, bottom, left, right) = match zone {
        SafeZone::Shorts => (0.10, 0.20, 0.04, 0.14),
        SafeZone::Reels => (0.12, 0.22, 0.04, 0.14),
        SafeZone::Tiktok => (0.08, 0.20, 0.04, 0.13),
    };
    Margins {
        top,
        bottom,
        left,
        right,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LintOptions {
    /// Check text against the margins of this platform (9:16 canvases only).
    pub safe_zone: Option<SafeZone>,
}

/// Minimum contrast ratio between text and its backdrop.
const MIN_CONTRAST: f64 = 3.0;
/// Minimum text size as a fraction of the canvas width (32 px at 1080).
const MIN_SIZE_PER_WIDTH: f32 = 32.0 / 1080.0;
/// Most non-space graphemes shown per second.
const MAX_GRAPHEMES_PER_SECOND: f64 = 17.0;
/// Content boxes must overlap by more than this in both axes, in pixels.
const OVERLAP_PX: f32 = 4.0;
/// Slack for anti-aliasing when comparing bounds with the canvas, in pixels.
const EDGE_PX: f32 = 2.0;
/// Opacity below which a layer is treated as translucent.
const OPAQUE: f32 = 0.95;

/// Runs the design lint over every node of the renderer's scene.
///
/// The result holds only warnings, sorted by `(at, code, target id)`, and the
/// checks that could not be decided under `skipped`.
pub fn lint(renderer: &Renderer, options: &LintOptions) -> Report {
    let scene = renderer.scene();
    let fps = scene.canvas.fps;
    if fps.num == 0 || fps.den == 0 {
        return Report::default();
    }
    let mut cx = Cx {
        renderer,
        scene,
        fps,
        options,
        infos: Vec::new(),
        by_id: BTreeMap::new(),
        layouts: BTreeMap::new(),
        out: Vec::new(),
        skipped: BTreeMap::new(),
    };
    for track in &scene.tracks {
        for node in &track.nodes {
            cx.index(node, &[]);
        }
    }
    cx.run();
    cx.finish()
}

// --- Indexing --------------------------------------------------------------------

struct Info<'a> {
    node: &'a SNode,
    /// Enclosing groups, outermost first.
    ancestors: Vec<&'a SNode>,
}

struct Cx<'a> {
    renderer: &'a Renderer,
    scene: &'a Scene,
    fps: Fps,
    options: &'a LintOptions,
    /// Every node in document order.
    infos: Vec<Info<'a>>,
    by_id: BTreeMap<&'a str, usize>,
    layouts: BTreeMap<u64, Rc<Vec<NodeBox>>>,
    out: Vec<Diagnostic>,
    /// `(check, node id)` -> reason.
    skipped: BTreeMap<(String, String), String>,
}

impl<'a> Cx<'a> {
    fn index(&mut self, node: &'a SNode, ancestors: &[&'a SNode]) {
        self.by_id.insert(node.id.as_str(), self.infos.len());
        self.infos.push(Info {
            node,
            ancestors: ancestors.to_vec(),
        });
        if let SKind::Group { children, .. } = &node.kind {
            let mut inner = ancestors.to_vec();
            inner.push(node);
            for child in children {
                self.index(child, &inner);
            }
        }
    }

    fn finish(mut self) -> Report {
        self.out.sort_by(|a, b| {
            let id = |d: &Diagnostic| d.target.as_ref().map(|t| t.id.clone());
            a.at.unwrap_or(0.0)
                .total_cmp(&b.at.unwrap_or(0.0))
                .then_with(|| a.code.cmp(&b.code))
                .then_with(|| id(a).cmp(&id(b)))
        });
        let skipped = self
            .skipped
            .into_iter()
            .map(|((check, id), reason)| Skipped {
                check,
                target: Some(node_target(&id)),
                reason,
            })
            .collect();
        Report {
            diagnostics: self.out,
            skipped,
        }
    }

    // --- Frames ----------------------------------------------------------------

    fn layout(&mut self, frame: u64) -> Rc<Vec<NodeBox>> {
        let renderer = self.renderer;
        self.layouts
            .entry(frame)
            .or_insert_with(|| Rc::new(renderer.layout_at(frame)))
            .clone()
    }

    fn denom(&self) -> i128 {
        self.fps.den as i128 * TICKS_PER_SECOND as i128
    }

    /// The frame whose time is at or before `t`.
    fn frame_floor(&self, t: i64) -> u64 {
        let f = t.max(0) as i128 * self.fps.num as i128 / self.denom();
        f.min(u64::MAX as i128) as u64
    }

    /// The first frame whose time is at or after `t`.
    fn frame_ceil(&self, t: i64) -> u64 {
        let d = self.denom();
        let f = (t.max(0) as i128 * self.fps.num as i128 + d - 1) / d;
        f.min(u64::MAX as i128) as u64
    }

    fn first_frame(&self, n: &SNode) -> u64 {
        self.frame_ceil(n.start.0)
    }

    fn last_frame(&self, n: &SNode) -> u64 {
        let first = self.first_frame(n);
        let mut last = self.frame_ceil(n.end.0).saturating_sub(1).max(first);
        while last > first && frame_time(self.fps, last) >= n.end {
            last -= 1;
        }
        last
    }

    /// The frame at `start + frac` of the node's duration, never inside the
    /// overlap window of the node's transition.
    fn sample(&self, n: &SNode, frac: f64) -> u64 {
        let dur = (n.end.0 - n.start.0) as f64;
        let mut f = self.frame_floor(n.start.0 + (dur * frac) as i64);
        if let Some(tr) = &n.transition {
            f = f.max(self.frame_ceil(n.start.0 + tr.dur.0));
        }
        f.clamp(self.first_frame(n), self.last_frame(n))
    }

    fn settled(&self, n: &SNode) -> u64 {
        self.sample(n, 0.6)
    }

    fn seconds(&self, frame: u64) -> f64 {
        frame_time(self.fps, frame).seconds()
    }

    /// The frame of the midpoint of a cue of a captions node.
    fn cue_frame(&self, n: &SNode, start: Ticks, end: Ticks) -> u64 {
        let mid = n.start.0 + (start.0 + end.0) / 2;
        self.frame_floor(mid)
            .clamp(self.first_frame(n), self.last_frame(n))
    }

    // --- Driver ----------------------------------------------------------------

    fn run(&mut self) {
        for i in 0..self.infos.len() {
            let node = self.infos[i].node;
            match &node.kind {
                SKind::Text(_) | SKind::Captions(_) => self.check_text(i),
                SKind::Audio(_) => {}
                _ => self.check_shape_off_canvas(i),
            }
        }
        self.check_overlaps();
    }

    fn push(&mut self, d: Diagnostic) {
        self.out.push(d);
    }

    fn skip(&mut self, check: &str, id: &str, reason: String) {
        self.skipped
            .entry((check.to_string(), id.to_string()))
            .or_insert(reason);
    }

    #[allow(clippy::too_many_arguments)]
    fn diag(
        &self,
        code: &str,
        category: Category,
        node: &SNode,
        frame: u64,
        message: String,
        next: Vec<String>,
        fix: Option<Vec<Value>>,
    ) -> Diagnostic {
        Diagnostic {
            code: code.to_string(),
            severity: Severity::Warning,
            category,
            path: node.pointer.clone(),
            target: Some(node_target(&node.id)),
            message,
            next,
            fix,
            at: Some(self.seconds(frame)),
        }
    }

    // --- off_canvas for shapes and media ------------------------------------------

    fn check_shape_off_canvas(&mut self, i: usize) {
        let node = self.infos[i].node;
        let frame = self.settled(node);
        let boxes = self.layout(frame);
        let Some(b) = boxes.iter().find(|b| b.id == node.id) else {
            return;
        };
        let (w, h) = self.canvas();
        let [x0, y0, x1, y1] = b.bounds;
        let outside = b.visible && (x1 <= 0.0 || x0 >= w || y1 <= 0.0 || y0 >= h);
        if !outside {
            return;
        }
        let fix = self.fix_inside(i, b.bounds);
        let mut next = vec![format!(
            "Move \"{}\" so that it is on the canvas, or remove it.",
            node.id
        )];
        if fix.is_some() {
            next.push("Apply the suggested fix to move it fully inside.".to_string());
        }
        let msg = format!(
            "{} \"{}\" lies entirely outside the {}x{} canvas at {:.2}s (x {:.0}..{:.0}, y {:.0}..{:.0}).",
            kind_label(node),
            node.id,
            w,
            h,
            self.seconds(frame),
            x0,
            x1,
            y0,
            y1
        );
        let d = self.diag("off_canvas", Category::Layout, node, frame, msg, next, fix);
        self.push(d);
    }

    fn canvas(&self) -> (f32, f32) {
        (
            self.scene.canvas.width as f32,
            self.scene.canvas.height as f32,
        )
    }

    /// `set box.x` / `set box.y` commands that move a node with canvas-space
    /// `bounds` to the nearest fully-inside position, when that is possible
    /// and safe to express: no animation of the node's position, no `/` in
    /// the id (component instance), no enclosing group that moves, scales or
    /// rotates its children.
    fn fix_inside(&self, i: usize, bounds: [f32; 4]) -> Option<Vec<Value>> {
        let info = &self.infos[i];
        let node = info.node;
        if node.id.contains('/')
            || moves(&node.common.anims)
            || info.ancestors.iter().any(|g| {
                let t = &g.common.transform;
                t.translate != [0.0, 0.0]
                    || t.scale != [1.0, 1.0]
                    || t.rotate != 0.0
                    || moves(&g.common.anims)
            })
        {
            return None;
        }
        let (w, h) = self.canvas();
        let mut cmds = Vec::new();
        for (path, lo, hi, size, base) in [
            ("box.x", bounds[0], bounds[2], w, node.common.boxx.x),
            ("box.y", bounds[1], bounds[3], h, node.common.boxx.y),
        ] {
            if hi - lo > size {
                continue;
            }
            let shift = if lo < 0.0 {
                -lo
            } else if hi > size {
                size - hi
            } else {
                continue;
            };
            // Round away from the old position so the result is inside.
            let v = base as f64 + shift as f64;
            let v = if shift > 0.0 {
                (v * 1000.0).ceil() / 1000.0
            } else {
                (v * 1000.0).floor() / 1000.0
            };
            cmds.push(json!({"op": "set", "id": node.id, "path": path, "value": v}));
        }
        if cmds.is_empty() {
            None
        } else {
            Some(cmds)
        }
    }

    // --- Text and captions ---------------------------------------------------------

    /// Probe points of a text-like node: the settled frame for `text`, each
    /// cue's midpoint for `captions`.
    fn probes(&self, node: &SNode) -> Vec<(u64, Option<usize>)> {
        match &node.kind {
            SKind::Captions(c) => c
                .cues
                .iter()
                .enumerate()
                .map(|(k, cue)| (self.cue_frame(node, cue.start, cue.end), Some(k)))
                .collect(),
            _ => vec![(self.settled(node), None)],
        }
    }

    fn check_text(&mut self, i: usize) {
        let node = self.infos[i].node;
        let Some(props) = text_props(node) else {
            return;
        };
        let (cw, ch) = self.canvas();
        let min_size = MIN_SIZE_PER_WIDTH * cw;
        let zone = self.zone_margins();

        let mut off: Option<Worst<[f32; 4]>> = None;
        let mut small: Option<Worst<f32>> = None;
        let mut contrast: Option<Worst<f64>> = None;
        let mut skip_reason: Option<String> = None;
        let mut safe: Option<Worst<[f32; 4]>> = None;

        for (frame, cue) in self.probes(node) {
            let boxes = self.layout(frame);
            let Some(idx) = boxes.iter().position(|b| b.id == node.id) else {
                continue;
            };
            let nb = &boxes[idx];
            let Some(tb) = &nb.text else { continue };
            if !nb.visible {
                continue;
            }
            // off_canvas
            let over = [
                -nb.bounds[0],
                -nb.bounds[1],
                nb.bounds[2] - cw,
                nb.bounds[3] - ch,
            ];
            let worst_over = over.iter().cloned().fold(f32::MIN, f32::max);
            if worst_over > EDGE_PX {
                Worst::offer(&mut off, worst_over as f64, frame, cue, nb.bounds);
            }
            // small_text
            if tb.rendered_size < min_size {
                Worst::offer(
                    &mut small,
                    (min_size - tb.rendered_size) as f64,
                    frame,
                    cue,
                    tb.rendered_size,
                );
            }
            // low_contrast
            match self.contrast(&boxes, idx, i, props) {
                Outcome::Ratio(r) if r < MIN_CONTRAST => {
                    Worst::offer(&mut contrast, MIN_CONTRAST - r, frame, cue, r);
                }
                Outcome::Ratio(_) => {}
                Outcome::Skip(reason) => {
                    skip_reason.get_or_insert(reason);
                }
            }
            // outside_safe_zone
            if let Some(m) = zone {
                let c = tb.content;
                let over = [
                    m.top * ch - c[1],
                    c[3] - (ch - m.bottom * ch),
                    m.left * cw - c[0],
                    c[2] - (cw - m.right * cw),
                ];
                let worst_over = over.iter().cloned().fold(f32::MIN, f32::max);
                if worst_over > 0.01 {
                    Worst::offer(&mut safe, worst_over as f64, frame, cue, c);
                }
            }
        }

        let label = kind_label(node);
        let id = node.id.clone();
        let cue_note = |cue: Option<usize>| cue.map_or(String::new(), |k| format!(" (cue {k})"));

        if let Some(w) = off {
            let [x0, y0, x1, y1] = w.value;
            let fix = self.fix_inside(i, w.value);
            let mut next = vec![
                "Move the node inside the canvas or give it a narrower box.".to_string(),
                "If it is meant to slide in or out, animate transform.translate.* so that it rests inside the canvas.".to_string(),
            ];
            if fix.is_some() {
                next.push("Apply the suggested fix to move box.x and box.y inside.".to_string());
            }
            let msg = format!(
                "{label} \"{id}\"{} extends outside the {}x{} canvas at {:.2}s (x {:.0}..{:.0}, y {:.0}..{:.0}).",
                cue_note(w.cue), cw, ch, self.seconds(w.frame), x0, x1, y0, y1
            );
            let d = self.diag(
                "off_canvas",
                Category::Layout,
                node,
                w.frame,
                msg,
                next,
                fix,
            );
            self.push(d);
        }
        if let Some(w) = small {
            let msg = format!(
                "{label} \"{id}\"{} is drawn at {:.1} px; the minimum for a {}-px-wide canvas is {:.1} px.",
                cue_note(w.cue), w.value, cw, min_size
            );
            let next = vec![
                format!("Raise the text size to at least {:.0}.", min_size.ceil()),
                "Shorten the text if it no longer fits at the larger size.".to_string(),
            ];
            let d = self.diag(
                "small_text",
                Category::Legibility,
                node,
                w.frame,
                msg,
                next,
                None,
            );
            self.push(d);
        }
        if let Some(w) = contrast {
            let msg = format!(
                "{label} \"{id}\"{} has a contrast ratio of {:.2}:1 against its backdrop at {:.2}s; the minimum is {:.1}:1.",
                cue_note(w.cue), w.value, self.seconds(w.frame), MIN_CONTRAST
            );
            let next = vec![
                "Change the text fill or the backdrop color so that they differ more in lightness."
                    .to_string(),
                "Or give the text a `background` plate with a color that contrasts with the text."
                    .to_string(),
            ];
            let d = self.diag(
                "low_contrast",
                Category::Legibility,
                node,
                w.frame,
                msg,
                next,
                None,
            );
            self.push(d);
        } else if let Some(reason) = skip_reason {
            self.skip("low_contrast", &id, reason);
        }
        if let Some(w) = safe {
            let msg = format!(
                "{label} \"{id}\"{} reaches into the {} safe-zone margin at {:.2}s (content x {:.0}..{:.0}, y {:.0}..{:.0} of {}x{}).",
                cue_note(w.cue),
                zone_name(self.options.safe_zone),
                self.seconds(w.frame),
                w.value[0], w.value[2], w.value[1], w.value[3], cw, ch
            );
            let next = vec![
                "Move the text away from the edges that the platform interface covers.".to_string(),
                "Run `fastframes lint` without --safe-zone if the platform does not matter."
                    .to_string(),
            ];
            let d = self.diag(
                "outside_safe_zone",
                Category::SafeZone,
                node,
                w.frame,
                msg,
                next,
                None,
            );
            self.push(d);
        }
        if self.options.safe_zone.is_some() && zone.is_none() {
            self.skip(
                "outside_safe_zone",
                &id,
                "safe zones are defined for 9:16 only".to_string(),
            );
        }
        self.check_reading_speed(i);
    }

    /// The margins to check against: `None` without a safe zone and on
    /// canvases that are not 9:16.
    fn zone_margins(&self) -> Option<Margins> {
        let zone = self.options.safe_zone?;
        let c = &self.scene.canvas;
        (c.width as u64 * 16 == c.height as u64 * 9).then(|| safe_zone_margins(zone))
    }

    fn check_reading_speed(&mut self, i: usize) {
        let node = self.infos[i].node;
        // (graphemes per second, frame, cue)
        let mut worst: Option<Worst<f64>> = None;
        match &node.kind {
            SKind::Text(t) => {
                let secs = (node.end.0 - node.start.0) as f64 / TICKS_PER_SECOND as f64;
                let rate = graphemes(&t.text) as f64 / secs;
                Worst::offer(&mut worst, rate, self.settled(node), None, rate);
            }
            SKind::Captions(c) => {
                for (k, cue) in c.cues.iter().enumerate() {
                    let secs = (cue.end.0 - cue.start.0) as f64 / TICKS_PER_SECOND as f64;
                    let rate = graphemes(&cue.text) as f64 / secs;
                    let frame = self.cue_frame(node, cue.start, cue.end);
                    Worst::offer(&mut worst, rate, frame, Some(k), rate);
                }
            }
            _ => {}
        }
        let Some(w) = worst else { return };
        if w.value <= MAX_GRAPHEMES_PER_SECOND {
            return;
        }
        let what = match w.cue {
            Some(k) => format!("cue {k} of captions \"{}\"", node.id),
            None => format!("text \"{}\"", node.id),
        };
        let msg = format!(
            "{what} shows {:.1} non-space characters per second; readers manage about {:.0}.",
            w.value, MAX_GRAPHEMES_PER_SECOND
        );
        let next = vec![
            "Show it for longer or shorten the text.".to_string(),
            "For captions, split the cue into shorter ones.".to_string(),
        ];
        let d = self.diag(
            "reading_speed",
            Category::Legibility,
            node,
            w.frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    // --- Contrast --------------------------------------------------------------------

    fn contrast(&mut self, boxes: &[NodeBox], idx: usize, i: usize, props: &STextProps) -> Outcome {
        let node = self.infos[i].node;
        let nb = &boxes[idx];
        let Some(tb) = &nb.text else {
            return Outcome::Skip("text is not shown".to_string());
        };
        // Text colors: the fill at this frame and the active-word color.
        let fill = match &nb.fill {
            Some(SFill::Solid(c)) => *c,
            _ => props.fill,
        };
        let mut colors = vec![fill];
        if let SKind::Captions(c) = &node.kind {
            if let Some(a) = c.active.and_then(|a| a.fill) {
                colors.push(a);
            }
        }
        if colors
            .iter()
            .any(|c| nb.opacity * (c[3] as f32 / 255.0) < OPAQUE)
        {
            return Outcome::Skip("text is translucent".to_string());
        }
        let back = match self.backdrop(boxes, idx, props, tb.content) {
            Ok(c) => c,
            Err(reason) => return Outcome::Skip(reason),
        };
        let ratio = colors
            .iter()
            .map(|c| {
                let a = c[3] as f64 / 255.0;
                let mixed = [0, 1, 2].map(|k| {
                    (c[k] as f64 * a + back[k] as f64 * (1.0 - a))
                        .round()
                        .clamp(0.0, 255.0) as u8
                });
                contrast_ratio(mixed, back)
            })
            .fold(f64::INFINITY, f64::min);
        Outcome::Ratio(ratio)
    }

    /// The opaque color behind the text content box `content`, or why it
    /// cannot be known.
    fn backdrop(
        &self,
        boxes: &[NodeBox],
        idx: usize,
        props: &STextProps,
        content: [f32; 4],
    ) -> Result<[u8; 3], String> {
        if let Some(bg) = &props.background {
            return match &bg.fill {
                SFill::Solid(c) if c[3] == 255 => Ok([c[0], c[1], c[2]]),
                SFill::Solid(_) => Err("backdrop is translucent".to_string()),
                _ => Err("backdrop is a gradient".to_string()),
            };
        }
        for b in boxes[..idx].iter().rev() {
            if !b.visible || !intersects(b.bounds, content) {
                continue;
            }
            let Some(&j) = self.by_id.get(b.id.as_str()) else {
                continue;
            };
            let info = &self.infos[j];
            match &info.node.kind {
                // Containers draw nothing themselves; other text is not a backdrop.
                SKind::Group { .. } | SKind::Audio(_) | SKind::Text(_) | SKind::Captions(_) => {}
                SKind::Image { .. } => return Err("backdrop is an image".to_string()),
                SKind::Video(_) => return Err("backdrop is a video".to_string()),
                SKind::External { .. } => return Err("backdrop is an external layer".to_string()),
                SKind::Rect { radius, .. } => match &b.fill {
                    None => {}
                    Some(SFill::Solid(c)) => {
                        if b.opacity < OPAQUE || c[3] < 255 {
                            return Err("backdrop is translucent".to_string());
                        }
                        if info.node.common.clip.is_some() || !axis_aligned(info) {
                            return Err(
                                "backdrop is clipped or rotated, so its coverage is unknown"
                                    .to_string(),
                            );
                        }
                        let inset = radius * 0.3;
                        let inner = [
                            b.bounds[0] + inset,
                            b.bounds[1] + inset,
                            b.bounds[2] - inset,
                            b.bounds[3] - inset,
                        ];
                        if !covers(inner, content) {
                            return Err(format!(
                                "backdrop is only partially covered by rect \"{}\"",
                                b.id
                            ));
                        }
                        return Ok([c[0], c[1], c[2]]);
                    }
                    Some(_) => return Err("backdrop is a gradient".to_string()),
                },
                SKind::Ellipse { .. } | SKind::Path { .. } => {
                    if b.fill.is_some() {
                        let what = if matches!(info.node.kind, SKind::Ellipse { .. }) {
                            "an ellipse"
                        } else {
                            "a path"
                        };
                        return Err(format!("backdrop is {what}"));
                    }
                }
            }
        }
        let bg = self.scene.canvas.background;
        if bg[3] == 255 {
            Ok([bg[0], bg[1], bg[2]])
        } else {
            Err("canvas background is translucent".to_string())
        }
    }

    // --- text_overlap -------------------------------------------------------------------

    fn check_overlaps(&mut self) {
        let texts: Vec<usize> = (0..self.infos.len())
            .filter(|&i| matches!(self.infos[i].node.kind, SKind::Text(_) | SKind::Captions(_)))
            .collect();
        // frame -> text nodes sampled at that frame
        let mut frames: BTreeMap<u64, BTreeSet<usize>> = BTreeMap::new();
        for &i in &texts {
            let node = self.infos[i].node;
            let fs: Vec<u64> = match &node.kind {
                SKind::Captions(_) => self.probes(node).into_iter().map(|p| p.0).collect(),
                _ => [0.2, 0.6, 0.9]
                    .iter()
                    .map(|&f| self.sample(node, f))
                    .collect(),
            };
            for f in fs {
                frames.entry(f).or_default().insert(i);
            }
        }
        let mut found: BTreeMap<(String, String), u64> = BTreeMap::new();
        for (frame, sampled) in frames {
            let boxes = self.layout(frame);
            let t = frame_time(self.fps, frame);
            // Visible text boxes at this frame, with their node index.
            let live: Vec<(usize, [f32; 4])> = boxes
                .iter()
                .filter(|b| b.visible)
                .filter_map(|b| {
                    let tb = b.text.as_ref()?;
                    Some((*self.by_id.get(b.id.as_str())?, tb.content))
                })
                .collect();
            for &(i, ci) in &live {
                if !sampled.contains(&i) {
                    continue;
                }
                for &(j, cj) in &live {
                    if i == j {
                        continue;
                    }
                    let (a, b) = (self.infos[i].node, self.infos[j].node);
                    let key = if a.id < b.id {
                        (a.id.clone(), b.id.clone())
                    } else {
                        (b.id.clone(), a.id.clone())
                    };
                    if found.contains_key(&key) || in_transition(a, t) || in_transition(b, t) {
                        continue;
                    }
                    let ox = ci[2].min(cj[2]) - ci[0].max(cj[0]);
                    let oy = ci[3].min(cj[3]) - ci[1].max(cj[1]);
                    if ox > OVERLAP_PX && oy > OVERLAP_PX {
                        found.insert(key, frame);
                    }
                }
            }
        }
        for ((first, second), frame) in found {
            let Some(&i) = self.by_id.get(first.as_str()) else {
                continue;
            };
            let node = self.infos[i].node;
            let msg = format!(
                "{} \"{first}\" overlaps text \"{second}\" at {:.2}s.",
                kind_label(node),
                self.seconds(frame)
            );
            let next = vec![
                format!("Move \"{first}\" or \"{second}\" so that their text no longer overlaps."),
                "If they should not be visible together, change their timing so that one ends before the other starts.".to_string(),
            ];
            let d = self.diag(
                "text_overlap",
                Category::Layout,
                node,
                frame,
                msg,
                next,
                None,
            );
            self.push(d);
        }
    }
}

// --- Helpers -----------------------------------------------------------------------------

/// The worst probe seen so far; `score` larger is worse, ties keep the first.
struct Worst<T> {
    score: f64,
    frame: u64,
    cue: Option<usize>,
    value: T,
}

impl<T> Worst<T> {
    fn offer(slot: &mut Option<Worst<T>>, score: f64, frame: u64, cue: Option<usize>, value: T) {
        if slot.as_ref().is_none_or(|w| score > w.score) {
            *slot = Some(Worst {
                score,
                frame,
                cue,
                value,
            });
        }
    }
}

enum Outcome {
    Ratio(f64),
    Skip(String),
}

fn node_target(id: &str) -> Target {
    Target {
        kind: "node".to_string(),
        id: id.to_string(),
    }
}

fn kind_label(node: &SNode) -> &'static str {
    match node.kind {
        SKind::Text(_) => "Text",
        SKind::Captions(_) => "Captions",
        SKind::Rect { .. } => "Rect",
        SKind::Ellipse { .. } => "Ellipse",
        SKind::Path { .. } => "Path",
        SKind::Image { .. } => "Image",
        SKind::Video(_) => "Video",
        SKind::Audio(_) => "Audio",
        SKind::Group { .. } => "Group",
        SKind::External { .. } => "External node",
    }
}

fn zone_name(zone: Option<SafeZone>) -> &'static str {
    match zone {
        Some(SafeZone::Shorts) => "Shorts",
        Some(SafeZone::Reels) => "Reels",
        Some(SafeZone::Tiktok) => "TikTok",
        None => "",
    }
}

fn text_props(node: &SNode) -> Option<&STextProps> {
    match &node.kind {
        SKind::Text(t) => Some(&t.props),
        SKind::Captions(c) => Some(&c.props),
        _ => None,
    }
}

/// Whether any animation moves, scales or rotates the node.
fn moves(anims: &[SAnim]) -> bool {
    anims.iter().any(|a| {
        matches!(
            a.prop,
            Prop::BoxX
                | Prop::BoxY
                | Prop::BoxW
                | Prop::BoxH
                | Prop::TransformTranslateX
                | Prop::TransformTranslateY
                | Prop::TransformScale
                | Prop::TransformScaleX
                | Prop::TransformScaleY
                | Prop::TransformRotate
        )
    })
}

/// No rotation other than multiples of 90 degrees on the node or its groups.
fn axis_aligned(info: &Info) -> bool {
    std::iter::once(&info.node)
        .chain(info.ancestors.iter())
        .all(|n| {
            n.common.transform.rotate % 90.0 == 0.0
                && !n
                    .common
                    .anims
                    .iter()
                    .any(|a| a.prop == Prop::TransformRotate)
        })
}

fn in_transition(n: &SNode, t: Ticks) -> bool {
    n.transition
        .as_ref()
        .is_some_and(|tr| t.0 < n.start.0 + tr.dur.0)
}

fn intersects(a: [f32; 4], b: [f32; 4]) -> bool {
    a[2].min(b[2]) - a[0].max(b[0]) > 1.0 && a[3].min(b[3]) - a[1].max(b[1]) > 1.0
}

fn covers(outer: [f32; 4], inner: [f32; 4]) -> bool {
    outer[0] <= inner[0] + 0.5
        && outer[1] <= inner[1] + 0.5
        && outer[2] >= inner[2] - 0.5
        && outer[3] >= inner[3] - 0.5
}

/// Graphemes that are not whitespace.
fn graphemes(text: &str) -> usize {
    text.graphemes(true)
        .filter(|g| !g.chars().all(char::is_whitespace))
        .count()
}

// --- Contrast math ---------------------------------------------------------------------------

fn linear(channel: u8) -> f64 {
    let c = channel as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        libm::pow((c + 0.055) / 1.055, 2.4)
    }
}

/// WCAG 2.x relative luminance of an sRGB color.
fn luminance(c: [u8; 3]) -> f64 {
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

/// The WCAG 2.x contrast ratio of two opaque colors, from 1 to 21.
pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}
