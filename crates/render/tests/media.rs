mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use common::{assert_golden, assert_px_near, doc, doc_tracks, px, scene};
use fastframes_doc::{SKind, Ticks};
use fastframes_render::{
    video_source_time, Assets, FrameCache, Image, NoAssets, RenderError, Renderer,
};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// A `w` x `h` image whose pixels come from `f(x, y)`, premultiplied.
fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Arc<Image> {
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&f(x, y));
        }
    }
    Arc::new(Image {
        width: w,
        height: h,
        rgba,
    })
}

/// 4x2: left half red, right half blue.
fn red_blue() -> Arc<Image> {
    image(4, 2, |x, _| if x < 2 { RED } else { BLUE })
}

fn solid(c: [u8; 4]) -> Arc<Image> {
    image(2, 2, |_, _| c)
}

/// In-memory assets that log every request.
#[derive(Default)]
struct Mem {
    images: BTreeMap<String, Arc<Image>>,
    video: BTreeMap<String, Arc<Image>>,
    log: Mutex<Vec<(String, Ticks)>>,
}

impl Mem {
    fn image(mut self, src: &str, img: Arc<Image>) -> Mem {
        self.images.insert(src.to_string(), img);
        self
    }

    fn video(mut self, src: &str, img: Arc<Image>) -> Mem {
        self.video.insert(src.to_string(), img);
        self
    }

    fn requests(&self) -> Vec<(String, Ticks)> {
        self.log.lock().unwrap().clone()
    }
}

impl Assets for Mem {
    fn image(&self, src: &str) -> Option<Arc<Image>> {
        self.images.get(src).cloned()
    }

    fn video_frame(&self, src: &str, source_time: Ticks) -> Option<Arc<Image>> {
        self.log
            .lock()
            .unwrap()
            .push((src.to_string(), source_time));
        self.video.get(src).cloned()
    }
}

fn render(json: &str, frame: u64, assets: &dyn Assets) -> Result<Image, RenderError> {
    let (r, _) = Renderer::new(scene(json), Vec::new()).expect("renderer builds");
    r.render_frame(frame, assets, &mut FrameCache::new(false))
}

fn render_ok(json: &str, frame: u64, assets: &dyn Assets) -> Image {
    render(json, frame, assets).expect("frame renders")
}

