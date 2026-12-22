//! H.264/AAC encoding from raw RGBA frames.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use fastframes_doc::time::Fps;

use crate::audio::{self, SAMPLE_RATE};
use crate::{kill_and_wait, probe, safe_path, AudioClip, MediaError, StderrDrain, Tools};

/// Encoder settings.
#[derive(Clone, Debug)]
pub struct EncodeConfig {
    /// Frame width in pixels; must be even (yuv420p).
    pub width: u32,
    /// Frame height in pixels; must be even (yuv420p).
    pub height: u32,
    pub fps: Fps,
    pub output: PathBuf,
    /// x264 constant rate factor (default 20).
    pub crf: u8,
    /// x264 preset (default `"fast"`).
    pub preset: String,
    pub audio: Vec<AudioClip>,
    /// The number of frames the render is expected to write. Writing more is
    /// an error; writing fewer (a partial range) is allowed. The audio track
    /// is padded or cut to `frames / fps` seconds.
    pub frames: u64,
}

impl EncodeConfig {
    /// A configuration with the default quality settings and no audio.
    pub fn new(width: u32, height: u32, fps: Fps, output: PathBuf, frames: u64) -> EncodeConfig {
        EncodeConfig {
            width,
            height,
            fps,
            output,
            crf: 20,
            preset: "fast".to_string(),
            audio: Vec::new(),
            frames,
        }
    }

    /// The length of the timeline in seconds, `frames / fps`.
    pub fn duration(&self) -> f64 {
        if self.fps.num == 0 {
            return 0.0;
        }
        self.frames as f64 * self.fps.den as f64 / self.fps.num as f64
    }
}

/// The x264 presets.
const PRESETS: [&str; 10] = [
    "ultrafast",
    "superfast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
    "placebo",
];

fn validate(cfg: &EncodeConfig) -> Result<(), MediaError> {
    let bad = |m: String| Err(MediaError::Encode(m));
    if cfg.width == 0 || cfg.height == 0 {
        return bad(format!("invalid frame size {}x{}", cfg.width, cfg.height));
    }
    if !cfg.width.is_multiple_of(2) || !cfg.height.is_multiple_of(2) {
        return bad(format!(
            "frame size {}x{} is not supported: yuv420p needs even width and height",
            cfg.width, cfg.height
        ));
    }
    if cfg.fps.num == 0 || cfg.fps.den == 0 {
        return bad("invalid frame rate".to_string());
    }
    if cfg.frames == 0 {
        return bad("the frame count must be positive".to_string());
    }
    if cfg.crf > 51 {
        return bad(format!("crf {} is out of range 0..=51", cfg.crf));
    }
    if !PRESETS.contains(&cfg.preset.as_str()) {
        return bad(format!(
            "unknown x264 preset {:?} (expected one of {})",
            cfg.preset,
            PRESETS.join(", ")
        ));
    }
    let total = cfg.duration();
    for (i, c) in cfg.audio.iter().enumerate() {
        let name = c.path.display();
        let fail = |what: &str| bad(format!("audio clip {i} ({name}): {what}"));
        let nonneg = |v: f64| v.is_finite() && v >= 0.0;
        if !(c.speed.is_finite() && c.speed > 0.0) {
            return fail("speed must be positive");
        }
        if !(c.duration.is_finite() && c.duration > 0.0) {
            return fail("duration must be positive");
        }
        if !nonneg(c.start) || !nonneg(c.trim_in) || !nonneg(c.fade_in) || !nonneg(c.fade_out) {
            return fail("start, trim_in and the fades must be finite and not negative");
        }
        if !(nonneg(c.skip) && c.skip < c.duration) {
            return fail("skip must be finite, not negative and shorter than the clip");
        }
        if !(c.volume.is_finite() && c.volume >= 0.0) {
            return fail("volume must be finite and not negative");
        }
        if c.start >= total {
            return fail(&format!(
                "starts at {:.3} s, at or after the end of the timeline ({total:.3} s)",
                c.start
            ));
        }
    }
    Ok(())
}

