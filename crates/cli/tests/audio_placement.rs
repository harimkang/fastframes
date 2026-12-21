//! Where rendered sound lands: each test renders a document with FFmpeg,
//! decodes the output's audio track and measures its energy envelope.
//!
//! The source tones are silent for their first 0.5 s and sound after it, so
//! a clip trimmed by 0.5 s sounds from its first sample and a trim that is
//! ignored shows as a late start. Needs FFmpeg; skips with a note without it,
//! and fails instead with `FASTFRAMES_REQUIRE_FFMPEG=1` (or
//! `FASTFRAMES_REQUIRE_ALL=1`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{json, Value};

mod support;
use support::ffmpeg_or_skip;

/// Sample rate the output is decoded at.
const RATE: usize = 48_000;
/// Envelope window: 5 ms.
const WINDOW: usize = RATE / 200;
/// How far an edge may be from where it belongs.
const TOLERANCE: f64 = 0.020;
/// RMS (of full scale) above which a window counts as sound.
const THRESHOLD: f64 = 0.01;
/// Beeps of the marker sources, in source seconds. Their lengths differ
/// (0.2, 0.5 and 0.3 s), so each one is recognizable where it lands.
const MARKERS: [(f64, f64); 3] = [(1.0, 1.2), (2.0, 2.5), (4.0, 4.3)];

struct Work(PathBuf);

impl Work {
    fn new() -> Work {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fastframes-audio-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Work(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn fastframes(&self, args: &[&str]) {
        let o = Command::new(env!("CARGO_BIN_EXE_fastframes"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "fastframes {args:?}: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }

    fn ffmpeg(&self, args: &[&str]) {
        let o = Command::new("ffmpeg")
            .current_dir(&self.0)
            .args(["-nostdin", "-v", "error", "-y"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "ffmpeg {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    /// The sources: `t44.wav` (44.1 kHz mono), `t48.wav` (48 kHz stereo)
    /// and `clip.mp4` (video with a 44.1 kHz AAC track), all 6 s, silent
    /// for the first 0.5 s.
    fn sources(&self) {
        let tone = "if(gte(t,0.5),0.5*sin(2*PI*440*t),0)";
        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &format!("aevalsrc='{tone}':s=44100:d=6"),
            "t44.wav",
        ]);
        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &format!("aevalsrc='{tone}|{tone}':s=48000:d=6"),
            "t48.wav",
        ]);
        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=30:duration=6",
            "-f",
            "lavfi",
            "-i",
            &format!("aevalsrc='{tone}':s=44100:d=6"),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "clip.mp4",
        ]);
    }

    /// Marker sources, 8 s of silence with 440 Hz beeps at [`MARKERS`]:
    /// `m44.wav` (44.1 kHz mono), `m48.wav` (48 kHz stereo) and `mclip.mp4`
    /// (video with a 44.1 kHz AAC track).
    fn marker_sources(&self) {
        let beeps: Vec<String> = MARKERS
            .iter()
            .map(|(a, b)| format!("between(t,{a},{b})"))
            .collect();
        let tone = format!("0.5*sin(2*PI*440*t)*({})", beeps.join("+"));
        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &format!("aevalsrc='{tone}':s=44100:d=8"),
            "m44.wav",
        ]);
        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &format!("aevalsrc='{tone}|{tone}':s=48000:d=8"),
            "m48.wav",
        ]);
        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=30:duration=8",
            "-f",
            "lavfi",
            "-i",
            &format!("aevalsrc='{tone}':s=44100:d=8"),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "mclip.mp4",
        ]);
    }

    /// Renders `clips` on a 64x64, 30 fps canvas lasting `canvas` seconds.
    fn render(&self, name: &str, canvas: f64, tracks: Vec<Value>) -> PathBuf {
        let mut tracks = tracks;
        tracks.push(json!({"id": "bg", "clips": [
            {"id": "bg_rect", "type": "rect", "dur": canvas, "fill": "#333333"}
        ]}));
        let doc = json!({
            "format": "fastframes",
            "version": 1,
            "canvas": {"width": 64, "height": 64, "fps": 30},
            "tracks": tracks
        });
        let file = format!("{name}.ff.json");
        std::fs::write(self.path(&file), doc.to_string()).unwrap();
        self.render_doc(&file, name)
    }

    fn render_doc(&self, doc: &str, name: &str) -> PathBuf {
        let out = format!("{name}.mp4");
        self.fastframes(&["render", doc, "-o", &out]);
        self.path(&out)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The audio stream's `start_time` and `duration`, from ffprobe.
fn stream_times(file: &Path) -> (f64, f64) {
    let o = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0"])
        .args(["-show_entries", "stream=start_time,duration"])
        .args(["-of", "csv=p=0"])
        .arg(file)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&o.stdout);
    let mut parts = text.trim().split(',').map(|p| p.parse::<f64>().unwrap());
    (parts.next().unwrap(), parts.next().unwrap())
}

