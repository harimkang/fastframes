//! Integration tests against the real FFmpeg programs. Each test that needs
//! them returns early with a note when they are not installed, or fails when
//! `FASTFRAMES_REQUIRE_FFMPEG=1` (or `FASTFRAMES_REQUIRE_ALL=1`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use fastframes_doc::time::{Fps, Ticks, TICKS_PER_SECOND};
use fastframes_media::{
    probe, source_frame_index, AudioClip, EncodeConfig, Encoder, MediaError, Tools, VideoDecoder,
    VideoInfo,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fastframes-media-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tools() -> Option<Tools> {
    match Tools::locate(None, None) {
        Ok(t) => Some(t),
        Err(e) => {
            let required = ["FASTFRAMES_REQUIRE_FFMPEG", "FASTFRAMES_REQUIRE_ALL"]
                .iter()
                .any(|v| std::env::var_os(v).is_some_and(|v| v == "1"));
            if required {
                panic!("FFmpeg is required (FASTFRAMES_REQUIRE_FFMPEG=1 or FASTFRAMES_REQUIRE_ALL=1) but was not found: {e}");
            }
            eprintln!("skipping: ffmpeg/ffprobe not available ({e})");
            None
        }
    }
}

/// 2 s, 320x240, 30 fps `testsrc2` with a sine track.
fn make_source(tools: &Tools, dir: &TempDir) -> PathBuf {
    let out = dir.path("source.mp4");
    let status = Command::new(&tools.ffmpeg)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=2",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
        .args([
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    out
}

fn red_frames(w: u32, h: u32) -> Vec<u8> {
    [255u8, 0, 0, 255].repeat((w * h) as usize)
}

fn config(output: PathBuf, audio: Vec<AudioClip>) -> EncodeConfig {
    EncodeConfig {
        width: 64,
        height: 64,
        fps: Fps { num: 30, den: 1 },
        output,
        crf: 20,
        preset: "fast".to_string(),
        audio,
        frames: 30,
    }
}

#[cfg(unix)]
fn fake_tool(dir: &TempDir, script: &str) -> Tools {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.path("fake-ffmpeg");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Executing a file that another thread's fork still holds open for writing
    // fails with ETXTBSY (26); run the script once, retrying, so it is ready.
    for _ in 0..100 {
        match Command::new(&path)
            .stdin(std::process::Stdio::null())
            .output()
        {
            Err(e) if e.raw_os_error() == Some(26) => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => break,
        }
    }
    Tools {
        ffmpeg: path.clone(),
        ffprobe: path,
    }
}

#[test]
fn probe_reports_video_and_audio() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    let info = probe(&t, &src).unwrap();
    assert!(
        (info.duration - 2.0).abs() < 0.1,
        "duration {}",
        info.duration
    );
    let v = info.video.expect("video stream");
    assert_eq!((v.width, v.height, v.fps_num, v.fps_den), (320, 240, 30, 1));
    assert!(info.has_audio);
}

#[test]
fn probe_audio_only_has_no_video() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let wav = dir.path("tone.wav");
    let status = Command::new(&t.ffmpeg)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=1"])
        .arg(&wav)
        .status()
        .unwrap();
    assert!(status.success());
    let info = probe(&t, &wav).unwrap();
    assert!(info.video.is_none());
    assert!(info.has_audio);
}

#[test]
fn probe_errors() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let missing = probe(&t, &dir.path("nope.mp4"));
    assert!(
        matches!(missing, Err(MediaError::Probe(ref m)) if !m.is_empty()),
        "{missing:?}"
    );
    let text = dir.path("note.txt");
    std::fs::write(&text, "this is not media").unwrap();
    let bad = probe(&t, &text);
    assert!(
        matches!(bad, Err(MediaError::Probe(ref m)) if !m.is_empty()),
        "{bad:?}"
    );
}

#[test]
fn decoder_reads_every_frame() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    let info = probe(&t, &src).unwrap().video.unwrap();
    let mut dec = VideoDecoder::open(&t, &src, &info, 0).unwrap();
    assert_eq!(dec.next_index(), 0);
    let mut n = 0;
    while let Some(frame) = dec.read().unwrap() {
        assert_eq!(frame.len(), 320 * 240 * 4);
        n += 1;
    }
    assert_eq!(n, 60);
    assert_eq!(dec.next_index(), 60);
    assert!(dec.read().unwrap().is_none());
}

