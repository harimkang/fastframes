//! A loopback HTTP server confined to one document directory.
//!
//! Pages are served from `http://127.0.0.1:<port>/<token>/<path>`, where the
//! token is 32 random hex digits. Only GET and HEAD are supported, with single
//! byte ranges, `Cache-Control: no-store` and no keep-alive. Every request that
//! would resolve outside the directory (`..`, encoded `%2e%2e` or slashes,
//! absolute paths, symlinks leading out, other prefixes) is answered 404 and
//! recorded in [`ProjectServer::violations`].
//!
//! [`ProjectServer::scope`] gives another handle on the same server with its
//! own token: pages opened through it are served under that token, and the
//! files served and the violations of their requests are recorded for that
//! scope (and the server's totals). A refused request names its scope by the
//! token in its path or, when the path left every token (`/../x`), in its
//! `Referer`; a request with neither counts only in the totals.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use crate::video::{bmp_header, info_json, refusal_json, VideoFrames};

/// The value [`ProjectServer::served`] gives a requested file that does not
/// exist (inside the directory).
pub const ABSENT: &str = "absent";

/// The value [`ProjectServer::served`] gives a requested file that exists
/// but could not be read.
pub const UNREADABLE: &str = "unreadable";

/// What a file is now, as [`ProjectServer::served`] records it: the SHA-256
/// hex of its contents, [`ABSENT`] or [`UNREADABLE`].
pub fn file_state(path: &Path) -> String {
    if std::fs::symlink_metadata(path).is_err() {
        return ABSENT.to_string();
    }
    sha256_file(path).unwrap_or_else(|_| UNREADABLE.to_string())
}

/// Most connections handled at once.
const MAX_CONNECTIONS: usize = 32;
/// Longest time a client may take to send its request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest request head accepted.
const MAX_HEAD: usize = 16 * 1024;

static TOKEN_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// The loopback file server for one document directory, or a scope of it
/// (see [`ProjectServer::scope`]). Dropping the server itself stops it;
/// dropping a scope does not.
pub struct ProjectServer {
    base_url: String,
    addr: SocketAddr,
    shared: Arc<Shared>,
    /// What this handle records; for the server itself, everything.
    record: Arc<Record>,
    token: String,
    thread: Option<JoinHandle<()>>,
}

/// Files served and refused requests, of one scope or of the whole server.
#[derive(Default)]
struct Record {
    served: Mutex<BTreeMap<String, String>>,
    violations: Mutex<Vec<String>>,
    /// A file that was served with different contents at different times
    /// (it changed while the pages were open), the first one found.
    changed: Mutex<Option<String>>,
    /// Files inside the root that a page asked for and that are not there:
    /// (path, the asking page's path), one entry per path.
    missing: Mutex<Vec<(String, String)>>,
    /// Requests for other hosts, sent to the server as a proxy.
    proxied: Mutex<Vec<String>>,
}

/// The most missing files one record keeps.
const MAX_MISSING: usize = 10_000;

impl Record {
    fn note_missing(&self, rel: &str, page: &str) {
        let mut m = lock(&self.missing);
        if m.len() < MAX_MISSING && !m.iter().any(|(p, _)| p == rel) {
            m.push((rel.to_string(), page.to_string()));
        }
    }

    fn mark_changed(&self, rel: &str) {
        lock(&self.changed).get_or_insert_with(|| rel.to_string());
    }

    fn serve(&self, rel: &str, hash: &str) {
        let mut served = lock(&self.served);
        if let Some(old) = served.insert(rel.to_string(), hash.to_string()) {
            if old != hash {
                self.mark_changed(rel);
            }
        }
    }
}

struct Shared {
    root: PathBuf,
    /// `127.0.0.1:<port>`.
    addr: String,
    stop: AtomicBool,
    /// The whole server's record.
    all: Arc<Record>,
    /// Token -> the record of its scope (the server's own token included).
    scopes: Mutex<HashMap<String, Arc<Record>>>,
    active: Mutex<usize>,
    slot_free: Condvar,
    /// `Content-Security-Policy` sent with every file, if any.
    csp: Mutex<Option<String>>,
    /// Where video pictures come from (see [`crate::video`]), if anywhere.
    video: Mutex<Option<VideoSource>>,
}

