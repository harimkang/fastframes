//! The frame pipeline shared by `render`, `frame`, `sheet` and `hash`.
//!
//! Frames are processed in batches of `workers` frames, in three stages that
//! run at the same time on their own threads. The decode stage asks the
//! renderer which video frames a batch draws and lets the [`VideoPool`]
//! decode exactly those (keeping decoders open across batches); likewise it
//! asks for the html captures and lets the [`HtmlPool`] provide them. The render
//! stage hands them to the assets and renders the batch (in parallel with
//! rayon when there is more than one worker, each worker thread with its own
//! [`FrameCache`]). The calling thread passes the frames on in index order.
//! Stages hand batches over through rendezvous channels, so at most two
//! batches of rendered frames and two of decoded source frames are held at
//! any time (as many frames as one batch of `2 * workers`), and the output
//! never depends on the number of workers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use fastframes_doc::{SKind, SNode, Scene, Target, Ticks};
use fastframes_media::{source_frame_index, MediaError, Tools, VideoDecoder, VideoInfo};
use fastframes_render::{frame_time, video_source_time, FrameCache, Image, RenderError, Renderer};
use rayon::prelude::*;

use crate::assets::{premultiply, DiskAssets, VideoFrames};
use crate::html::{HtmlFrames, HtmlOptions, HtmlPool};
use crate::load::FsLoader;
use crate::output::{error_diag, panicked, Failure};

/// Total pixel budget of the frame caches, split evenly between workers.
pub const CACHE_BUDGET: usize = 512 << 20;

/// When the next wanted frame is further ahead of a decoder than this many
/// frames, a new decoder is opened with a seek instead of decoding through
/// the gap.
const SEEK_THRESHOLD: u64 = 60;

/// Open decoders per source file at most: a file used by several clips at
/// once gets one decoder per position it is read at; beyond this many
/// positions decoders are reopened.
const MAX_DECODERS_PER_SOURCE: usize = 16;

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
    /// The most rendered frames held at once: rendered and not yet passed
    /// to the consumer (counted from the end of a batch's rendering until
    /// each frame has been consumed and dropped).
    pub peak_rendered: usize,
    /// The most decoded video pictures and html captures handed on to
    /// rendering at once: from the end of a batch's decoding until the
    /// render stage releases them (a picture shown in two batches counts in
    /// both).
    pub peak_decoded: usize,
    /// FFmpeg video decoders started (first opens and seeks).
    pub decoder_opens: u64,
}

/// Renders frames of one scene.
pub struct Pipeline<'a> {
    renderer: &'a Renderer,
    assets: DiskAssets,
    pool: VideoPool<'a>,
    html: HtmlPool<'a>,
    workers: usize,
    /// One cache per worker thread, indexed by the rayon thread index (a
    /// worker only ever locks its own).
    caches: Vec<Mutex<FrameCache>>,
    threads: Option<rayon::ThreadPool>,
    pub stats: Stats,
}

