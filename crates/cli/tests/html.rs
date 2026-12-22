//! End-to-end tests of `html` layers: the built binary against small
//! projects with pages from `tests/fixtures/html`.
//!
//! Tests that need Chrome skip with a note when none is found (and fail
//! instead when `FASTFRAMES_REQUIRE_CHROME=1`); those that also need FFmpeg
//! skip without it. The tests at the top need neither.

mod support;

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
        support::patient(&mut c);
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
        support::skip(
            test,
            "FFmpeg not available (install ffmpeg and ffprobe)",
            "FASTFRAMES_REQUIRE_FFMPEG",
        );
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
/// `FASTFRAMES_REQUIRE_CHROME=1` (or `FASTFRAMES_REQUIRE_ALL=1`) and no Chrome
/// is found.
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
            if support::required("FASTFRAMES_REQUIRE_CHROME") {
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

/// Extra Chrome flags that would undo the network or isolation limits are
/// refused before any browser starts (so no Chrome is needed here).
#[cfg(unix)]
#[test]
fn chrome_args_that_undo_the_limits_are_refused() {
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    for flags in [
        "--no-sandbox --remote-debugging-port=9222",
        "--proxy-server=http://10.0.0.1:3128",
        "--enable-features=site-per-process",
    ] {
        let o = p.run_env(
            &[
                "hash",
                "doc.ff.json",
                "--no-cache",
                "--chrome-path",
                "/usr/bin/true",
                "--json",
            ],
            &[("FASTFRAMES_CHROME_ARGS", flags)],
        );
        assert_eq!(code(&o), 3, "{flags}: {}", stdout(&o));
        let all = format!("{}{}", stdout(&o), stderr(&o));
        assert!(
            all.contains("FASTFRAMES_CHROME_ARGS may not contain"),
            "{flags}: {all}"
        );
        // `check` too: a setup error, not a skipped stage.
        let o = p.run_env(
            &[
                "check",
                "doc.ff.json",
                "--chrome-path",
                "/usr/bin/true",
                "--json",
            ],
            &[("FASTFRAMES_CHROME_ARGS", flags)],
        );
        assert_eq!(code(&o), 3, "check with {flags}: {}", stdout(&o));
    }
}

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

/// How long a `hash` of one frame of a page that is ready at once takes in
/// `p` now: starting Chrome and loading a page on this machine at its
/// current load, the part of a run that is not a page time limit.
fn baseline_run(p: &Project, chrome: &str) -> Duration {
    p.write(
        "baseline.html",
        "<!doctype html><html><body><script>window.__ff.seek = () => {};</script></body></html>\n",
    );
    p.doc(
        "baseline.ff.json",
        &html_doc("baseline.html", 1.0 / 30.0, json!({})),
    );
    let started = Instant::now();
    hashes(
        p,
        &[
            "hash",
            "baseline.ff.json",
            "--no-cache",
            "--chrome-path",
            chrome,
        ],
    );
    started.elapsed()
}

/// A run that stopped at a scaled page limit took less than twice the
/// `baseline` (see [`baseline_run`]) plus half the `default` limit it would
/// have waited out otherwise: no fixed wall-clock bound, so a busy machine
/// (which slows the baseline as much) does not fail it.
fn assert_not_waiting(elapsed: Duration, baseline: Duration, default: Duration) {
    assert!(
        elapsed < baseline * 2 + default / 2,
        "took {elapsed:?}; a page that loads at once took {baseline:?}"
    );
}

#[test]
fn never_ready_page_is_load_timeout() {
    let Some(chrome) = chrome_or_skip("never_ready_page_is_load_timeout") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("never-ready.html", 1.0, json!({})));
    let baseline = baseline_run(&p, chrome.arg());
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
    let elapsed = started.elapsed();
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_load_timeout");
    assert_eq!(d.len(), 1, "{v:#}");
    // The scaled limit (30 s x 0.05) is the one applied ...
    assert!(
        d[0]["message"].as_str().unwrap().contains("within 1.5 s"),
        "{v:#}"
    );
    // ... and the run did not wait out the default one (30 s) on top of
    // what starting Chrome and loading a page costs on this machine now.
    assert_not_waiting(elapsed, baseline, Duration::from_secs(30));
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
    let baseline = baseline_run(&p, chrome.arg());
    let started = Instant::now();
    // Frame limit 5 s; the load limit (15 s) leaves a busy machine time to
    // load the page, which must become ready for its seek to hang.
    let o = p.run_env(
        &[
            "hash",
            "doc.ff.json",
            "--json",
            "--chrome-path",
            chrome.arg(),
        ],
        &[("FASTFRAMES_HTML_TIMEOUT_SCALE", "0.5")],
    );
    let elapsed = started.elapsed();
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_frame_timeout");
    assert_eq!(d.len(), 1, "{v:#}");
    assert!(
        d[0]["message"]
            .as_str()
            .unwrap()
            .contains("longer than 5.0 s"),
        "{v:#}"
    );
    assert_not_waiting(elapsed, baseline, Duration::from_secs(10));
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
    // fastframes waits for the browser's processes before it exits, so none
    // should be left; the deadline only keeps a failure from hanging.
    let deadline = Instant::now() + Duration::from_secs(60);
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

// --- review fixes ---------------------------------------------------------------------

/// A document of `n` html nodes, each on its own track, all `secs` long and
/// 64x64, showing `src` with a different `vars.color`.
fn many_nodes_doc(src: &str, n: usize, secs: f64) -> Value {
    let tracks: Vec<Value> = (0..n)
        .map(|i| {
            json!({"id": format!("t{i}"), "clips": [{
                "type": "html", "id": format!("n{i}"), "src": src, "dur": secs,
                "box": {"x": (i % 4) * 16, "y": (i / 4) * 16, "w": 64, "h": 64},
                "vars": {"color": format!("rgb({}, 0, 0)", 20 * i)}
            }]})
        })
        .collect();
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 128, "height": 128, "fps": 30, "background": "#000000"},
        "tracks": tracks
    })
}

