//! `html` layers: captured pages for the render pipeline and the `check`
//! stage that probes them.
//!
//! [`HtmlPool`] hands the pipeline the captures a batch of frames draws. A
//! capture is read from the on-disk frame cache when it can be; otherwise
//! Chrome is started (once, on the first miss), the document directory is
//! served by one loopback server, and each html node gets up to
//! [`HtmlOptions::pages`] tabs. Tabs are kept between batches and the least
//! recently used one is closed when another is needed. The misses of one
//! node in one batch are split round-robin over its tabs and captured in
//! parallel. Captures depend only on the page and the local time, so the
//! result never depends on the number of workers or tabs.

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

/// One html node of the run.
struct Node {
    info: HtmlNodeInfo,
    key: CacheKey,
    /// `None` with `--no-cache`, and once the page used the network.
    cache: Option<HtmlCache>,
}

/// An open tab: the node it shows and its slot among that node's tabs.
struct Tab {
    id: String,
    slot: usize,
    page: Page,
    /// Batch counter at last use, for closing the least recently used tab.
    used: u64,
}

/// The html captures of one run. See the module documentation.
pub struct HtmlPool<'a> {
    loader: &'a FsLoader,
    opts: HtmlOptions,
    timeouts: Timeouts,
    network: NetworkPolicy,
    nodes: BTreeMap<String, Node>,
    chrome: Option<Chrome>,
    /// Field order matters on drop: tabs close before the browser, the
    /// browser before the server.
    tabs: Vec<Tab>,
    browser: Option<Browser>,
    server: Option<ProjectServer>,
    clock: u64,
    launches: u32,
    warnings: Vec<Diagnostic>,
}

