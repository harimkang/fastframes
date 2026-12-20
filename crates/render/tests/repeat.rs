//! Repeaters and looping animations.

mod common;

use std::collections::BTreeSet;

use common::{
    assert_golden, assert_px_near, doc, doc_tracks, layout_json, px, render_json, renderer, scene,
    text_doc, text_renderer, MemLoader,
};
use fastframes_doc::{
    build_scene, AnimValue, BindInputs, Diagnostic, Easing, Prop, SKind, SNode, Ticks,
};
use fastframes_render::{ease, lint, LintOptions};
use serde_json::Value;

const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// A repeat `row` of 50x50 white squares at the canvas origin.
fn row(repeat: &str) -> String {
    doc(&format!(
        r##"{{"type": "repeat", "id": "row", "dur": 2, {repeat},
            "children": [{{"type": "rect", "id": "dot", "dur": 2,
                "box": {{"x": 0, "y": 0, "w": 50, "h": 50}}, "fill": "#ffffff"}}]}}"##
    ))
}

/// The diagnostics of a document that must fail to build.
fn errors(json: &str) -> Vec<Diagnostic> {
    let raw: Value = serde_json::from_str(json).expect("test JSON parses");
    let (scene, report) = build_scene(&raw, &BindInputs::default(), &MemLoader::default());
    assert!(scene.is_none(), "expected errors");
    report.diagnostics
}

fn has_code(diags: &[Diagnostic], code: &str, path: &str) -> bool {
    diags.iter().any(|d| d.code == code && d.path == path)
}

// --- copies ------------------------------------------------------------------

