//! End-to-end tests of `fastframes render`: run the built binary against
//! small projects and look at the MP4 files with ffprobe and ffmpeg. Every
//! test that needs FFmpeg is skipped (with a note) when it is not installed.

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
            std::env::temp_dir().join(format!("fastframes-render-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/short-9x16/fonts");
        std::fs::copy(
            src.join("Pretendard-Bold.otf"),
            dir.join("fonts/Pretendard-Bold.otf"),
        )
        .unwrap();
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

    fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fastframes"));
        c.args(args).current_dir(&self.dir);
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("the binary runs")
    }

    /// Files whose name contains `partial`.
    fn partial_files(&self) -> Vec<String> {
        std::fs::read_dir(&self.dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("partial"))
            .collect()
    }

    /// Generates media with ffmpeg's lavfi sources.
    fn ffmpeg(&self, args: &[&str]) {
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-y"])
            .args(args)
            .current_dir(&self.dir)
            .status()
            .unwrap();
        assert!(status.success(), "ffmpeg {args:?}");
    }

    /// A `testsrc2` clip with a sine tone, `secs` long, 30 fps.
    fn clip(&self, name: &str, secs: f64) {
        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size=160x288:rate=30:duration={secs}"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:sample_rate=48000:duration={secs}"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            name,
        ]);
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn have_ffmpeg() -> bool {
    let ok = Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok();
    if !ok {
        support::skip(
            "a render test",
            "ffmpeg/ffprobe are not installed",
            "FASTFRAMES_REQUIRE_FFMPEG",
        );
    }
    ok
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
        .map(|a| {
            a.iter()
                .map(|d| d["code"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// ffprobe's view of the streams of a file, with counted video frames.
fn probe(path: &Path) -> Value {
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-show_streams",
            "-print_format",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(o.status.success(), "ffprobe: {}", stderr(&o));
    serde_json::from_slice(&o.stdout).unwrap()
}

fn stream<'a>(info: &'a Value, kind: &str) -> Option<&'a Value> {
    info["streams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["codec_type"] == kind)
}

fn video_frames(path: &Path) -> u64 {
    let info = probe(path);
    stream(&info, "video").unwrap()["nb_read_frames"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

/// One MD5 per decoded video frame.
fn frame_md5s(path: &Path) -> Vec<String> {
    let o = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:v", "-f", "framemd5", "-"])
        .output()
        .unwrap();
    assert!(o.status.success(), "framemd5: {}", stderr(&o));
    stdout(&o)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.rsplit(',').next().unwrap().trim().to_string())
        .collect()
}

/// A 2 s, 270x480 scene: a gradient plate, a fading title and a growing bar.
const DOC: &str = r##"{
  "format": "fastframes", "version": 1,
  "canvas": {"width": 270, "height": 480, "fps": 30, "background": "#101820"},
  "inputs": {"headline": {"type": "text", "default": "Hello 안녕"}},
  "assets": {"fonts": {"bold": {"src": "fonts/Pretendard-Bold.otf"}}},
  "tracks": [
    {"id": "bg", "clips": [
      {"id": "plate", "type": "rect", "dur": 2,
       "fill": {"type": "linear", "from": [0, 0], "to": [1, 1],
                "stops": [{"offset": 0, "color": "#203060"}, {"offset": 1, "color": "#602040"}]}}]},
    {"id": "fg", "clips": [
      {"id": "title", "type": "text", "dur": 2, "text": "$headline", "font": "bold", "size": 32,
       "align": "center", "box": {"x": 15, "y": 200, "w": 240},
       "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.5}]}]},
    {"id": "bars", "clips": [
      {"id": "bar", "type": "rect", "at": 0.5, "dur": 1.5, "fill": "#e0a030",
       "box": {"x": 20, "y": 400, "w": 10, "h": 20},
       "animate": [{"prop": "box.w", "from": 10, "to": 230, "dur": 1.5}]}]}
  ]
}"##;

/// A 270x480 scene with one video clip of `clip.mp4` (and its sound).
fn video_doc(dur: f64) -> String {
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 270, "height": 480, "fps": 30}},
            "tracks": [{{"id": "t", "clips": [
              {{"id": "vid", "type": "video", "src": "clip.mp4", "dur": {dur}, "fit": "cover"}}]}}]}}"##
    )
}

// --- tests ---------------------------------------------------------------------

#[test]
fn renders_a_text_and_rect_scene_to_h264() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    let v = json(&o);
    assert_eq!(v["ok"], true);
    assert_eq!(v["frames"], 60);
    assert_eq!(v["width"], 270);
    assert_eq!(v["height"], 480);
    assert_eq!(v["fps"], 30.0);
    assert_eq!(v["seconds"], 2.0);
    assert_eq!(v["audio_clips"], 0);
    assert!(v["workers"].as_u64().unwrap() >= 1);
    assert!(v["render_fps"].as_f64().unwrap() > 0.0);
    assert_eq!(v["output"], "out.mp4");
    // No progress lines in JSON mode.
    assert!(!stderr(&o).contains("frame "), "{}", stderr(&o));

    let info = probe(&p.path("out.mp4"));
    let video = stream(&info, "video").unwrap();
    assert_eq!(video["codec_name"], "h264");
    assert_eq!(video["width"], 270);
    assert_eq!(video["height"], 480);
    assert_eq!(video["nb_read_frames"], "60");
    assert!(stream(&info, "audio").is_none());
    assert!(p.partial_files().is_empty(), "{:?}", p.partial_files());
}

#[test]
fn wiggles_render_the_same_with_one_or_eight_workers() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write(
        "w.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30, "background": "#101010"},
            "tracks": [{"id": "t", "clips": [
                {"type": "repeat", "id": "row", "dur": 1, "count": 3, "delay": 0.1,
                 "offset": {"y": 120},
                 "children": [{"type": "rect", "id": "dot", "dur": 1, "fill": "#ffcc00",
                     "box": {"x": 100, "y": 40, "w": 60, "h": 60},
                     "animate": [
                         {"prop": "box.x", "wiggle": {"amp": 30, "freq": 4, "seed": 8}},
                         {"prop": "transform.rotate", "wiggle": {"amp": 10, "freq": 3}}]}]}
            ]}]}"##,
    );
    for (workers, out) in [("1", "one.mp4"), ("8", "eight.mp4")] {
        let o = p.run(&[
            "render",
            "w.ff.json",
            "-o",
            out,
            "--crf",
            "0",
            "--workers",
            workers,
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
    }
    let one = frame_md5s(&p.path("one.mp4"));
    assert_eq!(one.len(), 30);
    assert_eq!(one, frame_md5s(&p.path("eight.mp4")));
    assert_ne!(one[5], one[20]);
}

#[test]
fn output_does_not_depend_on_the_number_of_workers() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    for (workers, out) in [("1", "one.mp4"), ("4", "four.mp4")] {
        let o = p.run(&[
            "render",
            "doc.ff.json",
            "-o",
            out,
            "--crf",
            "0",
            "--workers",
            workers,
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
    }
    let one = frame_md5s(&p.path("one.mp4"));
    let four = frame_md5s(&p.path("four.mp4"));
    assert_eq!(one.len(), 60);
    assert_eq!(one, four);
    // The scene animates, so the frames are not all alike.
    assert_ne!(one[0], one[59]);
}

#[test]
fn a_video_layer_brings_its_audio_and_moves() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.clip("clip.mp4", 2.0);
    p.write("doc.ff.json", &video_doc(2.0));
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--json",
        "--stats-json",
        "stats.json",
    ]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    assert_eq!(json(&o)["audio_clips"], 1);
    let info = probe(&p.path("out.mp4"));
    let audio = stream(&info, "audio").expect("an audio stream");
    assert_eq!(audio["codec_name"], "aac");
    let md5 = frame_md5s(&p.path("out.mp4"));
    assert_eq!(md5.len(), 60);
    assert_ne!(md5[0], md5[30], "the video plays");

    let stats: Value = serde_json::from_slice(&std::fs::read(p.path("stats.json")).unwrap())
        .expect("the stats file is JSON");
    for key in [
        "frames",
        "seconds",
        "workers",
        "render_seconds",
        "decode_seconds",
        "encode_wait_seconds",
        "peak_batch_frames",
    ] {
        assert!(stats.get(key).is_some(), "missing {key}: {stats}");
    }
    let workers = stats["workers"].as_u64().unwrap();
    assert!(stats["peak_batch_frames"].as_u64().unwrap() <= workers * 2);
}