/// The decoded audio, mono, at [`RATE`], as floats.
fn decode(file: &Path) -> Vec<f64> {
    let o = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(file)
        .args([
            "-map", "0:a", "-ac", "1", "-ar", "48000", "-f", "s16le", "-",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    o.stdout
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0)
        .collect()
}

/// The intervals (seconds) where the envelope is above [`THRESHOLD`]; gaps
/// shorter than 30 ms are bridged.
fn sounding(samples: &[f64]) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (i, w) in samples.chunks(WINDOW).enumerate() {
        let rms = (w.iter().map(|x| x * x).sum::<f64>() / w.len() as f64).sqrt();
        if rms <= THRESHOLD {
            continue;
        }
        let (start, end) = (
            (i * WINDOW) as f64 / RATE as f64,
            (i * WINDOW + w.len()) as f64 / RATE as f64,
        );
        match out.last_mut() {
            Some(last) if start - last.1 < 0.030 => last.1 = end,
            _ => out.push((start, end)),
        }
    }
    out
}

/// Sounding intervals, in seconds.
type Intervals = Vec<(f64, f64)>;

/// What one render was measured as.
struct Measured {
    start_time: f64,
    duration: f64,
    decoded: f64,
    sound: Vec<(f64, f64)>,
}

fn measure(file: &Path) -> Measured {
    let (start_time, duration) = stream_times(file);
    let samples = decode(file);
    Measured {
        start_time,
        duration,
        decoded: samples.len() as f64 / RATE as f64,
        sound: sounding(&samples),
    }
}

/// Asserts the stream starts at 0, lasts the canvas (within a frame) and
/// sounds exactly in `expected` (each edge within [`TOLERANCE`]).
fn assert_placed(case: &str, file: &Path, canvas: f64, expected: &[(f64, f64)]) {
    assert_placed_within(case, file, canvas, expected, TOLERANCE);
}

/// [`assert_placed`] with edges allowed `tolerance` seconds off.
fn assert_placed_within(
    case: &str,
    file: &Path,
    canvas: f64,
    expected: &[(f64, f64)],
    tolerance: f64,
) {
    let m = measure(file);
    println!(
        "{case}: start_time {:.4}, duration {:.4}, decoded {:.4}, sound {:?}",
        m.start_time, m.duration, m.decoded, m.sound
    );
    let frame = 1.0 / 30.0;
    assert!(
        m.start_time.abs() < 0.001,
        "{case}: start_time {}",
        m.start_time
    );
    assert!(
        (m.duration - canvas).abs() <= frame,
        "{case}: stream duration {} for a {canvas} s canvas",
        m.duration
    );
    assert!(
        (m.decoded - canvas).abs() <= frame,
        "{case}: decoded {} s for a {canvas} s canvas",
        m.decoded
    );
    assert_eq!(
        m.sound.len(),
        expected.len(),
        "{case}: sound at {:?}, expected {expected:?}",
        m.sound
    );
    for (got, want) in m.sound.iter().zip(expected) {
        assert!(
            (got.0 - want.0).abs() <= tolerance && (got.1 - want.1).abs() <= tolerance,
            "{case}: sound at {:?}, expected {expected:?}",
            m.sound
        );
    }
}

/// How long a linear fade of `fade` seconds stays below [`THRESHOLD`] for a
/// sine of peak `amplitude`: the measured edge moves in by this much.
fn fade_edge(fade: f64, amplitude: f64) -> f64 {
    fade * THRESHOLD * std::f64::consts::SQRT_2 / amplitude
}

fn audio(id: &str, src: &str, extra: Value) -> Value {
    let mut clip = json!({"id": id, "type": "audio", "src": src});
    for (k, v) in extra.as_object().unwrap() {
        clip[k] = v.clone();
    }
    clip
}

