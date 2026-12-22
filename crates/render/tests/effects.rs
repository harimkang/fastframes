//! Effects, blend modes and backdrop blur.

mod common;

use common::{
    assert_golden, assert_px_near, doc, doc_tracks, px, render_json, renderer, text_doc,
    text_renderer, NoMedia,
};
use fastframes_render::FrameCache;

const BLACK: [u8; 4] = [0, 0, 0, 255];

/// A 100x100 rect centered on the 270x480 canvas (x 85..185, y 190..290).
fn square(fill: &str, extra: &str) -> String {
    format!(
        r##"{{"type": "rect", "id": "r", "dur": 1, "box": {{"x": 85, "y": 190, "w": 100, "h": 100}},
            "fill": "{fill}"{extra}}}"##
    )
}

fn full(fill: &str, effect: &str) -> pix::Px {
    let img = render_json(
        &doc(&format!(
            r##"{{"type": "rect", "id": "r", "dur": 1, "fill": "{fill}", "effects": [{effect}]}}"##
        )),
        0,
    );
    pix::Px(px(&img, 135, 240))
}

mod pix {
    /// A pixel, for readable assertions.
    #[derive(Debug, PartialEq)]
    pub struct Px(pub [u8; 4]);

    impl Px {
        pub fn near(&self, want: [u8; 4], tol: u8) {
            assert!(
                self.0.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= tol),
                "pixel {:?}, want {want:?} (±{tol})",
                self.0
            );
        }
    }
}

// --- color matrices -------------------------------------------------------------

