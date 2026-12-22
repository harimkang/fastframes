//! One browser tab: setup, network interception, readiness and capture.

use crate::cdp::Connection;
use crate::launch::Browser;
use crate::server::{mime_for, ProjectServer};
use crate::video::VideoMode;
use crate::{b64, Timeouts, WebError};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The seek shim, completed with the clock at `__FF_CLOCK__` and a
/// configuration object at `__FF_CONFIG__`.
const SHIM: &str = include_str!("shim.js");

/// The virtual clock and seeded `Math.random`, a function of a global object;
/// shared by the page shim and workers.
const CLOCK: &str = include_str!("clock.js");

/// SHA-256 hex of the scripts injected into pages and workers, so cached
/// frames made by another seek implementation are never reused.
pub(crate) fn scripts_digest() -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(SHIM.as_bytes());
    h.update([0u8]);
    h.update(CLOCK.as_bytes());
    crate::server::hex(&h.finalize())
}

/// `Network.enable` parameters: no response bodies are kept for DevTools
/// (nothing reads them), which would otherwise hold on to every picture a
/// page loads, decoded video pictures included, up to Chrome's buffer limit.
/// `Animation.setPlaybackRate` parameters that stop the document timeline.
fn stopped_animations() -> Value {
    json!({"playbackRate": 0})
}

fn network_enable() -> Value {
    json!({"maxTotalBufferSize": 0, "maxResourceBufferSize": 0})
}

/// The page shim with its configuration.
fn page_shim(config: &Value) -> String {
    SHIM.replace("__FF_CLOCK__", CLOCK)
        .replace("__FF_CONFIG__", &config.to_string())
}

/// What a worker evaluates before it starts: the virtual clock, at the
/// page's seek time when the worker started. The driver moves it on every
/// later seek through `self.__ffClockSet` (see [`WORKER_SET_TIME`]).
fn worker_clock(t_seconds: f64) -> String {
    let t = if t_seconds.is_finite() {
        t_seconds
    } else {
        0.0
    };
    format!(
        "(function () {{ try {{ var c = ({CLOCK})(self, 0); c.set({t:?}); \
         Object.defineProperty(self, '__ffClockSet', {{ value: function (t) {{ c.set(t); return true; }} }}); \
         }} catch (e) {{}} }})();"
    )
}

/// Rounds of seeking the frames and workers that the previous round created.
const MAX_LATE_ROUNDS: usize = 4;

/// Sets the time of a worker (`{t}` is replaced by the time in seconds).
const WORKER_SET_TIME: &str = "self.__ffClockSet && self.__ffClockSet({t})";
/// Seeks a frame other than the top one: its clock, animations, media and
/// timelines, as the top frame's seek does, and waits until it has rendered.
const FRAME_SET_TIME: &str = "self.__ffShim && self.__ffShim.subFrame({t})";

/// What every page and frame sees of its environment, whatever the machine:
/// the time zone, the language and the user's display preferences. The
/// shim and the worker clock fix the rest (`navigator.language`,
/// `hardwareConcurrency`, `deviceMemory`; see `clock.js`).
fn environment() -> [(&'static str, Value); 3] {
    [
        (
            "Emulation.setTimezoneOverride",
            json!({"timezoneId": "UTC"}),
        ),
        ("Emulation.setLocaleOverride", json!({"locale": "en-US"})),
        (
            "Emulation.setEmulatedMedia",
            json!({"features": [
                {"name": "prefers-color-scheme", "value": "light"},
                {"name": "prefers-reduced-motion", "value": "no-preference"},
                {"name": "prefers-reduced-transparency", "value": "no-preference"},
                {"name": "prefers-contrast", "value": "no-preference"},
                {"name": "forced-colors", "value": "none"},
            ]}),
        ),
    ]
}

/// The DevTools binding the shim reports network use through.
const REPORT_BINDING: &str = "__ffReport";

/// Largest viewport side accepted.
const MAX_VIEWPORT: u32 = 4096;
/// Largest `--map-url` file fulfilled.
const MAX_MAPPED_FILE: u64 = 256 << 20;

/// Which seek steps run for a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeekMode {
    /// The page's seek function, registered timelines and animations.
    #[default]
    Auto,
    /// Only `window.__timelines`.
    Timelines,
    /// Only `document.getAnimations()`.
    Animations,
    /// Only `window.__ff.seek`.
    Function,
}

impl SeekMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SeekMode::Auto => "auto",
            SeekMode::Timelines => "timelines",
            SeekMode::Animations => "animations",
            SeekMode::Function => "function",
        }
    }
}

/// What a page may load besides the project directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkPolicy {
    /// Let other http(s)/ws(s) requests through.
    pub allow: bool,
    /// Exact URL to local file replacements.
    pub map: BTreeMap<String, PathBuf>,
}

/// How to open a page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageSpec {
    /// Entry file, relative to the server root, with `/` separators.
    pub entry: String,
    pub viewport: [u32; 2],
    pub transparent: bool,
    /// Exposed to the page as `window.__ff.vars`.
    pub vars: Value,
    pub seek: SeekMode,
    pub network: NetworkPolicy,
    /// Where `<video>` pictures come from.
    pub video: VideoMode,
}

/// What the page offers to seek, reported once it is ready.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageProbe {
    pub has_ff_seek: bool,
    pub timelines: u32,
    pub animations: u32,
    pub media: u32,
    /// Elements with a numeric `data-start` inside a composition root, which
    /// the shim shows and hides by time (0 with seek "function").
    pub clips: u32,
    pub raf_calls: u32,
    pub timer_calls: u32,
    pub unregistered_tweens: u32,
}

/// Things that happened in a page, collected until [`Page::take_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageEvent {
    /// A network request was refused (URL).
    NetworkBlocked(String),
    /// A network request was let through under `allow` (URL).
    NetworkUsed(String),
    /// A request was answered from a mapped local file (URL).
    Mapped(String),
    /// The page tried to load something outside the project (URL).
    OutsideProject(String),
    /// The page used an API that HTML layers do not support and that was
    /// refused (`SharedWorker`, `ServiceWorker`).
    Unsupported(String),
    /// An uncaught exception.
    ScriptError(String),
    /// A browser log entry.
    Console(String),
    /// A file inside the project that the page asked for is not there:
    /// `(path, path of the asking page)`, both project-relative.
    FileMissing(String, String),
    /// A `<video>` element is sought and shows Chrome's own picture because
    /// its clip cannot be decoded outside the browser (see
    /// [`VideoMode::Decoded`]): `(element, reason)`.
    VideoSought(String, String),
}

/// The main-world script context of a frame other than the top one: the
/// session it lives in (the page's, or an out-of-process frame's) and its
/// ids there.
#[derive(Debug, Clone)]
struct FrameContext {
    session: String,
    id: i64,
    unique: Option<String>,
}

