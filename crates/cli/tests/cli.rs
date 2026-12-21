//! End-to-end tests: run the built `fastframes` binary against small projects
//! created under the system temp directory.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

mod support;

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A temporary project directory with the example fonts copied in. Removed on
/// drop.
struct Project {
    dir: PathBuf,
}

impl Project {
    fn new() -> Project {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("fastframes-cli-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/short-9x16/fonts");
        for f in ["Pretendard-Bold.otf", "Pretendard-Regular.otf"] {
            std::fs::copy(src.join(f), dir.join("fonts").join(f)).unwrap();
        }
        Project { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let p = self.path(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, content).unwrap();
        p
    }

    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.path(name)).unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_fastframes"))
            .args(args)
            .current_dir(&self.dir)
            .output()
            .expect("the binary runs")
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

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("stdout is one JSON document ({e}): {}", stdout(o)))
}

fn codes(v: &Value) -> Vec<String> {
    v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap().to_string())
        .collect()
}

/// A 1080x1920 document with a background, three text clips (the first one
/// with a fade-in) and a Korean line.
const DOC: &str = r##"{
  "format": "fastframes", "version": 1,
  "canvas": {"width": 1080, "height": 1920, "fps": 30, "background": "#101820"},
  "assets": {"fonts": {"bold": {"src": "fonts/Pretendard-Bold.otf"},
                       "regular": {"src": "fonts/Pretendard-Regular.otf"}}},
  "tracks": [
    {"id": "bg", "clips": [
      {"id": "back", "type": "rect", "dur": 6, "fill": "#202a44"}]},
    {"id": "text", "clips": [
      {"id": "title", "type": "text", "at": 0, "dur": 2, "text": "안녕하세요 세계",
       "font": "bold", "size": 72, "align": "center", "box": {"x": 90, "y": 800, "w": 900},
       "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.5}]},
      {"id": "second", "type": "text", "at": 2, "dur": 2, "text": "Second clip",
       "font": "regular", "size": 64, "box": {"x": 90, "y": 800, "w": 900}},
      {"id": "third", "type": "text", "at": 4, "dur": 2, "text": "Third clip",
       "font": "regular", "size": 64, "box": {"x": 90, "y": 800, "w": 900}}]},
    {"id": "extra", "clips": [
      {"id": "badge", "type": "rect", "at": 1, "dur": 4, "fill": "#e0a030",
       "box": {"x": 40, "y": 40, "w": 200, "h": 80}, "radius": 16}]}
  ]
}"##;

fn project_with_doc() -> (Project, PathBuf) {
    let p = Project::new();
    let doc = p.write("doc.ff.json", DOC);
    (p, doc)
}

// --- check ------------------------------------------------------------------

#[test]
fn check_a_valid_document_passes() {
    let (p, _) = project_with_doc();
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    assert_eq!(v["ok"], true);
    assert_eq!(v["errors"], 0);
    assert!(v["diagnostics"].as_array().unwrap().is_empty(), "{v}");
}

#[test]
fn groups_nested_past_what_json_can_read_are_nesting_too_deep() {
    let p = Project::new();
    let mut node = r#"{"id": "r", "type": "rect", "dur": 1}"#.to_string();
    for i in 0..500 {
        node = format!(r#"{{"id": "g{i}", "type": "group", "dur": 1, "children": [{node}]}}"#);
    }
    let doc = format!(
        r#"{{"format": "fastframes", "version": 1, "canvas": {{"width": 100, "height": 100, "fps": 30}},
            "tracks": [{{"id": "t", "clips": [{node}]}}]}}"#
    );
    p.write("deep.ff.json", &doc);
    let o = p.run(&["check", "deep.ff.json", "--json"]);
    let v = json(&o);
    assert_eq!(codes(&v), ["nesting_too_deep"], "{v}");
    let msg = v["diagnostics"][0]["message"].as_str().unwrap();
    assert!(msg.contains("32"), "{msg}");
}

#[test]
fn deeply_nested_arrays_get_a_neutral_next_step() {
    let p = Project::new();
    let doc = format!(
        r#"{{"format": "fastframes", "version": 1, "x": {}{}}}"#,
        "[".repeat(300),
        "]".repeat(300)
    );
    p.write("deep.ff.json", &doc);
    let v = json(&p.run(&["check", "deep.ff.json", "--json"]));
    assert_eq!(codes(&v), ["nesting_too_deep"], "{v}");
    assert_eq!(
        v["diagnostics"][0]["next"],
        serde_json::json!(["Reduce how deeply the document's objects and arrays nest."]),
        "{v}"
    );
}

#[test]
fn check_human_output_ends_with_a_summary() {
    let (p, _) = project_with_doc();
    let o = p.run(&["check", "doc.ff.json"]);
    assert_eq!(code(&o), 0);
    assert!(
        stdout(&o)
            .trim_end()
            .ends_with("0 errors, 0 warnings, 0 skipped"),
        "{}",
        stdout(&o)
    );
}

#[test]
fn an_unknown_field_is_a_document_error_with_a_pointer() {
    let p = Project::new();
    let bad = DOC.replace(
        r##""fill": "#202a44""##,
        r##""fill": "#202a44", "colour": 1"##,
    );
    p.write("doc.ff.json", &bad);
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    let v = json(&o);
    assert_eq!(v["ok"], false);
    let d = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "unknown_field")
        .unwrap_or_else(|| panic!("unknown_field in {v}"));
    assert!(
        d["path"].as_str().unwrap().starts_with("/tracks/0/clips/0"),
        "{d}"
    );
    // Later stages are skipped and listed.
    let skipped = v["skipped"].as_array().unwrap();
    assert!(
        skipped
            .iter()
            .any(|s| s["check"] == "lint" && s["reason"] == "document has errors"),
        "{v}"
    );
}

#[test]
fn check_human_output_shows_code_path_message_and_next() {
    let p = Project::new();
    let bad = DOC.replace(
        r##""fill": "#202a44""##,
        r##""fill": "#202a44", "colour": 1"##,
    );
    p.write("doc.ff.json", &bad);
    let o = p.run(&["check", "doc.ff.json"]);
    assert_eq!(code(&o), 2);
    let out = stdout(&o);
    assert!(
        out.contains("error[unknown_field] /tracks/0/clips/0"),
        "{out}"
    );
    assert!(out.contains("\n  next: "), "{out}");
    assert!(out.contains("skipped[lint]"), "{out}");
    assert!(
        out.trim_end().lines().last().unwrap().contains("1 error"),
        "{out}"
    );
}

#[test]
fn check_fix_rewrites_an_off_canvas_text_and_a_second_check_is_clean() {
    let p = Project::new();
    let off = DOC.replace(
        r##""id": "second", "type": "text", "at": 2, "dur": 2, "text": "Second clip",
       "font": "regular", "size": 64, "box": {"x": 90, "y": 800, "w": 900}"##,
        r##""id": "second", "type": "text", "at": 2, "dur": 2, "text": "Second clip",
       "font": "regular", "size": 64, "box": {"x": 900, "y": 800, "w": 400}"##,
    );
    assert_ne!(off, DOC);
    p.write("doc.ff.json", &off);
    let before = p.read("doc.ff.json");
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0);
    assert!(
        codes(&json(&o)).contains(&"off_canvas".to_string()),
        "{}",
        stdout(&o)
    );

    let o = p.run(&["check", "doc.ff.json", "--fix", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    assert_eq!(v["ok"], true);
    assert!(v["fixed"]["applied"].as_u64().unwrap() >= 1, "{v}");
    assert!(!codes(&v).contains(&"off_canvas".to_string()), "{v}");
    let after = p.read("doc.ff.json");
    assert_ne!(before, after);
    let text = String::from_utf8(after).unwrap();
    assert!(text.ends_with("}\n"), "trailing newline");
    assert!(text.contains("\n  \"format\""), "two-space indentation");
    assert!(text.contains("안녕하세요"), "non-ASCII text is kept as is");

    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0);
    assert!(
        json(&o)["diagnostics"].as_array().unwrap().is_empty(),
        "{}",
        stdout(&o)
    );
}

#[test]
fn check_fix_with_nothing_to_fix_changes_nothing() {
    let (p, _) = project_with_doc();
    let before = p.read("doc.ff.json");
    let o = p.run(&["check", "doc.ff.json", "--fix"]);
    assert_eq!(code(&o), 0);
    assert!(stdout(&o).contains("nothing to fix"), "{}", stdout(&o));
    assert_eq!(before, p.read("doc.ff.json"));
}