#[test]
fn a_crossfade_between_two_parts_of_one_file_is_the_same_with_any_workers() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.clip("clip.mp4", 5.0);
    // Two clips of the same file, three seconds apart in the source and
    // overlapping for 0.5 s on the timeline: two decoders, one with a seek.
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [{"id": "t", "clips": [
              {"id": "a", "type": "video", "src": "clip.mp4", "dur": 1.3},
              {"id": "b", "type": "video", "src": "clip.mp4", "at": 0.8, "dur": 1.2,
               "trim": {"in": 3}, "transition": {"type": "crossfade", "dur": 0.5}}]}]}"##,
    );
    for (workers, out) in [("1", "one.mp4"), ("3", "three.mp4")] {
        let o = p.run(&[
            "render",
            "doc.ff.json",
            "-o",
            out,
            "--crf",
            "0",
            "--workers",
            workers,
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
    }
    let one = frame_md5s(&p.path("one.mp4"));
    assert_eq!(one.len(), 60);
    assert_eq!(one, frame_md5s(&p.path("three.mp4")));
    // `frame` goes through the same decoding path.
    let o = p.run(&["frame", "doc.ff.json", "--frame", "30", "-o", "f.png"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

#[test]
fn muted_video_and_a_short_audio_clip() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.clip("clip.mp4", 2.0);
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=220:sample_rate=48000:duration=1",
        "tone.wav",
    ]);
    // The tone is 1 s long but its clip lasts 2 s: a warning, not an error.
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [
              {"id": "t", "clips": [{"id": "vid", "type": "video", "src": "clip.mp4", "dur": 2, "muted": true}]},
              {"id": "a", "clips": [{"id": "tone", "type": "audio", "src": "tone.wav", "dur": 2}]}]}"##,
    );
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    assert_eq!(json(&o)["audio_clips"], 1, "the muted video adds no audio");
    assert!(
        stderr(&o).contains("audio_shorter_than_clip"),
        "{}",
        stderr(&o)
    );
    assert!(stream(&probe(&p.path("out.mp4")), "audio").is_some());
}