impl<'a> Pipeline<'a> {
    /// Loads the scene's images and prepares `workers` render threads (none
    /// for one worker: frames are then rendered on the render stage's own
    /// thread, see [`Pipeline::run`]). A scene with html nodes needs a
    /// Chrome (see [`HtmlPool::new`]); it is started only when a capture is
    /// not in the cache.
    pub fn new(
        renderer: &'a Renderer,
        loader: &'a FsLoader,
        workers: usize,
        cache: bool,
        html: HtmlOptions,
    ) -> Result<Pipeline<'a>, Failure> {
        let workers = workers.max(1);
        let mut assets = DiskAssets::new();
        assets.load_images(renderer.scene(), loader)?;
        let html = HtmlPool::new(renderer, loader, html)?;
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
            html,
            workers,
            caches,
            threads,
            stats: Stats::default(),
        })
    }

    /// Frames per batch: one per worker. Every stage holds a batch and hands
    /// it on whole, so the frames in memory grow with the batch size; one
    /// frame per worker keeps that at `2 * workers` rendered frames. The cost
    /// is that workers wait at the end of each batch for its slowest frame,
    /// which matters little because neighbouring frames cost about the same
    /// to draw and decoding and encoding carry on meanwhile.
    pub fn batch_size(&self) -> usize {
        self.workers
    }

    /// Browsers started for html layers so far.
    pub fn html_launches(&self) -> u32 {
        self.html.launches()
    }

    /// Html pages (tabs) loaded so far.
    pub fn html_page_loads(&self) -> u64 {
        self.html.page_loads()
    }

    /// What decoding the videos of html pages took so far.
    pub fn html_video_stats(&self) -> crate::html_video::DecodeStats {
        self.html.video_stats()
    }

    /// Warnings the html pages produced so far (each once).
    pub fn take_html_warnings(&mut self) -> Vec<fastframes_doc::Diagnostic> {
        self.html.take_warnings()
    }

    /// Takes the html pages' warnings: printed to stderr without `--json`
    /// (whose stdout carries one document and whose stderr stays quiet),
    /// and returned as a JSON array for the `warnings` field.
    pub fn html_warnings(&mut self, json: bool) -> serde_json::Value {
        let report = fastframes_doc::Report {
            diagnostics: self.take_html_warnings(),
            skipped: Vec::new(),
        };
        if !json && !report.diagnostics.is_empty() {
            crate::output::write_stderr(&crate::output::format_report(&report, false));
        }
        report.to_json()["diagnostics"].clone()
    }

    /// The flag `frame`, `sheet` and `hash` pass to [`Pipeline::run`]: for
    /// a scene with html nodes, Ctrl-C (SIGTERM, SIGHUP) then stops the run
    /// so Chrome is closed and its profile removed (exit 130); otherwise
    /// signals end the process as usual.
    pub fn html_cancel(&self) -> Option<&'static Arc<AtomicBool>> {
        if self.renderer.html_nodes().is_empty() {
            return None;
        }
        crate::interrupt::install();
        crate::interrupt::graceful(true);
        Some(crate::interrupt::flag())
    }

    /// Renders `frames` and hands each to `on_frame` in the order given.
    /// `cancel` is checked between batches; when it is set the run stops with
    /// [`Failure::Interrupted`]. `on_batch` is called after every batch with
    /// the number of frames done so far.
    ///
    /// The three stages run at the same time on different threads: while
    /// the calling thread hands batch `n` to `on_frame`, batch `n + 1` is
    /// rendered and the video frames of batch `n + 2` are decoded. Each
    /// stage holds at most one batch, and a finished stage waits for the
    /// next one to take its batch, so at most two batches of rendered
    /// frames and two of decoded video frames exist at once. `on_frame` and
    /// `on_batch` are called on the calling thread, in frame order.
    pub fn run(
        &mut self,
        frames: &[u64],
        cancel: Option<&'static Arc<AtomicBool>>,
        mut on_frame: impl FnMut(u64, &Image) -> Result<(), Failure>,
        mut on_batch: impl FnMut(usize),
    ) -> Result<(), Failure> {
        let size = self.batch_size();
        let renderer = self.renderer;
        let has_video = scene_has_video(renderer.scene());
        let has_html = !renderer.html_nodes().is_empty();
        // What each frame needs of the html pages, for the batch itself and
        // for the frames after it (captured ahead while a page is open).
        let html_needs: Vec<Vec<(String, Ticks)>> = if has_html {
            frames
                .iter()
                .map(|&f| renderer.required_html_frames(f))
                .collect()
        } else {
            Vec::new()
        };
        let html_needs = &html_needs;
        let stopped = || cancel.is_some_and(|c| c.load(Ordering::SeqCst)) || panicked();
        let Pipeline {
            assets,
            pool,
            html,
            caches,
            threads,
            stats,
            ..
        } = &mut *self;
        let workers = Workers {
            renderer,
            caches,
            threads: threads.as_ref(),
        };
        let mut decode_time = Duration::ZERO;
        let mut render_time = Duration::ZERO;
        let rendered_held = Gauge::default();
        let decoded_held = Gauge::default();
        let (rendered_held, decoded_held) = (&rendered_held, &decoded_held);
        let result = std::thread::scope(|scope| {
            // Decoding: the video frames of each batch, in batch order. A
            // rendezvous channel: a decoded batch waits here until the
            // renderer takes it.
            let (to_render, decoded) =
                mpsc::sync_channel::<Result<(VideoFrames, HtmlFrames), Failure>>(0);
            let decode_time = &mut decode_time;
            scope.spawn(move || {
                for (index, batch) in frames.chunks(size).enumerate() {
                    if stopped() {
                        return;
                    }
                    let started = Instant::now();
                    let video = if has_video {
                        let mut needed: Vec<(String, Ticks)> = Vec::new();
                        for &f in batch {
                            needed.extend(renderer.required_video_frames(f));
                        }
                        pool.load(&needed, cancel.map(|c| &**c))
                            .map_err(|e| match e {
                                PoolError::Failure(f) => f,
                                PoolError::Short { src, index, info } => {
                                    short_video(renderer.scene(), batch, &src, index, &info)
                                }
                            })
                    } else {
                        Ok(VideoFrames::new())
                    };
                    let both = video.and_then(|video| {
                        if !has_html {
                            return Ok((video, HtmlFrames::new()));
                        }
                        let from = index * size;
                        let to = (from + batch.len()).min(html_needs.len());
                        let end = (to + crate::html::LOOKAHEAD_FRAMES).min(html_needs.len());
                        let needed: Vec<(String, Ticks)> =
                            html_needs[from..to].iter().flatten().cloned().collect();
                        let ahead: Vec<(String, Ticks)> =
                            html_needs[to..end].iter().flatten().cloned().collect();
                        Ok((video, html.load(&needed, &ahead, cancel)?))
                    });
                    *decode_time += started.elapsed();
                    if let Ok((video, captures)) = &both {
                        decoded_held.add(pictures(video) + captures_held(captures));
                    }
                    let failed = both.is_err();
                    if to_render.send(both).is_err() || failed {
                        return;
                    }
                }
            });

            // Rendering: one batch at a time with every worker.
            let (to_consume, rendered) = mpsc::sync_channel::<Rendered>(0);
            let render_time = &mut render_time;
            scope.spawn(move || {
                for batch in frames.chunks(size) {
                    let Ok(video) = decoded.recv() else {
                        return;
                    };
                    let (video, captures) = match video {
                        Ok(both) => both,
                        Err(e) => {
                            let _ = to_consume.send(Rendered::Failed(e));
                            return;
                        }
                    };
                    let held = pictures(&video) + captures_held(&captures);
                    assets.set_video_frames(video);
                    assets.set_html_frames(captures);
                    let started = Instant::now();
                    let images = workers.render_batch(assets, batch);
                    *render_time += started.elapsed();
                    // The pictures are not needed any more.
                    assets.set_video_frames(VideoFrames::new());
                    assets.set_html_frames(HtmlFrames::new());
                    decoded_held.sub(held);
                    rendered_held.add(images.iter().filter(|i| i.is_ok()).count());
                    if to_consume.send(Rendered::Batch(images)).is_err() {
                        return;
                    }
                }
            });

            // Consuming, on this thread.
            let mut done = 0;
            for batch in frames.chunks(size) {
                if stopped() {
                    return Err(interruption(cancel.map(|c| &**c)));
                }
                let images = match rendered.recv() {
                    Ok(Rendered::Batch(images)) => images,
                    Ok(Rendered::Failed(e)) => return Err(e),
                    // A stage stopped early: cancelled, or a thread panicked.
                    Err(_) => return Err(interruption(cancel.map(|c| &**c))),
                };
                let started = Instant::now();
                for (&f, image) in batch.iter().zip(images) {
                    let image = image.map_err(|e| render_failure(f, e))?;
                    let consumed = on_frame(f, &image);
                    drop(image);
                    rendered_held.sub(1);
                    consumed?;
                }
                stats.consume += started.elapsed();
                done += batch.len();
                on_batch(done);
            }
            Ok(())
            // Leaving the scope drops the receivers, which stops the other
            // stages at their next hand-over, and joins them.
        });
        self.stats.decode += decode_time;
        self.stats.peak_rendered = self.stats.peak_rendered.max(rendered_held.peak());
        self.stats.peak_decoded = self.stats.peak_decoded.max(decoded_held.peak());
        self.stats.render += render_time;
        // Nothing is kept once the run is over.
        self.assets.set_video_frames(VideoFrames::new());
        self.assets.set_html_frames(HtmlFrames::new());
        self.stats.decoder_opens = self.pool.opens;
        self.pool.clear();
        result?;
        // Before the caller finalises anything: the html pages' files must
        // not have changed during the run.
        self.html.finish()
    }
}