#[test]
fn check_safe_zone_reports_text_in_the_platform_margin() {
    let p = Project::new();
    let low = DOC.replace(
        r##""align": "center", "box": {"x": 90, "y": 800, "w": 900}"##,
        r##""align": "center", "box": {"x": 90, "y": 1800, "w": 900}"##,
    );
    assert_ne!(low, DOC);
    p.write("doc.ff.json", &low);
    let plain = p.run(&["check", "doc.ff.json", "--json"]);
    assert!(
        !codes(&json(&plain)).iter().any(|c| c.contains("safe_zone")),
        "{}",
        stdout(&plain)
    );
    let zoned = p.run(&["check", "doc.ff.json", "--safe-zone", "shorts", "--json"]);
    assert_eq!(code(&zoned), 0);
    assert!(
        codes(&json(&zoned)).iter().any(|c| c.contains("safe_zone")),
        "{}",
        stdout(&zoned)
    );
}

#[test]
fn check_accepts_a_job_file_and_detects_a_hash_mismatch() {
    let (p, _) = project_with_doc();
    p.write(
        "a.job.json",
        r##"{"format": "fastframes-job", "version": 1, "document": {"src": "doc.ff.json"}}"##,
    );
    let o = p.run(&["check", "a.job.json", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    assert_eq!(json(&o)["ok"], true);

    p.write(
        "b.job.json",
        &format!(
            r##"{{"format": "fastframes-job", "version": 1,
               "document": {{"src": "doc.ff.json", "sha256": "{}"}}}}"##,
            "0".repeat(64)
        ),
    );
    let o = p.run(&["check", "b.job.json", "--json"]);
    assert_eq!(code(&o), 2);
    assert!(
        codes(&json(&o)).contains(&"document_hash_mismatch".to_string()),
        "{}",
        stdout(&o)
    );
}

#[test]
fn a_job_file_with_the_right_hash_and_inputs_applies_them() {
    use sha2::{Digest, Sha256};
    let p = Project::new();
    let doc = DOC
        .replace(
            r##""assets":"##,
            r##""inputs": {"headline": {"type": "text", "default": "Hi"}},
      "assets":"##,
        )
        .replace("\"Second clip\"", "\"$headline\"");
    p.write("doc.ff.json", &doc);
    let sum: String = Sha256::digest(doc.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    p.write(
        "ok.job.json",
        &format!(
            r##"{{"format": "fastframes-job", "version": 1,
               "document": {{"src": "doc.ff.json", "sha256": "{sum}"}},
               "inputs": {{"headline": "From the job"}}}}"##
        ),
    );
    p.write("inputs.json", r##"{"headline": "From the command line"}"##);
    let o = p.run(&["inspect", "ok.job.json", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    // The command-line inputs win over the job's.
    let o = p.run(&["measure", "ok.job.json", "--node", "second", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let from_job = json(&o)["lines"][0]["text"].as_str().unwrap().to_string();
    assert_eq!(from_job, "From the job");
    let o = p.run(&[
        "measure",
        "ok.job.json",
        "--inputs",
        "inputs.json",
        "--node",
        "second",
        "--json",
    ]);
    assert_eq!(json(&o)["lines"][0]["text"], "From the command line");
}

#[test]
fn a_missing_document_is_an_environment_error() {
    let p = Project::new();
    let o = p.run(&["check", "nope.ff.json"]);
    assert_eq!(code(&o), 3);
    assert!(stderr(&o).contains("nope.ff.json"), "{}", stderr(&o));
    let o = p.run(&["check", "nope.ff.json", "--json"]);
    assert_eq!(code(&o), 3);
    let v = json(&o);
    assert_eq!(v["ok"], false);
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("nope.ff.json"));
}

#[test]
fn a_path_that_leaves_the_project_is_a_document_error() {
    for src in ["../x.png", "/etc/hosts.png", "a/../../x.png"] {
        let p = Project::new();
        let doc = DOC.replace(
            r##""tracks": ["##,
            &format!(
                r##""tracks": [{{"id": "pic", "clips": [{{"id": "pic1", "type": "image", "dur": 1, "src": "{src}"}}]}},"##
            ),
        );
        p.write("doc.ff.json", &doc);
        let o = p.run(&["check", "doc.ff.json", "--json"]);
        assert_eq!(code(&o), 2, "{src}: {}", stdout(&o));
        let v = json(&o);
        let d = v["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == "path_outside_project")
            .unwrap_or_else(|| panic!("path_outside_project for {src} in {v}"));
        assert_eq!(d["path"], "/tracks/0/clips/0/src");
        assert_eq!(d["category"], "structure");
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_that_escapes_the_project_is_refused() {
    let p = Project::new();
    let outside =
        std::env::temp_dir().join(format!("fastframes-cli-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("cues.json"), "[]").unwrap();
    std::os::unix::fs::symlink(&outside, p.path("link")).unwrap();
    let doc = DOC.replace(
        r##""tracks": ["##,
        r##""tracks": [{"id": "cap", "clips": [{"id": "caps", "type": "captions", "dur": 1,
            "font": "bold", "size": 40, "box": {"x": 0, "y": 0, "w": 500}, "cues": {"src": "link/cues.json"}}]},"##,
    );
    p.write("doc.ff.json", &doc);
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    let _ = std::fs::remove_dir_all(&outside);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    assert!(
        codes(&json(&o)).contains(&"cues_not_found".to_string()),
        "{}",
        stdout(&o)
    );
}

#[test]
fn a_missing_image_is_a_document_error_pointing_at_src() {
    let p = Project::new();
    let doc = DOC.replace(
        r##""tracks": ["##,
        r##""tracks": [{"id": "pic", "clips": [{"id": "pic1", "type": "image", "dur": 1, "src": "img/none.png"}]},"##,
    );
    p.write("doc.ff.json", &doc);
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2);
    let v = json(&o);
    let d = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "asset_not_found")
        .unwrap();
    assert_eq!(d["path"], "/tracks/0/clips/0/src");
    assert!(
        v["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["check"] == "lint"),
        "{v}"
    );
}

#[test]
fn an_image_that_is_not_an_image_is_a_document_error_in_check() {
    let p = Project::new();
    std::fs::create_dir_all(p.path("img")).unwrap();
    std::fs::write(p.path("img/bad.png"), b"not a picture at all").unwrap();
    let doc = DOC.replace(
        r##""tracks": ["##,
        r##""tracks": [{"id": "pic", "clips": [{"id": "pic1", "type": "image", "dur": 1, "src": "img/bad.png"}]},"##,
    );
    p.write("doc.ff.json", &doc);
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json(&o);
    let d = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "invalid_media")
        .unwrap_or_else(|| panic!("{v}"));
    assert_eq!(d["path"], "/tracks/0/clips/0/src");
    assert_eq!(d["target"]["id"], "pic1");
}

#[test]
fn a_usage_error_under_json_prints_one_json_document() {
    let (p, _) = project_with_doc();
    let o = p.run(&["check", "doc.ff.json", "--json", "--bogus"]);
    assert_eq!(code(&o), 2);
    let v = json(&o);
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["kind"], "usage");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("--bogus"),
        "{v}"
    );
    // Without --json clap's own text goes to stderr.
    let o = p.run(&["check", "doc.ff.json", "--bogus"]);
    assert_eq!(code(&o), 2);
    assert!(stdout(&o).is_empty());
    assert!(stderr(&o).contains("--bogus"));
    // --help is not an error.
    let o = p.run(&["check", "--help", "--json"]);
    assert_eq!(code(&o), 0);
}

#[test]
fn check_warns_about_an_odd_canvas_that_render_cannot_encode() {
    let p = Project::new();
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 321, "height": 180, "fps": 30},
            "tracks": [{"id": "t", "clips": [{"id": "r", "type": "rect", "dur": 1, "fill": "#ff0000"}]}]}"##,
    );
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stdout(&o));
    let v = json(&o);
    let d = &v["diagnostics"][0];
    assert_eq!(d["code"], "canvas_not_encodable", "{v}");
    assert_eq!(d["severity"], "warning");
    assert_eq!(d["path"], "/canvas");
}

// --- frame ------------------------------------------------------------------

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "a PNG file");
    let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    (w, h)
}

