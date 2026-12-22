//! `html` layers: captured pages for the render pipeline and the `check`
//! stage that probes them.
//!
//! [`HtmlPool`] hands the pipeline the captures a batch of frames draws, from
//! memory, the on-disk frame cache or Chrome (see its documentation for how
//! tabs are shared between nodes). Captures depend only on the page and the
//! local time, so the result never depends on the number of workers or tabs.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use fastframes_doc::{Category, Diagnostic, HtmlSeek, Report, Severity, Skipped, Target, Ticks};
use fastframes_render::{HtmlNodeInfo, Image, Renderer};
use fastframes_web::{
    decode_png_premultiplied, extra_args_from_env, file_state, find_chrome, Browser, CacheKey,
    ChromeConfig, ChromeIdentity, HtmlCache, NetworkPolicy, Page, PageEvent, PageProbe, PageSpec,
    ProjectServer, SeekMode, Timeouts, VideoFrames, VideoMode, WebError,
};

use crate::html_video::MediaFrames;
use crate::load::{sha256_hex, FsLoader, Loaded};
use crate::output::Failure;

/// Captured pages: node id -> local time -> picture.
pub type HtmlFrames = BTreeMap<String, BTreeMap<Ticks, Arc<Image>>>;

/// How html layers are rendered.
#[derive(Clone, Debug)]
pub struct HtmlOptions {
    /// `--chrome-path`; otherwise Chrome is searched for.
    pub chrome_path: Option<PathBuf>,
    /// `--allow-network`.
    pub allow_network: bool,
    /// `--map-url URL=FILE` entries.
    pub map_url: BTreeMap<String, PathBuf>,
    /// Open tabs at most, over all html nodes (1..=16).
    pub pages: usize,
    /// Browser processes the tabs are split over (1..=4; never more than
    /// `pages`).
    pub browsers: usize,
    /// Read and write the frame cache under `.fastframes/`.
    pub cache: bool,
}

impl Default for HtmlOptions {
    fn default() -> Self {
        HtmlOptions {
            chrome_path: None,
            allow_network: false,
            map_url: BTreeMap::new(),
            pages: 1,
            browsers: 1,
            cache: true,
        }
    }
}

impl HtmlOptions {
    /// The options given on the command line.
    pub fn from_args(
        args: &crate::args::HtmlArgs,
        pages: usize,
        cache: bool,
    ) -> Result<HtmlOptions, Failure> {
        let mut map_url = BTreeMap::new();
        for spec in &args.map_url {
            let (url, file) = parse_map_url(spec)?;
            map_url.insert(url, file);
        }
        Ok(HtmlOptions {
            chrome_path: args.chrome_path.clone(),
            allow_network: args.allow_network,
            map_url,
            pages: pages.clamp(1, MAX_PAGES),
            browsers: 1,
            cache,
        })
    }
}

/// The most tabs `--html-pages` allows.
pub const MAX_PAGES: usize = 16;

/// The most browser processes `--html-browsers` allows.
pub const MAX_BROWSERS: usize = 4;

/// The tabs `hash` uses when `--html-pages` is not given: one per worker, at
/// most 4 (`render` has its own default).
pub fn default_pages(workers: usize) -> usize {
    workers.clamp(1, 4)
}

/// Parses one `--map-url URL=FILE` value. The split is at the last `=`, so
/// URLs with query strings work; the file must exist (it is resolved against
/// the current directory).
pub fn parse_map_url(spec: &str) -> Result<(String, PathBuf), Failure> {
    let (url, file) = spec
        .rsplit_once('=')
        .filter(|(u, f)| !u.is_empty() && !f.is_empty())
        .ok_or_else(|| {
            Failure::Usage(format!(
                "--map-url \"{spec}\" must be URL=FILE, e.g. https://cdn.example/lib.js=vendor/lib.js"
            ))
        })?;
    let lower = url.to_ascii_lowercase();
    if !["http://", "https://"].iter().any(|s| lower.starts_with(s)) {
        return Err(Failure::Usage(format!(
            "--map-url \"{spec}\": the URL must start with http:// or https://"
        )));
    }
    let path = std::fs::canonicalize(file)
        .ok()
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            Failure::Environment(format!(
                "--map-url {url}: the file {file} does not exist or is not a file"
            ))
        })?;
    Ok((url.to_string(), path))
}

fn seek_mode(seek: HtmlSeek) -> SeekMode {
    match seek {
        HtmlSeek::Auto => SeekMode::Auto,
        HtmlSeek::Timelines => SeekMode::Timelines,
        HtmlSeek::Animations => SeekMode::Animations,
        HtmlSeek::Function => SeekMode::Function,
    }
}

fn node_target(id: &str) -> Option<Target> {
    Some(Target {
        kind: "node".to_string(),
        id: id.to_string(),
    })
}

/// A diagnostic about html node `node`.
fn diag(
    node: &HtmlNodeInfo,
    code: &str,
    severity: Severity,
    message: String,
    next: &[&str],
) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity,
        category: Category::Structure,
        path: node.pointer.clone(),
        target: node_target(&node.id),
        message,
        next: next.iter().map(|s| s.to_string()).collect(),
        fix: None,
        at: None,
    }
}

const NEXT_NETWORK: &str = "Pass --allow-network to let the page use the network, or --map-url <URL>=<FILE> to answer that URL from a local file.";
const NEXT_OUTSIDE: &str = "Put every file the page loads below the document's directory and refer to it with a relative URL (no `..`, no file:// URLs).";
const NEXT_MISSING: &str = "Add the file to the project, or fix the path the page uses for it.";
const NEXT_VIDEO: &str = "Install FFmpeg, and give the video a file of the project (or a --map-url file) that FFmpeg can read, so its pictures follow FFmpeg's decoding like a video layer's.";
const NEXT_SCRIPT: &str = "Fix the error in the page's script; it is captured as it is.";

/// The diagnostic a page event stands for, if any.
fn event_diag(node: &HtmlNodeInfo, e: &PageEvent) -> Option<Diagnostic> {
    Some(match e {
        PageEvent::NetworkBlocked(url) => diag(
            node,
            "html_network_blocked",
            Severity::Warning,
            format!("the page of html node \"{}\" tried to load {url}, which was blocked", node.id),
            &[NEXT_NETWORK],
        ),
        PageEvent::OutsideProject(url) => diag(
            node,
            "html_path_outside_project",
            Severity::Error,
            format!(
                "the page of html node \"{}\" requested {url}, which is outside the document's directory",
                node.id
            ),
            &[NEXT_OUTSIDE],
        ),
        PageEvent::FileMissing(path, page) => diag(
            node,
            "html_file_missing",
            Severity::Warning,
            format!(
                "the page of html node \"{}\" ({page}) asked for {path}, which is not in the project",
                node.id
            ),
            &[NEXT_MISSING],
        ),
        PageEvent::ScriptError(m) => diag(
            node,
            "html_script_error",
            Severity::Warning,
            format!("the page of html node \"{}\" threw: {m}", node.id),
            &[NEXT_SCRIPT],
        ),
        PageEvent::Unsupported(api) => diag(
            node,
            "html_script_error",
            Severity::Warning,
            format!(
                "the page of html node \"{}\" used {api}, which html layers refuse (it cannot follow the frame time)",
                node.id
            ),
            &["Do the work in the page or in a dedicated Worker instead."],
        ),
        PageEvent::VideoSought(element, reason) => diag(
            node,
            "html_video_sought",
            Severity::Warning,
            format!(
                "the page of html node \"{}\" shows {element} with Chrome's own decoding, sought for every frame, because {reason}",
                node.id
            ),
            &[NEXT_VIDEO],
        ),
        PageEvent::NetworkUsed(_)
        | PageEvent::Mapped(_)
        | PageEvent::Console(_) => return None,
    })
}

