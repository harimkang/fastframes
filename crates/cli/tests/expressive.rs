//! The showcase under `examples/expressive-9x16` must keep working: it checks
//! clean for the Shorts safe zone, makes a contact sheet, and renders to a
//! 1080x1920, 30 fps stream.
//!
//! The example's text fonts are copied in by its `make-assets.sh`; only the
//! render test needs FFmpeg and is skipped, with a note, without it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

mod support;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example_dir() -> PathBuf {
    repo().join("examples/expressive-9x16")
}

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok()
}

/// A copy of the example (without any `assets/` already there) in a new
/// temporary directory named after `tag`, with its fonts copied in by
/// `make-assets.sh`.
fn project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fastframes-expressive-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("fonts")).unwrap();
    let src = example_dir();
    for file in ["expressive.ff.json", "logo.svg"] {
        std::fs::copy(src.join(file), dir.join(file)).unwrap();
    }
    for entry in std::fs::read_dir(src.join("fonts")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), dir.join("fonts").join(entry.file_name())).unwrap();
    }
    let status = Command::new("sh")
        .arg(src.join("make-assets.sh"))
        .arg(dir.join("assets"))
        .status()
        .expect("make-assets.sh runs");
    assert!(status.success(), "make-assets.sh failed");
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fastframes"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("the binary runs")
}

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is one JSON document ({e}): {}\nstderr: {}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

#[test]
fn showcase_checks_clean_for_shorts() {
    let dir = project("check");
    let out = run(
        &dir,
        &[
            "check",
            "expressive.ff.json",
            "--safe-zone",
            "shorts",
            "--json",
        ],
    );
    let report = json(&out);
    assert_eq!(report["errors"], 0, "{report:#}");
    assert_eq!(report["warnings"], 0, "{report:#}");
    assert_eq!(out.status.code(), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every native addition the README lists is in the document, so the
/// showcase cannot quietly lose one.
#[test]
fn showcase_uses_every_native_addition() {
    let text = std::fs::read_to_string(example_dir().join("expressive.ff.json")).unwrap();
    for needle in [
        "\"effects.0.radius\"",
        "\"backdrop\"",
        "\"type\": \"stack\"",
        "\"spans\"",
        "\"underline\": true",
        "✨",
        "مرحبا",
        "안녕하세요",
        "\"stroke.trim.end\"",
        "\"dash\"",
        "\"motion\"",
        "\"motion.progress\"",
        "\"mask\"",
        "\"blend\": \"screen\"",
        "\"type\": \"repeat\"",
        "\"count\": 12",
        "\"wiggle\"",
        "\"logo.svg\"",
    ] {
        assert!(text.contains(needle), "the showcase lost {needle}");
    }
}

#[test]
fn showcase_makes_a_sheet() {
    let dir = project("sheet");
    let out = run(
        &dir,
        &["sheet", "expressive.ff.json", "-o", "sheet.png", "--json"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v = json(&out);
    assert!(!v["cells"].as_array().expect("cells").is_empty(), "{v:#}");
    assert!(dir.join("sheet.png").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn showcase_renders_1080x1920_at_30_fps() {
    if !have_ffmpeg() {
        support::skip(
            "showcase_renders_1080x1920_at_30_fps",
            "ffmpeg/ffprobe are not installed",
            "FASTFRAMES_REQUIRE_FFMPEG",
        );
        return;
    }
    let dir = project("render");
    let inspect = json(&run(&dir, &["inspect", "expressive.ff.json", "--json"]));
    assert_eq!(inspect["frames"], 240, "8 s at 30 fps: {inspect:#}");

    // One second from the middle (the mask reveal and the badge's entrance)
    // keeps the test quick in debug builds; the stream's size and rate do
    // not depend on the range.
    let out = run(
        &dir,
        &[
            "render",
            "expressive.ff.json",
            "-o",
            "expressive.mp4",
            "--force",
            "--preset",
            "ultrafast",
            "--range",
            "120..150",
            "--json",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = json(&out);
    assert_eq!(summary["frames"], 30, "{summary:#}");

    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,r_frame_rate",
            "-of",
            "json",
            "expressive.mp4",
        ])
        .current_dir(&dir)
        .output()
        .expect("ffprobe runs");
    let probe: Value = serde_json::from_slice(&probe.stdout).expect("ffprobe JSON");
    let video = &probe["streams"][0];
    assert_eq!(video["width"], 1080, "{probe:#}");
    assert_eq!(video["height"], 1920, "{probe:#}");
    assert_eq!(video["r_frame_rate"], "30/1", "{probe:#}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The benchmark's six-second cut of the showcase checks clean with the files
/// `bench/run.sh` copies next to it.
#[test]
fn bench_scene_checks_clean() {
    let dir = std::env::temp_dir().join(format!(
        "fastframes-expressive-bench-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for file in [
        "bench/scenes/expressive-9x16-6s.ff.json",
        "examples/short-9x16/fonts/Pretendard-Bold.otf",
        "examples/short-9x16/fonts/Pretendard-Regular.otf",
        "crates/text/tests/fonts/NotoSansArabic-subset.ttf",
        "examples/expressive-9x16/fonts/NotoColorEmoji-subset.ttf",
        "examples/expressive-9x16/logo.svg",
    ] {
        let src = repo().join(file);
        std::fs::copy(&src, dir.join(src.file_name().unwrap())).unwrap();
    }
    let out = run(
        &dir,
        &[
            "check",
            "expressive-9x16-6s.ff.json",
            "--safe-zone",
            "shorts",
            "--json",
        ],
    );
    let report = json(&out);
    assert_eq!(report["errors"], 0, "{report:#}");
    assert_eq!(report["warnings"], 0, "{report:#}");
    let inspect = json(&run(
        &dir,
        &["inspect", "expressive-9x16-6s.ff.json", "--json"],
    ));
    assert_eq!(inspect["frames"], 180, "6 s at 30 fps: {inspect:#}");
    let _ = std::fs::remove_dir_all(&dir);
}