/// A [`VideoFrames`] provider and the mapped URLs it may decode.
#[derive(Clone)]
struct VideoSource {
    frames: Arc<dyn VideoFrames>,
    map: BTreeMap<String, PathBuf>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ProjectServer {
    /// Serve `root` (which must be an existing directory) on a random
    /// loopback port.
    pub fn start(root: &Path) -> io::Result<ProjectServer> {
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a directory", root.display()),
            ));
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let token = random_token();
        let prefix = format!("/{token}/");
        let all = Arc::new(Record::default());
        let mut scopes = HashMap::new();
        scopes.insert(token.clone(), Arc::clone(&all));
        let shared = Arc::new(Shared {
            root,
            addr: addr.to_string(),
            stop: AtomicBool::new(false),
            all: Arc::clone(&all),
            scopes: Mutex::new(scopes),
            active: Mutex::new(0),
            slot_free: Condvar::new(),
            csp: Mutex::new(None),
            video: Mutex::new(None),
        });
        let sh = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("fastframes-project-server".into())
            .spawn(move || accept_loop(listener, sh))?;
        Ok(ProjectServer {
            base_url: format!("http://{addr}{prefix}"),
            addr,
            shared,
            record: all,
            token,
            thread: Some(thread),
        })
    }

    /// A new scope of this server: the same directory under its own token,
    /// with its own record of served files and violations. The scope stops
    /// being served when it is dropped; the server keeps running.
    pub fn scope(&self) -> ProjectServer {
        let token = random_token();
        let record = Arc::new(Record::default());
        lock(&self.shared.scopes).insert(token.clone(), Arc::clone(&record));
        ProjectServer {
            base_url: format!("http://{}/{token}/", self.addr),
            addr: self.addr,
            shared: Arc::clone(&self.shared),
            record,
            token,
            thread: None,
        }
    }

    /// `127.0.0.1:<port>`.
    pub fn address(&self) -> String {
        self.addr.to_string()
    }

    /// Requests the server refused because they were for another host:
    /// the browser sent them to the server as its proxy (see
    /// [`ChromeConfig::proxy`](crate::ChromeConfig::proxy)). Each URL once,
    /// at most 10 000.
    pub fn proxied(&self) -> Vec<String> {
        lock(&self.record.proxied).clone()
    }

    /// `http://127.0.0.1:<port>/<token>/`, ending with a slash.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The canonical directory being served.
    pub fn root(&self) -> &Path {
        &self.shared.root
    }

    /// Every file served so far: path relative to the root (with `/`
    /// separators) to SHA-256 hex of its content.
    /// For a scope, only what its pages were served.
    pub fn served(&self) -> BTreeMap<String, String> {
        lock(&self.record.served).clone()
    }

    /// Like [`ProjectServer::served`], but `None` when some file was served
    /// with different contents at different times (or changed while it was
    /// being sent): what the pages saw is then no single version of the
    /// files.
    pub fn served_consistently(&self) -> Option<BTreeMap<String, String>> {
        let served = self.served();
        self.changed_file().is_none().then_some(served)
    }

    /// A file that was served with different contents at different times,
    /// or that changed while it was being sent, if any (the first found).
    pub fn changed_file(&self) -> Option<String> {
        lock(&self.record.changed).clone()
    }

    /// Send `csp` as the `Content-Security-Policy` of every file from now on
    /// (`None`: no policy). Documents and workers loaded from the project
    /// then carry it, which is how network access is refused where request
    /// interception cannot see it (WebSockets, workers).
    pub(crate) fn set_content_security_policy(&self, csp: Option<String>) {
        *lock(&self.shared.csp) = csp;
    }

    /// Serve video pictures from `frames` (see [`crate::video`]): of files
    /// inside the directory, and of the local files `map` gives for exact
    /// URLs (the `--map-url` files a page may load). `None` stops.
    pub fn set_video_frames(
        &self,
        frames: Option<Arc<dyn VideoFrames>>,
        map: BTreeMap<String, PathBuf>,
    ) {
        *lock(&self.shared.video) = frames.map(|frames| VideoSource { frames, map });
    }

    /// Request targets refused because they lead outside the directory (for
    /// a scope, those of its pages).
    /// Files inside the directory that a page asked for and that are not
    /// there, as `(path, path of the asking page)`, each path once (for a
    /// scope, those its pages asked for). Requests without a referring page
    /// (made by the browser itself) are not listed.
    pub fn missing(&self) -> Vec<(String, String)> {
        lock(&self.record.missing).clone()
    }

    /// This server's (or scope's) own token is left out (`/<token>/../x` is
    /// reported as `../x`), so reports do not change from run to run.
    pub fn violations(&self) -> Vec<String> {
        let prefix = format!("/{}/", self.token);
        lock(&self.record.violations)
            .iter()
            .map(|v| v.strip_prefix(&prefix).unwrap_or(v).to_string())
            .collect()
    }
}

