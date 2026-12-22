//! Wiggle animations: a smooth random shake added to a property's value.

mod common;

use common::{doc, layout_json, scene, text_doc, text_renderer, text_renderer_err};
use fastframes_doc::{
    build_scene, AnimValue, BindInputs, Diagnostic, Prop, SNode, Ticks, TICKS_PER_SECOND,
};
use fastframes_render::{lint, value_at, wiggle_noise, LintOptions};
use serde_json::Value;

/// The first node of a one-rect document at `x` = 100 with `animate`.
fn rect(animate: &str, dur: f64) -> SNode {
    let s = scene(&doc(&format!(
        r##"{{"type": "rect", "id": "r", "dur": {dur}, "fill": "#ffffff",
            "box": {{"x": 100, "y": 0, "w": 20, "h": 20}}, "animate": [{animate}]}}"##
    )));
    s.tracks[0].nodes[0].clone()
}

/// `prop` of `node` at `seconds` from its start, over the static `base`.
fn value(node: &SNode, prop: Prop, seconds: f64, base: f32) -> f32 {
    at_ticks(node, prop, Ticks::from_seconds(seconds), base)
}

fn at_ticks(node: &SNode, prop: Prop, local: Ticks, base: f32) -> f32 {
    match value_at(&node.common.anims, prop, local, AnimValue::Number(base)) {
        AnimValue::Number(n) => n,
        AnimValue::Color(_) => panic!("a number"),
    }
}

fn x(node: &SNode, seconds: f64) -> f32 {
    value(node, Prop::BoxX, seconds, 100.0)
}

/// The diagnostics of a document that must fail to build.
fn errors(json: &str) -> Vec<Diagnostic> {
    let raw: Value = serde_json::from_str(json).expect("test JSON parses");
    let (scene, report) = build_scene(&raw, &BindInputs::default(), &common::MemLoader::default());
    assert!(scene.is_none(), "expected errors");
    report.diagnostics
}

const FRAME: f64 = 1.0 / 30.0;

#[test]
fn starts_and_ends_exactly_at_the_base_value() {
    for fade in ["", r#", "fade": 0.5"#] {
        let node = rect(
            &format!(
                r#"{{"prop": "box.x", "wiggle": {{"amp": 20, "freq": 3, "seed": 5}},
                    "at": 0.5, "dur": 2{fade}}}"#
            ),
            4.0,
        );
        // Before, at and just after the start.
        assert_eq!(x(&node, 0.5 - FRAME), 100.0, "{fade}");
        assert_eq!(x(&node, 0.5), 100.0, "{fade}");
        assert!((x(&node, 0.5 + FRAME) - 100.0).abs() < 1.0, "{fade}");
        // Just before, at and after the end.
        assert!((x(&node, 2.5 - FRAME) - 100.0).abs() < 1.0, "{fade}");
        assert_eq!(x(&node, 2.5), 100.0, "{fade}");
        assert_eq!(x(&node, 2.5 + FRAME), 100.0, "{fade}");
        // It does move in between.
        let moved = (0..60).any(|f| (x(&node, 0.5 + f64::from(f) * FRAME) - 100.0).abs() > 2.0);
        assert!(moved, "{fade}");
    }
}

#[test]
fn without_a_fade_it_starts_from_the_base_and_jumps_back_by_at_most_amp() {
    let node = rect(
        r#"{"prop": "box.x", "wiggle": {"amp": 20, "freq": 3, "seed": 5}, "dur": 2, "fade": 0}"#,
        4.0,
    );
    // The noise is 0 at its start, so even without a fade it starts at the
    // base; at the end it stops at once.
    assert_eq!(x(&node, 0.0), 100.0);
    let before = x(&node, 2.0 - FRAME);
    assert!((before - 100.0).abs() <= 20.0, "{before}");
    assert!((before - 100.0).abs() > 0.5, "a hard stop: {before}");
    assert_eq!(x(&node, 2.0), 100.0);
}