#[test]
fn decoder_seeks_to_start_frame() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    let info = probe(&t, &src).unwrap().video.unwrap();
    let mut dec = VideoDecoder::open(&t, &src, &info, 30).unwrap();
    assert_eq!(dec.next_index(), 30);
    let mut n = 0;
    while dec.read().unwrap().is_some() {
        n += 1;
    }
    assert_eq!(n, 30);
}

#[test]
fn seeked_frames_match_the_sequential_decode() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    let info = probe(&t, &src).unwrap().video.unwrap();
    let mut all = VideoDecoder::open(&t, &src, &info, 0).unwrap();
    let mut frame30 = None;
    for i in 0..31 {
        let f = all.read().unwrap().unwrap();
        if i == 30 {
            frame30 = Some(f);
        }
    }
    let mut seeked = VideoDecoder::open(&t, &src, &info, 30).unwrap();
    assert!(seeked.read().unwrap().unwrap() == frame30.unwrap());
}

#[test]
fn dropping_a_decoder_midway_does_not_hang() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    let info = probe(&t, &src).unwrap().video.unwrap();
    let mut dec = VideoDecoder::open(&t, &src, &info, 0).unwrap();
    assert!(dec.read().unwrap().is_some());
    drop(dec);
}

#[cfg(unix)]
#[test]
fn a_decoder_waiting_for_its_first_frame_stops_when_asked() {
    // Decoding a long source from its start can take minutes before the
    // first frame; a stop request must not wait for it.
    static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let dir = TempDir::new();
    // The warm-up run has no arguments and must not wait.
    let t = fake_tool(&dir, "[ $# -eq 0 ] && exit 0\nexec sleep 30");
    let info = VideoInfo {
        width: 320,
        height: 240,
        fps_num: 30,
        fps_den: 1,
        duration: 10.0,
        indexed: false,
    };
    let mut dec = VideoDecoder::open(&t, Path::new("x.ts"), &info, 0).unwrap();
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        STOP.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let started = std::time::Instant::now();
    let result = dec.read_or_stop(&STOP);
    assert!(matches!(result, Err(MediaError::Interrupted)), "{result:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    drop(dec);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[cfg(unix)]
#[test]
fn partial_frame_is_a_decode_error() {
    let dir = TempDir::new();
    let t = fake_tool(&dir, "printf 'abcdefghij'");
    let info = VideoInfo {
        width: 320,
        height: 240,
        fps_num: 30,
        fps_den: 1,
        duration: 10.0,
        indexed: false,
    };
    let mut dec = VideoDecoder::open(&t, Path::new("x.mp4"), &info, 0).unwrap();
    assert!(matches!(dec.read(), Err(MediaError::Decode(_))));
}

#[test]
fn source_frame_index_is_exact() {
    let info = VideoInfo {
        width: 320,
        height: 240,
        fps_num: 30,
        fps_den: 1,
        duration: 10.0,
        indexed: false,
    };
    assert_eq!(source_frame_index(&info, Ticks(TICKS_PER_SECOND)), 30);
    assert_eq!(source_frame_index(&info, Ticks(TICKS_PER_SECOND - 1)), 29);
    assert_eq!(source_frame_index(&info, Ticks(-5)), 0);
    let ntsc = VideoInfo {
        fps_num: 30000,
        fps_den: 1001,
        ..info
    };
    // Frame 30 of 30000/1001 starts at exactly 1.001 s.
    let t30 = Ticks(TICKS_PER_SECOND * 1001 / 1000);
    assert_eq!(source_frame_index(&ntsc, t30), 30);
    assert_eq!(source_frame_index(&ntsc, Ticks(t30.0 - 1)), 29);
}

#[test]
fn tool_not_found_has_install_hint() {
    let err = Tools::locate(Some(Path::new("/nonexistent/ffmpeg")), None).unwrap_err();
    match err {
        MediaError::ToolNotFound { tool, hint } => {
            assert_eq!(tool, "ffmpeg");
            assert!(hint.contains("brew install ffmpeg"), "{hint}");
            assert!(hint.contains("apt install ffmpeg"), "{hint}");
            assert!(hint.contains("winget install Gyan.FFmpeg"), "{hint}");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn encodes_solid_frames_without_audio() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let out = dir.path("out.mp4");
    let mut enc = Encoder::start(&t, &config(out.clone(), vec![])).unwrap();
    let frame = red_frames(64, 64);
    for _ in 0..30 {
        enc.write_frame(&frame).unwrap();
    }
    enc.finish().unwrap();
    let info = probe(&t, &out).unwrap();
    let v = info.video.unwrap();
    assert_eq!((v.width, v.height), (64, 64));
    assert!(
        (info.duration - 1.0).abs() < 0.1,
        "duration {}",
        info.duration
    );
    assert!(!info.has_audio);
}

#[test]
fn encodes_with_an_audio_clip() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    let out = dir.path("out.mp4");
    let clip = AudioClip {
        path: src,
        start: 0.25,
        duration: 0.5,
        trim_in: 0.5,
        speed: 1.0,
        volume: 0.8,
        fade_in: 0.1,
        fade_out: 0.1,
        skip: 0.0,
    };
    let mut enc = Encoder::start(&t, &config(out.clone(), vec![clip])).unwrap();
    let frame = red_frames(64, 64);
    for _ in 0..30 {
        enc.write_frame(&frame).unwrap();
    }
    enc.finish().unwrap();
    let info = probe(&t, &out).unwrap();
    assert!(info.has_audio);
    assert!(
        (info.duration - 1.0).abs() < 0.15,
        "duration {}",
        info.duration
    );
}

#[test]
fn odd_dimensions_are_rejected_before_spawning() {
    // The tool path does not exist: the error must come from validation.
    let t = Tools {
        ffmpeg: PathBuf::from("/nonexistent/ffmpeg"),
        ffprobe: PathBuf::from("/nonexistent/ffprobe"),
    };
    let mut cfg = config(PathBuf::from("/nonexistent/out.mp4"), vec![]);
    cfg.width = 63;
    let err = Encoder::start(&t, &cfg).err().expect("must fail");
    assert!(
        matches!(&err, MediaError::Encode(m) if m.contains("even")),
        "{err:?}"
    );
    cfg.width = 64;
    cfg.height = 33;
    assert!(matches!(
        Encoder::start(&t, &cfg),
        Err(MediaError::Encode(_))
    ));
}

#[test]
fn abort_removes_the_partial_output() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let out = dir.path("out.mp4");
    let mut enc = Encoder::start(&t, &config(out.clone(), vec![])).unwrap();
    let frame = red_frames(64, 64);
    for _ in 0..5 {
        enc.write_frame(&frame).unwrap();
    }
    enc.abort();
    assert!(!out.exists());
}

#[test]
fn dropping_an_encoder_cleans_up() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let out = dir.path("out.mp4");
    let mut enc = Encoder::start(&t, &config(out.clone(), vec![])).unwrap();
    enc.write_frame(&red_frames(64, 64)).unwrap();
    drop(enc);
    assert!(!out.exists());
}

#[test]
fn wrong_frame_size_is_an_error() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let mut enc = Encoder::start(&t, &config(dir.path("out.mp4"), vec![])).unwrap();
    assert!(matches!(
        enc.write_frame(&[0u8; 10]),
        Err(MediaError::Encode(_))
    ));
    enc.abort();
}