fn track(id: &str, clips: Vec<Value>) -> Value {
    json!({"id": id, "clips": clips})
}

#[test]
fn trimmed_audio_sounds_from_its_start_time() {
    if !ffmpeg_or_skip("trimmed_audio_sounds_from_its_start_time") {
        return;
    }
    let w = Work::new();
    w.sources();
    let trim = json!({"at": 1, "dur": 2, "trim": {"in": 0.5}});
    let cases: Vec<(&str, Value, Intervals)> = vec![
        // No trim: the source's own 0.5 s of silence comes first.
        (
            "at, no trim",
            audio("a", "t44.wav", json!({"at": 1, "dur": 2})),
            vec![(1.5, 3.0)],
        ),
        (
            "at + trim, 44.1 kHz mono",
            audio("a", "t44.wav", trim.clone()),
            vec![(1.0, 3.0)],
        ),
        (
            "at + trim, 48 kHz stereo",
            audio("a", "t48.wav", trim.clone()),
            vec![(1.0, 3.0)],
        ),
        (
            "at + trim + speed 2",
            audio(
                "a",
                "t44.wav",
                json!({"at": 1, "dur": 1.5, "trim": {"in": 0.5}, "speed": 2}),
            ),
            vec![(1.0, 2.5)],
        ),
        (
            "at + trim + speed 0.5",
            audio(
                "a",
                "t48.wav",
                json!({"at": 0.5, "dur": 3, "trim": {"in": 0.5}, "speed": 0.5}),
            ),
            vec![(0.5, 3.5)],
        ),
        (
            "at + trim + fades + volume",
            audio(
                "a",
                "t44.wav",
                json!({"at": 1, "dur": 2, "trim": {"in": 0.5}, "fade_in": 0.5, "fade_out": 0.5, "volume": 0.5}),
            ),
            // Peak 0.5 * volume 0.5.
            vec![(1.0 + fade_edge(0.5, 0.25), 3.0 - fade_edge(0.5, 0.25))],
        ),
        (
            "trim at 0",
            audio("a", "t48.wav", json!({"dur": 2, "trim": {"in": 0.5}})),
            vec![(0.0, 2.0)],
        ),
        (
            "video with sound, at + trim",
            json!({"id": "v", "type": "video", "src": "clip.mp4", "at": 1, "dur": 2, "trim": {"in": 0.5}}),
            vec![(1.0, 3.0)],
        ),
    ];
    for (i, (case, clip, expected)) in cases.into_iter().enumerate() {
        let out = w.render(&format!("c{i}"), 4.0, vec![track("t", vec![clip])]);
        assert_placed(case, &out, 4.0, &expected);
    }
}

#[test]
fn several_trimmed_inputs_mix_into_a_valid_stream() {
    if !ffmpeg_or_skip("several_trimmed_inputs_mix_into_a_valid_stream") {
        return;
    }
    let w = Work::new();
    w.sources();
    // Two trimmed clips on separate tracks, mono 44.1 kHz and stereo 48 kHz.
    let out = w.render(
        "two",
        4.0,
        vec![
            track(
                "t1",
                vec![audio(
                    "a",
                    "t44.wav",
                    json!({"at": 0.5, "dur": 1, "trim": {"in": 0.5}}),
                )],
            ),
            track(
                "t2",
                vec![audio(
                    "b",
                    "t48.wav",
                    json!({"at": 2.5, "dur": 1, "trim": {"in": 0.5}, "volume": 0.5}),
                )],
            ),
        ],
    );
    assert_placed("two trimmed inputs", &out, 4.0, &[(0.5, 1.5), (2.5, 3.5)]);
    // Three inputs, one a video, overlapping: one continuous sound.
    let out = w.render(
        "three",
        4.0,
        vec![
            track("t1", vec![audio("a", "t44.wav", json!({"at": 0.5, "dur": 1, "trim": {"in": 0.5}}))]),
            track("t2", vec![json!({"id": "v", "type": "video", "src": "clip.mp4", "at": 1, "dur": 1.5, "trim": {"in": 0.5}})]),
            track("t3", vec![audio("c", "t48.wav", json!({"at": 2, "dur": 1.5, "trim": {"in": 1}, "fade_out": 0.3}))]),
        ],
    );
    assert_placed("three inputs", &out, 4.0, &[(0.5, 3.5)]);
}