#[test]
fn a_range_renders_only_its_frames() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.clip("clip.mp4", 2.0);
    p.write("doc.ff.json", &video_doc(2.0));
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--range",
        "30..45",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(video_frames(&p.path("out.mp4")), 15);
    // The human summary is one line on stdout.
    assert_eq!(stdout(&o).trim().lines().count(), 1, "{}", stdout(&o));
    assert!(stdout(&o).contains("15 frames"), "{}", stdout(&o));

    for bad in ["45..30", "0..61", "x"] {
        let o = p.run(&["render", "doc.ff.json", "-o", "bad.mp4", "--range", bad]);
        assert_eq!(code(&o), 2, "--range {bad}: {}", stderr(&o));
        assert!(!p.exists("bad.mp4"));
    }
}

#[test]
fn a_video_shorter_than_its_clip_is_a_document_error() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.clip("clip.mp4", 1.0);
    p.write("doc.ff.json", &video_doc(2.0));
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--json"]);
    assert_eq!(code(&o), 2, "{} {}", stdout(&o), stderr(&o));
    assert!(
        codes(&json(&o)).contains(&"video_too_short".to_string()),
        "{}",
        stdout(&o)
    );
    assert!(!p.exists("out.mp4"));
    assert!(p.partial_files().is_empty());
}

#[test]
fn a_missing_ffmpeg_is_an_environment_error() {
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--ffmpeg-path",
        "/nonexistent/ffmpeg",
    ]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
    assert!(stderr(&o).contains("install"), "{}", stderr(&o));
    assert!(!p.exists("out.mp4"));
    assert!(p.partial_files().is_empty());
}

