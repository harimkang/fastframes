//! The frame pipeline shared by `render`, `frame`, `sheet` and `hash`.
//!
//! Frames are processed in batches of `workers * 2`. Before a batch, the
//! coordinator asks the renderer which video frames the batch draws, lets the
//! [`VideoPool`] decode exactly those (keeping decoders open across batches),
//! and hands them to the assets. The batch is then rendered (in parallel with
//! rayon when there is more than one worker, each worker thread with its own
//! [`FrameCache`]) and the frames are passed on in index order. At most one
//! batch of rendered frames and the source frames that batch needs are held
//! at any time, and the output never depends on the number of workers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fastframes_doc::Ticks;
use fastframes_media::{source_frame_index, MediaError, VideoDecoder, VideoInfo};
use fastframes_render::{FrameCache, Image, RenderError, Renderer};
use rayon::prelude::*;

use crate::assets::{premultiply, DiskAssets, VideoFrames};
use crate::load::FsLoader;
use crate::output::Failure;

/// Total pixel budget of the frame caches, split evenly between workers.
pub const CACHE_BUDGET: usize = 512 << 20;

/// When the next wanted frame is further ahead of a decoder than this many
/// frames, a new decoder is opened with a seek instead of decoding through
/// the gap.
const SEEK_THRESHOLD: u64 = 60;

/// Open decoders per source file at most (a file used by several clips at
/// once gets one decoder per position).
const MAX_DECODERS_PER_SOURCE: usize = 4;

/// Timings of a pipeline run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Wall time spent rendering batches.
    pub render: Duration,
    /// Wall time spent decoding video frames.
    pub decode: Duration,
    /// Wall time spent in the frame consumer (for `render`: writing to the
    /// encoder, which blocks while FFmpeg catches up).
    pub consume: Duration,
    /// The largest batch processed, in frames.
    pub peak_batch: usize,
}

/// Renders frames of one scene.
pub struct Pipeline<'a> {
    renderer: &'a Renderer,
    assets: DiskAssets,
    pool: VideoPool<'a>,
    workers: usize,
    /// One cache per worker thread, indexed by the rayon thread index (a
    /// worker only ever locks its own).
    caches: Vec<Mutex<FrameCache>>,
    threads: Option<rayon::ThreadPool>,
    pub stats: Stats,
}

impl<'a> Pipeline<'a> {
    /// Loads the scene's images and prepares `workers` render threads (none
    /// for one worker: frames are rendered on the calling thread).
    pub fn new(
        renderer: &'a Renderer,
        loader: &'a FsLoader,
        workers: usize,
        cache: bool,
    ) -> Result<Pipeline<'a>, Failure> {
        let workers = workers.max(1);
        let mut assets = DiskAssets::new();
        assets.load_images(renderer.scene(), loader)?;
        let budget = CACHE_BUDGET / workers;
        let caches = (0..workers)
            .map(|_| Mutex::new(FrameCache::with_budget(cache, budget)))
            .collect();
        let threads = if workers > 1 {
            Some(
                rayon::ThreadPoolBuilder::new()
                    .num_threads(workers)
                    .thread_name(|i| format!("fastframes-render-{i}"))
                    .build()
                    .map_err(|e| {
                        Failure::Environment(format!("cannot start {workers} render threads: {e}"))
                    })?,
            )
        } else {
            None
        };
        Ok(Pipeline {
            renderer,
            assets,
            pool: VideoPool::new(loader),
            workers,
            caches,
            threads,
            stats: Stats::default(),
        })
    }

    /// Frames per batch.
    pub fn batch_size(&self) -> usize {
        self.workers * 2
    }

    /// Renders `frames` and hands each to `on_frame` in the order given.
    /// `cancel` is checked between batches; when it is set the run stops with
    /// [`Failure::Interrupted`]. `on_batch` is called after every batch with
    /// the number of frames done so far.
    pub fn run(
        &mut self,
        frames: &[u64],
        cancel: Option<&AtomicBool>,
        mut on_frame: impl FnMut(u64, &Image) -> Result<(), Failure>,
        mut on_batch: impl FnMut(usize),
    ) -> Result<(), Failure> {
        let size = self.batch_size();
        let mut done = 0;
        let result = (|| {
            for batch in frames.chunks(size) {
                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                    return Err(Failure::Interrupted);
                }
                self.stats.peak_batch = self.stats.peak_batch.max(batch.len());

                let started = Instant::now();
                let mut needed: Vec<(String, Ticks)> = Vec::new();
                for &f in batch {
                    needed.extend(self.renderer.required_video_frames(f));
                }
                // Release the previous batch's pictures before decoding.
                self.assets.set_video_frames(VideoFrames::new());
                let video = self.pool.load(&needed)?;
                self.assets.set_video_frames(video);
                self.stats.decode += started.elapsed();

                let started = Instant::now();
                let images = self.render_batch(batch);
                self.stats.render += started.elapsed();

                let started = Instant::now();
                for (&f, image) in batch.iter().zip(images) {
                    let image = image.map_err(|e| render_failure(f, e))?;
                    on_frame(f, &image)?;
                }
                self.stats.consume += started.elapsed();
                done += batch.len();
                on_batch(done);
            }
            Ok(())
        })();
        // Nothing is kept once the run is over.
        self.assets.set_video_frames(VideoFrames::new());
        self.pool.clear();
        result
    }

    fn render_batch(&self, batch: &[u64]) -> Vec<Result<Image, RenderError>> {
        let renderer = self.renderer;
        let assets = &self.assets;
        let caches = &self.caches;
        let render = |f: u64| {
            let i = rayon::current_thread_index().unwrap_or(0) % caches.len();
            let mut cache = caches[i].lock().unwrap_or_else(|e| e.into_inner());
            renderer.render_frame(f, assets, &mut cache)
        };
        match &self.threads {
            Some(pool) => pool.install(|| batch.par_iter().map(|&f| render(f)).collect()),
            None => batch.iter().map(|&f| render(f)).collect(),
        }
    }
}

