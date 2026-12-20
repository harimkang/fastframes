//! Integration tests against the real FFmpeg programs. Each test that needs
//! them returns early with a note when they are not installed.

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
        duration: 1.0,
    }
}

#[cfg(unix)]
fn fake_tool(dir: &TempDir, script: &str) -> Tools {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.path("fake-ffmpeg");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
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
fn partial_frame_is_a_decode_error() {
    let dir = TempDir::new();
    let t = fake_tool(&dir, "printf 'abcdefghij'");
    let info = VideoInfo {
        width: 320,
        height: 240,
        fps_num: 30,
        fps_den: 1,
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
    let mut enc = Encoder::start(&t, &config(out.clone(), vec![])).unwrap();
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
    let mut enc = Encoder::start(&t, &config(out, vec![])).unwrap();
    let frame = red_frames(64, 64);
    let mut failed = false;
    for _ in 0..1000 {
        if let Err(e) = enc.write_frame(&frame) {
            assert!(matches!(e, MediaError::Encode(_)), "{e:?}");
            failed = true;
            break;
        }
    }
    if !failed {
        assert!(enc.finish().is_err());
    }
}