impl Drop for ProjectServer {
    fn drop(&mut self) {
        if self.thread.is_none() {
            // A scope: forget its token.
            lock(&self.shared.scopes).remove(&self.token);
            return;
        }
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.slot_free.notify_all();
        // Wake the blocking accept.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let n = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut out = String::with_capacity(32);
    for half in 0u32..2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        h.write_u128(nanos);
        h.write_usize(n);
        h.write_u32(half);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

fn accept_loop(listener: TcpListener, sh: Arc<Shared>) {
    loop {
        {
            let mut active = lock(&sh.active);
            while *active >= MAX_CONNECTIONS && !sh.stop.load(Ordering::SeqCst) {
                active = sh.slot_free.wait(active).unwrap_or_else(|e| e.into_inner());
            }
        }
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        let stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(_) => {
                if sh.stop.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        *lock(&sh.active) += 1;
        let conn_sh = Arc::clone(&sh);
        let spawned = std::thread::Builder::new()
            .name("fastframes-project-conn".into())
            .spawn(move || {
                let _ = handle(stream, &conn_sh);
                *lock(&conn_sh.active) -= 1;
                conn_sh.slot_free.notify_all();
            });
        if spawned.is_err() {
            *lock(&sh.active) -= 1;
        }
    }
}

struct Request {
    method: String,
    target: String,
    range: Option<String>,
    referer: Option<String>,
}

fn read_request(stream: &mut TcpStream) -> io::Result<Option<Request>> {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    // A total deadline: a client trickling bytes cannot hold a slot forever.
    let deadline = std::time::Instant::now() + HEAD_TIMEOUT;
    loop {
        if let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            head.truncate(end);
            break;
        }
        if head.len() > MAX_HEAD {
            return Ok(None);
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "request head too slow",
            ));
        }
        stream.set_read_timeout(Some(left))?;
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(None);
        }
        head.extend_from_slice(&buf[..n]);
    }
    let Ok(text) = String::from_utf8(head) else {
        return Ok(None);
    };
    let mut lines = text.split("\r\n");
    let line = lines.next().unwrap_or("");
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    // Origin form, or what a browser sends a proxy: an absolute URL or
    // CONNECT with an authority.
    let proxied = method == "CONNECT"
        || ["http://", "https://", "ws://", "wss://"].iter().any(|p| {
            target
                .get(..p.len())
                .is_some_and(|t| t.eq_ignore_ascii_case(p))
        });
    if !version.starts_with("HTTP/1.") || !(target.starts_with('/') || proxied) {
        return Ok(None);
    }
    let mut range = None;
    let mut referer = None;
    for l in lines {
        if let Some((name, value)) = l.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range = Some(value.trim().to_string());
            } else if name.trim().eq_ignore_ascii_case("referer") {
                referer = Some(value.trim().to_string());
            }
        }
    }
    Ok(Some(Request {
        method: method.to_string(),
        target: target.to_string(),
        range,
        referer,
    }))
}