#[test]
fn copies_step_by_the_offset() {
    let img = render_json(&row(r#""count": 3, "offset": {"x": 100}"#), 0);
    for x in [25, 125, 225] {
        assert_eq!(px(&img, x, 25), WHITE, "x {x}");
    }
    for x in [75, 175, 265] {
        assert_eq!(px(&img, x, 25), BLACK, "x {x}");
    }
}

#[test]
fn copy_opacity_multiplies_per_copy() {
    let img = render_json(
        &row(r#""count": 3, "offset": {"x": 100, "opacity": 0.5}"#),
        0,
    );
    assert_eq!(px(&img, 25, 25), WHITE);
    assert_px_near(&img, 125, 25, [128, 128, 128, 255], 1);
    assert_px_near(&img, 225, 25, [64, 64, 64, 255], 1);
}

#[test]
fn translucent_copies_are_flattened_first() {
    // Two overlapping children of one translucent copy: the overlap is not
    // brighter than either, because the copy is composited as a whole.
    let json = doc(r##"{"type": "repeat", "id": "row", "dur": 1, "count": 2,
            "offset": {"x": 100, "opacity": 0.5},
            "children": [
                {"type": "rect", "id": "a", "dur": 1, "box": {"x": 0, "y": 0, "w": 50, "h": 50}, "fill": "#ffffff"},
                {"type": "rect", "id": "b", "dur": 1, "box": {"x": 25, "y": 0, "w": 50, "h": 50}, "fill": "#ffffff"}]}"##);
    let img = render_json(&json, 0);
    assert_px_near(&img, 135, 25, [128, 128, 128, 255], 1);
    assert_px_near(&img, 115, 25, [128, 128, 128, 255], 1);
}

#[test]
fn rotation_turns_copies_about_the_repeat_origin() {
    let json = doc(
        r##"{"type": "repeat", "id": "ring", "dur": 1, "count": 4, "offset": {"rotate": 90},
            "box": {"x": 0, "y": 0, "w": 200, "h": 200},
            "children": [{"type": "rect", "id": "dot", "dur": 1,
                "box": {"x": 90, "y": 0, "w": 20, "h": 20}, "fill": "#ffffff"}]}"##,
    );
    let img = render_json(&json, 0);
    // Top, right, bottom and left of the 200x200 box, nothing in the middle.
    for (x, y) in [(100, 10), (190, 100), (100, 190), (10, 100)] {
        assert_eq!(px(&img, x, y), WHITE, "({x}, {y})");
    }
    assert_eq!(px(&img, 100, 100), BLACK);
    assert_eq!(px(&img, 10, 10), BLACK);
}

#[test]
fn scale_steps_compound() {
    // Scale 0.5 about the top-left: copy 1 is 25 px, copy 2 is 12.5 px.
    let json = doc(r##"{"type": "repeat", "id": "row", "dur": 1, "count": 3,
            "offset": {"scale": 0.5}, "transform": {"origin": {"x": 0, "y": 0}},
            "box": {"x": 100, "y": 100, "w": 100, "h": 100},
            "children": [{"type": "rect", "id": "dot", "dur": 1, "fill": "#ffffff80"}]}"##);
    let img = render_json(&json, 0);
    let a = |x, y| px(&img, x, y)[0];
    // Three layers at the origin, two up to 50 px, one beyond.
    assert!(a(105, 105) > a(130, 130) && a(130, 130) > a(180, 180));
    assert_eq!(px(&img, 250, 250), BLACK);
}

#[test]
fn delayed_copies_start_later() {
    let json = doc(
        r##"{"type": "repeat", "id": "row", "dur": 2, "count": 3, "delay": 0.5,
            "offset": {"x": 100},
            "children": [{"type": "rect", "id": "dot", "dur": 2,
                "box": {"x": 0, "y": 0, "w": 50, "h": 50}, "fill": "#ffffff",
                "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 1}]}]}"##,
    );
    // 0.5 s: copy 0 is half way, copy 1 just starts, copy 2 has not.
    let img = render_json(&json, 15);
    assert_px_near(&img, 25, 25, [128, 128, 128, 255], 1);
    assert_eq!(px(&img, 125, 25), BLACK);
    assert_eq!(px(&img, 225, 25), BLACK);
    // 1.5 s: copy 0 done, copy 1 done, copy 2 half way.
    let img = render_json(&json, 45);
    assert_eq!(px(&img, 25, 25), WHITE);
    assert_eq!(px(&img, 125, 25), WHITE);
    assert_px_near(&img, 225, 25, [128, 128, 128, 255], 1);
}

#[test]
fn copies_stop_when_the_repeat_ends() {
    let json = doc_tracks(&[
        r##"{"type": "rect", "id": "long", "dur": 3, "box": {"x": 0, "y": 400, "w": 10, "h": 10}, "fill": "#ff0000"}"##,
        r##"{"type": "repeat", "id": "row", "dur": 1, "count": 3, "delay": 0.25, "offset": {"x": 100},
            "children": [{"type": "rect", "id": "dot", "dur": 1,
                "box": {"x": 0, "y": 0, "w": 50, "h": 50}, "fill": "#ffffff"}]}"##,
    ]);
    let img = render_json(&json, 29);
    assert_eq!(px(&img, 25, 25), WHITE);
    assert_eq!(px(&img, 125, 25), WHITE);
    assert_eq!(px(&img, 225, 25), WHITE);
    // The delayed copies would still run, but the repeat is over.
    let img = render_json(&json, 30);
    for x in [25, 125, 225] {
        assert_eq!(px(&img, x, 25), BLACK, "x {x}");
    }
}

#[test]
fn animated_offset_changes_the_spacing() {
    let json = row(r#""count": 2, "offset": {"x": 0},
            "animate": [{"prop": "offset.x", "from": 0, "to": 100, "dur": 1}]"#);
    let img = render_json(&json, 0);
    assert_eq!(px(&img, 25, 25), WHITE);
    assert_eq!(px(&img, 75, 25), BLACK);
    // Half way the step is 50 px.
    let img = render_json(&json, 15);
    assert_eq!(px(&img, 75, 25), WHITE);
    assert_eq!(px(&img, 125, 25), BLACK);
    let img = render_json(&json, 30);
    assert_eq!(px(&img, 125, 25), WHITE);
}

#[test]
fn repeated_nodes_keep_their_effects_and_masks() {
    // Each copy masks its square with its own half-width mask.
    let json = row(
        r##""count": 2, "offset": {"x": 100}"##,
    )
    .replace(
        r##""fill": "#ffffff"}"##,
        r##""fill": "#ffffff", "mask": {"type": "alpha", "nodes": [
            {"type": "rect", "id": "half", "dur": 2, "box": {"x": 0, "y": 0, "w": 25, "h": 50}, "fill": "#ffffff"}]}}"##,
    );
    let img = render_json(&json, 0);
    assert_eq!(px(&img, 10, 25), WHITE);
    assert_eq!(px(&img, 40, 25), BLACK);
    assert_eq!(px(&img, 110, 25), WHITE);
    assert_eq!(px(&img, 140, 25), BLACK);
}

#[test]
fn delay_shifts_mask_animations_with_their_copy() {
    // The mask grows from 0 to 50 px wide over 1 s; copy 1 runs 0.5 s
    // behind, so at 1 s its mask is half as wide as copy 0's.
    let json = row(r##""count": 2, "offset": {"x": 100}, "delay": 0.5"##).replace(
        r##""fill": "#ffffff"}"##,
        r##""fill": "#ffffff", "mask": {"type": "alpha", "nodes": [
            {"type": "rect", "id": "grow", "dur": 2, "box": {"x": 0, "y": 0, "w": 0, "h": 50}, "fill": "#ffffff",
             "animate": [{"prop": "box.w", "from": 0, "to": 50, "dur": 1}]}]}}"##,
    );
    let img = render_json(&json, 30);
    assert_eq!(px(&img, 40, 25), WHITE);
    assert_eq!(px(&img, 120, 25), WHITE);
    assert_eq!(px(&img, 140, 25), BLACK);
}