#[test]
fn brightness_half_on_white() {
    full("#ffffff", r#"{"type": "brightness", "amount": 0.5}"#).near([128, 128, 128, 255], 1);
}

#[test]
fn grayscale_and_saturate_zero_on_red() {
    full("#ff0000", r#"{"type": "grayscale", "amount": 1}"#).near([54, 54, 54, 255], 1);
    full("#ff0000", r#"{"type": "saturate", "amount": 0}"#).near([54, 54, 54, 255], 1);
}

#[test]
fn invert_sepia_and_hue_rotate() {
    full("#ff0000", r#"{"type": "invert", "amount": 1}"#).near([0, 255, 255, 255], 1);
    full("#ffffff", r#"{"type": "sepia", "amount": 1}"#).near([255, 255, 239, 255], 1);
    full("#ff0000", r#"{"type": "hue_rotate", "deg": 180}"#).near([0, 109, 109, 255], 1);
}

#[test]
fn contrast_two_pushes_light_grey_to_white() {
    let p = full("#bfbfbf", r#"{"type": "contrast", "amount": 2}"#);
    assert!(p.0[..3].iter().all(|c| *c >= 253), "{p:?}");
}

#[test]
fn brightness_ten_on_white_stays_white() {
    full("#ffffff", r#"{"type": "brightness", "amount": 10}"#).near([255, 255, 255, 255], 0);
}

// --- blur and drop shadow -------------------------------------------------------

#[test]
fn blur_spreads_a_square() {
    let img = render_json(
        &doc(&square(
            "#ffffff",
            r#", "effects": [{"type": "blur", "radius": 10}]"#,
        )),
        0,
    );
    assert_px_near(&img, 135, 240, [255, 255, 255, 255], 1);
    // 35 px left of the left edge, and 35 px below the bottom edge.
    assert_px_near(&img, 50, 240, BLACK, 0);
    assert_px_near(&img, 135, 324, BLACK, 0);
    // The edge column is about half covered.
    assert_px_near(&img, 85, 240, [128, 128, 128, 255], 8);
    assert_px_near(&img, 184, 240, [128, 128, 128, 255], 8);
}

#[test]
fn blur_sees_past_the_canvas_edge() {
    // The rect runs 100 px past both sides; blurred, the canvas edge stays
    // white because the layer holds what lies beyond it.
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": -100, "y": 0, "w": 470, "h": 480},
                "fill": "#ffffff", "effects": [{"type": "blur", "radius": 10}]}"##,
        ),
        0,
    );
    assert_px_near(&img, 0, 240, [255, 255, 255, 255], 1);
    assert_px_near(&img, 269, 240, [255, 255, 255, 255], 1);
}

#[test]
fn drop_shadow_falls_beside_the_node() {
    let json = doc_tracks(&[
        r##"{"type": "rect", "id": "bg", "dur": 1, "fill": "#808080"}"##,
        &square(
            "#ffffff",
            r##", "effects": [{"type": "drop_shadow", "dx": 10, "dy": 0, "blur": 0, "color": "#000000"}]"##,
        ),
    ]);
    let img = render_json(&json, 0);
    assert_px_near(&img, 189, 240, BLACK, 0);
    assert_px_near(&img, 135, 240, [255, 255, 255, 255], 0);
    assert_px_near(&img, 80, 240, [128, 128, 128, 255], 0);
    assert_px_near(&img, 196, 240, [128, 128, 128, 255], 0);
}

#[test]
fn effects_follow_the_clip() {
    // Effects come before the clip: the blur is cut at the clip edge.
    let img = render_json(
        &doc(&square(
            "#ffffff",
            r#", "effects": [{"type": "blur", "radius": 10}], "clip": {"type": "rect", "x": -50, "y": 0, "w": 100, "h": 100}"#,
        )),
        0,
    );
    // Left of the box, inside the clip: blurred spill.
    assert!(px(&img, 80, 240)[0] > 40, "{:?}", px(&img, 80, 240));
    // Right half of the box is clipped away.
    assert_px_near(&img, 150, 240, BLACK, 0);
}

// --- blend ----------------------------------------------------------------------

fn blend_over(background: &str, fill: &str, mode: &str) -> [u8; 4] {
    let json = doc_tracks(&[
        &format!(r##"{{"type": "rect", "id": "bg", "dur": 1, "fill": "{background}"}}"##),
        &square(fill, &format!(r#", "blend": "{mode}""#)),
    ]);
    px(&render_json(&json, 0), 135, 240)
}

#[test]
fn blend_modes_combine_with_the_background() {
    pix::Px(blend_over("#808080", "#ff0000", "multiply")).near([128, 0, 0, 255], 1);
    pix::Px(blend_over("#808080", "#808080", "screen")).near([192, 192, 192, 255], 1);
    pix::Px(blend_over("#ff0000", "#ffffff", "difference")).near([0, 255, 255, 255], 1);
    pix::Px(blend_over("#808080", "#ff0000", "normal")).near([255, 0, 0, 255], 0);
}

// --- backdrop -------------------------------------------------------------------

/// White vertical stripes 10 px wide every 20 px, over black.
fn stripes() -> String {
    let mut d = String::new();
    for i in 0..14 {
        let x = i * 20;
        d.push_str(&format!("M{x} 0 H{} V480 H{x} Z ", x + 10));
    }
    format!(
        r##"{{"type": "path", "id": "stripes", "dur": 1, "d": "{}", "fill": "#ffffff"}}"##,
        d.trim()
    )
}

#[test]
fn backdrop_blurs_only_under_the_shape() {
    let glass = r##"{"type": "rect", "id": "glass", "dur": 1, "box": {"x": 60, "y": 140, "w": 150, "h": 200},
        "fill": "#ffffff20", "backdrop": {"blur": 12}}"##;
    let json = doc_tracks(&[&stripes(), glass]);
    let img = render_json(&json, 0);
    let row: Vec<u8> = (80..190).map(|x| px(&img, x, 240)[0]).collect();
    let (lo, hi) = (row.iter().min().unwrap(), row.iter().max().unwrap());
    assert!(hi - lo < 40, "stripes inside the glass: {lo}..{hi}");
    // Outside the glass the stripes are untouched.
    assert_px_near(&img, 5, 240, [255, 255, 255, 255], 0);
    assert_px_near(&img, 15, 240, BLACK, 0);
    assert_px_near(&img, 85, 100, [255, 255, 255, 255], 0);
    assert_px_near(&img, 95, 100, BLACK, 0);
}

#[test]
fn backdrop_inside_a_clip_stays_inside_it() {
    let glass = r##"{"type": "rect", "id": "glass", "dur": 1, "box": {"x": 60, "y": 140, "w": 150, "h": 200},
        "backdrop": {"blur": 12}, "clip": {"type": "rect", "w": 75}}"##;
    let img = render_json(&doc_tracks(&[&stripes(), glass]), 0);
    // Left half blurred, right half still crisp stripes.
    let left: Vec<u8> = (70..120).map(|x| px(&img, x, 240)[0]).collect();
    assert!(left.iter().max().unwrap() - left.iter().min().unwrap() < 40);
    assert_px_near(&img, 165, 240, [255, 255, 255, 255], 0);
    assert_px_near(&img, 175, 240, BLACK, 0);
}

// --- animation ------------------------------------------------------------------

#[test]
fn animated_blur_starts_unblurred() {
    let plain = render_json(&doc(&square("#ffffff", "")), 0);
    let animated = render_json(
        &doc(&square(
            "#ffffff",
            r#", "effects": [{"type": "blur", "radius": 0}],
                "animate": [{"prop": "effects.0.radius", "from": 0, "to": 20, "dur": 1}]"#,
        )),
        0,
    );
    assert_eq!(plain, animated);
    let later = render_json(
        &doc(&square(
            "#ffffff",
            r#", "effects": [{"type": "blur", "radius": 0}],
                "animate": [{"prop": "effects.0.radius", "from": 0, "to": 20, "dur": 1}]"#,
        )),
        20,
    );
    assert_ne!(plain, later);
}

#[test]
fn spring_overshoot_on_an_effect_is_clamped() {
    let json = doc(&square(
        "#ff0000",
        r#", "effects": [{"type": "grayscale", "amount": 0}],
            "animate": [{"prop": "effects.0.amount", "from": 0, "to": 1, "dur": 1,
                         "ease": {"type": "spring", "stiffness": 300, "damping": 4}}]"#,
    ));
    let r = renderer(&json);
    let mut cache = FrameCache::new(false);
    for f in 0..30 {
        let img = r.render_frame(f, &NoMedia, &mut cache).unwrap();
        let p = px(&img, 135, 240);
        // Between red and its gray: never inverted by an overshoot.
        assert!(p[0] >= 54 && p[1] <= 54 && p[2] <= 54, "frame {f}: {p:?}");
    }
}

// --- review focus ---------------------------------------------------------------

#[test]
fn zero_size_layer_draws_nothing() {
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 10, "y": 10, "w": 0, "h": 100},
                "fill": "#ffffff", "effects": [{"type": "blur", "radius": 20},
                {"type": "drop_shadow", "dx": 5, "dy": 5, "blur": 10, "color": "#ff0000"}], "blend": "screen"}"##,
        ),
        0,
    );
    assert!(img.rgba.chunks_exact(4).all(|p| p == BLACK));
}

#[test]
fn effects_on_transparent_node_draw_nothing() {
    let img = render_json(
        &doc(&square(
            "#ffffff00",
            r##", "effects": [{"type": "drop_shadow", "dx": 5, "dy": 5, "blur": 10, "color": "#ff0000"},
                {"type": "invert", "amount": 1}, {"type": "brightness", "amount": 10},
                {"type": "contrast", "amount": 0}, {"type": "blur", "radius": 8}], "blend": "plus""##,
        )),
        0,
    );
    assert!(img.rgba.chunks_exact(4).all(|p| p == BLACK));
}

// --- cache ----------------------------------------------------------------------

#[test]
fn effects_render_the_same_with_and_without_the_cache() {
    let json = text_doc(
        30,
        "#203040",
        &[
            r##"{"type": "rect", "id": "card", "dur": 1, "box": {"x": 30, "y": 60, "w": 210, "h": 140},
                "fill": "#e0e7ff", "radius": 18,
                "effects": [{"type": "drop_shadow", "dx": 0, "dy": 10, "blur": 24, "color": "#00000099"}],
                "animate": [{"prop": "box.y", "from": 60, "to": 90, "dur": 1}]}"##,
            r##"{"type": "text", "id": "t", "dur": 1, "box": {"x": 20, "y": 240, "w": 230},
                "text": "Blurred", "font": "bold", "size": 48, "fill": "#ffffff",
                "effects": [{"type": "blur", "radius": 3}],
                "animate": [{"prop": "effects.0.radius", "from": 3, "to": 0, "dur": 1}]}"##,
            r##"{"type": "group", "id": "g", "dur": 1, "blend": "screen", "children": [
                {"type": "ellipse", "id": "e1", "dur": 1, "box": {"x": 40, "y": 330, "w": 120, "h": 120}, "fill": "#ff3366"},
                {"type": "text", "id": "t2", "dur": 1, "box": {"x": 60, "y": 360, "w": 200},
                 "text": "Screen", "font": "regular", "size": 36, "fill": "#33ccff"}
            ], "animate": [{"prop": "transform.rotate", "from": 0, "to": 10, "dur": 1}]}"##,
        ],
    );
    let (r, _) = text_renderer(&json);
    let mut on = FrameCache::new(true);
    let mut off = FrameCache::new(false);
    for f in 0..20 {
        let a = r.render_frame(f, &NoMedia, &mut on).unwrap();
        let b = r.render_frame(f, &NoMedia, &mut off).unwrap();
        assert_eq!(a, b, "frame {f}");
    }
    assert!(!on.is_empty());
}

