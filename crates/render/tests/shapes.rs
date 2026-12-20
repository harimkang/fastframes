mod common;

use common::{
    assert_golden, assert_px_near, doc, doc_tracks, layout_json, px, render_json, renderer, NoMedia,
};
use fastframes_render::{FrameCache, RenderError};

const BLACK: [u8; 4] = [0, 0, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

fn all_pixels(img: &fastframes_render::Image, want: [u8; 4]) -> bool {
    img.rgba.chunks_exact(4).all(|p| p == want)
}

#[test]
fn full_canvas_rect_fills_every_pixel() {
    let img = render_json(
        &doc(r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000"}"##),
        0,
    );
    assert_eq!((img.width, img.height), (270, 480));
    assert_eq!(img.rgba.len(), 270 * 480 * 4);
    assert!(all_pixels(&img, RED));
}

#[test]
fn half_opacity_blends_over_the_background() {
    let img = render_json(
        &doc(r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "opacity": 0.5}"##),
        0,
    );
    assert_px_near(&img, 135, 240, [128, 0, 0, 255], 1);
    assert_px_near(&img, 0, 0, [128, 0, 0, 255], 1);
}

#[test]
fn half_opacity_with_fill_and_stroke_uses_a_layer() {
    // The stroke overlaps the fill; with a layer the overlap is not darker.
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 35, "y": 140, "w": 200, "h": 200},
                "fill": "#ff0000", "stroke": {"color": "#ff0000", "width": 20}, "opacity": 0.5}"##,
        ),
        0,
    );
    // Inside the fill and under the inner half of the stroke: same value.
    assert_px_near(&img, 135, 240, [128, 0, 0, 255], 1);
    assert_px_near(&img, 38, 240, [128, 0, 0, 255], 1);
    // Outer half of the stroke.
    assert_px_near(&img, 30, 240, [128, 0, 0, 255], 1);
}

#[test]
fn rotation_about_the_center_swaps_extents() {
    // 200x50 centered on (135, 240); rotated 90 degrees it covers x 110..160,
    // y 140..340.
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 35, "y": 215, "w": 200, "h": 50},
                "fill": "#ff0000", "transform": {"rotate": 90}}"##,
        ),
        0,
    );
    assert_px_near(&img, 135, 145, RED, 0);
    assert_px_near(&img, 135, 335, RED, 0);
    assert_px_near(&img, 112, 240, RED, 0);
    assert_px_near(&img, 157, 240, RED, 0);
    assert_px_near(&img, 50, 240, BLACK, 0);
    assert_px_near(&img, 220, 240, BLACK, 0);
    assert_px_near(&img, 135, 135, BLACK, 0);
    assert_px_near(&img, 105, 240, BLACK, 0);
}

#[test]
fn linear_gradient_edges_match_the_stops() {
    let img = render_json(
        &doc(r##"{"type": "rect", "id": "r", "dur": 1,
                "fill": {"type": "linear", "from": [0, 0.5], "to": [1, 0.5],
                         "stops": [{"offset": 0, "color": "#ff0000"}, {"offset": 1, "color": "#0000ff"}]}}"##),
        0,
    );
    assert_px_near(&img, 0, 240, RED, 2);
    assert_px_near(&img, 269, 240, [0, 0, 255, 255], 2);
    assert_px_near(&img, 0, 0, RED, 2);
}

#[test]
fn ellipse_clip_leaves_corners_untouched() {
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ffffff", "clip": {"type": "ellipse"}}"##,
        ),
        0,
    );
    for (x, y) in [(0, 0), (269, 0), (0, 479), (269, 479), (10, 10)] {
        assert_px_near(&img, x, y, BLACK, 0);
    }
    assert_px_near(&img, 135, 240, WHITE, 0);
    assert_px_near(&img, 135, 5, WHITE, 0);
}

#[test]
fn rect_clip_with_offset_cuts_the_node() {
    let img = render_json(
        &doc(r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ffffff",
                "clip": {"type": "rect", "x": 100, "y": 100, "w": 50, "h": 50}}"##),
        0,
    );
    assert_px_near(&img, 125, 125, WHITE, 0);
    assert_px_near(&img, 95, 125, BLACK, 0);
    assert_px_near(&img, 125, 155, BLACK, 0);
}

