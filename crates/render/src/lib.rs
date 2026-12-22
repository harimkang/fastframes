//! Frame evaluation and CPU rasterization for fastframes.
//!
//! A [`Renderer`] owns a resolved [`Scene`] and turns a frame index into
//! pixels. Rendering is a pure function of the scene, the frame index and the
//! assets: no clocks, threads or files are used here.

#![forbid(unsafe_code)]

pub mod assets;
mod blur;
mod cache;
mod color_glyph;
pub mod ease;
mod effects;
pub mod eval;
mod html_draw;
mod layer;
pub mod layout;
pub mod lint;
mod mask;
mod media_draw;
mod motion;
mod paint;
mod raster;
mod reach;
mod repeat;
mod stack;
mod stroke;
pub mod svg;
mod text_draw;
mod text_prep;
mod transition;

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;

use fastframes_doc::{HtmlSeek, Report, SKind, SNode, Scene, Severity, Ticks};
use serde_json::Value;
use tiny_skia::Pixmap;

pub use assets::{Assets, Image, NoAssets};
pub use cache::{FrameCache, DEFAULT_CACHE_BYTES};
pub use ease::{ease, wiggle_noise};
pub use eval::value_at;
pub use layout::{frame_time, kind_name, NodeBox, TextBox};
pub use lint::{contrast_ratio, lint, safe_zone_margins, LintOptions, Margins, SafeZone};
pub use media_draw::video_source_time;
pub use svg::{inspect_svg, is_svg_src, SvgFindings, SvgImage};

use paint::{color, find_external, IRect, Need, Painter, Target};
use text_prep::TextEngine;

/// Why a frame could not be rendered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// An image or video the frame needs is not available.
    MissingAsset(String),
    /// The node uses something this renderer cannot draw.
    Unsupported { id: String, what: String },
    /// The frame's pixel buffer could not be allocated.
    Canvas { width: u32, height: u32 },
    /// Text whose color glyphs cannot be drawn at this frame: too complex at
    /// the size and scale they are drawn at, with no font to fall back to.
    MissingGlyph { id: String, what: String },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::MissingAsset(src) => write!(f, "asset \"{src}\" is not available"),
            RenderError::Unsupported { id, what } => {
                write!(f, "node \"{id}\" cannot be rendered: {what}")
            }
            RenderError::MissingGlyph { id, what } => {
                write!(f, "text \"{id}\" cannot be drawn: {what}")
            }
            RenderError::Canvas { width, height } => {
                write!(f, "cannot allocate a {width}x{height} frame")
            }
        }
    }
}

impl std::error::Error for RenderError {}

/// An `html` node as the page driver needs it.
#[derive(Clone, Debug, PartialEq)]
pub struct HtmlNodeInfo {
    pub id: String,
    /// JSON pointer of the node in the document, for diagnostics.
    pub pointer: String,
    /// The entry file relative to the document (`dir/` already resolved to
    /// `dir/index.html`).
    pub src: String,
    pub vars: Value,
    /// The page size in CSS pixels: the node's `viewport`, else its box size
    /// at its start, rounded and clamped to `1..=4096`.
    pub viewport: [u32; 2],
    pub transparent: bool,
    pub seek: HtmlSeek,
    /// Absolute scene times of the node.
    pub start: Ticks,
    pub end: Ticks,
}

/// The width text node `id` of `scene` is laid out in when it first
/// appears: its `box.w`, the width a stack stretches it to (worked out from
/// the laid-out stacks), or `None` for text as wide as its widest line and
/// for nodes that cannot be laid out. Every text node is laid out to find
/// it, even in a document with errors.
pub fn text_layout_width(scene: &Scene, fonts: &[(String, Arc<Vec<u8>>)], id: &str) -> Option<f32> {
    let text = text_prep::prepare(scene, fonts, &mut Vec::new(), &mut Vec::new());
    text.prepared(id).and_then(|p| p.width)
}

/// Renders frames of one scene.
pub struct Renderer {
    scene: Scene,
    text: TextEngine,
}

// Frames are rendered from several threads sharing one renderer.
const _: fn() = || {
    fn sync<T: Sync + Send>() {}
    sync::<Renderer>();
};

