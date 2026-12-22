//! Helpers shared by the integration tests that use them (`mod support;`).
#![allow(dead_code)]

use std::path::PathBuf;

/// The Chrome to test with, or `None` after printing a skip note. Panics when
/// `FASTFRAMES_REQUIRE_CHROME=1` and no Chrome is found.
pub fn chrome_or_skip(test: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        println!("skipping {test}: Chrome not available (html layers are unsupported on Windows)");
        return None;
    }
    let env = std::env::var_os("FASTFRAMES_CHROME");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path_var = std::env::var_os("PATH");
    match fastframes_web::find_chrome(None, env.as_deref(), home.as_deref(), path_var.as_deref()) {
        Ok(p) => Some(p),
        Err(e) => {
            if required("FASTFRAMES_REQUIRE_CHROME") {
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

/// The page time-limit scale the Chrome tests run fastframes with, unless
/// `FASTFRAMES_HTML_TIMEOUT_SCALE` is set for the test run: these tests are
/// about what the pages draw and report, not about speed, and must pass on
/// a busy machine (several builds at once). Tests of the limits themselves
/// set their own scale.
pub const PATIENT_SCALE: &str = "4";

/// Sets the patient page limits (see [`PATIENT_SCALE`]) on `c`.
pub fn patient(c: &mut std::process::Command) -> &mut std::process::Command {
    if std::env::var_os("FASTFRAMES_HTML_TIMEOUT_SCALE").is_none() {
        c.env("FASTFRAMES_HTML_TIMEOUT_SCALE", PATIENT_SCALE);
    }
    c
}

/// Whether `FASTFRAMES_REQUIRE_ALL=1`: every test requirement (Chrome,
/// FFmpeg, test fonts, a local GSAP) must be present, and a test that would
/// skip fails instead.
pub fn require_all() -> bool {
    std::env::var_os("FASTFRAMES_REQUIRE_ALL").is_some_and(|v| v == "1")
}

/// Whether the requirement named by `var` (e.g. `FASTFRAMES_REQUIRE_FFMPEG`)
/// must be present, directly or through `FASTFRAMES_REQUIRE_ALL=1`.
pub fn required(var: &str) -> bool {
    require_all() || std::env::var_os(var).is_some_and(|v| v == "1")
}

/// Whether FFmpeg and ffprobe are on the PATH. When they are not, prints a
/// skip note, or panics when `FASTFRAMES_REQUIRE_FFMPEG=1` (or
/// `FASTFRAMES_REQUIRE_ALL=1`).
pub fn ffmpeg_or_skip(test: &str) -> bool {
    let found = ["ffmpeg", "ffprobe"].iter().all(|tool| {
        std::process::Command::new(tool)
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    if !found {
        if required("FASTFRAMES_REQUIRE_FFMPEG") {
            panic!("{test}: FFmpeg is required (FASTFRAMES_REQUIRE_FFMPEG=1 or FASTFRAMES_REQUIRE_ALL=1) but ffmpeg/ffprobe were not found");
        }
        println!("skipping {test}: ffmpeg/ffprobe are not installed");
    }
    found
}

/// Skips `test` for a missing requirement (`why`) with a note, or panics
/// when `var` (or `FASTFRAMES_REQUIRE_ALL`) is `1`.
pub fn skip(test: &str, why: &str, var: &str) {
    if required(var) {
        panic!("{test}: {why}, but {var}=1 or FASTFRAMES_REQUIRE_ALL=1 requires it");
    }
    println!("skipping {test}: {why}");
}
