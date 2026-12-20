//! Locating a Chrome binary.
//!
//! Order: an explicit path, env `FASTFRAMES_CHROME`, the macOS application
//! bundles (system then per-user), the `PATH` names, then the Puppeteer cache
//! (highest version first). An explicit or env path that does not exist is an
//! error with no fallback, so a typo never silently picks another browser.

use crate::WebError;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Program names looked up in `PATH`, in order.
pub const PATH_NAMES: [&str; 5] = [
    "google-chrome-stable",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "chrome-headless-shell",
];

/// macOS application executables, relative to an `Applications` folder.
const MAC_APPS: [&str; 2] = [
    "Google Chrome.app/Contents/MacOS/Google Chrome",
    "Chromium.app/Contents/MacOS/Chromium",
];

/// Puppeteer cache kinds, in order, and the executable names inside them.
const PUPPETEER_KINDS: [&str; 2] = ["chrome-headless-shell", "chrome"];
const PUPPETEER_EXES: [&str; 3] = [
    "chrome-headless-shell",
    "chrome",
    "Google Chrome for Testing",
];

/// Find a browser. `explicit` is `--chrome-path`, `env` the value of
/// `FASTFRAMES_CHROME`, `home` the user's home directory and `path_var` the
/// value of `PATH`. Pure apart from reading the file system.
pub fn find_chrome(
    explicit: Option<&Path>,
    env: Option<&OsStr>,
    home: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Result<PathBuf, WebError> {
    find_chrome_in(explicit, env, home, path_var, Path::new("/"))
}

/// [`find_chrome`] with the system root (where `/Applications` lives) made
/// explicit, for tests.
#[doc(hidden)]
pub fn find_chrome_in(
    explicit: Option<&Path>,
    env: Option<&OsStr>,
    home: Option<&Path>,
    path_var: Option<&OsStr>,
    system_root: &Path,
) -> Result<PathBuf, WebError> {
    if let Some(p) = explicit {
        return if is_executable(p) {
            Ok(p.to_path_buf())
        } else {
            Err(WebError::ChromeNotFound {
                tried: vec![p.to_path_buf()],
            })
        };
    }
    if let Some(v) = env.filter(|v| !v.is_empty()) {
        let p = PathBuf::from(v);
        return if is_executable(&p) {
            Ok(p)
        } else {
            Err(WebError::ChromeNotFound { tried: vec![p] })
        };
    }
    let mut tried = Vec::new();
    let check = |p: PathBuf, tried: &mut Vec<PathBuf>| -> Option<PathBuf> {
        if is_executable(&p) {
            Some(p)
        } else {
            tried.push(p);
            None
        }
    };
    if cfg!(target_os = "macos") {
        let mut roots = vec![system_root.join("Applications")];
        if let Some(h) = home {
            roots.push(h.join("Applications"));
        }
        for root in &roots {
            for app in MAC_APPS {
                if let Some(p) = check(root.join(app), &mut tried) {
                    return Ok(p);
                }
            }
        }
    }
    if cfg!(unix) {
        if let Some(pv) = path_var {
            let dirs: Vec<PathBuf> = std::env::split_paths(pv)
                .filter(|d| !d.as_os_str().is_empty())
                .collect();
            for name in PATH_NAMES {
                for dir in &dirs {
                    if let Some(p) = check(dir.join(name), &mut tried) {
                        return Ok(p);
                    }
                }
            }
        }
    }
    if let Some(h) = home {
        let cache = h.join(".cache/puppeteer");
        for kind in PUPPETEER_KINDS {
            let kind_dir = cache.join(kind);
            tried.push(kind_dir.clone());
            for version_dir in versions_desc(&kind_dir) {
                if let Some(p) = find_exe_below(&version_dir, 4) {
                    return Ok(p);
                }
            }
        }
    }
    Err(WebError::ChromeNotFound { tried })
}

/// Version directories of a Puppeteer cache kind, highest version first.
/// Directory names look like `<platform>-<dotted version>`.
fn versions_desc(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<(Vec<u64>, String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let version = name.rsplit('-').next().unwrap_or("");
            let parts: Vec<u64> = version
                .split('.')
                .map(|p| p.parse::<u64>().ok())
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default();
            Some((parts, name, e.path()))
        })
        .collect();
    dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    dirs.into_iter().map(|(_, _, p)| p).collect()
}

/// Depth-limited search for a known executable name, in sorted order so the
/// result does not depend on directory listing order.
fn find_exe_below(dir: &Path, depth: u32) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for p in &entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if PUPPETEER_EXES.contains(&name) && is_executable(p) {
            return Some(p.clone());
        }
    }
    if depth == 0 {
        return None;
    }
    for p in &entries {
        // Do not follow symlinked directories (no loops).
        let is_real_dir = std::fs::symlink_metadata(p)
            .map(|m| m.is_dir())
            .unwrap_or(false);
        if is_real_dir {
            if let Some(found) = find_exe_below(p, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