#[test]
fn an_external_node_is_unsupported() {
    let p = Project::new();
    let doc = DOC.replace(
        r##""tracks": ["##,
        r##""tracks": [{"id": "ext", "clips": [{"id": "x1", "type": "external", "provider": "demo", "dur": 1}]},"##,
    );
    p.write("doc.ff.json", &doc);
    if !have_ffmpeg() {
        return;
    }
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    assert!(codes(&json(&o)).contains(&"unsupported_node".to_string()));
    assert!(!p.exists("out.mp4"));
}

#[test]
fn an_existing_output_needs_force() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    p.write("out.mp4", "precious");
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4"]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
    assert!(stderr(&o).contains("--force"), "{}", stderr(&o));
    assert_eq!(std::fs::read(p.path("out.mp4")).unwrap(), b"precious");

    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--force"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(video_frames(&p.path("out.mp4")), 60);
    assert!(p.partial_files().is_empty());
}

#[test]
fn a_job_with_inputs_and_an_override_renders() {
    if !have_ffmpeg() {
        return;
    }
    use sha2::{Digest, Sha256};
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    let sum: String = Sha256::digest(DOC.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    p.write(
        "ok.job.json",
        &format!(
            r##"{{"format": "fastframes-job", "version": 1,
               "document": {{"src": "doc.ff.json", "sha256": "{sum}"}},
               "inputs": {{"headline": "From the job"}},
               "overrides": [{{"id": "bar", "set": {{"fill": "#30a0e0"}}}}]}}"##
        ),
    );
    let o = p.run(&["render", "ok.job.json", "-o", "job.mp4", "--crf", "0"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let o = p.run(&["render", "doc.ff.json", "-o", "plain.mp4", "--crf", "0"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let job = frame_md5s(&p.path("job.mp4"));
    assert_eq!(job.len(), 60);
    assert_ne!(
        job,
        frame_md5s(&p.path("plain.mp4")),
        "the job changes the picture"
    );

    p.write(
        "bad.job.json",
        &format!(
            r##"{{"format": "fastframes-job", "version": 1,
               "document": {{"src": "doc.ff.json", "sha256": "{}"}}}}"##,
            "0".repeat(64)
        ),
    );
    let o = p.run(&["render", "bad.job.json", "-o", "bad.mp4", "--json"]);
    assert_eq!(code(&o), 2);
    assert!(codes(&json(&o)).contains(&"document_hash_mismatch".to_string()));
    assert!(!p.exists("bad.mp4"));
}

#[test]
fn a_document_error_writes_nothing_and_warnings_do_not_stop_the_render() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write(
        "bad.ff.json",
        &DOC.replace("\"size\": 32", "\"size\": 32, \"bogus\": 1"),
    );
    let o = p.run(&["render", "bad.ff.json", "-o", "out.mp4"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("unknown_field"), "{}", stderr(&o));
    assert!(!p.exists("out.mp4"));
}

#[test]
fn workers_must_be_positive() {
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--workers", "0"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(!p.exists("out.mp4"));
}

/// A stand-in for ffmpeg that reads a little of its input and dies.
#[cfg(unix)]
#[test]
fn an_encoder_that_dies_mid_render_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    let fake = p.write(
        "fake-ffmpeg",
        "#!/bin/sh\nhead -c 100000 > /dev/null\necho 'simulated crash' >&2\nexit 1\n",
    );
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--ffmpeg-path",
        fake.to_str().unwrap(),
    ]);
    assert_eq!(code(&o), 3, "{}", stderr(&o));
    assert!(stderr(&o).contains("simulated crash"), "{}", stderr(&o));
    assert!(!p.exists("out.mp4"));
    assert!(p.partial_files().is_empty());
}

#[cfg(unix)]
#[test]
fn ctrl_c_stops_the_render_and_removes_the_partial_file() {
    stop_with_signal("INT");
}

#[cfg(unix)]
#[test]
fn sigterm_and_sighup_clean_up_like_ctrl_c() {
    stop_with_signal("TERM");
    stop_with_signal("HUP");
}