#[test]
fn node_outside_its_time_range_is_absent() {
    let json = doc_tracks(&[
        r##"{"type": "rect", "id": "bg", "dur": 3, "fill": "#000000"}"##,
        r##"{"type": "rect", "id": "r", "at": 1, "dur": 1, "fill": "#ff0000"}"##,
    ]);
    assert!(all_pixels(&render_json(&json, 0), BLACK));
    assert!(all_pixels(&render_json(&json, 29), BLACK));
    assert!(all_pixels(&render_json(&json, 30), RED));
    assert!(all_pixels(&render_json(&json, 59), RED));
    assert!(all_pixels(&render_json(&json, 60), BLACK));
}

#[test]
fn degenerate_geometry_renders_the_background() {
    for clip in [
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "box": {"x": 0, "y": 0, "w": 0}}"##,
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "box": {"x": 0, "y": 0, "h": 0}}"##,
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "transform": {"scale": 0}}"##,
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "transform": {"scale": {"x": 1, "y": 0}}}"##,
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "opacity": 0}"##,
        r##"{"type": "ellipse", "id": "r", "dur": 1, "fill": "#ff0000", "box": {"x": 10, "y": 10, "w": 0, "h": 0},
            "shadow": {"dx": 0, "dy": 0, "blur": 10, "color": "#ffffff"}}"##,
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "clip": {"type": "rect", "w": 0}}"##,
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "box": {"x": 5000, "y": -9000, "w": 10, "h": 10},
            "shadow": {"dx": 0, "dy": 0, "blur": 4, "color": "#ffffff"}}"##,
        r##"{"type": "group", "id": "g", "dur": 1, "box": {"x": 0, "y": 0, "w": 0},
            "children": [{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000", "box": {"x": 0, "y": 0, "w": 50, "h": 50}}]}"##,
        r##"{"type": "path", "id": "p", "dur": 1, "d": "M 0 0 L 100 0", "fill": "#ff0000"}"##,
    ] {
        let img = render_json(&doc(clip), 0);
        assert!(all_pixels(&img, BLACK), "{clip}");
    }
}

#[test]
fn empty_tracks_render_the_background() {
    let json = r##"{"format": "fastframes", "version": 1,
        "canvas": {"width": 270, "height": 480, "fps": 30, "background": "#336699"},
        "tracks": []}"##;
    let img = render_json(json, 0);
    assert!(all_pixels(&img, [0x33, 0x66, 0x99, 255]));
}

#[test]
fn huge_blur_is_bounded_and_finite() {
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 85, "y": 190, "w": 100, "h": 100},
                "fill": "#ff0000", "shadow": {"dx": 0, "dy": 0, "blur": 1000000, "color": "#ffffff"}}"##,
        ),
        0,
    );
    assert_px_near(&img, 135, 240, RED, 0);
    // The shadow is spread so thin that it is invisible.
    assert_px_near(&img, 10, 10, BLACK, 1);
}

#[test]
fn large_blur_on_a_large_node_keeps_the_shadow() {
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": -100000, "y": -100000, "w": 200000, "h": 100240},
                "fill": "#ff0000", "shadow": {"dx": 0, "dy": 0, "blur": 400, "color": "#ffffff"}}"##,
        ),
        0,
    );
    // The node covers the top half; below its edge the wide shadow fades out
    // but is still visible.
    assert_px_near(&img, 135, 10, RED, 0);
    let below = px(&img, 135, 479);
    assert!(below[0] < 250 && below[0] > 5, "{below:?}");
}

#[test]
fn animated_box_and_fill_take_effect() {
    let json = doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "box": {"x": 0, "y": 0, "w": 50, "h": 50}, "fill": "#ff0000",
            "animate": [{"prop": "box.x", "from": 0, "to": 200, "dur": 1},
                        {"prop": "fill", "to": "#0000ff", "dur": 1}]}"##,
    );
    let img = render_json(&json, 0);
    assert_px_near(&img, 25, 25, RED, 0);
    let img = render_json(&json, 30);
    assert_px_near(&img, 225, 25, [0, 0, 255, 255], 0);
    assert_px_near(&img, 25, 25, BLACK, 0);
}

