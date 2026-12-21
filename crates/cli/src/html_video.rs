//! Pictures of the videos in html pages, decoded with FFmpeg (see
//! `fastframes_web::video`).
//!
//! Each clip is decoded by one FFmpeg process shared by every tab, in
//! order, through the same [`VideoDecoder`] as the native video layer, so
//! both show the same pictures for the same clip. Tabs ask for pictures in
//! roughly increasing order (each takes every k-th frame of the run), so a
//! picture decoded on the way to a later one is kept until a tab asks for
//! it, in a window bounded in bytes that gives up pictures already handed
//! out first; a picture before the window, or far after it, restarts the
//! decoder there. Over all clips at most [`TOTAL_BYTES`] are held: the
//! clips used longest ago give up their pictures and their decoder first.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fastframes_media::{probe, Tools, VideoDecoder, VideoInfo};
use fastframes_web::{ClipInfo, VideoFrames};

/// Bytes of decoded pictures kept per clip, at most (at least
/// [`MIN_WINDOW`] pictures are kept whatever their size).
pub const WINDOW_BYTES: usize = 128 << 20;

/// Bytes of decoded pictures kept over all clips, beyond which the clips
/// used longest ago are let go.
pub const TOTAL_BYTES: usize = 256 << 20;

/// Pictures kept per clip, at least.
const MIN_WINDOW: usize = 4;

/// Frames a running decoder reads ahead rather than restarting.
const SKIP_AHEAD: u64 = 60;

/// Decodes the clips of html pages.
pub struct MediaFrames {
    tools: Tools,
    clips: Mutex<HashMap<PathBuf, Arc<Clip>>>,
    window_bytes: usize,
    total_bytes: usize,
    /// Counts uses, to tell which clip was used longest ago.
    clock: AtomicU64,
}

struct Clip {
    described: Result<(VideoInfo, ClipInfo), String>,
    state: Mutex<ClipState>,
    /// [`MediaFrames::clock`] at its last use.
    used: AtomicU64,
}

#[derive(Default)]
struct ClipState {
    decoder: Option<VideoDecoder>,
    /// The pictures decoded last, by index, and whether they were handed
    /// out.
    window: BTreeMap<u64, (Arc<Vec<u8>>, bool)>,
    /// The number of pictures, once a decoder reached the end.
    count: Option<u64>,
    /// Decoders started so far.
    opens: u64,
    /// The most pictures held at once.
    peak: usize,
}

/// What a run decoded, for `--stats`-like reporting and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeStats {
    /// Decoders started, over all clips.
    pub opens: u64,
    /// The most bytes of pictures any clip held at once.
    pub peak_bytes: usize,
}

impl MediaFrames {
    pub fn new(tools: Tools) -> MediaFrames {
        MediaFrames::with_budget(tools, WINDOW_BYTES, TOTAL_BYTES)
    }

    /// With `window_bytes` of pictures kept per clip and `total_bytes` over
    /// all clips.
    pub fn with_budget(tools: Tools, window_bytes: usize, total_bytes: usize) -> MediaFrames {
        MediaFrames {
            tools,
            clips: Mutex::new(HashMap::new()),
            window_bytes,
            total_bytes,
            clock: AtomicU64::new(0),
        }
    }

    fn clip(&self, file: &Path) -> Arc<Clip> {
        let mut clips = self.clips.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = clips.get(file) {
            return c.clone();
        }
        let described = describe(&self.tools, file);
        let clip = Arc::new(Clip {
            described,
            state: Mutex::new(ClipState::default()),
            used: AtomicU64::new(0),
        });
        clips.insert(file.to_path_buf(), clip.clone());
        clip
    }

    /// Decoders started and the largest window held, over all clips.
    pub fn stats(&self) -> DecodeStats {
        let clips = self.clips.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = DecodeStats::default();
        for c in clips.values() {
            let st = c.state.lock().unwrap_or_else(|e| e.into_inner());
            out.opens += st.opens;
            if let Ok((info, _)) = &c.described {
                let bytes = st.peak * info.width as usize * info.height as usize * 4;
                out.peak_bytes = out.peak_bytes.max(bytes);
            }
        }
        out
    }
}

fn describe(tools: &Tools, file: &Path) -> Result<(VideoInfo, ClipInfo), String> {
    let media = probe(tools, file).map_err(|e| format!("FFmpeg cannot read it ({e})"))?;
    let video = media
        .video
        .ok_or_else(|| "it has no video stream".to_string())?;
    if video.width == 0 || video.height == 0 || video.fps_num == 0 || video.fps_den == 0 {
        return Err("its video has no size or frame rate".to_string());
    }
    let info = ClipInfo {
        width: video.width,
        height: video.height,
        fps_num: video.fps_num,
        fps_den: video.fps_den,
        duration: video.duration,
    };
    Ok((video, info))
}

