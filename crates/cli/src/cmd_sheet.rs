//! `fastframes sheet`: a contact sheet of frames.

use fastframes_doc::{SAnim, SKind, SNode, Scene, Ticks, REPEAT_FOREVER};
use fastframes_render::{frame_time, Image};
use serde_json::json;

use crate::args::SheetArgs;
use crate::cmd_frame::{check_frame, ensure_frames, frame_at, save_png, visible_ids};
use crate::html::HtmlOptions;
use crate::load;
use crate::output::{round3, Failure, Outcome};
use crate::pipeline::Pipeline;

/// Width of a cell in pixels.
const CELL_WIDTH: u32 = 360;
/// Space between cells and around the sheet.
const GUTTER: u32 = 8;
/// Most cells one sheet may hold.
const MAX_CELLS: usize = 1000;
/// Largest sheet side, in pixels.
const MAX_SHEET_SIDE: u64 = 32768;
/// Largest sheet area, in pixels (400 MiB of RGBA).
const MAX_SHEET_PIXELS: u64 = 100_000_000;
/// Sheet background, `#111111`.
const BACKGROUND: [u8; 3] = [0x11, 0x11, 0x11];

pub fn run(args: &SheetArgs) -> Result<Outcome, Failure> {
    let loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    let renderer = load::prepare(&loaded)?;
    let renderer = &renderer;
    let scene = renderer.scene();
    ensure_frames(renderer)?;

    let frames: Vec<u64> = match &args.at {
        Some(times) => {
            if times.len() > MAX_CELLS {
                return Err(Failure::Usage(format!(
                    "--at lists {} times; a sheet holds at most {MAX_CELLS} cells",
                    times.len()
                )));
            }
            let mut v = Vec::new();
            for &t in times {
                let f = frame_at(renderer, t)?;
                check_frame(renderer, f)?;
                v.push(f);
            }
            v
        }
        None => thin(default_frames(scene), args.count as usize),
    };

    let (sw, sh) = (scene.canvas.width, scene.canvas.height);
    let cell_w = CELL_WIDTH;
    let cell_h = ((CELL_WIDTH as u64 * sh as u64 + sw as u64 / 2) / sw as u64).max(1) as u32;
    let columns = args.columns;
    let rows = (frames.len() as u32).div_ceil(columns).max(1);
    let (width, height) = sheet_size(columns, rows, cell_w, cell_h)?;

    let mut sheet = image::RgbaImage::new(width, height);
    for px in sheet.pixels_mut() {
        *px = image::Rgba([BACKGROUND[0], BACKGROUND[1], BACKGROUND[2], 255]);
    }

    let pages = args.html_pages.unwrap_or(1) as usize;
    let mut html = HtmlOptions::from_args(&args.html, pages, !args.no_cache)?;
    html.browsers = args.html_browsers.unwrap_or(1) as usize;
    let mut pipeline = Pipeline::new(renderer, &loaded.loader, 1, !args.no_cache, html)?;
    let mut cell = 0u32;
    let cancel = pipeline.html_cancel();
    let run = pipeline.run(
        &frames,
        cancel,
        |_, shot| {
            let (col, row) = (cell % columns, cell / columns);
            let x0 = GUTTER + col * (cell_w + GUTTER);
            let y0 = GUTTER + row * (cell_h + GUTTER);
            let small = box_downscale(shot, cell_w, cell_h);
            for y in 0..cell_h {
                for x in 0..cell_w {
                    let i = ((y * cell_w + x) * 4) as usize;
                    let a = small[i + 3] as u32;
                    // Premultiplied over the opaque sheet background.
                    let mut out = [0u8, 0, 0, 255];
                    for c in 0..3 {
                        let bg = BACKGROUND[c] as u32;
                        out[c] =
                            (small[i + c] as u32 + (bg * (255 - a) + 127) / 255).min(255) as u8;
                    }
                    sheet.put_pixel(x0 + x, y0 + y, image::Rgba(out));
                }
            }
            cell += 1;
            Ok(())
        },
        |_| {},
    );
    let warnings = pipeline.html_warnings(args.json);
    run?;
    save_png(&args.output, &sheet)?;

    let fps = scene.canvas.fps;
    let mut cells = Vec::new();
    let mut lines = String::new();
    for (i, &f) in frames.iter().enumerate() {
        let time = round3(frame_time(fps, f).seconds());
        let visible = visible_ids(renderer, f);
        lines.push_str(&format!(
            "cell {i}: {time:.3}s (frame {f}): {}\n",
            visible.join(", ")
        ));
        cells.push(json!({"cell": i, "time": time, "frame": f, "visible": visible}));
    }
    let human = format!(
        "{}\nwrote {} ({width}x{height})\n",
        lines.trim_end(),
        args.output.display()
    );
    Ok(Outcome::ok(
        json!({
            "ok": true,
            "output": args.output.display().to_string(),
            "width": width,
            "height": height,
            "columns": columns,
            "cells": cells,
            "warnings": warnings,
        }),
        human,
    ))
}