// --- goldens --------------------------------------------------------------------

fn golden_tracks(background: &str, clips: &[&str]) -> String {
    doc_tracks(clips).replace(
        r##""background": "#000000""##,
        &format!(r#""background": "{background}""#),
    )
}

#[test]
fn golden_effects_blur_shadow() {
    let json = golden_tracks(
        "#1e293b",
        &[
            // A card with a soft drop shadow.
            r##"{"type": "rect", "id": "card", "dur": 1, "box": {"x": 35, "y": 40, "w": 200, "h": 120},
                "fill": "#f8fafc", "radius": 20,
                "effects": [{"type": "drop_shadow", "dx": 0, "dy": 14, "blur": 30, "color": "#000000b0"}]}"##,
            // A blurred glow behind a crisp ring.
            r##"{"type": "ellipse", "id": "glow", "dur": 1, "box": {"x": 60, "y": 200, "w": 150, "h": 150},
                "fill": "#22d3ee", "effects": [{"type": "blur", "radius": 18}]}"##,
            r##"{"type": "ellipse", "id": "ring", "dur": 1, "box": {"x": 85, "y": 225, "w": 100, "h": 100},
                "stroke": {"color": "#ffffff", "width": 6}}"##,
            // Color effects on a gradient strip: hue rotation, then grayscale on half.
            r##"{"type": "rect", "id": "hue", "dur": 1, "box": {"x": 20, "y": 380, "w": 110, "h": 70},
                "fill": {"type": "linear", "from": [0, 0], "to": [1, 0],
                         "stops": [{"offset": 0, "color": "#ef4444"}, {"offset": 1, "color": "#eab308"}]},
                "effects": [{"type": "hue_rotate", "deg": 120}, {"type": "saturate", "amount": 1.5}]}"##,
            r##"{"type": "rect", "id": "gray", "dur": 1, "box": {"x": 140, "y": 380, "w": 110, "h": 70},
                "fill": {"type": "linear", "from": [0, 0], "to": [1, 0],
                         "stops": [{"offset": 0, "color": "#ef4444"}, {"offset": 1, "color": "#eab308"}]},
                "effects": [{"type": "sepia", "amount": 0.8}, {"type": "contrast", "amount": 1.3},
                            {"type": "drop_shadow", "dx": 4, "dy": 4, "blur": 6, "color": "#000000"}]}"##,
        ],
    );
    assert_golden("effects-blur-shadow", &render_json(&json, 0));
}

