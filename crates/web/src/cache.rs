//! The on-disk html frame cache.
//!
//! Layout: `<document dir>/.fastframes/cache/html/<key>/` holding `meta.json`,
//! one or more manifests `manifest*.json` (every file the page was served,
//! with its SHA-256; each process writes its own, so concurrent runs never
//! lose each other's entries) and one `t<local ticks>.png` per captured
//! frame. Frames are trusted only while a manifest exists and every file of
//! every manifest still hashes the same; otherwise the directory is moved
//! aside and deleted, then rebuilt. Every file is written to a temporary name
//! and renamed, so a reader never sees half a file.
//!
//! Several processes may use one directory at once. A directory without a
//! manifest is another run's that has not stored anything yet: it is left
//! alone (and its frames are not trusted) unless nothing in it changed for
//! [`STALE_AFTER`]. A page that used the network is marked with a
//! `network-used` file; from then on the directory never answers a lookup.

use crate::page::SeekMode;
use crate::server::{hex, sha256_file, ABSENT};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FORMAT: &str = "fastframes-html-cache";
/// The cache format and key version. 2: the key covers the injected scripts.
const VERSION: u64 = 2;
/// The marker of a directory whose page used the network.
const NETWORK_USED: &str = "network-used";

/// How long a directory without a manifest may sit unchanged before it is
/// taken for an abandoned one and deleted.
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
        });
        sorted(&v).to_string()
    }

    /// The first 32 hex digits of the SHA-256 of [`CacheKey::canonical_json`].
    pub fn hex(&self) -> String {
        let digest = Sha256::digest(self.canonical_json().as_bytes());
        hex(&digest[..16])
    }
}

/// One cache directory, validated when opened.
pub struct HtmlCache {
    doc_dir: PathBuf,
    dir: PathBuf,
    /// This handle's own manifest file name.
    manifest: String,
    /// A manifest was seen (they are never removed from a live directory).
    has_manifest: std::sync::atomic::AtomicBool,
}

/// What an existing directory turned out to be.
enum State {
    /// Trustworthy; the stored Chrome product, if any.
    Valid(Option<String>),
    /// Another run's, not stored anything yet.
    Filling,
    /// Out of date, for another key, or abandoned.
    Invalid,
}

