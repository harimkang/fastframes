//! `fastframes browser`: install or locate the browser html layers are drawn
//! with.
//!
//! `install` downloads chrome-headless-shell from Chrome for Testing into
//! fastframes' own cache (`~/.cache/fastframes/chrome-headless-shell`), where
//! the rendering commands look for it. The download and the unpacking are
//! done by the system's `curl` and `unzip`, so fastframes itself carries no
//! HTTP or archive code.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use fastframes_web::discover::{own_cache_dir, shell_below};
use serde_json::{json, Value};

use crate::args::{BrowserAction, BrowserArgs, BrowserInstallArgs, BrowserPathArgs};
use crate::output::{Failure, Outcome};

/// The list of current Chrome for Testing versions and their downloads.
const INDEX_URL: &str =
    "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";

/// Where every Chrome for Testing download lives.
const DOWNLOAD_BASE: &str = "https://storage.googleapis.com/chrome-for-testing-public/";

/// The product's name in the index and in the download file names.
const PRODUCT: &str = "chrome-headless-shell";

/// A leftover unpacking directory older than this is removed.
const STALE_TMP: Duration = Duration::from_secs(3600);

pub fn run(args: &BrowserArgs) -> Result<Outcome, Failure> {
    match &args.action {
        BrowserAction::Install(a) => install(a),
        BrowserAction::Path(a) => path(a),
    }
}

/// The Chrome for Testing platform name of this machine, if it has a build.
fn platform() -> Result<&'static str, Failure> {
    platform_of(std::env::consts::OS, std::env::consts::ARCH).ok_or_else(|| {
        Failure::Environment(format!(
            "Chrome for Testing has no chrome-headless-shell for this platform ({} {}); \
             install Chrome or Chromium and pass --chrome-path or set FASTFRAMES_CHROME",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    })
}

/// html layers run on macOS and Linux; Chrome for Testing has no Linux
/// arm64 build.
fn platform_of(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("linux", "x86_64") => Some("linux64"),
        _ => None,
    }
}

/// Whether `v` is a Chrome version: four dotted numbers.
fn valid_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The download of `version` for `platform`.
fn versioned_url(version: &str, platform: &str) -> String {
    format!("{DOWNLOAD_BASE}{version}/{platform}/{PRODUCT}-{platform}.zip")
}

/// The Stable channel's version and download for `platform`, from the index.
fn stable_download(index: &Value, platform: &str) -> Result<(String, String), String> {
    let stable = &index["channels"]["Stable"];
    let version = stable["version"]
        .as_str()
        .filter(|v| valid_version(v))
        .ok_or("the version list names no Stable version")?;
    let url = stable["downloads"][PRODUCT]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|d| d["platform"].as_str() == Some(platform))
        })
        .and_then(|d| d["url"].as_str())
        .ok_or_else(|| format!("the version list has no {PRODUCT} {version} for {platform}"))?;
    if !url.starts_with(DOWNLOAD_BASE) {
        return Err(format!(
            "the version list points outside Chrome for Testing: {url}"
        ));
    }
    Ok((version.to_string(), url.to_string()))
}

fn home() -> Result<PathBuf, Failure> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| Failure::Environment("HOME is not set".into()))
}

fn env_err(what: &str, e: impl std::fmt::Display) -> Failure {
    Failure::Environment(format!("{what}: {e}"))
}

/// Runs `program`; its error output is the failure message.
fn run_tool(program: &str, cmd: &mut Command, quiet: bool) -> Result<Vec<u8>, Failure> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    cmd.stderr(if quiet {
        Stdio::piped()
    } else {
        Stdio::inherit()
    });
    let out = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Failure::Environment(format!(
                "`{program}` is needed to install the browser and was not found on PATH"
            ))
        } else {
            env_err(&format!("could not run `{program}`"), e)
        }
    })?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr);
        let detail = detail.trim();
        return Err(Failure::Environment(if detail.is_empty() {
            format!("`{program}` failed ({})", out.status)
        } else {
            format!("`{program}` failed: {detail}")
        }));
    }
    Ok(out.stdout)
}