#[derive(Default)]
struct StateInner {
    events: Vec<PageEvent>,
    /// Sessions of the page's dedicated workers (and theirs).
    workers: Vec<String>,
    /// Every attached target's session with the session it was attached
    /// from: when a session goes, so do those attached from it.
    parents: Vec<(String, String)>,
    /// Every frame but the top one, in the page's process or its own.
    frames: Vec<FrameContext>,
    loaded: bool,
    /// Whether the entry page has committed in the top frame.
    entered: bool,
    /// Where the top frame went after the entry page.
    navigated: Option<String>,
    crashed: bool,
    /// The tab went away or the connection closed.
    gone: bool,
}

#[derive(Default)]
struct PageState {
    inner: Mutex<StateInner>,
    changed: Condvar,
}

impl PageState {
    fn lock(&self) -> std::sync::MutexGuard<'_, StateInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// An open tab. Dropping it closes the tab.
pub struct Page {
    conn: Arc<Connection>,
    session: String,
    target_id: String,
    timeouts: Timeouts,
    state: Arc<PageState>,
    nav_started: Instant,
    /// A frame timed out: the page may still be busy with that seek.
    poisoned: bool,
    /// The time of the frame this page captures next, if known (see
    /// [`Page::set_next`]).
    next: Option<f64>,
    /// The current seek time (`f64` bits), for workers that start.
    time: Arc<AtomicU64>,
    /// When set, every wait ends early with [`WebError::Cancelled`].
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The page's base URL (with its token) and the server's origin plus
    /// `/`, removed from reported URLs (see [`relative_urls`]).
    base: String,
    origin: String,
    /// The script that starts every new document at the current seek time
    /// (`Page.addScriptToEvaluateOnNewDocument` identifier).
    time_script: Option<String>,
}

/// `text` with the project server's URLs made project-relative: `base`
/// (origin and token) is removed and the bare `origin` becomes `/`, so what
/// is reported does not change from run to run
/// (`http://127.0.0.1:57852/<token>/p.html` becomes `p.html`).
fn relative_urls(text: &str, base: &str, origin: &str) -> String {
    if base.is_empty() {
        return text.to_string();
    }
    let text = text.replace(base, "");
    if origin.is_empty() {
        text
    } else {
        text.replace(origin, "/")
    }
}

impl PageEvent {
    fn map_text(self, f: impl Fn(&str) -> String) -> PageEvent {
        match self {
            PageEvent::NetworkBlocked(t) => PageEvent::NetworkBlocked(f(&t)),
            PageEvent::NetworkUsed(t) => PageEvent::NetworkUsed(f(&t)),
            PageEvent::Mapped(t) => PageEvent::Mapped(f(&t)),
            PageEvent::OutsideProject(t) => PageEvent::OutsideProject(f(&t)),
            PageEvent::Unsupported(t) => PageEvent::Unsupported(f(&t)),
            PageEvent::ScriptError(t) => PageEvent::ScriptError(f(&t)),
            PageEvent::Console(t) => PageEvent::Console(f(&t)),
            PageEvent::FileMissing(p, from) => PageEvent::FileMissing(p, from),
            PageEvent::VideoSought(el, why) => PageEvent::VideoSought(f(&el), f(&why)),
        }
    }
}

/// The scheme, host and port of `base`, plus `/`.
fn origin_of(base: &str) -> String {
    let after_scheme = base.find("://").map(|i| i + 3).unwrap_or(0);
    let slash = base[after_scheme..]
        .find('/')
        .map(|i| after_scheme + i + 1)
        .unwrap_or(base.len());
    base[..slash].to_string()
}

/// How an intercepted request is answered.
#[derive(Debug, PartialEq)]
enum FetchAction {
    Continue,
    Fulfill(PathBuf),
    Fail,
}

/// Decide what happens to a request for `url`. `prefix` is the server's
/// base URL (with token) and `origin` its scheme, host and port plus `/`.
fn classify(
    url: &str,
    prefix: &str,
    origin: &str,
    policy: &NetworkPolicy,
) -> (FetchAction, Option<PageEvent>) {
    if url.starts_with(prefix) {
        return (FetchAction::Continue, None);
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("data:") || lower.starts_with("blob:") || lower.starts_with("about:") {
        return (FetchAction::Continue, None);
    }
    if let Some(file) = policy.map.get(url) {
        return (
            FetchAction::Fulfill(file.clone()),
            Some(PageEvent::Mapped(url.to_string())),
        );
    }
    if lower.starts_with("file:") {
        return (
            FetchAction::Fail,
            Some(PageEvent::OutsideProject(url.to_string())),
        );
    }
    if let Some(path) = url.strip_prefix(origin) {
        // The browser's own favicon probe is not the page's doing.
        if path == "favicon.ico" {
            return (FetchAction::Fail, None);
        }
        return (
            FetchAction::Fail,
            Some(PageEvent::OutsideProject(url.to_string())),
        );
    }
    let network = ["http:", "https:", "ws:", "wss:"]
        .iter()
        .any(|s| lower.starts_with(s));
    if network && policy.allow {
        return (
            FetchAction::Continue,
            Some(PageEvent::NetworkUsed(url.to_string())),
        );
    }
    (
        FetchAction::Fail,
        Some(PageEvent::NetworkBlocked(url.to_string())),
    )
}

/// The `Content-Security-Policy` sent with every project file (and mapped
/// file) when the network is not allowed. It refuses connections (fetch,
/// XHR, WebSocket, EventSource, beacons) and scripts (including
/// `importScripts` and module imports) from anything but the project, the
/// mapped URLs, `data:` and `blob:`, and workers from anything but the
/// project, `data:` and `blob:`. It holds in every worker, which inherits or
/// loads it, also where neither the shim nor request interception reach
/// (shared and service workers). Inline scripts and `eval` stay allowed.
/// Other resource kinds (images, media, fonts, styles) are left to request
/// interception.
pub(crate) fn content_policy(base: &str, policy: &NetworkPolicy) -> Option<String> {
    if policy.allow {
        return None;
    }
    let mut sources = vec![csp_source(base).unwrap_or_else(|| "'self'".to_string())];
    for url in policy.map.keys() {
        if let Some(src) = csp_source(url) {
            if !sources.contains(&src) {
                sources.push(src);
            }
        }
    }
    sources.push("data:".into());
    sources.push("blob:".into());
    let sources = sources.join(" ");
    let project = csp_source(base).unwrap_or_else(|| "'self'".to_string());
    Some(format!(
        "connect-src {sources}; script-src {sources} 'unsafe-inline' 'unsafe-eval'; \
         worker-src {project} blob: data:"
    ))
}

/// A URL as a CSP source expression: query and fragment dropped (CSP matches
/// paths only) and characters that would end or split the expression
/// percent-encoded. `None` for schemes a connection policy cannot name.
fn csp_source(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if !["http://", "https://", "ws://", "wss://"]
        .iter()
        .any(|s| lower.starts_with(s))
    {
        return None;
    }
    let cut = url.find(['?', '#']).unwrap_or(url.len());
    let mut out = String::new();
    for b in url[..cut].bytes() {
        if b.is_ascii_graphic() && b != b';' && b != b',' && b != b'\'' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Some(out)
}

/// The URL of `entry` under `base`, percent-encoding what is not safe in a
/// path.
fn entry_url(base: &str, entry: &str) -> String {
    let mut out = String::from(base);
    for b in entry.trim_start_matches('/').bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=:@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Page {
    pub(crate) fn open(
        browser: &Browser,
        spec: &PageSpec,
        server: &ProjectServer,
    ) -> Result<Page, WebError> {
        let [w, h] = spec.viewport;
        if w == 0 || h == 0 || w > MAX_VIEWPORT || h > MAX_VIEWPORT {
            return Err(WebError::Protocol(format!("invalid viewport {w}x{h}")));
        }
        let conn = Arc::clone(browser.connection());
        let timeouts = browser.timeouts();
        // Setting the tab up is the browser's business (start timeout); the
        // load timeout runs from navigation.
        let budget = timeouts.start;
        // Each tab in a window of its own: on Linux, tabs that share a
        // window are drawn only while they are the window's front tab, so
        // the others got animation frames late and their screenshots never
        // finished (macOS drew them all).
        let created = conn.call(
            "Target.createTarget",
            json!({"url": "about:blank", "background": false, "newWindow": true}),
            None,
            "open",
            budget,
        )?;
        let target_id = created
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| WebError::Protocol("Target.createTarget returned no targetId".into()))?
            .to_string();
        let attached = match conn.call(
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
            None,
            "open",
            budget,
        ) {
            Ok(v) => v,
            Err(e) => {
                let _ = conn.notify("Target.closeTarget", json!({"targetId": target_id}), None);
                return Err(e);
            }
        };
        let session = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                WebError::Protocol("Target.attachToTarget returned no sessionId".into())
            })?
            .to_string();

        let state = Arc::new(PageState::default());
        let time = Arc::new(AtomicU64::new(0f64.to_bits()));
        let csp = content_policy(server.base_url(), &spec.network);
        server.set_content_security_policy(csp.clone());
        let rx = conn.subscribe(&session);
        let base = server.base_url().to_string();
        let origin = origin_of(&base);
        let config = json!({
            "vars": spec.vars,
            "mode": spec.seek.as_str(),
            "network": spec.network.allow,
            "base": base,
            "video": match &spec.video {
                VideoMode::Element => json!({"mode": "element"}),
                VideoMode::Decoded => json!({
                    "mode": "decoded",
                    "endpoint": format!("{base}{}", crate::server::VIDEO_PREFIX),
                }),
                VideoMode::Unavailable(reason) => json!({"mode": "report", "reason": reason}),
            },
        });
        let shim = page_shim(&config);
        {
            let conn = Arc::clone(&conn);
            let state = Arc::clone(&state);
            let session = session.clone();
            let ctx = Intercept {
                policy: spec.network.clone(),
                base: base.clone(),
                origin,
                csp: csp.clone(),
                time: Arc::clone(&time),
                shim: shim.clone(),
                top_frame: target_id.clone(),
            };
            std::thread::Builder::new()
                .name("fastframes-page-events".into())
                .spawn(move || event_loop(rx, &conn, &session, &state, &ctx))
                .map_err(WebError::Io)?;
        }
        // From here on, dropping `page` closes the tab.
        let mut page = Page {
            conn,
            session,
            target_id,
            timeouts,
            state,
            nav_started: Instant::now(),
            poisoned: false,
            next: None,
            time,
            stop: None,
            base: base.clone(),
            origin: origin_of(&base),
            time_script: None,
        };

        let deadline = Instant::now() + budget;
        page.cmd("Page.enable", json!({}), deadline, "open")?;
        page.cmd("Runtime.enable", json!({}), deadline, "open")?;
        page.cmd("Log.enable", json!({}), deadline, "open")?;
        // Animations do not run on their own (the document timeline stands
        // still); each frame sets their time. Otherwise one shorter than the
        // wait before the first seek ended and, without a fill, was no longer
        // among the page's animations to seek.
        page.cmd(
            "Animation.setPlaybackRate",
            stopped_animations(),
            deadline,
            "open",
        )?;
        // WebSockets bypass request interception; their creation is reported
        // through the Network domain.
        page.cmd("Network.enable", network_enable(), deadline, "open")?;
        // Workers and out-of-process frames: attach to them, paused before
        // their first line, so their WebSockets and requests are seen and
        // their clock is virtual (see `attach_child`).
        page.cmd(
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
            deadline,
            "open",
        )?;
        // The shim reports refused or used network APIs through this binding.
        page.cmd(
            "Runtime.addBinding",
            json!({"name": REPORT_BINDING}),
            deadline,
            "open",
        )?;
        page.cmd(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*"}]}),
            deadline,
            "open",
        )?;
        page.cmd(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": w, "height": h, "deviceScaleFactor": 1, "mobile": false}),
            deadline,
            "open",
        )?;
        page.cmd(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
            deadline,
            "open",
        )?;
        for (method, params) in environment() {
            page.cmd(method, params, deadline, "open")?;
        }
        if spec.transparent {
            page.cmd(
                "Emulation.setDefaultBackgroundColorOverride",
                json!({"color": {"r": 0, "g": 0, "b": 0, "a": 0}}),
                deadline,
                "open",
            )?;
        }
        page.cmd(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": shim}),
            deadline,
            "open",
        )?;
        page.state.lock().loaded = false;
        page.nav_started = Instant::now();
        let nav = match page.cmd(
            "Page.navigate",
            json!({"url": entry_url(&base, &spec.entry)}),
            page.nav_started + timeouts.load,
            "load",
        ) {
            Err(WebError::Timeout { .. }) => return Err(WebError::LoadTimeout),
            other => other?,
        };
        if let Some(err) = nav.get("errorText").and_then(Value::as_str) {
            return Err(WebError::Protocol(format!(
                "navigating to {}: {err}",
                spec.entry
            )));
        }
        Ok(page)
    }

    /// Makes every later wait of this page (readiness, seeks, captures) end
    /// within about 50 ms with [`WebError::Cancelled`] once `flag` is set.
    pub fn set_stop(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.stop = Some(flag);
    }

    fn stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|f| f.load(Ordering::SeqCst))
    }

    /// Why the page can no longer be used (or waited for), if it cannot.
    fn broken(&self) -> Option<WebError> {
        if self.stopped() {
            return Some(WebError::Cancelled);
        }
        let s = self.state.lock();
        if let Some(url) = &s.navigated {
            return Some(WebError::Navigated(self.relative(url)));
        }
        if s.crashed {
            return Some(WebError::PageCrashed);
        }
        if s.gone {
            return Some(match self.conn.closed() {
                Some(why) => WebError::BrowserExited(why),
                None => WebError::PageCrashed,
            });
        }
        None
    }

    fn cmd(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
        what: &'static str,
    ) -> Result<Value, WebError> {
        if let Some(e) = self.broken() {
            return Err(e);
        }
        let budget = match what {
            "frame" => self.timeouts.frame,
            "open" => self.timeouts.start,
            _ => self.timeouts.load,
        };
        let pending = self.conn.send(method, params, Some(&self.session))?;
        let r = self
            .conn
            .wait(pending, deadline, what, budget, &|| self.broken());
        // A response error caused by the tab going away reads better as such.
        match r {
            Err(WebError::Protocol(m)) => Err(self.broken().unwrap_or(WebError::Protocol(m))),
            other => other,
        }
    }

    /// `Runtime.evaluate` with promise awaiting; a thrown exception is
    /// returned as `Err(Ok(message))`.
    fn evaluate(
        &mut self,
        expression: &str,
        deadline: Instant,
        what: &'static str,
    ) -> Result<Result<Value, String>, WebError> {
        let v = self.cmd(
            "Runtime.evaluate",
            json!({"expression": expression, "awaitPromise": true, "returnByValue": true}),
            deadline,
            what,
        )?;
        if let Some(ex) = v.get("exceptionDetails") {
            let msg = ex
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| ex.get("text").and_then(Value::as_str))
                .unwrap_or("unknown error");
            let first_line = msg.lines().next().unwrap_or(msg).to_string();
            return Ok(Err(first_line));
        }
        Ok(Ok(v
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null)))
    }

    /// Wait until the page has loaded, its fonts are ready and
    /// `window.__ff.ready` (if any) has resolved, within the load timeout
    /// counted from navigation. Returns what the page offers to seek.
    pub fn wait_ready(&mut self) -> Result<PageProbe, WebError> {
        let r = self.wait_ready_inner();
        self.unless_navigated(r)
    }

    /// `r`, unless the page left itself meanwhile: then
    /// [`WebError::Navigated`]. A seek or load that failed because its
    /// document went away waits for the navigation's event (see
    /// [`navigation_grace`]). A target that went away without navigating
    /// (a page cannot close its own tab, so the renderer or the browser
    /// died) reports that instead.
    fn unless_navigated<T>(&self, r: Result<T, WebError>) -> Result<T, WebError> {
        let grace = match &r {
            Err(e) => navigation_grace(e, &self.timeouts),
            Ok(_) => None,
        };
        let mut s = self.state.lock();
        if let Some(grace) = grace {
            let until = Instant::now() + grace;
            while s.navigated.is_none()
                && !s.gone
                && !s.crashed
                && !self.stopped()
                && Instant::now() < until
            {
                s = self
                    .state
                    .changed
                    .wait_timeout(s, Duration::from_millis(20))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        if s.navigated.is_none() && grace.is_some() && (s.gone || s.crashed) {
            drop(s);
            if let Some(e) = self.broken() {
                return Err(e);
            }
            s = self.state.lock();
        }
        match &s.navigated {
            Some(url) => Err(WebError::Navigated(self.relative(url))),
            None => r,
        }
    }

    fn wait_ready_inner(&mut self) -> Result<PageProbe, WebError> {
        let deadline = self.nav_started + self.timeouts.load;
        {
            let mut s = self.state.lock();
            loop {
                if s.crashed {
                    return Err(WebError::PageCrashed);
                }
                if s.gone {
                    drop(s);
                    return Err(self.broken().unwrap_or(WebError::PageCrashed));
                }
                if s.loaded {
                    break;
                }
                if self.stopped() {
                    return Err(WebError::Cancelled);
                }
                let now = Instant::now();
                if now >= deadline {
                    return Err(WebError::LoadTimeout);
                }
                s = self
                    .state
                    .changed
                    .wait_timeout(s, (deadline - now).min(Duration::from_millis(50)))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        // Media metadata may take at most three quarters of what is left, so
        // a stalled media file does not turn into a load timeout.
        let media_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .saturating_mul(3)
            / 4;
        let v = match self.evaluate(
            &format!("window.__ffShim.ready({media_ms})"),
            deadline,
            "load",
        ) {
            Ok(Ok(v)) => v,
            Ok(Err(msg)) => {
                return Err(WebError::SeekFailed(format!(
                    "the page did not become ready: {}",
                    self.relative(&msg)
                )))
            }
            Err(WebError::Timeout { .. }) => return Err(WebError::LoadTimeout),
            Err(e) => return Err(e),
        };
        let n = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .map(|x| x.min(u32::MAX as u64) as u32)
                .unwrap_or(0)
        };
        Ok(PageProbe {
            has_ff_seek: v
                .get("has_ff_seek")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            timelines: n("timelines"),
            animations: n("animations"),
            media: n("media"),
            clips: n("clips"),
            raf_calls: n("raf_calls"),
            timer_calls: n("timer_calls"),
            unregistered_tweens: n("unregistered_tweens"),
        })
    }

    /// The time of the frame this page will capture after the next one, if
    /// known: decoded video pictures for it are loaded while the next one
    /// is captured. A hint only; captures do not depend on it.
    pub fn set_next(&mut self, t_seconds: Option<f64>) {
        self.next = t_seconds.filter(|t| t.is_finite());
    }

    /// Seek to `t_seconds` of local time and capture the viewport as PNG,
    /// within the frame timeout.
    ///
    /// After a frame timeout the page is unusable (it may still be working
    /// on that seek), and every later capture fails: open a new page.
    pub fn capture(&mut self, t_seconds: f64) -> Result<Vec<u8>, WebError> {
        if self.poisoned {
            return Err(WebError::Protocol(
                "this page timed out on an earlier frame; open a new page".into(),
            ));
        }
        let r = self.capture_inner(t_seconds);
        let r = self.unless_navigated(r);
        if matches!(
            r,
            Err(WebError::Timeout { .. } | WebError::Cancelled | WebError::Navigated(_))
        ) {
            self.poisoned = true;
        }
        r
    }

    fn capture_inner(&mut self, t_seconds: f64) -> Result<Vec<u8>, WebError> {
        if !t_seconds.is_finite() {
            return Err(WebError::SeekFailed(format!("invalid time {t_seconds}")));
        }
        let deadline = Instant::now() + self.timeouts.frame;
        let t = serde_json::to_string(&t_seconds).map_err(|e| WebError::Protocol(e.to_string()))?;
        self.time.store(t_seconds.to_bits(), Ordering::SeqCst);
        self.start_new_documents_at(&t, deadline)?;
        let mut seen = {
            let s = self.state.lock();
            (s.workers.clone(), s.frames.clone())
        };
        self.set_others_time(&seen.0, &seen.1, &t, deadline)?;
        let next = match self.next {
            Some(n) => serde_json::to_string(&n).unwrap_or_else(|_| "null".into()),
            None => "null".into(),
        };
        let r = self.evaluate(
            &format!("window.__ffShim.frame({t}, false, {next})"),
            deadline,
            "frame",
        )?;
        match r {
            Ok(_) => {}
            Err(msg) => return Err(WebError::SeekFailed(self.relative(&msg))),
        }
        // Frames and workers the seek created: seek them too, then let the
        // page settle with what they drew (a few rounds, for frames that
        // create frames).
        for _ in 0..MAX_LATE_ROUNDS {
            let (workers, frames) = {
                let s = self.state.lock();
                let workers: Vec<String> = s
                    .workers
                    .iter()
                    .filter(|w| !seen.0.contains(w))
                    .cloned()
                    .collect();
                let frames: Vec<FrameContext> = s
                    .frames
                    .iter()
                    .filter(|f| {
                        !seen
                            .1
                            .iter()
                            .any(|o| o.session == f.session && o.id == f.id)
                    })
                    .cloned()
                    .collect();
                (workers, frames)
            };
            if workers.is_empty() && frames.is_empty() {
                break;
            }
            self.set_others_time(&workers, &frames, &t, deadline)?;
            if let Err(msg) = self.evaluate("window.__ffShim.settle()", deadline, "frame")? {
                return Err(WebError::SeekFailed(self.relative(&msg)));
            }
            seen.0.extend(workers);
            seen.1.extend(frames);
        }
        let shot = self.cmd(
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "fromSurface": true,
                "captureBeyondViewport": false,
                "optimizeForSpeed": true,
            }),
            deadline,
            "frame",
        )?;
        let data = shot
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| WebError::Protocol("Page.captureScreenshot returned no data".into()))?;
        b64::decode(data).map_err(WebError::Protocol)
    }

    /// Sets the time `t` (seconds, as JSON) in every worker and in every
    /// frame but the top one, waiting until each has done so (a frame also
    /// renders twice with it), so that what the top frame's seek asks of
    /// them is answered at that time and with numbers that depend only on
    /// it. A target that went away meanwhile is skipped; one that does not
    /// answer by `deadline` is a frame timeout.
    fn set_others_time(
        &mut self,
        workers: &[String],
        frames: &[FrameContext],
        t: &str,
        deadline: Instant,
    ) -> Result<(), WebError> {
        let mut pending = Vec::new();
        for w in workers {
            let expression = WORKER_SET_TIME.replace("{t}", t);
            let p = self.conn.send(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true}),
                Some(w),
            )?;
            pending.push((p, w.clone(), None));
        }
        for f in frames {
            let mut params = json!({
                "expression": FRAME_SET_TIME.replace("{t}", t),
                "awaitPromise": true,
                "returnByValue": true,
            });
            match &f.unique {
                Some(u) => params["uniqueContextId"] = json!(u),
                None => params["contextId"] = json!(f.id),
            }
            let p = self
                .conn
                .send("Runtime.evaluate", params, Some(&f.session))?;
            pending.push((p, f.session.clone(), Some(f.id)));
        }
        for (p, session, context) in pending {
            // A target that goes away while it is asked never answers.
            let gone = || {
                let s = self.state.lock();
                let here = match context {
                    None => s.workers.contains(&session),
                    Some(id) => s.frames.iter().any(|f| f.session == session && f.id == id),
                };
                (!here).then(|| WebError::Protocol("the target went away".into()))
            };
            match self
                .conn
                .wait(p, deadline, "frame", self.timeouts.frame, &|| {
                    self.broken().or_else(gone)
                }) {
                Ok(_) | Err(WebError::Protocol(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Makes every document that starts from now on (an iframe the seek
    /// creates) begin at time `t` (seconds, as JSON) before its own scripts
    /// run, replacing the script registered for the previous seek.
    fn start_new_documents_at(&mut self, t: &str, deadline: Instant) -> Result<(), WebError> {
        if let Some(id) = self.time_script.take() {
            self.cmd(
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({ "identifier": id }),
                deadline,
                "frame",
            )?;
        }
        let r = self.cmd(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": format!("self.__ffShim && self.__ffShim.setTime({t});") }),
            deadline,
            "frame",
        )?;
        self.time_script = r["identifier"].as_str().map(str::to_string);
        Ok(())
    }

    /// Everything recorded since the last call.
    pub fn take_events(&mut self) -> Vec<PageEvent> {
        let events = std::mem::take(&mut self.state.lock().events);
        events
            .into_iter()
            .map(|e| e.map_text(|t| self.relative(t)))
            .collect()
    }

    /// `text` with the server's URLs made project-relative.
    fn relative(&self, text: &str) -> String {
        relative_urls(text, &self.base, &self.origin)
    }
}

/// How long a failed load or seek waits for the event of a navigation that
/// may have caused it: as long as a frame may take when the error itself says
/// the document went away (the event can lag far behind it on a busy
/// machine), a moment for other errors that a navigation can cause, and not
/// at all for the rest.
fn navigation_grace(e: &WebError, timeouts: &Timeouts) -> Option<Duration> {
    let says_left = |m: &str| {
        m.contains("navigated or closed")
            || m.contains("Execution context was destroyed")
            || m.contains("Cannot find context with specified id")
    };
    match e {
        WebError::Protocol(m) | WebError::SeekFailed(m) if says_left(m) => Some(timeouts.frame),
        WebError::Protocol(_) | WebError::SeekFailed(_) | WebError::PageCrashed => {
            Some(SHORT_NAVIGATION_GRACE)
        }
        _ => None,
    }
}

/// The wait for a navigation's event after an error that does not name one.
const SHORT_NAVIGATION_GRACE: Duration = Duration::from_millis(300);

impl Drop for Page {
    fn drop(&mut self) {
        self.conn.unsubscribe(&self.session);
        let _ = self.conn.notify(
            "Target.closeTarget",
            json!({"targetId": self.target_id}),
            None,
        );
        let mut s = self.state.lock();
        s.gone = true;
        drop(s);
        self.state.changed.notify_all();
    }
}

/// The event for a request to `url` that left the page's part of the
/// project server, refused or (with `allowed`) let through. A `file:` URL,
/// and a URL on the project server's origin outside the page's prefix (a
/// `..` that climbed out, another page's token), is always a path outside
/// the project, whatever refused it. `ctx` is `(origin, prefix)` of the
/// page's server.
fn request_event(url: String, allowed: bool, ctx: (&str, &str)) -> PageEvent {
    let (origin, prefix) = ctx;
    let on_server = !origin.is_empty() && url.starts_with(origin) && !url.starts_with(prefix);
    if url.trim_start().to_ascii_lowercase().starts_with("file:") || on_server {
        PageEvent::OutsideProject(url)
    } else if allowed {
        PageEvent::NetworkUsed(url)
    } else {
        PageEvent::NetworkBlocked(url)
    }
}

/// The `file:` URL in a browser log entry about a refused local resource
/// ("Fetch API cannot load file:///x. URL scheme \"file\" is not supported.",
/// "Failed to load 'file:///x'", ...), if any.
fn file_url_in(text: &str) -> Option<String> {
    let at = text.find("file:")?;
    let url: String = text[at..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '\'' | '"' | ')' | ','))
        .collect();
    let url = url.trim_end_matches('.').to_string();
    (url.len() > "file:".len()).then_some(url)
}

fn push_event(state: &PageState, e: PageEvent) {
    let mut s = state.lock();
    // Keep one copy of each refusal; a page retrying a URL adds nothing.
    let dedupe = !matches!(e, PageEvent::ScriptError(_) | PageEvent::Console(_));
    if dedupe && s.events.contains(&e) {
        return;
    }
    // Bound memory for chatty pages.
    if s.events.len() < 10_000 {
        s.events.push(e);
    }
}

/// The URL in Chrome's log entry for a request the content security policy
/// refused: "Connecting to '<url>' violates the following Content Security
/// Policy directive ...", "Loading the script '<url>' violates ...", and the
/// older "Refused to load the script '<url>' because it violates ..." and
/// "Refused to create a worker from '<url>' because ...".
fn csp_refused_url(text: &str) -> Option<String> {
    let rest = if let Some(r) = text.strip_prefix("Loading the ") {
        // "Loading the <kind> '<url>' violates ..."
        let (kind, r) = r.split_once(" '")?;
        if kind.contains('\'') {
            return None;
        }
        r
    } else {
        [
            "Connecting to '",
            "Refused to load the script '",
            "Refused to create a worker from '",
        ]
        .iter()
        .find_map(|p| text.strip_prefix(p))?
    };
    let (url, tail) = rest.split_once('\'')?;
    tail.contains("Content Security Policy")
        .then(|| url.to_string())
}

/// What the event thread needs to answer intercepted requests.
struct Intercept {
    policy: NetworkPolicy,
    /// The server's base URL (with token).
    base: String,
    /// The server's origin plus `/`.
    origin: String,
    /// The policy sent with mapped files too.
    csp: Option<String>,
    /// The page's current seek time (`f64` bits).
    time: Arc<AtomicU64>,
    /// The page shim, also installed in out-of-process frames.
    shim: String,
    /// The top frame's id (the page target's id).
    top_frame: String,
}

fn event_loop(
    rx: Receiver<Value>,
    conn: &Connection,
    session: &str,
    state: &PageState,
    ctx: &Intercept,
) {
    let policy = &ctx.policy;
    let server = (ctx.origin.as_str(), ctx.base.as_str());
    while let Ok(msg) = rx.recv() {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        // The page's own session, or that of one of its frames or workers.
        let from = msg
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or(session)
            .to_string();
        let own = from == session;
        match method {
            "Fetch.requestPaused" => handle_request(conn, &from, state, ctx, &params),
            "Page.loadEventFired" if own => {
                state.lock().loaded = true;
                state.changed.notify_all();
            }
            // A document in the top frame after the entry page: the page
            // left itself (a link, a `location` change, a form, a download
            // Chrome turned into a navigation), also while it was loading.
            // A refused one commits Chrome's error page, whose
            // `unreachableUrl` names the target. The tab's first
            // `about:blank` is no page.
            "Page.frameNavigated" if own => {
                let frame = &params["frame"];
                let top = frame["parentId"].as_str().is_none_or(str::is_empty);
                let url = frame["unreachableUrl"]
                    .as_str()
                    .filter(|u| !u.is_empty())
                    .or(frame["url"].as_str())
                    .unwrap_or("")
                    .to_string();
                let mut s = state.lock();
                if top && url != "about:blank" {
                    if !s.entered {
                        s.entered = true;
                    } else if s.navigated.is_none() {
                        s.navigated = Some(url);
                        drop(s);
                        state.changed.notify_all();
                    }
                }
            }
            "Runtime.bindingCalled" if params["name"] == REPORT_BINDING => {
                let report: Value = serde_json::from_str(params["payload"].as_str().unwrap_or(""))
                    .unwrap_or_default();
                let url = report["url"].as_str().unwrap_or("").to_string();
                match report["kind"].as_str() {
                    Some("blocked") => push_event(state, request_event(url, false, server)),
                    Some("used") => push_event(state, request_event(url, true, server)),
                    Some("unsupported") => push_event(state, PageEvent::Unsupported(url)),
                    Some("video") => {
                        let reason = report["reason"].as_str().unwrap_or("").to_string();
                        push_event(state, PageEvent::VideoSought(url, reason));
                    }
                    _ => {}
                }
            }
            "Network.webSocketCreated" => {
                // The shim refuses sockets before they exist when the
                // network is off; this catches any it could not guard (for
                // example from a worker of this page).
                let url = params["url"].as_str().unwrap_or("").to_string();
                push_event(state, request_event(url, policy.allow, server));
            }
            "Runtime.exceptionThrown" => {
                let d = &params["exceptionDetails"];
                let text = d["exception"]["description"]
                    .as_str()
                    .or_else(|| d["text"].as_str())
                    .unwrap_or("uncaught exception");
                push_event(state, PageEvent::ScriptError(text.to_string()));
            }
            "Log.entryAdded" => {
                let text = params["entry"]["text"].as_str().unwrap_or("");
                const LOCAL: &str = "Not allowed to load local resource";
                if let Some(at) = text.find(LOCAL) {
                    // "Not allowed to load local resource: file:///etc/hosts";
                    // the entry's own `url` is the page, not the resource.
                    let rest = text[at + LOCAL.len()..].trim_start_matches(':').trim();
                    let url = if rest.is_empty() { text } else { rest };
                    push_event(state, PageEvent::OutsideProject(url.to_string()));
                } else if let Some(url) = csp_refused_url(text) {
                    // Our policy refused a request, possibly from a worker
                    // the shim does not run in. With the network allowed
                    // there is no such policy: the page's own refused it.
                    if !policy.allow {
                        push_event(state, request_event(url, false, server));
                    } else if let Some(file) = file_url_in(&url) {
                        push_event(state, PageEvent::OutsideProject(file));
                    } else {
                        push_event(state, PageEvent::Console(text.to_string()));
                    }
                } else if let Some(file) = file_url_in(text).filter(|_| {
                    text.contains("cannot load")
                        || text.contains("Failed to load")
                        || text.contains("scheme")
                }) {
                    // fetch()/XHR of a file: URL, refused by the browser itself.
                    push_event(state, PageEvent::OutsideProject(file));
                } else if text.contains("Refused to connect because it violates") {
                    // The same refusal, as repeated by fetch().
                } else if !text.contains("ERR_BLOCKED_BY_CLIENT") {
                    push_event(state, PageEvent::Console(text.to_string()));
                }
            }
            "Runtime.executionContextCreated" => {
                let c = &params["context"];
                let aux = &c["auxData"];
                let top = own && aux["frameId"].as_str() == Some(ctx.top_frame.as_str());
                if aux["isDefault"] == true && !top {
                    if let Some(id) = c["id"].as_i64() {
                        state.lock().frames.push(FrameContext {
                            session: from.clone(),
                            id,
                            unique: c["uniqueId"].as_str().map(str::to_string),
                        });
                    }
                }
            }
            "Runtime.executionContextDestroyed" => {
                let id = params["executionContextId"].as_i64();
                state
                    .lock()
                    .frames
                    .retain(|f| !(f.session == from && Some(f.id) == id));
            }
            "Runtime.executionContextsCleared" => {
                state.lock().frames.retain(|f| f.session != from);
            }
            "Inspector.targetCrashed" if own => {
                state.lock().crashed = true;
                state.changed.notify_all();
            }
            "Target.attachedToTarget" => {
                if let Some(child) = params["sessionId"].as_str() {
                    let info = &params["targetInfo"];
                    let mut st = state.lock();
                    st.parents.push((child.to_string(), from.clone()));
                    if info["type"] == "worker" {
                        st.workers.push(child.to_string());
                    }
                    drop(st);
                    attach_child(conn, session, child, info, ctx);
                }
            }
            "Target.detachedFromTarget" => match params["sessionId"].as_str() {
                Some(s) if s != session => {
                    let mut st = state.lock();
                    let mut gone = vec![s.to_string()];
                    let mut i = 0;
                    while i < gone.len() {
                        let parent = gone[i].clone();
                        gone.extend(
                            st.parents
                                .iter()
                                .filter(|(_, p)| *p == parent)
                                .map(|(c, _)| c.clone()),
                        );
                        st.parents.retain(|(_, p)| *p != parent);
                        i += 1;
                    }
                    st.parents.retain(|(c, _)| !gone.contains(c));
                    st.workers.retain(|w| !gone.contains(w));
                    st.frames.retain(|f| !gone.contains(&f.session));
                    drop(st);
                    for g in &gone {
                        conn.unalias(g);
                    }
                }
                _ => {
                    state.lock().gone = true;
                    state.changed.notify_all();
                }
            },
            _ => {}
        }
    }
    // The connection closed or the page was dropped.
    state.lock().gone = true;
    state.changed.notify_all();
}

/// A target of this page was auto-attached (a worker or an out-of-process
/// frame, or one of theirs): it waits before its first line until resumed.
/// Route its events here, watch its WebSockets, attach to its own targets;
/// give a frame what the page has (the report binding, request
/// interception, the shim with its clock) and a worker the virtual clock;
/// then resume it. Every command is sent without waiting, in order, and the
/// resume is sent whatever happened before it, so a target that exits at
/// once or refuses a command is never left paused.
fn attach_child(conn: &Connection, session: &str, child: &str, info: &Value, ctx: &Intercept) {
    conn.alias(child, session);
    let _ = conn.notify("Network.enable", network_enable(), Some(child));
    if info["type"] == "iframe" {
        let _ = conn.notify(
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
            Some(child),
        );
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Runtime.enable", json!({})),
            ("Log.enable", json!({})),
            ("Animation.setPlaybackRate", stopped_animations()),
            ("Runtime.addBinding", json!({"name": REPORT_BINDING})),
            ("Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]})),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": ctx.shim}),
            ),
        ]
        .into_iter()
        .chain(environment())
        {
            let _ = conn.notify(method, params, Some(child));
        }
    } else if info["type"] == "worker" {
        let _ = conn.notify(
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
            Some(child),
        );
        let t = f64::from_bits(ctx.time.load(Ordering::SeqCst));
        let _ = conn.notify(
            "Runtime.evaluate",
            json!({"expression": worker_clock(t), "silent": true}),
            Some(child),
        );
    }
    let _ = conn.notify("Runtime.runIfWaitingForDebugger", json!({}), Some(child));
}

