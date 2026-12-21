//! `fastframes import-html`: HTML compositions (HyperFrames projects) turned
//! into documents with an `html` node, against the built binary.
//!
//! The import itself needs neither Chrome nor FFmpeg. Tests that capture
//! pages skip with a note when no Chrome is found (and fail instead when
//! `FASTFRAMES_REQUIRE_CHROME=1`); tests of the compositions under
//! `bench/hyperframes` also need GSAP 3.15.0, which is never downloaded: they
//! run only when `FASTFRAMES_TEST_GSAP` names a local `gsap.min.js`, mapped
//! with `--map-url` to the CDN address the pages load it from.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{json, Value};

mod support;
use support::chrome_or_skip;

static COUNTER: AtomicU32 = AtomicU32::new(0);

const GSAP_URL: &str = "https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hf")
        .join(name)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A temporary working directory, removed on drop.
struct Work {
    dir: PathBuf,
}

impl Work {
    fn new() -> Work {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("fastframes-import-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Work {
            dir: dir.canonicalize().unwrap(),
        }
    }

    /// Copies `from` to `<dir>/<name>` and returns the copy's path.
    fn copy(&self, from: &Path, name: &str) -> PathBuf {
        let to = self.dir.join(name);
        copy_dir(from, &to);
        to
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fastframes"));
        c.args(args).current_dir(&self.dir);
        support::patient(&mut c);
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("the binary runs")
    }

    fn read_json(&self, rel: &str) -> Value {
        let bytes = std::fs::read(self.path(rel)).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("exited normally")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn json_of(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is one JSON document ({e}): {}\nstderr: {}",
            stdout(o),
            stderr(o)
        )
    })
}

fn diags<'a>(v: &'a Value, code: &str) -> Vec<&'a Value> {
    v["diagnostics"]
        .as_array()
        .map(|a| a.iter().filter(|d| d["code"] == code).collect())
        .unwrap_or_default()
}

fn have_ffmpeg(test: &str) -> bool {
    let ok = Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok();
    if !ok {
        support::skip(
            test,
            "FFmpeg not available (install ffmpeg and ffprobe)",
            "FASTFRAMES_REQUIRE_FFMPEG",
        );
    }
    ok
}

fn ffmpeg(args: &[&str]) {
    let o = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .output()
        .expect("ffmpeg runs");
    assert!(o.status.success(), "ffmpeg failed: {}", stderr(&o));
}

/// Chrome and a local GSAP 3.15.0 (`FASTFRAMES_TEST_GSAP`), or `None` after a
/// skip note.
fn chrome_and_gsap(test: &str) -> Option<(PathBuf, PathBuf)> {
    let chrome = chrome_or_skip(test)?;
    match std::env::var_os("FASTFRAMES_TEST_GSAP").map(PathBuf::from) {
        Some(p) if p.is_file() => Some((chrome, p)),
        _ => {
            support::skip(
                test,
                "set FASTFRAMES_TEST_GSAP to the path of gsap.min.js 3.15.0 \
                 (npm pack gsap@3.15.0; package/dist/gsap.min.js)",
                "FASTFRAMES_REQUIRE_ALL",
            );
            None
        }
    }
}

fn map_gsap(gsap: &Path) -> String {
    format!("{GSAP_URL}={}", gsap.display())
}

/// Straight RGBA pixels of a PNG file.
fn png(path: &Path) -> image::RgbaImage {
    image::open(path).unwrap().to_rgba8()
}

