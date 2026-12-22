//! `fastframes hash`: a SHA-256 per rendered frame, for regression tests.

use serde_json::json;

use crate::args::HashArgs;
use crate::cmd_frame::ensure_frames;
use crate::html::{default_pages, HtmlOptions};
use crate::load::{self, sha256_hex};
use crate::output::{Failure, Outcome};
use crate::pipeline::Pipeline;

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
        Some(spec) => parse_range("--frames", spec, total)?,
        None => (0, total),
    };
    let frames: Vec<u64> = (from..to).collect();

    let workers = args.workers.map_or(1, |n| n as usize);
    let pages = args
        .html_pages
        .map_or(default_pages(workers), |n| n as usize);
    let mut html = HtmlOptions::from_args(&args.html, pages, !args.no_cache)?;
    html.browsers = args.html_browsers.unwrap_or(1) as usize;
    let mut pipeline = Pipeline::new(renderer, &loaded.loader, workers, !args.no_cache, html)?;
    let mut hashes: Vec<(u64, String)> = Vec::with_capacity(frames.len());
    let cancel = pipeline.html_cancel();
    let run = pipeline.run(
        &frames,
        cancel,
        |frame, image| {
            hashes.push((frame, sha256_hex(&image.rgba)));
            Ok(())
        },
        |_| {},
    );
    let warnings = pipeline.html_warnings(args.json);
    run?;

    let human: String = hashes.iter().map(|(f, h)| format!("{f} {h}\n")).collect();
    let list: Vec<_> = hashes
        .iter()
        .map(|(f, h)| json!({"frame": f, "sha256": h}))
        .collect();
    Ok(Outcome::ok(
        json!({"ok": true, "frames": list, "warnings": warnings}),
        human,
    ))
}

/// `a..b`, `a..`, `..b` or `..` as a half-open range inside `0..total`;
/// `flag` names the option in error messages.
pub fn parse_range(flag: &str, spec: &str, total: u64) -> Result<(u64, u64), Failure> {
    let bad = || {
        Failure::Usage(format!(
            "{flag} \"{spec}\" is not a range: write it as a..b (half-open, e.g. 0..30)"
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
            "{flag} {from}..{to} is outside the scene's frames 0..{total} (or empty)"
        )));
    }
    Ok((from, to))
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges_are_half_open_and_may_omit_either_end() {
        assert_eq!(parse_range("--frames", "2..5", 10).unwrap(), (2, 5));
        assert_eq!(parse_range("--frames", "..5", 10).unwrap(), (0, 5));
        assert_eq!(parse_range("--frames", "3..", 10).unwrap(), (3, 10));
        assert_eq!(parse_range("--frames", "..", 10).unwrap(), (0, 10));
        assert!(parse_range("--frames", "5..5", 10).is_err());
        assert!(parse_range("--frames", "5..2", 10).is_err());
        assert!(parse_range("--frames", "0..11", 10).is_err());
        assert!(parse_range("--frames", "x", 10).is_err());
        assert!(parse_range("--frames", "a..3", 10).is_err());
    }
}