#[test]
fn runs_until_the_node_ends_by_default_and_averages_to_the_base() {
    let node = rect(
        r#"{"prop": "box.x", "wiggle": {"amp": 10, "freq": 4, "seed": 11}}"#,
        100.0,
    );
    let frames = 100 * 30;
    let mut sum = 0.0f64;
    for f in 0..frames {
        let v = x(&node, f64::from(f) * FRAME);
        assert!((v - 100.0).abs() <= 10.0 + 1e-4, "frame {f}: {v}");
        sum += f64::from(v);
    }
    let mean = sum / f64::from(frames);
    assert!((mean - 100.0).abs() < 1.0, "mean {mean}");
    assert!((x(&node, 50.3) - 100.0).abs() > 0.0);
}

#[test]
fn wiggles_on_one_property_add() {
    let a = r#"{"prop": "box.x", "wiggle": {"amp": 10, "freq": 2, "seed": 1}}"#;
    let b =
        r#"{"prop": "box.x", "wiggle": {"amp": 5, "freq": 7, "seed": 2}, "at": 0.25, "dur": 1.5}"#;
    let (na, nb, both) = (rect(a, 3.0), rect(b, 3.0), rect(&format!("{a}, {b}"), 3.0));
    for f in 0..90 {
        let s = f64::from(f) * FRAME;
        let want = 100.0 + (x(&na, s) - 100.0) + (x(&nb, s) - 100.0);
        assert!((x(&both, s) - want).abs() < 1e-3, "frame {f}");
    }
}

#[test]
fn a_wiggle_adds_to_a_tween_underneath() {
    let w = r#"{"prop": "box.x", "wiggle": {"amp": 8, "freq": 3, "seed": 4}}"#;
    let tween = r#"{"prop": "box.x", "from": 0, "to": 200, "dur": 2, "ease": "in-out-cubic"}"#;
    let (alone, plain, both) = (
        rect(w, 3.0),
        rect(tween, 3.0),
        rect(&format!("{tween}, {w}"), 3.0),
    );
    for f in 0..90 {
        let s = f64::from(f) * FRAME;
        let want = x(&plain, s) + (x(&alone, s) - 100.0);
        assert!((x(&both, s) - want).abs() < 1e-3, "frame {f}");
    }
}

#[test]
fn the_sum_is_clamped_to_the_property_range() {
    let json = doc(r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "box": {"x": 100, "y": 0, "w": 20, "h": 20},
            "animate": [{"prop": "opacity", "wiggle": {"amp": 1, "freq": 5, "seed": 3}}]}"##);
    let ops: Vec<f32> = (0..60).map(|f| layout_json(&json, f)[0].opacity).collect();
    assert!(ops.iter().all(|o| (0.0..=1.0).contains(o)), "{ops:?}");
    assert!(ops.iter().any(|o| *o < 1.0), "{ops:?}");
}

#[test]
fn colors_cannot_wiggle() {
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "animate": [{"prop": "fill", "wiggle": {"amp": 1, "freq": 2}}]}"##,
    ));
    let d = diags
        .iter()
        .find(|d| d.code == "invalid_anim_prop")
        .unwrap_or_else(|| panic!("{diags:#?}"));
    assert_eq!(d.path, "/tracks/0/clips/0/animate/0/prop");
    assert!(!d.next.is_empty());
}