impl<'a> HtmlPool<'a> {
    /// Prepares the html nodes of `renderer`. When there are any, Chrome
    /// must be found (exit 3 otherwise) and every `--map-url` file hashed;
    /// with the cache on, each node's cache directory is opened (and reset
    /// when anything it depends on changed). Chrome itself is not started
    /// here.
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
            tabs: Vec::new(),
            browser: None,
            server: None,
            clock: 0,
            launches: 0,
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
            pool.nodes
                .insert(info.id.clone(), Node { info, key, cache });
        }
        pool.chrome = Some(chrome);
        Ok(pool)
    }

    /// Browsers started so far (0 or 1).
    pub fn launches(&self) -> u32 {
        self.launches
    }

    /// Warnings collected from the pages so far (network refusals, script
    /// errors), each once.
    pub fn take_warnings(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.warnings)
    }

    /// The captures for `needed` (`(node id, local time)` pairs): from the
    /// cache when possible, otherwise captured. `cancel` is checked between
    /// captures; when it is set the result is [`Failure::Interrupted`].
    pub fn load(
        &mut self,
        needed: &[(String, Ticks)],
        cancel: Option<&AtomicBool>,
    ) -> Result<HtmlFrames, Failure> {
        let stopped = || cancel.is_some_and(|c| c.load(Ordering::SeqCst));
        self.clock += 1;
        let mut frames = HtmlFrames::new();
        let mut misses: BTreeMap<String, BTreeSet<Ticks>> = BTreeMap::new();
        for (id, local) in needed {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            if frames.get(id).is_some_and(|f| f.contains_key(local)) {
                continue;
            }
            let cached = node
                .cache
                .as_ref()
                .and_then(|c| c.get(local.0))
                .and_then(|png| decode(&png).ok());
            match cached {
                Some(img) => {
                    frames.entry(id.clone()).or_default().insert(*local, img);
                }
                None => {
                    misses.entry(id.clone()).or_default().insert(*local);
                }
            }
        }
        for (id, locals) in misses {
            if stopped() {
                return Err(Failure::Interrupted);
            }
            let captured = self.capture(&id, &locals.into_iter().collect::<Vec<_>>(), cancel)?;
            frames.entry(id).or_default().extend(captured);
        }
        Ok(frames)
    }

    /// Captures `locals` of node `id` on its tabs, in parallel, and stores
    /// them in its cache.
    fn capture(
        &mut self,
        id: &str,
        locals: &[Ticks],
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<(Ticks, Arc<Image>)>, Failure> {
        let n = locals.len().min(self.opts.pages).max(1);
        self.open_tabs(id, n)?;
        let timeouts = self.timeouts;
        let info = self.nodes[id].info.clone();
        let clock = self.clock;
        let mut tabs: Vec<&mut Tab> = self
            .tabs
            .iter_mut()
            .filter(|t| t.id == id && t.slot < n)
            .collect();
        tabs.sort_by_key(|t| t.slot);
        type Shot = (Ticks, Vec<u8>, Arc<Image>);
        let results: Vec<Result<Vec<Shot>, Failure>> = std::thread::scope(|scope| {
            let handles: Vec<_> = tabs
                .into_iter()
                .enumerate()
                .map(|(k, tab)| {
                    tab.used = clock;
                    let mine: Vec<Ticks> = locals.iter().skip(k).step_by(n).copied().collect();
                    let info = &info;
                    scope.spawn(move || -> Result<Vec<Shot>, Failure> {
                        let mut out = Vec::with_capacity(mine.len());
                        for t in mine {
                            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                                return Err(Failure::Interrupted);
                            }
                            let png = tab
                                .page
                                .capture(t.seconds())
                                .map_err(|e| failure(info, &e, &timeouts))?;
                            let img = decode(&png).map_err(|e| environment(Some(info), &e))?;
                            out.push((t, png, img));
                        }
                        Ok(out)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join().unwrap_or_else(|_| {
                        Err(Failure::Internal("an html capture thread panicked".into()))
                    })
                })
                .collect()
        });
        // Page problems come first: a refused file explains a failed seek.
        self.collect_events(id)?;
        let mut shots = Vec::new();
        for r in results {
            shots.extend(r?);
        }
        self.store(id, &shots)?;
        Ok(shots.into_iter().map(|(t, _, img)| (t, img)).collect())
    }

    /// Takes the events of the tabs of `id`: an error stops the run, and
    /// warnings are kept once.
    fn collect_events(&mut self, id: &str) -> Result<(), Failure> {
        let info = self.nodes[id].info.clone();
        let mut events = Vec::new();
        for tab in self.tabs.iter_mut().filter(|t| t.id == id) {
            events.extend(tab.page.take_events());
        }
        if let Some(server) = &self.server {
            for v in server.violations() {
                events.push(PageEvent::OutsideProject(v));
            }
        }
        let mut errors = Vec::new();
        for e in &events {
            if let PageEvent::NetworkUsed(_) = e {
                // A page that used the network may show something else next
                // time: nothing of it is cached.
                if let Some(node) = self.nodes.get_mut(id) {
                    if let Some(cache) = node.cache.take() {
                        let _ = std::fs::remove_dir_all(cache.dir());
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
            } else if !self.warnings.contains(&d) {
                self.warnings.push(d);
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
    /// server has served in its manifest (so the frames are never trusted
    /// without the files they depend on).
    fn store(&mut self, id: &str, shots: &[(Ticks, Vec<u8>, Arc<Image>)]) -> Result<(), Failure> {
        let (Some(cache), Some(server)) = (
            self.nodes.get(id).and_then(|n| n.cache.as_ref()),
            &self.server,
        ) else {
            return Ok(());
        };
        let loader = self.loader;
        cache
            .record_files(&server.served())
            .map_err(|e| cache_failure(loader, &e))?;
        for (t, png, _) in shots {
            cache.put(t.0, png).map_err(|e| cache_failure(loader, &e))?;
        }
        Ok(())
    }

    /// Makes sure tabs `0..n` of node `id` are open and ready, closing the
    /// least recently used other tabs to stay within the limit.
    fn open_tabs(&mut self, id: &str, n: usize) -> Result<(), Failure> {
        if self.browser.is_none() {
            let chrome = self
                .chrome
                .as_ref()
                .ok_or_else(|| Failure::Internal("html pool without Chrome".into()))?;
            let (browser, server) = start(chrome, self.loader, &self.opts, self.timeouts)?;
            self.launches += 1;
            let product = browser.product().to_string();
            self.browser = Some(browser);
            self.server = Some(server);
            // Now that the product is known it is recorded, and a cache
            // made by another Chrome build is reset.
            let loader = self.loader;
            for node in self.nodes.values_mut() {
                if node.cache.is_some() {
                    node.cache = Some(
                        HtmlCache::open(loader.root(), &node.key, Some(&product))
                            .map_err(|e| cache_failure(loader, &e))?,
                    );
                }
            }
        }
        for slot in 0..n {
            if self.tabs.iter().any(|t| t.id == id && t.slot == slot) {
                continue;
            }
            while self.tabs.len() >= self.opts.pages {
                // The least recently used tab that is not one of ours.
                let victim = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| !(t.id == id && t.slot < n))
                    .min_by_key(|(_, t)| (t.used, t.id.clone(), t.slot))
                    .map(|(i, _)| i);
                match victim {
                    Some(i) => {
                        self.tabs.remove(i);
                    }
                    None => break,
                }
            }
            let info = self.nodes[id].info.clone();
            let page = self.open_page(&info)?;
            self.tabs.push(Tab {
                id: id.to_string(),
                slot,
                page,
                used: self.clock,
            });
        }
        Ok(())
    }

    /// Opens a ready tab for `info`; problems while loading stop the run.
    fn open_page(&mut self, info: &HtmlNodeInfo) -> Result<Page, Failure> {
        let (Some(browser), Some(server)) = (&self.browser, &self.server) else {
            return Err(Failure::Internal("html pool without a browser".into()));
        };
        let spec = page_spec(info, &self.network);
        let mut page = browser
            .open(&spec, server)
            .map_err(|e| failure(info, &e, &self.timeouts))?;
        let ready = page.wait_ready();
        let events = page.take_events();
        let mut errors = Vec::new();
        for e in &events {
            if let Some(d) = event_diag(info, e) {
                if d.severity == Severity::Error {
                    errors.push(d);
                } else if !self.warnings.contains(&d) {
                    self.warnings.push(d);
                }
            }
        }
        if !errors.is_empty() {
            return Err(Failure::Document(Report {
                diagnostics: errors,
                skipped: Vec::new(),
            }));
        }
        ready.map_err(|e| failure(info, &e, &self.timeouts))?;
        Ok(page)
    }

    /// Closes every tab, the browser and the server. Also run on drop.
    pub fn shutdown(&mut self) {
        self.tabs.clear();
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
pub fn check_html(renderer: &Renderer, loaded: &Loaded, opts: &HtmlOptions) -> Report {
    let infos = renderer.html_nodes();
    if infos.is_empty() {
        return Report::default();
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
            return skip_html(renderer, &reason);
        }
    };
    let timeouts = Timeouts::from_env();
    let (browser, server) = match start(&chrome, &loaded.loader, opts, timeouts) {
        Ok(b) => b,
        Err(f) => return skip_html(renderer, &failure_text(&f)),
    };
    let network = NetworkPolicy {
        allow: opts.allow_network,
        map: opts.map_url.clone(),
    };
    let mut report = Report::default();
    for info in &infos {
        match probe_node(&browser, &server, info, &network, &timeouts) {
            Ok(diags) => report.diagnostics.extend(diags),
            Err(reason) => report.skipped.push(Skipped {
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
    report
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

/// Opens, awaits and captures the page of one node. `Err` is a reason to
/// skip the node (the browser failed, not the page).
fn probe_node(
    browser: &Browser,
    server: &ProjectServer,
    info: &HtmlNodeInfo,
    network: &NetworkPolicy,
    timeouts: &Timeouts,
) -> Result<Vec<Diagnostic>, String> {
    let mut out = Vec::new();
    let mut page = match browser.open(&page_spec(info, network), server) {
        Ok(p) => p,
        Err(e) => {
            return match web_diag(info, &e, timeouts) {
                Some(d) => Ok(vec![d]),
                None => Err(e.to_string()),
            }
        }
    };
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
        match web_diag(info, &e, timeouts) {
            Some(d) => out.push(d),
            None => return Err(e.to_string()),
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