#[test]
fn crossfaded_trimmed_video_with_music_keeps_a_valid_stream() {
    if !ffmpeg_or_skip("crossfaded_trimmed_video_with_music_keeps_a_valid_stream") {
        return;
    }
    let w = Work::new();
    w.sources();
    // The video's sound (from 1.5 s) lies under the music (0 to 3.5 s).
    let doc = json!({
        "format": "fastframes",
        "version": 1,
        "canvas": {"width": 64, "height": 64, "fps": 30},
        "tracks": [
            {"id": "v", "clips": [
                {"id": "a", "type": "video", "src": "clip.mp4", "dur": 2, "muted": true},
                {"id": "b", "type": "video", "src": "clip.mp4", "at": "a.end - 0.5", "dur": 2,
                 "trim": {"in": 0.5}, "volume": 0.8, "transition": {"type": "crossfade", "dur": 0.5}}
            ]},
            {"id": "au", "clips": [
                {"id": "music", "type": "audio", "src": "t48.wav", "dur": 3.5, "trim": {"in": 0.5},
                 "fade_in": 0.5, "fade_out": 0.5, "volume": 0.5}
            ]}
        ]
    });
    std::fs::write(w.path("xfade.ff.json"), doc.to_string()).unwrap();
    let out = w.render_doc("xfade.ff.json", "xfade");
    // The music fades in (peak 0.5 * volume 0.5); the video sounds to the end.
    assert_placed(
        "crossfade + music",
        &out,
        3.5,
        &[(fade_edge(0.5, 0.25), 3.5)],
    );
}

#[test]
fn imported_media_start_sounds_at_data_start() {
    if !ffmpeg_or_skip("imported_media_start_sounds_at_data_start") {
        return;
    }
    let w = Work::new();
    w.sources();
    std::fs::write(
        w.path("index.html"),
        "<!doctype html><html><body>\
         <div data-composition-id=\"main\" data-start=\"0\" data-duration=\"4\" \
         data-width=\"64\" data-height=\"64\">\
         <audio id=\"music\" src=\"t44.wav\" data-start=\"1\" data-duration=\"2\" \
         data-media-start=\"0.5\"></audio></div></body></html>",
    )
    .unwrap();
    w.fastframes(&["import-html", ".", "--skip-html"]);
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(w.path("composition.ff.json")).unwrap())
            .unwrap();
    // The html layer needs Chrome; only the sound is measured here.
    let mut doc = doc;
    doc["tracks"][0] = json!({"id": "html", "clips": [
        {"id": "composition", "type": "rect", "dur": 4, "fill": "#000000"}
    ]});
    std::fs::write(w.path("sound.ff.json"), doc.to_string()).unwrap();
    let out = w.render_doc("sound.ff.json", "imported");
    assert_placed("import-html data-media-start", &out, 4.0, &[(1.0, 3.0)]);
}

/// Where the [`MARKERS`] land for a clip at `at` lasting `dur` on the
/// timeline, from source time `trim` at `speed`, on a `canvas`-long timeline.
fn markers_at(at: f64, dur: f64, trim: f64, speed: f64, canvas: f64) -> Intervals {
    let end = (at + dur).min(canvas);
    MARKERS
        .iter()
        .map(|(a, b)| (at + (a - trim) / speed, at + (b - trim) / speed))
        .map(|(a, b)| (a.max(at), b.min(end)))
        .filter(|(a, b)| b - a > 0.01)
        .collect()
}

