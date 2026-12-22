//! The on-disk html frame cache.
//!
//! Layout: `<document dir>/.fastframes/cache/html/<key>/` holds `meta.json`
//! (the key fields and the Chrome product) and one directory per
//! *generation*, `g-<digest>/`. A generation holds `manifest.json` (every file
//! the page was served, with the SHA-256 of what was served; `<digest>` is the
//! digest of that list), the frames `t<local ticks>.png` captured from exactly
//! those files, and `notes-*.json` (what the page reported while they were
//! captured, replayed on cache hits).
//!
//! The invariant: a frame is returned only if the files it was captured from
//! hash, at the time the cache was opened, exactly as they did when they were
//! served. It holds structurally, whatever runs interleave with file edits:
//! a generation is created whole (its manifest is written in a temporary
//! directory that is then renamed into place) before any frame goes in, a
//! frame is only ever written into the generation of the files it was
//! captured from, and a handle reads only from generations it validated when
//! it was opened (re-hashing every listed file) or that it created itself
//! from its own captures. A generation that fails validation is moved aside
//! and deleted. Every file is written to a temporary name and renamed, so a
//! reader never sees half a file.
//!
//! A page that used the network is marked with a `network-used` file in the
//! key directory: while it exists nothing is read or stored.

use crate::page::SeekMode;
use crate::server::{file_state, hex};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Served path to what was served (see [`crate::file_state`]).
type Files = BTreeMap<String, String>;

/// A decoded, premultiplied picture: `(width, height, rgba)`.
type Decoded = (u32, u32, Vec<u8>);

const FORMAT: &str = "fastframes-html-cache";
/// The cache format and key version. 3: frames live in generations. 4:
/// pages see a fixed time zone, locale and display preferences. 5: the
/// form controls follow a fixed language. 6: pages are rastered and composited
/// on the CPU and drawn anew for every frame. 7: videos show the picture for
/// the frame's time, the first frame included. 8: video pictures are decoded
/// by FFmpeg, and the key records which program showed them. 9: a frame
/// settles one animation frame sooner, so work a page queues for more frames
/// after its seek may be left out. 10: animations do not run between frames,
/// so one that ended before the first seek is sought too.
const VERSION: u64 = 10;
/// The marker of a key whose page used the network.
const NETWORK_USED: &str = "network-used";
/// Prefix of generation directories.
const GENERATION: &str = "g-";
/// Prefix of directories being created or deleted.
const TEMP_DIR: &str = ".tmp-";
const DISCARDED: &str = ".discarded-";

/// How long a leftover temporary or discarded directory (from a run that
/// was killed) may sit before it is removed.
pub const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(600);

static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Identity of the Chrome binary: canonical path, size and modification time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromeIdentity {
    pub path: PathBuf,
    pub len: u64,
    pub mtime_ns: u64,
    /// Extra command-line flags the browser runs with (they can change
    /// rendering, e.g. GPU or font flags).
    pub args: Vec<String>,
}

impl ChromeIdentity {
    /// Read the identity of the binary at `path` (with no extra flags; set
    /// `args` to the browser's extra flags).
    pub fn of(path: &Path) -> io::Result<ChromeIdentity> {
        let path = path.canonicalize()?;
        let meta = std::fs::metadata(&path)?;
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
            .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        Ok(ChromeIdentity {
            path,
            len: meta.len(),
            mtime_ns,
            args: Vec::new(),
        })
    }
}

/// Every input that can change a captured html frame, except the files the
/// page loads (those are checked through the manifest).
#[derive(Debug, Clone, PartialEq)]
pub struct CacheKey {
    /// The node's `src` as written in the document.
    pub src: String,
    /// SHA-256 hex of the entry HTML file.
    pub entry_sha256: String,
    pub vars: Value,
    pub viewport: [u32; 2],
    pub transparent: bool,
    pub seek: SeekMode,
    pub chrome: ChromeIdentity,
    pub allow_network: bool,
    /// `--map-url` entries as (URL, SHA-256 hex of the mapped file).
    pub map_url: Vec<(String, String)>,
    /// Where `<video>` pictures came from: the FFmpeg programs that decoded
    /// them (`ffmpeg:<path>:<size>:<mtime> ffprobe:...`), or `chrome` when
    /// Chrome's own seeks showed them.
    pub video: String,
}

