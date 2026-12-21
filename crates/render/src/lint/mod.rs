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
//!
//! Frames are processed one at a time in time order and each layout is
//! dropped before the next is computed, so memory does not grow with the
//! number of sampled frames.

mod checks;
mod contrast;

use std::collections::BTreeMap;

use fastframes_doc::{
    Category, Diagnostic, Fps, Report, SKind, SNode, STextProps, Scene, Severity, Skipped, Target,
    Ticks, TICKS_PER_SECOND,
};

use crate::layout::{frame_time, NodeBox};
use crate::Renderer;

pub use contrast::contrast_ratio;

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
/// Minimum text size as a fraction of the canvas's shorter side (32 px at
/// 1080), so portrait and landscape canvases of one resolution agree.
const MIN_SIZE_PER_SIDE: f32 = 32.0 / 1080.0;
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
    let c = &scene.canvas;
    let zone = options
        .safe_zone
        .filter(|_| c.width as u64 * 16 == c.height as u64 * 9)
        .map(safe_zone_margins);
    let mut cx = Cx {
        renderer,
        scene,
        fps,
        options,
        zone,
        infos: Vec::new(),
        by_id: BTreeMap::new(),
        aggs: Vec::new(),
        overlaps: BTreeMap::new(),
        out: Vec::new(),
        skipped: BTreeMap::new(),
    };
    for track in &scene.tracks {
        // Transition windows on this track, `[start, start + dur)` of each
        // clip with an incoming transition.
        let windows: Vec<(i64, i64)> = track
            .nodes
            .iter()
            .filter_map(|n| {
                let tr = n.transition.as_ref()?;
                Some((n.start.0, n.start.0.saturating_add(tr.dur.0)))
            })
            .collect();
        for node in &track.nodes {
            // A clip takes part in its own window and in any window that
            // overlaps it, where it is the outgoing side.
            let mine: Vec<(i64, i64)> = windows
                .iter()
                .copied()
                .filter(|&(a, b)| a < node.end.0 && b > node.start.0)
                .collect();
            cx.index(node, &[], &mine);
        }
    }
    cx.aggs = (0..cx.infos.len()).map(|_| Agg::default()).collect();
    cx.run();
    cx.check_html_sizes();
    cx.finish()
}

// --- Context -------------------------------------------------------------------------

struct Info<'a> {
    node: &'a SNode,
    /// Enclosing groups, outermost first.
    ancestors: Vec<&'a SNode>,
    /// Transition windows `[from, to)` in scene ticks that the node's
    /// track clip (the node or its outermost group) takes part in, as the
    /// incoming or the outgoing side. Transitions only sit on track clips, so
    /// a node inside a group inherits them.
    windows: Vec<(i64, i64)>,
    /// The end of the track clip's own incoming window, if it has one.
    settles_at: Option<i64>,
}

/// Text reaching outside the canvas at one sampled frame.
struct OffText {
    /// Its bounds at that frame.
    bounds: [f32; 4],
    /// The farthest a wiggle can carry it, in canvas pixels.
    reach: f32,
    /// Whether only a wiggle carries it out: the bounds themselves are
    /// within 2 px of the canvas.
    only_peaks: bool,
}

/// What the probes of one text-like node found, over all its sampled frames.
#[derive(Default)]
struct Agg {
    off: Option<Worst<OffText>>,
    small: Option<Worst<f32>>,
    contrast: Option<Worst<f64>>,
    skip: Option<String>,
    safe: Option<Worst<[f32; 4]>>,
}

struct Cx<'a> {
    renderer: &'a Renderer,
    scene: &'a Scene,
    fps: Fps,
    options: &'a LintOptions,
    /// The margins to check against: `None` without a safe zone and on
    /// canvases that are not 9:16.
    zone: Option<Margins>,
    /// Every node in document order.
    infos: Vec<Info<'a>>,
    by_id: BTreeMap<&'a str, usize>,
    /// One per node, indexed like `infos`.
    aggs: Vec<Agg>,
    /// Overlapping pairs `(smaller id, larger id)` -> first frame seen.
    overlaps: BTreeMap<(String, String), u64>,
    out: Vec<Diagnostic>,
    /// `(check, node id)` -> reason.
    skipped: BTreeMap<(String, String), String>,
}

/// The boxes of one frame with an index by node id.
struct FrameView<'b> {
    boxes: &'b [NodeBox],
    /// Node id -> its boxes in paint order: one, or one per copy for a node
    /// inside a repeat (whose box ids carry `#<copy>` suffixes).
    index: BTreeMap<&'b str, Vec<usize>>,
}