#[test]
fn source_markers_land_where_trim_at_and_speed_put_them() {
    if !ffmpeg_or_skip("source_markers_land_where_trim_at_and_speed_put_them") {
        return;
    }
    let w = Work::new();
    w.marker_sources();
    let canvas = 6.0;
    // (case, source, video?, at, dur, trim, speed)
    let cases = [
        ("trim 1.5 at 1", "m44.wav", false, 1.0, 4.0, 1.5, 1.0),
        (
            "trim 0.5 at 0.5, stereo 48k",
            "m48.wav",
            false,
            0.5,
            5.0,
            0.5,
            1.0,
        ),
        (
            "trim 1.5 at 1, speed 2",
            "m44.wav",
            false,
            1.0,
            1.5,
            1.5,
            2.0,
        ),
        (
            "trim 1.5 at 0.5, speed 0.5",
            "m48.wav",
            false,
            0.5,
            5.0,
            1.5,
            0.5,
        ),
        (
            "trim 1.1 at 2 (first beep cut short)",
            "m44.wav",
            false,
            2.0,
            3.0,
            1.1,
            1.0,
        ),
        (
            "video, trim 1.5 at 1, speed 1.5",
            "mclip.mp4",
            true,
            1.0,
            3.0,
            1.5,
            1.5,
        ),
    ];
    for (i, (case, src, video, at, dur, trim, speed)) in cases.into_iter().enumerate() {
        let clip = json!({
            "id": "m", "type": if video { "video" } else { "audio" }, "src": src,
            "at": at, "dur": dur, "trim": {"in": trim}, "speed": speed
        });
        let out = w.render(&format!("m{i}"), canvas, vec![track("t", vec![clip])]);
        let expected = markers_at(at, dur, trim, speed, canvas);
        assert!(!expected.is_empty(), "{case}");
        // FFmpeg's atempo overlap-adds windows of about 60 ms of output when
        // it slows sound down, so a slowed beep may start up to one window
        // early. A wrong trim moves every beep by trim error / speed (0.2 s
        // for 0.1 s at speed 0.5), far more than that.
        let tolerance = if speed < 1.0 { 0.060 } else { TOLERANCE };
        assert_placed_within(case, &out, canvas, &expected, tolerance);
    }
}

/// RMS of each [`WINDOW`] of `samples`.
fn envelope(samples: &[f64]) -> Vec<f64> {
    samples
        .chunks(WINDOW)
        .map(|w| (w.iter().map(|x| x * x).sum::<f64>() / w.len() as f64).sqrt())
        .collect()
}

#[test]
fn a_range_render_sounds_like_the_same_span_of_the_full_render() {
    if !ffmpeg_or_skip("a_range_render_sounds_like_the_same_span_of_the_full_render") {
        return;
    }
    let w = Work::new();
    w.sources();
    // A long fade-in that a range starts inside (with trim and speed), and a
    // fade-out that a range ends inside.
    let tracks = vec![
        track(
            "t1",
            vec![audio(
                "a",
                "t44.wav",
                json!({"at": 1, "dur": 2, "trim": {"in": 1.5}, "speed": 2, "fade_in": 1}),
            )],
        ),
        track(
            "t2",
            vec![audio(
                "b",
                "t48.wav",
                json!({"at": 0.5, "dur": 3, "trim": {"in": 0.5}, "fade_out": 1, "volume": 0.5}),
            )],
        ),
    ];
    let full = decode(&w.render("full", 5.0, tracks.clone()));
    let fps = 30.0;
    for (range, from, to) in [
        ("36..", 36.0, 150.0),
        ("45..96", 45.0, 96.0),
        ("0..90", 0.0, 90.0),
    ] {
        let out = w.path(&format!("r{from}.mp4"));
        w.fastframes(&[
            "render",
            "full.ff.json",
            "-o",
            out.to_str().unwrap(),
            "--range",
            range,
        ]);
        let part = decode(&out);
        let start = (from / fps * RATE as f64).round() as usize;
        let len = ((to - from) / fps * RATE as f64).round() as usize;
        let (a, b) = (
            envelope(&part[..len.min(part.len())]),
            envelope(&full[start..start + len]),
        );
        // Each window is compared with the full render's windows up to 10 ms
        // either side: atempo may place a hard clip edge a few ms apart in
        // the two renders, while a wrong fade differs for its whole length.
        let worst = a
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let near = &b[i.saturating_sub(2)..(i + 3).min(b.len())];
                let d = near.iter().map(|y| (x - y).abs()).fold(f64::MAX, f64::min);
                (d, i)
            })
            .fold((0.0, 0), |m, d| if d.0 > m.0 { d } else { m });
        println!(
            "--range {range}: largest envelope difference {:.4} at {:.3} s",
            worst.0,
            (from / fps) + worst.1 as f64 * WINDOW as f64 / RATE as f64
        );
        assert!(
            // AAC coding noise between two encodes stays below 0.01; a fade
            // that restarts at the range start differs by over 0.05.
            worst.0 < 0.02,
            "--range {range}: envelope differs by {:.4} at timeline {:.3} s (range {:.4}, full {:.4})",
            worst.0,
            (from / fps) + worst.1 as f64 * WINDOW as f64 / RATE as f64,
            a[worst.1],
            b[worst.1]
        );
    }
}
