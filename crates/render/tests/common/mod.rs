//! Shared helpers for render tests: building scenes from JSON, rendering a
//! frame, and comparing against golden PNG files.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use fastframes_doc::{build_scene, BindInputs, Loader, MediaKind, Report, Scene, Ticks};
use fastframes_render::{Assets, FrameCache, Image, NodeBox, Renderer};
use serde_json::Value;

/// An in-memory loader: files by relative path, media durations by path.
#[derive(Default)]
pub struct MemLoader {
    pub files: BTreeMap<String, Vec<u8>>,
    pub media: BTreeMap<String, f64>,
}

impl Loader for MemLoader {
    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| format!("no such file: {path}"))
    }

    fn media_duration(&self, path: &str, _kind: MediaKind) -> Option<f64> {
        self.media.get(path).copied()
    }
}

/// Assets that have nothing.
pub struct NoMedia;

impl Assets for NoMedia {
    fn image(&self, _src: &str) -> Option<Arc<Image>> {
        None
    }

    fn video_frame(&self, _src: &str, _source_time: Ticks) -> Option<Arc<Image>> {
        None
    }
}

/// Builds the scene for `json`, panicking with the report when it fails.
pub fn scene(json: &str) -> Scene {
    let raw: Value = serde_json::from_str(json).expect("test JSON parses");
    let (scene, report) = build_scene(&raw, &BindInputs::default(), &MemLoader::default());
    match scene {
        Some(s) => s,
        None => panic!("scene failed to build: {:#?}", report.diagnostics),
    }
}

pub fn renderer(json: &str) -> Renderer {
    let (r, _report) = Renderer::new(scene(json), Vec::new()).expect("renderer builds");
    r
}

/// Renders frame `frame` of the document `json`.
pub fn render_json(json: &str, frame: u64) -> Image {
    renderer(json)
        .render_frame(frame, &NoMedia, &mut FrameCache::new(false))
        .expect("frame renders")
}

pub fn layout_json(json: &str, frame: u64) -> Vec<NodeBox> {
    renderer(json).layout_at(frame)
}

/// The bytes of a font file under `examples/short-9x16/fonts`.
pub fn font_bytes(file: &str) -> Arc<Vec<u8>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/short-9x16/fonts")
        .join(file);
    Arc::new(std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
}

/// The fonts declared by [`text_doc`]: `bold` and `regular` Pretendard.
pub fn test_fonts() -> Vec<(String, Arc<Vec<u8>>)> {
    vec![
        ("bold".to_string(), font_bytes("Pretendard-Bold.otf")),
        ("regular".to_string(), font_bytes("Pretendard-Regular.otf")),
    ]
}

/// A 270x480 document at `fps` with the given background, the fonts of
/// [`test_fonts`] declared, and each clip on its own track.
pub fn text_doc(fps: u32, background: &str, clips: &[&str]) -> String {
    let tracks: Vec<String> = clips
        .iter()
        .enumerate()
        .map(|(i, c)| format!(r#"{{"id": "t{i}", "clips": [{c}]}}"#))
        .collect();
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 270, "height": 480, "fps": {fps}, "background": "{background}"}},
            "assets": {{"fonts": {{"bold": {{"src": "fonts/Pretendard-Bold.otf"}},
                                   "regular": {{"src": "fonts/Pretendard-Regular.otf"}}}}}},
            "tracks": [{}]}}"##,
        tracks.join(", ")
    )
}

/// The renderer of `json` with the test fonts, panicking on a failed report.
pub fn text_renderer(json: &str) -> (Renderer, Report) {
    match Renderer::new(scene(json), test_fonts()) {
        Ok(r) => r,
        Err(report) => panic!("renderer failed: {:#?}", report.diagnostics),
    }
}

/// The error report of a renderer that must fail to build.
pub fn text_renderer_err(json: &str) -> Report {
    match Renderer::new(scene(json), test_fonts()) {
        Ok(_) => panic!("renderer built, expected errors"),
        Err(report) => report,
    }
}

