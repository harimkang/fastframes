//! Frame evaluation and CPU rasterization for fastframes.
//!
//! A [`Renderer`] owns a resolved [`Scene`] and turns a frame index into
//! pixels. Rendering is a pure function of the scene, the frame index and the
//! assets: no clocks, threads or files are used here.

pub mod assets;
mod blur;
pub mod ease;
pub mod eval;
pub mod layout;
mod paint;
mod raster;

use std::fmt;
use std::sync::Arc;

use fastframes_doc::{Report, Scene};
use tiny_skia::{Pixmap, Transform};

pub use assets::{Assets, Image, NoAssets};
pub use ease::ease;
pub use eval::value_at;
pub use layout::{frame_time, kind_name, NodeBox, TextBox};

use paint::{color, find_external, Painter, Target};

/// Why a frame could not be rendered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// An image or video the frame needs is not available.
    MissingAsset(String),
    /// The node uses something this renderer cannot draw.
    Unsupported { id: String, what: String },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::MissingAsset(src) => write!(f, "asset \"{src}\" is not available"),
            RenderError::Unsupported { id, what } => {
                write!(f, "node \"{id}\" cannot be rendered: {what}")
            }
        }
    }
}

impl std::error::Error for RenderError {}

/// Per-render reusable state. Rendering never depends on what is cached, so
/// frames come out the same in any order.
#[derive(Debug, Default)]
pub struct FrameCache {
    enabled: bool,
}

impl FrameCache {
    pub fn new(enabled: bool) -> Self {
        FrameCache { enabled }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

/// Renders frames of one scene.
pub struct Renderer {
    scene: Scene,
    /// Font name -> font file bytes, for the text renderer.
    #[allow(dead_code)] // read by text drawing, added in a later stage
    fonts: Vec<(String, Arc<Vec<u8>>)>,
}

impl Renderer {
    /// Prepares `scene` for rendering. Layout problems (filled in by the text
    /// stage) come back as errors in the `Err` report, or as warnings next to
    /// the renderer.
    pub fn new(
        scene: Scene,
        fonts: Vec<(String, Arc<Vec<u8>>)>,
    ) -> Result<(Renderer, Report), Report> {
        Ok((Renderer { scene, fonts }, Report::default()))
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
        _cache: &mut FrameCache,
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
            return Ok(Image {
                width,
                height,
                rgba: Vec::new(),
            });
        };
        let mut target = Target {
            pixmap,
            x: 0,
            y: 0,
            mask: None,
        };
        target.pixmap.fill(color(canvas.background, 1.0));
        let painter = Painter { t, assets };
        let size = [width as f32, height as f32];
        // Transitions between clips of a track are applied by a later stage;
        // for now every active clip is drawn in order.
        for track in &self.scene.tracks {
            for node in &track.nodes {
                painter.draw(node, &Transform::identity(), size, &mut target);
            }
        }
        Ok(Image {
            width,
            height,
            rgba: target.pixmap.take(),
        })
    }

    /// Boxes of the nodes active at `frame`, in paint order.
    pub fn layout_at(&self, frame: u64) -> Vec<NodeBox> {
        let t = frame_time(self.scene.canvas.fps, frame);
        layout::layout(&self.scene, t)
    }
}
