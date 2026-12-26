//! Audio mixing: one `-filter_complex` graph for all clips.

/// Output sample rate of the mixed track.
pub(crate) const SAMPLE_RATE: u32 = 48_000;

/// One audio clip placed on the timeline. Times are in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioClip {
    /// Source file (any file with an audio stream, including video files).
    pub path: std::path::PathBuf,
    /// Where the clip starts on the timeline.
    pub start: f64,
    /// How long the clip plays on the timeline (after the speed change).
    pub duration: f64,
    /// Source offset in seconds.
    pub trim_in: f64,
    /// Playback speed (1.0 = normal).
    pub speed: f64,
    pub volume: f32,
    pub fade_in: f64,
    pub fade_out: f64,
    /// Seconds cut from the start of the clip after it is shaped (trimmed,
    /// sped up, faded): a render of a frame range that starts inside the
    /// clip plays exactly that part of it, mid-fade included. `start` is
    /// where the remaining part starts; `duration`, `trim_in` and the fades
    /// still describe the whole clip.
    pub skip: f64,
}

/// Formats a number for a filter argument: fixed precision, no trailing zeros.
fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// The `atempo` factors that realize `speed`; each factor stays in 0.5..=2.
pub(crate) fn atempo_factors(speed: f64) -> Vec<f64> {
    let mut factors = Vec::new();
    let mut s = speed;
    while s > 2.0 {
        factors.push(2.0);
        s /= 2.0;
    }
    while s < 0.5 {
        factors.push(0.5);
        s *= 2.0;
    }
    if (s - 1.0).abs() > 1e-9 {
        factors.push(s);
    }
    factors
}

/// Timestamps counted from the samples themselves: the chain's audio is
/// contiguous, so sample `N` is at `N / SR` whatever the filters before it
/// did to the timestamps (a mid-frame `atrim`, `atempo`, or `adelay`, which
/// prepends silence but keeps the first frame's timestamp, so the delayed
/// audio would overlap the silence and land at the clip's start minus its
/// delay, and a mix of such streams can get corrupt timestamps).
const RESTAMP: &str = "asetpts=N/SR/TB";

/// The filter chain of one clip, from input `[input:a]` to output `[label]`.
/// Each step that may move timestamps is followed by [`RESTAMP`], so every
/// clip leaves the chain starting at 0 (plus its delay) with gapless
/// timestamps, whatever the source's own start time, rate or layout.
fn clip_chain(clip: &AudioClip, input: usize, label: &str) -> String {
    let mut f: Vec<String> = vec![
        format!(
            "atrim=start={}:duration={}",
            num(clip.trim_in),
            num(clip.duration * clip.speed)
        ),
        RESTAMP.to_string(),
        format!("aformat=sample_rates={SAMPLE_RATE}:channel_layouts=stereo"),
    ];
    let factors = atempo_factors(clip.speed);
    for factor in &factors {
        f.push(format!("atempo={}", num(*factor)));
    }
    if !factors.is_empty() {
        f.push(RESTAMP.to_string());
    }
    if (clip.volume - 1.0).abs() > f32::EPSILON {
        f.push(format!("volume={}", num(clip.volume as f64)));
    }
    if clip.fade_in > 0.0 {
        f.push(format!("afade=t=in:st=0:d={}", num(clip.fade_in)));
    }
    if clip.fade_out > 0.0 {
        let st = (clip.duration - clip.fade_out).max(0.0);
        f.push(format!(
            "afade=t=out:st={}:d={}",
            num(st),
            num(clip.fade_out)
        ));
    }
    if clip.skip > 0.0 {
        f.push(format!("atrim=start={}", num(clip.skip)));
        f.push(RESTAMP.to_string());
    }
    let delay_ms = (clip.start * 1000.0).round() as i64;
    if delay_ms > 0 {
        f.push(format!("adelay={delay_ms}:all=1"));
        f.push(RESTAMP.to_string());
    }
    format!("[{input}:a]{}[{label}]", f.join(","))
}