#[test]
fn amp_freq_and_fade_are_range_checked() {
    for (wiggle, extra, field) in [
        (r#"{"amp": 0, "freq": 2}"#, "", "wiggle/amp"),
        (r#"{"amp": -3, "freq": 2}"#, "", "wiggle/amp"),
        (r#"{"amp": 2e6, "freq": 2}"#, "", "wiggle/amp"),
        (r#"{"amp": 3, "freq": 0}"#, "", "wiggle/freq"),
        (r#"{"amp": 3, "freq": 61}"#, "", "wiggle/freq"),
        (
            r#"{"amp": 3, "freq": 2}"#,
            r#", "dur": 1, "fade": 0.6"#,
            "fade",
        ),
        (r#"{"amp": 3, "freq": 2}"#, r#", "fade": -1"#, "fade"),
        (r#"{"amp": 3, "freq": 2}"#, r#", "dur": 0"#, "dur"),
    ] {
        let diags = errors(&doc(&format!(
            r##"{{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
                "animate": [{{"prop": "box.x", "wiggle": {wiggle}{extra}}}]}}"##
        )));
        let path = format!("/tracks/0/clips/0/animate/0/{field}");
        let d = diags
            .iter()
            .find(|d| d.path == path)
            .unwrap_or_else(|| panic!("{wiggle}{extra}: {diags:#?}"));
        if field != "dur" {
            assert_eq!(d.code, "invalid_value", "{d:#?}");
        }
        assert!(!d.next.is_empty(), "{d:#?}");
    }
}

#[test]
fn a_wiggle_must_fit_inside_the_node() {
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "animate": [{"prop": "box.x", "wiggle": {"amp": 3, "freq": 2}, "at": 1, "dur": 2}]}"##,
    ));
    assert!(
        diags
            .iter()
            .any(|d| d.path == "/tracks/0/clips/0/animate/0/dur"),
        "{diags:#?}"
    );
}

#[test]
fn tween_fields_do_not_belong_to_a_wiggle() {
    for field in [
        r#""to": 3"#,
        r#""from": 3"#,
        r#""ease": "linear""#,
        r#""repeat": 2"#,
        r#""yoyo": true"#,
    ] {
        let diags = errors(&doc(&format!(
            r##"{{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
                "animate": [{{"prop": "box.x", "wiggle": {{"amp": 3, "freq": 2}}, {field}}}]}}"##
        )));
        assert!(
            diags
                .iter()
                .any(|d| d.path.starts_with("/tracks/0/clips/0/animate/0")),
            "{field}: {diags:#?}"
        );
    }
}

#[test]
fn the_wiggle_ease_is_gone() {
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff", "animate": [
            {"prop": "box.x", "from": 0, "to": 1, "dur": 1,
             "ease": {"type": "wiggle", "freq": 2, "seed": 1}}]}"##,
    ));
    assert!(
        diags
            .iter()
            .any(|d| d.path.starts_with("/tracks/0/clips/0/animate/0")),
        "{diags:#?}"
    );
}

#[test]
fn the_phase_stays_precise_late_at_high_frequencies() {
    // 60 wiggles a second, half an hour in: in f32 the phase would be off by
    // hundredths of a cycle.
    let node = rect(
        r#"{"prop": "box.x", "wiggle": {"amp": 10, "freq": 60, "seed": 9}}"#,
        3600.0,
    );
    for extra in [0.0, 0.3 / 60.0, 0.71 / 60.0] {
        let local = Ticks::from_seconds(1800.0 + extra);
        let tau = local.0 as f64 / TICKS_PER_SECOND as f64;
        let want = 100.0 + 10.0 * f64::from(wiggle_noise(9, tau * 60.0));
        let got = f64::from(at_ticks(&node, Prop::BoxX, local, 100.0));
        assert!((got - want).abs() < 1e-3, "{extra}: {got} vs {want}");
    }
}

#[test]
fn copies_of_a_repeat_shake_out_of_phase_with_a_delay() {
    let json = doc(
        r##"{"type": "repeat", "id": "row", "dur": 3, "count": 2, "delay": 0.3,
            "children": [{"type": "rect", "id": "dot", "dur": 3, "fill": "#ffffff",
                "box": {"x": 100, "y": 0, "w": 20, "h": 20},
                "animate": [{"prop": "box.x", "wiggle": {"amp": 20, "freq": 3, "seed": 2}}]}]}"##,
    );
    let mut differ = false;
    for f in 15..60 {
        let boxes = layout_json(&json, f);
        let x0 = boxes.iter().find(|b| b.id == "dot#0").unwrap().bounds[0];
        let x1 = boxes.iter().find(|b| b.id == "dot#1").unwrap().bounds[0];
        differ |= (x0 - x1).abs() > 1.0;
        // Copy 1 at frame f is where copy 0 was 0.3 s (9 frames) earlier.
        let earlier = layout_json(&json, f - 9);
        let e0 = earlier.iter().find(|b| b.id == "dot#0").unwrap().bounds[0];
        assert!((x1 - e0).abs() < 1e-3, "frame {f}: {x1} vs {e0}");
    }
    assert!(differ);
}