/// The diagnostic for a page that failed to load or seek, or `None` when the
/// failure is the browser's (Chrome missing, crashed or not answering).
fn web_diag(node: &HtmlNodeInfo, e: &WebError, timeouts: &Timeouts) -> Option<Diagnostic> {
    let scale = "FASTFRAMES_HTML_TIMEOUT_SCALE multiplies the page load and frame limits (start and close limits are only ever lengthened).";
    Some(match e {
        WebError::LoadTimeout => diag(
            node,
            "html_load_timeout",
            Severity::Error,
            format!(
                "the page of html node \"{}\" ({}) was not ready within {:.1} s",
                node.id,
                node.src,
                timeouts.load.as_secs_f64()
            ),
            &[
                "Make the page finish loading, and resolve `window.__ff.ready` if it sets one, sooner.",
                scale,
            ],
        ),
        WebError::Timeout { what: "frame", .. } => diag(
            node,
            "html_frame_timeout",
            Severity::Error,
            format!(
                "seeking and capturing a frame of html node \"{}\" ({}) took longer than {:.1} s",
                node.id,
                node.src,
                timeouts.frame.as_secs_f64()
            ),
            &[
                "Make `window.__ff.seek` (and the seeks of media with `data-start`) settle quickly.",
                scale,
            ],
        ),
        WebError::Navigated(url) => diag(
            node,
            "html_page_navigated",
            Severity::Error,
            format!(
                "the page of html node \"{}\" ({}) navigated away to {url}; html layers capture one page",
                node.id, node.src
            ),
            &["Remove what navigates the page: a `location` change, a link or form it follows, or a download link to another host (Chrome opens those as pages)."],
        ),
        WebError::SeekFailed(m) => diag(
            node,
            "html_seek_failed",
            Severity::Error,
            format!("seeking the page of html node \"{}\" failed: {m}", node.id),
            &["Fix the error in the page's `window.__ff.seek` or `window.__ff.ready`."],
        ),
        _ => return None,
    })
}

/// A browser-side failure (exit 3).
fn environment(node: Option<&HtmlNodeInfo>, e: &WebError) -> Failure {
    match node {
        Some(n) => Failure::Environment(format!("html node \"{}\": {e}", n.id)),
        None => Failure::Environment(e.to_string()),
    }
}

/// `e` as the failure of a run: document problems exit 2, the rest 3.
fn failure(node: &HtmlNodeInfo, e: &WebError, timeouts: &Timeouts) -> Failure {
    if let WebError::Cancelled = e {
        return Failure::Interrupted;
    }
    match web_diag(node, e, timeouts) {
        Some(d) => Failure::Document(Report {
            diagnostics: vec![d],
            skipped: Vec::new(),
        }),
        None => environment(Some(node), e),
    }
}

/// The browser to use: its path and identity (for the cache key).
struct Chrome {
    path: PathBuf,
    identity: ChromeIdentity,
}

fn locate_chrome(explicit: Option<&std::path::Path>) -> Result<Chrome, WebError> {
    if cfg!(windows) {
        return Err(WebError::Unsupported(
            "html layers are not supported on Windows in this version".into(),
        ));
    }
    let env = std::env::var_os("FASTFRAMES_CHROME");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path_var = std::env::var_os("PATH");
    let path = find_chrome(
        explicit,
        env.as_deref(),
        home.as_deref(),
        path_var.as_deref(),
    )?;
    let mut identity = ChromeIdentity::of(&path)?;
    identity.args = extra_args_from_env();
    Ok(Chrome { path, identity })
}

/// The page spec of `node`.
fn page_spec(node: &HtmlNodeInfo, network: &NetworkPolicy, video: &VideoMode) -> PageSpec {
    PageSpec {
        entry: node.src.clone(),
        viewport: node.viewport,
        transparent: node.transparent,
        vars: node.vars.clone(),
        seek: seek_mode(node.seek),
        network: network.clone(),
        video: video.clone(),
    }
}

/// How this run's html pages show their videos: decoded by FFmpeg when it
/// is there (see [`crate::html_video`]), else with Chrome's own seeks and a
/// warning for each video. Also what the cache key records about it: the
/// path, size and modification time of the `ffmpeg` and `ffprobe` programs,
/// or that there were none.
fn video_source(loader: &FsLoader) -> (VideoMode, Option<Arc<MediaFrames>>, String) {
    let identity = |p: &std::path::Path| {
        let (len, mtime_ns) = match std::fs::metadata(p) {
            Ok(m) => (
                m.len(),
                m.modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos()),
            ),
            Err(_) => (0, 0),
        };
        format!("{}:{len}:{mtime_ns}", p.display())
    };
    match loader.tools() {
        Some(tools) => (
            VideoMode::Decoded,
            Some(Arc::new(MediaFrames::new(tools.clone()))),
            format!(
                "ffmpeg:{} ffprobe:{}",
                identity(&tools.ffmpeg),
                identity(&tools.ffprobe)
            ),
        ),
        None => (
            VideoMode::Unavailable("FFmpeg was not found".to_string()),
            None,
            "chrome".to_string(),
        ),
    }
}

/// Starts the browser and the project server.
fn start(
    chrome: &Chrome,
    loader: &FsLoader,
    opts: &HtmlOptions,
    timeouts: Timeouts,
) -> Result<(Browser, ProjectServer), Failure> {
    let server = ProjectServer::start(loader.root()).map_err(|e| {
        Failure::Environment(format!(
            "cannot serve {} for html layers: {e}",
            loader.root().display()
        ))
    })?;
    let browser = launch_browser(chrome, opts, &server, timeouts)?;
    Ok((browser, server))
}

/// Starts one browser process for `server`'s pages. Every process gets the
/// same flags and limits, and a profile of its own.
fn launch_browser(
    chrome: &Chrome,
    opts: &HtmlOptions,
    server: &ProjectServer,
    timeouts: Timeouts,
) -> Result<Browser, Failure> {
    Browser::launch(&ChromeConfig {
        path: chrome.path.clone(),
        extra_args: chrome.identity.args.clone(),
        allow_network: opts.allow_network,
        proxy: Some(server.address()),
        timeouts,
    })
    .map_err(|e| environment(None, &e))
}

/// Frames after the current batch whose captures are taken while a node's
/// page is open anyway, so that with more html nodes than tabs a page is
/// not reloaded for every batch. See [`HtmlPool::load`].
pub const LOOKAHEAD_FRAMES: usize = 64;

/// A capture: local time, PNG, and the decoded picture (for frames of the
/// current batch; frames ahead stay PNG).
type Shot = (Ticks, Vec<u8>, Option<Arc<Image>>);

/// A lookup of one capture and what it found.
type Lookup = ((String, Ticks), Option<Arc<Image>>);

/// Captures taken ahead and kept in memory (as PNG) at most, in bytes.
const AHEAD_BUDGET: usize = 256 << 20;