fn respond_status(stream: &mut TcpStream, status: &str, extra: &str) -> io::Result<()> {
    let body = status.as_bytes();
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n{extra}\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

enum Refusal {
    NotFound,
    /// Inside the root but not there (the served path); recorded as absent so
    /// a cache built without it is invalidated when it appears.
    Missing(String),
    Outside,
}

fn handle(mut stream: TcpStream, sh: &Shared) -> io::Result<()> {
    stream.set_read_timeout(Some(HEAD_TIMEOUT))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    if sh.stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    let Some(req) = read_request(&mut stream)? else {
        return respond_status(&mut stream, "400 Bad Request", "");
    };
    // A request for another host (an absolute URL, or CONNECT): the browser
    // took the server for its proxy. Refused, and recorded for the page
    // that caused it (by its Referer), if any.
    if req.method == "CONNECT" || !req.target.starts_with('/') {
        let url = if req.method == "CONNECT" {
            format!("https://{}/", req.target)
        } else {
            req.target.clone()
        };
        let mut r = vec![Arc::clone(&sh.all)];
        if let Some(s) = scope_of(sh, "", req.referer.as_deref()) {
            if !Arc::ptr_eq(&s, &sh.all) {
                r.push(s);
            }
        }
        for rec in r {
            let mut p = lock(&rec.proxied);
            if p.len() < MAX_MISSING && !p.contains(&url) {
                p.push(url.clone());
            }
        }
        return respond_status(&mut stream, "403 Forbidden", "");
    }
    let head_only = match req.method.as_str() {
        "GET" => false,
        "HEAD" => true,
        _ => {
            return respond_status(
                &mut stream,
                "405 Method Not Allowed",
                "Allow: GET, HEAD\r\n",
            )
        }
    };
    let path_part = req
        .target
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_string();
    let scope = scope_of(sh, &path_part, req.referer.as_deref());
    let records = || {
        let mut r = vec![Arc::clone(&sh.all)];
        if let Some(s) = &scope {
            if !Arc::ptr_eq(s, &sh.all) {
                r.push(Arc::clone(s));
            }
        }
        r
    };
    if let Some(kind) = token_of(sh, &path_part)
        .and_then(|(_, rest)| rest.strip_prefix(VIDEO_PREFIX).map(str::to_string))
    {
        return handle_video(&mut stream, sh, &kind, &req.target, &records(), head_only);
    }
    let (file_path, rel) = match resolve(sh, &path_part) {
        Ok(v) => v,
        Err(Refusal::Outside) => {
            for r in records() {
                lock(&r.violations).push(req.target.clone());
            }
            return respond_status(&mut stream, "404 Not Found", "");
        }
        Err(Refusal::Missing(rel)) => {
            // Asked for by a page (it names itself as the referrer); requests
            // the browser makes on its own, such as for an icon, carry none.
            let page = req.referer.as_deref().and_then(page_path);
            for r in records() {
                r.serve(&rel, ABSENT);
                if let Some(page) = &page {
                    r.note_missing(&rel, page);
                }
            }
            return respond_status(&mut stream, "404 Not Found", "");
        }
        Err(Refusal::NotFound) => return respond_status(&mut stream, "404 Not Found", ""),
    };
    // There but not readable: recorded as such, so a cache made without it
    // is invalidated when it becomes readable.
    let unreadable = |stream: &mut TcpStream| {
        for r in records() {
            r.serve(&rel, UNREADABLE);
        }
        respond_status(stream, "404 Not Found", "")
    };
    let Ok(mut file) = File::open(&file_path) else {
        return unreadable(&mut stream);
    };
    let meta = file.metadata()?;
    let len = meta.len();
    // The hash of what is sent, read from the same open file (every time:
    // a length and modification time do not prove the contents unchanged).
    let Ok(hash) = sha256_reader(&mut file) else {
        return unreadable(&mut stream);
    };
    for r in records() {
        r.serve(&rel, &hash);
    }

    let mime = mime_for(&file_path);
    let csp = lock(&sh.csp)
        .as_ref()
        // With the policy (the network is off) requests to other hosts can
        // only reach this server as their proxy; the full referrer, with
        // the token, lets it tell which page made them.
        .map(|p| format!("Content-Security-Policy: {p}\r\nReferrer-Policy: unsafe-url\r\n"))
        .unwrap_or_default();
    let (status, start, count, range_header) =
        match req.range.as_deref().map(|r| parse_range(r, len)) {
            Some(RangeSpec::Unsatisfiable) => {
                return respond_status(
                    &mut stream,
                    "416 Range Not Satisfiable",
                    &format!("Content-Range: bytes */{len}\r\n"),
                );
            }
            Some(RangeSpec::Range(a, b)) => (
                "206 Partial Content",
                a,
                b - a + 1,
                format!("Content-Range: bytes {a}-{b}/{len}\r\n"),
            ),
            Some(RangeSpec::Ignore) | None => ("200 OK", 0, len, String::new()),
        };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {count}\r\n\
         Accept-Ranges: bytes\r\nCache-Control: no-store\r\nConnection: close\r\n{range_header}{csp}\r\n"
    )?;
    if !head_only && count > 0 {
        use std::io::Seek;
        file.seek(io::SeekFrom::Start(start))?;
        io::copy(&mut (&mut file).take(count), &mut stream)?;
        // Changed while being hashed or sent: the page got something else.
        let after = file.metadata()?;
        if after.len() != len || after.modified().ok() != meta.modified().ok() {
            for r in records() {
                r.mark_changed(&rel);
            }
        }
    }
    stream.flush()
}

