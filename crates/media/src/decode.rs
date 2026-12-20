//! Sequential RGBA video decoding.
//!
//! Limitations: HDR sources are not tone-mapped; FFmpeg's default conversion
//! to RGBA is used, so HDR footage looks flat. Rotation metadata is applied by
//! FFmpeg's auto-rotate, matching the displayed size reported by `probe`.

use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::Duration;

use fastframes_doc::time::{Fps, Ticks};

use crate::{
    input_format_args, kill_and_wait, safe_path, MediaError, StderrDrain, Tools, VideoInfo,
};

/// Index of the source frame shown at `source_time`:
/// `floor(time * fps)` in exact integer math (negative times give 0).
pub fn source_frame_index(info: &VideoInfo, source_time: Ticks) -> u64 {
    Fps {
        num: info.fps_num,
        den: info.fps_den,
    }
    .frame_of(source_time)
}

/// How far before a wanted frame decoding starts when seeking (see
/// [`VideoDecoder::open`]).
pub const SEEK_MARGIN_SECONDS: u64 = 10;

/// `units / per_frame` frame durations as seconds with six decimals,
/// rounded down.
fn frame_seconds(info: &VideoInfo, units: u64, per_frame: u64) -> String {
    let micros = units as u128 * info.fps_den as u128 * 1_000_000
        / (info.fps_num as u128 * per_frame as u128);
    format!("{}.{:06}", micros / 1_000_000, micros % 1_000_000)
}

/// The input seek (`-ss` before `-i`) and output discard (`-ss` after `-i`)
/// that make frame `start` the first frame out. The input seek goes to a
/// frame boundary up to the margin earlier; the discard point is a quarter
/// frame into the wanted frame, so rounding can neither keep the frame
/// before it nor drop it.
///
/// A container without an index ([`VideoInfo::indexed`] false) gets no
/// input seek: FFmpeg could land past the wanted frame there, so it decodes
/// from the start and discards everything before `start`.
fn seek_points(info: &VideoInfo, start: u64) -> (Option<String>, Option<String>) {
    if !info.indexed {
        let discard = (start > 0).then(|| frame_seconds(info, start * 4 + 1, 4));
        return (None, discard);
    }
    let margin_frames = (SEEK_MARGIN_SECONDS as u128 * info.fps_num as u128)
        .div_ceil(info.fps_den as u128)
        .min(u64::MAX as u128) as u64;
    let margin = start.min(margin_frames);
    let from = start - margin;
    let input = (from > 0).then(|| frame_seconds(info, from, 1));
    let discard = (margin > 0).then(|| frame_seconds(info, margin * 4 + 1, 4));
    (input, discard)
}

/// Reads RGBA frames in order at the source's average frame rate.
///
/// The pipe is read on a helper thread that hands whole frames over, so a
/// caller waiting for a frame can stop when asked
/// ([`read_or_stop`](Self::read_or_stop)) even while FFmpeg has not written
/// anything yet, as when a long source is decoded from its start.
pub struct VideoDecoder {
    child: Child,
    frames: Receiver<Chunk>,
    stderr: StderrDrain,
    frame_len: usize,
    next_index: u64,
    done: bool,
    reaped: bool,
}

/// What the reader thread hands over.
enum Chunk {
    Frame(Vec<u8>),
    /// End of the pipe, after `filled` bytes of an unfinished frame.
    End {
        filled: usize,
    },
    Failed(std::io::Error),
}

/// How often a waiting [`VideoDecoder::read_or_stop`] looks at its flag.
const STOP_POLL: Duration = Duration::from_millis(50);

/// Reads `frame_len`-byte frames from `stdout` until the pipe ends or the
/// receiver is gone.
fn read_frames(mut stdout: ChildStdout, frame_len: usize, to: SyncSender<Chunk>) {
    loop {
        let mut frame = vec![0u8; frame_len];
        let mut filled = 0;
        while filled < frame_len {
            match stdout.read(&mut frame[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let _ = to.send(Chunk::Failed(e));
                    return;
                }
            }
        }
        if filled < frame_len {
            let _ = to.send(Chunk::End { filled });
            return;
        }
        if to.send(Chunk::Frame(frame)).is_err() {
            return;
        }
    }
}

impl VideoDecoder {
    /// Starts decoding at `start_frame`.
    ///
    /// Seeking is decode-and-discard: in an indexed container the input is
    /// opened up to [`SEEK_MARGIN_SECONDS`] before the frame (`-ss` before
    /// `-i`, which goes to the keyframe before that point) and the frames in
    /// between are decoded and dropped by timestamp (`-ss` after `-i`), so
    /// the first frame read is exactly frame `start_frame` of a sequential
    /// decode however far apart the keyframes are. Containers without an
    /// index (MPEG-TS and the like) are decoded from the start instead,
    /// which is slower but exact for the same reason.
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
        let (input_seek, discard) = seek_points(info, start_frame);
        if let Some(at) = input_seek {
            cmd.arg("-ss").arg(at);
        }
        cmd.args(input_format_args()).arg("-i").arg(safe_path(path));
        if let Some(at) = discard {
            cmd.arg("-ss").arg(at);
        }
        cmd.args(["-map", "0:v:0", "-an", "-sn", "-dn"])
            .arg("-vf")
            .arg(format!("fps={}/{}", info.fps_num, info.fps_den))
            .args(["-pix_fmt", "rgba", "-f", "rawvideo", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = StderrDrain::spawn(child.stderr.take().expect("piped stderr"));
        let frame_len = info.width as usize * info.height as usize * 4;
        // One frame waits in the channel while the next is read: the same
        // read-ahead as a pipe buffer, bounded.
        let (to, frames) = sync_channel(1);
        std::thread::spawn(move || read_frames(stdout, frame_len, to));
        Ok(VideoDecoder {
            child,
            frames,
            stderr,
            frame_len,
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
        static NEVER: AtomicBool = AtomicBool::new(false);
        self.read_or_stop(&NEVER)
    }

    /// [`read`](Self::read), but gives up with [`MediaError::Interrupted`]
    /// once `stop` is set, without waiting for FFmpeg; the decoder is then
    /// finished (dropping it stops FFmpeg).
    pub fn read_or_stop(&mut self, stop: &AtomicBool) -> Result<Option<Vec<u8>>, MediaError> {
        if self.done {
            return Ok(None);
        }
        let chunk = loop {
            if stop.load(Ordering::SeqCst) {
                self.done = true;
                return Err(MediaError::Interrupted);
            }
            match self.frames.recv_timeout(STOP_POLL) {
                Ok(chunk) => break chunk,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break Chunk::End { filled: 0 },
            }
        };
        let filled = match chunk {
            Chunk::Frame(frame) => {
                self.next_index += 1;
                return Ok(Some(frame));
            }
            Chunk::Failed(e) => {
                self.done = true;
                return Err(MediaError::Io(e));
            }
            Chunk::End { filled } => filled,
        };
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