/// One html node of the run.
struct Node {
    info: HtmlNodeInfo,
    key: CacheKey,
    /// `None` with `--no-cache`, when the cache cannot be opened and once
    /// the page used the network.
    cache: Option<HtmlCache>,
    /// False once storing in the cache failed (it is still read).
    writable: bool,
    /// What the node's pages reported this run that is replayed with
    /// cached frames (see [`note_of`]).
    notes: Vec<Value>,
    /// The notes stored with the cached frames were reported already.
    replayed: bool,
    /// A page of the node was loaded this run.
    loaded: bool,
    /// A page of the node used the network this run.
    network: bool,
    /// The file lists of the cache generations this run stored frames in.
    created: Vec<Files>,
}

/// Served path to contents (SHA-256 hex, [`fastframes_web::ABSENT`] or
/// [`fastframes_web::UNREADABLE`]).
type Files = BTreeMap<String, String>;

/// The one version of every page file a run uses: path to (contents, the
/// node that first saw it).
#[derive(Default)]
struct Snapshot(BTreeMap<String, (String, String)>);

impl Snapshot {
    /// Adds `files` seen by node `id`; `Err((path, other node))` when a path
    /// was seen with other contents before.
    fn note(&mut self, id: &str, files: &Files) -> Result<(), (String, String)> {
        for (path, hash) in files {
            match self.0.get(path) {
                Some((h, other)) if h != hash => return Err((path.clone(), other.clone())),
                Some(_) => {}
                None => {
                    self.0.insert(path.clone(), (hash.clone(), id.to_string()));
                }
            }
        }
        Ok(())
    }

    fn iter(&self) -> impl Iterator<Item = (&String, &(String, String))> {
        self.0.iter()
    }
}

/// An open tab and the node it shows.
struct Tab {
    id: String,
    page: Page,
    /// The tab's own scope of the project server: what its page was served
    /// (the frames it captures are stored with exactly that) and which of
    /// its requests were refused.
    scope: ProjectServer,
    /// Violations of `scope` already reported.
    violations_seen: usize,
    /// Missing files of `scope` already reported.
    missing_seen: usize,
    /// Requests for other hosts refused by `scope` already reported.
    proxied_seen: usize,
    /// Load counter at last use, for closing the least recently used tab.
    used: u64,
    /// The browser process (index into the pool's browsers) it is in.
    browser: usize,
}

/// The stored form of a page event that is replayed as a warning when the
/// frames are taken from the cache.
fn note_of(e: &PageEvent) -> Option<Value> {
    let (kind, text) = match e {
        PageEvent::NetworkBlocked(u) => ("network_blocked", u),
        PageEvent::ScriptError(m) => ("script_error", m),
        PageEvent::Unsupported(a) => ("unsupported", a),
        PageEvent::FileMissing(path, page) => {
            return Some(serde_json::json!({ "kind": "file_missing", "text": path, "page": page }))
        }
        PageEvent::VideoSought(element, reason) => {
            return Some(
                serde_json::json!({ "kind": "video_sought", "text": element, "reason": reason }),
            )
        }
        _ => return None,
    };
    Some(serde_json::json!({ "kind": kind, "text": text }))
}

/// The event a stored note stands for.
fn event_of(note: &Value) -> Option<PageEvent> {
    let text = note.get("text")?.as_str()?.to_string();
    Some(match note.get("kind")?.as_str()? {
        "network_blocked" => PageEvent::NetworkBlocked(text),
        "script_error" => PageEvent::ScriptError(text),
        "unsupported" => PageEvent::Unsupported(text),
        "file_missing" => PageEvent::FileMissing(text, note.get("page")?.as_str()?.to_string()),
        "video_sought" => PageEvent::VideoSought(text, note.get("reason")?.as_str()?.to_string()),
        _ => return None,
    })
}

/// The html captures of one run.
///
/// Captures come from memory (taken ahead, see below), the on-disk cache, or
/// Chrome. Chrome is started on the first capture that is in neither, and
/// the document directory is served by one loopback server, with one scope
/// per tab so that served files and refused requests are told apart. The
/// frames a tab captured are stored in the cache with exactly the files that
/// tab was served (see [`HtmlCache::generation`]); a tab that was served a
/// file whose contents changed while it was open stores nothing.
///
/// At most [`HtmlOptions::pages`] tabs are open. The nodes with missing
/// captures in a batch share them: each gets `max(1, pages / nodes)` tabs
/// (open tabs of the node are reused first), as many nodes as fit are
/// captured at the same time, and the rest wait for the next round. To make
/// room, the tabs of nodes that need nothing more in this batch are closed
/// first, least recently used first. While a node's page is open its
/// captures for the next [`LOOKAHEAD_FRAMES`] frames are taken too and kept
/// (in the cache, and in memory up to 256 MiB), so a page shared by turns is
/// loaded about once per `LOOKAHEAD_FRAMES + batch` frames. A node's frames
/// are split round-robin over its tabs. Captures depend only on the page and
/// the local time, so none of this changes the pixels.
pub struct HtmlPool<'a> {
    loader: &'a FsLoader,
    opts: HtmlOptions,
    timeouts: Timeouts,
    network: NetworkPolicy,
    nodes: BTreeMap<String, Node>,
    chrome: Option<Chrome>,
    /// Captures taken ahead: node -> local time -> PNG.
    ahead: BTreeMap<String, BTreeMap<Ticks, Vec<u8>>>,
    ahead_bytes: usize,
    /// Field order matters on drop: tabs close before the browsers, the
    /// browsers before the server.
    tabs: Vec<Tab>,
    /// One browser process, or `--html-browsers` of them; empty until the
    /// first page is needed.
    browsers: Vec<Browser>,
    server: Option<ProjectServer>,
    clock: u64,
    /// Every page file this run's frames came from (see [`Snapshot`]).
    snapshot: Snapshot,
    launches: u32,
    page_loads: u64,
    warnings: Vec<Diagnostic>,
    /// Where `<video>` pictures come from, and the decoder of this run's
    /// clips (shared by every tab).
    video: VideoMode,
    frames: Option<Arc<MediaFrames>>,
}