#[test]
fn golden_blend_modes() {
    let modes = [
        "multiply",
        "screen",
        "overlay",
        "darken",
        "lighten",
        "color-dodge",
        "color-burn",
        "hard-light",
        "soft-light",
        "difference",
        "exclusion",
        "hue",
        "saturation",
        "color",
        "luminosity",
        "plus",
    ];
    let mut clips = vec![r##"{"type": "rect", "id": "bg", "dur": 1,
        "fill": {"type": "linear", "from": [0, 0], "to": [1, 1],
                 "stops": [{"offset": 0, "color": "#1d4ed8"}, {"offset": 0.5, "color": "#f472b6"},
                           {"offset": 1, "color": "#facc15"}]}}"##
        .to_string()];
    for (i, mode) in modes.iter().enumerate() {
        let (col, row) = (i % 4, i / 4);
        clips.push(format!(
            r##"{{"type": "rect", "id": "m{i}", "dur": 1,
                "box": {{"x": {}, "y": {}, "w": 52, "h": 80}}, "radius": 8,
                "fill": {{"type": "linear", "from": [0, 0], "to": [0, 1],
                         "stops": [{{"offset": 0, "color": "#ff8a00"}}, {{"offset": 1, "color": "#3b82f6"}}]}},
                "blend": "{mode}"}}"##,
            14 + col * 64,
            56 + row * 96
        ));
    }
    let refs: Vec<&str> = clips.iter().map(String::as_str).collect();
    assert_golden(
        "blend-modes",
        &render_json(&golden_tracks("#000000", &refs), 0),
    );
}

