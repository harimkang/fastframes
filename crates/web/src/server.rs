//! A loopback HTTP server confined to one document directory.
//!
//! Pages are served from `http://127.0.0.1:<port>/<token>/<path>`, where the
//! token is 32 random hex digits. Only GET and HEAD are supported, with single
//! byte ranges, `Cache-Control: no-store` and no keep-alive. Every request that
//! would resolve outside the directory (`..`, encoded `%2e%2e` or slashes,
//! absolute paths, symlinks leading out, other prefixes) is answered 404 and
//! recorded in [`ProjectServer::violations`].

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

/// The value [`ProjectServer::served`] gives a requested file that does not
/// exist (inside the directory).
pub const ABSENT: &str = "absent";

/// Most connections handled at once.
const MAX_CONNECTIONS: usize = 32;
/// Longest time a client may take to send its request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest request head accepted.
const MAX_HEAD: usize = 16 * 1024;

static TOKEN_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// The loopback file server for one document directory.
pub struct ProjectServer {
    base_url: String,
    addr: SocketAddr,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// A file hash valid for one (length, modification time).
type HashEntry = (u64, Option<SystemTime>, String);

struct Shared {
    root: PathBuf,
    prefix: String,
    stop: AtomicBool,
    served: Mutex<BTreeMap<String, String>>,
    violations: Mutex<Vec<String>>,
    /// Hash cache keyed by canonical path, valid for one (len, mtime).
    hashes: Mutex<HashMap<PathBuf, HashEntry>>,
    active: Mutex<usize>,
    slot_free: Condvar,
    /// `Content-Security-Policy` sent with every file, if any.
    csp: Mutex<Option<String>>,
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
        let shared = Arc::new(Shared {
            root,
            prefix: prefix.clone(),
            stop: AtomicBool::new(false),
            served: Mutex::new(BTreeMap::new()),
            violations: Mutex::new(Vec::new()),
            hashes: Mutex::new(HashMap::new()),
            active: Mutex::new(0),
            slot_free: Condvar::new(),
            csp: Mutex::new(None),
        });
        let sh = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("fastframes-project-server".into())
            .spawn(move || accept_loop(listener, sh))?;
        Ok(ProjectServer {
            base_url: format!("http://{addr}{prefix}"),
            addr,
            shared,
            thread: Some(thread),
        })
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
    pub fn served(&self) -> BTreeMap<String, String> {
        lock(&self.shared.served).clone()
    }

    /// Send `csp` as the `Content-Security-Policy` of every file from now on
    /// (`None`: no policy). Documents and workers loaded from the project
    /// then carry it, which is how network access is refused where request
    /// interception cannot see it (WebSockets, workers).
    pub(crate) fn set_content_security_policy(&self, csp: Option<String>) {
        *lock(&self.shared.csp) = csp;
    }

    /// Request targets refused because they lead outside the directory.
    pub fn violations(&self) -> Vec<String> {
        lock(&self.shared.violations).clone()
    }
}

impl Drop for ProjectServer {
    fn drop(&mut self) {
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
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return Ok(None);
    }
    let mut range = None;
    for l in lines {
        if let Some((name, value)) = l.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range = Some(value.trim().to_string());
            }
        }
    }
    Ok(Some(Request {
        method: method.to_string(),
        target: target.to_string(),
        range,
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
    let (file_path, rel) = match resolve(sh, &path_part) {
        Ok(v) => v,
        Err(Refusal::Outside) => {
            lock(&sh.violations).push(req.target.clone());
            return respond_status(&mut stream, "404 Not Found", "");
        }
        Err(Refusal::Missing(rel)) => {
            lock(&sh.served)
                .entry(rel)
                .or_insert_with(|| ABSENT.to_string());
            return respond_status(&mut stream, "404 Not Found", "");
        }
        Err(Refusal::NotFound) => return respond_status(&mut stream, "404 Not Found", ""),
    };
    let Ok(mut file) = File::open(&file_path) else {
        return respond_status(&mut stream, "404 Not Found", "");
    };
    let meta = file.metadata()?;
    let len = meta.len();
    let hash = file_hash(sh, &file_path, len, meta.modified().ok())?;
    lock(&sh.served).insert(rel, hash);

    let mime = mime_for(&file_path);
    let csp = lock(&sh.csp)
        .as_ref()
        .map(|p| format!("Content-Security-Policy: {p}\r\n"))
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
    }
    stream.flush()
}

/// Map a request path to a file inside the root, and its served name.
fn resolve(sh: &Shared, path: &str) -> Result<(PathBuf, String), Refusal> {
    let Some(rest) = path.strip_prefix(sh.prefix.as_str()) else {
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
    let canonical = if canonical.is_dir() {
        let index = canonical.join("index.html");
        match index.canonicalize() {
            Ok(c) if c.starts_with(&sh.root) => c,
            Ok(_) => return Err(Refusal::Outside),
            Err(_) => {
                let dir = relative(&canonical, &sh.root).ok_or(Refusal::Outside)?;
                let rel = if dir.is_empty() {
                    "index.html".to_string()
                } else {
                    format!("{dir}/index.html")
                };
                return Err(Refusal::Missing(rel));
            }
        }
    } else {
        canonical
    };
    if !canonical.is_file() {
        return Err(Refusal::NotFound);
    }
    let rel = relative(&canonical, &sh.root).ok_or(Refusal::Outside)?;
    Ok((canonical, rel))
}

/// `path` relative to `root` with `/` separators.
fn relative(path: &Path, root: &Path) -> Option<String> {
    Some(
        path.strip_prefix(root)
            .ok()?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
    )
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
    let mut f = File::open(path)?;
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

fn file_hash(sh: &Shared, path: &Path, len: u64, mtime: Option<SystemTime>) -> io::Result<String> {
    if let Some((l, m, h)) = lock(&sh.hashes).get(path) {
        if *l == len && *m == mtime && mtime.is_some() {
            return Ok(h.clone());
        }
    }
    let h = sha256_file(path)?;
    lock(&sh.hashes).insert(path.to_path_buf(), (len, mtime, h.clone()));
    Ok(h)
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