#[test]
fn layout_sees_the_wiggled_value() {
    let json = doc(r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "box": {"x": 100, "y": 0, "w": 20, "h": 20},
            "animate": [{"prop": "box.x", "wiggle": {"amp": 20, "freq": 3, "seed": 2}}]}"##);
    let node = &scene(&json).tracks[0].nodes[0].clone();
    for f in [7, 20, 33] {
        let b = &layout_json(&json, f)[0];
        let want = x(node, f as f64 * FRAME);
        assert!((b.bounds[0] - want).abs() < 1e-3, "frame {f}");
    }
}

#[test]
fn lint_reaches_the_peaks_of_a_positional_wiggle() {
    // The rect sits 10 px inside the right edge of the 270 px canvas; a
    // ±60 px shake can carry it entirely off the canvas, between the sampled
    // frames as well.
    let rect = |anim: &str| {
        format!(
            r##"{{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
                "box": {{"x": 230, "y": 100, "w": 30, "h": 30}}, "animate": [{anim}]}}"##
        )
    };
    let off = |anim: &str| {
        let report = lint(
            &common::renderer(&doc(&rect(anim))),
            &LintOptions::default(),
        );
        report.diagnostics.iter().any(|d| d.code == "off_canvas")
    };
    assert!(!off(""));
    let report = lint(
        &common::renderer(&doc(&rect(
            r#"{"prop": "box.x", "wiggle": {"amp": 60, "freq": 2, "seed": 1}, "at": 0.5, "dur": 1}"#,
        ))),
        &LintOptions::default(),
    );
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "off_canvas")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert!(
        d.message
            .contains("while it wiggles between 0.50 s and 1.50 s"),
        "{}",
        d.message
    );
    assert!(off(
        r#"{"prop": "box.x", "wiggle": {"amp": 60, "freq": 2, "seed": 1}}"#
    ));
    assert!(off(
        r#"{"prop": "transform.translate.x", "wiggle": {"amp": 60, "freq": 2}}"#
    ));
}

#[test]
fn text_overflow_allows_for_a_wiggling_size() {
    let title = |anim: &str| {
        format!(
            r#"{{"type": "text", "id": "t", "dur": 2, "text": "Hello there", "font": "bold",
                "size": 30, "overflow": "error", "box": {{"x": 20, "y": 100, "w": 230, "h": 40}},
                "animate": [{anim}]}}"#
        )
    };
    // Fits as written.
    text_renderer(&text_doc(30, "#000000", &[&title("")]));
    let report = text_renderer_err(&text_doc(
        30,
        "#000000",
        &[&title(
            r#"{"prop": "size", "wiggle": {"amp": 30, "freq": 2, "seed": 1}}"#,
        )],
    ));
    assert!(
        report.diagnostics.iter().any(|d| d.code == "text_overflow"),
        "{:#?}",
        report.diagnostics
    );
}

/// The one diagnostic at `path`, with its code.
fn only_at<'a>(diags: &'a [Diagnostic], path: &str) -> &'a Diagnostic {
    let at: Vec<_> = diags.iter().filter(|d| d.path == path).collect();
    assert_eq!(at.len(), 1, "one problem at {path}: {diags:#?}");
    at[0]
}