/// The FFmpeg arguments (without the program name) for `cfg`. Raw RGBA frames
/// arrive on stdin; the canvas is opaque after compositing, so FFmpeg converts
/// to yuv420p (BT.709, limited range) directly.
pub fn encode_args(cfg: &EncodeConfig) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    push(&["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    push(&["-f", "rawvideo", "-pix_fmt", "rgba"]);
    push(&["-s", &format!("{}x{}", cfg.width, cfg.height)]);
    push(&["-r", &format!("{}/{}", cfg.fps.num, cfg.fps.den)]);
    push(&["-i", "-"]);
    for clip in &cfg.audio {
        a.extend(crate::input_format_args().iter().map(|s| s.to_string()));
        a.push("-i".to_string());
        a.push(clip.path.to_string_lossy().into_owned());
    }
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    if cfg.audio.is_empty() {
        push(&["-an"]);
    } else {
        push(&[
            "-filter_complex",
            &audio::filter_graph(&cfg.audio, 1, cfg.duration()),
        ]);
        push(&["-map", "0:v", "-map", "[aout]"]);
        push(&["-c:a", "aac", "-b:a", "192k"]);
        push(&["-ar", &SAMPLE_RATE.to_string(), "-ac", "2"]);
        push(&["-t", &format!("{:.6}", cfg.duration())]);
    }
    push(&[
        "-vf",
        "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
    ]);
    push(&[
        "-c:v",
        "libx264",
        "-preset",
        &cfg.preset,
        "-crf",
        &cfg.crf.to_string(),
    ]);
    // The container is MP4 whatever the file name says.
    push(&[
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ]);
    push(&[
        "-color_range",
        "tv",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
    ]);
    a.push(cfg.output.to_string_lossy().into_owned());
    a
}

/// Streams premultiplied RGBA frames into an FFmpeg process.
pub struct Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr: StderrDrain,
    output: PathBuf,
    frame_len: usize,
    frames_expected: u64,
    frames_written: u64,
    /// Set once the process has been waited on.
    reaped: bool,
    /// Set after a failed write: the process is gone and the output is unusable.
    failure: Option<String>,
    /// Set only when `finish` succeeded; otherwise the output is removed on drop.
    succeeded: bool,
}

impl Encoder {
    /// Validates `cfg` (odd dimensions are rejected before anything is
    /// spawned) and starts FFmpeg.
    pub fn start(tools: &Tools, cfg: &EncodeConfig) -> Result<Self, MediaError> {
        validate(cfg)?;
        for (i, clip) in cfg.audio.iter().enumerate() {
            let name = clip.path.display();
            match probe(tools, &clip.path) {
                Ok(info) if info.has_audio => {}
                Ok(_) => {
                    return Err(MediaError::Encode(format!(
                        "audio clip {i}: {name} has no audio stream"
                    )))
                }
                Err(MediaError::Probe(m)) => {
                    return Err(MediaError::Encode(format!(
                        "audio clip {i}: cannot read {name}: {m}"
                    )))
                }
                Err(e) => return Err(e),
            }
        }
        // Absolute paths can never be parsed as options or protocols.
        let mut cfg = cfg.clone();
        cfg.output = safe_path(&cfg.output);
        for clip in &mut cfg.audio {
            clip.path = safe_path(&clip.path);
        }
        let cfg = &cfg;
        let mut child = Command::new(&tools.ffmpeg)
            .args(encode_args(cfg))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stderr = StderrDrain::spawn(child.stderr.take().expect("piped stderr"));
        Ok(Encoder {
            child,
            stdin: Some(stdin),
            stderr,
            output: cfg.output.clone(),
            frame_len: cfg.width as usize * cfg.height as usize * 4,
            frames_expected: cfg.frames,
            frames_written: 0,
            reaped: false,
            failure: None,
            succeeded: false,
        })
    }