fn image_node(extra: &str) -> String {
    format!(r#"{{"type": "image", "id": "i", "src": "pic", "dur": 1, {extra}}}"#)
}

/// The requests a draw made and the frames listed are the same set.
fn same_set(asked: Vec<(String, Ticks)>, listed: Vec<(String, Ticks)>, frame: u64) {
    let a: std::collections::BTreeSet<_> = asked.into_iter().collect();
    let l: std::collections::BTreeSet<_> = listed.iter().cloned().collect();
    assert_eq!(a, l, "frame {frame}");
    assert_eq!(
        l.len(),
        listed.len(),
        "listed pairs are unique (frame {frame})"
    );
}

fn secs(s: f64) -> Ticks {
    Ticks::from_seconds(s)
}

// --- Fit ------------------------------------------------------------------------

#[test]
fn cover_fills_the_box_and_crops_the_overflow() {
    let assets = Mem::default().image("pic", red_blue());
    let json = doc(&image_node(
        r#""fit": "cover", "box": {"x": 10, "y": 10, "w": 100, "h": 100}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    // 4x2 scaled by 50 is 200x100: the middle half shows, so red at the left
    // edge and blue at the right edge.
    assert_px_near(&img, 11, 60, RED, 2);
    assert_px_near(&img, 108, 60, BLUE, 2);
    // the whole box is covered, nothing outside it
    assert_ne!(px(&img, 60, 11), BLACK);
    assert_ne!(px(&img, 60, 108), BLACK);
    assert_eq!(px(&img, 5, 60), BLACK);
    assert_eq!(px(&img, 115, 60), BLACK);
    assert_eq!(px(&img, 60, 5), BLACK);
    assert_eq!(px(&img, 60, 115), BLACK);
}

#[test]
fn cover_crops_instead_of_stretching() {
    let assets = Mem::default().image("pic", red_blue());
    // 4x2 into 100x200: scale 100, so 400x200 with the middle quarter shown:
    // source x runs from 1.5 to 2.5 across the box, a smooth red to blue ramp.
    let json = doc(&image_node(
        r#""fit": "cover", "box": {"x": 0, "y": 0, "w": 100, "h": 200}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    assert_px_near(&img, 1, 100, [253, 0, 2, 255], 6);
    assert_px_near(&img, 98, 100, [2, 0, 253, 255], 6);
    // a quarter of the way in, a quarter of the way from red to blue
    assert_px_near(&img, 25, 100, [191, 0, 64, 255], 10);
    // stretching would make this pure red
    assert!(px(&img, 25, 100)[2] > 40);
}

#[test]
fn cover_crops_vertically_for_a_wide_box() {
    // 2x4, red above blue, into 100x50: scale 50 gives 100x200 and only the
    // middle quarter shows, so red at the top, blue at the bottom.
    let tall = image(2, 4, |_, y| if y < 2 { RED } else { BLUE });
    let assets = Mem::default().image("pic", tall);
    let json = doc(&image_node(
        r#""fit": "cover", "box": {"x": 0, "y": 0, "w": 100, "h": 50}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    assert_px_near(&img, 50, 0, [253, 0, 2, 255], 6);
    assert_px_near(&img, 50, 49, [2, 0, 253, 255], 6);
}

#[test]
fn contain_letterboxes_with_transparent_bars() {
    let assets = Mem::default().image("pic", red_blue());
    // 4x2 into 100x100: scale 25, 100x50 centered, rows 25..75 of the box.
    let json = doc(&image_node(
        r#""fit": "contain", "box": {"x": 10, "y": 10, "w": 100, "h": 100}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    for y in [10, 20, 34] {
        assert_eq!(px(&img, 60, y), BLACK, "row {y}");
    }
    for y in [86, 100, 109] {
        assert_eq!(px(&img, 60, y), BLACK, "row {y}");
    }
    assert_px_near(&img, 11, 60, RED, 2);
    assert_px_near(&img, 108, 60, BLUE, 2);
    assert_px_near(&img, 11, 37, RED, 2);
    assert_px_near(&img, 11, 82, RED, 2);
    // the bars are transparent: over a colored background that shows through
    let json = json.replace("#000000", "#336699");
    let img = render_ok(&json, 0, &assets);
    assert_eq!(px(&img, 60, 20), [0x33, 0x66, 0x99, 255]);
}

#[test]
fn fill_stretches_to_the_box() {
    let assets = Mem::default().image("pic", red_blue());
    let json = doc(&image_node(
        r#""fit": "fill", "box": {"x": 10, "y": 10, "w": 100, "h": 100}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    // each source column is 25 px wide
    assert_px_near(&img, 11, 11, RED, 2);
    assert_px_near(&img, 108, 108, BLUE, 2);
    assert_px_near(&img, 11, 108, RED, 2);
    assert_px_near(&img, 108, 11, BLUE, 2);
    assert_px_near(&img, 25, 60, RED, 2);
    assert_px_near(&img, 95, 60, BLUE, 2);
}

#[test]
fn scaling_up_is_bilinear_not_nearest() {
    let assets = Mem::default().image("pic", red_blue());
    let json = doc(&image_node(
        r#""fit": "fill", "box": {"x": 0, "y": 0, "w": 200, "h": 100}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    // seam at x = 100; centers of columns 1 and 2 are at 75 and 125
    let mid = px(&img, 100, 50);
    assert!(
        mid[0].abs_diff(128) <= 6 && mid[2].abs_diff(128) <= 6,
        "{mid:?}"
    );
    let q = px(&img, 87, 50);
    assert!(q[0] > 128 && q[2] > 20 && q[2] < 128, "{q:?}");
}

#[test]
fn radius_rounds_the_image_corners() {
    let assets = Mem::default().image("pic", solid(RED));
    let json = doc(&image_node(
        r#""fit": "fill", "radius": 30, "box": {"x": 50, "y": 50, "w": 100, "h": 100}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    assert_eq!(px(&img, 51, 51), BLACK);
    assert_eq!(px(&img, 148, 148), BLACK);
    assert_px_near(&img, 100, 100, RED, 0);
    assert_px_near(&img, 100, 51, RED, 0);
    assert_px_near(&img, 51, 100, RED, 0);
}

#[test]
fn images_honor_opacity_transform_clip_and_groups() {
    let assets = Mem::default().image("pic", red_blue());
    // opacity
    let json = doc(&image_node(
        r#""fit": "fill", "opacity": 0.5, "box": {"x": 0, "y": 0, "w": 100, "h": 100}"#,
    ));
    assert_px_near(&render_ok(&json, 0, &assets), 5, 50, [128, 0, 0, 255], 2);
    // rotate 180 degrees about the center swaps the halves
    let json = doc(&image_node(
        r#""fit": "fill", "box": {"x": 0, "y": 0, "w": 100, "h": 100},
           "transform": {"rotate": 180}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    assert_px_near(&img, 5, 50, BLUE, 2);
    assert_px_near(&img, 95, 50, RED, 2);
    // scale 2 about the top-left origin
    let json = doc(&image_node(
        r#""fit": "fill", "box": {"x": 0, "y": 0, "w": 100, "h": 100},
           "transform": {"scale": 2, "origin": {"x": 0, "y": 0}}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    assert_px_near(&img, 150, 150, BLUE, 2);
    assert_px_near(&img, 40, 150, RED, 2);
    // an ellipse clip leaves the corners
    let json = doc(&image_node(
        r#""fit": "fill", "box": {"x": 0, "y": 0, "w": 100, "h": 100},
           "clip": {"type": "ellipse"}"#,
    ));
    let img = render_ok(&json, 0, &assets);
    assert_eq!(px(&img, 2, 2), BLACK);
    assert_ne!(px(&img, 50, 50), BLACK);
    // inside a group that moves, scales and has opacity
    let json = doc(r#"{"type": "group", "id": "g", "dur": 1, "opacity": 0.5,
            "box": {"x": 100, "y": 200, "w": 200, "h": 200},
            "transform": {"scale": 0.5, "origin": {"x": 0, "y": 0}},
            "children": [{"type": "image", "id": "i", "src": "pic", "dur": 1, "fit": "fill",
                          "box": {"x": 0, "y": 0, "w": 100, "h": 100}}]}"#);
    let img = render_ok(&json, 0, &assets);
    // the image lands on 100..150 x 200..250 at half opacity
    assert_px_near(&img, 105, 225, [128, 0, 0, 255], 2);
    assert_px_near(&img, 145, 225, [0, 0, 128, 255], 2);
    assert_eq!(px(&img, 155, 225), BLACK);
}

#[test]
fn image_radius_golden() {
    // A smooth procedural 16x16 image: red grows to the right, green grows
    // downward, blue falls to the right.
    let img = image(16, 16, |x, y| {
        [
            (x * 16 + 8) as u8,
            (y * 16 + 8) as u8,
            (255 - x * 16 - 8) as u8,
            255,
        ]
    });
    let assets = Mem::default().image("pic", img);
    let node = image_node(
        r#""fit": "cover", "radius": 40, "box": {"x": 35, "y": 140, "w": 200, "h": 200}"#,
    );
    let json = doc_tracks(&[node.as_str()]).replace("#000000", "#202830");
    assert_golden("image-radius", &render_ok(&json, 0, &assets));
}

/// The largest channel difference between two frames, with where it is.
fn worst_diff(a: &Image, b: &Image) -> (u8, usize) {
    a.rgba
        .iter()
        .zip(&b.rgba)
        .enumerate()
        .map(|(i, (x, y))| (x.abs_diff(*y), i / 4))
        .max()
        .unwrap()
}

/// A rounded, translucent image looks the same as the image drawn opaque
/// into a layer (a group of one) and composited with that opacity: no
/// bright fringe on the rounded edge.
#[test]
fn translucent_rounded_media_match_the_layered_reference() {
    let pic = image(16, 16, |x, y| {
        [(x * 16 + 8) as u8, (y * 16 + 8) as u8, 200, 255]
    });
    let assets = Mem::default()
        .image("pic", pic.clone())
        .video("clip.mp4", pic);
    for fit in ["cover", "contain", "fill"] {
        for (kind, src, radius) in [
            ("image", "pic", 20),
            ("image", "pic", 0),
            ("video", "clip.mp4", 0),
        ] {
            let leaf = |opacity: &str| {
                format!(
                    r#"{{"type": "{kind}", "id": "m", "src": "{src}", "dur": 1, "fit": "{fit}",
                        "radius": {radius}, "opacity": {opacity},
                        "box": {{"x": 20.3, "y": 30.6, "w": 150, "h": 90}},
                        "transform": {{"rotate": 7}}}}"#
                )
                .replace(
                    r#""radius": 0, "#,
                    if kind == "video" {
                        ""
                    } else {
                        r#""radius": 0, "#
                    },
                )
            };
            let direct = doc_tracks(&[&leaf("0.25")]).replace("#000000", "#80c0a0");
            let layered = doc_tracks(&[&format!(
                r#"{{"type": "group", "id": "g", "dur": 1, "opacity": 0.25,
                    "children": [{}]}}"#,
                leaf("1")
            )])
            .replace("#000000", "#80c0a0");
            let (worst, at) = worst_diff(
                &render_ok(&direct, 0, &assets),
                &render_ok(&layered, 0, &assets),
            );
            assert!(
                worst <= 1,
                "{kind} {fit} radius {radius}: {worst} at pixel {at}"
            );
        }
    }
}

/// Translucent copies of a lone rounded image, drawn without a layer each,
/// match the copies drawn through layers (the image wrapped in a group).
#[test]
fn translucent_copies_of_a_rounded_image_match_layered_copies() {
    let pic = image(16, 16, |x, y| {
        [(x * 16 + 8) as u8, (y * 16 + 8) as u8, 200, 255]
    });
    let assets = Mem::default().image("pic", pic);
    let leaf = r#"{"type": "image", "id": "m", "src": "pic", "dur": 1, "fit": "cover",
        "radius": 20, "box": {"x": 10, "y": 10, "w": 80, "h": 80}}"#;
    let repeat = |child: &str| {
        doc_tracks(&[&format!(
            r#"{{"type": "repeat", "id": "row", "dur": 1, "count": 4,
                "offset": {{"x": 50, "y": 90, "opacity": 0.6}}, "children": [{child}]}}"#
        )])
        .replace("#000000", "#80c0a0")
    };
    let group = format!(r#"{{"type": "group", "id": "g", "dur": 1, "children": [{leaf}]}}"#);
    let (worst, at) = worst_diff(
        &render_ok(&repeat(leaf), 0, &assets),
        &render_ok(&repeat(&group), 0, &assets),
    );
    assert!(worst <= 1, "{worst} at pixel {at}");
}

// --- Missing assets ----------------------------------------------------------------

#[test]
fn a_missing_image_is_an_error() {
    let json = doc(&image_node(r#""box": {"x": 0, "y": 0, "w": 10, "h": 10}"#));
    let e = render(&json, 0, &NoAssets).unwrap_err();
    assert_eq!(e, RenderError::MissingAsset("pic".to_string()));
    let e = render(&json, 0, &Mem::default().image("other", solid(RED))).unwrap_err();
    assert_eq!(e, RenderError::MissingAsset("pic".to_string()));
}

#[test]
fn a_missing_video_frame_is_an_error() {
    let json = doc(r#"{"type": "video", "id": "v", "src": "clip.mp4", "dur": 1,
            "box": {"x": 0, "y": 0, "w": 10, "h": 10}}"#);
    let e = render(&json, 0, &NoAssets).unwrap_err();
    assert_eq!(e, RenderError::MissingAsset("clip.mp4".to_string()));
}

#[test]
fn media_that_is_not_drawn_is_not_needed() {
    // off canvas, fully transparent, zero sized and out of time: no asset is
    // required and none is asked for
    let nodes = [
        r#"{"type": "image", "id": "a", "src": "x", "dur": 1, "box": {"x": 1000, "y": 0, "w": 10, "h": 10}}"#,
        r#"{"type": "image", "id": "b", "src": "x", "dur": 1, "opacity": 0, "box": {"x": 0, "y": 0, "w": 10, "h": 10}}"#,
        r#"{"type": "image", "id": "c", "src": "x", "dur": 1, "box": {"x": 0, "y": 0, "w": 0, "h": 10}}"#,
        r#"{"type": "image", "id": "d", "src": "x", "at": 2, "dur": 1, "box": {"x": 0, "y": 0, "w": 10, "h": 10}}"#,
        r#"{"type": "video", "id": "e", "src": "v", "dur": 1, "box": {"x": -500, "y": 0, "w": 10, "h": 10}}"#,
    ];
    let json = doc_tracks(&nodes);
    let assets = Mem::default();
    let img = render_ok(&json, 0, &assets);
    assert_eq!(px(&img, 5, 5), BLACK);
    assert!(assets.requests().is_empty());
    let (r, _) = Renderer::new(scene(&json), Vec::new()).unwrap();
    assert!(r.required_video_frames(0).is_empty());
}

// --- Video -----------------------------------------------------------------------

fn video(extra: &str) -> String {
    format!(r#"{{"type": "video", "id": "v", "src": "clip.mp4", "dur": 4, {extra}}}"#)
}

#[test]
fn video_source_time_is_exact() {
    let json = doc(&video(r#""at": 3, "trim": {"in": 1}, "speed": 2"#));
    let sc = scene(&json);
    let SKind::Video(v) = &sc.tracks[0].nodes[0].kind else {
        panic!("not a video")
    };
    let start = sc.tracks[0].nodes[0].start;
    assert_eq!(start, secs(3.0));
    assert_eq!(v.trim_in, secs(1.0));
    // trim_in 1 s, speed 2, node start 3 s, t = 4 s: 1 + (4 - 3) * 2 = 3 s
    assert_eq!(video_source_time(v, start, secs(4.0)), secs(3.0));
    assert_eq!(video_source_time(v, start, start), secs(1.0));
    // a tick-exact result for a speed that is not a power of two
    let mut slow = v.clone();
    slow.speed = 0.25;
    assert_eq!(video_source_time(&slow, start, secs(7.0)), secs(2.0));
    // 1/3 speed: the fixed-point speed is rounded to 1e-6, the result to a tick
    let mut third = v.clone();
    third.speed = 1.0 / 3.0;
    let got = video_source_time(&third, start, secs(6.0));
    assert!((got.seconds() - 2.0).abs() < 1e-5, "{got:?}");
    // absurd speeds and times saturate instead of overflowing
    let mut huge = v.clone();
    huge.speed = 1e30;
    assert_eq!(
        video_source_time(&huge, Ticks(0), Ticks(i64::MAX)),
        Ticks(i64::MAX)
    );
    assert_eq!(
        video_source_time(&huge, Ticks(i64::MAX), Ticks(0)),
        Ticks(i64::MIN)
    );
    huge.speed = f64::MAX;
    let _ = video_source_time(&huge, Ticks(i64::MIN), Ticks(i64::MAX));
    let _ = video_source_time(v, Ticks(0), Ticks(i64::MAX / 4));
}

#[test]
fn draw_asks_for_exactly_the_frames_required_video_frames_lists() {
    let first = video(
        r#""at": 0, "trim": {"in": 1}, "speed": 2, "fit": "fill", "box": {"x": 0, "y": 0, "w": 100, "h": 100}"#,
    );
    let json = doc_tracks(&[
        first.as_str(),
        // a second source that is only on screen from 2 s
        r#"{"type": "video", "id": "w", "src": "other.mp4", "at": 2, "dur": 2, "fit": "fill", "box": {"x": 100, "y": 0, "w": 100, "h": 100}}"#,
    ]);
    let (r, _) = Renderer::new(scene(&json), Vec::new()).unwrap();
    for frame in [0u64, 1, 15, 30, 59, 60, 61, 90, 119] {
        let assets = Mem::default()
            .video("clip.mp4", solid(RED))
            .video("other.mp4", solid(BLUE));
        r.render_frame(frame, &assets, &mut FrameCache::new(false))
            .unwrap();
        same_set(assets.requests(), r.required_video_frames(frame), frame);
    }
    // spot-check the values: frame 30 is t = 1 s, so the first clip is at
    // 1 + 1 * 2 = 3 s of its source
    assert_eq!(
        r.required_video_frames(30),
        vec![("clip.mp4".to_string(), secs(3.0))]
    );
    assert_eq!(
        r.required_video_frames(90),
        vec![
            ("clip.mp4".to_string(), secs(7.0)),
            ("other.mp4".to_string(), secs(1.0))
        ]
    );
    // past the end of both clips
    assert!(r.required_video_frames(130).is_empty());
}

#[test]
fn required_frames_agree_with_draws_for_culled_and_nested_nodes() {
    let nodes = [
        // fully on canvas
        r#"{"type": "video", "id": "on", "src": "on.mp4", "dur": 2, "box": {"x": 0, "y": 0, "w": 50, "h": 50}}"#,
        // off canvas
        r#"{"type": "video", "id": "off", "src": "off.mp4", "dur": 2, "box": {"x": 900, "y": 0, "w": 50, "h": 50}}"#,
        // transparent, zero sized, zero scale
        r#"{"type": "video", "id": "inv", "src": "inv.mp4", "dur": 2, "opacity": 0, "box": {"x": 0, "y": 0, "w": 50, "h": 50}}"#,
        r#"{"type": "video", "id": "zero", "src": "zero.mp4", "dur": 2, "box": {"x": 0, "y": 0, "w": 0, "h": 50}}"#,
        r#"{"type": "video", "id": "sc", "src": "sc.mp4", "dur": 2, "transform": {"scale": 0}, "box": {"x": 0, "y": 0, "w": 50, "h": 50}}"#,
        // outside the clip of its own clip rectangle
        r#"{"type": "video", "id": "clipped", "src": "clipped.mp4", "dur": 2, "box": {"x": 0, "y": 0, "w": 50, "h": 50},
            "clip": {"type": "rect", "x": 200, "y": 200, "w": 10, "h": 10}}"#,
        // inside a translucent (layered) group with a clip: the child outside
        // the clip is not drawn
        r#"{"type": "group", "id": "g", "dur": 2, "opacity": 0.5, "box": {"x": 100, "y": 100, "w": 100, "h": 100},
            "clip": {"type": "rect", "x": 0, "y": 0, "w": 60, "h": 60},
            "children": [
              {"type": "video", "id": "in", "src": "in.mp4", "dur": 2, "box": {"x": 0, "y": 0, "w": 50, "h": 50}},
              {"type": "video", "id": "out", "src": "out.mp4", "dur": 2, "box": {"x": 70, "y": 70, "w": 20, "h": 20}}]}"#,
        // a group clip that hides its child
        r#"{"type": "group", "id": "h", "dur": 2, "box": {"x": 0, "y": 300, "w": 100, "h": 100},
            "clip": {"type": "rect", "x": 0, "y": 0, "w": 10, "h": 10},
            "children": [
              {"type": "video", "id": "hid", "src": "hid.mp4", "dur": 2, "box": {"x": 50, "y": 50, "w": 40, "h": 40}},
              {"type": "video", "id": "shown", "src": "shown.mp4", "dur": 2, "box": {"x": 0, "y": 0, "w": 40, "h": 40}}]}"#,
    ];
    let json = doc_tracks(&nodes);
    let (r, _) = Renderer::new(scene(&json), Vec::new()).unwrap();
    let mut all = Mem::default();
    for s in [
        "on", "off", "inv", "zero", "sc", "clipped", "in", "out", "hid", "shown",
    ] {
        all = all.video(&format!("{s}.mp4"), solid(RED));
    }
    r.render_frame(0, &all, &mut FrameCache::new(false))
        .unwrap();
    let listed = r.required_video_frames(0);
    same_set(all.requests(), listed.clone(), 0);
    let names: Vec<&str> = listed.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(names, ["on.mp4", "in.mp4", "shown.mp4"]);
}

// --- Transitions ------------------------------------------------------------------

/// `a` (red) on 0..1 s and `b` (blue) on 0.6..1.6 s with a 0.4 s transition
/// into `b`: the window is frames 18..30 at 30 fps, frame 24 is the middle.
fn transition_doc(transition: &str) -> String {
    let a = r##"{"type": "rect", "id": "a", "at": 0, "dur": 1, "fill": "#ff0000"}"##;
    let b = format!(
        r##"{{"type": "rect", "id": "b", "at": 0.6, "dur": 1, "fill": "#0000ff", "transition": {transition}}}"##
    );
    doc(&format!("{a}, {b}"))
}

fn half_check(img: &Image, left: [u8; 4], right: [u8; 4]) {
    for y in [10, 240, 470] {
        assert_px_near(img, 20, y, left, 3);
        assert_px_near(img, 250, y, right, 3);
    }
}

#[test]
fn crossfade_mixes_the_clips() {
    let json = transition_doc(r#"{"type": "crossfade", "dur": 0.4}"#);
    let mid = render_ok(&json, 24, &NoAssets);
    assert_px_near(&mid, 100, 100, [128, 0, 128, 255], 2);
    assert_px_near(&mid, 10, 400, [128, 0, 128, 255], 2);
    // before the window: only a; at the window start still a; after: only b
    assert_px_near(&render_ok(&json, 10, &NoAssets), 100, 100, RED, 0);
    assert_px_near(&render_ok(&json, 18, &NoAssets), 100, 100, RED, 1);
    assert_px_near(&render_ok(&json, 30, &NoAssets), 100, 100, BLUE, 0);
}

#[test]
fn crossfade_eases_in_out_cubic() {
    let json = transition_doc(r#"{"type": "crossfade", "dur": 0.4}"#);
    // frame 21 is raw 0.25: eased 4 * 0.25^3 = 0.0625, so blue is 16/255
    let got = px(&render_ok(&json, 21, &NoAssets), 100, 100);
    assert!(
        got[2].abs_diff(16) <= 2 && got[0].abs_diff(239) <= 2,
        "{got:?}"
    );
    // frame 27 is raw 0.75: eased 1 - 4 * 0.25^3 = 0.9375
    let got = px(&render_ok(&json, 27, &NoAssets), 100, 100);
    assert!(
        got[2].abs_diff(239) <= 2 && got[0].abs_diff(16) <= 2,
        "{got:?}"
    );
}

#[test]
fn slide_moves_both_clips_in_the_given_direction() {
    // `left`: a leaves to the left, b arrives from the right
    let json = transition_doc(r#"{"type": "slide", "dur": 0.4, "direction": "left"}"#);
    half_check(&render_ok(&json, 24, &NoAssets), RED, BLUE);
    let json = transition_doc(r#"{"type": "slide", "dur": 0.4, "direction": "right"}"#);
    half_check(&render_ok(&json, 24, &NoAssets), BLUE, RED);
    // vertical: `up` moves a up and brings b in from below
    let json = transition_doc(r#"{"type": "slide", "dur": 0.4, "direction": "up"}"#);
    let img = render_ok(&json, 24, &NoAssets);
    assert_px_near(&img, 135, 20, RED, 3);
    assert_px_near(&img, 135, 460, BLUE, 3);
    let json = transition_doc(r#"{"type": "slide", "dur": 0.4, "direction": "down"}"#);
    let img = render_ok(&json, 24, &NoAssets);
    assert_px_near(&img, 135, 20, BLUE, 3);
    assert_px_near(&img, 135, 460, RED, 3);
    // outside the window nothing moves
    let json = transition_doc(r#"{"type": "slide", "dur": 0.4, "direction": "left"}"#);
    assert_px_near(&render_ok(&json, 10, &NoAssets), 250, 240, RED, 0);
    assert_px_near(&render_ok(&json, 30, &NoAssets), 20, 240, BLUE, 0);
    // at the start of the window a still fills the canvas
    assert_px_near(&render_ok(&json, 18, &NoAssets), 250, 240, RED, 0);
}

#[test]
fn wipe_grows_b_in_the_given_direction() {
    // `right`: the edge of b moves to the right, b starts at the left
    let json = transition_doc(r#"{"type": "wipe", "dur": 0.4, "direction": "right"}"#);
    half_check(&render_ok(&json, 24, &NoAssets), BLUE, RED);
    let json = transition_doc(r#"{"type": "wipe", "dur": 0.4, "direction": "left"}"#);
    half_check(&render_ok(&json, 24, &NoAssets), RED, BLUE);
    let json = transition_doc(r#"{"type": "wipe", "dur": 0.4, "direction": "down"}"#);
    let img = render_ok(&json, 24, &NoAssets);
    assert_px_near(&img, 135, 20, BLUE, 3);
    assert_px_near(&img, 135, 460, RED, 3);
    let json = transition_doc(r#"{"type": "wipe", "dur": 0.4, "direction": "up"}"#);
    let img = render_ok(&json, 24, &NoAssets);
    assert_px_near(&img, 135, 20, RED, 3);
    assert_px_near(&img, 135, 460, BLUE, 3);
    // outside the window: a alone, then b alone
    let json = transition_doc(r#"{"type": "wipe", "dur": 0.4, "direction": "right"}"#);
    assert_px_near(&render_ok(&json, 10, &NoAssets), 20, 240, RED, 0);
    assert_px_near(&render_ok(&json, 18, &NoAssets), 20, 240, RED, 0);
    assert_px_near(&render_ok(&json, 30, &NoAssets), 250, 240, BLUE, 0);
}

#[test]
fn the_transitioned_track_is_composited_over_the_tracks_below() {
    // a green background rect below; a and b only cover the left 100 px
    let below = r##"{"type": "rect", "id": "bg", "dur": 2, "fill": "#00ff00"}"##;
    let a = r##"{"type": "rect", "id": "a", "at": 0, "dur": 1, "box": {"x": 0, "y": 0, "w": 100, "h": 480}, "fill": "#ff0000"}"##;
    let b = r##"{"type": "rect", "id": "b", "at": 0.6, "dur": 1, "box": {"x": 0, "y": 0, "w": 100, "h": 480}, "fill": "#0000ff",
        "transition": {"type": "crossfade", "dur": 0.4}}"##;
    let json = format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 270, "height": 480, "fps": 30, "background": "#000000"}},
            "tracks": [{{"id": "low", "clips": [{below}]}}, {{"id": "top", "clips": [{a}, {b}]}}]}}"##
    );
    let img = render_ok(&json, 24, &NoAssets);
    assert_px_near(&img, 50, 100, [128, 0, 128, 255], 2);
    assert_px_near(&img, 200, 100, [0, 255, 0, 255], 0);
}

#[test]
fn a_crossfade_between_translucent_clips_keeps_each_alpha() {
    let a =
        r##"{"type": "rect", "id": "a", "at": 0, "dur": 1, "opacity": 0.5, "fill": "#ff0000"}"##;
    let b = r##"{"type": "rect", "id": "b", "at": 0.6, "dur": 1, "opacity": 0.5, "fill": "#0000ff",
        "transition": {"type": "crossfade", "dur": 0.4}}"##;
    let json = doc(&format!("{a}, {b}"));
    // layers: a at 0.5 alpha, b at 0.5 alpha, mixed 50/50 -> 0.5 alpha purple
    // over black: (64, 0, 64)
    assert_px_near(
        &render_ok(&json, 24, &NoAssets),
        100,
        100,
        [64, 0, 64, 255],
        3,
    );
}

#[test]
fn video_in_a_transition_is_requested_for_both_clips() {
    let a = r#"{"type": "video", "id": "a", "src": "a.mp4", "at": 0, "dur": 1, "fit": "fill"}"#;
    let b = r#"{"type": "video", "id": "b", "src": "b.mp4", "at": 0.6, "dur": 1, "fit": "fill",
        "transition": {"type": "crossfade", "dur": 0.4}}"#;
    let json = doc(&format!("{a}, {b}"));
    let (r, _) = Renderer::new(scene(&json), Vec::new()).unwrap();
    for frame in [0u64, 10, 18, 19, 24, 29, 30, 40] {
        let assets = Mem::default()
            .video("a.mp4", solid(RED))
            .video("b.mp4", solid(BLUE));
        r.render_frame(frame, &assets, &mut FrameCache::new(false))
            .unwrap();
        same_set(assets.requests(), r.required_video_frames(frame), frame);
    }
    let names = |f: u64| -> Vec<String> {
        r.required_video_frames(f)
            .into_iter()
            .map(|(s, _)| s)
            .collect()
    };
    assert_eq!(names(10), ["a.mp4"]);
    // at the window start b has no weight yet and is not drawn
    assert_eq!(names(18), ["a.mp4"]);
    assert_eq!(names(24), ["a.mp4", "b.mp4"]);
    assert_eq!(names(35), ["b.mp4"]);
    // b's source time counts from its own start: frame 24 is 0.2 s in
    assert_eq!(r.required_video_frames(24)[1].1, secs(0.2));
    // and a missing frame inside the window is reported
    let e = r
        .render_frame(
            24,
            &Mem::default().video("a.mp4", solid(RED)),
            &mut FrameCache::new(false),
        )
        .unwrap_err();
    assert_eq!(e, RenderError::MissingAsset("b.mp4".to_string()));
}

#[test]
fn slide_shifts_video_with_the_window_for_culling() {
    // b is shifted off canvas at the start of a `left` slide: its frame is
    // not needed while it has no pixels, and both views agree
    let a = r#"{"type": "video", "id": "a", "src": "a.mp4", "at": 0, "dur": 1, "fit": "fill"}"#;
    let b = r#"{"type": "video", "id": "b", "src": "b.mp4", "at": 0.6, "dur": 1, "fit": "fill",
        "box": {"x": 10, "y": 0, "w": 100, "h": 100},
        "transition": {"type": "slide", "dur": 0.4, "direction": "left"}}"#;
    let json = doc(&format!("{a}, {b}"));
    let (r, _) = Renderer::new(scene(&json), Vec::new()).unwrap();
    for frame in [17u64, 18, 19, 24, 29, 30] {
        let assets = Mem::default()
            .video("a.mp4", solid(RED))
            .video("b.mp4", solid(BLUE));
        r.render_frame(frame, &assets, &mut FrameCache::new(false))
            .unwrap();
        same_set(assets.requests(), r.required_video_frames(frame), frame);
    }
    assert_eq!(r.required_video_frames(18).len(), 1);
    assert_eq!(r.required_video_frames(24).len(), 2);
}

#[test]
fn back_to_back_transitions_on_one_track() {
    let a = r##"{"type": "rect", "id": "a", "at": 0, "dur": 1, "fill": "#ff0000"}"##;
    let b = r##"{"type": "rect", "id": "b", "at": 0.6, "dur": 1, "fill": "#0000ff",
        "transition": {"type": "crossfade", "dur": 0.4}}"##;
    let c = r##"{"type": "rect", "id": "c", "at": 1.2, "dur": 1, "fill": "#00ff00",
        "transition": {"type": "crossfade", "dur": 0.4}}"##;
    let json = doc(&format!("{a}, {b}, {c}"));
    assert_px_near(
        &render_ok(&json, 24, &NoAssets),
        100,
        100,
        [128, 0, 128, 255],
        2,
    );
    assert_px_near(&render_ok(&json, 30, &NoAssets), 100, 100, BLUE, 0);
    assert_px_near(&render_ok(&json, 33, &NoAssets), 100, 100, BLUE, 0);
    assert_px_near(
        &render_ok(&json, 42, &NoAssets),
        100,
        100,
        [0, 128, 128, 255],
        2,
    );
    assert_px_near(
        &render_ok(&json, 48, &NoAssets),
        100,
        100,
        [0, 255, 0, 255],
        0,
    );
}

#[test]
fn an_outgoing_group_with_a_clip_and_opacity_crossfades() {
    let a = r##"{"type": "group", "id": "a", "at": 0, "dur": 1, "opacity": 0.5,
        "clip": {"type": "rect", "x": 0, "y": 0, "w": 135, "h": 480},
        "children": [{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000"}]}"##;
    let b = r##"{"type": "rect", "id": "b", "at": 0.6, "dur": 1, "fill": "#0000ff",
        "transition": {"type": "crossfade", "dur": 0.4}}"##;
    let json = doc(&format!("{a}, {b}"));
    let img = render_ok(&json, 24, &NoAssets);
    // left: a at 0.5 alpha faded to 0.25 plus b at 0.5; right: b only
    assert_px_near(&img, 50, 100, [64, 0, 128, 255], 3);
    assert_px_near(&img, 200, 100, [0, 0, 128, 255], 3);
}

#[test]
fn the_last_frame_of_a_window_is_almost_all_b() {
    let json = transition_doc(r#"{"type": "crossfade", "dur": 0.4}"#);
    // frame 29 is raw 11/12, eased 0.9977
    let got = px(&render_ok(&json, 29, &NoAssets), 100, 100);
    assert!(got[0] <= 3 && got[2] >= 252 && got[1] == 0, "{got:?}");
    assert_px_near(&render_ok(&json, 30, &NoAssets), 100, 100, BLUE, 0);
    let json = transition_doc(r#"{"type": "slide", "dur": 0.4, "direction": "left"}"#);
    let img = render_ok(&json, 29, &NoAssets);
    assert_px_near(&img, 100, 100, BLUE, 0);
}

#[test]
fn unusable_decoded_images_are_errors_not_panics() {
    let json = doc(&image_node(r#""box": {"x": 0, "y": 0, "w": 10, "h": 10}"#));
    let empty = Arc::new(Image {
        width: 0,
        height: 0,
        rgba: Vec::new(),
    });
    let short = Arc::new(Image {
        width: 4,
        height: 2,
        rgba: vec![0; 10],
    });
    for bad in [empty, short] {
        let e = render(&json, 0, &Mem::default().image("pic", bad)).unwrap_err();
        assert!(matches!(e, RenderError::Unsupported { .. }), "{e:?}");
    }
    let json = doc(
        r#"{"type": "video", "id": "v", "src": "clip.mp4", "dur": 1, "box": {"x": 0, "y": 0, "w": 10, "h": 10}}"#,
    );
    let short = Arc::new(Image {
        width: 4,
        height: 2,
        rgba: vec![0; 10],
    });
    let e = render(&json, 0, &Mem::default().video("clip.mp4", short)).unwrap_err();
    assert!(matches!(e, RenderError::Unsupported { .. }), "{e:?}");
}
