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
        println!("skipping {test}: FFmpeg not available (install ffmpeg and ffprobe)");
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

/// The Chrome to test with, or `None` after printing a skip note. Panics when
/// `FASTFRAMES_REQUIRE_CHROME=1` and no Chrome is found.
fn chrome_or_skip(test: &str) -> Option<PathBuf> {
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
            if std::env::var_os("FASTFRAMES_REQUIRE_CHROME").is_some_and(|v| v == "1") {
                panic!("{test}: FASTFRAMES_REQUIRE_CHROME=1 but no Chrome was found: {e}");
            }
            println!(
                "skipping {test}: Chrome not available (install one or set FASTFRAMES_CHROME; \
                 npx @puppeteer/browsers install chrome-headless-shell@stable)"
            );
            None
        }
    }
}

/// Chrome and a local GSAP 3.15.0 (`FASTFRAMES_TEST_GSAP`), or `None` after a
/// skip note.
fn chrome_and_gsap(test: &str) -> Option<(PathBuf, PathBuf)> {
    let chrome = chrome_or_skip(test)?;
    match std::env::var_os("FASTFRAMES_TEST_GSAP").map(PathBuf::from) {
        Some(p) if p.is_file() => Some((chrome, p)),
        _ => {
            println!(
                "skipping {test}: set FASTFRAMES_TEST_GSAP to the path of gsap.min.js 3.15.0 \
                 (npm pack gsap@3.15.0; package/dist/gsap.min.js)"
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
            "  --map-url '{GSAP_URL}=shapes-9x16-5s/vendor/gsap.min.js'\n"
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
    let o = c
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
    let dir = w.copy(
        &repo().join("bench/hyperframes/video-korean-9x16-6s"),
        "video-korean-9x16-6s",
    );
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    // The clip `bench/run.sh` generates for this scene.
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
