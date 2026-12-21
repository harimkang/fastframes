//! FFmpeg-backed media access for fastframes.
//!
//! This crate drives the `ffmpeg` and `ffprobe` command-line programs with
//! argument vectors (never through a shell): probing, sequential RGBA video
//! decoding, H.264/AAC encoding and audio mixing. It is native-only.
//!
//! Process hygiene: every spawned child is waited on in `finish`, `abort` and
//! `Drop`, and stderr is drained on a background thread so a chatty program can
//! never block on a full pipe; only the last few kilobytes are kept for error
//! messages.

#![forbid(unsafe_code)]

mod audio;
mod decode;
mod encode;
mod probe;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr};
use std::thread::JoinHandle;

pub use audio::AudioClip;
pub use decode::{source_frame_index, VideoDecoder};
pub use encode::{encode_args, EncodeConfig, Encoder};
pub use probe::{probe, MediaInfo, VideoInfo};

/// Install instructions shown when FFmpeg cannot be found.
const INSTALL_HINT: &str = "install FFmpeg (macOS: `brew install ffmpeg`; Debian/Ubuntu: \
`apt install ffmpeg`; Windows: `winget install Gyan.FFmpeg`) or pass the program path explicitly";

/// Errors from the media layer.
#[derive(Debug)]
pub enum MediaError {
    /// `ffmpeg` or `ffprobe` could not be found.
    ToolNotFound { tool: String, hint: String },
    /// `ffprobe` failed or its output could not be understood.
    Probe(String),
    /// Decoding failed.
    Decode(String),
    /// Encoding failed or its configuration is invalid.
    Encode(String),
    /// The file is in a format that is not on [`INPUT_FORMATS`], typically
    /// one that refers to other files (a playlist or a concat script).
    UnsupportedFormat(String),
    /// A process or file operation failed.
    Io(std::io::Error),
    /// The caller asked the operation to stop.
    Interrupted,
}

/// The FFmpeg demuxers an input file may use: single-file containers and raw
/// streams. Every ffprobe and ffmpeg input gets them as `-format_whitelist`,
/// so formats that read other files or URLs (HLS and DASH playlists, concat
/// scripts, image sequences, SDP, IMF and the like) are refused before they
/// can reach outside the project directory. A name matches FFmpeg's demuxer
/// name, so `mov` covers MP4, MOV and M4A and `matroska` covers MKV and WebM.
pub const INPUT_FORMATS: &str = "mov,matroska,avi,mpegts,mpeg,flv,ogg,asf,mxf,gif,ivf,m4v,\
h264,hevc,wav,w64,aiff,caf,mp3,aac,flac,ac3,eac3";

/// The input options that apply [`INPUT_FORMATS`]; they go before `-i`.
pub(crate) fn input_format_args() -> [&'static str; 2] {
    ["-format_whitelist", INPUT_FORMATS]
}

/// Whether FFmpeg's error text says the input's format was refused by
/// [`INPUT_FORMATS`].
pub(crate) fn refused_format(stderr: &str) -> bool {
    stderr.contains("not on whitelist")
}

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaError::ToolNotFound { tool, hint } => {
                write!(f, "{tool} was not found: {hint}")
            }
            MediaError::Probe(m) => write!(f, "probe failed: {m}"),
            MediaError::Decode(m) => write!(f, "decode failed: {m}"),
            MediaError::Encode(m) => write!(f, "encode failed: {m}"),
            MediaError::UnsupportedFormat(m) => write!(f, "unsupported media format: {m}"),
            MediaError::Io(e) => write!(f, "i/o error: {e}"),
            MediaError::Interrupted => write!(f, "interrupted"),
        }
    }
}

impl std::error::Error for MediaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MediaError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for MediaError {
    fn from(e: std::io::Error) -> Self {
        MediaError::Io(e)
    }
}

/// Locations of the FFmpeg programs.
#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Tools {
    /// Finds `ffmpeg` and `ffprobe`. An explicit path must name an existing
    /// file; otherwise the program is looked up on `PATH`.
    pub fn locate(ffmpeg: Option<&Path>, ffprobe: Option<&Path>) -> Result<Tools, MediaError> {
        Ok(Tools {
            ffmpeg: locate_one("ffmpeg", ffmpeg)?,
            ffprobe: locate_one("ffprobe", ffprobe)?,
        })
    }
}

fn locate_one(name: &str, explicit: Option<&Path>) -> Result<PathBuf, MediaError> {
    let not_found = || MediaError::ToolNotFound {
        tool: name.to_string(),
        hint: INSTALL_HINT.to_string(),
    };
    if let Some(p) = explicit {
        return if p.is_file() {
            Ok(p.to_path_buf())
        } else {
            Err(not_found())
        };
    }
    let path = std::env::var_os("PATH").ok_or_else(not_found)?;
    for dir in std::env::split_paths(&path) {
        for file in [name.to_string(), format!("{name}.exe")] {
            let candidate = dir.join(file);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(not_found())
}

/// A path made safe to hand to FFmpeg as a file name: relative paths become
/// absolute, so a name such as `-odd:name.mp4` can never be parsed as an option
/// or as a `protocol:` prefix.
pub(crate) fn safe_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// How much of a program's stderr is kept for error messages.
const STDERR_KEEP: usize = 8 * 1024;

/// Drains a child's stderr on a background thread, keeping the last
/// [`STDERR_KEEP`] bytes.
pub(crate) struct StderrDrain {
    handle: Option<JoinHandle<Vec<u8>>>,
}

impl StderrDrain {
    pub(crate) fn spawn(mut stderr: ChildStderr) -> StderrDrain {
        let handle = std::thread::spawn(move || {
            let mut tail: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        tail.extend_from_slice(&buf[..n]);
                        if tail.len() > STDERR_KEEP {
                            let excess = tail.len() - STDERR_KEEP;
                            tail.drain(..excess);
                        }
                    }
                }
            }
            tail
        });
        StderrDrain {
            handle: Some(handle),
        }
    }

    /// Waits for the stream to end (the child must have exited or been killed)
    /// and returns the trimmed tail as text.
    pub(crate) fn finish(&mut self) -> String {
        match self.handle.take().map(JoinHandle::join) {
            Some(Ok(bytes)) => String::from_utf8_lossy(&bytes).trim().to_string(),
            _ => String::new(),
        }
    }
}

/// Kills a child (ignoring errors from one that already exited) and reaps it.
pub(crate) fn kill_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}
