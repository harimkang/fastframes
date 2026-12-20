//! Masks, and the composite order of effects, mask, clip, opacity and blend.

mod common;

use common::{assert_golden, assert_px_near, doc, doc_tracks, px, render_json, renderer, NoMedia};
use fastframes_render::FrameCache;

const BLACK: [u8; 4] = [0, 0, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];

/// A 200x200 red rect at the canvas origin with `extra` fields.
fn red(extra: &str) -> String {
    doc(&format!(
        r##"{{"type": "rect", "id": "r", "dur": 2, "box": {{"x": 0, "y": 0, "w": 200, "h": 200}},
            "fill": "#ff0000"{extra}}}"##
    ))
}

const ELLIPSE_MASK: &str = r##"{"type": "ellipse", "id": "m", "dur": 2, "fill": "#ffffff"}"##;

#[test]
fn alpha_mask_keeps_what_the_mask_covers() {
    let img = render_json(
        &red(&format!(
            r#", "mask": {{"type": "alpha", "nodes": [{ELLIPSE_MASK}]}}"#
        )),
        0,
    );
    assert_eq!(px(&img, 5, 5), BLACK);
    assert_eq!(px(&img, 100, 100), RED);
    // Outside the masked node nothing changes.
    assert_eq!(px(&img, 250, 300), BLACK);
}

#[test]
fn luminance_mask_uses_brightness_times_alpha() {
    let img = render_json(
        &red(r##", "mask": {"type": "luminance", "nodes": [
                {"type": "rect", "id": "m", "dur": 2, "fill": "#ffffff80"}]}"##),
        0,
    );
    assert_px_near(&img, 100, 100, [128, 0, 0, 255], 1);
    // A black mask hides everything; a white one shows everything.
    let dark = render_json(
        &red(r##", "mask": {"type": "luminance", "nodes": [
                {"type": "rect", "id": "m", "dur": 2, "fill": "#000000"}]}"##),
        0,
    );
    assert_eq!(px(&dark, 100, 100), BLACK);
}

#[test]
fn inverted_mask_swaps_inside_and_outside() {
    let img = render_json(
        &red(&format!(
            r#", "mask": {{"type": "alpha", "invert": true, "nodes": [{ELLIPSE_MASK}]}}"#
        )),
        0,
    );
    assert_eq!(px(&img, 100, 100), BLACK);
    assert_eq!(px(&img, 5, 5), RED);
}

#[test]
fn animated_mask_nodes_follow_their_own_time() {
    let json = red(r##", "mask": {"type": "alpha", "nodes": [
            {"type": "rect", "id": "m", "dur": 2, "fill": "#ffffff", "box": {"w": 0, "h": 200},
             "animate": [{"prop": "box.w", "from": 0, "to": 200, "dur": 1}]}]}"##);
    let img = render_json(&json, 15);
    assert_eq!(px(&img, 50, 100), RED);
    assert_eq!(px(&img, 150, 100), BLACK);
    let start = render_json(&json, 0);
    assert_eq!(px(&start, 50, 100), BLACK);
}

#[test]
fn mask_nodes_use_the_masked_nodes_box_space() {
    // The masked node moves and scales; the mask moves with it.
    let img = render_json(
        &doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 40, "y": 60, "w": 100, "h": 100},
                "transform": {"scale": 2, "origin": {"x": 0, "y": 0}}, "fill": "#ff0000",
                "mask": {"type": "alpha", "nodes": [
                    {"type": "rect", "id": "m", "dur": 1, "fill": "#ffffff",
                     "box": {"x": 50, "y": 0, "w": 50, "h": 100}}]}}"##,
        ),
        0,
    );
    // Box space x 0..50 is hidden (canvas 40..140), 50..100 shows (140..240).
    assert_eq!(px(&img, 90, 160), BLACK);
    assert_eq!(px(&img, 190, 160), RED);
}