fn handle_request(
    conn: &Connection,
    session: &str,
    state: &PageState,
    ctx: &Intercept,
    params: &Value,
) {
    let Some(id) = params["requestId"].as_str() else {
        return;
    };
    let url = params["request"]["url"].as_str().unwrap_or("");
    let (action, event) = classify(url, &ctx.base, &ctx.origin, &ctx.policy);
    let fail = || {
        let _ = conn.notify(
            "Fetch.failRequest",
            json!({"requestId": id, "errorReason": "BlockedByClient"}),
            Some(session),
        );
    };
    match action {
        FetchAction::Continue => {
            let _ = conn.notify(
                "Fetch.continueRequest",
                json!({"requestId": id}),
                Some(session),
            );
        }
        FetchAction::Fail => fail(),
        FetchAction::Fulfill(path) => {
            let body = std::fs::metadata(&path)
                .ok()
                .filter(|m| m.is_file() && m.len() <= MAX_MAPPED_FILE)
                .and_then(|_| std::fs::read(&path).ok());
            match body {
                Some(bytes) => {
                    let mut headers = vec![
                        json!({"name": "Content-Type", "value": mime_for(&path)}),
                        json!({"name": "Access-Control-Allow-Origin", "value": "*"}),
                        json!({"name": "Cache-Control", "value": "no-store"}),
                    ];
                    if let Some(csp) = &ctx.csp {
                        headers.push(json!({"name": "Content-Security-Policy", "value": csp}));
                    }
                    let _ = conn.notify(
                        "Fetch.fulfillRequest",
                        json!({
                            "requestId": id,
                            "responseCode": 200,
                            "responseHeaders": headers,
                            "body": b64::encode(&bytes),
                        }),
                        Some(session),
                    );
                }
                None => {
                    fail();
                    push_event(
                        state,
                        PageEvent::Console(format!(
                            "could not read {} mapped for {url}",
                            path.display()
                        )),
                    );
                    return;
                }
            }
        }
    }
    if let Some(e) = event {
        push_event(state, e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "http://127.0.0.1:4000/0123456789abcdef0123456789abcdef/";
    const ORIGIN: &str = "http://127.0.0.1:4000/";

    #[test]
    fn an_error_that_says_the_target_left_waits_for_the_navigation_as_long_as_a_frame() {
        let t = Timeouts::scaled(4.0);
        let left = WebError::Protocol(
            "DevTools protocol error: Inspected target navigated or closed".into(),
        );
        assert_eq!(navigation_grace(&left, &t), Some(t.frame));
        let destroyed = WebError::SeekFailed("Execution context was destroyed.".into());
        assert_eq!(navigation_grace(&destroyed, &t), Some(t.frame));
        let other = WebError::Protocol("DevTools protocol error: Something else".into());
        assert_eq!(navigation_grace(&other, &t), Some(SHORT_NAVIGATION_GRACE));
        assert_eq!(
            navigation_grace(&WebError::PageCrashed, &t),
            Some(SHORT_NAVIGATION_GRACE)
        );
        assert_eq!(navigation_grace(&WebError::LoadTimeout, &t), None);
    }

    #[test]
    fn classify_routes_every_kind_of_url() {
        let mut policy = NetworkPolicy::default();
        policy
            .map
            .insert("https://cdn.test/a.js".into(), PathBuf::from("/tmp/a.js"));
        let c = |u: &str, p: &NetworkPolicy| classify(u, BASE, ORIGIN, p);
        assert_eq!(
            c(&format!("{BASE}x/y.css"), &policy),
            (FetchAction::Continue, None)
        );
        assert_eq!(c("data:text/plain,hi", &policy).0, FetchAction::Continue);
        assert_eq!(c("blob:http://x/1", &policy).0, FetchAction::Continue);
        assert_eq!(
            c("https://cdn.test/a.js", &policy),
            (
                FetchAction::Fulfill(PathBuf::from("/tmp/a.js")),
                Some(PageEvent::Mapped("https://cdn.test/a.js".into()))
            )
        );
        // Mapping is exact: a query string is a different URL.
        assert_eq!(
            c("https://cdn.test/a.js?v=2", &policy).1,
            Some(PageEvent::NetworkBlocked(
                "https://cdn.test/a.js?v=2".into()
            ))
        );
        assert_eq!(
            c("file:///etc/hosts", &policy),
            (
                FetchAction::Fail,
                Some(PageEvent::OutsideProject("file:///etc/hosts".into()))
            )
        );
        assert_eq!(
            c("http://127.0.0.1:4000/outside.png", &policy).1,
            Some(PageEvent::OutsideProject(
                "http://127.0.0.1:4000/outside.png".into()
            ))
        );
        assert_eq!(
            c("http://127.0.0.1:4000/favicon.ico", &policy),
            (FetchAction::Fail, None)
        );
        assert_eq!(
            c("wss://x.test/s", &policy),
            (
                FetchAction::Fail,
                Some(PageEvent::NetworkBlocked("wss://x.test/s".into()))
            )
        );
        policy.allow = true;
        assert_eq!(
            c("https://x.test/a", &policy),
            (
                FetchAction::Continue,
                Some(PageEvent::NetworkUsed("https://x.test/a".into()))
            )
        );
        // Allowing the network never opens the project origin or files.
        assert_eq!(
            c("http://127.0.0.1:4000/../x", &policy).0,
            FetchAction::Fail
        );
        assert_eq!(c("file:///x", &policy).0, FetchAction::Fail);
        assert_eq!(c("chrome://settings", &policy).0, FetchAction::Fail);
    }

    #[test]
    fn content_policy_names_the_project_and_mapped_urls() {
        let mut policy = NetworkPolicy::default();
        policy.map.insert(
            "https://cdn.test/lib.js?v=1;x".into(),
            PathBuf::from("/tmp/lib.js"),
        );
        policy
            .map
            .insert("https://cdn.test/a b.js".into(), PathBuf::from("/tmp/a.js"));
        assert_eq!(
            content_policy(BASE, &policy).unwrap(),
            format!(
                "connect-src {BASE} https://cdn.test/a%20b.js https://cdn.test/lib.js data: blob:; \
                 script-src {BASE} https://cdn.test/a%20b.js https://cdn.test/lib.js data: blob: \
                 'unsafe-inline' 'unsafe-eval'; worker-src {BASE} blob: data:"
            )
        );
        policy.allow = true;
        assert_eq!(content_policy(BASE, &policy), None);
    }

    #[test]
    fn entry_urls_are_percent_encoded() {
        assert_eq!(
            entry_url(BASE, "a b/ü.html"),
            format!("{BASE}a%20b/%C3%BC.html")
        );
        assert_eq!(entry_url(BASE, "/index.html"), format!("{BASE}index.html"));
        assert_eq!(entry_url(BASE, "q?.html"), format!("{BASE}q%3F.html"));
    }

    #[test]
    fn shim_has_one_config_slot() {
        assert_eq!(SHIM.matches("__FF_CONFIG__").count(), 1);
        assert_eq!(SHIM.matches("__FF_CLOCK__").count(), 1);
        assert!(!CLOCK.contains("__FF_"));
        let shim = page_shim(&json!({"vars": {}}));
        assert!(!shim.contains("__FF_CLOCK__") && !shim.contains("__FF_CONFIG__"));
    }

    #[test]
    fn worker_clock_starts_at_the_given_time() {
        assert!(worker_clock(2.5).contains(".set(2.5)"));
        assert!(worker_clock(0.0).contains(".set(0.0)"));
        assert!(worker_clock(f64::NAN).contains(".set(0.0)"));
    }

    #[test]
    fn reported_urls_are_project_relative() {
        let base = "http://127.0.0.1:57852/tok123/";
        let origin = origin_of(base);
        assert_eq!(origin, "http://127.0.0.1:57852/");
        assert_eq!(
            relative_urls(
                "Error: x\n    at http://127.0.0.1:57852/tok123/p.html:3:9",
                base,
                &origin
            ),
            "Error: x\n    at p.html:3:9"
        );
        assert_eq!(
            relative_urls("http://127.0.0.1:57852/outside.txt", base, &origin),
            "/outside.txt"
        );
        assert_eq!(
            relative_urls("https://example.invalid/a", base, &origin),
            "https://example.invalid/a"
        );
    }

    #[test]
    fn file_urls_are_outside_the_project_however_refused() {
        const NO_SERVER: (&str, &str) = ("", "");
        let server = ("http://127.0.0.1:9/", "http://127.0.0.1:9/tok/");
        for allowed in [false, true] {
            assert_eq!(
                request_event("http://127.0.0.1:9/outside.js".into(), allowed, server),
                PageEvent::OutsideProject("http://127.0.0.1:9/outside.js".into())
            );
            assert_eq!(
                request_event("http://127.0.0.1:9/other/x.js".into(), allowed, server),
                PageEvent::OutsideProject("http://127.0.0.1:9/other/x.js".into())
            );
        }
        assert_eq!(
            request_event("http://127.0.0.1:10/x.js".into(), false, server),
            PageEvent::NetworkBlocked("http://127.0.0.1:10/x.js".into())
        );
        assert_eq!(
            request_event("file:///etc/hosts".into(), false, NO_SERVER),
            PageEvent::OutsideProject("file:///etc/hosts".into())
        );
        assert_eq!(
            request_event("FILE:///etc/hosts".into(), true, NO_SERVER),
            PageEvent::OutsideProject("FILE:///etc/hosts".into())
        );
        assert_eq!(
            request_event("https://x.test/".into(), false, NO_SERVER),
            PageEvent::NetworkBlocked("https://x.test/".into())
        );
        assert_eq!(
            request_event("https://x.test/".into(), true, NO_SERVER),
            PageEvent::NetworkUsed("https://x.test/".into())
        );
        assert_eq!(
            file_url_in(
                "Fetch API cannot load file:///etc/hosts. URL scheme \"file\" is not supported."
            ),
            Some("file:///etc/hosts".into())
        );
        assert_eq!(
            file_url_in("Connecting to 'file:///etc/passwd' violates the following"),
            Some("file:///etc/passwd".into())
        );
        assert_eq!(file_url_in("nothing here"), None);
    }

    #[test]
    fn csp_refusals_are_parsed() {
        assert_eq!(
            csp_refused_url(
                "Refused to load the script 'http://x.test/a.js' because it violates the \
                 following Content Security Policy directive: \"script-src ...\"."
            ),
            Some("http://x.test/a.js".to_string())
        );
        assert_eq!(
            csp_refused_url(
                "Connecting to 'ws://x.test/' violates the following Content Security Policy directive"
            ),
            Some("ws://x.test/".to_string())
        );
        assert_eq!(
            csp_refused_url(
                "Loading the script 'http://x.test/b.js' violates the following Content \
                 Security Policy directive: \"script-src 'self'\". The action has been blocked."
            ),
            Some("http://x.test/b.js".to_string())
        );
        assert_eq!(
            csp_refused_url(
                "Refused to execute inline script because it violates the following Content \
                 Security Policy directive: \"script-src 'self'\"."
            ),
            None
        );
    }
}