/// Where video descriptions and pictures are served, after the token:
/// `<prefix>info?src=<url>` and `<prefix>frame?src=<url>&i=<index>`.
pub(crate) const VIDEO_PREFIX: &str = "__fastframes__/video/";

/// The value of `name` in the query of `target`, percent-decoded.
fn query_value(target: &str, name: &str) -> Option<String> {
    let query = target.split_once('?')?.1.split('#').next()?;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == name).then(|| percent_decode(v).and_then(|b| String::from_utf8(b).ok()))?
    })
}

/// The local file behind the clip URL `url`, which the page asked for:
/// the mapped file for a mapped URL, else a file inside the directory
/// (resolved like any request, so the same refusals hold). With `record`,
/// a project file is recorded as served (it is what the pictures are
/// made of).
fn clip_file(
    sh: &Shared,
    source: &VideoSource,
    url: &str,
    record: Option<&[Arc<Record>]>,
) -> Result<PathBuf, String> {
    if let Some(file) = source.map.get(url) {
        return Ok(file.clone());
    }
    let not_local = || "it is not a file of the project or a mapped URL".to_string();
    let after_scheme = url.strip_prefix("http://").ok_or_else(not_local)?;
    let slash = after_scheme.find('/').ok_or_else(not_local)?;
    let host = &after_scheme[..slash];
    if host != sh.addr {
        return Err(not_local());
    }
    let path = after_scheme[slash..]
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_string();
    match resolve(sh, &path) {
        Ok((file, rel)) => {
            if let Some(records) = record {
                let state = file_state(&file);
                for r in records {
                    r.serve(&rel, &state);
                }
            }
            Ok(file)
        }
        Err(Refusal::Missing(_)) | Err(Refusal::NotFound) => {
            Err("the file is not there".to_string())
        }
        Err(Refusal::Outside) => Err("it is outside the project".to_string()),
    }
}