    /// Writes one frame of premultiplied RGBA (`width * height * 4` bytes).
    /// A dead encoder is an [`MediaError::Encode`] carrying FFmpeg's stderr.
    pub fn write_frame(&mut self, rgba_premul: &[u8]) -> Result<(), MediaError> {
        if rgba_premul.len() != self.frame_len {
            return Err(MediaError::Encode(format!(
                "frame has {} bytes, expected {}",
                rgba_premul.len(),
                self.frame_len
            )));
        }
        if let Some(msg) = &self.failure {
            return Err(MediaError::Encode(msg.clone()));
        }
        if self.frames_written >= self.frames_expected {
            // Nothing is sent to the process, so a valid output stays valid.
            return Err(MediaError::Encode(format!(
                "too many frames: expected at most {}",
                self.frames_expected
            )));
        }
        let result = match self.stdin.as_mut() {
            Some(stdin) => stdin.write_all(rgba_premul),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        };
        match result {
            Ok(()) => {
                self.frames_written += 1;
                Ok(())
            }
            Err(e) => {
                let msg = self.collect_failure(&e);
                self.failure = Some(msg.clone());
                Err(MediaError::Encode(msg))
            }
        }
    }

    /// Closes the input, waits for FFmpeg and checks its exit status. On any
    /// failure the partial output file is removed.
    pub fn finish(mut self) -> Result<(), MediaError> {
        self.stdin = None; // closes the pipe: end of input
        if let Some(msg) = self.failure.take() {
            self.remove_output();
            return Err(MediaError::Encode(msg));
        }
        let status = self.child.wait();
        self.reaped = true;
        let tail = self.stderr.finish();
        match status {
            Ok(s) if s.success() => {
                self.succeeded = true;
                Ok(())
            }
            Ok(s) => {
                self.remove_output();
                Err(MediaError::Encode(describe(
                    &format!("ffmpeg exited with {s}"),
                    &tail,
                )))
            }
            Err(e) => {
                self.remove_output();
                Err(MediaError::Io(e))
            }
        }
    }

    /// Kills FFmpeg, waits for it and removes the output file.
    pub fn abort(mut self) {
        self.shutdown();
    }

    /// Waits briefly for the process to die on its own (a broken pipe means
    /// it is exiting), then kills it, reaps it and gathers stderr.
    fn collect_failure(&mut self, io: &std::io::Error) -> String {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut status = None;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(s)) => {
                    status = Some(s);
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        if status.is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        self.reaped = true;
        let tail = self.stderr.finish();
        let what = match status {
            Some(s) => format!("ffmpeg stopped ({s}) while writing a frame: {io}"),
            None => format!("writing a frame failed: {io}"),
        };
        describe(&what, &tail)
    }

    fn remove_output(&self) {
        let _ = std::fs::remove_file(&self.output);
    }

    fn shutdown(&mut self) {
        self.stdin = None;
        if !self.reaped {
            kill_and_wait(&mut self.child);
            self.reaped = true;
            self.stderr.finish();
        }
        self.remove_output();
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // Reached when `finish` or `abort` consumed the encoder, or when it
        // was simply dropped. The output only survives a successful `finish`.
        if !self.reaped {
            self.shutdown();
        } else if !self.succeeded {
            self.remove_output();
        }
    }
}

