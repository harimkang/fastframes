//! Frame evaluation and CPU rasterization for fastframes.
//!
//! A [`Renderer`] owns a resolved [`Scene`] and turns a frame index into
//! pixels. Rendering is a pure function of the scene, the frame index and the
//! assets: no clocks, threads or files are used here.

pub mod assets;
mod blur;
mod cache;
pub mod ease;
pub mod eval;
pub mod layout;
mod paint;
mod raster;
mod text_draw;
mod text_prep;

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;

use fastframes_doc::{Report, Scene, Severity};
use tiny_skia::{Pixmap, Transform};

pub use assets::{Assets, Image, NoAssets};
pub use cache::{FrameCache, DEFAULT_CACHE_BYTES};
pub use ease::ease;
pub use eval::value_at;
pub use layout::{frame_time, kind_name, NodeBox, TextBox};

use paint::{color, find_external, Painter, Target};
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
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::MissingAsset(src) => write!(f, "asset \"{src}\" is not available"),
            RenderError::Unsupported { id, what } => {
                write!(f, "node \"{id}\" cannot be rendered: {what}")
            }
            RenderError::Canvas { width, height } => {
                write!(f, "cannot allocate a {width}x{height} frame")
            }
        }
    }
}

impl std::error::Error for RenderError {}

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
    /// (`missing_glyph`), unsupported scripts (`unsupported_script`) and text
    /// that does not fit its box (`text_overflow`). Any error makes this
    /// return `Err` with the report; warnings (`text_shrunk`) come back
    /// next to the renderer.
    pub fn new(
        scene: Scene,
        fonts: Vec<(String, Arc<Vec<u8>>)>,
    ) -> Result<(Renderer, Report), Report> {
        let mut diagnostics = Vec::new();
        let text = text_prep::prepare(&scene, &fonts, &mut diagnostics);
        let report = Report {
            diagnostics,
            skipped: Vec::new(),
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
        };
        let size = [width as f32, height as f32];
        // Transitions between clips of a track are applied by a later stage;
        // for now every active clip is drawn in order.
        for track in &self.scene.tracks {
            for node in &track.nodes {
                painter.draw(node, &Transform::identity(), size, &mut target);
            }
        }
        *cache = cell.into_inner();
        Ok(Image {
            width,
            height,
            rgba: target.pixmap.take(),
        })
    }

    /// Boxes of the nodes active at `frame`, in paint order.
    pub fn layout_at(&self, frame: u64) -> Vec<NodeBox> {
        let t = frame_time(self.scene.canvas.fps, frame);
        layout::layout(&self.scene, &self.text, t)
    }
}