impl<'a> HtmlPool<'a> {
    /// Prepares the html nodes of `renderer`. When there are any, Chrome
    /// must be found (exit 3 otherwise) and every `--map-url` file hashed;
    /// with the cache on, each node's cache directory is opened (frames
    /// whose files changed are dropped). When the cache directory cannot be
    /// created at all the run fails (exit 3); a cache that exists but
    /// cannot be used is turned off with an `html_cache_disabled` warning.
    /// Chrome itself is not started here.
    pub fn new(
        renderer: &'a Renderer,
        loader: &'a FsLoader,
        opts: HtmlOptions,
    ) -> Result<Self, Failure> {
        let mut pool = HtmlPool {
            loader,
            network: NetworkPolicy {
                allow: opts.allow_network,
                map: opts.map_url.clone(),
            },
            opts,
            timeouts: Timeouts::from_env(),
            nodes: BTreeMap::new(),
            chrome: None,
            ahead: BTreeMap::new(),
            ahead_bytes: 0,
            tabs: Vec::new(),
            browsers: Vec::new(),
            server: None,
            clock: 0,
            snapshot: Snapshot::default(),
            launches: 0,
            page_loads: 0,
            warnings: Vec::new(),
            video: VideoMode::Element,
            frames: None,
        };
        pool.opts.pages = pool.opts.pages.clamp(1, MAX_PAGES);
        let infos = renderer.html_nodes();
        if infos.is_empty() {
            return Ok(pool);
        }
        let chrome =
            locate_chrome(pool.opts.chrome_path.as_deref()).map_err(|e| environment(None, &e))?;
        let (video, frames, video_key) = video_source(loader);
        pool.video = video;
        pool.frames = frames;
        let mut map_url = Vec::new();
        for (url, file) in &pool.opts.map_url {
            let bytes = std::fs::read(file).map_err(|e| {
                Failure::Environment(format!(
                    "cannot read --map-url file {}: {e}",
                    file.display()
                ))
            })?;
            map_url.push((url.clone(), sha256_hex(&bytes)));
        }
        for info in infos {
            let entry = loader.resolve(&info.src).map_err(Failure::Environment)?;
            let bytes = std::fs::read(&entry).map_err(|e| {
                Failure::Environment(format!("cannot read {}: {e}", entry.display()))
            })?;
            let key = CacheKey {
                src: info.src.clone(),
                entry_sha256: sha256_hex(&bytes),
                vars: info.vars.clone(),
                viewport: info.viewport,
                transparent: info.transparent,
                seek: seek_mode(info.seek),
                chrome: chrome.identity.clone(),
                allow_network: pool.opts.allow_network,
                map_url: map_url.clone(),
                video: video_key.clone(),
            };
            let mut trouble = None;
            let cache = if pool.opts.cache {
                match HtmlCache::open(loader.root(), &key, None) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        // A cache directory that is a symbolic link is not
                        // used (it could lead out of the project): the run
                        // goes on without it, with a warning. One that
                        // cannot be created stops the run.
                        let base = loader.root().join(".fastframes/cache/html");
                        let real_dir = std::fs::symlink_metadata(&base).is_ok_and(|m| m.is_dir());
                        if e.kind() != std::io::ErrorKind::Unsupported && !real_dir {
                            return Err(cache_failure(loader, &e));
                        }
                        trouble = Some(e);
                        None
                    }
                }
            } else {
                None
            };
            let id = info.id.clone();
            pool.nodes.insert(
                id.clone(),
                Node {
                    info,
                    key,
                    cache,
                    writable: true,
                    notes: Vec::new(),
                    replayed: false,
                    loaded: false,
                    network: false,
                    created: Vec::new(),
                },
            );
            if let Some(e) = trouble {
                pool.cache_trouble(&id, &e);
            }
        }
        pool.chrome = Some(chrome);
        Ok(pool)
    }

    /// Browsers started so far (0 or 1).
    pub fn launches(&self) -> u32 {
        self.launches
    }

    /// Pages (tabs) loaded so far.
    pub fn page_loads(&self) -> u64 {
        self.page_loads
    }

    /// Decoders started for the videos of html pages, and the most bytes
    /// of decoded pictures one clip held.
    pub fn video_stats(&self) -> crate::html_video::DecodeStats {
        self.frames.as_ref().map(|f| f.stats()).unwrap_or_default()
    }

    /// Warnings collected from the pages so far (network refusals, script
    /// errors, cache problems), each once.
    pub fn take_warnings(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.warnings)
    }

    fn warn(&mut self, d: Diagnostic) {
        if !self.warnings.contains(&d) {
            self.warnings.push(d);
        }
    }

    /// The captures for `needed` (`(node id, local time)` pairs): taken
    /// ahead earlier, from the cache, or captured now. `ahead` lists what
    /// the next frames will need; it is captured too while a page is open
    /// (see the type's documentation). `cancel` is checked between captures
    /// and while waiting for a page; when it is set the result is
    /// [`Failure::Interrupted`].
    pub fn load(
        &mut self,
        needed: &[(String, Ticks)],
        ahead: &[(String, Ticks)],
        cancel: Option<&'static Arc<AtomicBool>>,
    ) -> Result<HtmlFrames, Failure> {
        use rayon::prelude::*;
        let stopped = || cancel.is_some_and(|c| c.load(Ordering::SeqCst));
        // Every wanted capture once, in order.
        let mut wanted: BTreeSet<(String, Ticks)> = BTreeSet::new();
        for (id, t) in needed {
            if self.nodes.contains_key(id) {
                wanted.insert((id.clone(), *t));
            }
        }
        // Taken ahead: decoded below with the cache hits.
        let mut found: Vec<(String, Ticks, Vec<u8>)> = Vec::new();
        for (id, t) in &wanted {
            if let Some(png) = self.ahead.get_mut(id).and_then(|m| m.remove(t)) {
                self.ahead_bytes -= png.len();
                found.push((id.clone(), *t, png));
            }
        }
        let from_memory: BTreeSet<(String, Ticks)> =
            found.iter().map(|(id, t, _)| (id.clone(), *t)).collect();
        // Decoding is the costly part of a hit: in parallel, each file once.
        let nodes = &self.nodes;
        type Hit = (Lookup, Option<Arc<Files>>);
        let decoded: Vec<Hit> = wanted
            .par_iter()
            .filter(|w| !from_memory.contains(*w))
            .map(|(id, t)| {
                let got = nodes[id]
                    .cache
                    .as_ref()
                    .and_then(|c| c.get_decoded_with_files(t.0));
                match got {
                    Some(((width, height, rgba), files)) => {
                        let img = Arc::new(Image {
                            width,
                            height,
                            rgba,
                        });
                        (((id.clone(), *t), Some(img)), Some(files))
                    }
                    None => (((id.clone(), *t), None), None),
                }
            })
            .collect();
        // Every generation read from joins the run's snapshot of the files.
        let mut read: Vec<(String, Arc<Files>)> = Vec::new();
        for (((id, _), _), files) in &decoded {
            if let Some(f) = files {
                if !read.iter().any(|(i, g)| i == id && Arc::ptr_eq(g, f)) {
                    read.push((id.clone(), Arc::clone(f)));
                }
            }
        }
        for (id, files) in read {
            self.note_files(&id, &files)?;
        }
        let decoded: Vec<Lookup> = decoded.into_iter().map(|(l, _)| l).collect();
        let remembered: Vec<Lookup> = found
            .into_par_iter()
            .map(|(id, t, png)| ((id, t), decode(&png).ok()))
            .collect();
        let hit: BTreeSet<String> = decoded
            .iter()
            .filter(|(_, img)| img.is_some())
            .map(|((id, _), _)| id.clone())
            .collect();
        for id in hit {
            self.replay_notes(&id);
        }
        let mut frames = HtmlFrames::new();
        let mut misses: BTreeMap<String, BTreeSet<Ticks>> = BTreeMap::new();
        for ((id, t), img) in decoded.into_iter().chain(remembered) {
            match img {
                Some(img) => {
                    frames.entry(id).or_default().insert(t, img);
                }
                None => {
                    misses.entry(id).or_default().insert(t);
                }
            }
        }
        if misses.is_empty() {
            return Ok(frames);
        }
        if stopped() {
            return Err(Failure::Interrupted);
        }
        // What the next frames need of the same nodes, unless it is at hand.
        let mut extra: BTreeMap<String, BTreeSet<Ticks>> = BTreeMap::new();
        for (id, t) in ahead {
            let Some(batch) = misses.get(id) else {
                continue;
            };
            if batch.contains(t)
                || self.ahead.get(id).is_some_and(|m| m.contains_key(t))
                || self.nodes[id]
                    .cache
                    .as_ref()
                    .is_some_and(|c| c.contains(t.0))
            {
                continue;
            }
            extra.entry(id.clone()).or_default().insert(*t);
        }
        // Rounds of nodes that fit in the tabs, nodes with open tabs first.
        let mut pending: Vec<String> = misses.keys().cloned().collect();
        // One share for the whole batch, so a node's tab count (and page
        // loads) does not depend on the round it lands in.
        let quota = (self.opts.pages / pending.len()).max(1);
        while !pending.is_empty() {
            if stopped() {
                return Err(Failure::Interrupted);
            }
            pending.sort_by_key(|id| (!self.tabs.iter().any(|t| &t.id == id), id.clone()));
            let mut round: Vec<(String, usize)> = Vec::new();
            let mut used = 0;
            for id in &pending {
                let want = (misses[id].len() + extra.get(id).map_or(0, BTreeSet::len))
                    .min(quota)
                    .max(1);
                if used + want > self.opts.pages && !round.is_empty() {
                    break;
                }
                used += want;
                round.push((id.clone(), want));
            }
            pending.retain(|id| !round.iter().any(|(r, _)| r == id));
            let captured = self.capture_round(&round, &misses, &extra, &pending, cancel)?;
            for (id, shots) in captured {
                for (t, png, img) in shots {
                    match img {
                        Some(img) => {
                            frames.entry(id.clone()).or_default().insert(t, img);
                        }
                        None => {
                            if self.ahead_bytes + png.len() <= AHEAD_BUDGET {
                                self.ahead_bytes += png.len();
                                self.ahead.entry(id.clone()).or_default().insert(t, png);
                            }
                        }
                    }
                }
            }
        }
        Ok(frames)
    }

    /// Reports, once per node, what its pages reported when the cached
    /// frames were captured, so a run from the cache warns as a run
    /// without it does.
    fn replay_notes(&mut self, id: &str) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        if node.replayed {
            return;
        }
        node.replayed = true;
        let Some(cache) = &node.cache else {
            return;
        };
        let info = node.info.clone();
        for note in cache.notes() {
            if let Some(d) = event_of(&note).and_then(|e| event_diag(&info, &e)) {
                self.warn(d);
            }
        }
    }

    /// After a run that captured everything it was asked for: a node whose
    /// pages were loaded and did not use the network loses the mark of a
    /// page that used it (see [`HtmlCache::mark_network_used`]), so its
    /// frames are cached again from the next run on.
    ///
    /// First every file of the run's snapshot is hashed again: one that
    /// changed since its frames were captured (or read from the cache) is
    /// the error `html_files_changed_during_render`, so a run never
    /// reflects one version of a file in some frames and another in others,
    /// nor ends with frames of files that are no longer there.
    pub fn finish(&mut self) -> Result<(), Failure> {
        let root = self.loader.root().to_path_buf();
        let changed = self
            .snapshot
            .iter()
            .find(|(path, (hash, _))| file_state(&root.join(path.as_str())) != *hash)
            .map(|(path, (_, id))| (path.clone(), id.clone()));
        if let Some((path, id)) = changed {
            return Err(self.files_changed(&path, &[id]));
        }
        // The `--map-url` files: pages that were loaded in this run may have
        // been answered from them at any time (cached frames are keyed by
        // the contents read when the run started).
        let loaded: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, n)| n.loaded)
            .map(|(id, _)| id.clone())
            .collect();
        if let Some(first) = loaded.first() {
            let at_start = self.nodes[first].key.map_url.clone();
            let changed = self
                .opts
                .map_url
                .iter()
                .zip(&at_start)
                .find(|((_, file), (_, hash))| {
                    std::fs::read(file).map(|b| sha256_hex(&b)).ok().as_ref() != Some(hash)
                })
                .map(|((_, file), _)| file.display().to_string());
            if let Some(file) = changed {
                return Err(self.files_changed(&file, &loaded));
            }
        }
        for node in self.nodes.values() {
            if let (Some(cache), true, false) = (&node.cache, node.loaded, node.network) {
                if node.writable && cache.network_used() {
                    let _ = cache.clear_network_used();
                }
            }
        }
        Ok(())
    }

    /// Adds what node `id` was captured from (served path to contents) to
    /// the run's snapshot; a path seen with other contents before (by any
    /// node, in a cached generation or a tab) is the error
    /// `html_files_changed_during_render`. A path seen for the first time
    /// (a file a page loads late) is no change.
    fn note_files(&mut self, id: &str, files: &Files) -> Result<(), Failure> {
        match self.snapshot.note(id, files) {
            Ok(()) => Ok(()),
            Err((path, other)) => {
                let mut ids = vec![id.to_string()];
                if other != id {
                    ids.push(other);
                }
                Err(self.files_changed(&path, &ids))
            }
        }
    }

    /// The error for `path` of the pages of `ids` changing during the run.
    /// What this run stored in the cache for those nodes is deleted.
    fn files_changed(&mut self, path: &str, ids: &[String]) -> Failure {
        let mut diagnostics = Vec::new();
        for id in ids {
            let Some(node) = self.nodes.get_mut(id) else {
                continue;
            };
            if let Some(cache) = &node.cache {
                for files in std::mem::take(&mut node.created) {
                    cache.discard_generation(&files);
                }
            }
            node.writable = false;
            diagnostics.push(diag(
                &node.info,
                "html_files_changed_during_render",
                Severity::Error,
                format!(
                    "the file \"{path}\", loaded by the page of html node \"{}\", changed during the run; its frames would mix the file from before and after the change",
                    node.info.id
                ),
                &["Render again; do not edit the page's files while it renders."],
            ));
        }
        Failure::Document(Report {
            diagnostics,
            skipped: Vec::new(),
        })
    }

    /// Captures one round: for each `(node, tabs)` its batch misses and its
    /// frames ahead, on its tabs, all nodes at the same time. Returns per
    /// node `(time, PNG, decoded picture)`; frames ahead are not decoded.
    /// `later` are the nodes of later rounds (their tabs are closed last).
    fn capture_round(
        &mut self,
        round: &[(String, usize)],
        misses: &BTreeMap<String, BTreeSet<Ticks>>,
        extra: &BTreeMap<String, BTreeSet<Ticks>>,
        later: &[String],
        cancel: Option<&'static Arc<AtomicBool>>,
    ) -> Result<Vec<(String, Vec<Shot>)>, Failure> {
        for (id, n) in round {
            self.open_tabs(id, *n, round, later, cancel)?;
        }
        self.clock += 1;
        let clock = self.clock;
        let timeouts = self.timeouts;
        // Work per tab: the node's frames split round-robin over its tabs.
        struct Job<'t> {
            id: String,
            info: HtmlNodeInfo,
            tab: &'t mut Tab,
            frames: Vec<(Ticks, bool)>,
        }
        let mut jobs: Vec<Job<'_>> = Vec::new();
        let infos: BTreeMap<String, HtmlNodeInfo> = round
            .iter()
            .map(|(id, _)| (id.clone(), self.nodes[id].info.clone()))
            .collect();
        let mut by_node: BTreeMap<&str, Vec<&mut Tab>> = BTreeMap::new();
        for tab in self.tabs.iter_mut() {
            if let Some((id, n)) = round.iter().find(|(id, _)| *id == tab.id) {
                let list = by_node.entry(id.as_str()).or_default();
                if list.len() < *n {
                    list.push(tab);
                }
            }
        }
        for (id, tabs) in by_node {
            let all: Vec<(Ticks, bool)> = misses[id]
                .iter()
                .map(|t| (*t, true))
                .chain(extra.get(id).into_iter().flatten().map(|t| (*t, false)))
                .collect();
            let k = tabs.len().max(1);
            for (i, tab) in tabs.into_iter().enumerate() {
                tab.used = clock;
                jobs.push(Job {
                    id: id.to_string(),
                    info: infos[id].clone(),
                    frames: all.iter().skip(i).step_by(k).copied().collect(),
                    tab,
                });
            }
        }
        type Captured = (Vec<Shot>, Files, Option<String>);
        let results: Vec<(String, Result<Captured, Failure>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|job| {
                    let id = job.id.clone();
                    let handle = scope.spawn(move || -> Result<Captured, Failure> {
                        let Job {
                            info, tab, frames, ..
                        } = job;
                        let mut out = Vec::with_capacity(frames.len());
                        for (j, &(t, now)) in frames.iter().enumerate() {
                            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                                return Err(Failure::Interrupted);
                            }
                            tab.page
                                .set_next(frames.get(j + 1).map(|(n, _)| n.seconds()));
                            let png = tab
                                .page
                                .capture(t.seconds())
                                .map_err(|e| failure(&info, &e, &timeouts))?;
                            let img = if now {
                                Some(decode(&png).map_err(|e| environment(Some(&info), &e))?)
                            } else {
                                None
                            };
                            out.push((t, png, img));
                        }
                        // Read after the captures: every file the page was
                        // served until then.
                        Ok((out, tab.scope.served(), tab.scope.changed_file()))
                    });
                    (id, handle)
                })
                .collect();
            handles
                .into_iter()
                .map(|(id, h)| {
                    let r = h.join().unwrap_or_else(|_| {
                        Err(Failure::Internal("an html capture thread panicked".into()))
                    });
                    (id, r)
                })
                .collect()
        });
        // Page problems come first: a refused file explains a failed seek.
        for (id, _) in round {
            let events = self.take_events(id);
            self.handle_events(id, events)?;
        }
        let mut out: BTreeMap<String, Vec<Shot>> = BTreeMap::new();
        let mut done = Vec::new();
        for (id, r) in results {
            done.push((id, r?));
        }
        // One version of every file for the whole run: checked before
        // anything is stored or drawn.
        for (id, (_, served, changed)) in &done {
            if let Some(path) = changed {
                return Err(self.files_changed(path, std::slice::from_ref(id)));
            }
            self.note_files(id, served)?;
        }
        for (id, (shots, served, _)) in done {
            self.store(&id, &shots, &served);
            out.entry(id).or_default().extend(shots);
        }
        Ok(out.into_iter().collect())
    }

    /// The events of the tabs of `id` and their scopes' new violations.
    fn take_events(&mut self, id: &str) -> Vec<PageEvent> {
        let mut events = Vec::new();
        for tab in self.tabs.iter_mut().filter(|t| t.id == id) {
            events.extend(tab.page.take_events());
            let all = tab.scope.violations();
            for v in all.iter().skip(tab.violations_seen) {
                events.push(PageEvent::OutsideProject(v.clone()));
            }
            tab.violations_seen = all.len();
            let missing = tab.scope.missing();
            for (path, page) in missing.iter().skip(tab.missing_seen) {
                events.push(PageEvent::FileMissing(path.clone(), page.clone()));
            }
            tab.missing_seen = missing.len();
            let proxied = tab.scope.proxied();
            for url in proxied.iter().skip(tab.proxied_seen) {
                events.push(PageEvent::NetworkBlocked(url.clone()));
            }
            tab.proxied_seen = proxied.len();
        }
        events
    }

    /// What the pages of `id` did, while loading or capturing: a page that
    /// used the network is never cached (and what it had cached is
    /// dropped), warnings are kept once, and errors stop the run.
    fn handle_events(&mut self, id: &str, events: Vec<PageEvent>) -> Result<(), Failure> {
        let info = self.nodes[id].info.clone();
        let mut errors = Vec::new();
        for e in &events {
            if let Some(note) = note_of(e) {
                let node = self.nodes.get_mut(id).expect("known node");
                if !node.notes.contains(&note) {
                    node.notes.push(note);
                }
            }
            if let PageEvent::NetworkUsed(_) = e {
                if let Some(node) = self.nodes.get_mut(id) {
                    node.network = true;
                    if let Some(cache) = node.cache.take() {
                        if cache.mark_network_used().is_err() {
                            let _ = std::fs::remove_dir_all(cache.dir());
                        }
                    }
                }
            }
            let Some(d) = event_diag(&info, e) else {
                continue;
            };
            if d.severity == Severity::Error {
                if !errors.contains(&d) {
                    errors.push(d);
                }
            } else {
                self.warn(d);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Failure::Document(Report {
                diagnostics: errors,
                skipped: Vec::new(),
            }))
        }
    }

    /// Writes `shots` to the cache of `id`, in the generation of `served`
    /// (every file the capturing tab was served, so the frames are only
    /// ever used while those files are unchanged), with the node's notes.
    /// Nothing is stored when a `--map-url` file changed since the run
    /// started. A cache that fails stops being written for the node, with a
    /// warning; the run goes on.
    fn store(&mut self, id: &str, shots: &[Shot], served: &BTreeMap<String, String>) {
        let Some(node) = self.nodes.get(id) else {
            return;
        };
        let Some(cache) = node.cache.as_ref().filter(|_| node.writable) else {
            return;
        };
        let mapped_same =
            self.opts
                .map_url
                .iter()
                .zip(&node.key.map_url)
                .all(|((_, file), (_, hash))| {
                    std::fs::read(file).is_ok_and(|b| &sha256_hex(&b) == hash)
                });
        if !mapped_same {
            return;
        }
        let fresh = !node.created.contains(served);
        let result = cache.generation(served).and_then(|gen| {
            for (t, png, _) in shots {
                gen.put(t.0, png)?;
            }
            gen.add_notes(&node.notes)
        });
        match result {
            // Another run found the files changed and deleted the
            // generation: these frames are out of date for it too.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => self.cache_trouble(id, &e),
            Ok(()) => {
                if fresh {
                    let node = self.nodes.get_mut(id).expect("known node");
                    node.created.push(served.clone());
                }
            }
        }
    }

    /// Stops writing the cache of `id` after `e`, with a warning.
    fn cache_trouble(&mut self, id: &str, e: &std::io::Error) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        if !node.writable {
            return;
        }
        node.writable = false;
        let dir = match &node.cache {
            Some(c) => c.dir().to_path_buf(),
            None => self
                .loader
                .root()
                .join(".fastframes/cache/html")
                .join(node.key.hex()),
        };
        let d = diag(
            &node.info,
            "html_cache_disabled",
            Severity::Warning,
            format!(
                "the html frame cache of node \"{}\" ({}) failed: {e}; new frames are not stored for the rest of the run",
                node.info.id,
                dir.display()
            ),
            &["Check that the document's directory is writable and that `.fastframes` and the directories in it are no symbolic links, or pass --no-cache."],
        );
        self.warn(d);
    }

    /// Makes sure `n` tabs of node `id` are open and ready. To stay within
    /// the limit, tabs of other nodes are closed: first those of nodes in
    /// neither `round` nor `later`, then those in `later`, least recently
    /// used first; tabs of `round` are kept.
    fn open_tabs(
        &mut self,
        id: &str,
        n: usize,
        round: &[(String, usize)],
        later: &[String],
        cancel: Option<&'static Arc<AtomicBool>>,
    ) -> Result<(), Failure> {
        if self.browsers.is_empty() {
            self.launch()?;
        }
        while self.tabs.iter().filter(|t| t.id == id).count() < n {
            while self.tabs.len() >= self.opts.pages {
                // Tabs a round node has beyond its share may go too.
                let count = |tid: &str| self.tabs.iter().filter(|t| t.id == tid).count();
                let spare = |tid: &str| match round.iter().find(|(r, _)| r == tid) {
                    Some((_, share)) => tid != id && count(tid) > *share,
                    None => true,
                };
                let victim = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| spare(&t.id))
                    .min_by_key(|(_, t)| (later.contains(&t.id), t.used, t.id.clone()))
                    .map(|(i, _)| i);
                match victim {
                    Some(i) => {
                        self.tabs.remove(i);
                    }
                    None => break,
                }
            }
            let tab = self.open_page(id, cancel)?;
            self.tabs.push(tab);
        }
        Ok(())
    }

    /// Starts Chrome (each of its processes at once) and the server, and
    /// reopens the caches with the browser's product.
    fn launch(&mut self) -> Result<(), Failure> {
        let chrome = self
            .chrome
            .as_ref()
            .ok_or_else(|| Failure::Internal("html pool without Chrome".into()))?;
        let (browser, server) = start(chrome, self.loader, &self.opts, self.timeouts)?;
        let more = self
            .opts
            .browsers
            .clamp(1, MAX_BROWSERS)
            .min(self.opts.pages.max(1))
            - 1;
        let (opts, timeouts) = (&self.opts, self.timeouts);
        // Started side by side; when one fails, those that started close
        // again as they drop.
        let others: Vec<Result<Browser, Failure>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..more)
                .map(|_| s.spawn(|| launch_browser(chrome, opts, &server, timeouts)))
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join().unwrap_or_else(|_| {
                        Err(Failure::Internal("browser launch panicked".into()))
                    })
                })
                .collect()
        });
        let mut browsers = vec![browser];
        let mut failed = None;
        for b in others {
            match b {
                Ok(b) => browsers.push(b),
                Err(e) => failed = failed.or(Some(e)),
            }
        }
        self.launches += browsers.len() as u32;
        if let Some(e) = failed {
            for b in browsers {
                let _ = b.close();
            }
            return Err(e);
        }
        server.set_video_frames(
            self.frames.clone().map(|f| f as Arc<dyn VideoFrames>),
            self.opts.map_url.clone(),
        );
        let product = browsers[0].product().to_string();
        self.browsers = browsers;
        self.server = Some(server);
        // Now that the product is known it is recorded, and a cache made by
        // another Chrome build is reset.
        let root = self.loader.root().to_path_buf();
        let ids: Vec<String> = self.nodes.keys().cloned().collect();
        for id in ids {
            let node = self.nodes.get_mut(&id).expect("listed node");
            if node.cache.is_none() {
                continue;
            }
            match HtmlCache::open(&root, &node.key, Some(&product)) {
                Ok(c) => node.cache = Some(c),
                Err(e) => {
                    node.cache = None;
                    self.cache_trouble(&id, &e);
                }
            }
        }
        Ok(())
    }

    /// Opens a ready tab for node `id`, in a scope of its own; problems
    /// while loading stop the run.
    fn open_page(
        &mut self,
        id: &str,
        cancel: Option<&'static Arc<AtomicBool>>,
    ) -> Result<Tab, Failure> {
        // The browser process with the fewest tabs (the first of those).
        let Some(which) = (0..self.browsers.len())
            .min_by_key(|&b| self.tabs.iter().filter(|t| t.browser == b).count())
        else {
            return Err(Failure::Internal("html pool without a browser".into()));
        };
        let (browser, Some(server)) = (&self.browsers[which], &self.server) else {
            return Err(Failure::Internal("html pool without a server".into()));
        };
        let scope = server.scope();
        let node = self.nodes.get_mut(id).expect("known node");
        node.loaded = true;
        let info = node.info.clone();
        let spec = page_spec(&info, &self.network, &self.video);
        let mut page = browser
            .open(&spec, &scope)
            .map_err(|e| failure(&info, &e, &self.timeouts))?;
        self.page_loads += 1;
        if let Some(c) = cancel {
            page.set_stop(Arc::clone(c));
        }
        let ready = page.wait_ready();
        let mut events = page.take_events();
        let violations = scope.violations();
        events.extend(violations.iter().cloned().map(PageEvent::OutsideProject));
        let missing = scope.missing();
        events.extend(
            missing
                .iter()
                .map(|(path, page)| PageEvent::FileMissing(path.clone(), page.clone())),
        );
        let proxied = scope.proxied();
        events.extend(proxied.iter().cloned().map(PageEvent::NetworkBlocked));
        self.handle_events(id, events)?;
        ready.map_err(|e| failure(&info, &e, &self.timeouts))?;
        Ok(Tab {
            id: id.to_string(),
            page,
            scope,
            violations_seen: violations.len(),
            missing_seen: missing.len(),
            proxied_seen: proxied.len(),
            used: self.clock,
            browser: which,
        })
    }

    /// Closes every tab, the browser and the server. Also run on drop.
    pub fn shutdown(&mut self) {
        self.tabs.clear();
        for browser in self.browsers.drain(..) {
            let _ = browser.close();
        }
        self.server = None;
    }
}

