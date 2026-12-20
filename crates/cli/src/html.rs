//! `html` layers: captured pages for the render pipeline and the `check`
//! stage that probes them.
//!
//! [`HtmlPool`] hands the pipeline the captures a batch of frames draws, from
//! memory, the on-disk frame cache or Chrome (see its documentation for how
//! tabs are shared between nodes). Captures depend only on the page and the
//! local time, so the result never depends on the number of workers or tabs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use fastframes_doc::{Category, Diagnostic, HtmlSeek, Report, Severity, Skipped, Target, Ticks};
use fastframes_render::{HtmlNodeInfo, Image, Renderer};
use fastframes_web::{
    decode_png_premultiplied, extra_args_from_env, find_chrome, Browser, CacheKey, ChromeConfig,
    ChromeIdentity, HtmlCache, NetworkPolicy, Page, PageEvent, PageProbe, PageSpec, ProjectServer,
    SeekMode, Timeouts, WebError,
};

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
            cache,
        })
    }
}

/// The most tabs `--html-pages` allows.
pub const MAX_PAGES: usize = 16;

/// The tabs used when `--html-pages` is not given: one per worker, at most 4.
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
        PageEvent::NetworkUsed(_)
        | PageEvent::Mapped(_)
        | PageEvent::Console(_) => return None,
    })
}