#[cfg(unix)]
#[test]
fn writing_to_a_dead_encoder_returns_an_error_with_stderr() {
    let dir = TempDir::new();
    let t = fake_tool(&dir, "echo boom >&2\nexit 1");
    let out = dir.path("out.mp4");
    let mut cfg = config(out.clone(), vec![]);
    cfg.frames = 100_000;
    let mut enc = Encoder::start(&t, &cfg).unwrap();
    let frame = red_frames(64, 64);
    let mut failure = None;
    for _ in 0..1000 {
        if let Err(e) = enc.write_frame(&frame) {
            failure = Some(e);
            break;
        }
    }
    let err = failure.expect("a write to a dead process must fail");
    assert!(
        matches!(&err, MediaError::Encode(m) if m.contains("boom")),
        "{err:?}"
    );
    let fin = enc.finish();
    assert!(matches!(fin, Err(MediaError::Encode(_))));
    assert!(!out.exists());
}

#[test]
fn unwritable_output_fails_cleanly() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let out = dir.path("missing-dir").join("out.mp4");
    let mut cfg = config(out.clone(), vec![]);
    cfg.frames = 100_000;
    let mut enc = Encoder::start(&t, &cfg).unwrap();
    let frame = red_frames(64, 64);
    let mut error = None;
    for _ in 0..100_000 {
        if let Err(e) = enc.write_frame(&frame) {
            error = Some(e);
            break;
        }
    }
    let err = error.expect("ffmpeg cannot create the output, so writes must fail");
    assert!(
        matches!(&err, MediaError::Encode(m) if m.contains("missing-dir")),
        "{err:?}"
    );
    assert!(matches!(enc.finish(), Err(MediaError::Encode(_))));
    assert!(!out.exists());
}

