//! Helpers shared by the fastframes-web integration tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A temporary directory removed on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("ff-web-test-{}-{}-{}", std::process::id(), n, tag));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        // Canonical so symlinked temp roots (macOS /var -> /private/var) compare equal.
        let path = path.canonicalize().unwrap();
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Write `bytes` to `path`, creating parent directories.
pub fn write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

/// Write an executable file.
#[cfg(unix)]
pub fn write_exe(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    write(path, body.as_bytes());
    let mut perm = std::fs::metadata(path).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(path, perm).unwrap();
}

/// Browsers the tests of one binary run at the same time. Each test starts
/// its own Chrome; dozens at once on a busy machine stretch a first frame
/// past the frame timeout.
const MAX_BROWSERS: usize = 4;

static RUNNING: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static FREED: std::sync::Condvar = std::sync::Condvar::new();

/// The Chrome to test with, holding one of [`MAX_BROWSERS`] slots until it
/// is dropped (at the end of the test).
pub struct ChromeSlot(PathBuf);

impl ChromeSlot {
    fn take(path: PathBuf) -> ChromeSlot {
        let mut n = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= MAX_BROWSERS {
            n = FREED.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n += 1;
        ChromeSlot(path)
    }
}

impl Drop for ChromeSlot {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        FREED.notify_one();
    }
}

impl std::ops::Deref for ChromeSlot {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

/// The Chrome to test with, or `None` after printing a skip note. Panics when
/// `FASTFRAMES_REQUIRE_CHROME=1` (or `FASTFRAMES_REQUIRE_ALL=1`) and no Chrome
/// is found. Waits while
/// [`MAX_BROWSERS`] other tests hold one.
pub fn chrome_or_skip(test: &str) -> Option<ChromeSlot> {
    if cfg!(windows) {
        println!("skipping {test}: Chrome not available (html layers are unsupported on Windows)");
        return None;
    }
    let env = std::env::var_os("FASTFRAMES_CHROME");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path_var = std::env::var_os("PATH");
    match fastframes_web::find_chrome(None, env.as_deref(), home.as_deref(), path_var.as_deref()) {
        Ok(p) => Some(ChromeSlot::take(p)),
        Err(e) => {
            let set = |v: &str| std::env::var_os(v).is_some_and(|v| v == "1");
            if set("FASTFRAMES_REQUIRE_CHROME") || set("FASTFRAMES_REQUIRE_ALL") {
                panic!("{test}: Chrome is required (FASTFRAMES_REQUIRE_CHROME=1 or FASTFRAMES_REQUIRE_ALL=1) but none was found: {e}");
            }
            println!(
                "skipping {test}: Chrome not available (install one or set FASTFRAMES_CHROME; \
                 npx @puppeteer/browsers install chrome-headless-shell@stable)"
            );
            None
        }
    }
}

/// True when some process still belongs to process group `pgid`.
#[cfg(unix)]
pub fn group_alive(pgid: u32) -> bool {
    let out = std::process::Command::new("pgrep")
        .arg("-g")
        .arg(pgid.to_string())
        .output()
        .expect("pgrep runs");
    !String::from_utf8_lossy(&out.stdout).trim().is_empty()
}

/// Wait up to `secs` for the process group to be empty.
#[cfg(unix)]
pub fn wait_group_gone(pgid: u32, secs: f64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(secs);
    loop {
        if !group_alive(pgid) {
            return true;
        }
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
