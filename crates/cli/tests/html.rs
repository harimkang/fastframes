//! End-to-end tests of `html` layers: the built binary against small
//! projects with pages from `tests/fixtures/html`.
//!
//! Tests that need Chrome skip with a note when none is found (and fail
//! instead when `FASTFRAMES_REQUIRE_CHROME=1`); those that also need FFmpeg
//! skip without it. The tests at the top need neither.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A temporary project directory with the html fixtures copied in. Removed
/// on drop.
struct Project {
    dir: PathBuf,
}

impl Project {
    fn new() -> Project {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("fastframes-html-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/html");
        for e in std::fs::read_dir(&fixtures).unwrap() {
            let e = e.unwrap();
            std::fs::copy(e.path(), dir.join(e.file_name())).unwrap();
        }
        Project { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let p = self.path(name);
        std::fs::write(&p, content).unwrap();
        p
    }

    fn doc(&self, name: &str, v: &Value) -> PathBuf {
        self.write(name, &serde_json::to_string_pretty(v).unwrap())
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fastframes"));
        c.args(args).current_dir(&self.dir);
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("the binary runs")
    }

    fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut c = self.command(args);
        for (k, v) in env {
            c.env(k, v);
        }
        c.output().expect("the binary runs")
    }
}

impl Drop for Project {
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

/// A 180x320, 30 fps document: an opaque blue rect under an html node that
/// fills the canvas, both `secs` long.
fn html_doc(src: &str, secs: f64, extra: Value) -> Value {
    let mut page = json!({"type": "html", "id": "page", "src": src, "dur": secs});
    for (k, v) in extra.as_object().unwrap() {
        page[k] = v.clone();
    }
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 180, "height": 320, "fps": 30, "background": "#000000"},
        "tracks": [
            {"id": "bg", "clips": [{"type": "rect", "id": "plate", "dur": secs, "fill": "#0000ff"}]},
            {"id": "web", "clips": [page]}
        ]
    })
}

fn have_ffmpeg(test: &str) -> bool {
    let ok = Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok();
    if !ok {
        println!("skipping {test}: FFmpeg not available (install ffmpeg and ffprobe)");
    }
    ok
}

// --- Chrome for the tests ----------------------------------------------------------

/// Browsers the tests of this binary run at the same time; dozens at once on
/// a busy machine stretch a first frame past the frame timeout.
const MAX_BROWSERS: usize = 4;

static RUNNING: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static FREED: std::sync::Condvar = std::sync::Condvar::new();

/// The Chrome to test with, holding one of [`MAX_BROWSERS`] slots until it
/// is dropped.
struct ChromeSlot(PathBuf);

impl ChromeSlot {
    fn take(path: PathBuf) -> ChromeSlot {
        let mut n = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= MAX_BROWSERS {
            n = FREED.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n += 1;
        ChromeSlot(path)
    }

    fn arg(&self) -> &str {
        self.0.to_str().expect("a UTF-8 Chrome path")
    }
}

impl Drop for ChromeSlot {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        FREED.notify_one();
    }
}

/// The Chrome to test with, or `None` after printing a skip note. Panics when
/// `FASTFRAMES_REQUIRE_CHROME=1` and no Chrome is found.
fn chrome_or_skip(test: &str) -> Option<ChromeSlot> {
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

/// A wrapper around `chrome` in `dir` that appends a line to `launches.log`
/// each time it starts. Its name keeps the headless-shell marker, so it is
/// started with the same flags as the real program.
#[cfg(unix)]
fn logging_wrapper(dir: &Path, chrome: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let name = chrome.file_name().unwrap().to_string_lossy();
    let wrapper_name = if name.contains("headless-shell") {
        "chrome-headless-shell"
    } else {
        "chrome-wrapper"
    };
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let wrapper = bin.join(wrapper_name);
    let log = dir.join("launches.log");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho launch >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            chrome.display()
        ),
    )
    .unwrap();
    let mut perm = std::fs::metadata(&wrapper).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(&wrapper, perm).unwrap();
    wrapper
}