#[test]
fn animated_clip_and_shadow_take_effect() {
    let json = doc_tracks(&[
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff", "clip": {"type": "rect", "w": 10},
            "animate": [{"prop": "clip.w", "to": 270, "dur": 1}]}"##,
        r##"{"type": "rect", "id": "s", "dur": 2, "box": {"x": 0, "y": 400, "w": 20, "h": 20}, "fill": "#ff0000",
            "shadow": {"dx": 0, "dy": 0, "blur": 0, "color": "#00ff00"},
            "animate": [{"prop": "shadow.dx", "to": 100, "dur": 1}]}"##,
    ]);
    let img = render_json(&json, 0);
    assert_px_near(&img, 100, 100, BLACK, 0);
    assert_px_near(&img, 110, 410, BLACK, 0);
    let img = render_json(&json, 30);
    assert_px_near(&img, 100, 100, WHITE, 0);
    assert_px_near(&img, 260, 100, WHITE, 0);
    assert_px_near(&img, 110, 410, [0, 255, 0, 255], 0);
}

#[test]
fn group_children_inherit_transform_and_clip() {
    let json = doc(
        r##"{"type": "group", "id": "g", "dur": 1, "box": {"x": 100, "y": 100, "w": 100, "h": 100},
            "clip": {"type": "rect"}, "transform": {"scale": 0.5, "origin": {"x": 0, "y": 0}},
            "children": [{"type": "rect", "id": "r", "dur": 1, "box": {"x": 20, "y": 20, "w": 500, "h": 500}, "fill": "#ff0000"}]}"##,
    );
    let img = render_json(&json, 0);
    // Child starts at 100 + 20 * 0.5 = 110 and the clip ends at 100 + 100 * 0.5.
    assert_px_near(&img, 112, 112, RED, 0);
    assert_px_near(&img, 148, 148, RED, 0);
    assert_px_near(&img, 152, 140, BLACK, 0);
    assert_px_near(&img, 108, 112, BLACK, 0);
}

#[test]
fn external_nodes_are_unsupported() {
    let r = renderer(&doc(
        r##"{"type": "external", "id": "x", "dur": 1, "provider": "demo"}"##,
    ));
    let err = r
        .render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .unwrap_err();
    assert!(
        matches!(err, RenderError::Unsupported { ref id, .. } if id == "x"),
        "{err:?}"
    );
}

#[test]
fn layout_reports_transformed_boxes() {
    let boxes = layout_json(
        &doc(
            r##"{"type": "group", "id": "g", "dur": 1, "box": {"x": 10, "y": 20, "w": 100, "h": 100},
                "children": [
                    {"type": "rect", "id": "r", "dur": 1, "box": {"x": 35, "y": 215, "w": 200, "h": 50},
                     "fill": "#fff", "transform": {"rotate": 90}, "opacity": 0.5},
                    {"type": "image", "id": "img", "dur": 1, "src": "a.png", "box": {"x": 0, "y": 0, "w": 30, "h": 40}}
                ]}"##,
        ),
        0,
    );
    let ids: Vec<&str> = boxes.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids, ["g", "r", "img"]);
    let r = &boxes[1];
    assert_eq!(r.kind, "rect");
    assert_eq!(r.track, 0);
    assert!(r.visible);
    assert_eq!(r.opacity, 0.5);
    let want = [120.0, 160.0, 170.0, 360.0];
    for (g, w) in r.bounds.iter().zip(want) {
        assert!((g - w).abs() < 1e-3, "{:?}", r.bounds);
    }
    assert_eq!(boxes[2].bounds, [10.0, 20.0, 40.0, 60.0]);
    assert_eq!(boxes[2].kind, "image");
}

#[test]
fn layout_skips_inactive_nodes_and_marks_invisible_ones() {
    let json = r##"{"format": "fastframes", "version": 1,
        "canvas": {"width": 270, "height": 480, "fps": 30},
        "tracks": [{"id": "a", "clips": [
            {"type": "rect", "id": "early", "dur": 1, "fill": "#fff"},
            {"type": "rect", "id": "late", "at": 1, "dur": 1, "fill": "#fff"}]},
          {"id": "b", "clips": [{"type": "rect", "id": "hidden", "dur": 2, "fill": "#fff", "opacity": 0}]}]}"##;
    let boxes = layout_json(json, 0);
    let ids: Vec<(&str, usize, bool)> = boxes
        .iter()
        .map(|b| (b.id.as_str(), b.track, b.visible))
        .collect();
    assert_eq!(ids, [("early", 0, true), ("hidden", 1, false)]);
}