pub fn render_text(json: &str, frame: u64) -> Image {
    text_renderer(json)
        .0
        .render_frame(frame, &NoMedia, &mut FrameCache::new(false))
        .expect("frame renders")
}

/// A 270x480, 30 fps document with a black background and the given clips on
/// one track.
pub fn doc(clips: &str) -> String {
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 270, "height": 480, "fps": 30, "background": "#000000"}},
            "tracks": [{{"id": "main", "clips": [{clips}]}}]}}"##
    )
}

/// Like [`doc`] but with each clip on its own track, in order.
pub fn doc_tracks(clips: &[&str]) -> String {
    let tracks: Vec<String> = clips
        .iter()
        .enumerate()
        .map(|(i, c)| format!(r#"{{"id": "t{i}", "clips": [{c}]}}"#))
        .collect();
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 270, "height": 480, "fps": 30, "background": "#000000"}},
            "tracks": [{}]}}"##,
        tracks.join(", ")
    )
}

/// The premultiplied RGBA of pixel `(x, y)`.
pub fn px(img: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    [
        img.rgba[i],
        img.rgba[i + 1],
        img.rgba[i + 2],
        img.rgba[i + 3],
    ]
}

pub fn assert_px_near(img: &Image, x: u32, y: u32, want: [u8; 4], tol: u8) {
    let got = px(img, x, y);
    let ok = got
        .iter()
        .zip(want.iter())
        .all(|(g, w)| g.abs_diff(*w) <= tol);
    assert!(ok, "pixel ({x}, {y}) is {got:?}, want {want:?} (±{tol})");
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(format!("{name}.png"))
}

/// Premultiplied to straight alpha, rounding.
fn demultiply(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4)
        .flat_map(|p| {
            let a = p[3] as u32;
            let un = |c: u8| {
                if a == 0 {
                    0
                } else {
                    ((c as u32 * 255 + a / 2) / a).min(255) as u8
                }
            };
            [un(p[0]), un(p[1]), un(p[2]), p[3]]
        })
        .collect()
}

fn write_png(path: &PathBuf, width: u32, height: u32, rgba: &[u8]) {
    let file = std::fs::File::create(path).expect("create golden file");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(rgba).expect("png data");
}

fn read_png(path: &PathBuf) -> (u32, u32, Vec<u8>) {
    let file = std::fs::File::open(path).expect("open golden file");
    let dec = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = dec.read_info().expect("png info");
    let size = reader.output_buffer_size().expect("png buffer size");
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).expect("png frame");
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgba, png::BitDepth::Eight),
        "golden files are 8-bit RGBA"
    );
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

/// Compares `img` with `tests/golden/<name>.png`, allowing a difference of 1
/// per channel. Goldens hold straight (non-premultiplied) RGBA, so both sides
/// are compared demultiplied. `FF_UPDATE_GOLDEN=1` rewrites the file.
pub fn assert_golden(name: &str, img: &Image) {
    let path = golden_path(name);
    let straight = demultiply(&img.rgba);
    if std::env::var("FF_UPDATE_GOLDEN").is_ok_and(|v| v == "1") {
        write_png(&path, img.width, img.height, &straight);
        return;
    }
    if !path.exists() {
        panic!(
            "golden {} does not exist; create it with `FF_UPDATE_GOLDEN=1 cargo test -p fastframes-render` and look at it before committing",
            path.display()
        );
    }
    let (w, h, want) = read_png(&path);
    assert_eq!(
        (w, h),
        (img.width, img.height),
        "golden {name} has a different size"
    );
    let mut worst = 0u8;
    let mut first_bad = None;
    for (i, (g, e)) in straight.iter().zip(want.iter()).enumerate() {
        let d = g.abs_diff(*e);
        if d > 1 && first_bad.is_none() {
            first_bad = Some(i);
        }
        worst = worst.max(d);
    }
    if let Some(i) = first_bad {
        let p = (i / 4) as u32;
        panic!(
            "golden {name} differs: first at pixel ({}, {}) channel {}, largest difference {worst}; rerun with FF_UPDATE_GOLDEN=1 if the change is intended",
            p % w,
            p / w,
            i % 4
        );
    }
}