/// A count of things held at once and its peak, shared between stages.
#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    peak: AtomicUsize,
}

impl Gauge {
    fn add(&self, n: usize) {
        let now = self.now.fetch_add(n, Ordering::SeqCst) + n;
        self.peak.fetch_max(now, Ordering::SeqCst);
    }

    fn sub(&self, n: usize) {
        self.now.fetch_sub(n, Ordering::SeqCst);
    }

    fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

/// Distinct decoded pictures in `video`.
fn pictures(video: &VideoFrames) -> usize {
    video
        .values()
        .map(|by_time| {
            let mut seen: Vec<*const Image> = by_time.values().map(Arc::as_ptr).collect();
            seen.sort();
            seen.dedup();
            seen.len()
        })
        .sum()
}

/// Html captures in `frames` (each a picture of its own).
fn captures_held(frames: &HtmlFrames) -> usize {
    frames.values().map(BTreeMap::len).sum()
}

/// What the render stage hands on.
enum Rendered {
    Batch(Vec<Result<Image, RenderError>>),
    Failed(Failure),
}

/// The failure for a run that stopped between batches.
fn interruption(cancel: Option<&AtomicBool>) -> Failure {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        Failure::Interrupted
    } else {
        Failure::Internal("a background thread panicked".into())
    }
}