impl Renderer {
    /// Prepares `scene` for rendering with the font files of the fonts it
    /// declares, as `(name, bytes)` pairs.
    ///
    /// Every text node and caption cue is laid out here, so layout problems
    /// surface before any frame is drawn: a declared font that was not
    /// supplied (`font_not_loaded`) or cannot be parsed (`invalid_font`),
    /// text without `box.w` (`missing_box_width`), characters no font has
    /// (`missing_glyph`), control characters (`control_character`),
    /// unsupported (vertical) scripts (`unsupported_script`) and text
    /// that does not fit its box (`text_overflow`). Any error makes this
    /// return `Err` with the report; warnings (`text_shrunk`,
    /// `span_splits_ligature`, `font_lacks_script`) come back next to the
    /// renderer.
    pub fn new(
        scene: Scene,
        fonts: Vec<(String, Arc<Vec<u8>>)>,
    ) -> Result<(Renderer, Report), Report> {
        let mut diagnostics = Vec::new();
        let mut skipped = Vec::new();
        let text = text_prep::prepare(&scene, &fonts, &mut diagnostics, &mut skipped);
        let report = Report {
            diagnostics,
            skipped,
        };
        if report
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return Err(report);
        }
        Ok((Renderer { scene, text }, report))
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Renders frame `frame`, which samples scene time `frame * frame_ticks`.
    /// The result is premultiplied RGBA8 of the canvas size.
    pub fn render_frame(
        &self,
        frame: u64,
        assets: &dyn Assets,
        cache: &mut FrameCache,
    ) -> Result<Image, RenderError> {
        let canvas = &self.scene.canvas;
        let t = frame_time(canvas.fps, frame);
        for track in &self.scene.tracks {
            if let Some(e) = find_external(&track.nodes, t) {
                return Err(e);
            }
        }
        let (width, height) = (canvas.width, canvas.height);
        let Some(pixmap) = Pixmap::new(width, height) else {
            return Err(RenderError::Canvas { width, height });
        };
        let mut target = Target {
            pixmap,
            x: 0,
            y: 0,
            mask: None,
        };
        target.pixmap.fill(color(canvas.background, 1.0));
        // The painter shares the cache; it is handed back when the frame is
        // done.
        let cell = RefCell::new(std::mem::take(cache));
        let painter = Painter {
            t,
            assets,
            text: &self.text,
            cache: &cell,
            canvas: IRect {
                x: 0,
                y: 0,
                w: canvas.width as i32,
                h: canvas.height as i32,
            },
        };
        // Tracks draw bottom to top; a track with a running transition is
        // combined first and then composited over the ones below.
        let result = self
            .scene
            .tracks
            .iter()
            .try_for_each(|track| painter.draw_track(&track.nodes, &mut target));
        *cache = cell.into_inner();
        result?;
        Ok(Image {
            width,
            height,
            rgba: target.pixmap.take(),
        })
    }

    /// The video frames `render_frame(frame, ..)` will ask the assets for, as
    /// `(src, source time)` in draw order, each pair once.
    ///
    /// This runs the same planning as drawing (activity, degenerate and
    /// off-canvas culling, transitions) without touching pixels, so it lists
    /// exactly the frames a draw needs: a video node that is not drawn at
    /// this frame (outside its time, fully transparent, empty, off canvas,
    /// clipped away, or not yet or no longer visible inside a transition) is
    /// not listed and is not requested.
    pub fn required_video_frames(&self, frame: u64) -> Vec<(String, Ticks)> {
        self.needs(frame)
            .into_iter()
            .filter_map(|n| match n {
                Need::Video(src, t) => Some((src, t)),
                Need::Html(..) => None,
            })
            .collect()
    }

    /// The html captures `render_frame(frame, ..)` will ask the assets for,
    /// as `(node id, local time)` in draw order, each pair once. Like
    /// [`Renderer::required_video_frames`], only html nodes that are drawn at
    /// this frame are listed; each copy of a `repeat` asks at its own
    /// (delayed) local time.
    pub fn required_html_frames(&self, frame: u64) -> Vec<(String, Ticks)> {
        self.needs(frame)
            .into_iter()
            .filter_map(|n| match n {
                Need::Html(id, t) => Some((id, t)),
                Need::Video(..) => None,
            })
            .collect()
    }

    /// Every `html` node of the scene, in document order, each once (copies
    /// of a `repeat` share their node).
    pub fn html_nodes(&self) -> Vec<HtmlNodeInfo> {
        let canvas = [
            self.scene.canvas.width as f32,
            self.scene.canvas.height as f32,
        ];
        // The laid-out box size of a node at `t` (stack children get theirs
        // from the stack).
        let laid_out = |id: &str, t: Ticks| -> Option<[f32; 2]> {
            let mut facts = Some(Vec::new());
            let boxes = layout::layout_with(&self.scene, &self.text, t, &mut facts);
            let i = boxes.iter().position(|b| b.id == id)?;
            facts?.get(i).map(|f| f.size)
        };
        let mut out = Vec::new();
        let mut chain = Vec::new();
        for track in &self.scene.tracks {
            for node in &track.nodes {
                collect_html(node, canvas, &mut chain, &mut out, &laid_out);
            }
        }
        out
    }