#[test]
fn effects_mask_clip_opacity_order() {
    let img = render_json(
        &red(r##", "effects": [{"type": "invert", "amount": 1}],
                "mask": {"type": "alpha", "nodes": [
                    {"type": "rect", "id": "m", "dur": 2, "fill": "#ffffff", "box": {"w": 150}}]},
                "clip": {"type": "rect", "h": 100}, "opacity": 0.5"##),
        0,
    );
    assert_px_near(&img, 50, 50, [0, 128, 128, 255], 1);
    assert_eq!(px(&img, 50, 150), BLACK);
    assert_eq!(px(&img, 175, 50), BLACK);
    // The drop shadow of an effect is masked too: effects come first.
    let shadowed = render_json(
        &red(
            r##", "effects": [{"type": "drop_shadow", "dx": 40, "dy": 0, "blur": 0, "color": "#00ff00"}],
                "mask": {"type": "alpha", "nodes": [
                    {"type": "rect", "id": "m", "dur": 2, "fill": "#ffffff", "box": {"w": 220}}]}"##,
        ),
        0,
    );
    assert_eq!(px(&shadowed, 210, 100), [0, 255, 0, 255]);
    assert_eq!(px(&shadowed, 230, 100), BLACK);
}

#[test]
fn blend_inside_opacity_group_is_isolated() {
    let group = |opacity: f32| {
        format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 270, "height": 480, "fps": 30, "background": "#ffffff"}},
                "tracks": [{{"id": "under", "clips": [
                    {{"type": "rect", "id": "grey", "dur": 1, "fill": "#808080"}}]}},
                  {{"id": "over", "clips": [
                    {{"type": "group", "id": "g", "dur": 1, "opacity": {opacity}, "children": [
                        {{"type": "rect", "id": "c", "dur": 1, "fill": "#ff0000", "blend": "multiply"}}]}}]}}]}}"##
        )
    };
    // Opacity 1: the group is not isolated and the child multiplies with
    // the grey below it.
    let open = render_json(&group(1.0), 0);
    assert_px_near(&open, 100, 100, [128, 0, 0, 255], 1);
    // Opacity 0.99: the group is a layer of its own; the child multiplies
    // with nothing and shows its own color, then 0.99 of it covers the grey.
    let isolated = render_json(&group(0.99), 0);
    assert_px_near(&isolated, 100, 100, [254, 1, 1, 255], 1);
}

#[test]
fn text_inside_a_mask_is_prepared() {
    use common::{text_doc, text_renderer};
    let json = text_doc(
        30,
        "#000000",
        &[r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ff0000",
              "mask": {"type": "alpha", "nodes": [
                  {"type": "text", "id": "t", "dur": 1, "text": "MASK", "font": "bold", "size": 80,
                   "box": {"x": 10, "y": 100, "w": 250}}]}}"##],
    );
    let (r, _) = text_renderer(&json);
    let img = r
        .render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .unwrap();
    let reds = img
        .rgba
        .chunks_exact(4)
        .filter(|p| p[0] > 200 && p[1] < 50)
        .count();
    assert!(reds > 500, "text-shaped red pixels: {reds}");
    assert_eq!(px(&img, 5, 400), BLACK);
}

#[test]
fn videos_inside_masks_are_requested() {
    let json = red(r##", "mask": {"type": "luminance", "nodes": [
            {"type": "video", "id": "v", "src": "clip.mp4", "dur": 2}]}"##);
    let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
    let loader = common::MemLoader {
        media: [("clip.mp4".to_string(), 10.0)].into_iter().collect(),
        ..Default::default()
    };
    let (scene, report) =
        fastframes_doc::build_scene(&raw, &fastframes_doc::BindInputs::default(), &loader);
    let scene = scene.unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    let (r, _) = fastframes_render::Renderer::new(scene, Vec::new()).unwrap();
    let wanted = r.required_video_frames(3);
    assert_eq!(wanted.len(), 1, "{wanted:?}");
    assert_eq!(wanted[0].0, "clip.mp4");
}

#[test]
fn golden_mask_luminance() {
    let json = doc_tracks(&[
        r##"{"type": "rect", "id": "bg", "dur": 1, "fill": "#0b132b"}"##,
        r##"{"type": "rect", "id": "art", "dur": 1, "box": {"x": 15, "y": 60, "w": 240, "h": 360},
         "fill": {"type": "linear", "from": [0, 0], "to": [1, 1],
                  "stops": [{"offset": 0, "color": "#ff006e"}, {"offset": 0.5, "color": "#fb5607"},
                            {"offset": 1, "color": "#ffbe0b"}]},
         "mask": {"type": "luminance", "nodes": [
             {"type": "rect", "id": "glow", "dur": 1,
              "fill": {"type": "radial", "center": [0.5, 0.4], "radius": 0.6,
                       "stops": [{"offset": 0, "color": "#ffffff"}, {"offset": 1, "color": "#000000"}]}},
             {"type": "path", "id": "star", "dur": 1, "box": {"x": 70, "y": 230}, "fill": "#ffffff",
              "d": "M50 0 L61 35 L98 35 L68 57 L79 91 L50 70 L21 91 L32 57 L2 35 L39 35 Z"}]}}"##,
    ]);
    assert_golden("mask-luminance", &render_json(&json, 0));
}

#[test]
fn a_mask_without_nodes_hides_the_node() {
    let img = render_json(&red(r#", "mask": {"type": "alpha", "nodes": []}"#), 0);
    assert_eq!(px(&img, 100, 100), BLACK);
    let shown = render_json(
        &red(r#", "mask": {"type": "alpha", "invert": true, "nodes": []}"#),
        0,
    );
    assert_eq!(px(&shown, 100, 100), RED);
    // The renderer from a mask-free document keeps drawing as before.
    let plain = renderer(&red(""));
    let img = plain
        .render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .unwrap();
    assert_eq!(px(&img, 100, 100), RED);
}