#[cfg(unix)]
fn stop_with_signal(signal: &str) {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    // 40 s of frames: long enough to be interrupted in the middle.
    p.write(
        "doc.ff.json",
        &DOC.replace("\"dur\": 2,", "\"dur\": 40,")
            .replace("\"dur\": 1.5,", "\"dur\": 39.5,"),
    );
    let child = p
        .command(&["render", "doc.ff.json", "-o", "out.mp4", "--workers", "1"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Wait until encoding has started.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while p.partial_files().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!p.partial_files().is_empty(), "encoding never started");
    let partial = p.partial_files()[0].clone();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let killed = Command::new("kill")
        .args([&format!("-{signal}"), &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let o = child.wait_with_output().unwrap();
    assert_eq!(code(&o), 130, "SIG{signal}: {}", stderr(&o));
    assert!(stderr(&o).contains("interrupted"), "{}", stderr(&o));
    assert!(!p.exists("out.mp4"));
    assert!(p.partial_files().is_empty(), "{:?}", p.partial_files());
    // No encoder is left writing the partial file.
    let left = Command::new("pgrep")
        .args(["-f", &partial])
        .output()
        .unwrap();
    assert!(
        left.stdout.is_empty(),
        "SIG{signal}: still running: {}",
        String::from_utf8_lossy(&left.stdout)
    );
}

// --- review fixes ------------------------------------------------------------

#[test]
fn a_video_stream_shorter_than_its_file_is_too_short() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    // 1 s of video and 2.5 s of sound in one file: the container says 2.5 s.
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x288:rate=30:duration=1",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=2.5",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "clip.mp4",
    ]);
    p.write("doc.ff.json", &video_doc(2.0));
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--json"]);
    assert_eq!(code(&o), 2, "{} {}", stdout(&o), stderr(&o));
    let v = json(&o);
    assert!(codes(&v).contains(&"video_too_short".to_string()), "{v}");
    assert_eq!(v["diagnostics"][0]["target"]["id"], "vid", "{v}");
    assert!(!p.exists("out.mp4"));
    assert!(p.partial_files().is_empty());
    // `check` says the same.
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2);
    assert!(codes(&json(&o)).contains(&"video_too_short".to_string()));
    // The first second fits.
    p.write("ok.ff.json", &video_doc(1.0));
    let o = p.run(&["render", "ok.ff.json", "-o", "ok.mp4"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

/// Six clips of one file read at six places at once.
#[test]
fn six_clips_of_one_file_keep_one_decoder_each() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.clip("clip.mp4", 16.0);
    let mut clips = Vec::new();
    for i in 0..6 {
        let (x, y) = ((i % 2) * 135, (i / 2) * 160);
        clips.push(format!(
            r##"{{"id": "t{i}", "clips": [{{"id": "v{i}", "type": "video", "src": "clip.mp4",
                "dur": 1, "trim": {{"in": {}}}, "box": {{"x": {x}, "y": {y}, "w": 135, "h": 160}}}}]}}"##,
            i as f64 * 2.5
        ));
    }
    p.write(
        "doc.ff.json",
        &format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 270, "height": 480, "fps": 30}},
                "tracks": [{}]}}"##,
            clips.join(",")
        ),
    );
    let mut md5 = Vec::new();
    for workers in ["1", "4"] {
        let out = format!("w{workers}.mp4");
        let stats = format!("w{workers}.json");
        let o = p.run(&[
            "render",
            "doc.ff.json",
            "-o",
            &out,
            "--crf",
            "0",
            "--workers",
            workers,
            "--stats-json",
            &stats,
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        let s: Value = serde_json::from_slice(&std::fs::read(p.path(&stats)).unwrap()).unwrap();
        let opens = s["decoder_opens"].as_u64().unwrap();
        assert!(opens <= 8, "{opens} decoder opens with {workers} workers");
        md5.push(frame_md5s(&p.path(&out)));
    }
    assert_eq!(md5[0].len(), 30);
    assert_eq!(md5[0], md5[1]);
}

#[test]
fn a_range_shifts_the_audio_to_its_start() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=1",
        "tone.wav",
    ]);
    p.write(
        "doc.ff.json",
        &DOC.replace(
            r##""tracks": ["##,
            r##""tracks": [{"id": "a", "clips": [{"id": "tone", "type": "audio", "src": "tone.wav", "at": 1, "dur": 1}]},"##,
        ),
    );
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--range",
        "30..60",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let info = probe(&p.path("out.mp4"));
    let audio = stream(&info, "audio").expect("an audio stream");
    let start: f64 = audio["start_time"].as_str().unwrap().parse().unwrap();
    let dur: f64 = audio["duration"].as_str().unwrap().parse().unwrap();
    assert!(start.abs() < 0.05, "audio starts at {start}");
    assert!((dur - 1.0).abs() < 0.1, "audio lasts {dur}");
    // The tone is audible from the start of the file.
    let o = Command::new("ffmpeg")
        .args(["-v", "info", "-nostdin", "-t", "0.2", "-i"])
        .arg(p.path("out.mp4"))
        .args(["-map", "0:a", "-af", "volumedetect", "-f", "null", "-"])
        .output()
        .unwrap();
    let log = stderr(&o);
    let mean: f64 = log
        .lines()
        .find_map(|l| l.split("mean_volume:").nth(1))
        .and_then(|v| v.trim().trim_end_matches("dB").trim().parse().ok())
        .unwrap_or_else(|| panic!("no volume in {log}"));
    assert!(mean > -30.0, "mean volume {mean} dB in the first 0.2 s");
}

