//! Decoded media for the renderer: images from disk and video frames from
//! FFmpeg.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use fastframes_doc::{SKind, SNode, Scene, Ticks};
use fastframes_media::{probe, source_frame_index, MediaError, Tools, VideoDecoder, VideoInfo};
use fastframes_render::{Assets, FrameCache, Image, RenderError, Renderer};

use crate::load::{is_confined, FsLoader};
use crate::output::Failure;

/// Decoded video frames: source file -> source time -> picture.
pub type VideoFrames = BTreeMap<String, BTreeMap<Ticks, Arc<Image>>>;

/// When the next wanted frame is further ahead than this many frames, the
/// decoder is reopened with a seek instead of decoding through the gap.
const SEEK_THRESHOLD: u64 = 48;

/// Frames rendered per batch by [`render_frames`]; bounds how many decoded
/// video frames are held at once.
const BATCH: usize = 8;

/// The assets of one render: every image of the scene, decoded once, and the
/// video frames the caller has loaded for the frames being drawn.
#[derive(Default)]
pub struct DiskAssets {
    images: BTreeMap<String, Arc<Image>>,
    video: VideoFrames,
}

impl DiskAssets {
    pub fn new() -> DiskAssets {
        DiskAssets::default()
    }

    /// Decodes (PNG, JPEG or WebP, premultiplied) every image the scene
    /// draws and keeps it by `src`. A file that cannot be decoded is an
    /// environment failure naming the file.
    pub fn load_images(&mut self, scene: &Scene, loader: &FsLoader) -> Result<(), Failure> {
        let mut srcs = BTreeSet::new();
        let mut stack: Vec<&SNode> = scene.tracks.iter().flat_map(|t| &t.nodes).collect();
        while let Some(n) = stack.pop() {
            match &n.kind {
                SKind::Image { src, .. } => {
                    srcs.insert(src.clone());
                }
                SKind::Group { children, .. } => stack.extend(children),
                _ => {}
            }
        }
        for src in srcs {
            if self.images.contains_key(&src) {
                continue;
            }
            let path = loader.resolve(&src).map_err(Failure::Environment)?;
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
}

impl Assets for DiskAssets {
    fn image(&self, src: &str) -> Option<Arc<Image>> {
        self.images.get(src).cloned()
    }

    fn video_frame(&self, src: &str, source_time: Ticks) -> Option<Arc<Image>> {
        let frames = self.video.get(src)?;
        frames
            .get(&source_time)
            .or_else(|| frames.range(..=source_time).next_back().map(|(_, f)| f))
            .cloned()
    }
}

fn decode_image(path: &Path) -> Result<Image, String> {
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

fn media_failure(what: &str, e: MediaError) -> Failure {
    Failure::Environment(format!("{what}: {e}"))
}

/// Decodes the video frames shown at the given `(src, source time)` pairs,
/// as the renderer asks for them (see `Renderer::required_video_frames`).
///
/// Per source the file is probed, each time is mapped to a frame index with
/// `source_frame_index`, and the distinct indices are decoded in order: the
/// decoder reads forward through small gaps and is reopened with a seek when
/// the next wanted frame is far ahead (or behind). Frames are returned
/// premultiplied under the exact times asked for; times that fall on the same
/// source frame share one picture. A source that ends one frame before the
/// last wanted index (container length rounding) repeats its final frame.
///
/// `dir` is the project directory; `src` must stay below it. FFmpeg missing
/// is an environment failure that carries the install hint; nothing is
/// needed (and `tools` may be `None`) when `needed` is empty.
pub fn load_video_frames(
    tools: Option<&Tools>,
    dir: &Path,
    needed: &[(String, Ticks)],
) -> Result<VideoFrames, Failure> {
    let mut out = VideoFrames::new();
    if needed.is_empty() {
        return Ok(out);
    }
    let tools = match tools {
        Some(t) => t,
        None => {
            let why = match Tools::locate(None, None) {
                Err(e) => e.to_string(),
                Ok(_) => "ffmpeg was not found".to_string(),
            };
            return Err(Failure::Environment(why));
        }
    };
    let mut by_src: BTreeMap<&str, BTreeSet<Ticks>> = BTreeMap::new();
    for (src, t) in needed {
        by_src.entry(src).or_default().insert(*t);
    }
    for (src, times) in by_src {
        if !is_confined(src) {
            return Err(Failure::Environment(format!(
                "video \"{src}\" is outside the project directory"
            )));
        }
        let path = dir.join(src);
        let info =
            probe(tools, &path).map_err(|e| media_failure(&format!("video \"{src}\""), e))?;
        let video = info
            .video
            .ok_or_else(|| Failure::Environment(format!("\"{src}\" has no video stream")))?;
        let mut by_index: BTreeMap<u64, Vec<Ticks>> = BTreeMap::new();
        for t in times {
            by_index
                .entry(source_frame_index(&video, t))
                .or_default()
                .push(t);
        }
        let frames = decode_indices(tools, &path, src, &video, &by_index)?;
        out.insert(src.to_string(), frames);
    }
    Ok(out)
}

fn decode_indices(
    tools: &Tools,
    path: &Path,
    src: &str,
    video: &VideoInfo,
    by_index: &BTreeMap<u64, Vec<Ticks>>,
) -> Result<BTreeMap<Ticks, Arc<Image>>, Failure> {
    let fail = |e: MediaError| media_failure(&format!("video \"{src}\""), e);
    let mut result = BTreeMap::new();
    let mut decoder: Option<VideoDecoder> = None;
    // The most recently decoded frame, kept for a source that ends early.
    let mut tail: Option<(u64, Vec<u8>)> = None;
    for (&index, times) in by_index {
        let reopen = match &decoder {
            None => true,
            Some(d) => d.next_index() > index || index - d.next_index() > SEEK_THRESHOLD,
        };
        if reopen {
            decoder = Some(VideoDecoder::open(tools, path, video, index).map_err(fail)?);
            tail = None;
        }
        let dec = decoder.as_mut().expect("decoder is open");
        let mut found: Option<Vec<u8>> = None;
        loop {
            let at = dec.next_index();
            match dec.read().map_err(fail)? {
                Some(buf) if at == index => {
                    found = Some(buf);
                    break;
                }
                Some(buf) => tail = Some((at, buf)),
                None => break,
            }
        }
        let mut rgba = match found {
            Some(buf) => buf,
            None => match tail.take() {
                Some((last, buf)) if last + 1 == index => buf,
                _ => {
                    return Err(Failure::Environment(format!(
                        "video \"{src}\" ended before frame {index}"
                    )))
                }
            },
        };
        premultiply(&mut rgba);
        let image = Arc::new(Image {
            width: video.width,
            height: video.height,
            rgba,
        });
        for t in times {
            result.insert(*t, image.clone());
        }
    }
    Ok(result)
}

/// Renders `frames` in order and hands each to `on_frame`.
///
/// Frames are drawn in batches: for each batch the video frames it needs are
/// decoded in one go (see [`load_video_frames`]) and then dropped, so memory
/// stays bounded however long the list is.
pub fn render_frames(
    renderer: &Renderer,
    assets: &mut DiskAssets,
    loader: &FsLoader,
    frames: &[u64],
    cache: &mut FrameCache,
    mut on_frame: impl FnMut(u64, &Image) -> Result<(), Failure>,
) -> Result<(), Failure> {
    for batch in frames.chunks(BATCH) {
        let mut needed: Vec<(String, Ticks)> = Vec::new();
        for &f in batch {
            needed.extend(renderer.required_video_frames(f));
        }
        needed.sort();
        needed.dedup();
        assets.set_video_frames(load_video_frames(loader.tools(), loader.root(), &needed)?);
        for &f in batch {
            let image = renderer
                .render_frame(f, &*assets, cache)
                .map_err(|e| render_failure(f, e))?;
            on_frame(f, &image)?;
        }
    }
    assets.set_video_frames(VideoFrames::new());
    Ok(())
}

fn render_failure(frame: u64, e: RenderError) -> Failure {
    match e {
        RenderError::Unsupported { id, what } => Failure::document_error(
            "unsupported_node",
            "",
            format!("frame {frame}: node \"{id}\" cannot be rendered: {what}"),
            &["Remove the node or replace it with a supported one."],
        ),
        other => Failure::Environment(format!("frame {frame}: {other}")),
    }
}