fn run_ffmpeg(tools: &Tools, args: &[&str]) {
    let status = Command::new(&tools.ffmpeg)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg {args:?} failed");
}

fn read_all(dec: &mut VideoDecoder) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    while let Some(f) = dec.read().unwrap() {
        frames.push(f);
    }
    frames
}

/// Frame N from `open(.., N)` must equal frame N of a sequential decode.
fn assert_seeks_match(tools: &Tools, path: &Path, indices: &[u64]) {
    let info = probe(tools, path).unwrap().video.unwrap();
    let all = read_all(&mut VideoDecoder::open(tools, path, &info, 0).unwrap());
    assert!(all.len() > 40, "only {} frames in {path:?}", all.len());
    for &n in indices {
        let mut dec = VideoDecoder::open(tools, path, &info, n).unwrap();
        assert_eq!(dec.next_index(), n);
        let frame = dec.read().unwrap().expect("a frame after seeking");
        assert!(
            frame == all[n as usize],
            "frame {n} of {path:?} differs after seeking"
        );
    }
}

#[test]
fn seeking_is_exact_on_ntsc_matroska() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let mkv = dir.path("ntsc.mkv");
    let mkv_s = mkv.to_str().unwrap();
    run_ffmpeg(
        &t,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30000/1001:duration=3",
            "-c:v",
            "libx264",
            "-g",
            "12",
            "-pix_fmt",
            "yuv420p",
            mkv_s,
        ],
    );
    let v = probe(&t, &mkv).unwrap().video.unwrap();
    assert_eq!((v.fps_num, v.fps_den), (30000, 1001));
    assert_seeks_match(&t, &mkv, &[1, 11, 12, 13, 30, 47, 60]);
}

#[test]
fn seeking_is_exact_in_mpeg_ts_with_b_frames() {
    // MPEG-TS has no index: an input seek lands on an arbitrary packet.
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let ts = dir.path("bframes.ts");
    run_ffmpeg(
        &t,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=30:duration=14",
            "-c:v",
            "libx264",
            "-bf",
            "2",
            "-g",
            "120",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "mpegts",
            ts.to_str().unwrap(),
        ],
    );
    assert_seeks_match(&t, &ts, &[3, 37, 121, 200, 333]);
}

#[test]
fn seeking_is_exact_in_mpeg_ts_with_keyframes_further_apart_than_the_margin() {
    // One keyframe every 30 s: an input seek in a container without an index
    // lands past the wanted frame, at the next keyframe.
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let ts = dir.path("gop.ts");
    run_ffmpeg(
        &t,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x36:rate=30:duration=40",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "900",
            "-keyint_min",
            "900",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "mpegts",
            ts.to_str().unwrap(),
        ],
    );
    assert_seeks_match(&t, &ts, &[450, 700, 880, 1000]);
    // Indexed containers seek to the keyframe before the wanted frame.
    for name in ["gop.mp4", "gop.mkv"] {
        let out = dir.path(name);
        run_ffmpeg(
            &t,
            &[
                "-i",
                ts.to_str().unwrap(),
                "-c",
                "copy",
                out.to_str().unwrap(),
            ],
        );
        assert_seeks_match(&t, &out, &[450, 1000]);
    }
}

#[test]
fn a_video_stream_shorter_than_the_file_reports_its_own_duration() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = dir.path("short-video.mp4");
    run_ffmpeg(
        &t,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=30:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2.5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            src.to_str().unwrap(),
        ],
    );
    let info = probe(&t, &src).unwrap();
    assert!((info.duration - 2.5).abs() < 0.1, "{}", info.duration);
    let v = info.video.unwrap();
    assert!((v.duration - 1.0).abs() < 0.05, "video {}", v.duration);
    let a = info.audio_duration.unwrap();
    assert!((a - 2.5).abs() < 0.1, "audio {a}");
}