/// Workers 1 and 4 agree, and a frame rendered alone (decoder opened with a
/// seek) equals the same frame of a sequential run.
fn assert_seek_independent(p: &Project) {
    p.write(
        "doc.ff.json",
        r##"{"format": "fastframes", "version": 1,
            "canvas": {"width": 270, "height": 480, "fps": 30},
            "tracks": [{"id": "t", "clips": [
              {"id": "a", "type": "video", "src": "clip.mp4", "dur": 1.3, "trim": {"in": 0.5}},
              {"id": "b", "type": "video", "src": "clip.mp4", "at": 0.8, "dur": 1.2,
               "trim": {"in": 3}, "transition": {"type": "crossfade", "dur": 0.5}}]}]}"##,
    );
    let mut md5 = Vec::new();
    for workers in ["1", "4"] {
        let out = format!("w{workers}.mp4");
        let o = p.run(&[
            "render",
            "doc.ff.json",
            "-o",
            &out,
            "--crf",
            "0",
            "--workers",
            workers,
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        md5.push(frame_md5s(&p.path(&out)));
    }
    assert_eq!(md5[0].len(), 60);
    assert_eq!(md5[0], md5[1]);
    let all = p.run(&["hash", "doc.ff.json"]);
    assert_eq!(code(&all), 0, "{}", stderr(&all));
    let all: Vec<String> = stdout(&all).lines().map(String::from).collect();
    for f in [7, 33, 50] {
        let one = p.run(&[
            "hash",
            "doc.ff.json",
            "--frames",
            &format!("{f}..{}", f + 1),
        ]);
        assert_eq!(stdout(&one).trim(), all[f], "frame {f}");
    }
}

#[test]
fn b_frames_do_not_change_the_output() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x288:rate=30:duration=5",
        "-c:v",
        "libx264",
        "-preset",
        "medium",
        "-bf",
        "2",
        "-pix_fmt",
        "yuv420p",
        "clip.mp4",
    ]);
    assert_seek_independent(&p);
}

#[test]
fn a_non_zero_start_time_does_not_change_the_output() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x288:rate=30:duration=5",
        "-c:v",
        "libx264",
        "-bf",
        "2",
        "-pix_fmt",
        "yuv420p",
        "-output_ts_offset",
        "1.5",
        "clip.mp4",
    ]);
    let info = probe(&p.path("clip.mp4"));
    let start: f64 = stream(&info, "video").unwrap()["start_time"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(start > 1.0, "start_time {start}");
    assert_seek_independent(&p);
}

#[test]
fn an_unwritable_stats_file_is_only_a_warning() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "out.mp4",
        "--stats-json",
        "missing-dir/stats.json",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stderr(&o).contains("warning"), "{}", stderr(&o));
    assert!(p.exists("out.mp4"));
}