impl Drop for HtmlPool<'_> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn cache_failure(loader: &FsLoader, e: &std::io::Error) -> Failure {
    Failure::Environment(format!(
        "cannot use the html frame cache under {}: {e} (pass --no-cache to render without it)",
        loader.root().join(".fastframes").display()
    ))
}

fn decode(png: &[u8]) -> Result<Arc<Image>, WebError> {
    let (width, height, rgba) = decode_png_premultiplied(png)?;
    Ok(Arc::new(Image {
        width,
        height,
        rgba,
    }))
}

// --- check ------------------------------------------------------------------------

/// Skipped entries for every html node of `renderer`.
pub fn skip_html(renderer: &Renderer, reason: &str) -> Report {
    Report {
        diagnostics: Vec::new(),
        skipped: renderer
            .html_nodes()
            .into_iter()
            .map(|n| Skipped {
                check: "html".to_string(),
                target: node_target(&n.id),
                reason: reason.to_string(),
            })
            .collect(),
    }
}

/// The `html` stage of `check`: every html node's page is opened once,
/// awaited, and captured at 60 % of the node's duration. Page problems are
/// reported (`html_load_timeout`, `html_frame_timeout`, `html_seek_failed`, `html_page_navigated`,
/// `html_path_outside_project`, `html_network_blocked`, `html_file_missing`,
/// `html_script_error`, `html_no_seek_target`, `html_unregistered_tweens`,
/// `html_video_sought`).
/// Without a usable Chrome every node gets a `skipped` entry instead.
pub fn check_html(
    renderer: &Renderer,
    loaded: &Loaded,
    opts: &HtmlOptions,
    cancel: Option<&'static Arc<AtomicBool>>,
) -> Result<Report, Failure> {
    let infos = renderer.html_nodes();
    if infos.is_empty() {
        return Ok(Report::default());
    }
    let chrome = match locate_chrome(opts.chrome_path.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            let reason = match e {
                WebError::ChromeNotFound { .. } => format!(
                    "no Chrome found; pass --chrome-path or install one with `{}`",
                    fastframes_web::INSTALL_HINT
                ),
                other => other.to_string(),
            };
            return Ok(skip_html(renderer, &reason));
        }
    };
    // Refused Chrome flags are a setup error (exit 3), as when rendering,
    // not a reason to skip the stage.
    fastframes_web::check_extra_args(&ChromeConfig {
        path: chrome.path.clone(),
        extra_args: chrome.identity.args.clone(),
        allow_network: opts.allow_network,
        proxy: None,
        timeouts: Timeouts::from_env(),
    })
    .map_err(|e| environment(None, &e))?;
    // From here a signal is left to this stage, which closes Chrome (and
    // removes its profile) before the process exits with 130.
    if cancel.is_some() {
        crate::interrupt::install();
        crate::interrupt::graceful(true);
    }
    let timeouts = Timeouts::from_env();
    let (browser, server) = match start(&chrome, &loaded.loader, opts, timeouts) {
        Ok(b) => b,
        Err(f) => return Ok(skip_html(renderer, &failure_text(&f))),
    };
    // Videos are shown as a render would show them, so a video it would
    // leave to Chrome is named here too.
    let (video, frames, _) = video_source(&loaded.loader);
    server.set_video_frames(
        frames.map(|f| f as Arc<dyn VideoFrames>),
        opts.map_url.clone(),
    );
    let network = NetworkPolicy {
        allow: opts.allow_network,
        map: opts.map_url.clone(),
    };
    let mut report = Report::default();
    for info in &infos {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(Failure::Interrupted);
        }
        // Each node in its own scope, so a refused request is blamed on the
        // page that made it.
        let scope = server.scope();
        match probe_node(&browser, &scope, info, &network, &video, &timeouts, cancel) {
            Ok(diags) => report.diagnostics.extend(diags),
            Err(None) => return Err(Failure::Interrupted),
            Err(Some(reason)) => report.skipped.push(Skipped {
                check: "html".to_string(),
                target: node_target(&info.id),
                reason,
            }),
        }
    }
    let _ = browser.close();
    drop(server);
    let mut seen = BTreeSet::new();
    report
        .diagnostics
        .retain(|d| seen.insert((d.code.clone(), d.path.clone(), d.message.clone())));
    Ok(report)
}