#[test]
fn golden_backdrop_glass() {
    let json = golden_tracks(
        "#0f172a",
        &[
            r##"{"type": "ellipse", "id": "b1", "dur": 1, "box": {"x": 10, "y": 90, "w": 160, "h": 160}, "fill": "#f43f5e"}"##,
            r##"{"type": "ellipse", "id": "b2", "dur": 1, "box": {"x": 120, "y": 200, "w": 140, "h": 140}, "fill": "#22c55e"}"##,
            r##"{"type": "rect", "id": "b3", "dur": 1, "box": {"x": 40, "y": 300, "w": 90, "h": 120},
                "fill": "#3b82f6", "transform": {"rotate": 20}}"##,
            &stripes().replace("#ffffff", "#ffffff40"),
            r##"{"type": "rect", "id": "glass", "dur": 1, "box": {"x": 35, "y": 150, "w": 200, "h": 200},
                "radius": 28, "fill": "#ffffff24", "stroke": {"color": "#ffffff66", "width": 2},
                "backdrop": {"blur": 14, "brightness": 1.1, "saturate": 1.5}}"##,
        ],
    );
    assert_golden("backdrop-glass", &render_json(&json, 0));
}

#[test]
fn video_within_reach_of_a_blur_is_requested() {
    // The video lies just past the right edge, but the group's blur pulls it
    // onto the canvas, so the draw needs its frame.
    let json = doc(
        r##"{"type": "group", "id": "g", "dur": 1, "effects": [{"type": "blur", "radius": 20}],
            "children": [{"type": "video", "id": "v", "dur": 1, "src": "v.mp4",
                          "box": {"x": 275, "y": 100, "w": 100, "h": 100}}]}"##,
    );
    let r = renderer(&json);
    let frames = r.required_video_frames(0);
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert_eq!(frames[0].0, "v.mp4");
}

// --- edges, large blurs ---------------------------------------------------------

fn white_doc(clips: &[&str]) -> String {
    doc_tracks(clips).replace(
        r##""background": "#000000""##,
        r##""background": "#ffffff""##,
    )
}