#[test]
fn seeking_is_exact_when_the_first_pts_is_not_zero() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = dir.path("src.mp4");
    run_ffmpeg(
        &t,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=3",
            "-c:v",
            "libx264",
            "-g",
            "10",
            "-pix_fmt",
            "yuv420p",
            src.to_str().unwrap(),
        ],
    );
    // A container-level start offset.
    let offset = dir.path("offset.mp4");
    run_ffmpeg(
        &t,
        &[
            "-itsoffset",
            "0.5",
            "-i",
            src.to_str().unwrap(),
            "-c",
            "copy",
            offset.to_str().unwrap(),
        ],
    );
    assert_seeks_match(&t, &offset, &[1, 9, 10, 30, 45, 60]);
    // A stream copy cut from the middle (starts on a keyframe, pts != 0).
    let cut = dir.path("cut.mp4");
    run_ffmpeg(
        &t,
        &[
            "-ss",
            "0.4",
            "-i",
            src.to_str().unwrap(),
            "-c",
            "copy",
            "-avoid_negative_ts",
            "make_non_negative",
            cut.to_str().unwrap(),
        ],
    );
    assert_seeks_match(&t, &cut, &[1, 9, 10, 20, 30, 45]);
}

#[test]
fn decoder_picks_the_first_video_stream() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let two = dir.path("two.mkv");
    run_ffmpeg(
        &t,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=1",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x120:rate=30:duration=1",
            "-map",
            "0:v",
            "-map",
            "1:v",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            two.to_str().unwrap(),
        ],
    );
    let info = probe(&t, &two).unwrap().video.unwrap();
    assert_eq!((info.width, info.height), (320, 240));
    let mut dec = VideoDecoder::open(&t, &two, &info, 0).unwrap();
    assert_eq!(read_all(&mut dec).len(), 30);
}

#[test]
fn a_failed_write_followed_by_drop_leaves_no_output() {
    let dir = TempDir::new();
    #[cfg(unix)]
    {
        let t = fake_tool(
            &dir,
            "echo boom >&2\ntouch \"$(for a; do :; done; echo \"$a\")\"\nexit 1",
        );
        let out = dir.path("out.mp4");
        let mut cfg = config(out.clone(), vec![]);
        cfg.frames = 100_000;
        let mut enc = Encoder::start(&t, &cfg).unwrap();
        let frame = red_frames(64, 64);
        let mut failed = false;
        for _ in 0..1000 {
            if enc.write_frame(&frame).is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed);
        // The fake process created the output before dying.
        assert!(
            out.exists(),
            "the fake tool should have left a partial file"
        );
        drop(enc);
        assert!(!out.exists());
    }
}

#[test]
fn writing_too_many_frames_is_rejected_and_keeps_the_output() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let out = dir.path("out.mp4");
    let mut cfg = config(out.clone(), vec![]);
    cfg.frames = 10;
    let mut enc = Encoder::start(&t, &cfg).unwrap();
    let frame = red_frames(64, 64);
    for _ in 0..10 {
        enc.write_frame(&frame).unwrap();
    }
    let err = enc.write_frame(&frame).unwrap_err();
    assert!(
        matches!(&err, MediaError::Encode(m) if m.contains("too many frames")),
        "{err:?}"
    );
    // The late write did not poison the encoder.
    enc.finish().unwrap();
    assert!(out.exists());
    assert_eq!(probe(&t, &out).unwrap().video.unwrap().width, 64);
}

#[test]
fn fewer_frames_than_expected_is_allowed() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let out = dir.path("out.mp4");
    let mut enc = Encoder::start(&t, &config(out.clone(), vec![])).unwrap();
    for _ in 0..5 {
        enc.write_frame(&red_frames(64, 64)).unwrap();
    }
    enc.finish().unwrap();
    assert!(out.exists());
}

#[test]
fn audio_clip_without_an_audio_stream_is_a_clear_error() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let silent = dir.path("silent.mp4");
    run_ffmpeg(
        &t,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=30:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            silent.to_str().unwrap(),
        ],
    );
    let clip = AudioClip {
        path: silent,
        start: 0.0,
        duration: 0.5,
        trim_in: 0.0,
        speed: 1.0,
        volume: 1.0,
        fade_in: 0.0,
        fade_out: 0.0,
        skip: 0.0,
    };
    let out = dir.path("out.mp4");
    let err = Encoder::start(&t, &config(out.clone(), vec![clip]))
        .err()
        .unwrap();
    assert!(
        matches!(&err, MediaError::Encode(m) if m.contains("silent.mp4") && m.contains("no audio")),
        "{err:?}"
    );
    assert!(!out.exists());
    // A missing file also names the file.
    let missing = AudioClip {
        path: dir.path("gone.wav"),
        start: 0.0,
        duration: 0.5,
        trim_in: 0.0,
        speed: 1.0,
        volume: 1.0,
        fade_in: 0.0,
        fade_out: 0.0,
        skip: 0.0,
    };
    let err = Encoder::start(&t, &config(out, vec![missing]))
        .err()
        .unwrap();
    assert!(
        matches!(&err, MediaError::Encode(m) if m.contains("gone.wav")),
        "{err:?}"
    );
}