/// The settled sample of each top-level clip as frame numbers, ascending and
/// without duplicates.
///
/// "Settled" is halfway between the end of the clip's own animations and the
/// end of the clip (the middle of the clip when it has none, or when they
/// run to its end): the entrance is over and the exit has not started.
fn default_frames(scene: &Scene) -> Vec<u64> {
    let fps = scene.canvas.fps;
    let last = scene.frames.saturating_sub(1);
    let mut frames: Vec<u64> = scene
        .tracks
        .iter()
        .flat_map(|t| &t.nodes)
        .filter(|n| !matches!(n.kind, SKind::Audio(_)))
        .map(|n| fps.frame_of(settled(n)).min(last))
        .collect();
    frames.sort_unstable();
    frames.dedup();
    frames
}

fn settled(node: &SNode) -> Ticks {
    let len = node.end.0 - node.start.0;
    let anim_end = node
        .common
        .anims
        .iter()
        .filter_map(|a| anim_end(a, len))
        .max()
        .unwrap_or(0)
        .clamp(0, len);
    let offset = if anim_end >= len {
        len / 2
    } else {
        anim_end + (len - anim_end) / 2
    };
    Ticks(node.start.0 + offset)
}

/// When `a` stops changing, in clip time: its last key, or the end of its
/// last play when it repeats (the clip's end, `len`, when it repeats
/// forever), or the end of a wiggle.
fn anim_end(a: &SAnim, len: i64) -> Option<i64> {
    if let Some(w) = &a.wiggle {
        return Some(w.start.0.saturating_add(w.dur.0));
    }
    let (first, last) = (a.keys.first()?.t.0, a.keys.last()?.t.0);
    let span = last - first;
    Some(match a.repeat {
        Some(_) if span <= 0 => last,
        Some(REPEAT_FOREVER) => len,
        Some(n) => last.saturating_add(span.saturating_mul(i64::from(n))),
        None => last,
    })
}

/// Keeps `count` entries of an ascending list, evenly spread and always
/// including the first and the last.
fn thin(frames: Vec<u64>, count: usize) -> Vec<u64> {
    let n = frames.len();
    if n <= count {
        return frames;
    }
    if count == 1 {
        return vec![frames[0]];
    }
    (0..count)
        .map(|i| frames[(i * (n - 1) + (count - 1) / 2) / (count - 1)])
        .collect()
}

/// The sheet's size in pixels, refused (a usage error) when a side is above
/// [`MAX_SHEET_SIDE`] or the area above [`MAX_SHEET_PIXELS`].
fn sheet_size(columns: u32, rows: u32, cell_w: u32, cell_h: u32) -> Result<(u32, u32), Failure> {
    let side = |n: u32, cell: u32| n as u64 * cell as u64 + (n as u64 + 1) * GUTTER as u64;
    let (width, height) = (side(columns, cell_w), side(rows, cell_h));
    if width > MAX_SHEET_SIDE || height > MAX_SHEET_SIDE || width * height > MAX_SHEET_PIXELS {
        return Err(Failure::Usage(format!(
            "the sheet would be {width}x{height} pixels; at most {MAX_SHEET_SIDE} per side and \
             {MAX_SHEET_PIXELS} in all are supported: use fewer cells (--count, --at) or more --columns"
        )));
    }
    Ok((width as u32, height as u32))
}