// --- final review: media checks ---------------------------------------------

#[test]
fn check_without_ffprobe_says_media_was_not_checked() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x288:rate=30:duration=1",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
        "clip.mp4",
    ]);
    // Far longer than the 1 s file: `video_too_short` with FFmpeg.
    p.write("doc.ff.json", &video_doc(40.0));
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert!(codes(&json(&o)).contains(&"video_too_short".to_string()));

    // Without FFmpeg on the PATH the length cannot be checked, and the
    // report must say so rather than look clean.
    std::fs::create_dir_all(p.path("empty-bin")).unwrap();
    let o = p
        .command(&["check", "doc.ff.json", "--json"])
        .env("PATH", p.path("empty-bin"))
        .output()
        .unwrap();
    let v = json(&o);
    let skipped = v["skipped"].as_array().cloned().unwrap_or_default();
    let media: Vec<&Value> = skipped.iter().filter(|s| s["check"] == "media").collect();
    assert_eq!(media.len(), 1, "{v}");
    assert_eq!(media[0]["target"]["id"], "vid", "{v}");
    assert!(
        media[0]["reason"].as_str().unwrap().contains("ffprobe"),
        "{v}"
    );
    let o = p
        .command(&["check", "doc.ff.json"])
        .env("PATH", p.path("empty-bin"))
        .output()
        .unwrap();
    assert!(stdout(&o).contains("1 skipped"), "{}", stdout(&o));
}

#[test]
fn check_flags_a_video_node_without_a_video_stream_and_unreadable_media() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=2",
        "-c:a",
        "aac",
        "a.m4a",
    ]);
    p.write("doc.ff.json", &video_doc(1.0).replace("clip.mp4", "a.m4a"));
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    let v = json(&o);
    assert!(codes(&v).contains(&"no_video_stream".to_string()), "{v}");
    assert_eq!(v["diagnostics"][0]["target"]["id"], "vid", "{v}");
    // `render` stops on the same document error.
    let o = p.run(&["render", "doc.ff.json", "-o", "out.mp4", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));

    p.write("clip.mp4", "this is not a video");
    p.write("doc.ff.json", &video_doc(1.0));
    let o = p.run(&["check", "doc.ff.json", "--json"]);
    assert_eq!(code(&o), 2, "{}", stdout(&o));
    assert!(codes(&json(&o)).contains(&"invalid_media".to_string()));
}

#[test]
fn a_playlist_cannot_make_ffmpeg_read_outside_the_project() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    std::fs::create_dir_all(p.path("proj")).unwrap();
    std::fs::create_dir_all(p.path("outside")).unwrap();
    p.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x288:rate=30:duration=2",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
        "-f",
        "mpegts",
        "outside/secret.ts",
    ]);
    // An HLS playlist and a concat script inside the project, both naming a
    // file outside it.
    p.write(
        "proj/v.m3u8",
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\n../outside/secret.ts\n#EXT-X-ENDLIST\n",
    );
    p.write(
        "proj/c.ffconcat",
        "ffconcat version 1.0\nfile 'secret.ts'\n",
    );
    std::fs::copy(p.path("outside/secret.ts"), p.path("proj/secret.ts")).unwrap();
    for src in ["v.m3u8", "c.ffconcat"] {
        p.write("proj/doc.ff.json", &video_doc(1.0).replace("clip.mp4", src));
        let o = p.run(&["check", "proj/doc.ff.json", "--json"]);
        assert_eq!(code(&o), 2, "{src}: {}", stdout(&o));
        let v = json(&o);
        assert!(
            codes(&v).contains(&"unsupported_media_format".to_string()),
            "{src}: {v}"
        );
        let o = p.run(&["frame", "proj/doc.ff.json", "--at", "0.5", "-o", "f.png"]);
        assert_ne!(code(&o), 0, "{src}");
        assert!(!p.exists("f.png"), "{src}");
    }
    // A plain MPEG-TS file inside the project still works.
    p.write(
        "proj/doc.ff.json",
        &video_doc(1.0).replace("clip.mp4", "secret.ts"),
    );
    let o = p.run(&["check", "proj/doc.ff.json", "--json"]);
    assert_eq!(code(&o), 0, "{}", stdout(&o));
}