#[test]
fn declared_fonts_must_be_supplied() {
    let json = r##"{"format": "fastframes", "version": 1,
        "canvas": {"width": 270, "height": 480, "fps": 30, "background": "#000000"},
        "assets": {"fonts": {"main": {"src": "fonts/main.ttf"}}},
        "tracks": [{"id": "t", "clips": [
            {"type": "text", "id": "title", "dur": 1, "text": "Hi", "font": "main", "size": 40,
             "box": {"x": 20, "y": 30, "w": 200}}]}]}"##;
    let report = match fastframes_render::Renderer::new(common::scene(json), Vec::new()) {
        Ok(_) => panic!("a declared font was not supplied"),
        Err(r) => r,
    };
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "font_not_loaded"));
}

#[test]
fn layered_group_inside_a_layered_group() {
    // Outer 0.5 over inner 0.5: the red child ends at a quarter of its
    // strength, and the overlap of the two inner rects is not darker.
    let img = render_json(
        &doc(
            r##"{"type": "group", "id": "outer", "dur": 1, "opacity": 0.5, "children": [
                {"type": "group", "id": "inner", "dur": 1, "opacity": 0.5, "children": [
                    {"type": "rect", "id": "a", "dur": 1, "box": {"x": 0, "y": 0, "w": 150, "h": 100}, "fill": "#ff0000"},
                    {"type": "rect", "id": "b", "dur": 1, "box": {"x": 100, "y": 0, "w": 150, "h": 100}, "fill": "#ff0000"}]},
                {"type": "rect", "id": "c", "dur": 1, "box": {"x": 0, "y": 200, "w": 100, "h": 100}, "fill": "#00ff00"}]}"##,
        ),
        0,
    );
    assert_px_near(&img, 50, 50, [64, 0, 0, 255], 1);
    assert_px_near(&img, 125, 50, [64, 0, 0, 255], 1);
    assert_px_near(&img, 50, 250, [0, 128, 0, 255], 1);
    assert_px_near(&img, 260, 50, BLACK, 0);
}

#[test]
fn shadow_of_a_clipped_node_is_clipped() {
    // The clip covers the left half of the box (and reaches below it); the
    // shadow outside the clip is cut, the part below the box inside the clip
    // remains.
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 50, "y": 50, "w": 100, "h": 100},
                "fill": "#ff0000", "clip": {"type": "rect", "x": 0, "y": 0, "w": 50, "h": 140},
                "shadow": {"dx": 20, "dy": 20, "blur": 0, "color": "#ffffff"}}"##,
        ),
        0,
    );
    assert_px_near(&img, 75, 100, RED, 0);
    assert_px_near(&img, 125, 100, BLACK, 0);
    assert_px_near(&img, 160, 160, BLACK, 0);
    assert_px_near(&img, 60, 160, BLACK, 0);
    assert_px_near(&img, 85, 175, BLACK, 0);
    // Below the box, inside the clip: shadow.
    assert_px_near(&img, 85, 160, WHITE, 0);
}

#[test]
fn rendering_is_pure_across_frame_order() {
    let json = doc(
        r##"{"type": "ellipse", "id": "e", "dur": 1, "box": {"x": 20, "y": 20, "w": 120, "h": 80},
            "fill": "#22cc88", "shadow": {"dx": 4, "dy": 6, "blur": 10, "color": "#000000aa"},
            "animate": [{"prop": "transform.rotate", "from": 0, "to": 180, "dur": 1, "ease": "in-out-cubic"},
                        {"prop": "opacity", "from": 0.2, "to": 1, "dur": 1}]}"##,
    );
    let r = renderer(&json);
    let mut cache = FrameCache::new(true);
    let a10 = r.render_frame(10, &NoMedia, &mut cache).unwrap();
    let a3 = r.render_frame(3, &NoMedia, &mut cache).unwrap();
    let r2 = renderer(&json);
    let mut cache2 = FrameCache::new(false);
    let b3 = r2.render_frame(3, &NoMedia, &mut cache2).unwrap();
    let b10 = r2.render_frame(10, &NoMedia, &mut cache2).unwrap();
    assert_eq!(a3, b3);
    assert_eq!(a10, b10);
    assert_ne!(a3, a10);
}