/// A frame the renderer could not draw.
pub fn render_failure(frame: u64, e: RenderError) -> Failure {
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

// --- video ----------------------------------------------------------------------

/// Decoded video frames for the batches of one run.
///
/// Every source keeps its decoders open between batches and reads forward;
/// a decoder is reopened with a seek only when the wanted frame is behind it
/// or more than [`SEEK_THRESHOLD`] frames ahead. A decoded frame is stored
/// once per `(src, frame index)`, premultiplied in place, and shared by every
/// time that shows it; it is dropped as soon as a batch no longer needs it.
pub struct VideoPool<'a> {
    loader: &'a FsLoader,
    sources: BTreeMap<String, Source>,
    /// Batch counter, for picking the least recently used decoder.
    clock: u64,
}

struct Source {
    path: PathBuf,
    info: VideoInfo,
    decoders: Vec<Decoder>,
    /// Frames of the current batch, by source frame index.
    frames: BTreeMap<u64, Arc<Image>>,
}

struct Decoder {
    decoder: VideoDecoder,
    /// The last frame this decoder produced, kept for a source that ends one
    /// frame early (container length rounding): that frame is shown again.
    last: Option<(u64, Last)>,
    used: u64,
}

enum Last {
    /// Read past, not premultiplied.
    Raw(Vec<u8>),
    Ready(Arc<Image>),
}