#[test]
fn mixes_two_clips_with_speed_and_trim() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    let clip = |start: f64, duration: f64, trim_in: f64, speed: f64| AudioClip {
        path: src.clone(),
        start,
        duration,
        trim_in,
        speed,
        volume: 0.7,
        fade_in: 0.05,
        fade_out: 0.05,
        skip: 0.0,
    };
    let out = dir.path("mix.mp4");
    let cfg = config(
        out.clone(),
        vec![clip(0.0, 0.6, 0.0, 1.0), clip(0.3, 0.5, 0.5, 2.0)],
    );
    let mut enc = Encoder::start(&t, &cfg).unwrap();
    for _ in 0..30 {
        enc.write_frame(&red_frames(64, 64)).unwrap();
    }
    enc.finish().unwrap();
    let info = probe(&t, &out).unwrap();
    assert!(info.has_audio);
    assert!(
        (info.duration - 1.0).abs() < 0.15,
        "duration {}",
        info.duration
    );
}

#[test]
fn colors_survive_a_lossless_round_trip() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let out = dir.path("colors.mp4");
    let mut cfg = config(out.clone(), vec![]);
    cfg.crf = 0;
    cfg.frames = 3;
    let colors: [[u8; 3]; 3] = [[255, 0, 0], [0, 255, 0], [0, 0, 255]];
    let mut enc = Encoder::start(&t, &cfg).unwrap();
    for [r, g, b] in colors {
        enc.write_frame(&[r, g, b, 255].repeat(64 * 64)).unwrap();
    }
    enc.finish().unwrap();
    let info = probe(&t, &out).unwrap().video.unwrap();
    let mut dec = VideoDecoder::open(&t, &out, &info, 0).unwrap();
    let frames = read_all(&mut dec);
    assert_eq!(frames.len(), 3);
    for (frame, want) in frames.iter().zip(colors) {
        for px in [0usize, 64 * 32 + 32, 64 * 64 - 1] {
            for c in 0..3 {
                let got = frame[px * 4 + c] as i32;
                assert!(
                    (got - want[c] as i32).abs() <= 3,
                    "expected {want:?}, got {:?}",
                    &frame[px * 4..px * 4 + 4]
                );
            }
            assert_eq!(frame[px * 4 + 3], 255);
        }
    }
}

/// Removes a file in the current directory when dropped.
struct CwdFile(PathBuf);

impl Drop for CwdFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn awkward_relative_file_names_are_never_parsed_as_options() {
    let Some(t) = tools() else { return };
    let dir = TempDir::new();
    let src = make_source(&t, &dir);
    // Relative to the test's working directory; the unique suffix keeps
    // parallel runs apart.
    let input = PathBuf::from(format!("-odd:name-{}.mp4", std::process::id()));
    let output = PathBuf::from(format!("-odd:out-{}.mp4", std::process::id()));
    let _g1 = CwdFile(input.clone());
    let _g2 = CwdFile(output.clone());
    std::fs::copy(&src, &input).unwrap();

    let info = probe(&t, &input).unwrap();
    let v = info.video.unwrap();
    let mut dec = VideoDecoder::open(&t, &input, &v, 0).unwrap();
    assert!(dec.read().unwrap().is_some());

    let clip = AudioClip {
        path: input.clone(),
        start: 0.0,
        duration: 0.5,
        trim_in: 0.0,
        speed: 1.0,
        volume: 1.0,
        fade_in: 0.0,
        fade_out: 0.0,
        skip: 0.0,
    };
    let mut enc = Encoder::start(&t, &config(output.clone(), vec![clip])).unwrap();
    for _ in 0..30 {
        enc.write_frame(&red_frames(64, 64)).unwrap();
    }
    enc.finish().unwrap();
    assert!(output.exists());
    assert!(probe(&t, &output).unwrap().has_audio);
}