// --- Golden images ------------------------------------------------------------

fn golden_doc(background: &str, clips: &str) -> String {
    doc(clips).replace(
        r##""background": "#000000""##,
        &format!(r#""background": "{background}""#),
    )
}

fn golden_doc_tracks(background: &str, clips: &[&str]) -> String {
    doc_tracks(clips).replace(
        r##""background": "#000000""##,
        &format!(r#""background": "{background}""#),
    )
}

#[test]
fn golden_rect_radius_stroke() {
    let json = golden_doc(
        "#202020",
        r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 35, "y": 140, "w": 200, "h": 200},
            "fill": "#3b82f6", "radius": 32, "stroke": {"color": "#ffffff", "width": 6}}"##,
    );
    assert_golden("rect-radius-stroke", &render_json(&json, 0));
}

#[test]
fn golden_ellipse_shadow() {
    let json = golden_doc(
        "#f0f0f0",
        r##"{"type": "ellipse", "id": "e", "dur": 1, "box": {"x": 60, "y": 165, "w": 150, "h": 150},
            "fill": "#ef4444", "shadow": {"dx": 8, "dy": 12, "blur": 20, "color": "#00000080"}}"##,
    );
    assert_golden("ellipse-shadow", &render_json(&json, 0));
}

#[test]
fn golden_path_star() {
    let json = golden_doc_tracks(
        "#101030",
        &[
            r##"{"type": "path", "id": "star", "dur": 1, "box": {"x": 35, "y": 100, "w": 200, "h": 200},
            "d": "M100,10 L123.5,77.6 L195.1,79.1 L138,122.4 L158.8,190.9 L100,150 L41.2,190.9 L62,122.4 L4.9,79.1 L76.5,77.6 Z",
            "fill": "#facc15", "stroke": {"color": "#ffffff", "width": 3}}"##,
            r##"{"type": "path", "id": "arch", "dur": 1, "box": {"x": 35, "y": 330, "w": 200, "h": 120},
            "d": "m 20 100 a 40 40 0 0 1 80 0 q 40 -90 80 0 v 10 h -160 z",
            "fill": "#22c55e"}"##,
        ],
    );
    assert_golden("path-star", &render_json(&json, 0));
}

#[test]
fn golden_group_opacity() {
    let json = golden_doc(
        "#ffffff",
        r##"{"type": "group", "id": "g", "dur": 1, "box": {"x": 35, "y": 90, "w": 200, "h": 300},
            "opacity": 0.5, "clip": {"type": "rect", "radius": 24},
            "children": [
                {"type": "rect", "id": "a", "dur": 1, "box": {"x": -20, "y": -20, "w": 150, "h": 200}, "fill": "#ff0000"},
                {"type": "rect", "id": "b", "dur": 1, "box": {"x": 70, "y": 120, "w": 150, "h": 200}, "fill": "#0000ff"}
            ]}"##,
    );
    let img = render_json(&json, 0);
    // The overlap shows only blue at half opacity, not red under blue.
    assert_px_near(&img, 35 + 100, 90 + 150, [128, 128, 255, 255], 1);
    assert_px_near(&img, 35 + 40, 90 + 40, [255, 128, 128, 255], 1);
    assert_golden("group-opacity", &img);
}

#[test]
fn golden_radial_gradient() {
    let json = golden_doc(
        "#000000",
        r##"{"type": "rect", "id": "r", "dur": 1,
            "fill": {"type": "radial", "center": [0.5, 0.4], "radius": 0.5,
                     "stops": [{"offset": 0, "color": "#fde047"}, {"offset": 0.5, "color": "#a855f7"},
                               {"offset": 1, "color": "#1e1b4b"}]}}"##,
    );
    assert_golden("radial-gradient", &render_json(&json, 0));
}