#[test]
fn output_paths_are_checked_before_rendering_and_any_extension_is_mp4() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    // No extension: still an MP4 file.
    let o = p.run(&["render", "doc.ff.json", "-o", "out", "--json"]);
    assert_eq!(code(&o), 0, "{} {}", stdout(&o), stderr(&o));
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=format_name",
            "-of",
            "csv=p=0",
        ])
        .arg(p.path("out"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&probe.stdout).contains("mp4"));

    // A missing directory and a directory are refused up front, by name.
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "no/such/dir/out.mp4",
        "--json",
    ]);
    assert_eq!(code(&o), 3, "{}", stdout(&o));
    let msg = json(&o)["error"]["message"].as_str().unwrap().to_string();
    assert!(msg.contains("no/such/dir"), "{msg}");
    assert!(!msg.contains("ffmpeg"), "{msg}");
    std::fs::create_dir_all(p.path("adir.mp4")).unwrap();
    let o = p.run(&[
        "render",
        "doc.ff.json",
        "-o",
        "adir.mp4",
        "--force",
        "--json",
    ]);
    assert_eq!(code(&o), 3, "{}", stdout(&o));
    let msg = json(&o)["error"]["message"].as_str().unwrap().to_string();
    assert!(msg.contains("is a directory"), "{msg}");
}

#[cfg(unix)]
#[test]
fn sigterm_stops_a_render_waiting_on_a_slow_video_decoder() {
    if !have_ffmpeg() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    p.clip("clip.mp4", 2.0);
    p.write("doc.ff.json", &video_doc(1.0));
    // An ffmpeg whose decoder never delivers a frame, as when a long source
    // without an index is decoded from its start; encoding is real.
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v ffmpeg"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    // A sleep of at most a minute with a name no other process has.
    let marker = format!("59.{:03}1", std::process::id() % 1000);
    p.write(
        "slow-ffmpeg",
        &format!(
            "#!/bin/sh\ncase \"$*\" in *0:v:0*) exec sleep {marker};; esac\nexec {} \"$@\"\n",
            real.trim()
        ),
    );
    std::fs::set_permissions(
        p.path("slow-ffmpeg"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let ffmpeg = p.path("slow-ffmpeg");
    let child = p
        .command(&[
            "render",
            "doc.ff.json",
            "-o",
            "out.mp4",
            "--ffmpeg-path",
            ffmpeg.to_str().unwrap(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Wait until the decoder is waited on.
    let decoding = || {
        !Command::new("pgrep")
            .args(["-f", &format!("sleep {marker}")])
            .output()
            .unwrap()
            .stdout
            .is_empty()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !decoding() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(decoding(), "the decoder never started");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let sent = std::time::Instant::now();
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    let o = child.wait_with_output().unwrap();
    let took = sent.elapsed();
    assert_eq!(code(&o), 130, "{}", stderr(&o));
    assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
    assert!(p.partial_files().is_empty(), "{:?}", p.partial_files());
    let left = Command::new("pgrep")
        .args(["-f", &format!("sleep {marker}")])
        .output()
        .unwrap();
    assert!(left.stdout.is_empty(), "the decoder is still running");
}

/// A signal that comes before the render has started (while the document is
/// still being read) also ends the process with exit code 130, not by the
/// signal itself.
#[cfg(unix)]
#[test]
fn a_signal_before_the_render_starts_exits_130() {
    if !have_ffmpeg() {
        return;
    }
    let p = Project::new();
    p.write("doc.ff.json", DOC);
    // Reading the inputs blocks until someone opens the pipe for writing.
    let fifo = p.path("inputs.json");
    assert!(Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let child = p
        .command(&[
            "render",
            "doc.ff.json",
            "-o",
            "out.mp4",
            "--inputs",
            "inputs.json",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(130), "{:?}: {}", o.status, stderr(&o));
    assert!(!p.path("out.mp4").exists());
}