fn describe(what: &str, tail: &str) -> String {
    if tail.is_empty() {
        what.to_string()
    } else {
        format!("{what}: {tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(audio: Vec<AudioClip>) -> EncodeConfig {
        EncodeConfig {
            audio,
            ..EncodeConfig::new(
                1080,
                1920,
                Fps {
                    num: 30000,
                    den: 1001,
                },
                "out.mp4".into(),
                90,
            )
        }
    }

    fn clip(speed: f64) -> AudioClip {
        AudioClip {
            path: "music.wav".into(),
            start: 0.5,
            duration: 2.0,
            trim_in: 0.0,
            speed,
            volume: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            skip: 0.0,
        }
    }

    fn position(args: &[String], needle: &str) -> usize {
        args.iter()
            .position(|a| a == needle)
            .unwrap_or_else(|| panic!("missing {needle} in {args:?}"))
    }

    #[test]
    fn silent_encode_has_an_an_flag_and_orders_input_before_output() {
        let a = encode_args(&cfg(vec![]));
        assert!(a.contains(&"-an".to_string()));
        assert!(!a.contains(&"-filter_complex".to_string()));
        assert_eq!(a[..4], ["-nostdin", "-hide_banner", "-loglevel", "error"]);
        assert_eq!(a.last().unwrap(), "out.mp4");
        let raw = position(&a, "rawvideo");
        let stdin = position(&a, "-");
        assert!(raw < stdin && stdin < position(&a, "libx264"));
        assert_eq!(a[position(&a, "-s") + 1], "1080x1920");
        assert_eq!(a[position(&a, "-r") + 1], "30000/1001");
        assert_eq!(a[position(&a, "-crf") + 1], "20");
        assert_eq!(a[position(&a, "-preset") + 1], "fast");
        assert!(a.contains(&"+faststart".to_string()));
    }

    #[test]
    fn audio_encode_has_no_an_flag_and_maps_the_mix() {
        let a = encode_args(&cfg(vec![clip(1.0)]));
        assert!(!a.contains(&"-an".to_string()));
        let video_in = position(&a, "-");
        let audio_in = position(&a, "music.wav");
        assert!(video_in < audio_in, "stdin must be input 0");
        assert!(audio_in < position(&a, "-filter_complex"));
        assert!(a.contains(&"[aout]".to_string()));
        assert_eq!(a[position(&a, "-b:a") + 1], "192k");
        assert_eq!(a[position(&a, "-t") + 1], "3.003000");
        let graph = &a[position(&a, "-filter_complex") + 1];
        assert!(graph.starts_with("[1:a]"), "{graph}");
        assert!(
            !graph.contains("amix"),
            "single clip needs no amix: {graph}"
        );
    }

    #[test]
    fn extreme_speeds_chain_atempo() {
        let fast = encode_args(&cfg(vec![clip(4.0)])).join(" ");
        assert!(fast.contains("atempo=2,atempo=2"), "{fast}");
        let slow = encode_args(&cfg(vec![clip(0.25)])).join(" ");
        assert!(slow.contains("atempo=0.5,atempo=0.5"), "{slow}");
    }

    #[test]
    fn several_clips_use_amix() {
        let a = encode_args(&cfg(vec![clip(1.0), clip(1.0)]));
        let graph = &a[position(&a, "-filter_complex") + 1];
        assert!(
            graph.contains("amix=inputs=2:normalize=0:duration=longest"),
            "{graph}"
        );
        assert_eq!(a.iter().filter(|s| *s == "music.wav").count(), 2);
    }

    #[test]
    fn validation_rejects_bad_configs() {
        let mut c = cfg(vec![]);
        c.width = 1081;
        assert!(matches!(validate(&c), Err(MediaError::Encode(m)) if m.contains("even")));
        let mut c = cfg(vec![clip(0.0)]);
        assert!(validate(&c).is_err());
        c.audio[0].speed = 1.0;
        assert!(validate(&c).is_ok());
    }

    #[test]
    fn validation_covers_clip_fields_and_quality_settings() {
        let msg = |c: &EncodeConfig| match validate(c) {
            Err(MediaError::Encode(m)) => m,
            other => panic!("expected an encode error, got {other:?}"),
        };
        let with = |f: &dyn Fn(&mut AudioClip)| {
            let mut c = cfg(vec![clip(1.0)]);
            f(&mut c.audio[0]);
            c
        };
        assert!(msg(&with(&|a| a.volume = f32::NAN)).contains("volume"));
        assert!(msg(&with(&|a| a.volume = -1.0)).contains("volume"));
        assert!(msg(&with(&|a| a.fade_in = f64::INFINITY)).contains("fades"));
        assert!(msg(&with(&|a| a.fade_out = -0.1)).contains("fades"));
        assert!(msg(&with(&|a| a.start = f64::NAN)).contains("start"));
        let late = msg(&with(&|a| a.start = 3.5));
        assert!(
            late.contains("music.wav") && late.contains("end of the timeline"),
            "{late}"
        );
        let mut c = cfg(vec![]);
        c.crf = 52;
        assert!(msg(&c).contains("crf"));
        c.crf = 51;
        c.preset = "turbo".to_string();
        assert!(msg(&c).contains("preset"));
        c.preset = "placebo".to_string();
        assert!(validate(&c).is_ok());
        c.frames = 0;
        assert!(msg(&c).contains("frame count"));
    }
}