/// Whether any node of `scene` is a video.
fn scene_has_video(scene: &Scene) -> bool {
    let mut stack: Vec<&SNode> = scene.tracks.iter().flat_map(|t| &t.nodes).collect();
    while let Some(node) = stack.pop() {
        if matches!(node.kind, SKind::Video(_)) {
            return true;
        }
        stack.extend(node.sub_nodes());
    }
    false
}

/// The render workers of a pipeline.
struct Workers<'p> {
    renderer: &'p Renderer,
    caches: &'p [Mutex<FrameCache>],
    threads: Option<&'p rayon::ThreadPool>,
}

impl Workers<'_> {
    fn render_batch(&self, assets: &DiskAssets, batch: &[u64]) -> Vec<Result<Image, RenderError>> {
        let renderer = self.renderer;
        let caches = self.caches;
        let render = |f: u64| {
            let i = rayon::current_thread_index().unwrap_or(0) % caches.len();
            let mut cache = caches[i].lock().unwrap_or_else(|e| e.into_inner());
            renderer.render_frame(f, assets, &mut cache)
        };
        match self.threads {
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
        RenderError::MissingGlyph { id, what } => Failure::document_error(
            "missing_glyph",
            "",
            format!("frame {frame}: text \"{id}\" cannot be drawn: {what}"),
            &[
                "Draw the text smaller (its size or the scale of the node and its parents), or with fewer different color glyphs.",
                "Or list a font that draws these characters without color first.",
            ],
        ),
        other => Failure::Environment(format!("frame {frame}: {other}")),
    }
}

// --- video ----------------------------------------------------------------------

/// Why the pool could not provide a batch's frames.
pub enum PoolError {
    Failure(Failure),
    /// The video stream of `src` ended before frame `index`.
    Short {
        src: String,
        index: u64,
        info: VideoInfo,
    },
}

impl From<Failure> for PoolError {
    fn from(f: Failure) -> Self {
        PoolError::Failure(f)
    }
}

/// Decoded video frames for the batches of one run.
///
/// Every source keeps its decoders open between batches and reads forward;
/// a decoder is (re)opened with a seek only when no open decoder is at or a
/// little before (at most [`SEEK_THRESHOLD`] frames) the wanted frame. A
/// decoded frame is stored once per `(src, frame index)`, premultiplied in
/// place, and shared by every time that shows it; it is dropped as soon as a
/// batch no longer needs it. A source the batch does not use is closed, and
/// so is a decoder not positioned at any frame the batch needs.
pub struct VideoPool<'a> {
    loader: &'a FsLoader,
    sources: BTreeMap<String, Source>,
    /// Batch counter, for picking the least recently used decoder.
    clock: u64,
    /// Decoders started so far.
    pub opens: u64,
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
    /// The last frame this decoder produced.
    last: Option<(u64, Last)>,
    used: u64,
}

enum Last {
    /// Read past, not premultiplied.
    Raw(Vec<u8>),
    /// Handed out; `repeat` when it stands in for a frame past the end.
    Ready { image: Arc<Image>, repeat: bool },
}

impl Decoder {
    /// Whether the decoder can give frame `index` without a seek.
    fn positioned_for(&self, index: u64) -> bool {
        let next = self.decoder.next_index();
        matches!(self.last, Some((at, _)) if at == index)
            || (next <= index && index - next <= SEEK_THRESHOLD)
    }
}

