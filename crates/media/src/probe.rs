//! `ffprobe` wrapper.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::{safe_path, MediaError, Tools};

/// The primary video stream of a file.
///
/// `width` and `height` are the displayed size: when the file carries a
/// 90/270 degree rotation, they are already swapped, because the decoder lets
/// FFmpeg auto-rotate and so produces frames of this size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// Average frame rate numerator.
    pub fps_num: u32,
    /// Average frame rate denominator.
    pub fps_den: u32,
}

/// What `ffprobe` knows about a media file.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    /// Container duration in seconds.
    pub duration: f64,
    /// `None` for audio-only files (and for cover art, which is not video).
    pub video: Option<VideoInfo>,
    pub has_audio: bool,
}

/// Probes `path`. A missing file or a file that is not media is a
/// [`MediaError::Probe`] carrying ffprobe's message.
pub fn probe(tools: &Tools, path: &Path) -> Result<MediaInfo, MediaError> {
    let output = Command::new(&tools.ffprobe)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-i",
        ])
        .arg(safe_path(path))
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        let msg = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(MediaError::Probe(if msg.is_empty() {
            format!("ffprobe exited with {}", output.status)
        } else {
            msg
        }));
    }
    let json: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| MediaError::Probe(format!("unreadable ffprobe output: {e}")))?;
    parse(&json)
}

fn parse(json: &Value) -> Result<MediaInfo, MediaError> {
    let streams = json["streams"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let has_audio = streams.iter().any(|s| s["codec_type"] == "audio");
    let video_stream = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
    let video = video_stream.map(parse_video).transpose()?;

    let duration = json["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| {
            streams
                .iter()
                .filter_map(|s| s["duration"].as_str().and_then(|d| d.parse::<f64>().ok()))
                .reduce(f64::max)
        })
        .ok_or_else(|| MediaError::Probe("the file has no known duration".to_string()))?;
    Ok(MediaInfo {
        duration,
        video,
        has_audio,
    })
}

fn parse_video(stream: &Value) -> Result<VideoInfo, MediaError> {
    let width = stream["width"].as_u64().unwrap_or(0) as u32;
    let height = stream["height"].as_u64().unwrap_or(0) as u32;
    if width == 0 || height == 0 {
        return Err(MediaError::Probe(
            "video stream has no dimensions".to_string(),
        ));
    }
    let (fps_num, fps_den) = ["avg_frame_rate", "r_frame_rate"]
        .iter()
        .filter_map(|k| stream[*k].as_str().and_then(parse_rate))
        .next()
        .ok_or_else(|| MediaError::Probe("video stream has no frame rate".to_string()))?;
    let (width, height) = if rotation(stream).rem_euclid(180) == 90 {
        (height, width)
    } else {
        (width, height)
    };
    Ok(VideoInfo {
        width,
        height,
        fps_num,
        fps_den,
    })
}

/// Parses `"30000/1001"` into a non-degenerate rate.
fn parse_rate(s: &str) -> Option<(u32, u32)> {
    let (n, d) = s.split_once('/')?;
    let (n, d) = (n.trim().parse::<u32>().ok()?, d.trim().parse::<u32>().ok()?);
    (n > 0 && d > 0).then_some((n, d))
}

/// Rotation in degrees from display-matrix side data or the legacy `rotate` tag.
fn rotation(stream: &Value) -> i64 {
    if let Some(list) = stream["side_data_list"].as_array() {
        for side in list {
            if let Some(r) = side["rotation"].as_f64() {
                return r.round() as i64;
            }
        }
    }
    stream["tags"]["rotate"]
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_must_be_positive() {
        assert_eq!(parse_rate("30000/1001"), Some((30000, 1001)));
        assert_eq!(parse_rate("0/0"), None);
        assert_eq!(parse_rate("25"), None);
    }

    #[test]
    fn rotated_streams_report_displayed_size() {
        let json: Value = serde_json::from_str(
            r#"{"streams":[{"codec_type":"video","width":1920,"height":1080,
                "avg_frame_rate":"30/1","side_data_list":[{"rotation":-90}]}],
                "format":{"duration":"1.5"}}"#,
        )
        .unwrap();
        let info = parse(&json).unwrap();
        let v = info.video.unwrap();
        assert_eq!((v.width, v.height), (1080, 1920));
        assert!(!info.has_audio);
    }

    #[test]
    fn falls_back_to_the_real_frame_rate() {
        let json: Value = serde_json::from_str(
            r#"{"streams":[{"codec_type":"video","width":4,"height":4,
                "avg_frame_rate":"0/0","r_frame_rate":"24/1"}],
                "format":{"duration":"1"}}"#,
        )
        .unwrap();
        let v = parse(&json).unwrap().video.unwrap();
        assert_eq!((v.fps_num, v.fps_den), (24, 1));
    }

    #[test]
    fn cover_art_is_not_video() {
        let json: Value = serde_json::from_str(
            r#"{"streams":[{"codec_type":"audio"},
                {"codec_type":"video","width":9,"height":9,"avg_frame_rate":"0/0",
                 "disposition":{"attached_pic":1}}],
                "format":{"duration":"3"}}"#,
        )
        .unwrap();
        let info = parse(&json).unwrap();
        assert!(info.video.is_none());
        assert!(info.has_audio);
    }
}