impl VideoFrames for MediaFrames {
    fn info(&self, file: &Path) -> Result<ClipInfo, String> {
        self.clip(file).described.clone().map(|(_, info)| info)
    }

    fn frame(&self, file: &Path, index: u64) -> Result<Arc<Vec<u8>>, String> {
        let clip = self.clip(file);
        let (video, _) = clip.described.as_ref().map_err(Clone::clone)?;
        let frame_len = video.width as usize * video.height as usize * 4;
        let keep = (self.window_bytes / frame_len.max(1)).max(MIN_WINDOW);
        clip.used
            .store(self.clock.fetch_add(1, Ordering::SeqCst), Ordering::SeqCst);
        let picture = {
            let mut st = clip.state.lock().unwrap_or_else(|e| e.into_inner());
            st.fetch(&self.tools, file, video, index, keep)
        };
        self.trim(&clip);
        picture
    }
}

impl MediaFrames {
    /// Lets the clips used longest ago (other than `current`) give up
    /// their pictures and decoder while all clips hold more than
    /// the total budget. A clip in use by another tab is left alone.
    fn trim(&self, current: &Arc<Clip>) {
        let clips: Vec<Arc<Clip>> = {
            let clips = self.clips.lock().unwrap_or_else(|e| e.into_inner());
            clips.values().cloned().collect()
        };
        let held = |c: &Clip, st: &ClipState| match &c.described {
            Ok((v, _)) => st.window.len() * v.width as usize * v.height as usize * 4,
            Err(_) => 0,
        };
        let mut total = 0;
        let mut others = Vec::new();
        for c in &clips {
            if let Ok(st) = c.state.try_lock() {
                let bytes = held(c, &st);
                total += bytes;
                if !Arc::ptr_eq(c, current) && bytes > 0 {
                    others.push((c.used.load(Ordering::SeqCst), c.clone()));
                }
            }
        }
        others.sort_by_key(|(used, _)| *used);
        for (_, c) in others {
            if total <= self.total_bytes {
                break;
            }
            if let Ok(mut st) = c.state.try_lock() {
                total -= held(&c, &st);
                st.window.clear();
                st.decoder = None;
            }
        }
    }
}

impl ClipState {
    fn serve(&mut self, index: u64) -> Arc<Vec<u8>> {
        let (p, served) = self.window.get_mut(&index).expect("just decoded");
        *served = true;
        p.clone()
    }