#[test]
fn nested_repeats_multiply() {
    let json = doc(
        r##"{"type": "repeat", "id": "rows", "dur": 1, "count": 2, "offset": {"y": 100},
            "children": [{"type": "repeat", "id": "row", "dur": 1, "count": 3, "offset": {"x": 100},
                "children": [{"type": "rect", "id": "dot", "dur": 1,
                    "box": {"x": 0, "y": 0, "w": 50, "h": 50}, "fill": "#ffffff"}]}]}"##,
    );
    let img = render_json(&json, 0);
    for (x, y) in [(25, 25), (225, 25), (25, 125), (225, 125)] {
        assert_eq!(px(&img, x, y), WHITE, "({x}, {y})");
    }
    let ids: Vec<String> = layout_json(&json, 0).into_iter().map(|b| b.id).collect();
    assert_eq!(
        ids,
        [
            "rows", "row#0", "dot#0#0", "dot#0#1", "dot#0#2", "row#1", "dot#1#0", "dot#1#1",
            "dot#1#2"
        ]
    );
}

// --- checks --------------------------------------------------------------------

#[test]
fn count_must_be_within_range() {
    for count in [0, 1001] {
        let diags = errors(&row(&format!(r#""count": {count}"#)));
        assert!(
            has_code(&diags, "invalid_value", "/tracks/0/clips/0/count"),
            "{count}: {diags:#?}"
        );
        assert!(diags.iter().all(|d| !d.next.is_empty()));
    }
    for (field, value) in [
        ("offset", r#"{"opacity": 1.5}"#),
        ("offset", r#"{"scale": -1}"#),
        ("offset", r#"{"x": 1e300}"#),
        ("delay", "-1"),
    ] {
        let diags = errors(&row(&format!(r#""count": 2, "{field}": {value}"#)));
        assert!(
            diags.iter().any(|d| d.code == "invalid_value"
                && d.path.starts_with(&format!("/tracks/0/clips/0/{field}"))),
            "{field} {value}: {diags:#?}"
        );
    }
    // Negative or fractional counts are not integers.
    let diags = errors(&row(r#""count": -1"#));
    assert!(!diags.is_empty());
}

#[test]
fn offset_props_only_animate_on_repeats() {
    let json = doc(r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ffffff",
            "animate": [{"prop": "offset.x", "from": 0, "to": 1, "dur": 1}]}"##);
    let diags = errors(&json);
    assert!(
        diags.iter().any(|d| d.code == "invalid_anim_prop"),
        "{diags:#?}"
    );
    // Animated values stay in range.
    let diags = errors(&row(
        r#""count": 2, "animate": [{"prop": "offset.opacity", "from": 0, "to": 2, "dur": 1}]"#,
    ));
    assert!(
        diags.iter().any(|d| d.code == "invalid_value"),
        "{diags:#?}"
    );
}

#[test]
fn repeats_multiply_toward_the_node_limit() {
    // 1000 x 1000 copies of one node is far past the limit.
    let json = doc(r##"{"type": "repeat", "id": "a", "dur": 1, "count": 1000,
            "children": [{"type": "repeat", "id": "b", "dur": 1, "count": 1000,
                "children": [{"type": "rect", "id": "dot", "dur": 1, "fill": "#ffffff"}]}]}"##);
    let diags = errors(&json);
    assert!(
        diags.iter().any(|d| d.code == "scene_too_large"),
        "{diags:#?}"
    );
    // 1000 copies of a few nodes are fine.
    scene(&row(r#""count": 1000, "offset": {"x": 0.1}"#));
}

// --- layout, lint, video ------------------------------------------------------------

#[test]
fn layout_reports_each_copy() {
    let boxes = layout_json(&row(r#""count": 3, "offset": {"x": 100}"#), 0);
    let ids: Vec<&str> = boxes.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids, ["row", "dot#0", "dot#1", "dot#2"]);
    assert_eq!(boxes[2].bounds, [100.0, 0.0, 150.0, 50.0]);
    assert_eq!(boxes[3].kind, "rect");
}

#[test]
fn layout_matches_drawing_for_translucent_copies() {
    let boxes = layout_json(
        &row(r#""count": 3, "offset": {"x": 100, "opacity": 0.5}"#),
        0,
    );
    let ops: Vec<f32> = boxes.iter().map(|b| b.opacity).collect();
    assert_eq!(ops, [1.0, 1.0, 0.5, 0.25]);
    let boxes = layout_json(&row(r#""count": 2, "offset": {"opacity": 0}"#), 0);
    assert!(boxes[1].visible && !boxes[2].visible);
}

fn title(id: &str, y: u32) -> String {
    format!(
        r##"{{"type": "text", "id": "{id}", "dur": 2, "text": "Hello", "font": "bold",
            "size": 40, "box": {{"x": 20, "y": {y}, "w": 230}}}}"##
    )
}

#[test]
fn overlapping_text_copies_are_not_text_overlap() {
    let json = text_doc(
        30,
        "#000000",
        &[&format!(
            r#"{{"type": "repeat", "id": "echo", "dur": 2, "count": 2, "offset": {{"y": 5}},
                "children": [{}]}}"#,
            title("a", 100)
        )],
    );
    let (r, _) = text_renderer(&json);
    let report = lint(&r, &LintOptions::default());
    assert!(
        !report.diagnostics.iter().any(|d| d.code == "text_overlap"),
        "{:#?}",
        report.diagnostics
    );
    // Two different texts in one copy still overlap.
    let json = text_doc(
        30,
        "#000000",
        &[&format!(
            r#"{{"type": "repeat", "id": "echo", "dur": 2, "count": 2, "offset": {{"y": 200}},
                "children": [{}, {}]}}"#,
            title("a", 100),
            title("b", 105)
        )],
    );
    let (r, _) = text_renderer(&json);
    let report = lint(&r, &LintOptions::default());
    let overlaps: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "text_overlap")
        .collect();
    assert_eq!(overlaps.len(), 1, "{:#?}", report.diagnostics);
}

#[test]
fn text_copies_do_not_hide_each_others_contrast() {
    // Echoes of one title, each 5 px below the last: the copies are one
    // text, not other text in the way, so every copy is still judged.
    let echo = |fill: &str| {
        let child = title("a", 100).replace(
            r#""size": 40"#,
            &format!(r##""size": 40, "fill": "{fill}""##),
        );
        format!(
            r#"{{"type": "repeat", "id": "echo", "dur": 2, "count": 3, "offset": {{"y": 5}},
                "children": [{child}]}}"#
        )
    };
    let (r, _) = text_renderer(&text_doc(30, "#000000", &[&echo("#ffffff")]));
    let report = lint(&r, &LintOptions::default());
    assert!(
        !report.diagnostics.iter().any(|d| d.code == "low_contrast"),
        "{:#?}",
        report.diagnostics
    );
    assert!(report.skipped.is_empty(), "{:#?}", report.skipped);
    let (r, _) = text_renderer(&text_doc(30, "#000000", &[&echo("#333333")]));
    let report = lint(&r, &LintOptions::default());
    assert!(
        report.diagnostics.iter().any(|d| d.code == "low_contrast"),
        "{:#?}",
        report.diagnostics
    );
}

#[test]
fn off_canvas_copies_are_reported_without_a_fix() {
    let report = {
        let r = renderer(&row(r#""count": 3, "offset": {"x": 400}"#));
        lint(&r, &LintOptions::default())
    };
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "off_canvas")
        .expect("copy 1 is off the canvas");
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("dot"));
    assert!(d.message.contains("dot#1"), "{}", d.message);
    assert!(d.fix.is_none());
}

#[test]
fn cut_off_effects_name_the_copy() {
    // Copy 1 sits 1000 px left of the canvas with a blur reaching about
    // 1200 px, further than effect layers hold.
    let json = doc(
        r##"{"type": "repeat", "id": "row", "dur": 2, "count": 2, "offset": {"x": -1000},
            "children": [{"type": "rect", "id": "dot", "dur": 2, "fill": "#ffffff",
                "box": {"x": 0, "y": 0, "w": 100, "h": 100}, "transform": {"scale": 2},
                "effects": [{"type": "blur", "radius": 200}]}]}"##,
    );
    let report = lint(&renderer(&json), &LintOptions::default());
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "effects_cut_off")
        .expect("copy 1 is cut off");
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("dot"));
    assert!(d.message.contains("\"dot#1\""), "{}", d.message);
}

#[test]
fn delayed_video_copies_each_need_a_frame() {
    let json = doc(
        r##"{"type": "repeat", "id": "wall", "dur": 2, "count": 3, "delay": 0.5, "offset": {"x": 80},
            "children": [{"type": "video", "id": "v", "src": "clip.mp4", "dur": 2,
                "box": {"x": 0, "y": 0, "w": 60, "h": 60}}]}"##,
    );
    let r = renderer(&json);
    let got: BTreeSet<(String, Ticks)> = r.required_video_frames(45).into_iter().collect();
    let want: BTreeSet<(String, Ticks)> = [1.5, 1.0, 0.5]
        .into_iter()
        .map(|s| ("clip.mp4".to_string(), Ticks::from_seconds(s)))
        .collect();
    assert_eq!(got, want);
    // At 0.25 s only copy 0 has started.
    assert_eq!(r.required_video_frames(7).len(), 1);
}

// --- looping animations --------------------------------------------------------------

/// The `box.x` animations of the first node of a one-rect document.
fn rect_with(anim: &str, dur: f64) -> SNode {
    let s = scene(&doc(&format!(
        r##"{{"type": "rect", "id": "r", "dur": {dur}, "fill": "#ffffff",
            "animate": [{anim}]}}"##
    )));
    s.tracks[0].nodes[0].clone()
}

fn x_at(node: &SNode, seconds: f64) -> f32 {
    match fastframes_render::value_at(
        &node.common.anims,
        Prop::BoxX,
        Ticks::from_seconds(seconds),
        AnimValue::Number(0.0),
    ) {
        AnimValue::Number(n) => n,
        AnimValue::Color(_) => panic!("a number"),
    }
}

fn near(got: f32, want: f32) {
    assert!((got - want).abs() < 1e-3, "got {got}, want {want}");
}

#[test]
fn repeat_with_yoyo_plays_back_and_forth() {
    let node = rect_with(
        r#"{"prop": "box.x", "from": 0, "to": 100, "dur": 1, "repeat": 2, "yoyo": true}"#,
        5.0,
    );
    assert_eq!(node.common.anims[0].repeat, Some(2));
    for (t, want) in [
        (0.0, 0.0),
        (0.5, 50.0),
        (1.0, 100.0),
        (1.25, 75.0),
        (1.5, 50.0),
        (2.0, 0.0),
        (2.5, 50.0),
        (3.5, 100.0),
        (4.9, 100.0),
    ] {
        near(x_at(&node, t), want);
    }
}

#[test]
fn an_odd_number_of_yoyo_plays_ends_at_the_start() {
    let node = rect_with(
        r#"{"prop": "box.x", "from": 0, "to": 100, "dur": 1, "repeat": 1, "yoyo": true}"#,
        4.0,
    );
    near(x_at(&node, 1.5), 50.0);
    near(x_at(&node, 3.0), 0.0);
}

#[test]
fn forever_repeats_until_the_node_ends() {
    let node = rect_with(
        r#"{"prop": "box.x", "from": 0, "to": 100, "dur": 1, "repeat": "forever", "yoyo": true}"#,
        11.0,
    );
    near(x_at(&node, 10.25), 25.0);
    near(x_at(&node, 9.25), 75.0);
    let node = rect_with(
        r#"{"prop": "box.x", "from": 0, "to": 100, "dur": 1, "repeat": "forever"}"#,
        11.0,
    );
    near(x_at(&node, 1.25), 25.0);
    near(x_at(&node, 7.5), 50.0);
}

#[test]
fn keyframe_animations_repeat_over_their_key_span() {
    let node = rect_with(
        r#"{"prop": "box.x", "repeat": 1, "keyframes": [
            {"t": 1, "value": 0}, {"t": 1.5, "value": 100}, {"t": 2, "value": 50}]}"#,
        4.0,
    );
    // Before the first key the first value holds; each play is 1 s long.
    near(x_at(&node, 0.5), 0.0);
    near(x_at(&node, 1.5), 100.0);
    near(x_at(&node, 2.5), 100.0);
    near(x_at(&node, 2.75), 75.0);
    near(x_at(&node, 3.5), 50.0);
}

/// The wiggle of `box.x` from 0 to 200 over 1 s, 2.5 times a second, played
/// three times, and its value at the end of a play (`p` = 1) and at the
/// start of one (`p` = 0).
fn wiggle(yoyo: bool) -> (SNode, f32, f32) {
    let node = rect_with(
        &format!(
            r#"{{"prop": "box.x", "from": 0, "to": 200, "dur": 1, "repeat": 2, "yoyo": {yoyo},
                "ease": {{"type": "wiggle", "freq": 2.5, "seed": 7}}}}"#
        ),
        5.0,
    );
    let e = node.common.anims[0].keys[1].ease;
    assert!(matches!(e, Easing::Wiggle { .. }));
    let (end, start) = (200.0 * ease(&e, 1.0), 200.0 * ease(&e, 0.0));
    (node, end, start)
}

