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
            .any(|d| d.path == "/tracks/0/clips/0/animate/0"),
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