#[test]
fn a_wiggle_needs_a_base_value() {
    let prop_path = "/tracks/0/clips/0/animate/0/prop";
    // Auto-height text has no `box.h` to shake around: a clear error
    // instead of a text overflow against a height of 0.
    let text = r#"{"type": "text", "id": "t", "dur": 2, "text": "Hi", "font": "bold",
        "size": 30, "box": {"x": 20, "y": 100, "w": 230},
        "animate": [{"prop": "box.h", "wiggle": {"amp": 4, "freq": 2}}]}"#;
    let diags = errors(&text_doc(30, "#000000", &[text]));
    assert!(
        !diags.iter().any(|d| d.code == "text_overflow"),
        "{diags:#?}"
    );
    let d = only_at(&diags, prop_path);
    assert_eq!(d.code, "invalid_anim_prop");
    assert!(d.message.contains("`box.h`"), "{}", d.message);
    assert_eq!(d.next, ["Set `box.h` on the node, or remove the wiggle."]);
    // A rect without a width.
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "box": {"x": 0, "y": 0, "h": 20},
            "animate": [{"prop": "box.w", "wiggle": {"amp": 4, "freq": 2}}]}"##,
    ));
    let d = only_at(&diags, prop_path);
    assert_eq!(d.code, "invalid_anim_prop");
    assert_eq!(d.next, ["Set `box.w` on the node, or remove the wiggle."]);
    // A scale that differs between x and y has no single `transform.scale`.
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "box": {"x": 0, "y": 0, "w": 20, "h": 20}, "transform": {"scale": {"x": 2, "y": 1}},
            "animate": [{"prop": "transform.scale", "wiggle": {"amp": 0.1, "freq": 2}}]}"##,
    ));
    let d = only_at(&diags, prop_path);
    assert_eq!(d.code, "invalid_anim_prop");
    assert!(d.message.contains("uniform"), "{}", d.message);
    assert_eq!(
        d.next,
        ["Wiggle `transform.scale.x` and `transform.scale.y` instead, or make the scale uniform."]
    );
    // A keyed animation of the property is a base, and so are defaults.
    let node = rect(
        r#"{"prop": "box.h", "from": 10, "to": 30, "dur": 1},
           {"prop": "box.h", "wiggle": {"amp": 4, "freq": 2}},
           {"prop": "opacity", "wiggle": {"amp": 0.2, "freq": 2}},
           {"prop": "transform.rotate", "wiggle": {"amp": 3, "freq": 2}}"#,
        2.0,
    );
    assert_eq!(node.common.anims.len(), 4);
    let text = r#"{"type": "text", "id": "t", "dur": 2, "text": "Hi", "font": "bold",
        "size": 30, "box": {"x": 20, "y": 100, "w": 230},
        "animate": [{"prop": "box.h", "keyframes": [{"t": 0, "value": 60}, {"t": 1, "value": 80}]},
                    {"prop": "box.h", "wiggle": {"amp": 4, "freq": 2}}]}"#;
    text_renderer(&text_doc(30, "#000000", &[text]));
}

#[test]
fn a_wiggle_outside_the_node_points_at_its_start() {
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "animate": [{"prop": "box.x", "wiggle": {"amp": 3, "freq": 2}, "at": 1000000}]}"##,
    ));
    let d = only_at(&diags, "/tracks/0/clips/0/animate/0/at");
    assert_eq!(
        d.message,
        "animation of \"r\": the wiggle starts at 1000000 s, after the node ends at 2 s"
    );
    let diags = errors(&doc(
        r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "animate": [{"prop": "box.x", "wiggle": {"amp": 3, "freq": 2}, "at": 1, "dur": 1.5}]}"##,
    ));
    let d = only_at(&diags, "/tracks/0/clips/0/animate/0/dur");
    assert_eq!(
        d.message,
        "animation of \"r\": the wiggle runs from 1 s to 2.5 s, past the node's end at 2 s"
    );
}

