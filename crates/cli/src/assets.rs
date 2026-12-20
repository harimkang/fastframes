//! Decoded media for the renderer: images from disk, and the video frames
//! and html captures the render pipeline (see `pipeline::VideoPool` and
//! `html::HtmlPool`) loads for each batch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use fastframes_doc::{SKind, SNode, Scene, Ticks};
use fastframes_render::{is_svg_src, Assets, Image, SvgImage};

use crate::html::HtmlFrames;
use crate::load::FsLoader;
use crate::output::Failure;

/// Decoded video frames: source file -> source time -> picture.
pub type VideoFrames = BTreeMap<String, BTreeMap<Ticks, Arc<Image>>>;

/// The assets of one render: every image of the scene, decoded once, and the
/// video frames the caller has loaded for the frames being drawn.
#[derive(Default)]
pub struct DiskAssets {
    images: BTreeMap<String, Arc<Image>>,
    svgs: BTreeMap<String, Arc<SvgImage>>,
    video: VideoFrames,
    html: HtmlFrames,
}

impl DiskAssets {
    pub fn new() -> DiskAssets {
        DiskAssets::default()
    }

    /// Decodes (PNG, JPEG or WebP, premultiplied) every image the scene
    /// draws and keeps it by `src`; a `.svg` source is parsed into a tree
    /// that is rasterized per frame instead. A file that cannot be decoded
    /// is an environment failure naming the file.
    pub fn load_images(&mut self, scene: &Scene, loader: &FsLoader) -> Result<(), Failure> {
        let mut srcs = BTreeSet::new();
        let mut stack: Vec<&SNode> = scene.tracks.iter().flat_map(|t| &t.nodes).collect();
        while let Some(n) = stack.pop() {
            if let SKind::Image { src, .. } = &n.kind {
                srcs.insert(src.clone());
            }
            stack.extend(n.sub_nodes());
        }
        for src in srcs {
            if self.images.contains_key(&src) || self.svgs.contains_key(&src) {
                continue;
            }
            let path = loader.resolve(&src).map_err(Failure::Environment)?;
            if is_svg_src(&src) {
                let svg = std::fs::read(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|b| SvgImage::parse(&b))
                    .map_err(|e| Failure::Environment(format!("cannot read SVG \"{src}\": {e}")))?;
                self.svgs.insert(src, Arc::new(svg));
                continue;
            }
            let image = decode_image(&path)
                .map_err(|e| Failure::Environment(format!("cannot decode image \"{src}\": {e}")))?;
            self.images.insert(src, Arc::new(image));
        }
        Ok(())
    }

    /// Replaces the video frames available to the renderer.
    pub fn set_video_frames(&mut self, frames: VideoFrames) {
        self.video = frames;
    }

    /// Replaces the html captures available to the renderer.
    pub fn set_html_frames(&mut self, frames: HtmlFrames) {
        self.html = frames;
    }
}

impl Assets for DiskAssets {
    fn image(&self, src: &str) -> Option<Arc<Image>> {
        self.images.get(src).cloned()
    }

    fn svg(&self, src: &str) -> Option<Arc<SvgImage>> {
        self.svgs.get(src).cloned()
    }

    /// Captures are looked up by exact local time: the pipeline loads
    /// exactly the times the renderer lists.
    fn html_frame(&self, id: &str, local: Ticks) -> Option<Arc<Image>> {
        self.html.get(id)?.get(&local).cloned()
    }

    fn video_frame(&self, src: &str, source_time: Ticks) -> Option<Arc<Image>> {
        let frames = self.video.get(src)?;
        frames
            .get(&source_time)
            .or_else(|| frames.range(..=source_time).next_back().map(|(_, f)| f))
            .cloned()
    }
}

/// Decodes the image file at `path` as `render` will (PNG, JPEG or WebP),
/// premultiplied.
pub(crate) fn decode_image(path: &Path) -> Result<Image, String> {
    let reader = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let rgba = reader.decode().map_err(|e| e.to_string())?.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut data = rgba.into_raw();
    premultiply(&mut data);
    Ok(Image {
        width,
        height,
        rgba: data,
    })
}

/// Converts straight RGBA8 to premultiplied RGBA8 in place, rounding to
/// nearest.
pub fn premultiply(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 255 {
            continue;
        }
        for c in &mut px[..3] {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
}

/// Converts premultiplied RGBA8 to straight RGBA8 (for files).
pub fn unpremultiply(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for px in out.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 0 || a == 255 {
            continue;
        }
        for c in &mut px[..3] {
            *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
        }
    }
    out
}