/// Scales premultiplied RGBA8 to `dw` x `dh` by averaging the source pixels
/// each destination pixel covers (a box filter). Returns premultiplied
/// RGBA8.
fn box_downscale(src: &Image, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh) = (src.width as u64, src.height as u64);
    let (dw64, dh64) = (dw as u64, dh as u64);
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for dy in 0..dh64 {
        let y0 = dy * sh / dh64;
        let y1 = ((dy + 1) * sh).div_ceil(dh64).max(y0 + 1).min(sh);
        for dx in 0..dw64 {
            let x0 = dx * sw / dw64;
            let x1 = ((dx + 1) * sw).div_ceil(dw64).max(x0 + 1).min(sw);
            let mut sum = [0u64; 4];
            let mut n = 0u64;
            for y in y0..y1 {
                let row = (y * sw) as usize * 4;
                for x in x0..x1 {
                    let i = row + x as usize * 4;
                    for (s, v) in sum.iter_mut().zip(&src.rgba[i..i + 4]) {
                        *s += *v as u64;
                    }
                    n += 1;
                }
            }
            if n == 0 {
                continue;
            }
            let o = ((dy * dw64 + dx) * 4) as usize;
            for (dst, s) in out[o..o + 4].iter_mut().zip(sum) {
                *dst = ((s + n / 2) / n) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thin_keeps_first_and_last_and_spreads_evenly() {
        let v: Vec<u64> = (0..10).collect();
        assert_eq!(thin(v.clone(), 10), v);
        assert_eq!(thin(v.clone(), 1), vec![0]);
        let t = thin(v.clone(), 4);
        assert_eq!(t.len(), 4);
        assert_eq!((t[0], t[3]), (0, 9));
        assert!(t.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(thin(v.clone(), 2), vec![0, 9]);
    }

    struct NoFiles;

    impl fastframes_doc::Loader for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("no file {path}"))
        }

        fn media_duration(&self, _: &str, _: fastframes_doc::MediaKind) -> Option<f64> {
            None
        }
    }

    /// The settled time, in seconds, of a 4 s rect with `anim`.
    fn settled_at(anim: &str) -> f64 {
        let json = format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 100, "height": 100, "fps": 30, "background": "#000000"}},
                "tracks": [{{"id": "t", "clips": [{{"type": "rect", "id": "r", "dur": 4,
                    "fill": "#ffffff", "animate": [{anim}]}}]}}]}}"##
        );
        let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
        let (scene, report) =
            fastframes_doc::build_scene(&raw, &fastframes_doc::BindInputs::default(), &NoFiles);
        let scene = scene.unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
        let t = settled(&scene.tracks[0].nodes[0]);
        t.0 as f64 / fastframes_doc::TICKS_PER_SECOND as f64
    }

    #[test]
    fn settled_waits_for_every_play_of_a_repeat() {
        let once = r#"{"prop": "box.x", "from": 0, "to": 10, "dur": 1}"#;
        assert_eq!(settled_at(once), 2.5);
        // Two plays end at 2 s.
        let twice = r#"{"prop": "box.x", "from": 0, "to": 10, "dur": 1, "repeat": 1}"#;
        assert_eq!(settled_at(twice), 3.0);
        // Playing forever runs to the end of the clip.
        let forever = r#"{"prop": "box.x", "from": 0, "to": 10, "dur": 1, "repeat": "forever"}"#;
        assert_eq!(settled_at(forever), 2.0);
        // More plays than fit also run to the end.
        let many = r#"{"prop": "box.x", "from": 0, "to": 10, "dur": 1, "repeat": 100}"#;
        assert_eq!(settled_at(many), 2.0);
    }

    #[test]
    fn settled_waits_for_a_wiggle_to_end() {
        let shake = r#"{"prop": "box.x", "wiggle": {"amp": 5, "freq": 3}, "dur": 3}"#;
        assert_eq!(settled_at(shake), 3.5);
        // Without `dur` it shakes until the clip ends.
        let forever = r#"{"prop": "box.x", "wiggle": {"amp": 5, "freq": 3}, "at": 1}"#;
        assert_eq!(settled_at(forever), 2.0);
    }

    #[test]
    fn box_downscale_averages_and_keeps_flat_colors() {
        let src = Image {
            width: 4,
            height: 4,
            rgba: [10u8, 20, 30, 255].repeat(16),
        };
        assert_eq!(box_downscale(&src, 2, 2), [10u8, 20, 30, 255].repeat(4));
        // Half black, half white columns average to mid gray.
        let mut rgba = Vec::new();
        for _ in 0..2 {
            for x in 0..2 {
                let v = if x == 0 { 0 } else { 255 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let src = Image {
            width: 2,
            height: 2,
            rgba,
        };
        let out = box_downscale(&src, 1, 1);
        assert_eq!(out, vec![128, 128, 128, 255]);
    }
}