fn x_at_frame(node: &SNode, frame: u32) -> f32 {
    x_at(node, f64::from(frame) / 30.0)
}

#[test]
fn wiggles_stay_continuous_through_yoyo_turns() {
    let (node, end, start) = wiggle(true);
    // The turn at 1 s: the backward play starts where the forward play ended,
    // not at the `to` value the last key holds.
    near(x_at_frame(&node, 30), end);
    assert!((x_at_frame(&node, 29) - end).abs() < 20.0);
    near(x_at_frame(&node, 31), x_at_frame(&node, 29));
    // The turn at 2 s, back to forward.
    near(x_at_frame(&node, 60), start);
    near(x_at_frame(&node, 61), x_at_frame(&node, 1));
    near(x_at_frame(&node, 59), x_at_frame(&node, 1));
}

#[test]
fn wiggles_restart_through_the_ease() {
    let (node, end, _) = wiggle(false);
    // A restart shows the end of the play it finishes, then starts over.
    near(x_at_frame(&node, 30), end);
    near(x_at_frame(&node, 31), x_at_frame(&node, 1));
    near(x_at_frame(&node, 60), end);
    near(x_at_frame(&node, 61), x_at_frame(&node, 1));
}

#[test]
fn wiggles_hold_the_last_key_after_the_final_play() {
    for yoyo in [false, true] {
        let (node, _, _) = wiggle(yoyo);
        // The third play runs forward either way and ends at 3 s; from then
        // on the last key holds, as without a repeat.
        near(x_at_frame(&node, 89), x_at_frame(&node, 29));
        near(x_at_frame(&node, 90), 200.0);
        near(x_at_frame(&node, 120), 200.0);
    }
}