impl<'b> FrameView<'b> {
    fn new(boxes: &'b [NodeBox]) -> Self {
        let mut index: BTreeMap<&'b str, Vec<usize>> = BTreeMap::new();
        for (i, b) in boxes.iter().enumerate() {
            index.entry(base_id(&b.id)).or_default().push(i);
        }
        FrameView { boxes, index }
    }

    /// The boxes of node `id` at this frame, one per copy.
    fn boxes_of(&self, id: &str) -> &[usize] {
        self.index.get(id).map_or(&[], Vec::as_slice)
    }
}

/// The node id of a box id: without the `#<copy>` suffixes of repeat copies.
fn base_id(id: &str) -> &str {
    id.split('#').next().unwrap_or(id)
}

/// The copy indices of a box id, outermost repeat first.
fn copy_path(id: &str) -> impl Iterator<Item = &str> {
    id.split('#').skip(1)
}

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

impl<'a> Cx<'a> {
    fn index(&mut self, node: &'a SNode, ancestors: &[&'a SNode], windows: &[(i64, i64)]) {
        let clip = ancestors.first().copied().unwrap_or(node);
        let settles_at = clip
            .transition
            .as_ref()
            .map(|tr| clip.start.0.saturating_add(tr.dur.0));
        self.by_id.insert(node.id.as_str(), self.infos.len());
        self.infos.push(Info {
            node,
            ancestors: ancestors.to_vec(),
            windows: windows.to_vec(),
            settles_at,
        });
        if let SKind::Group { children, .. }
        | SKind::Repeat(fastframes_doc::SRepeat { children, .. })
        | SKind::Stack(fastframes_doc::SStack { children, .. }) = &node.kind
        {
            let mut inner = ancestors.to_vec();
            inner.push(node);
            for child in children {
                self.index(child, &inner, windows);
            }
        }
    }

    /// Whether the node's track clip is inside a transition at `t`.
    fn in_transition(&self, i: usize, t: Ticks) -> bool {
        self.infos[i]
            .windows
            .iter()
            .any(|&(a, b)| a <= t.0 && t.0 < b)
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

    fn canvas(&self) -> (f32, f32) {
        (
            self.scene.canvas.width as f32,
            self.scene.canvas.height as f32,
        )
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
        fix: Option<Vec<serde_json::Value>>,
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

    // --- Frames ----------------------------------------------------------------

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
    /// incoming transition window of the node's track clip (the node or its
    /// outermost group).
    fn sample(&self, n: &SNode, frac: f64) -> u64 {
        let dur = (n.end.0 - n.start.0) as f64;
        let mut f = self.frame_floor(n.start.0 + (dur * frac) as i64);
        let settles_at = self
            .by_id
            .get(n.id.as_str())
            .and_then(|&i| self.infos[i].settles_at);
        if let Some(t) = settles_at {
            f = f.max(self.frame_ceil(t));
        }
        f.clamp(self.first_frame(n), self.last_frame(n))
    }

    fn settled(&self, n: &SNode) -> u64 {
        self.sample(n, 0.6)
    }

    fn seconds(&self, frame: u64) -> f64 {
        frame_time(self.fps, frame).seconds()
    }

    /// The duration of one frame in seconds.
    fn frame_seconds(&self) -> f64 {
        self.fps.den as f64 / self.fps.num as f64
    }

    /// The frame of the midpoint of a cue of a captions node.
    fn cue_frame(&self, n: &SNode, start: Ticks, end: Ticks) -> u64 {
        let mid = n.start.0 + (start.0 + end.0) / 2;
        self.frame_floor(mid)
            .clamp(self.first_frame(n), self.last_frame(n))
    }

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
}

// --- Helpers ---------------------------------------------------------------------------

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
        SKind::Html(_) => "HTML layer",
        SKind::Group { .. } => "Group",
        SKind::Repeat(_) => "Repeat",
        SKind::Stack(_) => "Stack",
        SKind::External { .. } => "External node",
    }
}

fn text_props(node: &SNode) -> Option<&STextProps> {
    match &node.kind {
        SKind::Text(t) => Some(&t.props),
        SKind::Captions(c) => Some(&c.props),
        _ => None,
    }
}

fn is_text(node: &SNode) -> bool {
    matches!(node.kind, SKind::Text(_) | SKind::Captions(_))
}
