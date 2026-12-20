//! Sequential RGBA video decoding.
//!
//! Limitations: HDR sources are not tone-mapped; FFmpeg's default conversion
//! to RGBA is used, so HDR footage looks flat. Rotation metadata is applied by
//! FFmpeg's auto-rotate, matching the displayed size reported by `probe`.

use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

use fastframes_doc::time::{Fps, Ticks};

use crate::{kill_and_wait, safe_path, MediaError, StderrDrain, Tools, VideoInfo};

/// Index of the source frame shown at `source_time`:
/// `floor(time * fps)` in exact integer math (negative times give 0).
pub fn source_frame_index(info: &VideoInfo, source_time: Ticks) -> u64 {
    Fps {
        num: info.fps_num,
        den: info.fps_den,
    }
    .frame_of(source_time)
}

/// Reads RGBA frames in order at the source's average frame rate.
pub struct VideoDecoder {
    child: Child,
    stdout: ChildStdout,
    stderr: StderrDrain,
    frame_len: usize,
    next_index: u64,
    done: bool,
    reaped: bool,
}

impl VideoDecoder {
    /// Starts decoding at `start_frame` (seeking with `-ss` before `-i`).
    pub fn open(
        tools: &Tools,
        path: &Path,
        info: &VideoInfo,
        start_frame: u64,
    ) -> Result<Self, MediaError> {
        if info.width == 0 || info.height == 0 || info.fps_num == 0 || info.fps_den == 0 {
            return Err(MediaError::Decode("invalid video description".to_string()));
        }
        let mut cmd = Command::new(&tools.ffmpeg);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
        if start_frame > 0 {
            // start_frame * den / num seconds, in exact integer microseconds.
            let micros =
                start_frame as u128 * info.fps_den as u128 * 1_000_000 / info.fps_num as u128;
            cmd.arg("-ss")
                .arg(format!("{}.{:06}", micros / 1_000_000, micros % 1_000_000));
        }
        cmd.arg("-i")
            .arg(safe_path(path))
            .args(["-map", "0:v:0", "-an", "-sn", "-dn"])
            .arg("-vf")
            .arg(format!("fps={}/{}", info.fps_num, info.fps_den))
            .args(["-pix_fmt", "rgba", "-f", "rawvideo", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = StderrDrain::spawn(child.stderr.take().expect("piped stderr"));
        Ok(VideoDecoder {
            child,
            stdout,
            stderr,
            frame_len: info.width as usize * info.height as usize * 4,
            next_index: start_frame,
            done: false,
            reaped: false,
        })
    }

    /// Index of the frame the next [`read`](Self::read) returns.
    pub fn next_index(&self) -> u64 {
        self.next_index
    }

    /// Reads the next frame as unpremultiplied RGBA (`width * height * 4`
    /// bytes), or `None` at the end of the stream. A truncated frame or a
    /// failing FFmpeg is a [`MediaError::Decode`].
    pub fn read(&mut self) -> Result<Option<Vec<u8>>, MediaError> {
        if self.done {
            return Ok(None);
        }
        let mut frame = vec![0u8; self.frame_len];
        let mut filled = 0;
        while filled < self.frame_len {
            match self.stdout.read(&mut frame[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.done = true;
                    return Err(MediaError::Io(e));
                }
            }
        }
        if filled == self.frame_len {
            self.next_index += 1;
            return Ok(Some(frame));
        }
        // End of stream: reap the process and report how it went.
        self.done = true;
        let status = self.child.wait()?;
        self.reaped = true;
        let tail = self.stderr.finish();
        if filled != 0 {
            return Err(MediaError::Decode(format!(
                "truncated frame {} ({filled} of {} bytes){}",
                self.next_index,
                self.frame_len,
                suffix(&tail)
            )));
        }
        if !status.success() {
            return Err(MediaError::Decode(format!(
                "ffmpeg exited with {status}{}",
                suffix(&tail)
            )));
        }
        Ok(None)
    }
}

fn suffix(tail: &str) -> String {
    if tail.is_empty() {
        String::new()
    } else {
        format!(": {tail}")
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        if !self.reaped {
            kill_and_wait(&mut self.child);
            self.stderr.finish();
        }
    }
}