fn launches(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("launches.log"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

/// Pixel `(x, y)` of a PNG file as straight RGBA.
fn png_px(path: &Path, x: u32, y: u32) -> [u8; 4] {
    image::open(path).unwrap().to_rgba8().get_pixel(x, y).0
}

// --- without Chrome -------------------------------------------------------------------

#[test]
fn check_without_chrome_skips_the_html_stage() {
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let o = p.run(&[
        "check",
        "doc.ff.json",
        "--chrome-path",
        "/nonexistent/chrome",
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let skipped: Vec<&Value> = v["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["check"] == "html")
        .collect();
    assert_eq!(skipped.len(), 1, "{v:#}");
    assert_eq!(skipped[0]["target"], json!({"kind": "node", "id": "page"}));
    assert!(
        skipped[0]["reason"]
            .as_str()
            .unwrap()
            .contains("--chrome-path"),
        "{v:#}"
    );
}

#[test]
fn skip_html_skips_even_with_chrome() {
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    // Whatever Chrome the machine has, it is not used.
    let o = p.run(&["check", "doc.ff.json", "--skip-html", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    // A "browser" that logs its start and fails is not even started.
    #[cfg(unix)]
    {
        let fake = logging_wrapper(&p.dir, Path::new("/usr/bin/false"));
        let fake = fake.to_str().unwrap();
        let o = p.run(&[
            "check",
            "doc.ff.json",
            "--skip-html",
            "--json",
            "--chrome-path",
            fake,
        ]);
        assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
        assert_eq!(launches(&p.dir), 0);
        // Without the flag it is started; its failure skips the stage too.
        let o = p.run(&["check", "doc.ff.json", "--json", "--chrome-path", fake]);
        assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
        assert_eq!(launches(&p.dir), 1);
        let v = json_of(&o);
        assert!(v["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["check"] == "html" && s["target"]["id"] == "page"));
    }
    let v = json_of(&o);
    let skipped: Vec<&Value> = v["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["check"] == "html")
        .collect();
    assert_eq!(skipped.len(), 1, "{v:#}");
    assert_eq!(skipped[0]["target"], json!({"kind": "node", "id": "page"}));
    assert_eq!(skipped[0]["reason"], "--skip-html");
}

#[test]
fn rendering_without_chrome_is_an_environment_error() {
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let o = p.run(&[
        "hash",
        "doc.ff.json",
        "--chrome-path",
        "/nonexistent/chrome",
    ]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("--chrome-path"), "{err}");
    assert!(err.contains("chrome-headless-shell"), "{err}");
    // A document without html nodes never looks for Chrome.
    let plain = json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 180, "height": 320, "fps": 30},
        "tracks": [{"id": "bg", "clips": [{"type": "rect", "id": "plate", "dur": 0.1, "fill": "#0000ff"}]}]
    });
    p.doc("plain.ff.json", &plain);
    let o = p.run(&[
        "hash",
        "plain.ff.json",
        "--chrome-path",
        "/nonexistent/chrome",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

#[test]
fn render_without_chrome_exits_3_and_writes_nothing() {
    if !have_ffmpeg("render_without_chrome_exits_3_and_writes_nothing") {
        return;
    }
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--chrome-path",
        "/nonexistent/chrome",
    ]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("--chrome-path"), "{err}");
    assert!(err.contains("chrome-headless-shell"), "{err}");
    assert!(!p.path("out.mp4").exists());
    let leftovers: Vec<_> = std::fs::read_dir(&p.dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("partial"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn html_src_outside_the_project_is_refused() {
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("../x.html", 1.0, json!({})));
    let o = p.run(&["check", "doc.ff.json", "--skip-html", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json_of(&o);
    let d = diags(&v, "path_outside_project");
    assert_eq!(d.len(), 1, "{v:#}");
    assert_eq!(d[0]["path"], "/tracks/1/clips/0/src");
    // A missing page is a missing asset.
    p.doc("missing.ff.json", &html_doc("nope/", 1.0, json!({})));
    let o = p.run(&["check", "missing.ff.json", "--skip-html", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json_of(&o);
    let d = diags(&v, "asset_not_found");
    assert_eq!(d.len(), 1, "{v:#}");
    assert!(d[0]["message"]
        .as_str()
        .unwrap()
        .contains("nope/index.html"));
}

#[test]
fn inspect_lists_the_html_feature_and_page() {
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let o = p.run(&["inspect", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json_of(&o);
    assert!(
        v["features"].as_array().unwrap().contains(&json!("html")),
        "{v:#}"
    );
    assert!(v["media"]
        .as_array()
        .unwrap()
        .contains(&json!({"src": "counter.html", "type": "html", "nodes": ["page"]})));
}

#[test]
fn map_url_needs_a_url_and_an_existing_file() {
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let o = p.run(&["hash", "doc.ff.json", "--map-url", "nothing-to-split"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    let o = p.run(&[
        "hash",
        "doc.ff.json",
        "--map-url",
        "https://cdn.example/lib.js=/nonexistent/lib.js",
    ]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
    assert!(stderr(&o).contains("/nonexistent/lib.js"), "{}", stderr(&o));
}

// --- with Chrome ----------------------------------------------------------------------

/// `hash` output lines, failing the test on a non-zero exit.
fn hashes(p: &Project, args: &[&str]) -> Vec<String> {
    let o = p.run(args);
    assert_eq!(code(&o), 0, "{args:?}: {}", stderr(&o));
    stdout(&o).lines().map(str::to_string).collect()
}

#[test]
fn counter_page_draws_over_a_native_rect() {
    let Some(chrome) = chrome_or_skip("counter_page_draws_over_a_native_rect") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let o = p.run(&[
        "frame",
        "doc.ff.json",
        "--at",
        "0.5",
        "-o",
        "f.png",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    // Frame 15: a 60 px red bar over the blue plate.
    let f = p.path("f.png");
    assert_eq!(png_px(&f, 2, 100), [255, 0, 0, 255]);
    assert_eq!(png_px(&f, 57, 300), [255, 0, 0, 255]);
    assert_eq!(png_px(&f, 62, 100), [0, 0, 255, 255]);
    assert_eq!(png_px(&f, 170, 300), [0, 0, 255, 255]);

    if !have_ffmpeg("counter_page_draws_over_a_native_rect (render)") {
        return;
    }
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--chrome-path",
        chrome.arg(),
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json_of(&o);
    assert_eq!(v["frames"], 30);
    assert!(p.path("out.mp4").is_file());
}

#[test]
fn hashes_do_not_depend_on_workers() {
    let Some(chrome) = chrome_or_skip("hashes_do_not_depend_on_workers") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 0.5, json!({})));
    let one = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--workers",
            "1",
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    let four = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--workers",
            "4",
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    assert_eq!(one.len(), 15);
    assert_eq!(one, four);
    // The bar grows every frame, so every frame differs.
    let distinct: std::collections::BTreeSet<_> =
        one.iter().map(|l| l.split(' ').nth(1).unwrap()).collect();
    assert_eq!(distinct.len(), 15);
    // `--no-cache` leaves no cache directory behind.
    assert!(!p.path(".fastframes").exists());
}

#[test]
fn html_pages_do_not_change_hashes() {
    let Some(chrome) = chrome_or_skip("html_pages_do_not_change_hashes") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 0.4, json!({})));
    let one = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--workers",
            "3",
            "--html-pages",
            "1",
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    let three = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--workers",
            "3",
            "--html-pages",
            "3",
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    assert_eq!(one.len(), 12);
    assert_eq!(one, three);
}

#[cfg(unix)]
#[test]
fn cached_frames_need_no_chrome() {
    let Some(chrome) = chrome_or_skip("cached_frames_need_no_chrome") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    p.doc("doc.ff.json", &html_doc("counter.html", 0.3, json!({})));
    let first = hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    assert_eq!(launches(&p.dir), 1);
    assert!(p.path(".fastframes/cache/html").is_dir());
    let second = hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    assert_eq!(first, second);
    assert_eq!(launches(&p.dir), 1, "a fully cached run starts no Chrome");
    // And the cached frames are the captured ones.
    let fresh = hashes(
        &p,
        &["hash", "doc.ff.json", "--no-cache", "--chrome-path", w],
    );
    assert_eq!(first, fresh);
}

#[cfg(unix)]
#[test]
fn changed_css_invalidates_cache() {
    let Some(chrome) = chrome_or_skip("changed_css_invalidates_cache") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    p.doc("doc.ff.json", &html_doc("with-css.html", 0.1, json!({})));
    let first = hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    assert_eq!(launches(&p.dir), 1);
    assert_eq!(
        hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]),
        first
    );
    assert_eq!(launches(&p.dir), 1);
    // The stylesheet, not the entry page, changes.
    p.write(
        "style.css",
        "html, body { margin: 0; height: 100%; background: transparent; }\n.box { width: 50%; height: 100%; background: rgb(255, 128, 0); }\n",
    );
    let after_css = hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    assert_ne!(after_css, first);
    assert_eq!(launches(&p.dir), 2);
    // Changing `vars` changes the key too.
    p.doc(
        "doc.ff.json",
        &html_doc("with-css.html", 0.1, json!({"vars": {"any": 1}})),
    );
    hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    assert_eq!(launches(&p.dir), 3);
    // ... and for a page that reads them, the pixels.
    p.doc("counter.ff.json", &html_doc("counter.html", 0.1, json!({})));
    let red = hashes(&p, &["hash", "counter.ff.json", "--chrome-path", w]);
    p.doc(
        "counter.ff.json",
        &html_doc(
            "counter.html",
            0.1,
            json!({"vars": {"color": "rgb(0, 255, 0)"}}),
        ),
    );
    let green = hashes(&p, &["hash", "counter.ff.json", "--chrome-path", w]);
    // Frame 0 has no bar; frames 1 and 2 do.
    assert_eq!(red[0], green[0]);
    assert_ne!(red[1], green[1]);
}

#[test]
fn never_ready_page_is_load_timeout() {
    let Some(chrome) = chrome_or_skip("never_ready_page_is_load_timeout") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("never-ready.html", 1.0, json!({})));
    let started = Instant::now();
    let o = p.run_env(
        &[
            "hash",
            "doc.ff.json",
            "--json",
            "--chrome-path",
            chrome.arg(),
        ],
        &[("FASTFRAMES_HTML_TIMEOUT_SCALE", "0.05")],
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_load_timeout");
    assert_eq!(d.len(), 1, "{v:#}");
    assert_eq!(d[0]["target"], json!({"kind": "node", "id": "page"}));
    assert!(!d[0]["next"].as_array().unwrap().is_empty());
}

#[test]
fn seek_that_never_settles_is_frame_timeout() {
    let Some(chrome) = chrome_or_skip("seek_that_never_settles_is_frame_timeout") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("slow-seek.html", 1.0, json!({})));
    let started = Instant::now();
    let o = p.run_env(
        &[
            "hash",
            "doc.ff.json",
            "--json",
            "--chrome-path",
            chrome.arg(),
        ],
        &[("FASTFRAMES_HTML_TIMEOUT_SCALE", "0.1")],
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    assert_eq!(diags(&v, "html_frame_timeout").len(), 1, "{v:#}");
}

#[test]
fn file_url_is_outside_project() {
    let Some(chrome) = chrome_or_skip("file_url_is_outside_project") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("escape.html", 1.0, json!({})));
    let o = p.run(&[
        "check",
        "doc.ff.json",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_path_outside_project");
    assert!(
        d.iter()
            .any(|d| d["message"].as_str().unwrap().contains("file:///etc/hosts")),
        "{v:#}"
    );
    assert!(
        d.iter()
            .any(|d| d["message"].as_str().unwrap().contains("outside.png")),
        "{v:#}"
    );
    assert!(d.iter().all(|d| d["severity"] == "error"));
    // Rendering stops on it as well.
    let o = p.run(&[
        "hash",
        "doc.ff.json",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    assert!(!diags(&json_of(&o), "html_path_outside_project").is_empty());
}

#[test]
fn blocked_network_is_a_warning_naming_allow_network() {
    let Some(chrome) = chrome_or_skip("blocked_network_is_a_warning_naming_allow_network") else {
        return;
    };
    let p = Project::new();
    p.write(
        "fetch.html",
        "<!doctype html><html><body><script>\n\
         window.__ff.ready = fetch('https://example.invalid/data.json').catch(() => {});\n\
         window.__ff.seek = () => {};\n\
         </script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("fetch.html", 1.0, json!({})));
    let o = p.run(&[
        "check",
        "doc.ff.json",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_network_blocked");
    assert_eq!(d.len(), 1, "{v:#}");
    assert_eq!(d[0]["severity"], "warning");
    assert!(d[0]["message"]
        .as_str()
        .unwrap()
        .contains("https://example.invalid/data.json"));
    let next = d[0]["next"].to_string();
    assert!(next.contains("--allow-network"), "{next}");
    assert!(next.contains("--map-url"), "{next}");
}

#[test]
fn check_reports_pages_without_a_seek_target() {
    let Some(chrome) = chrome_or_skip("check_reports_pages_without_a_seek_target") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("with-css.html", 1.0, json!({})));
    p.doc("counter.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let o = p.run(&[
        "check",
        "doc.ff.json",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_no_seek_target");
    assert_eq!(d.len(), 1, "{v:#}");
    let m = d[0]["message"].as_str().unwrap();
    assert!(
        m.contains("requestAnimationFrame") && m.contains("timer"),
        "{m}"
    );
    // A page with a seek function is clean.
    let o = p.run(&[
        "check",
        "counter.ff.json",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}", stdout(&o));
    let v = json_of(&o);
    assert!(v["diagnostics"].as_array().unwrap().is_empty(), "{v:#}");
    assert!(v["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["check"] != "html"));
}

#[cfg(unix)]
#[test]
fn sigint_mid_render_leaves_no_chrome() {
    let Some(chrome) = chrome_or_skip("sigint_mid_render_leaves_no_chrome") else {
        return;
    };
    if !have_ffmpeg("sigint_mid_render_leaves_no_chrome") {
        return;
    }
    use std::io::{BufRead, BufReader};
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 10.0, json!({})));
    let mut child = p
        .command(&[
            "render",
            "doc.ff.json",
            "-o",
            "out.mp4",
            "--workers",
            "2",
            "--chrome-path",
            chrome.arg(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    let mut seen = String::new();
    loop {
        line.clear();
        if err.read_line(&mut line).unwrap() == 0 {
            panic!("render ended before any progress: {seen}");
        }
        seen.push_str(&line);
        if line.starts_with("frame ") {
            break;
        }
    }
    let killed = Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let mut rest = String::new();
    let _ = std::io::Read::read_to_string(&mut err, &mut rest);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(130), "{seen}{rest}");
    assert!(!p.path("out.mp4").exists());
    // The browser's profile directory names the render's process id.
    let pattern = format!("fastframes-chrome-{pid}-");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let o = Command::new("pgrep")
            .args(["-f", &pattern])
            .output()
            .unwrap();
        if o.stdout.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Chrome processes left: {}",
            stdout(&o)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