/// Builds the audio filter graph. Clip `i` reads FFmpeg input `first_input + i`.
/// The graph ends in `[aout]`, padded to `duration` seconds.
pub(crate) fn filter_graph(clips: &[AudioClip], first_input: usize, duration: f64) -> String {
    let mut parts: Vec<String> = clips
        .iter()
        .enumerate()
        .map(|(i, c)| clip_chain(c, first_input + i, &format!("a{i}")))
        .collect();
    let pad = format!("apad=whole_dur={}", num(duration));
    if clips.len() == 1 {
        parts.push(format!("[a0]{pad}[aout]"));
    } else {
        let inputs: String = (0..clips.len()).map(|i| format!("[a{i}]")).collect();
        // The mix is restamped before the pad. When an input ends, amix can
        // (depending on when it learns of the end; seen with FFmpeg 9.1) emit
        // the rest of its frames with no timestamp, and the silence apad adds
        // after such a stream is dropped: the track ends where the last clip
        // does instead of lasting the timeline.
        parts.push(format!(
            "{inputs}amix=inputs={}:normalize=0:duration=longest,{RESTAMP},{pad}[aout]",
            clips.len()
        ));
    }
    parts.join(";")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> AudioClip {
        AudioClip {
            path: "a.wav".into(),
            start: 1.5,
            duration: 2.0,
            trim_in: 0.25,
            speed: 1.0,
            volume: 0.5,
            fade_in: 0.1,
            fade_out: 0.2,
            skip: 0.0,
        }
    }

    #[test]
    fn tempo_is_chained_outside_the_supported_range() {
        assert_eq!(atempo_factors(1.0), Vec::<f64>::new());
        assert_eq!(atempo_factors(1.5), vec![1.5]);
        assert_eq!(atempo_factors(4.0), vec![2.0, 2.0]);
        assert_eq!(atempo_factors(0.25), vec![0.5, 0.5]);
        assert_eq!(atempo_factors(8.0), vec![2.0, 2.0, 2.0]);
        assert_eq!(atempo_factors(3.0), vec![2.0, 1.5]);
    }

    #[test]
    fn clip_chain_orders_the_filters() {
        let g = filter_graph(&[clip()], 1, 5.0);
        assert_eq!(
            g,
            "[1:a]atrim=start=0.25:duration=2,asetpts=N/SR/TB,\
aformat=sample_rates=48000:channel_layouts=stereo,volume=0.5,afade=t=in:st=0:d=0.1,\
afade=t=out:st=1.8:d=0.2,adelay=1500:all=1,asetpts=N/SR/TB[a0];[a0]apad=whole_dur=5[aout]"
        );
    }

    #[test]
    fn speed_widens_the_trimmed_source_span() {
        let mut c = clip();
        c.speed = 4.0;
        let g = filter_graph(&[c], 1, 5.0);
        assert!(g.contains("atrim=start=0.25:duration=8"), "{g}");
        assert!(g.contains("atempo=2,atempo=2,asetpts=N/SR/TB"), "{g}");
    }

    #[test]
    fn several_clips_are_mixed_without_normalization() {
        let g = filter_graph(&[clip(), clip()], 1, 5.0);
        assert!(g.contains("[1:a]") && g.contains("[2:a]"), "{g}");
        // The mix is restamped before the pad: amix can emit frames with no
        // timestamp, and padding after those is lost.
        assert!(
            g.ends_with(
                "[a0][a1]amix=inputs=2:normalize=0:duration=longest,\
asetpts=N/SR/TB,apad=whole_dur=5[aout]"
            ),
            "{g}"
        );
    }

    #[test]
    fn a_skipped_start_is_cut_after_the_fades() {
        let mut c = clip();
        c.skip = 0.5;
        let g = filter_graph(&[c], 1, 5.0);
        assert!(
            g.contains(
                "afade=t=out:st=1.8:d=0.2,atrim=start=0.5,asetpts=N/SR/TB,adelay=1500:all=1"
            ),
            "{g}"
        );
    }

    #[test]
    fn numbers_are_trimmed() {
        assert_eq!(num(2.0), "2");
        assert_eq!(num(0.1), "0.1");
        assert_eq!(num(-0.0), "0");
    }
}