impl<'a> VideoPool<'a> {
    pub fn new(loader: &'a FsLoader) -> VideoPool<'a> {
        VideoPool {
            loader,
            sources: BTreeMap::new(),
            clock: 0,
        }
    }

    /// Closes every decoder and drops every frame.
    pub fn clear(&mut self) {
        self.sources.clear();
    }

    /// The pictures for `needed` (`(src, source time)` pairs as
    /// `Renderer::required_video_frames` lists them). Frames of earlier
    /// batches that are not in `needed` are dropped, and a source this batch
    /// does not use is closed (its decoders and frames dropped). A source in
    /// use keeps up to [`MAX_DECODERS_PER_SOURCE`] decoders open, the least
    /// recently used one being replaced.
    pub fn load(&mut self, needed: &[(String, Ticks)]) -> Result<VideoFrames, Failure> {
        self.clock += 1;
        let mut by_src: BTreeMap<&str, BTreeSet<Ticks>> = BTreeMap::new();
        for (src, t) in needed {
            by_src.entry(src).or_default().insert(*t);
        }
        self.sources
            .retain(|src, _| by_src.contains_key(src.as_str()));
        let mut out = VideoFrames::new();
        for (src, times) in by_src {
            if !self.sources.contains_key(src) {
                let source = self.open_source(src)?;
                self.sources.insert(src.to_string(), source);
            }
            let source = self.sources.get_mut(src).expect("inserted above");
            let mut by_index: BTreeMap<u64, Vec<Ticks>> = BTreeMap::new();
            for t in times {
                by_index
                    .entry(source_frame_index(&source.info, t))
                    .or_default()
                    .push(t);
            }
            source.frames.retain(|i, _| by_index.contains_key(i));
            let tools = self.loader.tools().expect("probing needed the tools");
            let mut pictures = BTreeMap::new();
            for (&index, times) in &by_index {
                let image = match source.frames.get(&index) {
                    Some(image) => image.clone(),
                    None => {
                        let image = source.fetch(tools, src, index, self.clock)?;
                        source.frames.insert(index, image.clone());
                        image
                    }
                };
                for t in times {
                    pictures.insert(*t, image.clone());
                }
            }
            out.insert(src.to_string(), pictures);
        }
        Ok(out)
    }

    fn open_source(&self, src: &str) -> Result<Source, Failure> {
        let info = self.loader.probe(src)?;
        let video = info
            .video
            .ok_or_else(|| Failure::Environment(format!("\"{src}\" has no video stream")))?;
        let path = self.loader.resolve(src).map_err(Failure::Environment)?;
        Ok(Source {
            path,
            info: video,
            decoders: Vec::new(),
            frames: BTreeMap::new(),
        })
    }
}

impl Source {
    /// Decodes frame `index`, reusing an open decoder when one is at or a
    /// little before it.
    fn fetch(
        &mut self,
        tools: &fastframes_media::Tools,
        src: &str,
        index: u64,
        clock: u64,
    ) -> Result<Arc<Image>, Failure> {
        let fail = |e: MediaError| decode_failure(src, e);
        // A decoder that just produced this frame.
        for d in &mut self.decoders {
            if let Some((at, Last::Ready(image))) = &d.last {
                if *at == index {
                    d.used = clock;
                    return Ok(image.clone());
                }
            }
        }
        let usable = self
            .decoders
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                let next = d.decoder.next_index();
                next <= index && index - next <= SEEK_THRESHOLD
            })
            .max_by_key(|(_, d)| d.decoder.next_index())
            .map(|(i, _)| i);
        let slot = match usable {
            Some(i) => i,
            None => {
                let decoder =
                    VideoDecoder::open(tools, &self.path, &self.info, index).map_err(fail)?;
                let fresh = Decoder {
                    decoder,
                    last: None,
                    used: clock,
                };
                if self.decoders.len() < MAX_DECODERS_PER_SOURCE {
                    self.decoders.push(fresh);
                    self.decoders.len() - 1
                } else {
                    let (i, _) = self
                        .decoders
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, d)| d.used)
                        .expect("at least one decoder");
                    self.decoders[i] = fresh;
                    i
                }
            }
        };
        let d = &mut self.decoders[slot];
        d.used = clock;
        let mut found: Option<Vec<u8>> = None;
        loop {
            let at = d.decoder.next_index();
            match d.decoder.read().map_err(fail)? {
                Some(buf) if at == index => {
                    found = Some(buf);
                    break;
                }
                Some(buf) => d.last = Some((at, Last::Raw(buf))),
                None => break,
            }
        }
        let (width, height) = (self.info.width, self.info.height);
        let image = match found {
            Some(mut rgba) => {
                premultiply(&mut rgba);
                Arc::new(Image {
                    width,
                    height,
                    rgba,
                })
            }
            None => match d.last.take() {
                Some((last, Last::Raw(mut rgba))) if last + 1 == index => {
                    premultiply(&mut rgba);
                    Arc::new(Image {
                        width,
                        height,
                        rgba,
                    })
                }
                Some((last, Last::Ready(image))) if last + 1 == index => image,
                _ => return Err(ended_early(src, index)),
            },
        };
        d.last = Some((index, Last::Ready(image.clone())));
        Ok(image)
    }
}

fn decode_failure(src: &str, e: MediaError) -> Failure {
    Failure::Environment(format!("video \"{src}\": {e}"))
}

/// The source has fewer frames than the clip shows.
fn ended_early(src: &str, index: u64) -> Failure {
    Failure::document_error(
        "video_too_short",
        "",
        format!("video \"{src}\" ended before its frame {index}, which a clip shows"),
        &["Shorten the clip, lower `speed`, or trim less from the start."],
    )
}
