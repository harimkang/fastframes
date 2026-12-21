//! `fastframes frame`: render one frame to a PNG.

use std::path::Path;

use fastframes_doc::Ticks;
use fastframes_render::{frame_time, Image, Renderer};
use serde_json::json;

use crate::args::FrameArgs;
use crate::assets::unpremultiply;
use crate::html::HtmlOptions;
use crate::load::{self, write_atomic};
use crate::output::{round3, Failure, Outcome};
use crate::pipeline::Pipeline;

pub fn run(args: &FrameArgs) -> Result<Outcome, Failure> {
    let loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    let renderer = load::prepare(&loaded)?;
    let renderer = &renderer;
    let frame = match (args.frame, args.at) {
        (Some(f), _) => f,
        (None, Some(t)) => frame_at(renderer, t)?,
        (None, None) => return Err(Failure::Usage("give --at or --frame".to_string())),
    };
    check_frame(renderer, frame)?;

    let pages = args.html_pages.unwrap_or(1) as usize;
    let mut html = HtmlOptions::from_args(&args.html, pages, !args.no_cache)?;
    html.browsers = args.html_browsers.unwrap_or(1) as usize;
    let mut pipeline = Pipeline::new(renderer, &loaded.loader, 1, false, html)?;
    let cancel = pipeline.html_cancel();
    // Written only once the run is over: it may still fail at its end (an
    // html page's file changed during the run), and then writes nothing.
    let mut shot = None;
    let run = pipeline.run(
        &[frame],
        cancel,
        |_, image| {
            shot = Some(image.clone());
            Ok(())
        },
        |_| {},
    );
    let warnings = pipeline.html_warnings(args.json);
    run?;
    let image = shot.ok_or_else(|| Failure::Internal("the frame was not rendered".into()))?;
    write_png(&args.output, &image)?;

    let time = round3(frame_time(renderer.scene().canvas.fps, frame).seconds());
    let visible = visible_ids(renderer, frame);
    let human = format!(
        "frame {frame} at {time:.3}s -> {}\nvisible: {}\n",
        args.output.display(),
        visible.join(", ")
    );
    Ok(Outcome::ok(
        json!({
            "ok": true,
            "frame": frame,
            "time": time,
            "visible": visible,
            "output": args.output.display().to_string(),
            "warnings": warnings,
        }),
        human,
    ))
}

/// The frame shown at `seconds`.
pub fn frame_at(renderer: &Renderer, seconds: f64) -> Result<u64, Failure> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(Failure::Usage(format!(
            "time {seconds} is not a valid scene time"
        )));
    }
    Ok(renderer
        .scene()
        .canvas
        .fps
        .frame_of(Ticks::from_seconds(seconds)))
}

/// The number of frames, or a usage error when the scene has none.
pub fn ensure_frames(renderer: &Renderer) -> Result<u64, Failure> {
    match renderer.scene().frames {
        0 => Err(Failure::Usage(
            "the scene has no frames: no clip puts anything on the timeline".to_string(),
        )),
        n => Ok(n),
    }
}

/// Fails with a usage error unless `frame` exists in the scene.
pub fn check_frame(renderer: &Renderer, frame: u64) -> Result<(), Failure> {
    let frames = ensure_frames(renderer)?;
    if frame >= frames {
        return Err(Failure::Usage(format!(
            "frame {frame} is out of range: the scene has {frames} frames (0..{frames})"
        )));
    }
    Ok(())
}

/// Ids of the nodes that put pixels on the canvas at `frame`.
pub fn visible_ids(renderer: &Renderer, frame: u64) -> Vec<String> {
    renderer
        .layout_at(frame)
        .into_iter()
        .filter(|b| b.visible && b.kind != "audio")
        .map(|b| b.id)
        .collect()
}

/// Writes premultiplied RGBA8 `image` as a straight-alpha PNG.
pub fn write_png(path: &Path, image: &Image) -> Result<(), Failure> {
    let straight = unpremultiply(&image.rgba);
    let buffer = image::RgbaImage::from_raw(image.width, image.height, straight)
        .ok_or_else(|| Failure::Internal("frame buffer has the wrong size".to_string()))?;
    save_png(path, &buffer)
}

/// Saves an RGBA image as PNG, atomically (temporary file, then rename); a
/// path that cannot be written is an environment failure.
pub fn save_png(path: &Path, buffer: &image::RgbaImage) -> Result<(), Failure> {
    let mut bytes = Vec::new();
    buffer
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|e| Failure::Internal(format!("cannot encode the PNG: {e}")))?;
    write_atomic(path, &bytes)
}