#[test]
fn a_wiggle_faster_than_half_the_frame_rate_aliases() {
    let report = |freq: &str| {
        lint(
            &common::renderer(&doc(&format!(
                r##"{{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
                    "box": {{"x": 100, "y": 100, "w": 30, "h": 30}},
                    "animate": [{{"prop": "box.x", "wiggle": {{"amp": 5, "freq": {freq}}}}}]}}"##
            ))),
            &LintOptions::default(),
        )
    };
    let r = report("15");
    assert!(
        !r.diagnostics.iter().any(|d| d.code == "wiggle_aliases"),
        "{:#?}",
        r.diagnostics
    );
    let r = report("20");
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "wiggle_aliases")
        .unwrap_or_else(|| panic!("{:#?}", r.diagnostics));
    assert_eq!(d.category, fastframes_doc::Category::Animation);
    assert!(
        d.message.contains("20") && d.message.contains("30 fps"),
        "{}",
        d.message
    );
    assert_eq!(d.next, ["Use a freq of at most 15 at 30 fps."]);
    // Just above the limit prints enough digits to tell them apart.
    let r = report("15.0001");
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "wiggle_aliases")
        .unwrap();
    assert!(
        d.message.contains("15.0001 times") && d.message.contains("above 15 "),
        "{}",
        d.message
    );
    // The fastest wiggle of the node is the one reported.
    let r = lint(
        &common::renderer(&doc(
            r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
                "box": {"x": 100, "y": 100, "w": 30, "h": 30},
                "animate": [{"prop": "box.x", "wiggle": {"amp": 5, "freq": 20}},
                            {"prop": "box.y", "wiggle": {"amp": 5, "freq": 25}},
                            {"prop": "transform.rotate", "wiggle": {"amp": 5, "freq": 18}}]}"##,
        )),
        &LintOptions::default(),
    );
    let found: Vec<_> = r
        .diagnostics
        .iter()
        .filter(|d| d.code == "wiggle_aliases")
        .collect();
    assert_eq!(found.len(), 1);
    assert!(
        found[0].message.contains("`box.y` 25 times"),
        "{}",
        found[0].message
    );
}

#[test]
fn a_size_wiggle_on_captions_reaches_further() {
    let caps = |anim: &str| {
        format!(
            r#"{{"type": "captions", "id": "c", "dur": 2, "font": "bold", "size": 30,
                "box": {{"x": 20, "y": 100, "w": 230}},
                "cues": [{{"text": "Hello", "start": 0, "end": 2}}], "animate": [{anim}]}}"#
        )
    };
    let reach = |anim: &str| {
        let (r, _) = text_renderer(&text_doc(30, "#000000", &[&caps(anim)]));
        r.layout_at(15)[0].wiggle_reach
    };
    assert_eq!(reach(""), [0.0, 0.0]);
    // A size wiggle grows the text both ways.
    let r = reach(r#"{"prop": "size", "wiggle": {"amp": 6, "freq": 2}}"#);
    assert!(r[0] > 0.0 && r[1] > 0.0, "{r:?}");
}

#[test]
fn rotation_reaches_from_the_transform_origin() {
    // A 100 x 100 box turning about its center by up to 10 degrees: no
    // point is further than half the diagonal from the center.
    let json = doc(r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ffffff",
            "box": {"x": 100, "y": 100, "w": 100, "h": 100},
            "animate": [{"prop": "transform.rotate", "wiggle": {"amp": 10, "freq": 2}, "fade": 0}]}"##);
    let b = &layout_json(&json, 15)[0];
    let half_diag = 50.0 * std::f32::consts::SQRT_2;
    // The rotated bounds are larger than the box, so allow for that.
    let corner = |b: [f32; 4]| {
        let (cx, cy) = (150.0f32, 150.0f32);
        [b[0], b[2]]
            .iter()
            .flat_map(|x| [b[1], b[3]].map(|y| ((x - cx).powi(2) + (y - cy).powi(2)).sqrt()))
            .fold(0.0f32, f32::max)
    };
    let want = 10f32.to_radians() * corner(b.bounds);
    // Turning moves a point in any direction: the same reach on both axes.
    for r in b.wiggle_reach {
        assert!((r - want).abs() < 0.01, "{r} vs {want}");
        // Well under the full diagonal the estimate used to take.
        assert!(r < 10f32.to_radians() * 2.0 * half_diag * 0.8);
    }
}