    /// Everything `render_frame(frame, ..)` will ask the assets for.
    fn needs(&self, frame: u64) -> Vec<Need> {
        let canvas = &self.scene.canvas;
        let cell = RefCell::new(FrameCache::new(false));
        let painter = Painter {
            t: frame_time(canvas.fps, frame),
            assets: &NoAssets,
            text: &self.text,
            cache: &cell,
            canvas: IRect {
                x: 0,
                y: 0,
                w: canvas.width as i32,
                h: canvas.height as i32,
            },
        };
        let rect = IRect {
            x: 0,
            y: 0,
            w: canvas.width as i32,
            h: canvas.height as i32,
        };
        let mut out: Vec<Need> = Vec::new();
        for track in &self.scene.tracks {
            painter.needs_track(&track.nodes, &rect, &mut out);
        }
        let mut seen = std::collections::BTreeSet::new();
        out.retain(|r| seen.insert(r.clone()));
        out
    }

    /// Whether some text is drawn with color glyphs (COLR or bitmap emoji).
    pub fn uses_color_glyphs(&self) -> bool {
        self.text.uses_color_glyphs()
    }

    /// Boxes of the nodes active at `frame`, in paint order.
    pub fn layout_at(&self, frame: u64) -> Vec<NodeBox> {
        let t = frame_time(self.scene.canvas.fps, frame);
        layout::layout(&self.scene, &self.text, t)
    }

    /// How far the children of `stack` can reach past its main size at `t`
    /// with every size and gap wiggle at its full amplitude (see
    /// [`stack::Sizes::Worst`]). `given` is the main size a stack around it
    /// gives it when it has no box of its own on that axis.
    pub(crate) fn stack_worst_overflow(
        &self,
        stack: &fastframes_doc::SNode,
        t: Ticks,
        given: Option<f32>,
    ) -> f32 {
        let fastframes_doc::SKind::Stack(st) = &stack.kind else {
            return 0.0;
        };
        let m = match st.direction {
            fastframes_doc::StackDirection::Row => 0,
            fastframes_doc::StackDirection::Column => 1,
        };
        let worst = stack::Sizes::Worst;
        let mut fixed = stack::box_size(stack, t, worst, [false; 2]);
        if fixed[m].is_none() {
            fixed[m] = given;
        }
        stack::arrange_with(stack, t, &self.text, fixed, worst).overflow
    }

    /// [`Renderer::layout_at`] with each box's size and stack overflow.
    pub(crate) fn layout_facts_at(&self, frame: u64) -> (Vec<NodeBox>, Vec<layout::BoxFacts>) {
        let t = frame_time(self.scene.canvas.fps, frame);
        let mut facts = Some(Vec::new());
        let boxes = layout::layout_with(&self.scene, &self.text, t, &mut facts);
        (boxes, facts.unwrap_or_default())
    }
}

/// Appends the html nodes under `node` to `out`. `chain` holds the ancestors
/// whose sizes the node's box may depend on (groups, repeats and masked
/// nodes), outermost first.
fn collect_html<'n>(
    node: &'n SNode,
    canvas: [f32; 2],
    chain: &mut Vec<&'n SNode>,
    out: &mut Vec<HtmlNodeInfo>,
    laid_out: &dyn Fn(&str, Ticks) -> Option<[f32; 2]>,
) {
    if let SKind::Html(h) = &node.kind {
        let viewport = h.viewport.unwrap_or_else(|| {
            // The box at the node's start: as laid out then, else (a node
            // the layout does not list, such as a repeat's) inside its
            // parents' boxes.
            let t = node.start;
            let [w, h] = laid_out(&node.id, t).unwrap_or_else(|| {
                let mut size = canvas;
                for a in chain.iter() {
                    let s = eval::node_state(a, t, size, None, None);
                    size = [s.w, s.h];
                }
                let s = eval::node_state(node, t, size, None, None);
                [s.w, s.h]
            });
            html_draw::default_viewport(w, h)
        });
        out.push(HtmlNodeInfo {
            id: node.id.clone(),
            pointer: node.pointer.clone(),
            src: h.src.clone(),
            vars: h.vars.clone(),
            viewport,
            transparent: h.transparent,
            seek: h.seek,
            start: node.start,
            end: node.end,
        });
    }
    chain.push(node);
    for sub in node.sub_nodes() {
        collect_html(sub, canvas, chain, out, laid_out);
    }
    chain.pop();
}