/// Answers a request for a clip's description or picture.
fn handle_video(
    stream: &mut TcpStream,
    sh: &Shared,
    kind: &str,
    target: &str,
    records: &[Arc<Record>],
    head_only: bool,
) -> io::Result<()> {
    let Some(source) = lock(&sh.video).clone() else {
        return respond_status(stream, "404 Not Found", "");
    };
    let Some(url) = query_value(target, "src") else {
        return respond_status(stream, "400 Bad Request", "");
    };
    let (body, mime, cache) = match kind.split(['?', '#']).next().unwrap_or("") {
        "info" => {
            let text = clip_file(sh, &source, &url, Some(records))
                .and_then(|file| source.frames.info(&file))
                .map(|info| info_json(&info))
                .unwrap_or_else(|reason| refusal_json(&reason));
            (text.into_bytes(), "application/json", "no-store")
        }
        "frame" => {
            let Some(index) = query_value(target, "i").and_then(|i| i.parse::<u64>().ok()) else {
                return respond_status(stream, "400 Bad Request", "");
            };
            let picture = clip_file(sh, &source, &url, None).and_then(|file| {
                let info = source.frames.info(&file)?;
                let rgba = source.frames.frame(&file, index)?;
                Ok((bmp_header(info.width, info.height), rgba))
            });
            match picture {
                Ok((head, rgba)) => {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: image/bmp\r\nContent-Length: {}\r\n\
                         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
                        head.len() + rgba.len()
                    )?;
                    if !head_only {
                        stream.write_all(&head)?;
                        stream.write_all(&rgba)?;
                    }
                    return stream.flush();
                }
                Err(_) => return respond_status(stream, "404 Not Found", ""),
            }
        }
        _ => return respond_status(stream, "404 Not Found", ""),
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\
         Cache-Control: {cache}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    if !head_only {
        stream.write_all(&body)?;
    }
    stream.flush()
}

/// The token a request path starts with (`/<token>/...`), if it is one of
/// the server's.
fn token_of<'p>(sh: &Shared, path: &'p str) -> Option<(Arc<Record>, &'p str)> {
    let rest = path.strip_prefix('/')?;
    let (token, after) = rest.split_once('/')?;
    let record = lock(&sh.scopes).get(token).cloned()?;
    Some((record, after))
}

/// The scope a request belongs to: by the token of its path, else by the
/// token of the page that made it (its `Referer`).
/// The project path of the page a `Referer` names (`http://host/<token>/a/p.html?x`
/// is `a/p.html`), or `None` when it is not a page of this kind of server.
fn page_path(referer: &str) -> Option<String> {
    let after_scheme = referer.find("://").map(|i| i + 3)?;
    let slash = referer[after_scheme..].find('/')? + after_scheme;
    let path = referer[slash + 1..].split(['?', '#']).next()?;
    let (token, rest) = path.split_once('/')?;
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rest = percent_decode(rest)
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_else(|| rest.to_string());
    Some(if rest.is_empty() {
        "index.html".to_string()
    } else {
        rest
    })
}

fn scope_of(sh: &Shared, path: &str, referer: Option<&str>) -> Option<Arc<Record>> {
    if let Some((r, _)) = token_of(sh, path) {
        return Some(r);
    }
    let referer = referer?;
    let after_scheme = referer.find("://").map(|i| i + 3)?;
    let slash = referer[after_scheme..].find('/')? + after_scheme;
    token_of(sh, &referer[slash..]).map(|(r, _)| r)
}