#[test]
fn frame_writes_a_canvas_sized_png_and_prints_the_visible_ids() {
    let (p, _) = project_with_doc();
    let o = p.run(&["frame", "doc.ff.json", "--at", "1", "-o", "f.png", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(png_size(&p.read("f.png")), (1080, 1920));
    let v = json(&o);
    assert_eq!(v["ok"], true);
    assert_eq!(v["frame"], 30);
    assert_eq!(v["time"], 1.0);
    let ids: Vec<&str> = v["visible"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&"back") && ids.contains(&"title") && ids.contains(&"badge"),
        "{ids:?}"
    );
    assert!(!ids.contains(&"second"), "{ids:?}");
}

#[test]
fn frame_by_index_matches_frame_by_time() {
    let (p, _) = project_with_doc();
    assert_eq!(
        code(&p.run(&["frame", "doc.ff.json", "--at", "1", "-o", "a.png"])),
        0
    );
    let o = p.run(&["frame", "doc.ff.json", "--frame", "30", "-o", "b.png"]);
    assert_eq!(code(&o), 0);
    assert_eq!(p.read("a.png"), p.read("b.png"));
    assert!(stdout(&o).contains("frame 30"), "{}", stdout(&o));
}

#[test]
fn frame_needs_exactly_one_of_at_and_frame_and_a_frame_in_range() {
    let (p, _) = project_with_doc();
    assert_eq!(code(&p.run(&["frame", "doc.ff.json", "-o", "f.png"])), 2);
    assert_eq!(
        code(&p.run(&[
            "frame",
            "doc.ff.json",
            "--at",
            "1",
            "--frame",
            "3",
            "-o",
            "f.png"
        ])),
        2
    );
    let o = p.run(&["frame", "doc.ff.json", "--frame", "9999", "-o", "f.png"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).contains("9999"), "{}", stderr(&o));
}

#[test]
fn an_unwritable_output_is_an_environment_error() {
    let (p, _) = project_with_doc();
    let o = p.run(&[
        "frame",
        "doc.ff.json",
        "--at",
        "1",
        "-o",
        "no-such-dir/f.png",
    ]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
}

#[test]
fn frame_refuses_a_document_with_errors() {
    let p = Project::new();
    p.write(
        "doc.ff.json",
        &DOC.replace(r##""fill": "#202a44""##, r##""fill": "blue-ish""##),
    );
    let o = p.run(&["frame", "doc.ff.json", "--at", "1", "-o", "f.png"]);
    assert_eq!(code(&o), 2);
    assert!(
        stderr(&o).contains("error[invalid_color]"),
        "{}",
        stderr(&o)
    );
    assert!(!p.path("f.png").exists());
}

// --- sheet ------------------------------------------------------------------

#[test]
fn sheet_has_the_documented_width_and_lists_its_cells() {
    let (p, _) = project_with_doc();
    let o = p.run(&["sheet", "doc.ff.json", "-o", "s.png", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let (w, h) = png_size(&p.read("s.png"));
    assert_eq!(w, 4 * 360 + 5 * 8);
    let cell_h = (360.0f64 * 1920.0 / 1080.0).round() as u32;
    let cells = json(&o)["cells"].as_array().unwrap().clone();
    assert!(cells.len() >= 3, "{cells:?}");
    let rows = (cells.len() as u32).div_ceil(4);
    assert_eq!(h, rows * cell_h + (rows + 1) * 8);
    for (i, c) in cells.iter().enumerate() {
        assert_eq!(c["cell"], i);
        assert!(
            c["frame"].is_u64() && c["time"].is_f64() && c["visible"].is_array(),
            "{c}"
        );
    }
    // Times are increasing and distinct.
    let frames: Vec<u64> = cells.iter().map(|c| c["frame"].as_u64().unwrap()).collect();
    assert!(frames.windows(2).all(|w| w[0] < w[1]), "{frames:?}");
}

#[test]
fn sheet_honours_at_columns_and_count() {
    let (p, _) = project_with_doc();
    let o = p.run(&[
        "sheet",
        "doc.ff.json",
        "-o",
        "s.png",
        "--at",
        "0.5,2.5",
        "--columns",
        "2",
        "--json",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(png_size(&p.read("s.png")).0, 2 * 360 + 3 * 8);
    let cells = json(&o)["cells"].as_array().unwrap().clone();
    assert_eq!(cells.len(), 2);
    assert_eq!(cells[1]["time"], 2.5);

    let o = p.run(&[
        "sheet",
        "doc.ff.json",
        "-o",
        "s.png",
        "--count",
        "2",
        "--json",
    ]);
    assert_eq!(json(&o)["cells"].as_array().unwrap().len(), 2);
}

// --- measure ----------------------------------------------------------------

#[test]
fn a_sheet_too_large_to_hold_is_a_usage_error() {
    let p = Project::new();
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 2, "height": 8000, "fps": 30},
            "tracks": [{"id": "t", "clips": [{"id": "r", "type": "rect", "dur": 1, "fill": "#ff0000"}]}]}"##,
    );
    let o = p.run(&["sheet", "doc.ff.json", "-o", "s.png", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json(&o);
    assert_eq!(v["error"]["kind"], "usage", "{v}");
    assert!(!p.path("s.png").exists());
    // Many cells in one column are refused the same way.
    let (p, _) = project_with_doc();
    let times: Vec<String> = (0..60).map(|i| format!("{:.1}", i as f64 * 0.1)).collect();
    let at = times.join(",");
    let o = p.run(&[
        "sheet",
        "doc.ff.json",
        "-o",
        "s.png",
        "--at",
        &at,
        "--columns",
        "1",
        "--json",
    ]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
}

#[test]
fn measure_node_matches_measure_text() {
    let (p, _) = project_with_doc();
    let n = p.run(&["measure", "doc.ff.json", "--node", "title", "--json"]);
    assert_eq!(code(&n), 0, "{}", stderr(&n));
    let t = p.run(&[
        "measure",
        "doc.ff.json",
        "--text",
        "안녕하세요 세계",
        "--font",
        "bold",
        "--size",
        "72",
        "--width",
        "900",
        "--json",
    ]);
    assert_eq!(code(&t), 0, "{}", stderr(&t));
    let (n, t) = (json(&n), json(&t));
    assert_eq!(n["ok"], true);
    assert!(n["width"].as_f64().unwrap() > 100.0, "{n}");
    assert_eq!(n["width"], t["width"]);
    assert_eq!(n["height"], t["height"]);
    assert_eq!(n["lines"], t["lines"]);
    assert_eq!(n["lines"][0]["text"], "안녕하세요 세계");
}

#[test]
fn measure_wraps_to_the_width_and_char_breaks_differ() {
    let (p, _) = project_with_doc();
    let m = |extra: &[&str]| {
        let mut a = vec![
            "measure",
            "doc.ff.json",
            "--text",
            "aaaa bbbb cccc dddd",
            "--font",
            "regular",
            "--size",
            "40",
            "--json",
        ];
        a.extend_from_slice(extra);
        json(&p.run(&a))
    };
    let wide = m(&[]);
    assert_eq!(wide["lines"].as_array().unwrap().len(), 1);
    let narrow = m(&["--width", "200"]);
    assert!(narrow["lines"].as_array().unwrap().len() > 1, "{narrow}");
    assert!(narrow["width"].as_f64().unwrap() <= 200.0);
    let chars = m(&["--width", "200", "--break", "char"]);
    assert!(chars["lines"].as_array().unwrap().len() >= narrow["lines"].as_array().unwrap().len());
}

#[test]
fn measure_text_can_turn_ligatures_off() {
    let (p, _) = project_with_doc();
    let width = |extra: &[&str]| {
        let mut a = vec![
            "measure",
            "doc.ff.json",
            "--text",
            "a->b",
            "--font",
            "regular",
            "--size",
            "40",
            "--json",
        ];
        a.extend_from_slice(extra);
        json(&p.run(&a))["width"].as_f64().unwrap()
    };
    // Pretendard joins "->" into an arrow glyph.
    let (joined, apart) = (width(&[]), width(&["--no-ligatures"]));
    assert!((joined - apart).abs() > 0.5, "{joined} vs {apart}");
}

#[test]
fn measure_rejects_an_undeclared_font_and_missing_arguments() {
    let (p, _) = project_with_doc();
    let o = p.run(&[
        "measure",
        "doc.ff.json",
        "--text",
        "hi",
        "--font",
        "nope",
        "--size",
        "40",
    ]);
    assert_eq!(code(&o), 2);
    assert!(
        stderr(&o).contains("nope") && stderr(&o).contains("bold"),
        "{}",
        stderr(&o)
    );
    assert_eq!(code(&p.run(&["measure", "doc.ff.json", "--text", "hi"])), 2);
    assert_eq!(code(&p.run(&["measure", "doc.ff.json"])), 2);
    let o = p.run(&["measure", "doc.ff.json", "--node", "missing"]);
    assert_eq!(code(&o), 2);
}

/// A document with a two-span text node and an emoji text node.
fn rich_doc(p: &Project, emoji: bool) {
    let emoji_font =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../text/tests/fonts/FFTestEmoji-COLRv1.ttf");
    let (font, clip) = if emoji && emoji_font.exists() {
        std::fs::copy(&emoji_font, p.path("fonts/emoji.ttf")).unwrap();
        (
            r#", "emoji": {"src": "fonts/emoji.ttf"}"#,
            r#"]}, {"id": "emoji", "clips": [{"id": "smile", "type": "text", "dur": 2,
                 "text": "Hi \u{1F600}", "font": ["regular", "emoji"], "size": 64,
                 "box": {"x": 90, "y": 400, "w": 900}}"#,
        )
    } else {
        ("", "")
    };
    let doc = format!(
        r##"{{
  "format": "fastframes", "version": 1,
  "canvas": {{"width": 1080, "height": 1920, "fps": 30, "background": "#101820"}},
  "assets": {{"fonts": {{"bold": {{"src": "fonts/Pretendard-Bold.otf"}},
                       "regular": {{"src": "fonts/Pretendard-Regular.otf"}}{font}}}}},
  "tracks": [{{"id": "text", "clips": [
    {{"id": "rich", "type": "text", "dur": 2, "font": "regular", "size": 64,
     "box": {{"x": 90, "y": 800, "w": 900}},
     "spans": [{{"text": "Big ", "font": "bold", "size": "2x"}},
               {{"text": "sale today", "underline": true}}]}}{clip}]}}]
}}"##
    );
    p.write("rich.ff.json", &doc.replace("\\u{1F600}", "\u{1F600}"));
}

#[test]
fn measure_node_lays_out_spans_and_reports_line_text() {
    let p = Project::new();
    rich_doc(&p, false);
    let o = p.run(&["measure", "rich.ff.json", "--node", "rich", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    assert_eq!(v["lines"][0]["text"], "Big sale today", "{v}");
    // The 2x span makes the line taller than a 64 px line alone.
    let plain = json(&p.run(&[
        "measure",
        "rich.ff.json",
        "--text",
        "Big sale today",
        "--font",
        "regular",
        "--size",
        "64",
        "--json",
    ]));
    assert!(
        v["height"].as_f64().unwrap() > plain["height"].as_f64().unwrap() * 1.5,
        "{v} vs {plain}"
    );
}

#[test]
fn inspect_reports_spans_decorations_and_color_glyphs() {
    let p = Project::new();
    rich_doc(&p, true);
    let features = |args: &[&str]| -> Vec<String> {
        let o = p.run(args);
        assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
        json(&o)["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap().to_string())
            .collect()
    };
    let f = features(&["inspect", "rich.ff.json", "--json"]);
    assert!(
        f.contains(&"spans".to_string()) && f.contains(&"text_decoration".to_string()),
        "{f:?}"
    );
    let mut sorted = f.clone();
    sorted.sort();
    assert_eq!(f, sorted);
    if p.path("fonts/emoji.ttf").exists() {
        assert!(f.contains(&"color_glyphs".to_string()), "{f:?}");
        let f = features(&["inspect", "rich.ff.json", "--layout", "--json"]);
        assert!(f.contains(&"color_glyphs".to_string()), "{f:?}");
        let human = stdout(&p.run(&["inspect", "rich.ff.json"]));
        assert!(human.contains("color_glyphs"), "{human}");
    } else {
        support::skip(
            "the color glyph part",
            "the test emoji fonts are not generated",
            "FASTFRAMES_REQUIRE_ALL",
        );
    }
}

#[test]
fn inspect_reports_bidi_for_right_to_left_text() {
    let p = Project::new();
    let doc = |clip: &str| {
        format!(
            r##"{{"format": "fastframes", "version": 1,
              "canvas": {{"width": 1080, "height": 1920, "fps": 30, "background": "#101820"}},
              "assets": {{"fonts": {{"regular": {{"src": "fonts/Pretendard-Regular.otf"}}}}}},
              "tracks": [{{"id": "text", "clips": [{clip}]}}]}}"##
        )
    };
    let features = |name: &str, clip: &str| -> Vec<String> {
        p.write(name, &doc(clip));
        let o = p.run(&["inspect", name, "--json"]);
        assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
        json(&o)["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap().to_string())
            .collect()
    };
    let text = |extra: &str| {
        format!(
            r#"{{"id": "t", "type": "text", "dur": 1, "font": "regular", "size": 64,
                "box": {{"x": 90, "y": 800, "w": 900}}{extra}}}"#
        )
    };
    let bidi = "bidi".to_string();
    assert!(features("hebrew.ff.json", &text(r#", "text": "Hi \u05d0\u05d1""#)).contains(&bidi));
    assert!(features(
        "rtl.ff.json",
        &text(r#", "text": "Hi", "direction": "rtl""#)
    )
    .contains(&bidi));
    assert!(!features("plain.ff.json", &text(r#", "text": "Hi""#)).contains(&bidi));
    let captions = r#"{"id": "c", "type": "captions", "dur": 1, "font": "regular", "size": 64,
        "box": {"x": 90, "y": 800, "w": 900},
        "cues": [{"text": "\u0645\u0631\u062d\u0628\u0627", "start": 0, "end": 1}]}"#;
    assert!(features("captions.ff.json", captions).contains(&bidi));
}

// --- inspect ----------------------------------------------------------------

#[test]
fn inspect_reports_duration_and_every_node() {
    let (p, _) = project_with_doc();
    let o = p.run(&["inspect", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    assert_eq!(v["ok"], true);
    assert_eq!(v["duration"], 6.0);
    assert_eq!(v["frames"], 180);
    assert_eq!(v["canvas"]["width"], 1080);
    assert_eq!(v["canvas"]["fps"], 30);
    let nodes = v["nodes"].as_array().unwrap();
    let ids: Vec<&str> = nodes.iter().map(|n| n["id"].as_str().unwrap()).collect();
    for id in ["back", "title", "second", "third", "badge"] {
        assert!(ids.contains(&id), "{id} in {ids:?}");
    }
    let second = nodes.iter().find(|n| n["id"] == "second").unwrap();
    assert_eq!(second["type"], "text");
    assert_eq!(second["track"], "text");
    assert_eq!(second["start"], 2.0);
    assert_eq!(second["end"], 4.0);
    assert!(v["fonts"].as_object().unwrap().contains_key("bold"));
    let features: Vec<&str> = v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(
        features.contains(&"animation") && features.contains(&"text") && features.contains(&"rect"),
        "{features:?}"
    );
    assert!(v.get("layout").is_none());
}

#[test]
fn inspect_layout_adds_boxes_at_a_time() {
    let (p, _) = project_with_doc();
    let o = p.run(&["inspect", "doc.ff.json", "--layout", "--at", "1", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    let layout = v["layout"].as_array().unwrap();
    let title = layout.iter().find(|b| b["id"] == "title").unwrap();
    assert_eq!(title["visible"], true);
    assert_eq!(title["bounds"].as_array().unwrap().len(), 4);
    assert!(layout.iter().all(|b| b["id"] != "second"));
    assert_eq!(v["layout_at"], 1.0);
}

#[test]
fn inspect_human_output_is_readable() {
    let (p, _) = project_with_doc();
    let o = p.run(&["inspect", "doc.ff.json"]);
    assert_eq!(code(&o), 0);
    let out = stdout(&o);
    assert!(
        out.contains("1080x1920") && out.contains("title") && out.contains("6.00s"),
        "{out}"
    );
}

// --- edit -------------------------------------------------------------------

const SET_SIZE: &str = r##"{"op": "set", "id": "second", "path": "size", "value": 80}"##;

#[test]
fn edit_plan_leaves_the_file_alone_and_edit_changes_it() {
    let (p, _) = project_with_doc();
    let before = p.read("doc.ff.json");
    let o = p.run(&["edit", "doc.ff.json", "--cmd", SET_SIZE, "--plan", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    let v = json(&o);
    assert_eq!(v["ok"], true);
    assert_eq!(v["plan"], true);
    assert!(!v["changed"].as_array().unwrap().is_empty(), "{v}");
    assert!(v["new_codes"].is_array() && v["resolved_codes"].is_array());
    assert_eq!(before, p.read("doc.ff.json"));

    let o = p.run(&["edit", "doc.ff.json", "--cmd", SET_SIZE, "--json"]);
    assert_eq!(code(&o), 0);
    assert_eq!(json(&o)["plan"], false);
    let after = p.read("doc.ff.json");
    assert_ne!(before, after);
    let doc: Value = serde_json::from_slice(&after).unwrap();
    assert_eq!(doc["tracks"][1]["clips"][1]["size"], 80);
    assert!(String::from_utf8(after).unwrap().ends_with("}\n"));
}

#[test]
fn edit_from_a_commands_file() {
    let (p, _) = project_with_doc();
    p.write(
        "cmds.json",
        r##"[{"op": "set", "id": "second", "path": "size", "value": 70},
            {"op": "set", "id": "third", "path": "size", "value": 71}]"##,
    );
    let o = p.run(&["edit", "doc.ff.json", "--cmds", "cmds.json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let doc: Value = serde_json::from_slice(&p.read("doc.ff.json")).unwrap();
    assert_eq!(doc["tracks"][1]["clips"][1]["size"], 70);
    assert_eq!(doc["tracks"][1]["clips"][2]["size"], 71);
}

#[test]
fn a_rejected_edit_prints_the_report_and_changes_nothing() {
    let (p, _) = project_with_doc();
    let before = p.read("doc.ff.json");
    let o = p.run(&[
        "edit",
        "doc.ff.json",
        "--cmd",
        r##"{"op": "remove_node", "id": "ghost"}"##,
        "--json",
    ]);
    assert_eq!(code(&o), 2);
    let v = json(&o);
    assert_eq!(v["ok"], false);
    assert!(!v["diagnostics"].as_array().unwrap().is_empty());
    assert_eq!(before, p.read("doc.ff.json"));
    // Invalid JSON on the command line is a usage error.
    assert_eq!(
        code(&p.run(&["edit", "doc.ff.json", "--cmd", "{not json"])),
        2
    );
}

// --- schema -----------------------------------------------------------------

#[test]
fn schema_prints_valid_json_for_every_kind() {
    let p = Project::new();
    let o = p.run(&["schema", "document"]);
    assert_eq!(code(&o), 0);
    let v = json(&o);
    assert!(stdout(&o).contains("\"tracks\""));
    assert!(v["properties"]["tracks"].is_object());
    for kind in ["component", "job", "edit"] {
        let o = p.run(&["schema", kind]);
        assert_eq!(code(&o), 0, "{kind}");
        json(&o);
    }
    // The default is the document schema; --json wraps it.
    assert_eq!(json(&p.run(&["schema"])), v);
    let wrapped = json(&p.run(&["schema", "document", "--json"]));
    assert_eq!(wrapped["ok"], true);
    assert_eq!(wrapped["schema"], v);
    assert_eq!(code(&p.run(&["schema", "nonsense"])), 2);
}

// --- hash -------------------------------------------------------------------

#[test]
fn hash_is_deterministic_and_the_cache_does_not_change_it() {
    let (p, _) = project_with_doc();
    let a = p.run(&["hash", "doc.ff.json", "--frames", "0..24"]);
    assert_eq!(code(&a), 0, "{}", stderr(&a));
    let b = p.run(&["hash", "doc.ff.json", "--frames", "0..24"]);
    let c = p.run(&["hash", "doc.ff.json", "--frames", "0..24", "--no-cache"]);
    assert_eq!(stdout(&a), stdout(&b));
    assert_eq!(stdout(&a), stdout(&c));
    assert_eq!(stdout(&a).lines().count(), 24);
    let first = stdout(&a).lines().next().unwrap().to_string();
    let (n, h) = first.split_once(' ').unwrap();
    assert_eq!(n, "0");
    assert_eq!(h.len(), 64);
    assert!(h
        .bytes()
        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
    // The fade-in makes early frames differ; a static stretch repeats.
    let hashes: Vec<String> = stdout(&a)
        .lines()
        .map(|l| l.split_once(' ').unwrap().1.to_string())
        .collect();
    assert_ne!(hashes[0], hashes[10]);
    assert_eq!(hashes[20], hashes[23]);
}

#[test]
fn hash_ranges_and_json() {
    let (p, _) = project_with_doc();
    let o = p.run(&["hash", "doc.ff.json", "--frames", "5..8", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    let frames = v["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["frame"], 5);
    assert_eq!(frames[0]["sha256"].as_str().unwrap().len(), 64);
    // The whole document by default.
    p.write(
        "tiny.ff.json",
        r##"{"format": "fastframes", "version": 1, "canvas": {"width": 16, "height": 16, "fps": 10},
            "tracks": [{"id": "t", "clips": [{"id": "r", "type": "rect", "dur": 1.2, "fill": "#ff0000"}]}]}"##,
    );
    let all = p.run(&["hash", "tiny.ff.json"]);
    assert_eq!(stdout(&all).lines().count(), 12);
    assert_eq!(
        code(&p.run(&["hash", "doc.ff.json", "--frames", "10..5"])),
        2
    );
    assert_eq!(
        code(&p.run(&["hash", "doc.ff.json", "--frames", "0..9999"])),
        2
    );
    assert_eq!(code(&p.run(&["hash", "doc.ff.json", "--frames", "x"])), 2);
}

// --- images and video --------------------------------------------------------

fn write_png(path: &Path, w: u32, h: u32, rgba: [u8; 4]) {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
    img.save(path).unwrap();
}

#[test]
fn an_image_is_drawn_and_a_corrupt_image_is_a_document_error() {
    let p = Project::new();
    write_png(&p.path("red.png"), 16, 16, [255, 0, 0, 255]);
    let doc = r##"{"format": "fastframes", "version": 1,
        "canvas": {"width": 64, "height": 64, "fps": 10},
        "tracks": [{"id": "t", "clips": [{"id": "pic", "type": "image", "dur": 1, "src": "red.png", "fit": "fill"}]}]}"##;
    p.write("doc.ff.json", doc);
    let o = p.run(&["frame", "doc.ff.json", "--at", "0", "-o", "f.png"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let img = image::open(p.path("f.png")).unwrap().to_rgba8();
    assert_eq!(img.get_pixel(32, 32).0, [255, 0, 0, 255]);

    p.write("bad.png", "this is not a png");
    p.write("doc2.ff.json", &doc.replace("red.png", "bad.png"));
    let o = p.run(&["frame", "doc2.ff.json", "--at", "0", "-o", "g.png"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).contains("invalid_media"), "{}", stderr(&o));
    assert!(stderr(&o).contains("bad.png"), "{}", stderr(&o));
    assert!(!p.path("g.png").exists());
}

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok()
}

#[test]
fn video_frames_are_decoded_for_frame_sheet_and_hash() {
    if !have_ffmpeg() {
        support::skip(
            "video_frames_are_decoded_for_frame_sheet_and_hash",
            "ffmpeg/ffprobe are not installed",
            "FASTFRAMES_REQUIRE_FFMPEG",
        );
        return;
    }
    let p = Project::new();
    let made = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x64:rate=10:duration=2",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(p.path("clip.mp4"))
        .status()
        .unwrap();
    assert!(made.success());
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 64, "height": 64, "fps": 10},
            "tracks": [{"id": "t", "clips": [{"id": "vid", "type": "video", "src": "clip.mp4", "fit": "fill"}]}]}"##,
    );
    let o = p.run(&["inspect", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    assert!((json(&o)["duration"].as_f64().unwrap() - 2.0).abs() < 0.2);
    assert_eq!(json(&o)["media"][0]["src"], "clip.mp4");

    let o = p.run(&["frame", "doc.ff.json", "--at", "0.5", "-o", "f.png"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let img = image::open(p.path("f.png")).unwrap().to_rgba8();
    assert!(
        img.pixels().any(|px| px.0 != img.get_pixel(0, 0).0),
        "the test pattern has detail"
    );

    let o = p.run(&["sheet", "doc.ff.json", "-o", "s.png", "--at", "0,0.5,1"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let a = p.run(&["hash", "doc.ff.json", "--frames", "0..15"]);
    let b = p.run(&["hash", "doc.ff.json", "--frames", "0..15", "--no-cache"]);
    assert_eq!(code(&a), 0, "{}", stderr(&a));
    assert_eq!(stdout(&a), stdout(&b));
    let hashes: Vec<String> = stdout(&a).lines().map(|l| l.to_string()).collect();
    assert_ne!(hashes[0][2..], hashes[5][2..], "the picture moves");
}

#[test]
fn a_video_without_ffmpeg_is_an_environment_error() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    let made = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=32x32:rate=10:duration=1",
        ])
        .arg(p.path("clip.mp4"))
        .status()
        .unwrap();
    assert!(made.success());
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 32, "height": 32, "fps": 10},
            "tracks": [{"id": "t", "clips": [{"id": "vid", "type": "video", "src": "clip.mp4", "dur": 1}]}]}"##,
    );
    let o = Command::new(env!("CARGO_BIN_EXE_fastframes"))
        .args(["frame", "doc.ff.json", "--at", "0", "-o", "f.png"])
        .current_dir(&p.dir)
        .env("PATH", "")
        .output()
        .unwrap();
    assert_eq!(code(&o), 3);
    assert!(
        stderr(&o).contains("ffmpeg") && stderr(&o).contains("install"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn a_video_without_dur_and_without_ffprobe_hints_at_the_cause() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("clip.mp4", "not really a video");
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 32, "height": 32, "fps": 10},
            "tracks": [{"id": "t", "clips": [{"id": "vid", "type": "video", "src": "clip.mp4"}]}]}"##,
    );
    let o = Command::new(env!("CARGO_BIN_EXE_fastframes"))
        .args(["check", "doc.ff.json", "--json"])
        .current_dir(&p.dir)
        .env("PATH", "")
        .output()
        .unwrap();
    assert_eq!(code(&o), 2);
    let v = json(&o);
    let d = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "missing_duration")
        .unwrap();
    assert!(d["next"].to_string().contains("ffprobe"), "{d}");
}

// --- usage -------------------------------------------------------------------

#[test]
fn unknown_flags_and_commands_are_usage_errors() {
    let p = Project::new();
    assert_eq!(code(&p.run(&["check", "--bogus"])), 2);
    assert_eq!(code(&p.run(&["bogus"])), 2);
    assert_eq!(code(&p.run(&["--help"])), 0);
}

// --- review fixes ----------------------------------------------------------------

fn sha_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn pinned_job(p: &Project) {
    let sum = sha_of(&p.read("doc.ff.json"));
    p.write(
        "pin.job.json",
        &format!(
            r##"{{"format": "fastframes-job", "version": 1,
               "document": {{"src": "doc.ff.json", "sha256": "{sum}"}}}}"##
        ),
    );
}

#[test]
fn edit_through_a_pinned_job_refreshes_the_pin() {
    let (p, _) = project_with_doc();
    pinned_job(&p);
    assert_eq!(code(&p.run(&["check", "pin.job.json"])), 0);
    let o = p.run(&[
        "edit",
        "pin.job.json",
        "--cmd",
        SET_SIZE,
        "--plan",
        "--json",
    ]);
    assert_eq!(json(&o)["job_sha256_updated"], false);
    let o = p.run(&["edit", "pin.job.json", "--cmd", SET_SIZE, "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    assert_eq!(json(&o)["job_sha256_updated"], true);
    let job: Value = serde_json::from_slice(&p.read("pin.job.json")).unwrap();
    assert_eq!(job["document"]["sha256"], sha_of(&p.read("doc.ff.json")));
    let keys: Vec<&String> = job.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["format", "version", "document"]);
    let o = p.run(&["check", "pin.job.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stdout(&o));
    let human = p.run(&[
        "edit",
        "pin.job.json",
        "--cmd",
        r##"{"op": "set", "id": "second", "path": "size", "value": 81}"##,
    ]);
    assert!(stdout(&human).contains("sha256"), "{}", stdout(&human));
}

#[test]
fn check_fix_through_a_pinned_job_refreshes_the_pin() {
    let p = Project::new();
    let off = DOC.replace(
        r##""id": "second", "type": "text", "at": 2, "dur": 2, "text": "Second clip",
       "font": "regular", "size": 64, "box": {"x": 90, "y": 800, "w": 900}"##,
        r##""id": "second", "type": "text", "at": 2, "dur": 2, "text": "Second clip",
       "font": "regular", "size": 64, "box": {"x": 900, "y": 800, "w": 400}"##,
    );
    p.write("doc.ff.json", &off);
    pinned_job(&p);
    let o = p.run(&["check", "pin.job.json", "--fix", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    assert_eq!(json(&o)["job_sha256_updated"], true);
    let job: Value = serde_json::from_slice(&p.read("pin.job.json")).unwrap();
    assert_eq!(job["document"]["sha256"], sha_of(&p.read("doc.ff.json")));
    assert_eq!(code(&p.run(&["check", "pin.job.json"])), 0);
}

#[test]
fn a_job_without_a_pin_is_left_alone() {
    let (p, _) = project_with_doc();
    p.write(
        "a.job.json",
        r##"{"format": "fastframes-job", "version": 1, "document": {"src": "doc.ff.json"}}"##,
    );
    let before = p.read("a.job.json");
    let o = p.run(&["edit", "a.job.json", "--cmd", SET_SIZE, "--json"]);
    assert_eq!(json(&o)["job_sha256_updated"], false);
    assert_eq!(before, p.read("a.job.json"));
}

#[cfg(unix)]
#[test]
fn symlinked_image_and_font_sources_are_refused() {
    let p = Project::new();
    let outside =
        std::env::temp_dir().join(format!("fastframes-cli-outside2-{}", std::process::id()));
    std::fs::create_dir_all(&outside).unwrap();
    write_png(&outside.join("secret.png"), 4, 4, [1, 2, 3, 255]);
    std::os::unix::fs::symlink(outside.join("secret.png"), p.path("pic.png")).unwrap();
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/short-9x16/fonts");
    std::fs::copy(fonts.join("Pretendard-Bold.otf"), outside.join("Out.otf")).unwrap();
    std::os::unix::fs::symlink(outside.join("Out.otf"), p.path("fonts/Link.otf")).unwrap();
    let doc = r##"{"format": "fastframes", "version": 1,
        "canvas": {"width": 64, "height": 64, "fps": 10},
        "assets": {"fonts": {"f": {"src": "fonts/Link.otf"}}},
        "tracks": [{"id": "t", "clips": [{"id": "pic", "type": "image", "dur": 1, "src": "pic.png"}]}]}"##;
    p.write("doc.ff.json", doc);
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    let frame = p.run(&["frame", "doc.ff.json", "--at", "0", "-o", "f.png"]);
    let measure = p.run(&[
        "measure",
        "doc.ff.json",
        "--text",
        "x",
        "--font",
        "f",
        "--size",
        "20",
    ]);
    let _ = std::fs::remove_dir_all(&outside);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json(&o);
    let hits: Vec<&Value> = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "path_outside_project")
        .collect();
    let paths: Vec<&str> = hits.iter().map(|d| d["path"].as_str().unwrap()).collect();
    assert!(paths.contains(&"/tracks/0/clips/0/src"), "{paths:?}");
    assert!(paths.contains(&"/assets/fonts/f/src"), "{paths:?}");
    assert_eq!(code(&frame), 2);
    assert!(!p.path("f.png").exists());
    assert_eq!(code(&measure), 2, "{}", stderr(&measure));
}

#[test]
fn measure_with_a_missing_font_file_is_a_document_error() {
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    std::fs::remove_file(p.path("fonts/Pretendard-Bold.otf")).unwrap();
    let o = p.run(&["measure", "doc.ff.json", "--node", "second", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json(&o);
    let d = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "asset_not_found")
        .unwrap();
    assert_eq!(d["path"], "/assets/fonts/bold/src");
}

#[test]
fn an_external_node_is_a_check_error() {
    let p = Project::new();
    let doc = DOC.replace(
        r##""tracks": ["##,
        r##""tracks": [{"id": "ext", "clips": [{"id": "x1", "type": "external", "provider": "demo", "dur": 1}]},"##,
    );
    p.write("doc.ff.json", &doc);
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json(&o);
    let d = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "unsupported_node")
        .unwrap();
    assert_eq!(d["path"], "/tracks/0/clips/0");
    assert_eq!(d["target"]["id"], "x1");
    assert!(d["message"].as_str().unwrap().contains("not supported"));
    assert!(!d["next"].as_array().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn writes_follow_symlinks_keep_modes_and_leave_no_temp_files() {
    use std::os::unix::fs::PermissionsExt;
    let (p, _) = project_with_doc();
    std::fs::rename(p.path("doc.ff.json"), p.path("real.ff.json")).unwrap();
    std::os::unix::fs::symlink("real.ff.json", p.path("doc.ff.json")).unwrap();
    std::fs::set_permissions(
        p.path("real.ff.json"),
        std::fs::Permissions::from_mode(0o640),
    )
    .unwrap();
    let o = p.run(&["edit", "doc.ff.json", "--cmd", SET_SIZE]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(std::fs::symlink_metadata(p.path("doc.ff.json"))
        .unwrap()
        .file_type()
        .is_symlink());
    let doc: Value = serde_json::from_slice(&p.read("real.ff.json")).unwrap();
    assert_eq!(doc["tracks"][1]["clips"][1]["size"], 80);
    let mode = std::fs::metadata(p.path("real.ff.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o640);
    assert_eq!(
        code(&p.run(&["frame", "doc.ff.json", "--at", "1", "-o", "f.png"])),
        0
    );
    let leftovers: Vec<String> = std::fs::read_dir(&p.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn numeric_flags_are_validated() {
    let (p, _) = project_with_doc();
    let base = ["measure", "doc.ff.json", "--text", "hi", "--font", "bold"];
    for extra in [
        vec!["--size", "0"],
        vec!["--size", "-5"],
        vec!["--size", "NaN"],
        vec!["--size", "inf"],
        vec!["--size", "20", "--width", "0"],
        vec!["--size", "20", "--line-height", "0"],
    ] {
        let mut a = base.to_vec();
        a.extend(&extra);
        let o = p.run(&a);
        assert_eq!(code(&o), 2, "{extra:?}: {}", stdout(&o));
    }
    let at = (0..1001)
        .map(|i| format!("{}", i as f64 / 1000.0))
        .collect::<Vec<_>>()
        .join(",");
    let o = p.run(&["sheet", "doc.ff.json", "-o", "s.png", "--at", &at]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).contains("1000"), "{}", stderr(&o));
}

#[test]
fn a_scene_without_frames_is_a_clear_error() {
    let p = Project::new();
    p.write(
        "empty.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 16, "height": 16, "fps": 10}, "tracks": []}"##,
    );
    for args in [
        vec!["frame", "empty.ff.json", "--at", "0", "-o", "f.png"],
        vec!["sheet", "empty.ff.json", "-o", "s.png"],
        vec!["hash", "empty.ff.json"],
    ] {
        let o = p.run(&args);
        assert_eq!(code(&o), 2, "{args:?}: {}", stdout(&o));
        assert!(stderr(&o).contains("no frames"), "{args:?}: {}", stderr(&o));
    }
}

#[test]
fn inspect_reports_effects_blend_and_backdrop() {
    let p = Project::new();
    p.write(
        "fx.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [{"id": "t", "clips": [
                {"type": "rect", "id": "a", "dur": 1, "fill": "#fff",
                 "effects": [{"type": "blur", "radius": 4}]},
                {"type": "group", "id": "g", "at": 1, "dur": 1, "children": [
                    {"type": "ellipse", "id": "b", "dur": 1, "fill": "#fff", "blend": "screen",
                     "backdrop": {"blur": 8}}
                ]}
            ]}]}"##,
    );
    let o = p.run(&["inspect", "fx.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    let features: Vec<&str> = v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    for f in ["effects", "blend", "backdrop"] {
        assert!(features.contains(&f), "{f} in {features:?}");
    }
}

// --- SVG images -------------------------------------------------------------

/// A project with the render crate's SVG fixtures under `img/` and a
/// document showing `img/<svg>` as an image.
fn svg_project(svg: &str) -> Project {
    let p = Project::new();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../render/tests/fixtures/svg");
    std::fs::create_dir_all(p.path("img")).unwrap();
    for f in std::fs::read_dir(&fixtures).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), p.path("img").join(f.file_name())).unwrap();
    }
    let doc = DOC.replace(
        r##""tracks": ["##,
        &format!(
            r##""tracks": [{{"id": "pic", "clips": [{{"id": "logo", "type": "image", "dur": 6, "src": "img/{svg}", "fit": "contain", "box": {{"x": 140, "y": 300, "w": 800, "h": 400}}, "animate": [{{"prop": "transform.scale", "from": 1, "to": 2, "dur": 1}}]}}]}},"##
        ),
    );
    p.write("doc.ff.json", &doc);
    p
}

fn svg_check(svg: &str) -> (i32, Value) {
    let p = svg_project(svg);
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    (code(&o), json(&o))
}

fn diag<'a>(v: &'a Value, code: &str) -> &'a Value {
    v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == code)
        .unwrap_or_else(|| panic!("no {code} in {v}"))
}

#[test]
fn check_warns_about_svg_content_that_is_not_drawn() {
    for (svg, code_) in [
        ("script.svg", "svg_script_ignored"),
        ("animated.svg", "svg_animation_ignored"),
        ("external.svg", "svg_external_reference_ignored"),
        ("text.svg", "svg_text_unsupported"),
    ] {
        let (c, v) = svg_check(svg);
        assert_eq!(c, 0, "{svg}: {v}");
        let d = diag(&v, code_);
        assert_eq!(d["severity"], "warning", "{d}");
        assert_eq!(d["path"], "/tracks/0/clips/0/src");
        assert_eq!(d["target"]["id"], "logo");
        assert!(!d["next"].as_array().unwrap().is_empty());
    }
    let (_, v) = svg_check("external.svg");
    let m = diag(&v, "svg_external_reference_ignored")["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        m.contains("https://example.com/x.png") && m.contains("other.svg"),
        "{m}"
    );
    diag(&v, "svg_image_ignored");
    // A clean SVG has no SVG findings.
    let (c, v) = svg_check("logo.svg");
    assert_eq!(c, 0, "{v}");
    assert!(!codes(&v).iter().any(|c| c.starts_with("svg_")), "{v}");
}

#[test]
fn check_refuses_a_broken_svg() {
    let (c, v) = svg_check("broken.svg");
    assert_eq!(c, 2, "{v}");
    let d = diag(&v, "svg_invalid");
    assert_eq!(d["severity"], "error");
    assert_eq!(d["target"]["id"], "logo");
}

#[test]
fn svgz_is_not_an_svg_image() {
    let p = svg_project("logo.svgz");
    std::fs::write(p.path("img/logo.svgz"), b"\x1f\x8b\x08\x00garbage").unwrap();
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2);
    diag(&json(&o), "invalid_media");
}

#[test]
fn svg_images_render_hash_and_inspect() {
    let p = svg_project("logo.svg");
    let o = p.run(&["frame", "doc.ff.json", "--frame", "0", "-o", "f.png"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(!p.read("f.png").is_empty());
    let a = p.run(&["hash", "doc.ff.json", "--frames", "0..12"]);
    assert_eq!(code(&a), 0, "{}", stderr(&a));
    let b = p.run(&["hash", "doc.ff.json", "--frames", "0..12", "--no-cache"]);
    assert_eq!(stdout(&a), stdout(&b));
    let o = p.run(&["inspect", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    assert!(
        v["features"].as_array().unwrap().iter().any(|f| f == "svg"),
        "{v}"
    );
    if !have_ffmpeg() {
        support::skip(
            "the svg render",
            "ffmpeg/ffprobe are not installed",
            "FASTFRAMES_REQUIRE_FFMPEG",
        );
        return;
    }
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--range", "0..15"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(p.path("out.mp4").exists());
}

#[test]
fn a_gzip_file_named_svg_is_svg_invalid() {
    let p = svg_project("packed.svg");
    std::fs::write(
        p.path("img/packed.svg"),
        b"\x1f\x8b\x08\x00\x00\x00\x00\x00",
    )
    .unwrap();
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2);
    let v = json(&o);
    let d = diag(&v, "svg_invalid");
    let m = d["message"].as_str().unwrap();
    assert!(
        m.contains("gzip-compressed SVG (.svgz) is not supported"),
        "{m}"
    );
    assert!(!m.contains("feature"), "{m}");
    let next = d["next"][0].as_str().unwrap();
    assert!(next.contains("plain SVG"), "{next}");
}

#[test]
fn css_references_in_an_svg_are_warned_about() {
    let p = svg_project("css.svg");
    p.write(
        "img/css.svg",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
            <style>@import "theme.css";</style>
            <rect width="10" height="10" fill="url(other.svg#x)"/></svg>"##,
    );
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stdout(&o));
    let v = json(&o);
    let m = diag(&v, "svg_external_reference_ignored")["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(m.contains("theme.css") && m.contains("other.svg#x"), "{m}");
}

#[test]
fn an_image_inside_a_mask_is_scanned_for_escapes() {
    let p = Project::new();
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [{"id": "t", "clips": [
                {"type": "rect", "id": "r", "dur": 1, "fill": "#fff",
                 "mask": {"type": "alpha", "nodes": [
                     {"type": "image", "id": "m", "dur": 1, "src": "../x.png"}]}}
            ]}]}"##,
    );
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json(&o);
    let d = v["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "path_outside_project")
        .unwrap_or_else(|| panic!("path_outside_project in {v}"));
    assert_eq!(d["path"], "/tracks/0/clips/0/mask/nodes/0/src");
}

#[test]
fn inspect_reports_masks_motion_dash_and_trim() {
    let p = Project::new();
    p.write(
        "fx.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [{"id": "t", "clips": [
                {"type": "path", "id": "a", "dur": 1, "d": "M0 0 L100 0",
                 "stroke": {"color": "#fff", "width": 4, "dash": [4, 4]},
                 "motion": {"path": "M0 0 L50 50"},
                 "mask": {"type": "alpha", "nodes": [
                     {"type": "rect", "id": "m", "dur": 1, "fill": "#fff"}]}},
                {"type": "path", "id": "b", "at": 1, "dur": 1, "d": "M0 0 L100 0",
                 "stroke": {"color": "#fff", "width": 4},
                 "animate": [{"prop": "stroke.trim.end", "from": 0, "to": 1, "dur": 1}]}
            ]}]}"##,
    );
    let o = p.run(&["inspect", "fx.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    let features: Vec<&str> = v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    for f in ["mask", "motion", "stroke_dash", "stroke_trim"] {
        assert!(features.contains(&f), "{f} in {features:?}");
    }
    let nodes: Vec<&str> = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(nodes.contains(&"m"), "{nodes:?}");
}

#[test]
fn inspect_reports_repeats_loops_and_wiggle() {
    let p = Project::new();
    p.write(
        "rep.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [{"id": "t", "clips": [
                {"type": "repeat", "id": "row", "dur": 2, "count": 3, "offset": {"x": 60},
                 "children": [{"type": "rect", "id": "dot", "dur": 2, "fill": "#fff",
                     "box": {"x": 0, "y": 0, "w": 40, "h": 40},
                     "animate": [
                         {"prop": "opacity", "from": 0, "to": 1, "dur": 0.5, "repeat": "forever", "yoyo": true},
                         {"prop": "box.y", "wiggle": {"amp": 10, "freq": 3, "seed": 7}}]}]}
            ]}]}"##,
    );
    let o = p.run(&[
        "inspect",
        "rep.ff.json",
        "--json",
        "--layout",
        "--at",
        "0.25",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    let features: Vec<&str> = v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    for f in ["repeat", "anim_repeat", "wiggle"] {
        assert!(features.contains(&f), "{f} in {features:?}");
    }
    let ids: Vec<&str> = v["layout"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["row", "dot#0", "dot#1", "dot#2"]);
    assert_eq!(v["layout"][2]["type"], "rect");
}

#[test]
fn inspect_layout_prints_stack_child_boxes() {
    let p = Project::new();
    p.write(
        "stack.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [{"id": "t", "clips": [
                {"type": "stack", "id": "s", "dur": 2, "direction": "row", "gap": 10, "padding": 20,
                 "align": "center", "fill": "#222222", "radius": 8,
                 "children": [
                     {"type": "rect", "id": "a", "dur": 2, "fill": "#fff", "box": {"w": 100, "h": 50}},
                     {"type": "rect", "id": "b", "dur": 2, "fill": "#fff", "box": {"w": 60, "h": 80}}]}
            ]}]}"##,
    );
    let o = p.run(&["inspect", "stack.ff.json", "--json", "--layout"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    let features: Vec<&str> = v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(features.contains(&"stack"), "{features:?}");
    let boxes: Vec<(&str, Vec<f64>)> = v["layout"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            let r = b["bounds"].as_array().unwrap();
            (
                b["id"].as_str().unwrap(),
                r.iter().map(|x| x.as_f64().unwrap()).collect(),
            )
        })
        .collect();
    assert_eq!(boxes[0], ("s", vec![0.0, 0.0, 210.0, 120.0]));
    assert_eq!(boxes[1], ("a", vec![20.0, 35.0, 120.0, 85.0]));
    assert_eq!(boxes[2], ("b", vec![130.0, 20.0, 190.0, 100.0]));
    let o = p.run(&["inspect", "stack.ff.json", "--layout"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(text.contains("  a rect [20, 35, 120, 85]"), "{text}");
}

#[test]
fn measure_node_in_a_stack_matches_its_layout_width() {
    let p = Project::new();
    p.write(
        "stack.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 1080, "height": 1920, "fps": 30},
            "assets": {"fonts": {"bold": {"src": "fonts/Pretendard-Bold.otf"}}},
            "tracks": [{"id": "t", "clips": [
                {"type": "stack", "id": "s", "dur": 2, "padding": 10,
                 "children": [{"type": "text", "id": "label", "dur": 2, "text": "스택 안의 글자",
                               "font": "bold", "size": 40}]}
            ]}]}"##,
    );
    let m = p.run(&["measure", "stack.ff.json", "--node", "label", "--json"]);
    assert_eq!(code(&m), 0, "{}", stderr(&m));
    let width = json(&m)["width"].as_f64().unwrap();
    let o = p.run(&["inspect", "stack.ff.json", "--json", "--layout"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = json(&o);
    let stack_w = v["layout"][0]["bounds"][2].as_f64().unwrap();
    // `measure` rounds to 0.01 px.
    assert!(
        (stack_w - 20.0 - width).abs() <= 0.01,
        "{stack_w} vs {width}"
    );
}

#[test]
fn measure_node_uses_the_width_its_stack_gives() {
    let p = Project::new();
    let long = "스택이 늘린 글자는 스택의 너비에서 줄바꿈됩니다 긴 문장";
    p.write(
        "stack.ff.json",
        &format!(
            r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 1080, "height": 1920, "fps": 30}},
            "assets": {{"fonts": {{"bold": {{"src": "fonts/Pretendard-Bold.otf"}}}}}},
            "tracks": [{{"id": "t", "clips": [
                {{"type": "stack", "id": "col", "dur": 2, "box": {{"w": 300}}, "padding": 10,
                  "align": "stretch", "gap": 8,
                  "children": [
                    {{"type": "text", "id": "stretched", "dur": 2, "text": "{long}", "font": "bold", "size": 40}},
                    {{"type": "stack", "id": "row", "dur": 2, "direction": "row",
                      "children": [{{"type": "text", "id": "sized", "dur": 2, "text": "{long}",
                                     "font": "bold", "size": 20}}]}},
                    {{"type": "stack", "id": "inner", "dur": 2, "padding": 20, "align": "stretch",
                      "children": [{{"type": "text", "id": "nested", "dur": 2, "text": "{long}",
                                     "font": "bold", "size": 30}}]}}]}}
            ]}}]}}"##
        ),
    );
    let layout = p.run(&["inspect", "stack.ff.json", "--json", "--layout"]);
    assert_eq!(code(&layout), 0, "{}", stderr(&layout));
    let layout = json(&layout);
    let text_of = |id: &str| -> Value {
        layout["layout"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["id"] == id)
            .unwrap_or_else(|| panic!("no box {id}"))["text"]
            .clone()
    };
    for (id, width) in [
        ("stretched", Some(280.0)),
        ("sized", None),
        ("nested", Some(240.0)),
    ] {
        let m = p.run(&["measure", "stack.ff.json", "--node", id, "--json"]);
        assert_eq!(code(&m), 0, "{}", stderr(&m));
        let m = json(&m);
        let t = text_of(id);
        assert_eq!(
            m["lines"].as_array().unwrap().len() as u64,
            t["lines"],
            "{id}: {m} vs {t}"
        );
        let content = t["content"].as_array().unwrap();
        let drawn_h = content[3].as_f64().unwrap() - content[1].as_f64().unwrap();
        assert!(
            (m["height"].as_f64().unwrap() - drawn_h).abs() <= 0.01,
            "{id}: {m} vs {t}"
        );
        match width {
            Some(w) => {
                assert!(t["lines"].as_u64().unwrap() > 1, "{id}: {t}");
                assert!(m["width"].as_f64().unwrap() <= w, "{id}: {m}");
            }
            None => assert_eq!(t["lines"], 1, "{id}: {t}"),
        }
    }
}

#[test]
fn wiggles_hash_the_same_with_and_without_the_cache() {
    let p = Project::new();
    p.write(
        "w.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30, "background": "#101010"},
            "tracks": [{"id": "t", "clips": [
                {"type": "rect", "id": "card", "dur": 1, "fill": "#3366ff",
                 "box": {"x": 60, "y": 120, "w": 150, "h": 150},
                 "effects": [{"type": "blur", "radius": 4}],
                 "animate": [
                     {"prop": "box.x", "wiggle": {"amp": 12, "freq": 3, "seed": 1}},
                     {"prop": "transform.rotate", "wiggle": {"amp": 6, "freq": 2, "seed": 2}},
                     {"prop": "opacity", "wiggle": {"amp": 0.3, "freq": 4, "seed": 3}, "at": 0.2, "dur": 0.6},
                     {"prop": "effects.0.radius", "wiggle": {"amp": 3, "freq": 5, "seed": 4}}]}
            ]}]}"##,
    );
    let a = p.run(&["hash", "w.ff.json", "--frames", "0..30"]);
    assert_eq!(code(&a), 0, "{}", stderr(&a));
    let b = p.run(&["hash", "w.ff.json", "--frames", "0..30", "--no-cache"]);
    assert_eq!(code(&b), 0, "{}", stderr(&b));
    assert_eq!(stdout(&a), stdout(&b));
    // The frames do change while it shakes.
    let out = stdout(&a);
    let lines: Vec<&str> = out.lines().collect();
    let distinct: std::collections::BTreeSet<_> = lines.iter().collect();
    assert!(distinct.len() > 20, "{lines:?}");
}