#[test]
fn without_repeat_nothing_changes() {
    let node = rect_with(r#"{"prop": "box.x", "from": 0, "to": 100, "dur": 1}"#, 3.0);
    assert_eq!(node.common.anims[0].repeat, None);
    near(x_at(&node, 2.5), 100.0);
}

#[test]
fn repeat_needs_a_span_and_a_sane_count() {
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff", "animate": [
            {"prop": "box.x", "repeat": 3, "keyframes": [{"t": 0.5, "value": 10}]}]}"##,
    ));
    assert!(
        has_code(
            &diags,
            "invalid_repeat",
            "/tracks/0/clips/0/animate/0/repeat"
        ),
        "{diags:#?}"
    );
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff", "animate": [
            {"prop": "box.x", "repeat": "forever", "keyframes": [{"t": 0.5, "value": 10}, {"t": 0.5, "value": 20}]}]}"##,
    ));
    assert!(
        diags.iter().any(|d| d.code == "invalid_repeat"),
        "{diags:#?}"
    );
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff", "animate": [
            {"prop": "box.x", "from": 0, "to": 1, "dur": 1, "repeat": 10001}]}"##,
    ));
    assert!(
        has_code(
            &diags,
            "invalid_value",
            "/tracks/0/clips/0/animate/0/repeat"
        ),
        "{diags:#?}"
    );
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff", "animate": [
            {"prop": "box.x", "from": 0, "to": 1, "dur": 1, "repeat": "always"}]}"##,
    ));
    assert!(!diags.is_empty());
}

