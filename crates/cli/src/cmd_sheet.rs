//! `fastframes sheet`: a contact sheet of frames.

use fastframes_doc::{SKind, SNode, Scene, Ticks};
use fastframes_render::{frame_time, FrameCache, Image};
use serde_json::json;

use crate::args::SheetArgs;
use crate::assets::{render_frames, DiskAssets};
use crate::cmd_frame::{check_frame, ensure_frames, frame_at, save_png, visible_ids};
use crate::load;
use crate::output::{round3, Failure, Outcome};

/// Width of a cell in pixels.
const CELL_WIDTH: u32 = 360;
/// Space between cells and around the sheet.
const GUTTER: u32 = 8;
/// Most cells one sheet may hold.
const MAX_CELLS: usize = 1000;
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
    let width = columns * cell_w + (columns + 1) * GUTTER;
    let height = rows * cell_h + (rows + 1) * GUTTER;

    let mut sheet = image::RgbaImage::new(width, height);
    for px in sheet.pixels_mut() {
        *px = image::Rgba([BACKGROUND[0], BACKGROUND[1], BACKGROUND[2], 255]);
    }

    let mut assets = DiskAssets::new();
    assets.load_images(scene, &loaded.loader)?;
    let mut cache = FrameCache::new(true);
    let mut cell = 0u32;
    render_frames(
        renderer,
        &mut assets,
        &loaded.loader,
        &frames,
        &mut cache,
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
    )?;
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
        .filter_map(|a| a.keys.last())
        .map(|k| k.t.0)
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