fn curl(quiet: bool) -> Command {
    let mut c = Command::new("curl");
    c.args([
        "--fail",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "30",
    ]);
    if quiet {
        c.args(["--silent", "--show-error"]);
    } else {
        c.arg("--progress-bar");
    }
    c
}

/// Removes its directory when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes unpacking directories an interrupted install left behind.
fn remove_stale_scratch(cache: &Path) {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > STALE_TMP);
        if old && e.file_name().to_string_lossy().starts_with(".tmp-") {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn installed(version: &str, platform: &str, path: &Path, fresh: bool) -> Outcome {
    let human = format!(
        "{} {PRODUCT} {version}\n{}\n",
        if fresh {
            "Installed"
        } else {
            "Already installed:"
        },
        path.display()
    );
    Outcome::ok(
        json!({
            "ok": true,
            "installed": fresh,
            "version": version,
            "platform": platform,
            "path": path.to_string_lossy(),
        }),
        human,
    )
}

fn install(args: &BrowserInstallArgs) -> Result<Outcome, Failure> {
    let platform = platform()?;
    if let Some(v) = &args.browser_version {
        if !valid_version(v) {
            return Err(Failure::Usage(format!(
                "--browser-version takes a full Chrome version such as 140.0.7339.82, not `{v}`"
            )));
        }
    }
    let cache = own_cache_dir(&home()?);
    let quiet = args.json;

    // What to install: a given archive, a given version, or today's Stable.
    let (version, url) = match (&args.archive, &args.browser_version) {
        (Some(_), Some(v)) => (v.clone(), None),
        (Some(_), None) => {
            return Err(Failure::Usage(
                "--archive needs --browser-version (the version of the archive)".into(),
            ))
        }
        (None, Some(v)) => (v.clone(), Some(versioned_url(v, platform))),
        (None, None) => {
            let body = run_tool("curl", curl(true).arg(INDEX_URL), true)?;
            let index: Value = serde_json::from_slice(&body)
                .map_err(|e| env_err("the Chrome for Testing version list is not JSON", e))?;
            let (v, u) = stable_download(&index, platform).map_err(Failure::Environment)?;
            (v, Some(u))
        }
    };

    let dest = cache.join(format!("{platform}-{version}"));
    if !args.force {
        if let Some(exe) = shell_below(&dest) {
            return Ok(installed(&version, platform, &exe, false));
        }
    }

    std::fs::create_dir_all(&cache)
        .map_err(|e| env_err(&format!("cannot create {}", cache.display()), e))?;
    remove_stale_scratch(&cache);
    let scratch = Scratch(cache.join(format!(".tmp-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&scratch.0);
    std::fs::create_dir_all(&scratch.0)
        .map_err(|e| env_err(&format!("cannot create {}", scratch.0.display()), e))?;

    let zip = match (&args.archive, url) {
        (Some(file), _) => {
            if !file.is_file() {
                return Err(Failure::Environment(format!(
                    "no such archive: {}",
                    file.display()
                )));
            }
            file.clone()
        }
        (None, Some(url)) => {
            if !quiet {
                eprintln!("Downloading {PRODUCT} {version} ({platform})");
            }
            let zip = scratch.0.join("download.zip");
            run_tool(
                "curl",
                curl(quiet).arg("--output").arg(&zip).arg(&url),
                quiet,
            )?;
            zip
        }
        (None, None) => unreachable!("a download always has a URL"),
    };

    let unpacked = scratch.0.join("unpacked");
    run_tool(
        "unzip",
        Command::new("unzip")
            .arg("-q")
            .arg(&zip)
            .arg("-d")
            .arg(&unpacked),
        true,
    )?;
    let exe = shell_below(&unpacked)
        .ok_or_else(|| Failure::Environment(format!("the archive holds no {PRODUCT} program")))?;
    // It must start here: on Linux it needs system libraries (NSS, fonts).
    run_tool(PRODUCT, Command::new(&exe).arg("--version"), true).map_err(|e| match e {
        Failure::Environment(m) => Failure::Environment(format!(
            "the downloaded {PRODUCT} does not start on this machine ({m}); \
             on Linux it needs Chrome's system libraries"
        )),
        other => other,
    })?;

    let inside = exe
        .strip_prefix(&unpacked)
        .map_err(|e| Failure::Internal(e.to_string()))?
        .to_path_buf();
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .map_err(|e| env_err(&format!("cannot replace {}", dest.display()), e))?;
    }
    std::fs::rename(&unpacked, &dest)
        .map_err(|e| env_err(&format!("cannot write {}", dest.display()), e))?;
    Ok(installed(&version, platform, &dest.join(inside), true))
}

fn path(args: &BrowserPathArgs) -> Result<Outcome, Failure> {
    if cfg!(windows) {
        return Err(Failure::Environment(
            "html layers are not supported on Windows in this version".into(),
        ));
    }
    let env = std::env::var_os("FASTFRAMES_CHROME");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path_var = std::env::var_os("PATH");
    let found = fastframes_web::find_chrome(
        args.chrome_path.as_deref(),
        env.as_deref(),
        home.as_deref(),
        path_var.as_deref(),
    )
    .map_err(|e| Failure::Environment(e.to_string()))?;
    Ok(Outcome::ok(
        json!({"ok": true, "path": found.to_string_lossy()}),
        format!("{}\n", found.display()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platforms_with_a_build() {
        assert_eq!(platform_of("macos", "aarch64"), Some("mac-arm64"));
        assert_eq!(platform_of("macos", "x86_64"), Some("mac-x64"));
        assert_eq!(platform_of("linux", "x86_64"), Some("linux64"));
        assert_eq!(platform_of("linux", "aarch64"), None);
        assert_eq!(platform_of("windows", "x86_64"), None);
    }

    #[test]
    fn versions_are_four_numbers() {
        assert!(valid_version("140.0.7339.82"));
        for bad in [
            "140",
            "140.0.7339",
            "140.0.7339.82.1",
            "stable",
            "1..2.3",
            "../1.2.3",
            "",
        ] {
            assert!(!valid_version(bad), "{bad}");
        }
    }

    #[test]
    fn a_version_has_one_download() {
        assert_eq!(
            versioned_url("140.0.7339.82", "linux64"),
            "https://storage.googleapis.com/chrome-for-testing-public/140.0.7339.82/linux64/\
             chrome-headless-shell-linux64.zip"
        );
    }

    #[test]
    fn the_stable_download_is_read_from_the_index() {
        let url = versioned_url("140.0.7339.82", "mac-arm64");
        let index = json!({"channels": {"Stable": {
            "version": "140.0.7339.82",
            "downloads": {
                "chrome": [{"platform": "mac-arm64", "url": "https://example.com/chrome.zip"}],
                "chrome-headless-shell": [
                    {"platform": "linux64", "url": versioned_url("140.0.7339.82", "linux64")},
                    {"platform": "mac-arm64", "url": url},
                ],
            },
        }}});
        assert_eq!(
            stable_download(&index, "mac-arm64"),
            Ok(("140.0.7339.82".to_string(), url))
        );
        assert!(stable_download(&index, "mac-x64")
            .unwrap_err()
            .contains("mac-x64"));
        assert!(stable_download(&json!({}), "mac-x64").is_err());
    }

    #[test]
    fn a_download_outside_chrome_for_testing_is_refused() {
        let index = json!({"channels": {"Stable": {
            "version": "140.0.7339.82",
            "downloads": {"chrome-headless-shell": [
                {"platform": "linux64", "url": "https://example.com/shell.zip"},
            ]},
        }}});
        assert!(stable_download(&index, "linux64")
            .unwrap_err()
            .contains("outside"));
    }
}