// --- golden -------------------------------------------------------------------------

#[test]
fn golden_repeat_dots() {
    // A loading ring: twelve dots around a circle, each pulsing in turn.
    let json = doc(
        r##"{"type": "repeat", "id": "ring", "dur": 3, "count": 12, "delay": 0.1,
            "offset": {"rotate": 30},
            "box": {"x": 35, "y": 140, "w": 200, "h": 200},
            "children": [{"type": "ellipse", "id": "dot", "dur": 3,
                "box": {"x": 88, "y": 4, "w": 24, "h": 24}, "fill": "#4fd1c5",
                "animate": [
                    {"prop": "opacity", "repeat": "forever", "keyframes": [
                        {"t": 0, "value": 0.2}, {"t": 0.3, "value": 1, "ease": "out-quad"},
                        {"t": 1.2, "value": 0.2, "ease": "in-out-sine"}]},
                    {"prop": "transform.scale", "repeat": "forever", "yoyo": true, "keyframes": [
                        {"t": 0, "value": 0.6}, {"t": 0.6, "value": 1.1, "ease": "out-cubic"}]}]}]}"##,
    );
    let img = render_json(&json, 45);
    assert_golden("repeat-dots", &img);
    // Nothing is drawn in the middle of the ring.
    assert_eq!(px(&img, 135, 240), BLACK);
    let ring = &scene(&json).tracks[0].nodes[0];
    assert!(matches!(&ring.kind, SKind::Repeat(r) if r.count == 12));
}