#[test]
fn backdrop_at_the_canvas_edges_keeps_the_canvas_opaque() {
    let glass = |id: &str, x: i32, y: i32, w: i32, h: i32| {
        format!(
            r##"{{"type": "rect", "id": "{id}", "dur": 1, "box": {{"x": {x}, "y": {y}, "w": {w}, "h": {h}}},
                "backdrop": {{"blur": 20}}}}"##
        )
    };
    let clips = [
        glass("top", 0, 0, 270, 60),
        glass("bottom", 0, 420, 270, 60),
        glass("left", 0, 100, 50, 280),
        glass("right", 220, 100, 50, 280),
    ];
    let refs: Vec<&str> = clips.iter().map(String::as_str).collect();
    let img = render_json(&white_doc(&refs), 0);
    for (x, y) in [
        (0, 0),
        (269, 0),
        (0, 479),
        (269, 479),
        (135, 0),
        (135, 479),
        (0, 240),
        (269, 240),
    ] {
        assert_px_near(&img, x, y, [255, 255, 255, 255], 2);
    }
}

#[test]
fn backdrop_in_a_layer_at_the_canvas_edge_keeps_the_layer_opaque() {
    // The group is a layer (opacity 0.5) whose white rect covers the canvas
    // and more, so the layer ends at the canvas edge; the glass sits on that
    // edge. Its blur repeats the layer's edge pixels, so the edge stays like
    // the middle.
    let json = doc(r##"{"type": "group", "id": "g", "dur": 1, "opacity": 0.5,
            "children": [
                {"type": "rect", "id": "w", "dur": 1, "fill": "#ffffff",
                 "box": {"x": -20, "y": -20, "w": 310, "h": 520}},
                {"type": "rect", "id": "glass", "dur": 1, "box": {"x": 0, "y": 0, "w": 270, "h": 40},
                 "backdrop": {"blur": 15}}
            ]}"##);
    let img = render_json(&json, 0);
    assert_px_near(&img, 135, 240, [128, 128, 128, 255], 1);
    for (x, y) in [(0, 0), (269, 0), (135, 0), (0, 20)] {
        assert_px_near(&img, x, y, [128, 128, 128, 255], 2);
    }
}

#[test]
fn large_scaled_blur_falls_off_smoothly() {
    let json = r##"{"format": "fastframes", "version": 1,
        "canvas": {"width": 1080, "height": 1920, "fps": 30, "background": "#000000"},
        "tracks": [{"id": "t", "clips": [{"type": "rect", "id": "r", "dur": 1,
            "box": {"x": 340, "y": 0, "w": 400, "h": 350}, "fill": "#ffffff",
            "transform": {"scale": 2}, "effects": [{"type": "blur", "radius": 250}]}]}]}"##;
    let img = render_json(json, 0);
    let col: Vec<u8> = (525..1920).map(|y| px(&img, 540, y)[0]).collect();
    for (i, w) in col.windows(2).enumerate() {
        assert!(w[1] <= w[0], "rises at y {}: {} -> {}", 525 + i, w[0], w[1]);
        assert!(
            w[0] - w[1] <= 2,
            "step at y {}: {} -> {}",
            525 + i,
            w[0],
            w[1]
        );
    }
    assert!(*col.last().unwrap() <= 2, "{:?}", col.last());
}

#[test]
fn backdrop_over_translucent_content_keeps_its_value() {
    // A half-transparent white rect inside a layer (opacity 0.99); a glass
    // without fill over its flat interior must leave it as it is.
    let group = |glass: &str| {
        doc(&format!(
            r##"{{"type": "group", "id": "g", "dur": 1, "opacity": 0.99,
                "box": {{"x": 35, "y": 140, "w": 200, "h": 200}},
                "children": [{{"type": "rect", "id": "w", "dur": 1, "fill": "#ffffff80"}}{glass}]}}"##
        ))
    };
    let plain = render_json(&group(""), 0);
    let glass = render_json(
        &group(
            r##", {"type": "rect", "id": "glass", "dur": 1, "box": {"x": 50, "y": 50, "w": 100, "h": 100},
                 "backdrop": {"blur": 4}}"##,
        ),
        0,
    );
    let want = px(&plain, 135, 240);
    for (x, y) in [(135, 240), (110, 215), (160, 265)] {
        assert_px_near(&glass, x, y, want, 2);
    }
}

// --- backdrop sampling: only inside the glass ----------------------------------