/// A copy of `v` whose objects have their keys in sorted order.
fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), sorted(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

impl CacheKey {
    /// The key fields as canonical JSON (sorted keys at every level).
    pub fn canonical_json(&self) -> String {
        let mut map_url: Vec<(&String, &String)> =
            self.map_url.iter().map(|(u, h)| (u, h)).collect();
        map_url.sort();
        let v = json!({
            "v": VERSION,
            "scripts": crate::page::scripts_digest(),
            "src": self.src,
            "entry_sha256": self.entry_sha256,
            "vars": self.vars,
            "viewport": [self.viewport[0], self.viewport[1]],
            "transparent": self.transparent,
            "seek": self.seek.as_str(),
            "chrome": {
                "path": self.chrome.path.to_string_lossy(),
                "len": self.chrome.len,
                "mtime_ns": self.chrome.mtime_ns,
                "args": self.chrome.args,
            },
            "allow_network": self.allow_network,
            "map_url": map_url.iter().map(|(u, h)| json!([u, h])).collect::<Vec<_>>(),
            "video": self.video,
        });
        sorted(&v).to_string()
    }

    /// The first 32 hex digits of the SHA-256 of [`CacheKey::canonical_json`].
    pub fn hex(&self) -> String {
        let digest = Sha256::digest(self.canonical_json().as_bytes());
        hex(&digest[..16])
    }
}

/// The cache of one key: the generations this handle may read from, and
/// the way to create new ones.
pub struct HtmlCache {
    doc_dir: PathBuf,
    dir: PathBuf,
    /// Generation directory names readable by this handle, in the order
    /// they were validated or created.
    readable: Mutex<Vec<(String, Arc<Files>)>>,
}

/// A generation being written: frames captured from one set of files.
pub struct Generation {
    key_dir: PathBuf,
    dir: PathBuf,
    notes_file: String,
    notes: Mutex<Vec<Value>>,
}

/// A unique name for something temporary.
fn unique(prefix: &str) -> String {
    format!(
        "{prefix}{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// An error for a cache path that is a symbolic link (kind
/// [`io::ErrorKind::Unsupported`]): the cache is not used through it.
fn linked(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "{} is a symbolic link; the frame cache is only used in a real directory inside the project",
            path.display()
        ),
    )
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// `.fastframes/cache/html` below the canonical `doc_dir`, each part a real
/// directory (created one at a time when missing, never through a link).
/// A part that is a symbolic link is an [`io::ErrorKind::Unsupported`]
/// error: the cache could lead out of the project.
pub fn cache_root(doc_dir: &Path) -> io::Result<PathBuf> {
    let mut p = doc_dir.canonicalize()?;
    for part in [".fastframes", "cache", "html"] {
        p.push(part);
        match std::fs::create_dir(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let m = std::fs::symlink_metadata(&p)?;
        if m.file_type().is_symlink() {
            return Err(linked(&p));
        }
        if !m.is_dir() {
            return Err(io::Error::other(format!(
                "{} is not a directory",
                p.display()
            )));
        }
    }
    Ok(p)
}

/// Moves `dir` aside (atomically, so others see it whole or gone) and
/// deletes it. A directory that is already gone is fine.
fn discard_dir(dir: &Path) -> io::Result<()> {
    let parent = dir.parent().unwrap_or(Path::new("."));
    let trash = parent.join(unique(DISCARDED));
    match std::fs::rename(dir, &trash) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&trash);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes leftover temporary and discarded directories in `dir` that are
/// older than [`STALE_AFTER`].
fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let leftover = name.starts_with(DISCARDED) || name.starts_with(TEMP_DIR);
        let old = e
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= STALE_AFTER);
        if leftover && (old || name.starts_with(DISCARDED)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn write_atomic_in(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = dir.join(format!(".{name}{}", unique(".tmp-")));
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, dir.join(name)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The name of the generation of `files`.
fn generation_name(files: &BTreeMap<String, String>) -> String {
    let canonical = json!({ "files": files }).to_string();
    let digest = Sha256::digest(canonical.as_bytes());
    format!("{GENERATION}{}", hex(&digest[..16]))
}

impl HtmlCache {
    /// Opens the cache of `key` under `doc_dir`, creating its directory if
    /// needed. A key directory whose metadata is unreadable, for another
    /// key, or for another Chrome product than `chrome_product` is deleted
    /// first. Every generation is validated now (its files re-hashed); the
    /// ones that no longer match are deleted. `meta.json` is only written
    /// when it is missing or incomplete, so a populated read-only cache can
    /// be read. Fails only when the directory cannot be created or its
    /// metadata neither read nor written.
    pub fn open(
        doc_dir: &Path,
        key: &CacheKey,
        chrome_product: Option<&str>,
    ) -> io::Result<HtmlCache> {
        let dir = cache_root(doc_dir)?.join(key.hex());
        if is_link(&dir) {
            return Err(linked(&dir));
        }
        let cache = HtmlCache {
            doc_dir: doc_dir.to_path_buf(),
            dir,
            readable: Mutex::new(Vec::new()),
        };
        let key_json: Value =
            serde_json::from_str(&key.canonical_json()).map_err(io::Error::other)?;
        // Another process may move the directory away at any moment; a few
        // attempts get past that.
        let mut tries = 0;
        loop {
            tries += 1;
            match cache.open_once(&key_json, chrome_product) {
                Err(e) if e.kind() == io::ErrorKind::NotFound && tries < 5 => continue,
                Err(e) => return Err(e),
                Ok(()) => break,
            }
        }
        cache.validate_generations();
        Ok(cache)
    }

    fn open_once(&self, key_json: &Value, chrome_product: Option<&str>) -> io::Result<()> {
        if let Some(parent) = self.dir.parent() {
            sweep(parent);
        }
        let stored = read_json(&self.dir.join("meta.json"));
        let mut product = chrome_product.map(str::to_string);
        let mut fresh = true;
        if self.dir.exists() {
            match stored
                .as_ref()
                .and_then(|m| meta_matches(m, key_json, chrome_product))
            {
                Some(stored_product) => {
                    fresh = false;
                    if product.is_none() {
                        product = stored_product;
                    }
                }
                None if stored.is_none() && !self.has_generations() => {
                    // Being created by another run, or empty: (re)write meta.
                }
                // Another run wrote its metadata (always before any
                // generation) after it was read here: read again.
                None if stored.is_none() && self.dir.join("meta.json").exists() => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "metadata just written",
                    ));
                }
                None => discard_dir(&self.dir)?,
            }
        }
        std::fs::create_dir_all(&self.dir)?;
        sweep(&self.dir);
        let mut meta = Map::new();
        meta.insert("format".into(), FORMAT.into());
        meta.insert("version".into(), VERSION.into());
        meta.insert("chrome_product".into(), product.into());
        if let Value::Object(fields) = key_json {
            for (k, v) in fields {
                meta.insert(k.clone(), v.clone());
            }
        }
        let meta = Value::Object(meta);
        if stored.as_ref() == Some(&meta) {
            return Ok(());
        }
        match write_atomic_in(&self.dir, "meta.json", meta.to_string().as_bytes()) {
            Ok(()) => Ok(()),
            // A valid, read-only cache: read what is there.
            Err(_) if !fresh => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn has_generations(&self) -> bool {
        std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(GENERATION))
    }

    /// Checks every generation against the files on disk; valid ones become
    /// readable, the others are deleted.
    fn validate_generations(&self) {
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(GENERATION))
            .collect();
        names.sort();
        let mut readable = Vec::new();
        for name in names {
            let gen = self.dir.join(&name);
            if is_link(&gen) {
                // Removes the link only.
                let _ = std::fs::remove_file(&gen);
                continue;
            }
            let files = read_json(&gen.join("manifest.json")).and_then(|v| manifest_files(&v));
            let valid = files
                .as_ref()
                .is_some_and(|f| generation_name(f) == name && self.files_match(f));
            if let (true, Some(files)) = (valid, files) {
                readable.push((name, Arc::new(files)));
            } else {
                let _ = discard_dir(&gen);
            }
        }
        *self.readable.lock().unwrap_or_else(|e| e.into_inner()) = readable;
    }

    /// True when every listed file hashes as listed (and every file listed
    /// as absent is still absent).
    fn files_match(&self, files: &BTreeMap<String, String>) -> bool {
        files.iter().all(|(path, want)| {
            let Some(source) = self.source_path(path) else {
                return false;
            };
            &file_state(&source) == want
        })
    }

    /// The cache directory of the key.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A manifest path resolved inside the document directory.
    fn source_path(&self, rel: &str) -> Option<PathBuf> {
        let mut p = self.doc_dir.clone();
        for seg in rel.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
                return None;
            }
            p.push(seg);
        }
        Some(p)
    }

    fn frame_name(local_ticks: i64) -> String {
        format!("t{local_ticks}.png")
    }

    fn readable(&self) -> Vec<String> {
        self.readable_files().into_iter().map(|(g, _)| g).collect()
    }

    fn readable_files(&self) -> Vec<(String, Arc<Files>)> {
        self.readable
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The cached PNG for a local time, if any. A file that does not decode
    /// (truncated, corrupted) is a miss, and so is every frame once the page
    /// used the network.
    pub fn get(&self, local_ticks: i64) -> Option<Vec<u8>> {
        let bytes = self.read_frame(local_ticks)?;
        crate::decode_png_premultiplied(&bytes).ok()?;
        Some(bytes)
    }

    /// Like [`HtmlCache::get`], but returns the decoded, premultiplied
    /// picture `(width, height, rgba)` (decoding once).
    pub fn get_decoded(&self, local_ticks: i64) -> Option<(u32, u32, Vec<u8>)> {
        crate::decode_png_premultiplied(&self.read_frame(local_ticks)?).ok()
    }

    /// True when a frame for `local_ticks` is stored in a readable
    /// generation (it is not decoded here).
    pub fn contains(&self, local_ticks: i64) -> bool {
        !self.network_used()
            && self.readable().iter().any(|g| {
                self.dir
                    .join(g)
                    .join(Self::frame_name(local_ticks))
                    .is_file()
            })
    }

    /// Like [`HtmlCache::get_decoded`], also returning the files the frame
    /// was captured from (its generation's list).
    pub fn get_decoded_with_files(&self, local_ticks: i64) -> Option<(Decoded, Arc<Files>)> {
        let (bytes, files) = self.read_frame_with_files(local_ticks)?;
        Some((crate::decode_png_premultiplied(&bytes).ok()?, files))
    }

    fn read_frame(&self, local_ticks: i64) -> Option<Vec<u8>> {
        self.read_frame_with_files(local_ticks).map(|(b, _)| b)
    }

    fn read_frame_with_files(&self, local_ticks: i64) -> Option<(Vec<u8>, Arc<Files>)> {
        if self.network_used() {
            return None;
        }
        let name = Self::frame_name(local_ticks);
        self.readable_files().into_iter().find_map(|(g, files)| {
            std::fs::read(self.dir.join(g).join(&name))
                .ok()
                .map(|b| (b, files))
        })
    }

    /// Deletes the generation of `files` (frames of a run that turned out
    /// to mix file versions); it stops being readable.
    pub fn discard_generation(&self, files: &Files) {
        let name = generation_name(files);
        let _ = discard_dir(&self.dir.join(&name));
        self.readable
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(g, _)| *g != name);
    }

    /// What the pages reported while the readable generations were
    /// captured (see [`Generation::add_notes`]), each once.
    pub fn notes(&self) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        for g in self.readable() {
            let Ok(entries) = std::fs::read_dir(self.dir.join(g)) else {
                continue;
            };
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with("notes-"))
                })
                .collect();
            files.sort();
            for f in files {
                if let Some(Value::Array(list)) = read_json(&f) {
                    for v in list {
                        if !out.contains(&v) {
                            out.push(v);
                        }
                    }
                }
            }
        }
        out
    }

    /// True while the key is marked as used by a page that used the network.
    pub fn network_used(&self) -> bool {
        self.dir.join(NETWORK_USED).exists()
    }

    /// Records that the page used the network: nothing is read or stored
    /// for the key until [`HtmlCache::clear_network_used`], and every
    /// generation is deleted.
    pub fn mark_network_used(&self) -> io::Result<()> {
        write_atomic_in(&self.dir, NETWORK_USED, b"")?;
        for g in std::fs::read_dir(&self.dir)?.flatten() {
            if g.file_name().to_string_lossy().starts_with(GENERATION) {
                let _ = discard_dir(&g.path());
            }
        }
        self.readable
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        Ok(())
    }

    /// Removes the network mark, after a run that captured everything it
    /// needed without using the network.
    pub fn clear_network_used(&self) -> io::Result<()> {
        match std::fs::remove_file(self.dir.join(NETWORK_USED)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The generation for frames captured from exactly `files` (served path
    /// to SHA-256 hex of what was served, or [`ABSENT`](crate::ABSENT)), created whole if
    /// it does not exist yet. It becomes readable through this handle.
    pub fn generation(&self, files: &BTreeMap<String, String>) -> io::Result<Generation> {
        let name = generation_name(files);
        let dir = self.dir.join(&name);
        if is_link(&dir) {
            return Err(linked(&dir));
        }
        if !dir.join("manifest.json").is_file() {
            let tmp = self.dir.join(unique(TEMP_DIR));
            std::fs::create_dir(&tmp)?;
            let made = write_atomic_in(
                &tmp,
                "manifest.json",
                json!({ "files": files }).to_string().as_bytes(),
            )
            .and_then(|()| std::fs::rename(&tmp, &dir));
            if let Err(e) = made {
                let _ = std::fs::remove_dir_all(&tmp);
                // Another run made the same generation first.
                if !dir.join("manifest.json").is_file() {
                    return Err(e);
                }
            }
        }
        let mut readable = self.readable.lock().unwrap_or_else(|e| e.into_inner());
        if !readable.iter().any(|(g, _)| *g == name) {
            readable.push((name, Arc::new(files.clone())));
        }
        Ok(Generation {
            key_dir: self.dir.clone(),
            dir,
            notes_file: format!("{}.json", unique("notes-")),
            notes: Mutex::new(Vec::new()),
        })
    }
}

impl Generation {
    /// The generation's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Stores the PNG for a local time (nothing while the key is marked as
    /// used by a page that used the network). `NotFound` means another run
    /// found the generation out of date and deleted it.
    pub fn put(&self, local_ticks: i64, png: &[u8]) -> io::Result<()> {
        if self.key_dir.join(NETWORK_USED).exists() {
            return Ok(());
        }
        if !self.dir.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "generation deleted",
            ));
        }
        let name = HtmlCache::frame_name(local_ticks);
        write_atomic_in(&self.dir, &name, png)?;
        // Marked meanwhile by another process: take it back.
        if self.key_dir.join(NETWORK_USED).exists() {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        Ok(())
    }

    /// Adds what the page reported while these frames were captured
    /// (warnings to replay on cache hits).
    pub fn add_notes(&self, notes: &[Value]) -> io::Result<()> {
        let mut all = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let before = all.len();
        for n in notes {
            if !all.contains(n) {
                all.push(n.clone());
            }
        }
        if all.len() == before {
            return Ok(());
        }
        write_atomic_in(
            &self.dir,
            &self.notes_file,
            Value::Array(all.clone()).to_string().as_bytes(),
        )
    }
}

/// `Some(stored product)` when `meta` belongs to this key and product.
fn meta_matches(
    meta: &Value,
    key_json: &Value,
    chrome_product: Option<&str>,
) -> Option<Option<String>> {
    if meta.get("format")? != FORMAT || meta.get("version")?.as_u64()? != VERSION {
        return None;
    }
    for (k, v) in key_json.as_object()? {
        if meta.get(k)? != v {
            return None;
        }
    }
    let stored = meta
        .get("chrome_product")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let (Some(s), Some(p)) = (&stored, chrome_product) {
        if s != p {
            return None;
        }
    }
    Some(stored)
}

fn manifest_files(v: &Value) -> Option<BTreeMap<String, String>> {
    v.get("files")?
        .as_object()?
        .iter()
        .map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect()
}
