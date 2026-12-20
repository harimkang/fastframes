//! `fastframes hash`: a SHA-256 per rendered frame, for regression tests.

use fastframes_render::FrameCache;
use serde_json::json;

use crate::args::HashArgs;
use crate::assets::{render_frames, DiskAssets};
use crate::cmd_frame::ensure_frames;
use crate::load::{self, sha256_hex};
use crate::output::{Failure, Outcome};

pub fn run(args: &HashArgs) -> Result<Outcome, Failure> {
    let loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    let renderer = load::prepare(&loaded)?;
    let renderer = &renderer;
    let total = ensure_frames(renderer)?;
    let (from, to) = match &args.frames {
        Some(spec) => parse_range(spec, total)?,
        None => (0, total),
    };
    let frames: Vec<u64> = (from..to).collect();

    let mut assets = DiskAssets::new();
    assets.load_images(renderer.scene(), &loaded.loader)?;
    let mut cache = FrameCache::new(!args.no_cache);
    let mut hashes: Vec<(u64, String)> = Vec::with_capacity(frames.len());
    render_frames(
        renderer,
        &mut assets,
        &loaded.loader,
        &frames,
        &mut cache,
        |frame, image| {
            hashes.push((frame, sha256_hex(&image.rgba)));
            Ok(())
        },
    )?;

    let human: String = hashes.iter().map(|(f, h)| format!("{f} {h}\n")).collect();
    let list: Vec<_> = hashes
        .iter()
        .map(|(f, h)| json!({"frame": f, "sha256": h}))
        .collect();
    Ok(Outcome::ok(json!({"ok": true, "frames": list}), human))
}

/// `a..b`, `a..`, `..b` or `..` as a half-open range inside `0..total`.
fn parse_range(spec: &str, total: u64) -> Result<(u64, u64), Failure> {
    let bad = || {
        Failure::Usage(format!(
            "--frames \"{spec}\" is not a range: write it as a..b (half-open, e.g. 0..30)"
        ))
    };
    let (a, b) = spec.split_once("..").ok_or_else(bad)?;
    let number = |s: &str, default: u64| -> Result<u64, Failure> {
        if s.is_empty() {
            Ok(default)
        } else {
            s.parse().map_err(|_| bad())
        }
    };
    let (from, to) = (number(a, 0)?, number(b, total)?);
    if from >= to || to > total {
        return Err(Failure::Usage(format!(
            "--frames {from}..{to} is outside the scene's frames 0..{total} (or empty)"
        )));
    }
    Ok((from, to))
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges_are_half_open_and_may_omit_either_end() {
        assert_eq!(parse_range("2..5", 10).unwrap(), (2, 5));
        assert_eq!(parse_range("..5", 10).unwrap(), (0, 5));
        assert_eq!(parse_range("3..", 10).unwrap(), (3, 10));
        assert_eq!(parse_range("..", 10).unwrap(), (0, 10));
        assert!(parse_range("5..5", 10).is_err());
        assert!(parse_range("5..2", 10).is_err());
        assert!(parse_range("0..11", 10).is_err());
        assert!(parse_range("x", 10).is_err());
        assert!(parse_range("a..3", 10).is_err());
    }
}