#[test]
fn a_wiggle_only_overflow_names_the_wiggle_span() {
    let title = r#"{"type": "text", "id": "t", "dur": 3, "text": "Hello there", "font": "bold",
        "size": 30, "overflow": "error", "box": {"x": 20, "y": 100, "w": 230, "h": 40},
        "animate": [{"prop": "size", "wiggle": {"amp": 30, "freq": 2, "seed": 1}, "at": 0.5, "dur": 2}]}"#;
    let report = text_renderer_err(&text_doc(30, "#000000", &[title]));
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "text_overflow")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert!(
        d.message
            .contains("while it wiggles between 0.50 s and 2.50 s"),
        "{}",
        d.message
    );
    assert_eq!(d.at, None);
}

#[test]
fn text_carried_out_only_by_its_wiggle_says_so() {
    // Text resting well inside the 270 px wide canvas, shaken 150 px.
    let title = |anim: &str| {
        format!(
            r##"{{"type": "text", "id": "t", "dur": 2, "text": "Hi", "font": "bold", "size": 24,
                "fill": "#ffffff", "box": {{"x": 120, "y": 200}}, "animate": [{anim}]}}"##
        )
    };
    let report = |anim: &str| {
        let (r, _) = common::text_renderer(&common::text_doc(30, "#000000", &[&title(anim)]));
        lint(&r, &LintOptions::default())
    };
    let r = report(r#"{"prop": "box.x", "wiggle": {"amp": 150, "freq": 2, "seed": 1}}"#);
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "off_canvas")
        .unwrap_or_else(|| panic!("{:#?}", r.diagnostics));
    assert!(
        d.message.contains("can be carried outside"),
        "{}",
        d.message
    );
    assert!(
        d.message
            .contains("at the peaks of its wiggle (which moves it up to 150 px)"),
        "{}",
        d.message
    );
    assert!(
        d.message
            .contains("while it wiggles between 0.00 s and 2.00 s"),
        "{}",
        d.message
    );
    assert_eq!(d.at, None);
    // Text that really is outside keeps the time it is outside at.
    let r = report(r#"{"prop": "box.x", "to": 400, "dur": 0.1}"#);
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "off_canvas")
        .unwrap();
    assert!(d.message.contains("extends outside"), "{}", d.message);
    assert!(d.at.is_some());
}

#[test]
fn a_wiggle_that_runs_only_away_from_the_settled_frame_is_sampled() {
    // The 2 s text settles at 1.2 s; its shake runs from 0.1 s to 0.5 s.
    let shapes = [
        r##"{"type": "text", "id": "t", "dur": 2, "text": "Hi", "font": "bold", "size": 24,
            "fill": "#ffffff", "box": {"x": 120, "y": 200},
            "animate": [{"prop": "box.x", "wiggle": {"amp": 150, "freq": 2, "seed": 1}, "at": 0.1, "dur": 0.4}]}"##,
        r##"{"type": "rect", "id": "t", "dur": 2, "fill": "#ffffff", "box": {"x": 230, "y": 200, "w": 30, "h": 30},
            "animate": [{"prop": "box.x", "wiggle": {"amp": 150, "freq": 2, "seed": 1}, "at": 0.1, "dur": 0.4}]}"##,
    ];
    for clip in shapes {
        let (r, _) = common::text_renderer(&common::text_doc(30, "#000000", &[clip]));
        let report = lint(&r, &LintOptions::default());
        let d = report
            .diagnostics
            .iter()
            .find(|d| d.code == "off_canvas")
            .unwrap_or_else(|| panic!("{clip}: {:#?}", report.diagnostics));
        assert!(
            d.message.contains("between 0.10 s and 0.50 s"),
            "{}",
            d.message
        );
    }
}