fn failure_text(f: &Failure) -> String {
    match f {
        Failure::Environment(m) | Failure::Usage(m) | Failure::Internal(m) => m.clone(),
        Failure::Interrupted => "interrupted".to_string(),
        Failure::Document(r) => r
            .diagnostics
            .first()
            .map(|d| d.message.clone())
            .unwrap_or_default(),
    }
}

/// Opens, awaits and captures the page of one node. `Err(Some(reason))` is
/// a reason to skip the node (the browser failed, not the page);
/// `Err(None)` means interrupted.
fn probe_node(
    browser: &Browser,
    server: &ProjectServer,
    info: &HtmlNodeInfo,
    network: &NetworkPolicy,
    video: &VideoMode,
    timeouts: &Timeouts,
    cancel: Option<&'static Arc<AtomicBool>>,
) -> Result<Vec<Diagnostic>, Option<String>> {
    let mut out = Vec::new();
    let mut page = match browser.open(&page_spec(info, network, video), server) {
        Ok(p) => p,
        Err(e) => {
            return match web_diag(info, &e, timeouts) {
                Some(d) => Ok(vec![d]),
                None => Err(Some(e.to_string())),
            }
        }
    };
    if let Some(c) = cancel {
        page.set_stop(Arc::clone(c));
    }
    let ready = page.wait_ready();
    let mut outcome: Result<(), WebError> = Ok(());
    match ready {
        Ok(probe) => {
            out.extend(probe_diags(info, &probe));
            let len = info.end.0.saturating_sub(info.start.0);
            let t = Ticks((len as f64 * 0.6) as i64);
            if let Err(e) = page.capture(t.seconds()) {
                outcome = Err(e);
            }
        }
        Err(e) => outcome = Err(e),
    }
    let mut events = page.take_events();
    for v in server.violations() {
        events.push(PageEvent::OutsideProject(v));
    }
    for (path, page) in server.missing() {
        events.push(PageEvent::FileMissing(path, page));
    }
    for url in server.proxied() {
        events.push(PageEvent::NetworkBlocked(url));
    }
    out.extend(events.iter().filter_map(|e| event_diag(info, e)));
    if let Err(e) = outcome {
        if let WebError::Cancelled = e {
            return Err(None);
        }
        match web_diag(info, &e, timeouts) {
            Some(d) => out.push(d),
            None => return Err(Some(e.to_string())),
        }
    }
    Ok(out)
}