/// Renders the frame at `t` of `doc` (relative to the work directory) to
/// `<doc>-<t>.png` and returns the image.
fn frame(w: &Work, doc: &str, t: f64, chrome: &Path, extra: &[&str]) -> image::RgbaImage {
    let out = format!("{doc}-{t}.png");
    let at = t.to_string();
    let mut args = vec![
        "frame",
        doc,
        "--at",
        &at,
        "-o",
        &out,
        "--chrome-path",
        chrome.to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    let o = w.run(&args);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    png(&w.path(&out))
}

// --- without Chrome -----------------------------------------------------------------

#[test]
fn imports_the_shapes_composition() {
    let w = Work::new();
    w.copy(
        &repo().join("bench/hyperframes/shapes-9x16-5s"),
        "shapes-9x16-5s",
    );
    let o = w.run(&["import-html", "shapes-9x16-5s", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    assert_eq!(v["ok"], true, "{v:#}");
    assert_eq!(v["errors"], 0, "{v:#}");
    assert_eq!(v["output"], "shapes-9x16-5s/composition.ff.json");
    assert_eq!(v["map_url"][0]["url"], GSAP_URL, "{v:#}");
    assert_eq!(
        v["map_url"][0]["arg"],
        format!("--map-url '{GSAP_URL}=shapes-9x16-5s/vendor/gsap.min.js'")
    );
    let skipped = v["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{v:#}");
    assert_eq!(skipped[0]["check"], "html");

    let doc = w.read_json("shapes-9x16-5s/composition.ff.json");
    assert_eq!(
        doc,
        json!({
            "format": "fastframes",
            "version": 1,
            "canvas": {"width": 1080, "height": 1920, "fps": 30},
            "tracks": [{
                "id": "html",
                "clips": [{"id": "composition", "type": "html", "src": "index.html", "dur": 5, "seek": "auto"}]
            }]
        })
    );

    // The written document checks structurally without Chrome.
    let o = w.run(&[
        "check",
        "shapes-9x16-5s/composition.ff.json",
        "--chrome-path",
        "/nonexistent/chrome",
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    assert_eq!(json_of(&o)["errors"], 0);

    // Human output: the written path first, then the --map-url line.
    let o = w.run(&["import-html", "shapes-9x16-5s", "--skip-html", "--force"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let text = stdout(&o);
    assert!(
        text.starts_with("wrote shapes-9x16-5s/composition.ff.json\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "  <script src> loads {GSAP_URL}:\n    --map-url '{GSAP_URL}=shapes-9x16-5s/vendor/gsap.min.js'\n"
        )),
        "{text}"
    );
}

#[test]
fn output_is_deterministic() {
    let w = Work::new();
    w.copy(&fixture("basic"), "basic");
    let o = w.run(&["import-html", "basic", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let first = std::fs::read(w.path("basic/composition.ff.json")).unwrap();
    // Again, from another directory, through the HTML file's own path.
    let mut c = Command::new(env!("CARGO_BIN_EXE_fastframes"));
    let o = support::patient(&mut c)
        .args(["import-html", "index.html", "--skip-html", "--force"])
        .current_dir(w.path("basic"))
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let second = std::fs::read(w.path("basic/composition.ff.json")).unwrap();
    assert_eq!(first, second);
    let doc: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(
        doc["canvas"],
        json!({"width": 320, "height": 180, "fps": 30})
    );
    assert_eq!(doc["tracks"].as_array().unwrap().len(), 1);
    assert!(String::from_utf8(first).unwrap().ends_with("}\n"));
}

#[test]
fn media_becomes_audio_nodes() {
    if !have_ffmpeg("media_becomes_audio_nodes") {
        return;
    }
    let w = Work::new();
    let dir = w.copy(&fixture("media"), "media");
    let assets = dir.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    let a = |n: &str| assets.join(n).to_str().unwrap().to_string();
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=3",
        &a("tone.wav"),
    ]);
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x180:rate=30:duration=2",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=220:sample_rate=48000:duration=2",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-shortest",
        &a("clip.mp4"),
    ]);
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x180:rate=30:duration=2",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        &a("silent.mp4"),
    ]);
    let o = w.run(&["import-html", "media", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    assert_eq!(v["errors"], 0, "{v:#}");
    let doc = w.read_json("media/composition.ff.json");
    // The two overlap, so each has its own track.
    assert_eq!(
        doc["tracks"].as_array().unwrap()[1..],
        [
            json!({"id": "audio", "clips": [
                {"id": "music", "type": "audio", "src": "assets/tone.wav", "at": 0.5, "dur": 1.5,
                 "trim": {"in": 0.25}, "volume": 0.8, "fade_in": 0.5, "fade_out": 1}
            ]}),
            json!({"id": "audio_2", "clips": [
                {"id": "bg", "type": "audio", "src": "assets/clip.mp4", "at": 0, "dur": 2, "volume": 1}
            ]}),
        ],
        "{doc:#}"
    );
    // Written next to the composition's parent: paths gain the folder.
    let o = w.run(&[
        "import-html",
        "media",
        "-o",
        "top.ff.json",
        "--skip-html",
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let doc = w.read_json("top.ff.json");
    assert_eq!(doc["tracks"][0]["clips"][0]["src"], "media/index.html");
    assert_eq!(doc["tracks"][1]["clips"][0]["src"], "media/assets/tone.wav");
}

/// A directory holding no `ffprobe` (nor anything else), for PATH.
fn empty_path(w: &Work) -> PathBuf {
    let p = w.path("empty-bin");
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn without_ffprobe_unmuted_videos_are_imported_with_a_note() {
    let w = Work::new();
    let dir = w.copy(&fixture("media"), "media");
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    for f in ["tone.wav", "clip.mp4", "silent.mp4"] {
        std::fs::write(dir.join("assets").join(f), b"").unwrap();
    }
    let o = w
        .command(&["import-html", "media", "--skip-html", "--json"])
        .env("PATH", empty_path(&w))
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let notes = v["notes"].as_array().unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n.as_str().unwrap().contains("ffprobe was not found")),
        "{v:#}"
    );
    let doc = w.read_json("media/composition.ff.json");
    let ids: Vec<&str> = doc["tracks"].as_array().unwrap()[1..]
        .iter()
        .flat_map(|t| t["clips"].as_array().unwrap())
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["music", "bg", "silent"]);
}

#[test]
fn nested_compositions_are_reported() {
    let w = Work::new();
    w.copy(&fixture("nested"), "nested");
    let o = w.run(&["import-html", "nested", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_nested_composition_unsupported");
    assert_eq!(d.len(), 1, "{v:#}");
    assert_eq!(d[0]["severity"], "warning");
    assert!(
        d[0]["message"]
            .as_str()
            .unwrap()
            .contains("compositions/intro.html"),
        "{v:#}"
    );
    assert!(!d[0]["next"].as_array().unwrap().is_empty());
    let o = w.run(&["import-html", "nested", "--skip-html", "--force"]);
    assert!(
        stdout(&o).contains("warning[html_nested_composition_unsupported]"),
        "{}",
        stdout(&o)
    );
}

#[test]
fn no_root_is_import_no_composition() {
    let w = Work::new();
    std::fs::create_dir_all(w.path("plain")).unwrap();
    std::fs::write(
        w.path("plain/index.html"),
        "<!doctype html><!-- <div data-composition-id=\"x\"> --><div data-start=\"0\">hi</div>",
    )
    .unwrap();
    let o = w.run(&["import-html", "plain", "--json"]);
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    assert_eq!(diags(&v, "import_no_composition").len(), 1, "{v:#}");
    assert!(!w.path("plain/composition.ff.json").exists());
}

#[test]
fn missing_duration_needs_the_flag() {
    let w = Work::new();
    let dir = w.copy(&fixture("basic"), "basic");
    let html = std::fs::read_to_string(dir.join("index.html"))
        .unwrap()
        .replace(
            "data-composition-id=\"main\" data-start=\"0\" data-duration=\"2\"",
            "data-composition-id=\"main\" data-start=\"0\"",
        );
    std::fs::write(dir.join("index.html"), html).unwrap();
    let o = w.run(&["import-html", "basic", "--skip-html", "--json"]);
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "import_no_duration");
    assert_eq!(d.len(), 1, "{v:#}");
    assert!(d[0]["next"][0].as_str().unwrap().contains("--duration"));
    assert!(!w.path("basic/composition.ff.json").exists());

    let o = w.run(&["import-html", "basic", "--skip-html", "--duration", "4"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let doc = w.read_json("basic/composition.ff.json");
    assert_eq!(doc["tracks"][0]["clips"][0]["dur"], 4);

    for bad in ["0", "-1", "nan"] {
        let o = w.run(&["import-html", "basic", "--force", "--duration", bad]);
        assert_eq!(code(&o), 2, "--duration {bad}: {}", stderr(&o));
    }
}

#[test]
fn output_outside_the_composition_tree_is_refused() {
    let w = Work::new();
    w.copy(&fixture("basic"), "basic");
    std::fs::create_dir_all(w.path("elsewhere")).unwrap();
    let o = w.run(&[
        "import-html",
        "basic",
        "-o",
        "elsewhere/doc.ff.json",
        "--skip-html",
        "--json",
    ]);
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    assert_eq!(json_of(&o)["error"]["kind"], "usage");
    assert!(!w.path("elsewhere/doc.ff.json").exists());
    // A subdirectory of the composition is outside its tree too.
    std::fs::create_dir_all(w.path("basic/sub")).unwrap();
    let o = w.run(&["import-html", "basic", "-o", "basic/sub/doc.ff.json"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    // Never over the page itself.
    let o = w.run(&["import-html", "basic", "-o", "basic/index.html", "--force"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(std::fs::read_to_string(w.path("basic/index.html"))
        .unwrap()
        .contains("data-composition-id"));
}

#[test]
fn existing_output_needs_force() {
    let w = Work::new();
    w.copy(&fixture("basic"), "basic");
    std::fs::write(w.path("basic/composition.ff.json"), "keep").unwrap();
    let o = w.run(&["import-html", "basic", "--skip-html"]);
    assert_eq!(code(&o), 3, "{}{}", stdout(&o), stderr(&o));
    assert!(stderr(&o).contains("--force"), "{}", stderr(&o));
    assert_eq!(
        std::fs::read_to_string(w.path("basic/composition.ff.json")).unwrap(),
        "keep"
    );
    let o = w.run(&["import-html", "basic", "--skip-html", "--force"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    assert_eq!(w.read_json("basic/composition.ff.json")["version"], 1);
}

#[test]
fn bad_inputs_are_usage_or_environment_errors() {
    let w = Work::new();
    w.copy(&fixture("basic"), "basic");
    let o = w.run(&["import-html", "missing-dir"]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
    let o = w.run(&["import-html", "basic", "--fps", "0"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    std::fs::write(w.path("basic/notes.txt"), "x").unwrap();
    let o = w.run(&["import-html", "basic/notes.txt"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    // A root without a usable size.
    std::fs::create_dir_all(w.path("nosize")).unwrap();
    std::fs::write(
        w.path("nosize/index.html"),
        "<div data-composition-id=\"m\" data-duration=\"1\" data-width=\"wide\" data-height=\"9\"></div>",
    )
    .unwrap();
    let o = w.run(&["import-html", "nosize", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    assert_eq!(diags(&json_of(&o), "invalid_value").len(), 1);
}

// --- with Chrome --------------------------------------------------------------------

#[test]
fn late_clip_is_hidden_before_its_start() {
    let Some(chrome) = chrome_or_skip("late_clip_is_hidden_before_its_start") else {
        return;
    };
    let w = Work::new();
    w.copy(&fixture("basic"), "basic");
    let o = w.run(&["import-html", "basic", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let doc = "basic/composition.ff.json";
    // `#late` (red, 200..280 x 40..120) starts at 1 s, over the blue plate.
    let before = frame(&w, doc, 0.5, &chrome, &[]);
    let after = frame(&w, doc, 1.5, &chrome, &[]);
    assert_eq!(before.get_pixel(240, 80).0, [0, 0, 255, 255]);
    assert_eq!(after.get_pixel(240, 80).0, [255, 0, 0, 255]);
    // The CSS animation follows the frame time.
    let bar = |img: &image::RgbaImage| {
        (20..120)
            .filter(|&x| img.get_pixel(x, 150).0[1] > 200)
            .count()
    };
    assert!(
        bar(&before) < bar(&after),
        "{} {}",
        bar(&before),
        bar(&after)
    );
}

#[test]
fn raf_only_page_has_no_seek_target() {
    let Some(chrome) = chrome_or_skip("raf_only_page_has_no_seek_target") else {
        return;
    };
    let w = Work::new();
    w.copy(&fixture("raf-only"), "raf-only");
    let o = w.run(&[
        "import-html",
        "raf-only",
        "--chrome-path",
        chrome.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    assert!(
        v["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("requestAnimationFrame")),
        "{v:#}"
    );
    let d = diags(&v, "html_no_seek_target");
    assert_eq!(d.len(), 1, "{v:#}");
    let message = d[0]["message"].as_str().unwrap();
    // "... it made <n> requestAnimationFrame and <m> timer calls ..."
    let count: u64 = message
        .split(" requestAnimationFrame")
        .next()
        .and_then(|s| s.rsplit(' ').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no rAF count in: {message}"));
    assert!(count >= 1, "{message}");
}

#[test]
fn unregistered_tweens_are_reported() {
    let Some((chrome, gsap)) = chrome_and_gsap("unregistered_tweens_are_reported") else {
        return;
    };
    let w = Work::new();
    w.copy(&fixture("unregistered"), "unregistered");
    let o = w.run(&[
        "import-html",
        "unregistered",
        "--chrome-path",
        chrome.to_str().unwrap(),
        "--map-url",
        &map_gsap(&gsap),
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_unregistered_tweens");
    assert_eq!(d.len(), 1, "{v:#}");
    assert!(
        d[0]["message"].as_str().unwrap().contains(" 2 GSAP"),
        "{v:#}"
    );
    assert!(diags(&v, "html_network_blocked").is_empty(), "{v:#}");
}

/// The centroid of the box's purple pixels (`#7c3aed` over `#101010` at any
/// opacity), or `None` when there are none.
fn purple_centroid(img: &image::RgbaImage) -> Option<(f64, f64)> {
    let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
    for (x, y, p) in img.enumerate_pixels() {
        let [r, g, b, _] = p.0;
        if b > 80 && b as i32 > g as i32 + 50 && r as i32 > g as i32 + 15 {
            sx += x as f64;
            sy += y as f64;
            n += 1.0;
        }
    }
    (n > 0.0).then(|| (sx / n, sy / n))
}

#[test]
fn imported_shapes_follow_the_gsap_timeline() {
    let Some((chrome, gsap)) = chrome_and_gsap("imported_shapes_follow_the_gsap_timeline") else {
        return;
    };
    let w = Work::new();
    w.copy(
        &repo().join("bench/hyperframes/shapes-9x16-5s"),
        "shapes-9x16-5s",
    );
    let o = w.run(&["import-html", "shapes-9x16-5s", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let map = map_gsap(&gsap);
    let doc = "shapes-9x16-5s/composition.ff.json";
    let xs: Vec<(f64, f64)> = [0.5, 2.5, 4.5]
        .iter()
        .map(|&t| {
            purple_centroid(&frame(&w, doc, t, &chrome, &["--map-url", &map]))
                .unwrap_or_else(|| panic!("no box at {t}"))
        })
        .collect();
    // power3.inOut(0.5) = 0.5: x = 50 + 680 * 0.5 + 150 (half the box).
    let (x, y) = xs[1];
    assert!((x - 540.0).abs() <= 3.0, "{xs:?}");
    assert!((y - 960.0).abs() <= 3.0, "{xs:?}");
    assert!(xs[0].0 < xs[1].0 && xs[1].0 < xs[2].0, "{xs:?}");
}

#[test]
fn imported_kinetic_text_moves() {
    let Some((chrome, gsap)) = chrome_and_gsap("imported_kinetic_text_moves") else {
        return;
    };
    let w = Work::new();
    w.copy(
        &repo().join("bench/hyperframes/kinetic-16x9-4s"),
        "kinetic-16x9-4s",
    );
    let o = w.run(&["import-html", "kinetic-16x9-4s", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let map = map_gsap(&gsap);
    let doc = "kinetic-16x9-4s/composition.ff.json";
    let a = frame(&w, doc, 1.0, &chrome, &["--map-url", &map]);
    let b = frame(&w, doc, 2.0, &chrome, &["--map-url", &map]);
    assert_eq!(a.dimensions(), (1920, 1080));
    assert_ne!(a.as_raw(), b.as_raw());
}

#[test]
fn imported_video_page_seeks_its_video() {
    let Some((chrome, gsap)) = chrome_and_gsap("imported_video_page_seeks_its_video") else {
        return;
    };
    if !have_ffmpeg("imported_video_page_seeks_its_video") {
        return;
    }
    let w = Work::new();
    video_scene(&w);
    let o = w.run(&[
        "import-html",
        "video-korean-9x16-6s",
        "--skip-html",
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    // The page's video is muted: no audio node.
    let doc_v = w.read_json("video-korean-9x16-6s/composition.ff.json");
    assert_eq!(doc_v["tracks"].as_array().unwrap().len(), 1, "{doc_v:#}");
    let map = map_gsap(&gsap);
    let doc = "video-korean-9x16-6s/composition.ff.json";
    let a = frame(&w, doc, 1.0, &chrome, &["--map-url", &map]);
    let b = frame(&w, doc, 2.0, &chrome, &["--map-url", &map]);
    // The background above the title (rows 0..200) is the video only.
    let region = |img: &image::RgbaImage| -> Vec<u8> {
        (0..200)
            .flat_map(|y| (0..1080).map(move |x| (x, y)))
            .flat_map(|(x, y)| img.get_pixel(x, y).0)
            .collect()
    };
    assert_ne!(region(&a), region(&b));
}

/// Copies the bench video scene into `w` with the clip `bench/run.sh`
/// generates for it.
fn video_scene(w: &Work) {
    let dir = w.copy(
        &repo().join("bench/hyperframes/video-korean-9x16-6s"),
        "video-korean-9x16-6s",
    );
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    let clip = dir.join("assets/clip.mp4");
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=1920x1080:rate=30:duration=6",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=6",
        "-c:v",
        "libx264",
        "-preset",
        "fast",
        "-crf",
        "23",
        "-pix_fmt",
        "yuv420p",
        "-g",
        "30",
        "-c:a",
        "aac",
        "-ac",
        "2",
        "-shortest",
        clip.to_str().unwrap(),
    ]);
}

/// The first frame shows the video's first frame: a paused video already at
/// the frame's time is still seeked, so the page waits for its picture.
/// (Without the seek chrome-headless-shell captured the page with no video.)
#[test]
fn imported_video_page_shows_the_video_in_its_first_frame() {
    let test = "imported_video_page_shows_the_video_in_its_first_frame";
    let Some((chrome, gsap)) = chrome_and_gsap(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let w = Work::new();
    video_scene(&w);
    let o = w.run(&["import-html", "video-korean-9x16-6s", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let map = map_gsap(&gsap);
    let img = frame(
        &w,
        "video-korean-9x16-6s/composition.ff.json",
        0.0,
        &chrome,
        &["--map-url", &map, "--no-cache"],
    );
    // Above the title (rows 0..200) only the video is drawn; the test
    // pattern is bright there, the page background is near black.
    let bright = (0..200)
        .flat_map(|y| (0..1080).map(move |x| (x, y)))
        .filter(|&(x, y)| img.get_pixel(x, y).0[..3].iter().any(|&c| c > 128))
        .count();
    assert!(
        bright > 1080 * 200 / 2,
        "only {bright} bright pixels: no video"
    );
}

/// Each frame shows the video's picture for its time: the clip's pictures
/// all differ in the first second, so neighbouring frames must too. (A
/// seek to exactly `n / 30` s once showed the picture before it in every
/// third frame: the clip's timestamps, stored in 1/15360 s and offset by
/// its B-frame delay, round to just after the frame time.)
#[test]
fn imported_video_page_shows_a_new_picture_in_every_frame() {
    let test = "imported_video_page_shows_a_new_picture_in_every_frame";
    let Some((chrome, gsap)) = chrome_and_gsap(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let w = Work::new();
    video_scene(&w);
    let o = w.run(&["import-html", "video-korean-9x16-6s", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let map = map_gsap(&gsap);
    let doc = "video-korean-9x16-6s/composition.ff.json";
    // Above the title (rows 0..200) only the video is drawn.
    let region = |img: &image::RgbaImage| -> Vec<u8> {
        (0..200)
            .flat_map(|y| (0..1080).map(move |x| (x, y)))
            .flat_map(|(x, y)| img.get_pixel(x, y).0)
            .collect()
    };
    let pictures: Vec<Vec<u8>> = (0..7)
        .map(|n| {
            region(&frame(
                &w,
                doc,
                f64::from(n) / 30.0,
                &chrome,
                &["--map-url", &map],
            ))
        })
        .collect();
    let repeated: Vec<usize> = (1..pictures.len())
        .filter(|&n| pictures[n] == pictures[n - 1])
        .collect();
    assert!(
        repeated.is_empty(),
        "frames repeat the picture before them: {repeated:?}"
    );
}

// --- fix round 1 ------------------------------------------------------------------

/// Writes `<work>/<dir>/index.html` with `body` inside a 320x180, 2 s root.
fn page(w: &Work, dir: &str, head: &str, body: &str) {
    std::fs::create_dir_all(w.path(dir)).unwrap();
    std::fs::write(
        w.path(&format!("{dir}/index.html")),
        format!(
            "<!doctype html><html><head><meta charset=\"utf-8\">{head}</head><body>\
             <div id=\"root\" data-composition-id=\"main\" data-start=\"0\" data-duration=\"2\" \
             data-width=\"320\" data-height=\"180\">{body}</div></body></html>"
        ),
    )
    .unwrap();
}

/// The value of a printed `--map-url '<URL>=<FILE>'` argument, unquoted.
fn map_arg_value(arg: &str) -> String {
    let quoted = arg
        .strip_prefix("--map-url ")
        .expect("a --map-url argument");
    quoted
        .strip_prefix('\'')
        .and_then(|q| q.strip_suffix('\''))
        .expect("single-quoted")
        .replace(r"'\''", "'")
}

fn notes(v: &Value) -> Vec<String> {
    v["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn printed_map_url_recipe_works_for_scheme_relative_and_uppercase_urls() {
    let Some(chrome) =
        chrome_or_skip("printed_map_url_recipe_works_for_scheme_relative_and_uppercase_urls")
    else {
        return;
    };
    let w = Work::new();
    page(
        &w,
        "net",
        "<script src=\"//cdn.example.com/lib.js\"></script>\
         <script src=\"HTTP://CDN.Example.COM:80/Up.js\"></script>\
         <script src=\"http://cdn.example.com/a/../\u{e9} b.js?q='x'&quot;<y>|\u{fc}\"></script>\
         <script src=\"http://cdn.example.com/p!$&()*+,;=@[]^`{|}~.js\"></script>\
         <script src=\"http://user:pw@B\u{dc}CHER.example\\x\\.\\y.js#f\"></script>",
        "<div id=\"box\" data-start=\"0\" data-duration=\"2\" style=\"width:20px;height:20px;background:#f00\"></div>",
    );
    let o = w.run(&["import-html", "net", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let urls: Vec<&str> = v["map_url"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["url"].as_str().unwrap())
        .collect();
    assert_eq!(
        urls,
        [
            "http://cdn.example.com/lib.js",
            "http://cdn.example.com/Up.js",
            "http://cdn.example.com/%C3%A9%20b.js?q=%27x%27%22%3Cy%3E|%C3%BC",
            "http://cdn.example.com/p!$&()*+,;=@[]%5E%60%7B%7C%7D~.js",
            "http://xn--bcher-kva.example/x/y.js",
        ]
    );
    // Follow the recipe literally: save each file where it says, pass the line.
    let mut args = vec![
        "check".to_string(),
        "net/composition.ff.json".to_string(),
        "--chrome-path".to_string(),
        chrome.to_str().unwrap().to_string(),
        "--json".to_string(),
    ];
    for m in v["map_url"].as_array().unwrap() {
        let file = w.path(m["file"].as_str().unwrap());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "window.__loaded = (window.__loaded || 0) + 1;").unwrap();
        args.push("--map-url".to_string());
        args.push(map_arg_value(m["arg"].as_str().unwrap()));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let o = w.run(&args);
    let v = json_of(&o);
    assert_eq!(code(&o), 0, "{v:#}");
    assert!(diags(&v, "html_network_blocked").is_empty(), "{v:#}");
}

#[test]
fn every_network_load_gets_a_line_unless_mapped() {
    let w = Work::new();
    page(
        &w,
        "res",
        "<link rel=\"stylesheet\" href=\"https://fonts.example.com/css2?family=X\">\
         <link rel=\"preconnect\" href=\"https://fonts.example.com\">\
         <style>@import url('https://s.example.com/a.css'); #b { background: url(\"https://s.example.com/b.png\") }</style>",
        "<img id=\"b\" src=\"https://img.example.com/c.png\">",
    );
    let o = w.run(&["import-html", "res", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let got: Vec<(&str, &str)> = v["map_url"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["url"].as_str().unwrap(), m["what"].as_str().unwrap()))
        .collect();
    assert_eq!(
        got,
        [
            ("https://fonts.example.com/css2?family=X", "<link href>"),
            ("https://s.example.com/a.css", "<style> url()"),
            ("https://s.example.com/b.png", "<style> url()"),
            ("https://img.example.com/c.png", "<img src>"),
        ]
    );
    // A URL the user already maps gets no line and no count.
    std::fs::write(w.path("c.png"), b"x").unwrap();
    let o = w.run(&[
        "import-html",
        "res",
        "--skip-html",
        "--force",
        "--json",
        "--map-url",
        "https://img.example.com/c.png=c.png",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    assert_eq!(v["map_url"].as_array().unwrap().len(), 3, "{v:#}");
    assert!(
        notes(&v).iter().any(|n| n.contains("loads 3 file(s)")),
        "{v:#}"
    );
}

#[test]
fn unusable_media_files_are_notes_not_nodes() {
    let w = Work::new();
    page(
        &w,
        "m",
        "",
        "<audio id=\"gone\" src=\"assets/missing.wav\" data-start=\"0\"></audio>\
         <audio id=\"dir\" src=\"assets/folder\" data-start=\"0\"></audio>\
         <audio id=\"link\" src=\"assets/outside.wav\" data-start=\"0\"></audio>\
         <audio id=\"back\" src=\"assets\\tone.wav\" data-start=\"0\" data-duration=\"1\"></audio>\
         <audio id=\"frag\" src=\"assets/tone.wav#t=0.5\" data-start=\"1\" data-duration=\"1\"></audio>",
    );
    std::fs::create_dir_all(w.path("m/assets/folder")).unwrap();
    std::fs::write(w.path("m/assets/tone.wav"), b"").unwrap();
    std::fs::write(w.path("secret.wav"), b"").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(w.path("secret.wav"), w.path("m/assets/outside.wav")).unwrap();
    let o = w
        .command(&["import-html", "m", "--skip-html", "--json"])
        .env("PATH", empty_path(&w))
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let n = notes(&v);
    let find = |id: &str| {
        n.iter()
            .find(|x| x.contains(&format!("id=\"{id}\"")))
            .cloned()
            .unwrap_or_default()
    };
    assert!(find("gone").contains("was not found"), "{n:#?}");
    assert!(find("dir").contains("is not a file"), "{n:#?}");
    #[cfg(unix)]
    assert!(find("link").contains("leaves the project folder"), "{n:#?}");
    assert!(find("frag").contains("#t=0.5"), "{n:#?}");
    assert!(!n.iter().any(|x| x.contains("imported anyway")), "{n:#?}");
    let doc = w.read_json("m/composition.ff.json");
    let srcs: Vec<(&str, &str)> = doc["tracks"].as_array().unwrap()[1..]
        .iter()
        .flat_map(|t| t["clips"].as_array().unwrap())
        .map(|c| (c["id"].as_str().unwrap(), c["src"].as_str().unwrap()))
        .collect();
    assert_eq!(
        srcs,
        [("back", "assets/tone.wav"), ("frag", "assets/tone.wav")]
    );
    // No missing_duration or asset errors from what was skipped.
    assert_eq!(v["errors"], 0, "{v:#}");
}

#[test]
fn sub_composition_files_and_second_roots() {
    let w = Work::new();
    std::fs::create_dir_all(w.path("sub")).unwrap();
    std::fs::write(
        w.path("sub/intro.html"),
        "<template id=\"t\"><div data-composition-id=\"intro\" data-width=\"320\" \
         data-height=\"180\" data-duration=\"1\"></div></template>",
    )
    .unwrap();
    let o = w.run(&["import-html", "sub/intro.html", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json_of(&o);
    let d = diags(&v, "import_no_composition");
    assert!(
        d[0]["message"].as_str().unwrap().contains("<template>"),
        "{v:#}"
    );

    std::fs::create_dir_all(w.path("two")).unwrap();
    std::fs::write(
        w.path("two/index.html"),
        "<div data-composition-id=\"a\" data-width=\"320\" data-height=\"180\" data-duration=\"1\"><div></div></div>\
         <div data-composition-id=\"b\" data-width=\"10\" data-height=\"10\"></div>",
    )
    .unwrap();
    let o = w.run(&["import-html", "two", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}", stdout(&o));
    let v = json_of(&o);
    assert!(
        notes(&v)
            .iter()
            .any(|n| n.contains("second root composition \"b\"") && n.contains("ignored")),
        "{v:#}"
    );
    assert!(diags(&v, "html_nested_composition_unsupported").is_empty());
}

#[test]
fn encodings_sizes_and_limits() {
    let w = Work::new();
    let html = "<div data-composition-id=\"u\" data-width=\"320\" data-height=\"180\" data-duration=\"1\"></div>";
    // UTF-16 with a byte order mark is read.
    std::fs::create_dir_all(w.path("u16")).unwrap();
    let mut bytes = vec![0xFF, 0xFE];
    for u in html.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(w.path("u16/index.html"), bytes).unwrap();
    let o = w.run(&["import-html", "u16", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    // Other bytes that are not UTF-8: an error naming the encoding.
    std::fs::create_dir_all(w.path("latin")).unwrap();
    std::fs::write(w.path("latin/index.html"), b"<p>caf\xe9</p>").unwrap();
    let o = w.run(&["import-html", "latin"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).contains("UTF-8"), "{}", stderr(&o));
    // A canvas beyond the limit fails before anything is written.
    std::fs::create_dir_all(w.path("big")).unwrap();
    std::fs::write(
        w.path("big/index.html"),
        html.replace("data-width=\"320\"", "data-width=\"20000\""),
    )
    .unwrap();
    let o = w.run(&["import-html", "big", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json_of(&o);
    let d = diags(&v, "invalid_value");
    assert!(d[0]["message"].as_str().unwrap().contains("16384"), "{v:#}");
    assert!(!w.path("big/composition.ff.json").exists());
    let o = w.run(&["import-html", "u16", "--force", "--fps", "1001"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    // Files above 32 MiB are refused.
    std::fs::create_dir_all(w.path("huge")).unwrap();
    let f = std::fs::File::create(w.path("huge/index.html")).unwrap();
    f.set_len((32 << 20) + 1).unwrap();
    let o = w.run(&["import-html", "huge"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("32 MiB"), "{}", stderr(&o));
}

#[test]
fn clip_timing_follows_the_importers_reading() {
    let Some(chrome) = chrome_or_skip("clip_timing_follows_the_importers_reading") else {
        return;
    };
    let w = Work::new();
    // Clips only: no script, no animation. `#late` (red) from 1 s; `#odd`
    // (green) has "1s", which is no timing, so it always shows.
    page(
        &w,
        "clips",
        "<style>html,body{margin:0;background:#00f}div{position:absolute}\
         #late{left:200px;top:40px;width:80px;height:80px;background:#f00}\
         #odd{left:20px;top:40px;width:80px;height:80px;background:#0f0}</style>",
        "<div id=\"late\" data-start=\"1\" data-duration=\"1\"></div>\
         <div id=\"odd\" data-start=\"1s\" data-duration=\"1\"></div>",
    );
    let o = w.run(&[
        "import-html",
        "clips",
        "--chrome-path",
        chrome.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    // Timed clips are something to seek: no html_no_seek_target.
    assert!(diags(&v, "html_no_seek_target").is_empty(), "{v:#}");
    assert!(
        notes(&v)
            .iter()
            .any(|n| n.contains("data-start=\"1s\"") && n.contains("always shown")),
        "{v:#}"
    );
    let doc = "clips/composition.ff.json";
    let early = frame(&w, doc, 0.5, &chrome, &[]);
    assert_eq!(early.get_pixel(240, 80).0, [0, 0, 255, 255]);
    assert_eq!(early.get_pixel(60, 80).0, [0, 255, 0, 255]);
    // With seek "function" the page is in charge: nothing is hidden.
    let mut d = w.read_json(doc);
    d["tracks"][0]["clips"][0]["seek"] = json!("function");
    std::fs::write(w.path("clips/fn.ff.json"), d.to_string()).unwrap();
    let early = frame(&w, "clips/fn.ff.json", 0.5, &chrome, &[]);
    assert_eq!(early.get_pixel(240, 80).0, [255, 0, 0, 255]);
}

// --- fix round 2 ------------------------------------------------------------------

#[test]
fn a_map_url_covers_only_the_exact_url() {
    let w = Work::new();
    page(
        &w,
        "exact",
        "<script src=\"//cdn.example.com/Lib.js\"></script>",
        "",
    );
    std::fs::write(w.path("lib.js"), "1;").unwrap();
    // The engine matches the requested URL exactly: this spelling does not.
    let o = w.run(&[
        "import-html",
        "exact",
        "--skip-html",
        "--json",
        "--map-url",
        "HTTP://CDN.example.com/Lib.js=lib.js",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    assert_eq!(json_of(&o)["map_url"].as_array().unwrap().len(), 1);
    let o = w.run(&[
        "import-html",
        "exact",
        "--skip-html",
        "--json",
        "--force",
        "--map-url",
        "http://cdn.example.com/Lib.js=lib.js",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    assert!(json_of(&o)["map_url"].as_array().unwrap().is_empty());
}

#[test]
fn a_template_in_the_root_keeps_it_open() {
    let w = Work::new();
    page(
        &w,
        "tpl",
        "",
        "<template><div>x</div></div></template>\
         <div data-composition-id=\"inner\" data-composition-src=\"inner.html\"></div>\
         <div data-start=\"soon\"></div>",
    );
    let o = w.run(&["import-html", "tpl", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    assert_eq!(
        diags(&v, "html_nested_composition_unsupported").len(),
        1,
        "{v:#}"
    );
    let n = notes(&v);
    assert!(
        n.iter().any(|x| x.contains("data-start=\"soon\"")),
        "{n:#?}"
    );
    assert!(!n.iter().any(|x| x.contains("second root")), "{n:#?}");
}

#[test]
fn output_that_scales_with_the_page_is_bounded() {
    let w = Work::new();
    let mut body = String::new();
    for i in 0..300 {
        body.push_str(&format!(
            "<audio src=\"gone{i}.wav\" data-start=\"0\"></audio>"
        ));
        body.push_str(&format!("<div data-composition-id=\"n{i}\"></div>"));
        body.push_str(&format!("<img src=\"https://i.example/{i}.png\">"));
    }
    page(&w, "many", "", &body);
    let o = w.run(&["import-html", "many", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let n = notes(&v);
    assert_eq!(n.len(), 101, "{n:#?}");
    assert!(
        n[100].starts_with("... and ") && n[100].ends_with(" more notes"),
        "{}",
        n[100]
    );
    assert_eq!(v["map_url"].as_array().unwrap().len(), 100);
    let nested = diags(&v, "html_nested_composition_unsupported");
    assert_eq!(nested.len(), 21);
    assert!(
        nested[20]["message"].as_str().unwrap().contains("280 more"),
        "{:#}",
        nested[20]
    );
}

/// The imported kinetic-typography scene (GSAP, per-letter transforms) gives
/// the same frames in every run and with any number of tabs, compared frame
/// by frame over the part where the letters settle.
#[test]
fn imported_kinetic_text_hashes_the_same_in_every_run() {
    let Some((chrome, gsap)) =
        chrome_and_gsap("imported_kinetic_text_hashes_the_same_in_every_run")
    else {
        return;
    };
    let w = Work::new();
    w.copy(
        &repo().join("bench/hyperframes/kinetic-16x9-4s"),
        "kinetic-16x9-4s",
    );
    let o = w.run(&["import-html", "kinetic-16x9-4s", "--skip-html"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let map = map_gsap(&gsap);
    let chrome = chrome.to_str().unwrap();
    let run = |pages: &str| -> Vec<String> {
        let o = w.run(&[
            "hash",
            "kinetic-16x9-4s/composition.ff.json",
            "--frames",
            "0..45",
            "--no-cache",
            "--workers",
            pages,
            "--html-pages",
            pages,
            "--map-url",
            &map,
            "--chrome-path",
            chrome,
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        stdout(&o).lines().map(str::to_string).collect()
    };
    let first = run("1");
    assert_eq!(first.len(), 45);
    for (what, other) in [("again", run("1")), ("4 tabs", run("4"))] {
        let differ: Vec<&String> = first
            .iter()
            .zip(&other)
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a)
            .collect();
        assert!(
            differ.is_empty(),
            "{what}: {} frames differ: {differ:?}",
            differ.len()
        );
    }
}