#[test]
fn backdrop_at_a_layer_edge_keeps_the_layer_opaque() {
    // The group is a layer narrower than the canvas (opacity 0.5) that its
    // white rect fills; the glass sits on the layer's top edge. The backdrop
    // samples only inside the glass, so nothing outside the layer darkens it.
    let json = doc(
        r##"{"type": "group", "id": "g", "dur": 1, "opacity": 0.5, "box": {"x": 35, "y": 140, "w": 200, "h": 200},
            "children": [
                {"type": "rect", "id": "w", "dur": 1, "fill": "#ffffff"},
                {"type": "rect", "id": "glass", "dur": 1, "box": {"x": 0, "y": 0, "w": 200, "h": 40},
                 "backdrop": {"blur": 15}}
            ]}"##,
    );
    let img = render_json(&json, 0);
    assert_px_near(&img, 135, 240, [128, 128, 128, 255], 1);
    for (x, y) in [
        (35, 140),
        (234, 140),
        (135, 140),
        (35, 160),
        (35, 141),
        (35, 142),
        (36, 140),
    ] {
        assert_px_near(&img, x, y, [128, 128, 128, 255], 2);
    }
}

#[test]
fn backdrop_in_an_effect_group_at_the_canvas_edge_changes_nothing_flat() {
    // A blurred group whose white content ends at the canvas edges; its
    // layer reaches past the canvas. A glass inside it at the top edge
    // leaves the flat parts as they are without the glass.
    let group = |glass: &str| {
        doc(&format!(
            r##"{{"type": "group", "id": "g", "dur": 1, "effects": [{{"type": "blur", "radius": 2}}],
                "children": [{{"type": "rect", "id": "w", "dur": 1, "fill": "#ffffff",
                               "box": {{"x": 0, "y": 0, "w": 270, "h": 480}}}}{glass}]}}"##
        ))
    };
    let plain = render_json(&group(""), 0);
    let glass = render_json(
        &group(
            r##", {"type": "rect", "id": "glass", "dur": 1, "box": {"x": 0, "y": 0, "w": 270, "h": 60},
                 "backdrop": {"blur": 15}}"##,
        ),
        0,
    );
    for (x, y) in [(135, 30), (20, 20), (250, 40), (135, 10), (135, 240)] {
        assert_px_near(&glass, x, y, px(&plain, x, y), 2);
    }
}

#[test]
fn transparency_inside_the_glass_is_kept() {
    // In a translucent group, the glass lies half over a white rect and half
    // over nothing: the empty half stays empty and the boundary blurs.
    let json = doc(r##"{"type": "group", "id": "g", "dur": 1, "opacity": 0.5,
            "children": [
                {"type": "rect", "id": "w", "dur": 1, "fill": "#ffffff", "box": {"x": 35, "y": 140, "w": 100, "h": 200}},
                {"type": "rect", "id": "glass", "dur": 1, "box": {"x": 35, "y": 200, "w": 200, "h": 60},
                 "backdrop": {"blur": 6}}
            ]}"##);
    let img = render_json(&json, 0);
    assert_px_near(&img, 60, 230, [128, 128, 128, 255], 2);
    assert_px_near(&img, 200, 230, [0, 0, 0, 255], 1);
    let edge = px(&img, 132, 230)[0];
    assert!(edge > 10 && edge < 118, "boundary not blurred: {edge}");
}

#[test]
fn rotated_glass_samples_its_bounding_box() {
    // A rotated glass over the corner of a white canvas: its device bounding
    // box reaches past the canvas, where the edge pixels repeat.
    let json = white_doc(&[r##"{"type": "rect", "id": "glass", "dur": 1,
        "box": {"x": -40, "y": -40, "w": 120, "h": 120}, "transform": {"rotate": 30},
        "backdrop": {"blur": 12}}"##]);
    let img = render_json(&json, 0);
    for (x, y) in [(0, 0), (20, 0), (0, 20), (30, 30), (60, 5)] {
        assert_px_near(&img, x, y, [255, 255, 255, 255], 2);
    }
}