/// A loopback HTTP server answering every request with `body` as
/// JavaScript, until dropped.
struct ScriptServer {
    port: u16,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ScriptServer {
    fn start(body: &'static str) -> ScriptServer {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let _ = s.read(&mut buf);
                        let _ = write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        ScriptServer {
            port,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for ScriptServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(unix)]
#[test]
fn network_page_is_never_cached() {
    let Some(chrome) = chrome_or_skip("network_page_is_never_cached") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    let server = ScriptServer::start("window.__green = true;");
    // The script is loaded while the page loads, not while it seeks.
    p.write(
        "net.html",
        &format!(
            "<!doctype html><html><body style=\"margin:0\"><script src=\"http://127.0.0.1:{}/n.js\"></script>\
             <script>document.body.style.background = window.__green ? 'rgb(0, 255, 0)' : 'rgb(255, 0, 0)';\
             document.body.style.height = '100vh'; window.__ff.seek = () => {{}};</script></body></html>\n",
            server.port
        ),
    );
    p.doc("doc.ff.json", &html_doc("net.html", 0.1, json!({})));
    let args = ["hash", "doc.ff.json", "--allow-network", "--chrome-path", w];
    let first = hashes(&p, &args);
    assert_eq!(launches(&p.dir), 1);
    assert_eq!(
        cached_pngs(&p.dir),
        0,
        "frames of a network page were cached"
    );
    // Every run captures again: with the server gone the page changes.
    drop(server);
    let second = hashes(&p, &args);
    assert_eq!(
        launches(&p.dir),
        2,
        "a network page was served from the cache"
    );
    assert_ne!(first, second);
}

#[cfg(unix)]
#[test]
fn concurrent_runs_share_the_cache() {
    let Some(chrome) = chrome_or_skip("concurrent_runs_share_the_cache") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("counter.html", 1.0, json!({})));
    let reference = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    // Later runs start while the first is starting Chrome or storing its
    // first frames (when its cache directory has no manifest yet).
    for round in 0..2u64 {
        let _ = std::fs::remove_dir_all(p.path(".fastframes"));
        let children: Vec<_> = (0..8u64)
            .map(|k| {
                if k > 0 {
                    std::thread::sleep(Duration::from_millis(90 + 40 * round));
                }
                p.command(&["hash", "doc.ff.json", "--chrome-path", chrome.arg()])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for c in children {
            let o = c.wait_with_output().unwrap();
            assert_eq!(code(&o), 0, "round {round}: {}", stderr(&o));
            let lines: Vec<String> = stdout(&o).lines().map(str::to_string).collect();
            assert_eq!(lines, reference, "round {round}");
        }
        // And the cache they left behind is complete and correct.
        let o = p.run(&[
            "hash",
            "doc.ff.json",
            "--chrome-path",
            "/nonexistent/chrome",
        ]);
        if code(&o) == 0 {
            let lines: Vec<String> = stdout(&o).lines().map(str::to_string).collect();
            assert_eq!(lines, reference);
        }
    }
}

#[test]
fn many_nodes_load_each_page_once() {
    let Some(chrome) = chrome_or_skip("many_nodes_load_each_page_once") else {
        return;
    };
    if !have_ffmpeg("many_nodes_load_each_page_once") {
        return;
    }
    let p = Project::new();
    // 10 nodes, 20 frames each: while a node's page is open, the frames
    // ahead (up to 64) are captured too, so whatever the number of tabs
    // every page is loaded exactly once: at most ceil(20 / (64 + workers))
    // = 1 time per node.
    p.doc(
        "doc.ff.json",
        &many_nodes_doc("counter.html", 10, 20.0 / 30.0),
    );
    let mut outputs = Vec::new();
    for pages in ["1", "4", "16"] {
        let stats = p.path(&format!("stats-{pages}.json"));
        let out = format!("out-{pages}.mp4");
        let o = p.run(&[
            "render",
            "doc.ff.json",
            "-o",
            &out,
            "--workers",
            "2",
            "--html-pages",
            pages,
            "--no-cache",
            "--crf",
            "0",
            "--stats-json",
            stats.to_str().unwrap(),
            "--chrome-path",
            chrome.arg(),
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        let s: Value = serde_json::from_slice(&std::fs::read(&stats).unwrap()).unwrap();
        assert_eq!(s["html_page_loads"], 10, "--html-pages {pages}: {s:#}");
        assert_eq!(s["html_browsers"], 1);
        outputs.push(std::fs::read(p.path(&out)).unwrap());
    }
    assert_eq!(outputs[0], outputs[1]);
    assert_eq!(outputs[0], outputs[2]);
}

#[test]
fn check_blames_only_the_page_that_escaped() {
    let Some(chrome) = chrome_or_skip("check_blames_only_the_page_that_escaped") else {
        return;
    };
    let p = Project::new();
    // An encoded `..` passes the browser and is refused by the server.
    p.write(
        "bad.html",
        "<!doctype html><html><body><img src=\"%2E%2E%2Foutside.png\">\
         <script>window.__ff.seek = () => {};</script></body></html>\n",
    );
    let mut doc = many_nodes_doc("counter.html", 3, 0.5);
    doc["tracks"][0]["clips"][0]["src"] = json!("bad.html");
    p.doc("doc.ff.json", &doc);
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
    assert!(!d.is_empty(), "{v:#}");
    for x in &d {
        assert_eq!(x["target"]["id"], "n0", "{v:#}");
    }
}

#[test]
fn file_fetch_is_outside_the_project() {
    let Some(chrome) = chrome_or_skip("file_fetch_is_outside_the_project") else {
        return;
    };
    let p = Project::new();
    p.write(
        "fetch-file.html",
        "<!doctype html><html><body><script>\
         window.__ff.ready = fetch('file:///etc/hosts').catch(() => {});\
         window.__ff.seek = () => {};</script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("fetch-file.html", 0.5, json!({})));
    for extra in [None, Some("--allow-network")] {
        let mut args = vec![
            "check",
            "doc.ff.json",
            "--json",
            "--chrome-path",
            chrome.arg(),
        ];
        args.extend(extra);
        let o = p.run(&args);
        assert_eq!(code(&o), 2, "{extra:?}: {}{}", stdout(&o), stderr(&o));
        let v = json_of(&o);
        let d = diags(&v, "html_path_outside_project");
        assert!(
            d.iter()
                .any(|d| d["message"].as_str().unwrap().contains("file:///etc/hosts")),
            "{extra:?}: {v:#}"
        );
        assert!(diags(&v, "html_network_blocked").is_empty(), "{v:#}");
    }
}

#[test]
fn html_stage_is_skipped_after_errors() {
    let p = Project::new();
    let mut doc = html_doc("counter.html", 1.0, json!({}));
    doc["tracks"][0]["clips"][0]["fill"] = json!("not-a-color");
    p.doc("doc.ff.json", &doc);
    let o = p.run(&[
        "check",
        "doc.ff.json",
        "--json",
        "--chrome-path",
        "/nonexistent/chrome",
    ]);
    assert_eq!(code(&o), 2);
    let v = json_of(&o);
    assert!(
        v["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["check"] == "html" && s["reason"] == "document has errors"),
        "{v:#}"
    );
    // A document without html nodes has no html stage to skip.
    let mut plain = doc.clone();
    plain["tracks"].as_array_mut().unwrap().pop();
    p.doc("plain.ff.json", &plain);
    let v = json_of(&p.run(&["check", "plain.ff.json", "--json"]));
    assert!(
        v["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["check"] != "html"),
        "{v:#}"
    );
}

#[test]
fn hash_json_lists_page_warnings() {
    let Some(chrome) = chrome_or_skip("hash_json_lists_page_warnings") else {
        return;
    };
    let p = Project::new();
    p.write(
        "fetch.html",
        "<!doctype html><html><body><script>\
         window.__ff.ready = fetch('https://example.invalid/data.json').catch(() => {});\
         window.__ff.seek = () => {};</script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("fetch.html", 0.1, json!({})));
    for cmd in [
        vec!["hash", "doc.ff.json", "--no-cache"],
        vec!["frame", "doc.ff.json", "--frame", "0", "-o", "f.png"],
        vec!["sheet", "doc.ff.json", "-o", "s.png"],
    ] {
        let mut args = cmd.clone();
        args.extend(["--json", "--chrome-path", chrome.arg()]);
        let o = p.run(&args);
        assert_eq!(code(&o), 0, "{cmd:?}: {}", stderr(&o));
        let v = json_of(&o);
        let w = v["warnings"].as_array().unwrap();
        assert!(
            w.iter().any(|d| d["code"] == "html_network_blocked"),
            "{cmd:?}: {v:#}"
        );
    }
}

/// The temporary Chrome profiles of process `pid` that exist now.
fn profiles_of(pid: u32) -> Vec<PathBuf> {
    let prefix = format!("fastframes-chrome-{pid}-");
    std::fs::read_dir(std::env::temp_dir())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(unix)]
#[test]
fn sigint_while_a_page_loads_stops_at_once() {
    let Some(chrome) = chrome_or_skip("sigint_while_a_page_loads_stops_at_once") else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("never-ready.html", 1.0, json!({})));
    // A load limit no test reaches (30 s x 100): only the signal ends these
    // runs, so how long they take to stop needs no wall-clock bound.
    for cmd in ["hash", "check"] {
        let mut child = p
            .command(&[cmd, "doc.ff.json", "--json", "--chrome-path", chrome.arg()])
            .env("FASTFRAMES_HTML_TIMEOUT_SCALE", "100")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        // Wait for Chrome (its profile), then for the page to be loading.
        while profiles_of(pid).is_empty() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "{cmd}: ended before Chrome started"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(1500));
        assert!(Command::new("kill")
            .args(["-INT", &pid.to_string()])
            .status()
            .unwrap()
            .success());
        // It ends at all only because of the signal (see above).
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(130), "{cmd}");
        assert!(profiles_of(pid).is_empty(), "{cmd}: {:?}", profiles_of(pid));
    }
}

/// Every cached frame file under the document directory.
fn cached_pngs(dir: &Path) -> usize {
    fn walk(d: &Path) -> usize {
        let Ok(rd) = std::fs::read_dir(d) else {
            return 0;
        };
        rd.flatten()
            .map(|e| {
                let p = e.path();
                if p.is_dir() {
                    walk(&p)
                } else {
                    usize::from(p.extension().is_some_and(|x| x == "png"))
                }
            })
            .sum()
    }
    walk(&dir.join(".fastframes/cache/html"))
}

#[test]
fn same_origin_escape_is_outside_the_project_in_both_modes() {
    let Some(chrome) = chrome_or_skip("same_origin_escape_is_outside_the_project_in_both_modes")
    else {
        return;
    };
    let p = Project::new();
    p.write("outside.txt", "x");
    std::fs::create_dir_all(p.path("sub")).unwrap();
    p.write(
        "sub/climb.html",
        "<!doctype html><html><body><script>\
         window.__ff.ready = fetch('../../outside.txt').catch(() => {});\
         window.__ff.seek = () => {};</script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("sub/climb.html", 0.5, json!({})));
    for extra in [None, Some("--allow-network")] {
        let mut args = vec![
            "check",
            "doc.ff.json",
            "--json",
            "--chrome-path",
            chrome.arg(),
        ];
        args.extend(extra);
        let o = p.run(&args);
        assert_eq!(code(&o), 2, "{extra:?}: {}{}", stdout(&o), stderr(&o));
        let v = json_of(&o);
        assert!(
            !diags(&v, "html_path_outside_project").is_empty(),
            "{extra:?}: {v:#}"
        );
        assert!(
            diags(&v, "html_network_blocked").is_empty(),
            "{extra:?}: {v:#}"
        );
    }
}

#[test]
fn warm_runs_report_the_page_warnings_too() {
    let Some(chrome) = chrome_or_skip("warm_runs_report_the_page_warnings_too") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    p.write(
        "fetch.html",
        "<!doctype html><html><body><script>\
         window.__ff.ready = fetch('https://example.invalid/data.json').catch(() => {});\
         window.__ff.seek = () => {};</script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("fetch.html", 0.2, json!({})));
    let run = || {
        let o = p.run(&["hash", "doc.ff.json", "--json", "--chrome-path", w]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        json_of(&o)
    };
    let cold = run();
    assert_eq!(launches(&p.dir), 1);
    let warm = run();
    assert_eq!(
        launches(&p.dir),
        1,
        "the second run was not served from the cache"
    );
    assert_eq!(cold["frames"], warm["frames"]);
    assert!(
        diags(
            &json!({"diagnostics": cold["warnings"]}),
            "html_network_blocked"
        )
        .len()
            == 1,
        "{cold:#}"
    );
    assert_eq!(cold["warnings"], warm["warnings"]);
}

#[cfg(unix)]
#[test]
fn network_mark_is_cleared_by_a_run_without_network() {
    let Some(chrome) = chrome_or_skip("network_mark_is_cleared_by_a_run_without_network") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    let server = ScriptServer::start("1;");
    p.write(
        "page.html",
        "<!doctype html><html><body><script src=\"cfg.js\"></script><script>\
         window.__ff.ready = window.__url ? fetch(window.__url).catch(() => {}) : Promise.resolve();\
         window.__ff.seek = () => {};</script></body></html>\n",
    );
    p.write(
        "cfg.js",
        &format!("window.__url = 'http://127.0.0.1:{}/x.js';\n", server.port),
    );
    p.doc("doc.ff.json", &html_doc("page.html", 0.1, json!({})));
    let args = ["hash", "doc.ff.json", "--allow-network", "--chrome-path", w];
    let marked = || -> bool {
        std::fs::read_dir(p.path(".fastframes/cache/html"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|d| d.path().join("network-used").exists())
    };
    hashes(&p, &args);
    assert!(marked(), "a page that used the network was not marked");
    // The page stops using the network: the next run clears the mark, the
    // one after caches, and then runs are served from the cache.
    p.write("cfg.js", "window.__url = null;\n");
    hashes(&p, &args);
    assert!(!marked(), "the mark outlived a run without network use");
    hashes(&p, &args);
    let before = launches(&p.dir);
    hashes(&p, &args);
    assert_eq!(
        launches(&p.dir),
        before,
        "no frame was cached after the mark went"
    );
    drop(server);
}

#[cfg(unix)]
#[test]
fn read_only_cache_serves_warm_runs() {
    use std::os::unix::fs::PermissionsExt;
    let Some(chrome) = chrome_or_skip("read_only_cache_serves_warm_runs") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    p.doc("doc.ff.json", &html_doc("counter.html", 0.3, json!({})));
    let cold = hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    let set_mode = |mode: u32| {
        fn walk(d: &Path, mode: u32) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), mode);
                }
            }
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        walk(&p.path(".fastframes"), mode);
    };
    set_mode(0o555);
    let o = p.run(&["hash", "doc.ff.json", "--json", "--chrome-path", w]);
    let warm_code = code(&o);
    // A longer document needs frames the cache lacks: they are captured,
    // and not storing them is a warning.
    p.doc("long.ff.json", &html_doc("counter.html", 0.5, json!({})));
    let o2 = p.run(&["hash", "long.ff.json", "--json", "--chrome-path", w]);
    set_mode(0o755);
    assert_eq!(warm_code, 0, "{}", stderr(&o));
    let v = json_of(&o);
    assert_eq!(v["warnings"], json!([]), "{v:#}");
    let warm: Vec<String> = v["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| format!("{} {}", f["frame"], f["sha256"].as_str().unwrap()))
        .collect();
    assert_eq!(cold, warm);
    assert_eq!(code(&o2), 0, "{}", stderr(&o2));
    let v2 = json_of(&o2);
    assert!(
        !diags(
            &json!({"diagnostics": v2["warnings"]}),
            "html_cache_disabled"
        )
        .is_empty(),
        "{v2:#}"
    );
}

/// A page with a stylesheet and a slow seek (`ms` per frame), so a run lasts
/// long enough to edit the stylesheet while it renders. With `beacon`, the
/// first seek waits for that URL to answer (see [`Gate`]) before it goes on.
fn styled_page(p: &Project, ms: u32, beacon: Option<String>) {
    p.write("s.css", "#b{background:rgb(255,0,0)}");
    let first = beacon
        .map(|u| {
            format!(
                "window.__pinged ? null : (window.__pinged = 1, fetch('{u}').catch(() => {{}}))"
            )
        })
        .unwrap_or_else(|| "null".to_string());
    p.write(
        "p.html",
        &format!(
            "<!doctype html><html><head><link rel=stylesheet href=s.css></head>\
             <body style=\"margin:0\"><div id=b style=\"width:100vw;height:100vh\"></div><script>\
             window.__ff.seek = t => Promise.resolve({first}).then(() => new Promise(r => setTimeout(r, {ms})));\
             </script></body></html>\n"
        ),
    );
}

/// A loopback HTTP server that answers nothing until it is opened: a page
/// that waits for it is held at a known point while the test acts.
struct Gate {
    port: u16,
    /// Requests received so far (answered or not).
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Gate {
    fn start() -> Gate {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::sync::Arc;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let open = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (h, o, st) = (hits.clone(), open.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let _ = s.read(&mut buf);
                        h.fetch_add(1, Ordering::SeqCst);
                        while !o.load(Ordering::SeqCst) && !st.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        let _ = write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        );
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Gate {
            port,
            hits,
            open,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Like [`logging_wrapper`], but the browser only starts once the file
/// `go` exists in `dir`: the run is held right after it decided to start
/// Chrome (so after it read the cache), before any page is loaded.
#[cfg(unix)]
fn gated_wrapper(dir: &Path, chrome: &Path) -> PathBuf {
    let wrapper = logging_wrapper(dir, chrome);
    let body = std::fs::read_to_string(&wrapper).unwrap();
    let go = dir.join("go");
    let gated = body.replacen(
        "\nexec ",
        &format!(
            "\nwhile [ ! -e '{}' ]; do sleep 0.01; done\nexec ",
            go.display()
        ),
        1,
    );
    assert_ne!(gated, body);
    std::fs::write(&wrapper, gated).unwrap();
    wrapper
}

fn wait_until(what: &str, f: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !f() {
        assert!(
            start.elapsed() < Duration::from_secs(300),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn changed_error(o: &Output) {
    assert_eq!(code(o), 2, "{}{}", stdout(o), stderr(o));
    let v = json_of(o);
    let d = diags(&v, "html_files_changed_during_render");
    assert!(!d.is_empty(), "{v:#}");
    let m = d[0]["message"].as_str().unwrap();
    assert!(m.contains("s.css") && m.contains("\"page\""), "{m}");
    assert_eq!(
        d[0]["next"],
        json!(["Render again; do not edit the page's files while it renders."]),
        "{v:#}"
    );
}

/// Generous page limits: these runs must not fail by timing out on a busy
/// machine (they are about edits, not speed).
const PATIENT: [(&str, &str); 1] = [("FASTFRAMES_HTML_TIMEOUT_SCALE", "10")];

fn patient_hashes(p: &Project, args: &[&str]) -> Vec<String> {
    let o = p.run_env(args, &PATIENT);
    assert_eq!(code(&o), 0, "{args:?}: {}", stderr(&o));
    stdout(&o).lines().map(str::to_string).collect()
}

/// Warm frames from the red stylesheet, then a longer run during which it
/// turns blue: an error, never a video that is red then blue. The edit is
/// made while the run is held between reading the cache and loading the
/// page (Chrome is started only for the frames the cache lacks).
#[cfg(unix)]
#[test]
fn editing_a_file_during_a_warm_render_is_an_error() {
    let Some(chrome) = chrome_or_skip("editing_a_file_during_a_warm_render_is_an_error") else {
        return;
    };
    let p = Project::new();
    // One wrapper for every run: the Chrome program is part of the cache key.
    let gated = gated_wrapper(&p.dir, &chrome.0);
    let w = gated.to_str().unwrap();
    let go = p.dir.join("go");
    styled_page(&p, 10, None);
    p.doc("short.ff.json", &html_doc("p.html", 1.0, json!({})));
    p.doc("long.ff.json", &html_doc("p.html", 2.0, json!({})));
    std::fs::write(&go, "").unwrap();
    patient_hashes(&p, &["hash", "short.ff.json", "--chrome-path", w]);
    std::fs::remove_file(&go).unwrap();
    let before = launches(&p.dir);
    let mut cmd = p.command(&[
        "hash",
        "long.ff.json",
        "--json",
        "--html-pages",
        "1",
        "--chrome-path",
        w,
    ]);
    cmd.envs(PATIENT)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    wait_until("the run to start Chrome", || launches(&p.dir) > before);
    // Held: Chrome has not started, no page is loaded, the run goes on.
    assert!(
        child.try_wait().unwrap().is_none(),
        "the run ended while held"
    );
    p.write("s.css", "#b{background:rgb(0,0,255)}");
    std::fs::write(&go, "").unwrap();
    let o = child.wait_with_output().unwrap();
    changed_error(&o);
    // The warm frames (red) met a page served the blue file.
    let v = json_of(&o);
    assert!(json_of(&o).to_string().contains("s.css"), "{v:#}");
    // Nothing the run captured is kept; the next run is all blue.
    let after = patient_hashes(&p, &["hash", "long.ff.json", "--chrome-path", w]);
    let fresh = patient_hashes(
        &p,
        &["hash", "long.ff.json", "--no-cache", "--chrome-path", w],
    );
    assert_eq!(after, fresh);
}

/// The same without the cache: the page's first seek waits for the test,
/// which edits the stylesheet in that moment (after the page loaded it,
/// before any frame is captured); `render` leaves no output file.
#[cfg(unix)]
#[test]
fn editing_a_file_during_an_uncached_render_is_an_error() {
    let Some(chrome) = chrome_or_skip("editing_a_file_during_an_uncached_render_is_an_error")
    else {
        return;
    };
    if !have_ffmpeg("editing_a_file_during_an_uncached_render_is_an_error") {
        return;
    }
    let p = Project::new();
    let gate = Gate::start();
    styled_page(&p, 10, Some(format!("http://127.0.0.1:{}/b", gate.port)));
    p.doc("doc.ff.json", &html_doc("p.html", 1.0, json!({})));
    let mut cmd = p.command(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--json",
        "--no-cache",
        "--allow-network",
        "--html-pages",
        "1",
        "--chrome-path",
        chrome.arg(),
    ]);
    cmd.envs(PATIENT)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    wait_until("the page's first seek", || {
        gate.hits.load(Ordering::SeqCst) > 0
    });
    // Held: the run cannot have finished.
    assert!(
        child.try_wait().unwrap().is_none(),
        "the run ended while held"
    );
    p.write("s.css", "#b{background:rgb(0,0,255)}");
    gate.open.store(true, Ordering::SeqCst);
    let o = child.wait_with_output().unwrap();
    changed_error(&o);
    assert!(!p.path("out.mp4").exists(), "a partial render was left");
    let leftovers: Vec<_> = std::fs::read_dir(&p.dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("out"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// A file the page loads only after a while is not a change, cold or warm.
#[test]
fn a_file_loaded_late_is_no_change() {
    let Some(chrome) = chrome_or_skip("a_file_loaded_late_is_no_change") else {
        return;
    };
    let p = Project::new();
    p.write("late.css", "body{background:rgb(0,255,0)}");
    p.write(
        "late.html",
        "<!doctype html><html><body><script>\
         window.__ff.seek = t => { if (t >= 0.5 && !window.__late) { window.__late = 1;\
         const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'late.css';\
         document.head.appendChild(l); return new Promise(r => l.onload = r); } };\
         </script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("late.html", 1.0, json!({})));
    let cold = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--html-pages",
            "1",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    let warm = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--html-pages",
            "3",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    assert_eq!(cold, warm);
    let fresh = hashes(
        &p,
        &[
            "hash",
            "doc.ff.json",
            "--no-cache",
            "--html-pages",
            "1",
            "--chrome-path",
            chrome.arg(),
        ],
    );
    assert_eq!(cold, fresh);
}

/// Script errors name the page by its project path, the same in every run
/// (not by the run's loopback address).
#[test]
fn page_urls_in_reports_are_project_paths() {
    let Some(chrome) = chrome_or_skip("page_urls_in_reports_are_project_paths") else {
        return;
    };
    let p = Project::new();
    p.write(
        "throw.html",
        "<!doctype html><html><body><script>\
         window.__ff.seek = () => {}; setTimeout(() => { throw new Error('boom'); }, 0);\
         </script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("throw.html", 0.2, json!({})));
    let run = |extra: &[&str]| {
        let mut args = vec![
            "hash",
            "doc.ff.json",
            "--json",
            "--chrome-path",
            chrome.arg(),
        ];
        args.extend(extra);
        let o = p.run(&args);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        json_of(&o)["warnings"].clone()
    };
    let cold = run(&[]);
    let warm = run(&[]);
    let fresh = run(&["--no-cache"]);
    let text = cold.to_string();
    assert!(text.contains("html_script_error"), "{cold:#}");
    assert!(!text.contains("127.0.0.1"), "{cold:#}");
    assert_eq!(cold, warm);
    assert_eq!(cold, fresh);
}

/// A page that asks for `img/missing.png` (relative to `pages/p.html`) three
/// times and for a file that is there once.
fn write_missing_page(p: &Project) {
    std::fs::create_dir_all(p.path("pages/img")).unwrap();
    p.write("pages/img/here.png", "not really a png");
    p.write(
        "pages/p.html",
        "<!doctype html><html><body><script>\n\
         window.__ff.ready = Promise.all([\n\
           fetch('img/missing.png').catch(() => {}),\n\
           fetch('img/missing.png?again').catch(() => {}),\n\
           fetch('img/here.png').catch(() => {}),\n\
           new Promise(r => { const i = new Image(); i.onload = i.onerror = r; i.src = 'img/missing.png'; }),\n\
         ]);\n\
         window.__ff.seek = () => {};\n\
         </script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("pages/p.html", 0.2, json!({})));
}

#[cfg(unix)]
#[test]
fn missing_project_file_is_a_warning_cold_and_warm() {
    let Some(chrome) = chrome_or_skip("missing_project_file_is_a_warning_cold_and_warm") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    write_missing_page(&p);
    let run = |extra: &[&str]| {
        let mut args = vec!["hash", "doc.ff.json", "--json", "--chrome-path", w];
        args.extend(extra);
        let o = p.run(&args);
        assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
        json_of(&o)["warnings"].clone()
    };
    let cold = run(&[]);
    assert_eq!(launches(&p.dir), 1);
    let warm = run(&[]);
    assert_eq!(launches(&p.dir), 1, "the second run uses the cache");
    let fresh = run(&["--no-cache"]);
    assert_eq!(cold, warm);
    assert_eq!(cold, fresh);
    let all = json!({ "diagnostics": cold });
    let d = diags(&all, "html_file_missing");
    assert_eq!(d.len(), 1, "one warning per path: {cold:#}");
    assert_eq!(d[0]["severity"], "warning");
    assert_eq!(d[0]["category"], "structure");
    let message = d[0]["message"].as_str().unwrap();
    assert!(message.contains("\"page\""), "{message}");
    assert!(message.contains("pages/img/missing.png"), "{message}");
    assert!(message.contains("pages/p.html"), "{message}");
    assert!(!message.contains("127.0.0.1"), "{message}");
    assert!(d[0]["next"].to_string().contains("fix the path"), "{d:?}");
    // Nothing the browser asks for by itself (an icon) is reported.
    assert!(!cold.to_string().contains("favicon"), "{cold:#}");

    // Adding the file invalidates the cached frames, and the warning goes.
    p.write("pages/img/missing.png", "here now");
    let after = run(&[]);
    assert_eq!(launches(&p.dir), 3, "the cache knew the file was absent");
    assert!(
        !after.to_string().contains("html_file_missing"),
        "{after:#}"
    );
}

#[test]
fn check_warns_about_a_missing_project_file() {
    let Some(chrome) = chrome_or_skip("check_warns_about_a_missing_project_file") else {
        return;
    };
    let p = Project::new();
    write_missing_page(&p);
    let o = p.run(&[
        "check",
        "doc.ff.json",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_file_missing");
    assert_eq!(d.len(), 1, "{v:#}");
    assert!(d[0]["message"]
        .as_str()
        .unwrap()
        .contains("pages/img/missing.png"));
}

#[test]
fn speculation_and_hints_reach_no_other_address() {
    let Some(chrome) = chrome_or_skip("speculation_and_hints_reach_no_other_address") else {
        return;
    };
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(s);
        }
    });
    let u = format!("http://127.0.0.1:{port}");
    let p = Project::new();
    p.write(
        "spec.html",
        &format!(
            "<!doctype html><html><head>\
             <link rel=preconnect href=\"{u}/\"><link rel=prerender href=\"{u}/prerender\">\
             <script type=speculationrules>{{\"prerender\":[{{\"urls\":[\"{u}/spec-prerender\"]}}],\
             \"prefetch\":[{{\"urls\":[\"{u}/spec-prefetch\"]}}]}}</script></head><body><script>\
             window.__ff.ready = new Promise(r => setTimeout(r, 1500));\
             window.__ff.seek = () => {{}};</script></body></html>"
        ),
    );
    p.doc("doc.ff.json", &html_doc("spec.html", 0.1, json!({})));
    let o = p.run(&[
        "hash",
        "doc.ff.json",
        "--json",
        "--no-cache",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    let v = json_of(&o);
    let all = json!({ "diagnostics": v["warnings"] });
    let blocked = diags(&all, "html_network_blocked");
    assert!(
        blocked
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains("/spec-prefetch")),
        "{v:#}"
    );
}

/// Every file below `dir` whose name contains `needle`.
fn files_named(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.file_name()
            .is_some_and(|n| n.to_string_lossy().contains(needle))
        {
            out.push(p.clone());
        }
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            out.extend(files_named(&p, needle));
        }
    }
    out
}

#[cfg(unix)]
#[test]
fn pages_cannot_download_files() {
    let Some(chrome) = chrome_or_skip("pages_cannot_download_files") else {
        return;
    };
    // The file names are unique, so the user's own downloads directory can
    // be checked (and cleaned if this fails) without touching anything else.
    // Chrome does not start with another HOME, so that cannot be used.
    let p = Project::new();
    let needle = format!(
        "ff-download-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    p.write(
        "dl.html",
        &format!(
            "<!doctype html><html><body>x<script>\
             const a = document.createElement('a');\
             a.href = URL.createObjectURL(new Blob(['probe'])); a.download = '{needle}-blob.txt';\
             document.body.appendChild(a); a.click();\
             const b = document.createElement('a'); b.href = 'dl.html'; b.download = '{needle}-file.txt';\
             document.body.appendChild(b); b.click();\
             window.__ff.ready = new Promise(r => setTimeout(r, 1500));\
             window.__ff.seek = () => {{}};</script></body></html>"
        ),
    );
    p.doc("doc.ff.json", &html_doc("dl.html", 0.1, json!({})));
    let o = p.run(&[
        "hash",
        "doc.ff.json",
        "--no-cache",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    std::thread::sleep(Duration::from_millis(500));
    let mut found = files_named(&p.dir, &needle);
    if let Some(real) = std::env::var_os("HOME") {
        let real = PathBuf::from(real).join("Downloads");
        let stray = files_named(&real, &needle);
        for f in &stray {
            let _ = std::fs::remove_file(f);
        }
        found.extend(stray);
    }
    assert!(found.is_empty(), "a page downloaded files: {found:?}");
}

#[cfg(unix)]
#[test]
fn a_symlink_pointed_elsewhere_invalidates_the_cache() {
    let Some(chrome) = chrome_or_skip("a_symlink_pointed_elsewhere_invalidates_the_cache") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    p.write(
        "v1.css",
        "html,body{margin:0;height:100%;background:rgb(255,0,0)}\n",
    );
    p.write(
        "v2.css",
        "html,body{margin:0;height:100%;background:rgb(0,0,255)}\n",
    );
    std::os::unix::fs::symlink("v1.css", p.path("current.css")).unwrap();
    p.write(
        "link.html",
        "<!doctype html><html><head><link rel=stylesheet href=current.css></head><body>\
         <script>window.__ff.seek = () => {};</script></body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("link.html", 0.1, json!({})));
    let red = hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    assert_eq!(launches(&p.dir), 1);
    std::fs::remove_file(p.path("current.css")).unwrap();
    std::os::unix::fs::symlink("v2.css", p.path("current.css")).unwrap();
    let blue = hashes(&p, &["hash", "doc.ff.json", "--chrome-path", w]);
    assert_eq!(launches(&p.dir), 2, "the cached frames were reused");
    assert_ne!(red, blue);
    let fresh = hashes(
        &p,
        &["hash", "doc.ff.json", "--no-cache", "--chrome-path", w],
    );
    assert_eq!(blue, fresh);
}

#[cfg(unix)]
#[test]
fn a_linked_cache_directory_is_not_used() {
    let Some(chrome) = chrome_or_skip("a_linked_cache_directory_is_not_used") else {
        return;
    };
    let p = Project::new();
    let victim = p.path("victim");
    std::fs::create_dir_all(victim.join("g-important")).unwrap();
    std::fs::write(victim.join("g-important/file.txt"), "keep").unwrap();
    std::fs::create_dir_all(p.path("doc/.fastframes/cache")).unwrap();
    std::os::unix::fs::symlink("../../../victim", p.path("doc/.fastframes/cache/html")).unwrap();
    p.write(
        "doc/counter.html",
        &std::fs::read_to_string(p.path("counter.html")).unwrap(),
    );
    p.doc("doc/doc.ff.json", &html_doc("counter.html", 0.1, json!({})));
    for _ in 0..2 {
        let o = p.run(&[
            "hash",
            "doc/doc.ff.json",
            "--json",
            "--chrome-path",
            chrome.arg(),
        ]);
        assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
        let v = json_of(&o);
        let w = json!({ "diagnostics": v["warnings"] });
        assert_eq!(diags(&w, "html_cache_disabled").len(), 1, "{v:#}");
    }
    let mut left: Vec<String> = std::fs::read_dir(&victim)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, vec!["g-important"]);
    assert_eq!(
        std::fs::read_to_string(victim.join("g-important/file.txt")).unwrap(),
        "keep"
    );
}

/// A `--map-url` file edited after the run read it (here: after it decided
/// to start Chrome, before the page loads it) is a change too.
#[cfg(unix)]
#[test]
fn editing_a_mapped_file_during_a_render_is_an_error() {
    let Some(chrome) = chrome_or_skip("editing_a_mapped_file_during_a_render_is_an_error") else {
        return;
    };
    let p = Project::new();
    let gated = gated_wrapper(&p.dir, &chrome.0);
    let w = gated.to_str().unwrap();
    p.write("lib.js", "window.color = 'rgb(255,0,0)';");
    p.write(
        "m.html",
        "<!doctype html><html><head><script src=\"https://lib.test/lib.js\"></script></head><body>\
         <script>document.body.style.background = window.color; window.__ff.seek = () => {};</script>\
         </body></html>\n",
    );
    p.doc("doc.ff.json", &html_doc("m.html", 0.2, json!({})));
    // `frame`, which must then leave no picture.
    let mut cmd = p.command(&[
        "frame",
        "doc.ff.json",
        "--frame",
        "1",
        "-o",
        "f.png",
        "--json",
        "--no-cache",
        "--html-pages",
        "2",
        "--map-url",
        "https://lib.test/lib.js=lib.js",
        "--chrome-path",
        w,
    ]);
    cmd.envs(PATIENT)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = cmd.spawn().unwrap();
    wait_until("the run to start Chrome", || launches(&p.dir) > 0);
    p.write("lib.js", "window.color = 'rgb(0,0,255)';");
    std::fs::write(p.dir.join("go"), "").unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    let v = json_of(&o);
    let d = diags(&v, "html_files_changed_during_render");
    assert!(!d.is_empty(), "{v:#}");
    assert!(
        d[0]["message"].as_str().unwrap().contains("lib.js"),
        "{v:#}"
    );
    assert!(
        !p.path("f.png").exists(),
        "a picture of the mixed run was written"
    );
}

#[test]
fn frame_and_sheet_can_skip_the_cache() {
    let Some(chrome) = chrome_or_skip("frame_and_sheet_can_skip_the_cache") else {
        return;
    };
    let p = Project::new();
    let wrapper = logging_wrapper(&p.dir, &chrome.0);
    let w = wrapper.to_str().unwrap();
    p.doc("doc.ff.json", &html_doc("counter.html", 0.2, json!({})));
    let run = |args: &[&str]| {
        let o = p.run(args);
        assert_eq!(code(&o), 0, "{args:?}: {}", stderr(&o));
    };
    run(&[
        "frame",
        "doc.ff.json",
        "--frame",
        "1",
        "-o",
        "a.png",
        "--chrome-path",
        w,
    ]);
    assert_eq!(launches(&p.dir), 1);
    run(&[
        "frame",
        "doc.ff.json",
        "--frame",
        "1",
        "-o",
        "b.png",
        "--chrome-path",
        w,
    ]);
    assert_eq!(launches(&p.dir), 1, "the cached frame is used");
    run(&[
        "frame",
        "doc.ff.json",
        "--frame",
        "1",
        "-o",
        "c.png",
        "--no-cache",
        "--chrome-path",
        w,
    ]);
    assert_eq!(launches(&p.dir), 2);
    run(&[
        "sheet",
        "doc.ff.json",
        "--at",
        "0.05",
        "-o",
        "s.png",
        "--chrome-path",
        w,
    ]);
    assert_eq!(launches(&p.dir), 2, "the cached frame is used");
    run(&[
        "sheet",
        "doc.ff.json",
        "--at",
        "0.05",
        "-o",
        "s2.png",
        "--no-cache",
        "--html-pages",
        "3",
        "--chrome-path",
        w,
    ]);
    assert_eq!(launches(&p.dir), 3);
    assert_eq!(
        std::fs::read(p.path("a.png")).unwrap(),
        std::fs::read(p.path("c.png")).unwrap()
    );
    assert_eq!(
        std::fs::read(p.path("s.png")).unwrap(),
        std::fs::read(p.path("s2.png")).unwrap()
    );
}

/// A wrapper in `dir/<sub>/` around `chrome` that stands for a macOS system
/// whose preferred language is `lang`: the system's setting applies unless
/// the arguments give `-AppleLanguages` themselves (which overrides it).
#[cfg(unix)]
fn system_language_wrapper(dir: &Path, sub: &str, chrome: &Path, lang: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let name = chrome.file_name().unwrap().to_string_lossy();
    let bin = dir.join(sub);
    std::fs::create_dir_all(&bin).unwrap();
    let wrapper = bin.join(if name.contains("headless-shell") {
        "chrome-headless-shell"
    } else {
        "chrome-wrapper"
    });
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ncase \" $* \" in\n  *\" -AppleLanguages \"*) exec '{c}' \"$@\" ;;\n  \
             *) exec '{c}' -AppleLanguages '({lang})' \"$@\" ;;\nesac\n",
            c = chrome.display()
        ),
    )
    .unwrap();
    let mut perm = std::fs::metadata(&wrapper).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(&wrapper, perm).unwrap();
    wrapper
}

/// Form controls draw their labels in Chrome's interface language, which
/// must not follow the machine's (the environment or, on macOS, the
/// system's preferred languages).
#[cfg(unix)]
#[test]
fn form_controls_do_not_follow_the_machine_language() {
    let Some(chrome) = chrome_or_skip("form_controls_do_not_follow_the_machine_language") else {
        return;
    };
    let p = Project::new();
    p.write(
        "form.html",
        "<!doctype html><body style=\"margin:0;background:#fff;font:12px sans-serif\">\
         <input type=file><br><input type=date value=\"2024-03-05\"><br>\
         <input type=submit><input type=reset><details><p>x</p></details>\
         <script>window.__ff.seek = function () {};</script></body>",
    );
    p.doc("doc.ff.json", &html_doc("form.html", 0.1, json!({})));
    let hash = |chrome: &Path, env: &[(&str, &str)]| {
        let o = p.run_env(
            &[
                "hash",
                "doc.ff.json",
                "--no-cache",
                "--chrome-path",
                chrome.to_str().unwrap(),
            ],
            env,
        );
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        stdout(&o)
    };
    let plain = hash(&chrome.0, &[]);
    let korean_env = hash(
        &chrome.0,
        &[
            ("LANG", "ko_KR.UTF-8"),
            ("LC_ALL", "ko_KR.UTF-8"),
            ("LANGUAGE", "ko"),
        ],
    );
    assert_eq!(korean_env, plain, "LANG=ko_KR changed the frame");
    if cfg!(target_os = "macos") {
        let ko = system_language_wrapper(&p.dir, "ko", &chrome.0, "ko");
        let en = system_language_wrapper(&p.dir, "en", &chrome.0, "en-US");
        assert_eq!(
            hash(&ko, &[]),
            plain,
            "a Korean system language changed the frame"
        );
        assert_eq!(
            hash(&en, &[]),
            plain,
            "an English system language changed the frame"
        );
    }
    // Nor may FASTFRAMES_CHROME_ARGS set it.
    let o = p.run_env(
        &[
            "hash",
            "doc.ff.json",
            "--no-cache",
            "--chrome-path",
            chrome.0.to_str().unwrap(),
        ],
        &[("FASTFRAMES_CHROME_ARGS", "-AppleLanguages (ko)")],
    );
    assert_eq!(code(&o), 3, "{}", stderr(&o));
}

/// A page that leaves itself after loading (a link of another host that
/// Chrome cannot download, a `location` change) is an error in `check` and
/// when rendering, not a capture of whatever page came next.
#[cfg(unix)]
#[test]
fn a_page_that_navigates_away_is_an_error() {
    let Some(chrome) = chrome_or_skip("a_page_that_navigates_away_is_an_error") else {
        return;
    };
    let p = Project::new();
    let ready = "<script>window.__ff.ready = new Promise(r => setTimeout(r, 800));\
                 window.__ff.seek = function () {};</script>";
    p.write(
        "away.html",
        &format!(
            "<!doctype html><body>{ready}<script>setTimeout(function () \
             {{ location.href = 'other.html'; }}, 100);</script></body>"
        ),
    );
    p.write("other.html", "<!doctype html><body>other</body>");
    p.write(
        "download.html",
        &format!(
            "<!doctype html><body>{ready}<script>var a = document.createElement('a');\
             a.href = 'http://127.0.0.1:9/file'; a.download = 'f.txt';\
             document.body.appendChild(a); a.click();</script></body>"
        ),
    );
    for page in ["away.html", "download.html"] {
        p.doc("doc.ff.json", &html_doc(page, 0.2, json!({})));
        let w = chrome.0.to_str().unwrap();
        for args in [
            ["check", "doc.ff.json", "--json", "--chrome-path", w],
            ["hash", "doc.ff.json", "--no-cache", "--chrome-path", w],
        ] {
            let cmd = args[0];
            let o = p.run(&args);
            assert_eq!(code(&o), 2, "{page} {cmd}: {}{}", stdout(&o), stderr(&o));
            let all = format!("{}{}", stdout(&o), stderr(&o));
            assert!(all.contains("html_page_navigated"), "{page} {cmd}: {all}");
        }
    }
}

/// Text whose rotation changes a little every frame (less than Chrome's
/// threshold for redrawing a transformed element) gives the same frames in
/// every run and with any number of tabs: every frame is compared, not only
/// the last, since only some frames showed the difference.
#[test]
fn slowly_rotating_text_hashes_the_same_in_every_run() {
    let Some(chrome) = chrome_or_skip("slowly_rotating_text_hashes_the_same_in_every_run") else {
        return;
    };
    let p = Project::new();
    p.write(
        "rot.html",
        "<!doctype html><html><head><style>html,body{margin:0;background:#0b0b0f}\
         #r{position:absolute;left:20px;top:10px;font:700 150px sans-serif;color:#f8fafc;\
         display:inline-block}</style></head><body><span id=r>R</span><script>\
         const r = document.getElementById('r');\
         window.__ff.seek = t => { r.style.transform = 'rotate(' + 5 * Math.exp(-4 * t) + 'deg)'; };\
         </script></body></html>\n",
    );
    p.doc(
        "doc.ff.json",
        &json!({
            "format": "fastframes", "version": 1,
            "canvas": {"width": 180, "height": 200, "fps": 30, "background": "#000000"},
            "tracks": [{"id": "web", "clips": [
                {"type": "html", "id": "page", "src": "rot.html", "dur": 2}
            ]}]
        }),
    );
    let run = |pages: &str| {
        hashes(
            &p,
            &[
                "hash",
                "doc.ff.json",
                "--no-cache",
                "--workers",
                pages,
                "--html-pages",
                pages,
                "--chrome-path",
                chrome.arg(),
            ],
        )
    };
    let first = run("1");
    assert_eq!(first.len(), 60);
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

/// Sixteen tabs in one Chrome draw every element of every frame: with
/// Chrome's frame-rate limit removed, a frame could be drawn before its
/// content was rastered, and an animated box was missing from some frames.
#[test]
fn sixteen_tabs_draw_every_element_of_every_frame() {
    let Some(chrome) = chrome_or_skip("sixteen_tabs_draw_every_element_of_every_frame") else {
        return;
    };
    let p = Project::new();
    p.write(
        "css.html",
        "<!doctype html><html><style>@keyframes mv{from{left:0}to{left:120px}}\
         @keyframes col{from{background:red}to{background:blue}}\
         #b{position:absolute;top:20px;width:30px;height:30px;\
         animation:mv 1.3s ease-in-out infinite alternate, col 2s linear}\
         #c{position:absolute;top:70px;width:20px;height:20px;background:#0a0;\
         animation:mv .7s steps(5) infinite}</style>\
         <body style=\"background:#fff\"><div id=b></div><div id=c></div></html>\n",
    );
    p.doc(
        "doc.ff.json",
        &json!({
            "format": "fastframes", "version": 1,
            "canvas": {"width": 160, "height": 120, "fps": 10},
            "tracks": [{"id": "web", "clips": [
                {"type": "html", "id": "page", "src": "css.html", "dur": 2}
            ]}]
        }),
    );
    let run = |pages: &str, workers: &str| {
        hashes(
            &p,
            &[
                "hash",
                "doc.ff.json",
                "--no-cache",
                "--workers",
                workers,
                "--html-pages",
                pages,
                "--chrome-path",
                chrome.arg(),
            ],
        )
    };
    let first = run("1", "1");
    assert_eq!(first.len(), 20);
    for (what, other) in [
        ("16 tabs, 1 worker", run("16", "1")),
        ("16 tabs, 8 workers", run("16", "8")),
    ] {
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

// --- several browser processes --------------------------------------------------------

/// A page of two CSS animations, 20 frames at 160x120.
fn css_doc(p: &Project) {
    p.write(
        "css.html",
        "<!doctype html><html><style>@keyframes mv{from{left:0}to{left:120px}}\
         @keyframes col{from{background:red}to{background:blue}}\
         #b{position:absolute;top:20px;width:30px;height:30px;\
         animation:mv 1.3s ease-in-out infinite alternate, col 2s linear}\
         #c{position:absolute;top:70px;width:20px;height:20px;background:#0a0;\
         animation:mv .7s steps(5) infinite}</style>\
         <body style=\"background:#fff\"><div id=b></div><div id=c></div></html>\n",
    );
    p.doc(
        "doc.ff.json",
        &json!({
            "format": "fastframes", "version": 1,
            "canvas": {"width": 160, "height": 120, "fps": 10},
            "tracks": [{"id": "web", "clips": [
                {"type": "html", "id": "page", "src": "css.html", "dur": 2}
            ]}]
        }),
    );
}

#[test]
fn html_browsers_must_be_1_to_4() {
    let p = Project::new();
    css_doc(&p);
    for n in ["0", "5"] {
        for cmd in [
            vec!["hash", "doc.ff.json"],
            vec!["render", "doc.ff.json", "-o", "out.mp4"],
            vec!["frame", "doc.ff.json", "-o", "f.png"],
            vec!["sheet", "doc.ff.json", "-o", "s.png"],
        ] {
            let mut args = cmd.clone();
            args.extend(["--html-browsers", n]);
            let o = p.run(&args);
            assert_eq!(code(&o), 2, "{args:?}: {}", stderr(&o));
            assert!(stderr(&o).contains("--html-browsers"), "{}", stderr(&o));
        }
    }
}

/// Tabs split over several browser processes draw the same frames as tabs
/// in one, and each process is started once (no more than there are tabs).
#[cfg(unix)]
#[test]
fn several_browsers_draw_the_same_frames_as_one() {
    let Some(chrome) = chrome_or_skip("several_browsers_draw_the_same_frames_as_one") else {
        return;
    };
    let p = Project::new();
    css_doc(&p);
    let wrapper = logging_wrapper(&p.dir, Path::new(chrome.arg()));
    let run = |pages: &str, browsers: &str, workers: &str| {
        let before = launches(&p.dir);
        let h = hashes(
            &p,
            &[
                "hash",
                "doc.ff.json",
                "--no-cache",
                "--workers",
                workers,
                "--html-pages",
                pages,
                "--html-browsers",
                browsers,
                "--chrome-path",
                wrapper.to_str().unwrap(),
            ],
        );
        (h, launches(&p.dir) - before)
    };
    let (first, n) = run("1", "1", "1");
    assert_eq!(first.len(), 20);
    assert_eq!(n, 1);
    for (pages, browsers, workers, want) in [
        ("4", "2", "4", 2),
        ("16", "4", "8", 4),
        ("3", "3", "2", 3),
        ("2", "4", "2", 2),
    ] {
        let (other, n) = run(pages, browsers, workers);
        let differ = differing(&first, &other);
        assert!(
            differ.is_empty(),
            "{pages} tabs in {browsers} browsers: {} frames differ: {differ:?}",
            differ.len()
        );
        assert_eq!(n, want, "{pages} tabs, --html-browsers {browsers}");
    }
}

/// `--stats-json` counts every browser process started.
#[test]
fn render_stats_count_every_browser() {
    let Some(chrome) = chrome_or_skip("render_stats_count_every_browser") else {
        return;
    };
    if !have_ffmpeg("render_stats_count_every_browser") {
        return;
    }
    let p = Project::new();
    p.doc(
        "doc.ff.json",
        &many_nodes_doc("counter.html", 4, 20.0 / 30.0),
    );
    let mut outputs = Vec::new();
    for browsers in ["1", "2"] {
        let stats = p.path(&format!("stats-{browsers}.json"));
        let out = format!("out-{browsers}.mp4");
        let o = p.run(&[
            "render",
            "doc.ff.json",
            "-o",
            &out,
            "--workers",
            "2",
            "--html-pages",
            "4",
            "--html-browsers",
            browsers,
            "--no-cache",
            "--crf",
            "0",
            "--stats-json",
            stats.to_str().unwrap(),
            "--chrome-path",
            chrome.arg(),
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        let s: Value = serde_json::from_slice(&std::fs::read(&stats).unwrap()).unwrap();
        assert_eq!(
            s["html_browsers"],
            browsers.parse::<u32>().unwrap(),
            "{s:#}"
        );
        assert_eq!(s["html_page_loads"], 4, "{s:#}");
        outputs.push(std::fs::read(p.path(&out)).unwrap());
    }
    assert_eq!(outputs[0], outputs[1]);
}

/// Every browser process is confined: pages in the second one cannot reach
/// another address either.
#[test]
fn several_browsers_block_the_network_in_each() {
    let Some(chrome) = chrome_or_skip("several_browsers_block_the_network_in_each") else {
        return;
    };
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(s);
        }
    });
    let p = Project::new();
    p.write(
        "net.html",
        &format!(
            "<!doctype html><html><body><script>\
             window.__ff.seek = t => {{ fetch('http://127.0.0.1:{port}/seek-' + t).catch(() => {{}});\
             new Image().src = 'http://127.0.0.1:{port}/img-' + t; }};</script></body></html>"
        ),
    );
    p.doc("doc.ff.json", &html_doc("net.html", 0.4, json!({})));
    let o = p.run(&[
        "hash",
        "doc.ff.json",
        "--json",
        "--no-cache",
        "--workers",
        "2",
        "--html-pages",
        "2",
        "--html-browsers",
        "2",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}{}", stdout(&o), stderr(&o));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    let v = json_of(&o);
    let all = json!({ "diagnostics": v["warnings"] });
    assert!(!diags(&all, "html_network_blocked").is_empty(), "{v:#}");
}

/// Whether any process still names the profile of run `pid`.
fn chrome_left(pid: u32) -> String {
    let o = Command::new("pgrep")
        .args(["-f", &format!("fastframes-chrome-{pid}-")])
        .output()
        .unwrap();
    stdout(&o)
}

/// A run that stops (on a signal, or with an error) closes every browser
/// process it started and removes every profile.
#[cfg(unix)]
#[test]
fn several_browsers_are_all_closed_on_a_signal_and_on_an_error() {
    let Some(chrome) =
        chrome_or_skip("several_browsers_are_all_closed_on_a_signal_and_on_an_error")
    else {
        return;
    };
    let p = Project::new();
    p.doc("doc.ff.json", &html_doc("never-ready.html", 1.0, json!({})));
    let args = [
        "hash",
        "doc.ff.json",
        "--json",
        "--html-pages",
        "3",
        "--html-browsers",
        "3",
        "--chrome-path",
        chrome.arg(),
    ];
    let gone = |pid: u32| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !chrome_left(pid).is_empty() || !profiles_of(pid).is_empty() {
            assert!(
                Instant::now() < deadline,
                "left: {} {:?}",
                chrome_left(pid),
                profiles_of(pid)
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    // A signal while the first page loads, all three browsers started.
    let mut child = p
        .command(&args)
        .env("FASTFRAMES_HTML_TIMEOUT_SCALE", "100")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    while profiles_of(pid).len() < 3 {
        assert!(
            child.try_wait().unwrap().is_none(),
            "ended before Chrome started"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(1000));
    assert!(Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .unwrap()
        .success());
    assert_eq!(child.wait().unwrap().code(), Some(130));
    gone(pid);
    // A load timeout.
    let child = p
        .command(&args)
        .env("FASTFRAMES_HTML_TIMEOUT_SCALE", "0.05")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let o = child.wait_with_output().unwrap();
    assert_eq!(code(&o), 2, "{}{}", stdout(&o), stderr(&o));
    gone(pid);
}

// --- videos decoded by FFmpeg ----------------------------------------------------------

/// Runs ffmpeg with `args` in the project directory.
fn make_with_ffmpeg(p: &Project, args: &[&str]) {
    let o = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .current_dir(&p.dir)
        .output()
        .expect("ffmpeg runs");
    assert!(o.status.success(), "ffmpeg failed: {}", stderr(&o));
}

/// `clip.mp4`: 160x90 at 24 fps, 2 s, a new picture every frame and one
/// keyframe only, so pictures in the middle need the frames before them.
fn video_clip(p: &Project) {
    make_with_ffmpeg(
        p,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=24:duration=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "48",
            "clip.mp4",
        ],
    );
}

/// A 160x90, 30 fps document with one 2 s node.
fn one_node_doc(node: Value) -> Value {
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 160, "height": 90, "fps": 30, "background": "#000000"},
        "tracks": [{"id": "t", "clips": [node]}]
    })
}

/// The `warnings` of a `hash --json` output with this code.
fn warnings_of<'a>(v: &'a Value, code: &str) -> Vec<&'a Value> {
    v["warnings"]
        .as_array()
        .map(|a| a.iter().filter(|d| d["code"] == code).collect())
        .unwrap_or_default()
}

fn differing(a: &[String], b: &[String]) -> Vec<String> {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .filter(|(x, y)| x != y)
        .map(|(x, _)| x.clone())
        .collect()
}

/// A page's `<video>` shows, in every frame and with any number of tabs,
/// exactly the picture a video layer of the same clip shows at that time:
/// the same decoder and the same rule (the picture that starts at or before
/// the time).
#[test]
fn html_video_shows_the_video_layer_picture_in_every_frame() {
    let test = "html_video_shows_the_video_layer_picture_in_every_frame";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    p.write(
        "video.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         video{position:absolute;left:0;top:0;width:160px;height:90px;object-fit:fill}\
         </style><body><video src=\"clip.mp4\" muted></video></html>\n",
    );
    // The same video, autoplaying, looping, and played and sought by the
    // page's script.
    p.write(
        "busy.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         video{position:absolute;left:0;top:0;width:160px;height:90px;object-fit:fill}\
         </style><body><video id=v src=\"clip.mp4\" muted autoplay loop></video><script>\
         var v = document.getElementById('v');\
         v.addEventListener('loadeddata', function () { v.currentTime = 1.3; v.play(); });\
         window.__ff = { seek: function () { v.play(); v.currentTime = 0.7; } };\
         </script></html>\n",
    );
    p.doc(
        "page.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "video.html", "dur": 2})),
    );
    p.doc(
        "busy.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "busy.html", "dur": 2})),
    );
    p.doc(
        "layer.ff.json",
        &one_node_doc(json!({"type": "video", "id": "v", "src": "clip.mp4", "dur": 2})),
    );
    let layer = hashes(&p, &["hash", "layer.ff.json"]);
    assert_eq!(layer.len(), 60);
    for (doc, pages, browsers) in [
        ("page.ff.json", "1", "1"),
        ("page.ff.json", "4", "1"),
        ("page.ff.json", "16", "1"),
        ("page.ff.json", "8", "2"),
        ("busy.ff.json", "1", "1"),
        ("busy.ff.json", "5", "1"),
        ("busy.ff.json", "5", "3"),
    ] {
        let page = hashes(
            &p,
            &[
                "hash",
                doc,
                "--no-cache",
                "--html-pages",
                pages,
                "--html-browsers",
                browsers,
                "--workers",
                pages,
                "--chrome-path",
                chrome.arg(),
            ],
        );
        let differ = differing(&layer, &page);
        assert!(
            differ.is_empty(),
            "{doc}, {pages} tabs in {browsers} browsers: {} of 60 frames differ from the video layer: {differ:?}",
            differ.len()
        );
    }
}

/// `data-start` and `data-media-start` move the clip on the page's timeline
/// as before, and a looping element wraps around; every frame is the same
/// with one tab and with several.
#[test]
fn html_video_follows_start_offset_and_loop_in_every_frame() {
    let test = "html_video_follows_start_offset_and_loop_in_every_frame";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    p.write(
        "video.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         video{position:absolute;top:0;width:80px;height:45px;object-fit:fill}\
         </style><body>\
         <video id=late src=\"clip.mp4\" muted data-start=\"0.5\" data-media-start=\"0.25\" style=\"left:0\"></video>\
         <video id=loop src=\"clip.mp4\" muted loop data-media-start=\"1.5\" style=\"left:80px\"></video>\
         </html>\n",
    );
    p.doc(
        "page.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "video.html", "dur": 2})),
    );
    let run = |pages: &str| {
        hashes(
            &p,
            &[
                "hash",
                "page.ff.json",
                "--no-cache",
                "--html-pages",
                pages,
                "--workers",
                pages,
                "--chrome-path",
                chrome.arg(),
            ],
        )
    };
    let one = run("1");
    let differ = differing(&one, &run("6"));
    assert!(differ.is_empty(), "6 tabs: {differ:?}");
    // The looping clip starts at 1.5 s of its 2 s, so frame 15 (0.5 s) shows
    // its picture at 0.0 s, the same as frame 0 of a clip from the start:
    // look at the right half of frames 15 and of a page with the loop at 0.
    p.write(
        "ref.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         video{position:absolute;top:0;width:80px;height:45px;object-fit:fill}\
         </style><body><video src=\"clip.mp4\" muted style=\"left:80px\"></video></html>\n",
    );
    p.doc(
        "ref.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "ref.html", "dur": 2})),
    );
    let png = |doc: &str, frame: &str, out: &str| {
        let o = p.run(&[
            "frame",
            doc,
            "--frame",
            frame,
            "-o",
            out,
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        image::open(p.path(out)).unwrap().to_rgba8()
    };
    let looped = png("page.ff.json", "15", "looped.png");
    let reference = png("ref.ff.json", "0", "ref.png");
    for y in 0..45 {
        for x in 80..160 {
            assert_eq!(
                looped.get_pixel(x, y),
                reference.get_pixel(x, y),
                "({x}, {y})"
            );
        }
    }
}

/// The element keeps its CSS: the picture is fitted, placed, rounded,
/// filtered, faded and clipped as the element's own would be, so the page
/// looks like the same page with an `<img>` of that picture; turned, it
/// differs only along the element's outline (a video element is drawn in a
/// layer of its own, whose turned edges are smoothed differently).
#[test]
fn html_video_keeps_the_element_css() {
    let test = "html_video_keeps_the_element_css";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    // Picture 12 (0.5 s) as a PNG, by the same conversion.
    make_with_ffmpeg(
        &p,
        &[
            "-i",
            "clip.mp4",
            "-vf",
            "fps=24/1,select=eq(n\\,12)",
            "-frames:v",
            "1",
            "-pix_fmt",
            "rgba",
            "still.png",
        ],
    );
    let page = |tag: &str, transform: &str| {
        format!(
            "<!doctype html><html><style>html,body{{margin:0;background:#fff}}\
             #clip{{position:absolute;left:10px;top:10px;width:120px;height:60px;overflow:hidden;\
             border-radius:8px}}\
             .m{{display:block;width:100px;height:70px;object-fit:cover;object-position:20% 80%;\
             border-radius:16px;padding:4px;background:#0a0;\
             transform:{transform};filter:saturate(0.5);opacity:0.8}}\
             </style><body><div id=clip>{tag}</div>\
             <div style=\"position:absolute;left:100px;top:40px;width:30px;height:30px;background:#f0f\"></div>\
             </html>\n"
        )
    };
    let shot = |src: &str, out: &str| {
        p.doc(
            "doc.ff.json",
            &one_node_doc(json!({"type": "html", "id": "page", "src": src, "dur": 2})),
        );
        let o = p.run(&[
            "frame",
            "doc.ff.json",
            "--frame",
            "15",
            "-o",
            out,
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        image::open(p.path(out)).unwrap().to_rgba8()
    };
    for (transform, allowed) in [("none", 0), ("rotate(7deg) translateX(6px)", 300)] {
        p.write(
            "video.html",
            &page("<video class=m src=\"clip.mp4\" muted></video>", transform),
        );
        p.write(
            "img.html",
            &page("<img class=m src=\"still.png\">", transform),
        );
        let video = shot("video.html", "video.png");
        let img = shot("img.html", "img.png");
        let mut worst = 0;
        let mut off = 0;
        for (a, b) in video.pixels().zip(img.pixels()) {
            let d = (0..4).map(|c| a[c].abs_diff(b[c])).max().unwrap();
            worst = worst.max(d);
            if d > 2 {
                off += 1;
            }
        }
        assert!(
            off <= allowed,
            "transform {transform}: {off} pixels differ by more than 2 from the <img> page \
             (worst {worst})"
        );
    }
}

/// Page scripts see the frame's time in `currentTime`, a paused element
/// with its picture and size, and a `seeked` event for every frame.
#[test]
fn html_video_tells_scripts_the_frame_time() {
    let test = "html_video_tells_scripts_the_frame_time";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    p.write(
        "video.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         #ok{position:absolute;left:0;top:0;width:160px;height:90px;background:#f00}</style>\
         <body><video id=v src=\"clip.mp4\" muted data-start=\"0.5\" style=\"width:16px\"></video>\
         <div id=ok></div><script>\
         var v = document.getElementById('v'), seeks = 0;\
         v.addEventListener('seeked', function () { seeks++; });\
         v.addEventListener('seeked', function () {\
           var ok = v.paused && v.readyState >= 2 && v.videoWidth === 160 &&\
             v.videoHeight === 90 && Math.abs(v.duration - 2) < 0.05 &&\
             seeks > 0 && !v.seeking;\
           document.getElementById('ok').style.background = ok ? '#0f0' : '#f00';\
           document.getElementById('ok').style.width = Math.round(v.currentTime * 100) + 'px';\
         });\
         </script></html>\n",
    );
    p.doc(
        "doc.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "video.html", "dur": 2})),
    );
    for (frame, expect_width) in [("30", 50u32), ("45", 100)] {
        let out = format!("f{frame}.png");
        let o = p.run(&[
            "frame",
            "doc.ff.json",
            "--frame",
            frame,
            "-o",
            &out,
            "--no-cache",
            "--chrome-path",
            chrome.arg(),
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        // Element time: frame time minus data-start 0.5 s.
        let img = image::open(p.path(&out)).unwrap().to_rgba8();
        let green = |x: u32| {
            let px = img.get_pixel(x, 45);
            px[1] > 200 && px[0] < 50
        };
        assert!(
            green(expect_width - 2),
            "frame {frame}: {:?}",
            img.get_pixel(expect_width - 2, 45)
        );
        assert!(
            !green(expect_width + 2),
            "frame {frame}: the bar is too long"
        );
    }
}

/// A video whose source FFmpeg cannot be given (here a `blob:` URL) is
/// sought by Chrome as before and named in a warning.
#[test]
fn html_video_from_a_blob_is_sought_with_a_warning() {
    let test = "html_video_from_a_blob_is_sought_with_a_warning";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    p.write(
        "video.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         video{position:absolute;left:0;top:0;width:160px;height:90px;object-fit:fill}</style>\
         <body><video id=blobby muted></video><script>\
         window.__ff = { ready: fetch('clip.mp4').then(function (r) { return r.blob(); })\
           .then(function (b) { var v = document.getElementById('blobby');\
             v.src = URL.createObjectURL(b);\
             return new Promise(function (r) { v.addEventListener('loadeddata', r, {once: true}); }); }) };\
         </script></html>\n",
    );
    p.doc(
        "doc.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "video.html", "dur": 2})),
    );
    let o = p.run(&[
        "hash",
        "doc.ff.json",
        "--frames",
        "0..3",
        "--no-cache",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json_of(&o);
    let warnings = warnings_of(&v, "html_video_sought");
    assert_eq!(warnings.len(), 1, "{v}");
    let msg = warnings[0]["message"].as_str().unwrap();
    assert!(msg.contains("<video id=\"blobby\">"), "{msg}");
    assert!(msg.contains("blob:"), "{msg}");
    // The picture is still there.
    let o = p.run(&[
        "frame",
        "doc.ff.json",
        "--frame",
        "12",
        "-o",
        "f.png",
        "--no-cache",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let img = image::open(p.path("f.png")).unwrap().to_rgba8();
    let lit = img
        .pixels()
        .filter(|px| px[0] as u32 + px[1] as u32 + px[2] as u32 > 150)
        .count();
    assert!(lit > 160 * 90 / 4, "only {lit} lit pixels");
}

/// `check` names the videos a render would leave to Chrome (here one from a
/// `blob:` URL), and not those FFmpeg decodes.
#[test]
fn check_names_html_videos_chrome_would_seek() {
    let test = "check_names_html_videos_chrome_would_seek";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    p.write(
        "video.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         video{width:160px;height:90px}</style>\
         <body><video id=plain src=\"clip.mp4\" muted></video><video id=blobby muted></video><script>\
         window.__ff = { ready: fetch('clip.mp4').then(function (r) { return r.blob(); })\
           .then(function (b) { var v = document.getElementById('blobby');\
             v.src = URL.createObjectURL(b);\
             return new Promise(function (r) { v.addEventListener('loadeddata', r, {once: true}); }); }) };\
         </script></html>\n",
    );
    p.doc(
        "doc.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "video.html", "dur": 2})),
    );
    let o = p.run(&[
        "check",
        "doc.ff.json",
        "--json",
        "--chrome-path",
        chrome.arg(),
    ]);
    let v = json_of(&o);
    let sought = diags(&v, "html_video_sought");
    assert_eq!(sought.len(), 1, "{v}");
    let msg = sought[0]["message"].as_str().unwrap();
    assert!(msg.contains("<video id=\"blobby\">"), "{msg}");
}

/// Without FFmpeg the page's videos are sought by Chrome and named in a
/// warning; the cache keeps those frames apart from FFmpeg-decoded ones.
#[cfg(unix)]
#[test]
fn html_video_without_ffmpeg_is_sought_and_cached_apart() {
    let test = "html_video_without_ffmpeg_is_sought_and_cached_apart";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    p.write(
        "video.html",
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         video{position:absolute;left:0;top:0;width:160px;height:90px;object-fit:fill}</style>\
         <body><video id=bg src=\"clip.mp4\" muted></video></html>\n",
    );
    p.doc(
        "doc.ff.json",
        &one_node_doc(json!({"type": "html", "id": "page", "src": "video.html", "dur": 2})),
    );
    let wrapper = logging_wrapper(&p.dir, Path::new(chrome.arg()));
    let wrapper = wrapper.to_str().unwrap();
    let args = [
        "hash",
        "doc.ff.json",
        "--frames",
        "0..4",
        "--json",
        "--chrome-path",
        wrapper,
    ];
    // A PATH with every program but FFmpeg's: on Linux the browser is often
    // started through a shell script that needs the usual tools.
    let no_ffmpeg = p.dir.join("no-ffmpeg-path");
    std::fs::create_dir_all(&no_ffmpeg).unwrap();
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let lower = name.to_string_lossy().to_lowercase();
            if lower.starts_with("ffmpeg") || lower.starts_with("ffprobe") {
                continue;
            }
            // The first directory that has a name wins, as in PATH.
            let _ = std::os::unix::fs::symlink(entry.path(), no_ffmpeg.join(&name));
        }
    }
    let without = |p: &Project| p.run_env(&args, &[("PATH", no_ffmpeg.to_str().unwrap())]);

    let o = p.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(warnings_of(&json_of(&o), "html_video_sought").is_empty());
    assert_eq!(launches(&p.dir), 1);

    // No FFmpeg: not the cached frames (Chrome starts again), and a warning.
    let o = without(&p);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json_of(&o);
    let w = warnings_of(&v, "html_video_sought");
    assert_eq!(w.len(), 1, "{v}");
    let msg = w[0]["message"].as_str().unwrap();
    assert!(
        msg.contains("<video id=\"bg\">") && msg.contains("FFmpeg"),
        "{msg}"
    );
    assert_eq!(launches(&p.dir), 2);

    // Each kind is cached on its own, the warning included.
    let o = without(&p);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(warnings_of(&json_of(&o), "html_video_sought").len(), 1);
    let o = p.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(warnings_of(&json_of(&o), "html_video_sought").is_empty());
    assert_eq!(launches(&p.dir), 2);
}

/// A page cannot use the picture service to read files it could not load:
/// the service refuses a clip outside the project, as the page's own
/// request for it would be.
#[test]
fn html_video_outside_the_project_is_not_decoded() {
    let test = "html_video_outside_the_project_is_not_decoded";
    let Some(chrome) = chrome_or_skip(test) else {
        return;
    };
    if !have_ffmpeg(test) {
        return;
    }
    let p = Project::new();
    video_clip(&p);
    let site = p.dir.join("site");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::copy(p.path("clip.mp4"), site.join("inside.mp4")).unwrap();
    // Green when the service describes the clip inside and refuses the one
    // outside, red otherwise.
    std::fs::write(
        site.join("video.html"),
        "<!doctype html><html><style>html,body{margin:0;background:#000}\
         #ok{position:absolute;left:0;top:0;width:160px;height:90px;background:#f00}</style>\
         <body><div id=ok></div><script>\
         function info(rel) {\
           return fetch('__fastframes__/video/info?src=' +\
             encodeURIComponent(new URL(rel, location.href).href)).then(function (r) {\
               return r.json(); }); }\
         window.__ff = { ready: Promise.all([info('inside.mp4'), info('../clip.mp4'),\
             info('%2e%2e/clip.mp4')]).then(function (r) {\
           var ok = r[0].ok === true && r[1].ok === false && r[2].ok === false;\
           document.getElementById('ok').style.background = ok ? '#0f0' : '#f00'; }) };\
         </script></html>\n",
    )
    .unwrap();
    std::fs::write(
        site.join("doc.ff.json"),
        serde_json::to_string(&one_node_doc(
            json!({"type": "html", "id": "page", "src": "video.html", "dur": 2}),
        ))
        .unwrap(),
    )
    .unwrap();
    let o = p.run(&[
        "frame",
        "site/doc.ff.json",
        "--frame",
        "0",
        "-o",
        "f.png",
        "--no-cache",
        "--chrome-path",
        chrome.arg(),
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let px = png_px(&p.path("f.png"), 80, 45);
    assert!(
        px[1] > 200 && px[0] < 50,
        "the service answered wrongly: {px:?}"
    );
}