/// `html_no_seek_target` and `html_unregistered_tweens` from what a ready
/// page offers.
fn probe_diags(info: &HtmlNodeInfo, p: &PageProbe) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let found = match info.seek {
        HtmlSeek::Auto => {
            p.has_ff_seek || p.timelines > 0 || p.animations > 0 || p.media > 0 || p.clips > 0
        }
        HtmlSeek::Function => p.has_ff_seek,
        HtmlSeek::Timelines => p.timelines > 0,
        HtmlSeek::Animations => p.animations > 0,
    };
    if !found {
        let what = match info.seek {
            HtmlSeek::Auto => "no `window.__ff.seek`, no timeline in `window.__timelines`, no CSS or Web Animation and no media with `data-start`",
            HtmlSeek::Function => "no `window.__ff.seek`",
            HtmlSeek::Timelines => "no timeline in `window.__timelines`",
            HtmlSeek::Animations => "no CSS or Web Animation",
        };
        out.push(diag(
            info,
            "html_no_seek_target",
            Severity::Warning,
            format!(
                "the page of html node \"{}\" has {what} to follow the frame time (seek \"{}\"); it made {} requestAnimationFrame and {} timer calls, which are not advanced",
                info.id,
                seek_mode(info.seek).as_str(),
                p.raf_calls,
                p.timer_calls
            ),
            &[
                "Assign `window.__ff.seek = (t) => ...`, register timelines in `window.__timelines`, or use CSS or Web Animations; a static page can ignore this.",
            ],
        ));
    }
    if p.unregistered_tweens > 0 {
        out.push(diag(
            info,
            "html_unregistered_tweens",
            Severity::Warning,
            format!(
                "the page of html node \"{}\" has {} GSAP tween(s) on the global timeline outside `window.__timelines`; they do not follow the frame time",
                info.id, p.unregistered_tweens
            ),
            &["Add the tweens to a timeline and register it in `window.__timelines`."],
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Files {
        list.iter()
            .map(|(p, h)| (p.to_string(), h.to_string()))
            .collect()
    }

    /// The reviewer's case, step by step: frames read from a generation of
    /// the red stylesheet, then a tab that was served the blue one.
    #[test]
    fn a_run_keeps_one_version_of_every_file() {
        let mut s = Snapshot::default();
        let red = files(&[("p.html", "h1"), ("s.css", "red")]);
        let blue = files(&[("p.html", "h1"), ("s.css", "blue")]);
        assert_eq!(s.note("h", &red), Ok(()));
        assert_eq!(s.note("h", &red), Ok(()));
        assert_eq!(s.note("h", &blue), Err(("s.css".into(), "h".into())));
        // Across nodes too, naming the node that saw it first.
        let mut s = Snapshot::default();
        s.note("a", &red).unwrap();
        assert_eq!(s.note("b", &blue), Err(("s.css".into(), "a".into())));
        // A file that appears or turns unreadable is a change as well.
        let mut s = Snapshot::default();
        s.note("a", &files(&[("late.png", fastframes_web::ABSENT)]))
            .unwrap();
        assert!(s.note("a", &files(&[("late.png", "h9")])).is_err());
    }

    #[test]
    fn a_file_loaded_late_is_no_change() {
        let mut s = Snapshot::default();
        s.note("h", &files(&[("p.html", "h1")])).unwrap();
        s.note("h", &files(&[("p.html", "h1"), ("late.png", "h2")]))
            .unwrap();
        s.note("h", &files(&[("p.html", "h1")])).unwrap();
        assert_eq!(s.iter().count(), 2);
    }
}