    fn fetch(
        &mut self,
        tools: &Tools,
        file: &Path,
        video: &VideoInfo,
        index: u64,
        keep: usize,
    ) -> Result<Arc<Vec<u8>>, String> {
        let mut index = match self.count {
            Some(n) if n > 0 => index.min(n - 1),
            _ => index,
        };
        loop {
            if let Some((p, served)) = self.window.get_mut(&index) {
                *served = true;
                return Ok(p.clone());
            }
            let positioned = self.decoder.as_ref().is_some_and(|d| {
                let next = d.next_index();
                next <= index && index - next <= SKIP_AHEAD
            });
            if !positioned {
                // Start half a window early: other tabs, a little behind
                // this one, ask for those next.
                let from = index.saturating_sub(keep as u64 / 2);
                self.decoder = Some(
                    VideoDecoder::open(tools, file, video, from)
                        .map_err(|e| format!("FFmpeg cannot decode it ({e})"))?,
                );
                self.opens += 1;
            }
            let decoder = self.decoder.as_mut().expect("a decoder");
            loop {
                let at = decoder.next_index();
                match decoder
                    .read()
                    .map_err(|e| format!("FFmpeg cannot decode it ({e})"))?
                {
                    Some(rgba) => {
                        self.window.insert(at, (Arc::new(rgba), false));
                        // Drop pictures already handed out, then the oldest
                        // ones; never the one asked for.
                        while self.window.len() > keep {
                            let victim = self
                                .window
                                .iter()
                                .find(|(i, (_, served))| *served && **i != index)
                                .or_else(|| self.window.iter().find(|(i, _)| **i != index))
                                .map(|(i, _)| *i);
                            match victim {
                                Some(i) => self.window.remove(&i),
                                None => break,
                            };
                        }
                        self.peak = self.peak.max(self.window.len());
                        if at == index {
                            return Ok(self.serve(index));
                        }
                    }
                    None => {
                        // The stream ended before `index`: the last picture
                        // stays on, as on a video played to its end.
                        self.decoder = None;
                        if at == 0 {
                            return Err("it has no pictures".to_string());
                        }
                        self.count = Some(at);
                        index = at - 1;
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A stand-in for ffmpeg that writes 1x1 RGBA pictures `[i, 0, 0, 255]`
    /// for i from the frame its last `-ss` names (at 10 fps) up to 99.
    fn counting_tools(dir: &Path) -> Tools {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-ffmpeg");
        std::fs::write(
            &path,
            "#!/bin/sh\nstart=0\nwhile [ $# -gt 0 ]; do\n\
             if [ \"$1\" = \"-ss\" ]; then start=$(awk \"BEGIN{print int($2*10)}\"); fi\n\
             shift\ndone\ni=$start\nwhile [ $i -lt 100 ]; do\n\
             printf \"\\\\$(printf %03o $i)\\\\000\\\\000\\\\377\"\ni=$((i+1))\ndone\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Tools {
            ffmpeg: path.clone(),
            ffprobe: path,
        }
    }

    fn info() -> VideoInfo {
        VideoInfo {
            width: 1,
            height: 1,
            fps_num: 10,
            fps_den: 1,
            duration: 10.0,
            // Decoded from the start and discarded up to the frame: the
            // fake honours the one `-ss` that then comes.
            indexed: false,
        }
    }

    #[test]
    fn tabs_share_one_decoder_and_a_bounded_window() {
        let dir = std::env::temp_dir().join(format!("fastframes-hv-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tools = counting_tools(&dir);
        let file = dir.join("x.mp4");
        let mut st = ClipState::default();
        let keep = 8;
        // Four tabs, each taking every fourth frame, a little out of step.
        let mut order = Vec::new();
        for round in 0..25u64 {
            for tab in [1u64, 0, 3, 2] {
                order.push(round * 4 + tab);
            }
        }
        for i in order {
            let p = st.fetch(&tools, &file, &info(), i, keep).unwrap();
            assert_eq!(p.as_slice(), &[i as u8, 0, 0, 255], "picture {i}");
        }
        assert_eq!(st.opens, 1, "one decoder for every tab");
        assert!(st.peak <= keep, "{} pictures held", st.peak);
        // Past the end: the last picture.
        let p = st.fetch(&tools, &file, &info(), 150, keep).unwrap();
        assert_eq!(p.as_slice(), &[99, 0, 0, 255]);
        // Before the window: the decoder starts again there.
        let p = st.fetch(&tools, &file, &info(), 3, keep).unwrap();
        assert_eq!(p.as_slice(), &[3, 0, 0, 255]);
        assert_eq!(st.opens, 2);
        assert!(st.peak <= keep);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clips_used_longest_ago_give_up_their_pictures() {
        let dir = std::env::temp_dir().join(format!("fastframes-hv-trim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tools = counting_tools(&dir);
        // Four pictures (16 bytes) per clip, six (24 bytes) over all.
        let frames = MediaFrames::with_budget(tools, 16, 24);
        for name in ["a.mp4", "b.mp4"] {
            let v = info();
            let clip = ClipInfo {
                width: 1,
                height: 1,
                fps_num: 10,
                fps_den: 1,
                duration: 10.0,
            };
            frames.clips.lock().unwrap().insert(
                dir.join(name),
                Arc::new(Clip {
                    described: Ok((v, clip)),
                    state: Mutex::new(ClipState::default()),
                    used: AtomicU64::new(0),
                }),
            );
        }
        let held = |name: &str| {
            let clips = frames.clips.lock().unwrap();
            let st = clips[&dir.join(name)].state.lock().unwrap();
            (st.window.len(), st.decoder.is_some())
        };
        for i in 0..6 {
            let p = frames.frame(&dir.join("a.mp4"), i).unwrap();
            assert_eq!(p.as_slice(), &[i as u8, 0, 0, 255]);
        }
        assert_eq!(held("a.mp4"), (4, true));
        for i in 0..3 {
            frames.frame(&dir.join("b.mp4"), i).unwrap();
        }
        // b's pictures and a's would make 7 > 6: a, used longest ago, goes.
        assert_eq!(held("a.mp4"), (0, false));
        assert_eq!(held("b.mp4").0, 3);
        // And comes back when asked for.
        let p = frames.frame(&dir.join("a.mp4"), 5).unwrap();
        assert_eq!(p.as_slice(), &[5, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
