//! The on-disk html frame cache.
//!
//! Layout: `<document dir>/.fastframes/cache/html/<key>/` holding `meta.json`,
//! `manifest.json` (every file the page was served, with its SHA-256) and one
//! `t<local ticks>.png` per captured frame. A directory is trusted only while
//! every manifest file still hashes the same; otherwise it is deleted and
//! rebuilt. Files are written to a temporary name and renamed.

use crate::page::SeekMode;
use crate::server::{hex, sha256_file, ABSENT};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FORMAT: &str = "fastframes-html-cache";
const VERSION: u64 = 1;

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
            "v": 1,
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
        };
        let key_json: Value =
            serde_json::from_str(&key.canonical_json()).map_err(io::Error::other)?;
        let mut product = chrome_product.map(str::to_string);
        if cache.dir.exists() {
            match cache.validate(&key_json, chrome_product) {
                Some(stored_product) => {
                    if product.is_none() {
                        product = stored_product;
                    }
                }
                None => std::fs::remove_dir_all(&cache.dir)?,
            }
        }
        std::fs::create_dir_all(&cache.dir)?;
        let mut meta = Map::new();
        meta.insert("format".into(), FORMAT.into());
        meta.insert("version".into(), VERSION.into());
        meta.insert("chrome_product".into(), product.into());
        if let Value::Object(fields) = &key_json {
            for (k, v) in fields {
                meta.insert(k.clone(), v.clone());
            }
        }
        cache.write_atomic("meta.json", Value::Object(meta).to_string().as_bytes())?;
        Ok(cache)
    }

    /// The cache directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `Some(stored product)` when the directory can be trusted.
    fn validate(&self, key_json: &Value, chrome_product: Option<&str>) -> Option<Option<String>> {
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
        let files = self.read_manifest()?;
        for (path, want) in &files {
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
            if &got != want {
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

    fn read_manifest(&self) -> Option<BTreeMap<String, String>> {
        let v: Value =
            serde_json::from_slice(&std::fs::read(self.dir.join("manifest.json")).ok()?).ok()?;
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
    /// (truncated, corrupted) is a miss.
    pub fn get(&self, local_ticks: i64) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.dir.join(Self::frame_name(local_ticks))).ok()?;
        crate::decode_png_premultiplied(&bytes).ok()?;
        Some(bytes)
    }

    /// Store the PNG for a local time.
    pub fn put(&self, local_ticks: i64, png: &[u8]) -> io::Result<()> {
        self.write_atomic(&Self::frame_name(local_ticks), png)
    }

    /// Merge `files` (served path to SHA-256 hex) into the manifest.
    pub fn record_files(&self, files: &BTreeMap<String, String>) -> io::Result<()> {
        let mut all = self.read_manifest().unwrap_or_default();
        for (k, v) in files {
            all.insert(k.clone(), v.clone());
        }
        let v = json!({ "files": all });
        self.write_atomic("manifest.json", v.to_string().as_bytes())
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