impl HtmlCache {
    /// Open (creating if needed) the cache directory for `key` under
    /// `doc_dir`. A directory whose manifest no longer matches the files on
    /// disk, whose metadata is unreadable or for another key, or whose Chrome
    /// product differs from `chrome_product` is deleted first.
    pub fn open(
        doc_dir: &Path,
        key: &CacheKey,
        chrome_product: Option<&str>,
    ) -> io::Result<HtmlCache> {
        let dir = doc_dir
            .join(".fastframes")
            .join("cache")
            .join("html")
            .join(key.hex());
        let cache = HtmlCache {
            doc_dir: doc_dir.to_path_buf(),
            dir,
            manifest: format!(
                "manifest-{}-{}.json",
                std::process::id(),
                TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
            ),
            has_manifest: std::sync::atomic::AtomicBool::new(false),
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
                other => return other.map(|()| cache),
            }
        }
    }

    fn open_once(&self, key_json: &Value, chrome_product: Option<&str>) -> io::Result<()> {
        let mut product = chrome_product.map(str::to_string);
        if self.dir.exists() {
            match self.validate(key_json, chrome_product) {
                State::Valid(stored) => {
                    if product.is_none() {
                        product = stored;
                    }
                }
                State::Filling => {}
                State::Invalid => self.discard()?,
            }
        }
        std::fs::create_dir_all(&self.dir)?;
        let mut meta = Map::new();
        meta.insert("format".into(), FORMAT.into());
        meta.insert("version".into(), VERSION.into());
        meta.insert("chrome_product".into(), product.into());
        if let Value::Object(fields) = key_json {
            for (k, v) in fields {
                meta.insert(k.clone(), v.clone());
            }
        }
        self.write_atomic("meta.json", Value::Object(meta).to_string().as_bytes())
    }

    /// Moves the directory aside (atomically, so other processes see it
    /// either whole or gone) and deletes it.
    fn discard(&self) -> io::Result<()> {
        let parent = self.dir.parent().unwrap_or(&self.doc_dir);
        let name = self
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let trash = parent.join(format!(
            ".{name}.discarded-{}-{}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::rename(&self.dir, &trash) {
            Ok(()) => {
                let _ = std::fs::remove_dir_all(&trash);
                Ok(())
            }
            // Someone else discarded it first.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// The cache directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// What the existing directory is.
    fn validate(&self, key_json: &Value, chrome_product: Option<&str>) -> State {
        let manifests = self.read_manifests();
        if manifests.is_none() {
            return if self.abandoned() {
                State::Invalid
            } else {
                State::Filling
            };
        }
        match self.validate_full(key_json, chrome_product, &manifests.unwrap_or_default()) {
            Some(stored) => State::Valid(stored),
            None => State::Invalid,
        }
    }

    /// True when nothing in the directory changed for [`STALE_AFTER`].
    fn abandoned(&self) -> bool {
        let newest = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.metadata().ok()?.modified().ok())
            .chain(
                std::fs::metadata(&self.dir)
                    .ok()
                    .and_then(|m| m.modified().ok()),
            )
            .max();
        match newest.and_then(|t| t.elapsed().ok()) {
            Some(age) => age >= STALE_AFTER,
            None => false,
        }
    }

    fn validate_full(
        &self,
        key_json: &Value,
        chrome_product: Option<&str>,
        files: &BTreeMap<String, String>,
    ) -> Option<Option<String>> {
        let meta: Value =
            serde_json::from_slice(&std::fs::read(self.dir.join("meta.json")).ok()?).ok()?;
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
        for (path, want) in files {
            let source = self.source_path(path)?;
            if want == ABSENT {
                // Requested but missing when the frames were made: it must
                // still be missing.
                if std::fs::symlink_metadata(&source).is_ok() {
                    return None;
                }
                continue;
            }
            let got = sha256_file(&source).ok()?;
            if got != *want {
                return None;
            }
        }
        Some(stored)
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

    /// The union of every manifest in the directory; `None` when there is
    /// none. Two manifests that disagree about a file cannot both hold, so
    /// the conflicting value fails validation.
    fn read_manifests(&self) -> Option<BTreeMap<String, String>> {
        let mut all: Option<BTreeMap<String, String>> = None;
        for entry in std::fs::read_dir(&self.dir).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("manifest") && name.ends_with(".json")) {
                continue;
            }
            let Some(files) = Self::read_manifest_file(&entry.path()) else {
                // Unreadable: trust nothing.
                return Some(BTreeMap::from([(String::new(), String::new())]));
            };
            let all = all.get_or_insert_with(BTreeMap::new);
            for (k, v) in files {
                match all.get(&k) {
                    Some(old) if *old != v => {
                        all.insert(String::new(), String::new());
                    }
                    _ => {
                        all.insert(k, v);
                    }
                }
            }
        }
        all
    }

    fn read_manifest_file(path: &Path) -> Option<BTreeMap<String, String>> {
        let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let files = v.get("files")?.as_object()?;
        files
            .iter()
            .map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect()
    }

    fn frame_name(local_ticks: i64) -> String {
        format!("t{local_ticks}.png")
    }

    /// The cached PNG for a local time, if any. A file that does not decode
    /// (truncated, corrupted) is a miss, and so is every frame while no
    /// manifest exists or once the page used the network.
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

    /// True when a frame for `local_ticks` is stored and would be looked up
    /// (it is not decoded here).
    pub fn contains(&self, local_ticks: i64) -> bool {
        !self.network_used()
            && self.has_manifest()
            && self.dir.join(Self::frame_name(local_ticks)).is_file()
    }

    fn read_frame(&self, local_ticks: i64) -> Option<Vec<u8>> {
        if self.network_used() || !self.has_manifest() {
            return None;
        }
        std::fs::read(self.dir.join(Self::frame_name(local_ticks))).ok()
    }

    fn has_manifest(&self) -> bool {
        if self.has_manifest.load(Ordering::Relaxed) {
            return true;
        }
        let found = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                n.starts_with("manifest") && n.ends_with(".json")
            });
        if found {
            self.has_manifest.store(true, Ordering::Relaxed);
        }
        found
    }

    /// True once [`HtmlCache::mark_network_used`] was called for this
    /// directory (by any process).
    pub fn network_used(&self) -> bool {
        self.dir.join(NETWORK_USED).exists()
    }

    /// Records that the page used the network: the directory never answers
    /// a lookup again (until it is rebuilt) and its frames are deleted.
    pub fn mark_network_used(&self) -> io::Result<()> {
        self.write_atomic(NETWORK_USED, b"")?;
        for entry in std::fs::read_dir(&self.dir)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('t') && name.ends_with(".png") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    /// Store the PNG for a local time (nothing once the page used the
    /// network).
    pub fn put(&self, local_ticks: i64, png: &[u8]) -> io::Result<()> {
        if self.network_used() {
            return Ok(());
        }
        let name = Self::frame_name(local_ticks);
        self.write_atomic(&name, png)?;
        // Marked meanwhile by another process: take it back.
        if self.network_used() {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        Ok(())
    }

    /// Merge `files` (served path to SHA-256 hex) into this handle's
    /// manifest.
    pub fn record_files(&self, files: &BTreeMap<String, String>) -> io::Result<()> {
        let mut all = Self::read_manifest_file(&self.dir.join(&self.manifest)).unwrap_or_default();
        for (k, v) in files {
            all.insert(k.clone(), v.clone());
        }
        let v = json!({ "files": all });
        self.write_atomic(&self.manifest, v.to_string().as_bytes())?;
        self.has_manifest.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn write_atomic(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let tmp = self.dir.join(format!(
            ".{name}.tmp-{}-{}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        if let Err(e) = std::fs::write(&tmp, bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        std::fs::rename(&tmp, self.dir.join(name)).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }
}