impl<'a> VideoPool<'a> {
    pub fn new(loader: &'a FsLoader) -> VideoPool<'a> {
        VideoPool {
            loader,
            sources: BTreeMap::new(),
            clock: 0,
            opens: 0,
        }
    }

    /// Closes every decoder and drops every frame.
    pub fn clear(&mut self) {
        self.sources.clear();
    }

    /// The pictures for `needed` (`(src, source time)` pairs as
    /// `Renderer::required_video_frames` lists them).
    ///
    /// When `stop` is set while a decoder is waited on, the load ends at
    /// once with [`Failure::Interrupted`].
    pub fn load(
        &mut self,
        needed: &[(String, Ticks)],
        stop: Option<&AtomicBool>,
    ) -> Result<VideoFrames, PoolError> {
        static NEVER: AtomicBool = AtomicBool::new(false);
        let stop = stop.unwrap_or(&NEVER);
        self.clock += 1;
        let clock = self.clock;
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
            let tools = self.loader.tools().expect("probing needed the tools");
            let source = self.sources.get_mut(src).expect("inserted above");
            let mut by_index: BTreeMap<u64, Vec<Ticks>> = BTreeMap::new();
            for t in times {
                by_index
                    .entry(source_frame_index(&source.info, t))
                    .or_default()
                    .push(t);
            }
            source.frames.retain(|i, _| by_index.contains_key(i));
            // Decoders positioned at a frame this batch shows stay open
            // (also when that frame is already stored).
            for d in &mut source.decoders {
                if by_index.keys().any(|&i| d.positioned_for(i)) {
                    d.used = clock;
                }
            }
            let missing: Vec<u64> = by_index
                .keys()
                .copied()
                .filter(|i| !source.frames.contains_key(i))
                .collect();
            for (k, &index) in missing.iter().enumerate() {
                let image = source.fetch(
                    tools,
                    index,
                    &missing[k + 1..],
                    clock,
                    &mut self.opens,
                    stop,
                );
                let image = match image {
                    Ok(image) => image,
                    Err(Fetch::Failure(MediaError::Interrupted)) => {
                        return Err(Failure::Interrupted.into())
                    }
                    Err(Fetch::Failure(e)) => return Err(decode_failure(src, e).into()),
                    Err(Fetch::Short) => {
                        return Err(PoolError::Short {
                            src: src.to_string(),
                            index,
                            info: source.info,
                        })
                    }
                };
                source.frames.insert(index, image);
            }
            source.decoders.retain(|d| d.used == clock);
            let mut pictures = BTreeMap::new();
            for (index, times) in &by_index {
                let image = &source.frames[index];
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

enum Fetch {
    Failure(MediaError),
    /// The stream ended before the frame.
    Short,
}

impl Source {
    /// Decodes frame `index` with a decoder at or a little before it, or a
    /// new one. `later` are the frames this batch still needs after this
    /// one: a decoder positioned for one of them is not replaced.
    fn fetch(
        &mut self,
        tools: &Tools,
        index: u64,
        later: &[u64],
        clock: u64,
        opens: &mut u64,
        stop: &AtomicBool,
    ) -> Result<Arc<Image>, Fetch> {
        // A decoder that just produced this frame.
        for d in &mut self.decoders {
            if let Some((at, Last::Ready { image, .. })) = &d.last {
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
                let decoder = VideoDecoder::open(tools, &self.path, &self.info, index)
                    .map_err(Fetch::Failure)?;
                *opens += 1;
                let fresh = Decoder {
                    decoder,
                    last: None,
                    used: clock,
                };
                if self.decoders.len() < MAX_DECODERS_PER_SOURCE {
                    self.decoders.push(fresh);
                    self.decoders.len() - 1
                } else {
                    // Replace the least recently used decoder, preferring
                    // one that no later frame of this batch needs.
                    let needed_later = |d: &Decoder| later.iter().any(|&i| d.positioned_for(i));
                    let (i, _) = self
                        .decoders
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, d)| (needed_later(d), d.used))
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
            match d.decoder.read_or_stop(stop).map_err(Fetch::Failure)? {
                Some(buf) if at == index => {
                    found = Some(buf);
                    break;
                }
                Some(buf) => d.last = Some((at, Last::Raw(buf))),
                None => break,
            }
        }
        let (width, height) = (self.info.width, self.info.height);
        let picture = |mut rgba: Vec<u8>| {
            premultiply(&mut rgba);
            Arc::new(Image {
                width,
                height,
                rgba,
            })
        };
        let (image, repeat) = match found {
            Some(rgba) => (picture(rgba), false),
            // The stream ended exactly at this frame (its stated length
            // rounds up by one frame): show the last real frame once more.
            // A repeated frame is never repeated again.
            None if d.decoder.next_index() == index => match d.last.take() {
                Some((last, Last::Raw(rgba))) if last + 1 == index => (picture(rgba), true),
                Some((
                    last,
                    Last::Ready {
                        image,
                        repeat: false,
                    },
                )) if last + 1 == index => (image, true),
                _ => return Err(Fetch::Short),
            },
            None => return Err(Fetch::Short),
        };
        d.last = Some((
            index,
            Last::Ready {
                image: image.clone(),
                repeat,
            },
        ));
        Ok(image)
    }
}

fn decode_failure(src: &str, e: MediaError) -> Failure {
    Failure::Environment(format!("video \"{src}\": {e}"))
}

/// `video_too_short` for the clip that shows frame `index` of `src` during
/// `batch`.
fn short_video(scene: &Scene, batch: &[u64], src: &str, index: u64, info: &VideoInfo) -> Failure {
    let fps = scene.canvas.fps;
    let mut stack: Vec<&SNode> = scene.tracks.iter().flat_map(|t| &t.nodes).collect();
    let mut culprit: Option<(&SNode, u64)> = None;
    while let Some(node) = stack.pop() {
        stack.extend(node.sub_nodes());
        match &node.kind {
            SKind::Video(v) if v.src == src => {
                let hit = batch.iter().copied().find(|&f| {
                    let t = frame_time(fps, f);
                    node.start <= t
                        && t < node.end
                        && source_frame_index(info, video_source_time(v, node.start, t)) == index
                });
                if let Some(f) = hit {
                    if culprit.is_none_or(|(_, g)| f < g) {
                        culprit = Some((node, f));
                    }
                }
            }
            _ => {}
        }
    }
    let next = ["Shorten the clip, lower `speed`, or trim less from the start."];
    let length = format!("{:.3} s", info.duration);
    match culprit {
        Some((node, frame)) => Failure::Document(fastframes_doc::Report {
            diagnostics: vec![error_diag(
                "video_too_short",
                &node.pointer,
                format!(
                    "frame {frame}: \"{}\" shows frame {index} of \"{src}\", but its video stream ends before it ({length})",
                    node.id
                ),
                &next,
                Some(Target {
                    kind: "node".to_string(),
                    id: node.id.clone(),
                }),
            )],
            skipped: Vec::new(),
        }),
        None => Failure::document_error(
            "video_too_short",
            "",
            format!("the video stream of \"{src}\" ends before its frame {index} ({length})"),
            &next,
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A stand-in for ffmpeg that writes three 1x1 RGBA frames, whatever it
    /// is asked.
    fn three_frame_tools(dir: &std::path::Path) -> Tools {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-ffmpeg");
        std::fs::write(&path, "#!/bin/sh\nprintf 'AAA\\377BBB\\377CCC\\377'\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Tools {
            ffmpeg: path.clone(),
            ffprobe: path,
        }
    }

    #[test]
    fn a_stream_one_frame_short_repeats_its_last_frame_once() {
        let dir = std::env::temp_dir().join(format!("fastframes-pool-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tools = three_frame_tools(&dir);
        let mut source = Source {
            path: dir.join("x.mp4"),
            info: VideoInfo {
                width: 1,
                height: 1,
                fps_num: 30,
                fps_den: 1,
                duration: 0.1,
                indexed: false,
            },
            decoders: Vec::new(),
            frames: BTreeMap::new(),
        };
        let mut opens = 0;
        let never = AtomicBool::new(false);
        let mut fetch = |i: u64| source.fetch(&tools, i, &[], 1, &mut opens, &never);
        let rgba = |r: Result<Arc<Image>, Fetch>| match r {
            Ok(image) => image.rgba.clone(),
            Err(_) => panic!("expected a frame"),
        };
        assert_eq!(rgba(fetch(0)), b"AAA\xff");
        assert_eq!(rgba(fetch(2)), b"CCC\xff");
        // Frame 3 does not exist: the last frame stands in once...
        assert_eq!(rgba(fetch(3)), b"CCC\xff");
        // ... but never twice.
        assert!(matches!(fetch(4), Err(Fetch::Short)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