/// Map a request path to a file inside the root, and its served name.
fn resolve(sh: &Shared, path: &str) -> Result<(PathBuf, String), Refusal> {
    let Some((_, rest)) = token_of(sh, path) else {
        return Err(Refusal::Outside);
    };
    // `/token//etc/hosts`: an absolute path after the prefix.
    if rest.starts_with('/') {
        return Err(Refusal::Outside);
    }
    let Some(decoded) = percent_decode(rest) else {
        return Err(Refusal::NotFound);
    };
    let Ok(decoded) = String::from_utf8(decoded) else {
        return Err(Refusal::NotFound);
    };
    if decoded.starts_with('/') || decoded.contains('\\') || decoded.contains('\0') {
        return Err(Refusal::Outside);
    }
    // Lexical normalization: `..` may never climb above the root.
    let mut parts: Vec<&str> = Vec::new();
    for seg in decoded.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(Refusal::Outside);
                }
            }
            s => parts.push(s),
        }
    }
    let mut joined = sh.root.clone();
    for p in &parts {
        let comp = Path::new(p);
        // A segment must be one plain name (no drive prefixes or roots).
        if comp.components().count() != 1
            || !matches!(comp.components().next(), Some(Component::Normal(_)))
        {
            return Err(Refusal::Outside);
        }
        joined.push(p);
    }
    let canonical = match joined.canonicalize() {
        Ok(c) => c,
        Err(_) => {
            // A dangling symlink that points outside is still an escape.
            if let Ok(target) = std::fs::read_link(&joined) {
                let abs = joined.parent().unwrap_or(&sh.root).join(target);
                if !lexically_inside(&abs, &sh.root) {
                    return Err(Refusal::Outside);
                }
            }
            return Err(Refusal::Missing(parts.join("/")));
        }
    };
    if !canonical.starts_with(&sh.root) {
        return Err(Refusal::Outside);
    }
    // Files are recorded by the path that was asked for, not where a
    // symbolic link led, so a later check follows the links as they are
    // then (and sees a link pointed elsewhere as a change).
    let lexical = parts.join("/");
    let with_index = |dir: &str| {
        if dir.is_empty() {
            "index.html".to_string()
        } else {
            format!("{dir}/index.html")
        }
    };
    let (canonical, rel) = if canonical.is_dir() {
        let index = canonical.join("index.html");
        match index.canonicalize() {
            Ok(c) if c.starts_with(&sh.root) => (c, with_index(&lexical)),
            Ok(_) => return Err(Refusal::Outside),
            Err(_) => return Err(Refusal::Missing(with_index(&lexical))),
        }
    } else {
        (canonical, lexical)
    };
    if !canonical.is_file() {
        return Err(Refusal::NotFound);
    }
    Ok((canonical, rel))
}

fn lexically_inside(p: &Path, root: &Path) -> bool {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out.starts_with(root)
}

fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b.get(i + 1..i + 3)?;
            let hi = (hex[0] as char).to_digit(16)?;
            let lo = (hex[1] as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

enum RangeSpec {
    Ignore,
    Unsatisfiable,
    Range(u64, u64),
}

fn parse_range(value: &str, len: u64) -> RangeSpec {
    let Some(spec) = value.strip_prefix("bytes=") else {
        return RangeSpec::Ignore;
    };
    if spec.contains(',') {
        return RangeSpec::Ignore;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return RangeSpec::Ignore;
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        let Ok(n) = b.parse::<u64>() else {
            return RangeSpec::Ignore;
        };
        if n == 0 || len == 0 {
            return RangeSpec::Unsatisfiable;
        }
        return RangeSpec::Range(len - n.min(len), len - 1);
    }
    let Ok(start) = a.parse::<u64>() else {
        return RangeSpec::Ignore;
    };
    let end = if b.is_empty() {
        u64::MAX
    } else {
        match b.parse::<u64>() {
            Ok(e) if e >= start => e,
            _ => return RangeSpec::Ignore,
        }
    };
    if start >= len {
        return RangeSpec::Unsatisfiable;
    }
    RangeSpec::Range(start, end.min(len - 1))
}

/// SHA-256 hex of a file.
pub(crate) fn sha256_file(path: &Path) -> io::Result<String> {
    sha256_reader(File::open(path)?)
}

fn sha256_reader(mut f: impl Read) -> io::Result<String> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// MIME type by file extension.
pub(crate) fn mime_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "csv" => "text/csv; charset=utf-8",
        "vtt" => "text/vtt; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "flac" => "audio/flac",
        "wasm" => "application/wasm",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "lottie" => "application/zip",
        _ => "application/octet-stream",
    }
}
