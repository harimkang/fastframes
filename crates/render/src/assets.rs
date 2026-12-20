//! Decoded media the renderer draws from.

use std::sync::Arc;

use fastframes_doc::Ticks;

use crate::svg::SvgImage;

/// A decoded raster image: premultiplied RGBA8, row-major,
/// `width * height * 4` bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Where the renderer gets images and video frames. The CLI decodes files;
/// tests and the browser build supply their own.
pub trait Assets: Sync {
    fn image(&self, src: &str) -> Option<Arc<Image>>;
    /// The frame shown at `source_time`: the nearest frame at or before it.
    fn video_frame(&self, src: &str, source_time: Ticks) -> Option<Arc<Image>>;
    /// The parsed SVG for an `image` whose `src` ends in `.svg`. Without
    /// one, such a source is looked up with [`Assets::image`] instead.
    fn svg(&self, _src: &str) -> Option<Arc<SvgImage>> {
        None
    }
    /// The captured page of `html` node `id` at `local` time since the
    /// node's start (exact; see `Renderer::required_html_frames`).
    fn html_frame(&self, _id: &str, _local: Ticks) -> Option<Arc<Image>> {
        None
    }
}

/// Assets with nothing in them, for callers that only draw shapes.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoAssets;

impl Assets for NoAssets {
    fn image(&self, _src: &str) -> Option<Arc<Image>> {
        None
    }

    fn video_frame(&self, _src: &str, _source_time: Ticks) -> Option<Arc<Image>> {
        None
    }
}