/// The diagnostic for a page that failed to load or seek, or `None` when the
/// failure is the browser's (Chrome missing, crashed or not answering).
fn web_diag(node: &HtmlNodeInfo, e: &WebError, timeouts: &Timeouts) -> Option<Diagnostic> {
    let scale = "FASTFRAMES_HTML_TIMEOUT_SCALE multiplies every limit.";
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
fn page_spec(node: &HtmlNodeInfo, network: &NetworkPolicy) -> PageSpec {
    PageSpec {
        entry: node.src.clone(),
        viewport: node.viewport,
        transparent: node.transparent,
        vars: node.vars.clone(),
        seek: seek_mode(node.seek),
        network: network.clone(),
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
    let browser = Browser::launch(&ChromeConfig {
        path: chrome.path.clone(),
        extra_args: chrome.identity.args.clone(),
        allow_network: opts.allow_network,
        timeouts,
    })
    .map_err(|e| environment(None, &e))?;
    Ok((browser, server))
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
    /// `None` with `--no-cache`, once the page used the network and once
    /// the cache failed.
    cache: Option<HtmlCache>,
    /// The node's own scope of the project server: what its pages were
    /// served and which of their requests were refused.
    scope: Option<ProjectServer>,
    /// Violations of `scope` already reported.
    violations_seen: usize,
}

/// An open tab and the node it shows.
struct Tab {
    id: String,
    page: Page,
    /// Load counter at last use, for closing the least recently used tab.
    used: u64,
}

/// The html captures of one run.
///
/// Captures come from memory (taken ahead, see below), the on-disk cache, or
/// Chrome. Chrome is started on the first capture that is in neither, and
/// the document directory is served by one loopback server, with one scope
/// per node so that served files and refused requests are told apart.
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
    /// Field order matters on drop: tabs close before the browser, the
    /// browser before the server.
    tabs: Vec<Tab>,
    browser: Option<Browser>,
    server: Option<ProjectServer>,
    clock: u64,
    launches: u32,
    page_loads: u64,
    warnings: Vec<Diagnostic>,
}

impl<'a> HtmlPool<'a> {
    /// Prepares the html nodes of `renderer`. When there are any, Chrome
    /// must be found (exit 3 otherwise) and every `--map-url` file hashed;
    /// with the cache on, each node's cache directory is opened (and reset
    /// when anything it depends on changed); a cache directory that cannot
    /// be created is exit 3. Chrome itself is not started here.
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
            browser: None,
            server: None,
            clock: 0,
            launches: 0,
            page_loads: 0,
            warnings: Vec::new(),
        };
        pool.opts.pages = pool.opts.pages.clamp(1, MAX_PAGES);
        let infos = renderer.html_nodes();
        if infos.is_empty() {
            return Ok(pool);
        }
        let chrome =
            locate_chrome(pool.opts.chrome_path.as_deref()).map_err(|e| environment(None, &e))?;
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
            };
            let cache = if pool.opts.cache {
                Some(
                    HtmlCache::open(loader.root(), &key, None)
                        .map_err(|e| cache_failure(loader, &e))?,
                )
            } else {
                None
            };
            pool.nodes.insert(
                info.id.clone(),
                Node {
                    info,
                    key,
                    cache,
                    scope: None,
                    violations_seen: 0,
                },
            );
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
        cancel: Option<&'static AtomicBool>,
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
        let decoded: Vec<Lookup> = wanted
            .par_iter()
            .filter(|w| !from_memory.contains(*w))
            .map(|(id, t)| {
                let img = nodes[id]
                    .cache
                    .as_ref()
                    .and_then(|c| c.get_decoded(t.0))
                    .map(|(width, height, rgba)| {
                        Arc::new(Image {
                            width,
                            height,
                            rgba,
                        })
                    });
                ((id.clone(), *t), img)
            })
            .collect();
        let remembered: Vec<Lookup> = found
            .into_par_iter()
            .map(|(id, t, png)| ((id, t), decode(&png).ok()))
            .collect();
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
        cancel: Option<&'static AtomicBool>,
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
        let results: Vec<(String, Result<Vec<Shot>, Failure>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|job| {
                    let id = job.id.clone();
                    let handle = scope.spawn(move || -> Result<Vec<Shot>, Failure> {
                        let Job {
                            info, tab, frames, ..
                        } = job;
                        let mut out = Vec::with_capacity(frames.len());
                        for (t, now) in frames {
                            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                                return Err(Failure::Interrupted);
                            }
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
                        Ok(out)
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
        for (id, r) in results {
            out.entry(id).or_default().extend(r?);
        }
        for (id, shots) in &out {
            self.store(id, shots);
        }
        Ok(out.into_iter().collect())
    }

    /// The events of the tabs of `id` and its scope's new violations.
    fn take_events(&mut self, id: &str) -> Vec<PageEvent> {
        let mut events = Vec::new();
        for tab in self.tabs.iter_mut().filter(|t| t.id == id) {
            events.extend(tab.page.take_events());
        }
        if let Some(node) = self.nodes.get_mut(id) {
            if let Some(scope) = &node.scope {
                let all = scope.violations();
                for v in all.iter().skip(node.violations_seen) {
                    events.push(PageEvent::OutsideProject(v.clone()));
                }
                node.violations_seen = all.len();
            }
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
            if let PageEvent::NetworkUsed(_) = e {
                if let Some(node) = self.nodes.get_mut(id) {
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

    /// Writes `shots` to the cache of `id`, after recording every file the
    /// node's pages were served in its manifest (so the frames are never
    /// trusted without the files they depend on). A cache that fails is
    /// turned off for the node, with a warning; the run goes on.
    fn store(&mut self, id: &str, shots: &[Shot]) {
        let Some(node) = self.nodes.get(id) else {
            return;
        };
        let (Some(cache), Some(scope)) = (&node.cache, &node.scope) else {
            return;
        };
        let result = cache.record_files(&scope.served()).and_then(|()| {
            for (t, png, _) in shots {
                cache.put(t.0, png)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            self.cache_trouble(id, &e);
        }
    }

    /// Turns the cache of `id` off after `e`, with a warning.
    fn cache_trouble(&mut self, id: &str, e: &std::io::Error) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        let Some(cache) = node.cache.take() else {
            return;
        };
        let d = diag(
            &node.info,
            "html_cache_disabled",
            Severity::Warning,
            format!(
                "the html frame cache of node \"{}\" ({}) failed: {e}; its frames are captured without it for the rest of the run",
                node.info.id,
                cache.dir().display()
            ),
            &["Check that the document's directory is writable, or pass --no-cache."],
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
        cancel: Option<&'static AtomicBool>,
    ) -> Result<(), Failure> {
        if self.browser.is_none() {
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
            let page = self.open_page(id, cancel)?;
            self.tabs.push(Tab {
                id: id.to_string(),
                page,
                used: self.clock,
            });
        }
        Ok(())
    }

    /// Starts Chrome and the server, and reopens the caches with the
    /// browser's product.
    fn launch(&mut self) -> Result<(), Failure> {
        let chrome = self
            .chrome
            .as_ref()
            .ok_or_else(|| Failure::Internal("html pool without Chrome".into()))?;
        let (browser, server) = start(chrome, self.loader, &self.opts, self.timeouts)?;
        self.launches += 1;
        let product = browser.product().to_string();
        self.browser = Some(browser);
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
                Err(e) => self.cache_trouble(&id, &e),
            }
        }
        Ok(())
    }

    /// Opens a ready tab for node `id`; problems while loading stop the run.
    fn open_page(
        &mut self,
        id: &str,
        cancel: Option<&'static AtomicBool>,
    ) -> Result<Page, Failure> {
        let (Some(browser), Some(server)) = (&self.browser, &self.server) else {
            return Err(Failure::Internal("html pool without a browser".into()));
        };
        let node = self.nodes.get_mut(id).expect("known node");
        let scope = node.scope.get_or_insert_with(|| server.scope());
        let info = node.info.clone();
        let spec = page_spec(&info, &self.network);
        let mut page = browser
            .open(&spec, scope)
            .map_err(|e| failure(&info, &e, &self.timeouts))?;
        self.page_loads += 1;
        if let Some(c) = cancel {
            page.set_stop(c);
        }
        let ready = page.wait_ready();
        let mut events = page.take_events();
        events.extend(self.take_events(id));
        self.handle_events(id, events)?;
        ready.map_err(|e| failure(&info, &e, &self.timeouts))?;
        Ok(page)
    }

    /// Closes every tab, the browser and the server. Also run on drop.
    pub fn shutdown(&mut self) {
        self.tabs.clear();
        for node in self.nodes.values_mut() {
            node.scope = None;
        }
        if let Some(browser) = self.browser.take() {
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
/// reported (`html_load_timeout`, `html_frame_timeout`, `html_seek_failed`,
/// `html_path_outside_project`, `html_network_blocked`, `html_script_error`,
/// `html_no_seek_target`, `html_unregistered_tweens`). Without a usable
/// Chrome every node gets a `skipped` entry instead.
pub fn check_html(
    renderer: &Renderer,
    loaded: &Loaded,
    opts: &HtmlOptions,
    cancel: Option<&'static AtomicBool>,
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
        match probe_node(&browser, &scope, info, &network, &timeouts, cancel) {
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
    timeouts: &Timeouts,
    cancel: Option<&'static AtomicBool>,
) -> Result<Vec<Diagnostic>, Option<String>> {
    let mut out = Vec::new();
    let mut page = match browser.open(&page_spec(info, network), server) {
        Ok(p) => p,
        Err(e) => {
            return match web_diag(info, &e, timeouts) {
                Some(d) => Ok(vec![d]),
                None => Err(Some(e.to_string())),
            }
        }
    };
    if let Some(c) = cancel {
        page.set_stop(c);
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
        HtmlSeek::Auto => p.has_ff_seek || p.timelines > 0 || p.animations > 0 || p.media > 0,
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
