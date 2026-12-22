//! A quick guard (not a benchmark) on the memory bound of the render
//! pipeline: the benchmark's shapes scene, rendered at a fifth of its size,
//! never holds more than `2 * workers` rendered frames at once
//! (`peak_batch_frames` counts the frames actually held). The scene is
//! encoder-bound, so rendering runs ahead as far as the pipeline lets it: a
//! hand-over that stopped bounding it would show here. Skipped (with a note)
//! when FFmpeg is not installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

mod support;

fn have_ffmpeg() -> bool {
    let ok = |p: &str| {
        Command::new(p)
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let found = ok("ffmpeg") && ok("ffprobe");
    if !found {
        support::skip(
            "a bench guard test",
            "ffmpeg/ffprobe are not installed",
            "FASTFRAMES_REQUIRE_FFMPEG",
        );
    }
    found
}

/// The shapes scene with the canvas and every pixel value scaled by `k`.
fn small_shapes_scene(k: f64) -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/scenes/shapes-9x16-5s.ff.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let scale = |v: &mut Value| {
        let x = v.as_f64().unwrap();
        *v = Value::from((x * k).round() as i64);
    };
    scale(&mut doc["canvas"]["width"]);
    scale(&mut doc["canvas"]["height"]);
    let node = &mut doc["tracks"][0]["clips"][0];
    for key in ["x", "y", "w", "h"] {
        scale(&mut node["box"][key]);
    }
    for anim in node["animate"].as_array_mut().unwrap() {
        if anim["prop"] == "box.x" {
            for key in anim["keyframes"].as_array_mut().unwrap() {
                scale(&mut key["value"]);
            }
        }
    }
    doc
}

#[test]
fn the_shapes_scene_keeps_batches_within_twice_the_workers() {
    if !have_ffmpeg() {
        return;
    }
    let dir: PathBuf =
        std::env::temp_dir().join(format!("fastframes-bench-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let doc = small_shapes_scene(0.2);
    assert_eq!(doc["canvas"]["width"], 216);
    std::fs::write(dir.join("shapes.ff.json"), doc.to_string()).unwrap();
    for workers in ["1", "3", "8"] {
        let o = Command::new(env!("CARGO_BIN_EXE_fastframes"))
            .args(["render", "shapes.ff.json", "-o", "out.mp4", "--force"])
            .args(["--workers", workers, "--stats-json", "stats.json", "--json"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let stats: Value =
            serde_json::from_slice(&std::fs::read(dir.join("stats.json")).unwrap()).unwrap();
        assert_eq!(stats["frames"], 150, "{stats}");
        let w = stats["workers"].as_u64().unwrap();
        assert_eq!(w.to_string(), workers);
        let peak = stats["peak_batch_frames"].as_u64().unwrap();
        assert!(peak >= 1 && peak <= w * 2, "{stats}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
