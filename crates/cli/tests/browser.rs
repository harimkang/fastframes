//! `fastframes browser`: installing from an archive (no network) and finding
//! what was installed.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A temporary home directory. Removed on drop.
struct Home {
    dir: PathBuf,
}

impl Home {
    fn new() -> Home {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "fastframes-browser-test-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Home { dir }
    }

    fn cache(&self) -> PathBuf {
        self.dir.join(".cache/fastframes/chrome-headless-shell")
    }

    /// The names in the cache directory (none when it does not exist).
    fn cached(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.cache())
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_fastframes"))
            .args(args)
            .current_dir(&self.dir)
            .env("HOME", &self.dir)
            .env("PATH", "/usr/bin:/bin")
            .env_remove("FASTFRAMES_CHROME")
            .output()
            .expect("the binary runs")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/browser")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn json_of(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&o.stdout)))
}

fn message(o: &Output) -> String {
    json_of(o)["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Chrome for Testing has no build for Linux on arm64; there `install`
/// refuses before it looks at anything else.
fn has_build() -> bool {
    !(cfg!(target_os = "linux") && cfg!(target_arch = "aarch64"))
}

#[test]
fn an_archive_is_installed_once_and_then_found() {
    let home = Home::new();
    let zip = fixture("shell.zip");
    let install = [
        "browser",
        "install",
        "--archive",
        &zip,
        "--browser-version",
        "1.2.3.4",
        "--json",
    ];
    let o = home.run(&install);
    if !has_build() {
        assert_eq!(code(&o), 3);
        assert!(
            message(&o).contains("no chrome-headless-shell"),
            "{}",
            message(&o)
        );
        return;
    }
    assert_eq!(code(&o), 0, "{}", String::from_utf8_lossy(&o.stdout));
    let v = json_of(&o);
    assert_eq!(v["installed"], true, "{v}");
    assert_eq!(v["version"], "1.2.3.4");
    let path = PathBuf::from(v["path"].as_str().unwrap());
    assert!(path.starts_with(home.cache()), "{path:?}");
    assert!(path.ends_with("chrome-headless-shell"), "{path:?}");
    assert!(path.is_file());
    // One version directory, nothing left over from unpacking.
    let cached = home.cached();
    assert_eq!(cached.len(), 1, "{cached:?}");
    assert!(cached[0].ends_with("-1.2.3.4"), "{cached:?}");

    // Again: nothing to do.
    let v = json_of(&home.run(&install));
    assert_eq!(v["installed"], false, "{v}");
    assert_eq!(v["path"].as_str().map(PathBuf::from), Some(path.clone()));

    // Unless forced.
    let mut forced = install.to_vec();
    forced.push("--force");
    let v = json_of(&home.run(&forced));
    assert_eq!(v["installed"], true, "{v}");
    assert_eq!(home.cached().len(), 1);

    // The rendering commands find it: a headless shell in fastframes' own
    // cache comes before any full Chrome on the machine.
    let o = home.run(&["browser", "path", "--json"]);
    assert_eq!(code(&o), 0);
    assert_eq!(
        json_of(&o)["path"].as_str().map(PathBuf::from),
        Some(path.clone())
    );
    let o = home.run(&["browser", "path"]);
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        format!("{}\n", path.display())
    );
}

#[test]
fn an_archive_without_the_program_installs_nothing() {
    if !has_build() {
        return;
    }
    let home = Home::new();
    for (zip, says) in [
        ("no-shell.zip", "holds no chrome-headless-shell"),
        ("broken-shell.zip", "does not start"),
    ] {
        let o = home.run(&[
            "browser",
            "install",
            "--archive",
            &fixture(zip),
            "--browser-version",
            "1.2.3.4",
            "--json",
        ]);
        assert_eq!(code(&o), 3, "{zip}");
        assert!(message(&o).contains(says), "{zip}: {}", message(&o));
        assert!(home.cached().is_empty(), "{zip}: {:?}", home.cached());
    }
    let o = home.run(&[
        "browser",
        "install",
        "--archive",
        "missing.zip",
        "--browser-version",
        "1.2.3.4",
        "--json",
    ]);
    assert_eq!(code(&o), 3);
    assert!(message(&o).contains("no such archive"), "{}", message(&o));
}

#[test]
fn install_refuses_a_version_that_is_not_one() {
    if !has_build() {
        return;
    }
    let home = Home::new();
    let o = home.run(&[
        "browser",
        "install",
        "--browser-version",
        "stable",
        "--json",
    ]);
    assert_eq!(code(&o), 2);
    assert!(message(&o).contains("--browser-version"), "{}", message(&o));
    let o = home.run(&[
        "browser",
        "install",
        "--archive",
        &fixture("shell.zip"),
        "--json",
    ]);
    assert_eq!(code(&o), 2);
    assert!(message(&o).contains("--browser-version"), "{}", message(&o));
    assert!(home.cached().is_empty());
}

#[test]
fn path_fails_for_a_browser_that_is_not_there() {
    let home = Home::new();
    let o = home.run(&[
        "browser",
        "path",
        "--chrome-path",
        "nowhere/chrome",
        "--json",
    ]);
    assert_eq!(code(&o), 3);
    assert!(message(&o).contains("nowhere/chrome"), "{}", message(&o));
}
