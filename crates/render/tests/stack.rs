//! Auto layout: `stack` nodes and content-sized text.

mod common;

use std::collections::BTreeMap;

use common::{
    assert_golden, doc, font_bytes, layout_json, render_text, renderer, text_doc, text_renderer,
    text_renderer_err, MemLoader, NoMedia,
};
use fastframes_doc::{build_scene, BindInputs, Diagnostic, Severity};
use fastframes_render::{lint, FrameCache, LintOptions, NodeBox};
use fastframes_text::{layout_runs, Align, BreakMode, Direction, FontDb, ParaStyle, Run, RunStyle};
use serde_json::{json, Value};

/// A rect child of the given size (`"w": 100, "h": 50`, or less).
fn rect(id: &str, size: &str) -> String {
    format!(r##"{{"type": "rect", "id": "{id}", "dur": 2, "box": {{{size}}}, "fill": "#ffffff"}}"##)
}

/// A stack `s` with the given fields and children, at the canvas origin.
fn stack(fields: &str, children: &[String]) -> String {
    format!(
        r#"{{"type": "stack", "id": "s", "dur": 2, {fields}, "children": [{}]}}"#,
        children.join(", ")
    )
}

/// Boxes by id at `frame`.
fn boxes(json: &str, frame: u64) -> BTreeMap<String, NodeBox> {
    layout_json(json, frame)
        .into_iter()
        .map(|b| (b.id.clone(), b))
        .collect()
}

fn text_boxes(json: &str, frame: u64) -> BTreeMap<String, NodeBox> {
    text_renderer(json)
        .0
        .layout_at(frame)
        .into_iter()
        .map(|b| (b.id.clone(), b))
        .collect()
}

/// `[x, y]` of a box's top left corner and its `[w, h]`.
fn at(b: &BTreeMap<String, NodeBox>, id: &str) -> ([f32; 2], [f32; 2]) {
    let r = b.get(id).unwrap_or_else(|| panic!("no box {id}")).bounds;
    ([r[0], r[1]], [r[2] - r[0], r[3] - r[1]])
}

/// The two-child row of the layout tests: A 100x50 and B 60x80, gap 10,
/// padding 20.
fn row_ab(fields: &str, a: &str) -> String {
    doc(&stack(
        &format!(r#""direction": "row", "gap": 10, "padding": 20 {fields}"#),
        &[rect("a", a), rect("b", r#""w": 60, "h": 80"#)],
    ))
}

fn build(json: &str) -> (bool, Vec<Diagnostic>) {
    let raw: Value = serde_json::from_str(json).expect("test JSON parses");
    let (scene, report) = build_scene(&raw, &BindInputs::default(), &MemLoader::default());
    (scene.is_some(), report.diagnostics)
}

// --- rows, columns, alignment ----------------------------------------------------

#[test]
fn row_with_gap_and_padding() {
    let b = boxes(&row_ab("", r#""w": 100, "h": 50"#), 0);
    assert_eq!(at(&b, "s"), ([0.0, 0.0], [210.0, 120.0]));
    assert_eq!(at(&b, "a"), ([20.0, 20.0], [100.0, 50.0]));
    assert_eq!(at(&b, "b"), ([130.0, 20.0], [60.0, 80.0]));
}

#[test]
fn align_places_children_across_the_row() {
    for (align, y) in [("start", 20.0), ("center", 35.0), ("end", 50.0)] {
        let json = row_ab(&format!(r#", "align": "{align}""#), r#""w": 100, "h": 50"#);
        assert_eq!(at(&boxes(&json, 0), "a").0, [20.0, y], "{align}");
    }
}

#[test]
fn stretch_fills_only_children_without_a_cross_size() {
    let json = row_ab(r#", "align": "stretch""#, r#""w": 100"#);
    assert_eq!(at(&boxes(&json, 0), "a"), ([20.0, 20.0], [100.0, 80.0]));
    let json = row_ab(r#", "align": "stretch""#, r#""w": 100, "h": 50"#);
    assert_eq!(at(&boxes(&json, 0), "a"), ([20.0, 20.0], [100.0, 50.0]));
}

#[test]
fn justify_distributes_free_space() {
    for (justify, ax, bx) in [
        ("start", 20.0, 130.0),
        ("space-between", 20.0, 320.0),
        ("center", 115.0, 225.0),
        ("end", 210.0, 320.0),
    ] {
        let json = row_ab(
            &format!(r#", "box": {{"w": 400}}, "justify": "{justify}""#),
            r#""w": 100, "h": 50"#,
        );
        let b = boxes(&json, 0);
        assert_eq!(at(&b, "a").0[0], ax, "{justify}");
        assert_eq!(at(&b, "b").0[0], bx, "{justify}");
        assert_eq!(at(&b, "s").1, [400.0, 120.0], "{justify}");
    }
}

#[test]
fn space_between_with_one_child_is_start() {
    let json = doc(&stack(
        r#""direction": "row", "box": {"w": 300}, "justify": "space-between""#,
        &[rect("a", r#""w": 100, "h": 50"#)],
    ));
    assert_eq!(at(&boxes(&json, 0), "a").0, [0.0, 0.0]);
}

#[test]
fn wrap_starts_new_lines() {
    let kids: Vec<String> = (0..4)
        .map(|i| rect(&format!("k{i}"), r#""w": 80, "h": 40"#))
        .collect();
    let json = doc(&stack(
        r#""direction": "row", "box": {"w": 200}, "gap": 10, "wrap": true"#,
        &kids,
    ));
    let b = boxes(&json, 0);
    let corners: Vec<[f32; 2]> = (0..4).map(|i| at(&b, &format!("k{i}")).0).collect();
    assert_eq!(
        corners,
        vec![[0.0, 0.0], [90.0, 0.0], [0.0, 50.0], [90.0, 50.0]]
    );
    assert_eq!(at(&b, "s").1, [200.0, 90.0]);
}

#[test]
fn padding_sides_and_column_direction() {
    let json = doc(&stack(
        r#""padding": {"top": 5, "left": 7, "bottom": 11}, "gap": 3"#,
        &[
            rect("a", r#""w": 100, "h": 50"#),
            rect("b", r#""w": 60, "h": 80"#),
        ],
    ));
    let b = boxes(&json, 0);
    assert_eq!(at(&b, "a").0, [7.0, 5.0]);
    assert_eq!(at(&b, "b").0, [7.0, 58.0]);
    assert_eq!(at(&b, "s").1, [107.0, 149.0]);
}

#[test]
fn inactive_children_take_no_space() {
    let json = doc(&stack(
        r#""direction": "row", "gap": 10"#,
        &[
            r##"{"type": "rect", "id": "a", "at": 1, "dur": 1, "box": {"w": 100, "h": 50}, "fill": "#ffffff"}"##.to_string(),
            rect("b", r#""w": 60, "h": 80"#),
        ],
    ));
    assert_eq!(at(&boxes(&json, 0), "b").0, [0.0, 0.0]);
    assert_eq!(at(&boxes(&json, 0), "s").1, [60.0, 80.0]);
    assert_eq!(at(&boxes(&json, 30), "b").0, [110.0, 0.0]);
}

#[test]
fn animated_child_size_moves_its_siblings() {
    let json = doc(&stack(
        r#""direction": "row", "gap": 10, "padding": 20"#,
        &[
            r##"{"type": "rect", "id": "a", "dur": 2, "box": {"w": 100, "h": 50}, "fill": "#ffffff",
                "animate": [{"prop": "box.w", "from": 100, "to": 200, "dur": 1, "ease": "linear"}]}"##
                .to_string(),
            rect("b", r#""w": 60, "h": 80"#),
        ],
    ));
    let b = boxes(&json, 15);
    assert_eq!(at(&b, "b").0[0], 180.0);
    assert_eq!(at(&b, "s").1[0], 260.0);
    // Every frame is laid out from that frame's values.
    assert_eq!(at(&boxes(&json, 30), "s").1[0], 310.0);
}

#[test]
fn animated_gap_is_applied() {
    let json = doc(&stack(
        r#""direction": "row", "gap": 0, "animate": [{"prop": "gap", "from": 0, "to": 20, "dur": 1, "ease": "linear"}]"#,
        &[
            rect("a", r#""w": 100, "h": 50"#),
            rect("b", r#""w": 60, "h": 80"#),
        ],
    ));
    assert_eq!(at(&boxes(&json, 15), "b").0[0], 110.0);
}

#[test]
fn nested_stack_takes_its_content_size() {
    let inner = stack(
        r#""direction": "row", "gap": 4, "padding": 6"#,
        &[
            rect("x", r#""w": 30, "h": 20"#),
            rect("y", r#""w": 40, "h": 10"#),
        ],
    )
    .replace(r#""id": "s""#, r#""id": "inner""#);
    let json = doc(&stack(
        r#""gap": 10"#,
        &[rect("a", r#""w": 100, "h": 50"#), inner],
    ));
    let b = boxes(&json, 0);
    assert_eq!(at(&b, "inner"), ([0.0, 60.0], [86.0, 32.0]));
    assert_eq!(at(&b, "y").0, [40.0, 66.0]);
    assert_eq!(at(&b, "s").1, [100.0, 92.0]);
}

#[test]
fn stretched_nested_stack_is_arranged_at_the_stretched_size() {
    let inner = r##"{"type": "stack", "id": "inner", "dur": 2, "direction": "row",
        "justify": "end", "fill": "#ff0000",
        "children": [{"type": "rect", "id": "x", "dur": 2, "box": {"w": 30, "h": 20}, "fill": "#ffffff"}]}"##;
    let json = doc(&stack(
        r#""box": {"w": 200}, "align": "stretch""#,
        &[inner.to_string()],
    ));
    let b = boxes(&json, 0);
    assert_eq!(at(&b, "inner"), ([0.0, 0.0], [200.0, 20.0]));
    assert_eq!(at(&b, "x").0, [170.0, 0.0]);
}

#[test]
fn cross_offset_is_added_and_main_offset_ignored() {
    let json = row_ab("", r#""x": 30, "y": 5, "w": 100, "h": 50"#);
    let b = boxes(&json, 0);
    assert_eq!(at(&b, "a").0, [20.0, 25.0]);
    let (ok, diags) = build(&json);
    assert!(ok);
    let d = diags
        .iter()
        .find(|d| d.code == "stack_child_offset_ignored")
        .expect("warning");
    assert_eq!(d.severity, Severity::Warning);
    assert_eq!(d.path, "/tracks/0/clips/0/children/0/box/x");
    assert!(!d.next.is_empty());
    assert_eq!(
        d.fix,
        Some(vec![
            json!({"op": "set", "id": "a", "path": "box.x", "value": null})
        ])
    );
}

#[test]
fn child_without_a_size_needs_one() {
    let json = row_ab(r#", "align": "start""#, r#""w": 100"#);
    let (ok, diags) = build(&json);
    assert!(!ok);
    let d = diags
        .iter()
        .find(|d| d.code == "stack_child_needs_size")
        .expect("error");
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(d.path, "/tracks/0/clips/0/children/0/box");
    assert!(d.message.contains("box.h"), "{}", d.message);
    assert!(d.next[0].contains("stretch"), "{:?}", d.next);
    // On the main axis even stretch does not help.
    let json = row_ab(r#", "align": "stretch""#, r#""h": 50"#);
    let (ok, diags) = build(&json);
    assert!(!ok);
    assert!(diags.iter().any(|d| d.code == "stack_child_needs_size"));
}

#[test]
fn children_wider_than_a_fixed_stack_overflow() {
    let json = row_ab(r#", "box": {"w": 150}"#, r#""w": 100, "h": 50"#);
    let report = lint(&renderer(&json), &LintOptions::default());
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "stack_overflow")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert_eq!(d.severity, Severity::Warning);
    assert!(d.message.contains("60.0 px"), "{}", d.message);
    // Wrapping, or a stack that grows with its children, does not overflow.
    for fields in [r#", "box": {"w": 150}, "wrap": true"#, ""] {
        let json = row_ab(fields, r#""w": 100, "h": 50"#);
        let report = lint(&renderer(&json), &LintOptions::default());
        assert!(
            !report
                .diagnostics
                .iter()
                .any(|d| d.code == "stack_overflow"),
            "{fields}"
        );
    }
}

fn lint_codes(json: &str) -> Vec<Diagnostic> {
    lint(&renderer(json), &LintOptions::default()).diagnostics
}

#[test]
fn stack_sized_by_its_parent_overflows() {
    // The row has no width of its own: the column stretches it to 300 px,
    // and its children need 600.
    let json = doc(&stack(
        r#""box": {"w": 300}, "align": "stretch""#,
        &[format!(
            r#"{{"type": "stack", "id": "row", "dur": 2, "direction": "row", "children": [{}, {}]}}"#,
            rect("a", r#""w": 300, "h": 20"#),
            rect("b", r#""w": 300, "h": 20"#)
        )],
    ));
    let diags = lint_codes(&json);
    let d = diags
        .iter()
        .find(|d| d.code == "stack_overflow")
        .unwrap_or_else(|| panic!("{diags:#?}"));
    assert_eq!(d.target.as_ref().unwrap().id, "row");
    assert!(d.message.contains("300.0 px"), "{}", d.message);
    assert!(
        d.next.iter().any(|n| n.contains("stack \"s\"")),
        "{:?}",
        d.next
    );
    // A nested row sized by its own content never overflows.
    let json = doc(&stack(
        r#""box": {"w": 300}"#,
        &[format!(
            r#"{{"type": "stack", "id": "row", "dur": 2, "direction": "row", "children": [{}]}}"#,
            rect("a", r#""w": 200, "h": 20"#)
        )],
    ));
    assert!(!lint_codes(&json).iter().any(|d| d.code == "stack_overflow"));
}

#[test]
fn stack_overflow_mid_animation_is_found() {
    // A grows to 400 px at 0.5 s and is back to 100 px by 1 s; the stack
    // settles (at 1.2 s) with room to spare.
    let json = doc(&stack(
        r#""direction": "row", "box": {"w": 400}"#,
        &[
            r##"{"type": "rect", "id": "a", "dur": 2, "box": {"w": 100, "h": 20}, "fill": "#ffffff",
                "animate": [{"prop": "box.w", "keyframes": [
                    {"t": 0, "value": 100}, {"t": 0.5, "value": 400}, {"t": 1, "value": 100}]}]}"##
                .to_string(),
            rect("b", r#""w": 100, "h": 20"#),
        ],
    ));
    let diags = lint_codes(&json);
    let found: Vec<&Diagnostic> = diags
        .iter()
        .filter(|d| d.code == "stack_overflow")
        .collect();
    assert_eq!(found.len(), 1, "{diags:#?}");
    assert_eq!(found[0].at, Some(0.5));
    assert!(
        found[0].message.contains("100.0 px"),
        "{}",
        found[0].message
    );
}

/// A rect child with its own `animate` list.
fn wiggling(id: &str, size: &str, anims: &str) -> String {
    format!(
        r##"{{"type": "rect", "id": "{id}", "dur": 2, "box": {{{size}}}, "fill": "#ffffff", "animate": [{anims}]}}"##
    )
}

fn stack_overflows(json: &str) -> Vec<Diagnostic> {
    lint_codes(json)
        .into_iter()
        .filter(|d| d.code == "stack_overflow")
        .collect()
}

#[test]
fn stack_overflow_counts_wiggles_at_their_peak() {
    // 100 + 190 fits the 300 px row, but A wiggles up to 40 px wider.
    let child = doc(&stack(
        r#""direction": "row", "box": {"w": 300, "h": 50}"#,
        &[
            wiggling(
                "a",
                r#""w": 100, "h": 20"#,
                r#"{"prop": "box.w", "wiggle": {"amp": 40, "freq": 2, "seed": 1}}"#,
            ),
            rect("b", r#""w": 190, "h": 20"#),
        ],
    ));
    // The gaps of three children wiggle 20 px wider each.
    let gap = doc(&stack(
        r#""direction": "row", "gap": 5, "box": {"w": 300, "h": 50},
            "animate": [{"prop": "gap", "wiggle": {"amp": 20, "freq": 2, "seed": 1}}]"#,
        &[
            rect("a", r#""w": 90, "h": 20"#),
            rect("b", r#""w": 95, "h": 20"#),
            rect("c", r#""w": 95, "h": 20"#),
        ],
    ));
    // The row itself wiggles 30 px narrower.
    let own = doc(&stack(
        r#""direction": "row", "box": {"w": 300, "h": 50},
            "animate": [{"prop": "box.w", "wiggle": {"amp": 30, "freq": 2, "seed": 1}}]"#,
        &[
            rect("a", r#""w": 140, "h": 20"#),
            rect("b", r#""w": 140, "h": 20"#),
        ],
    ));
    for (json, over) in [(child, "30.0 px"), (gap, "30.0 px"), (own, "10.0 px")] {
        let found = stack_overflows(&json);
        assert_eq!(found.len(), 1, "{json}");
        let d = &found[0];
        assert!(d.message.contains(over), "{}", d.message);
        assert!(
            d.message
                .contains("while sizes wiggle between 0.00 s and 2.00 s"),
            "{}",
            d.message
        );
        assert_eq!(d.at, None);
    }
    // In a nested row the size the column gives it is what it must fit.
    let nested = doc(&stack(
        r#""box": {"w": 300}, "align": "stretch""#,
        &[format!(
            r#"{{"type": "stack", "id": "row", "dur": 2, "direction": "row", "children": [{}, {}]}}"#,
            wiggling(
                "a",
                r#""w": 100, "h": 20"#,
                r#"{"prop": "box.w", "wiggle": {"amp": 40, "freq": 2, "seed": 1}}"#,
            ),
            rect("b", r#""w": 190, "h": 20"#)
        )],
    ));
    let found = stack_overflows(&nested);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].target.as_ref().unwrap().id, "row");
    // Wiggles with room to spare, or a row that grows with them, are fine.
    for json in [
        doc(&stack(
            r#""direction": "row", "box": {"w": 400, "h": 50}"#,
            &[
                wiggling(
                    "a",
                    r#""w": 100, "h": 20"#,
                    r#"{"prop": "box.w", "wiggle": {"amp": 40, "freq": 2, "seed": 1}}"#,
                ),
                rect("b", r#""w": 190, "h": 20"#),
            ],
        )),
        doc(&stack(
            r#""direction": "row""#,
            &[
                wiggling(
                    "a",
                    r#""w": 100, "h": 20"#,
                    r#"{"prop": "box.w", "wiggle": {"amp": 40, "freq": 2, "seed": 1}}"#,
                ),
                rect("b", r#""w": 190, "h": 20"#),
            ],
        )),
    ] {
        assert!(stack_overflows(&json).is_empty(), "{json}");
    }
}

#[test]
fn stack_overflow_names_a_time_it_overflows_at() {
    // A grows to exactly fill the row but overshoots on the way, between
    // two keyframes; the time reported is one at which it does overflow.
    let json = doc(&stack(
        r#""direction": "row", "box": {"w": 300}"#,
        &[
            wiggling(
                "a",
                r#""w": 100, "h": 20"#,
                r#"{"prop": "box.w", "from": 100, "to": 200, "dur": 1.5, "ease": "in-out-back"}"#,
            ),
            rect("b", r#""w": 100, "h": 20"#),
        ],
    ));
    let found = stack_overflows(&json);
    assert_eq!(found.len(), 1, "{found:#?}");
    let d = &found[0];
    let t = d.at.expect("a time");
    let frame = (t * 30.0).round() as u64;
    let b = boxes(&json, frame);
    assert!(at(&b, "b").0[0] + 100.0 > 300.0, "{t}: {:?}", at(&b, "b"));
    assert!(!d.message.contains("first"), "{}", d.message);
}

#[test]
fn sibling_wiggles_count_toward_off_canvas() {
    // A wiggles up to 60 px wider and pushes B (at 780..800) past the
    // 800 px canvas.
    let json = format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 800, "height": 300, "fps": 30, "background": "#000000"}},
            "tracks": [{{"id": "t", "clips": [{}]}}]}}"##,
        stack(
            r#""direction": "row", "box": {"x": 600, "y": 140, "w": 300, "h": 50}"#,
            &[
                wiggling(
                    "a",
                    r#""w": 180, "h": 20"#,
                    r#"{"prop": "box.w", "wiggle": {"amp": 60, "freq": 2, "seed": 1}}"#,
                ),
                rect("b", r#""w": 20, "h": 20"#),
            ],
        )
    );
    let diags = lint_codes(&json);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "off_canvas" && d.target.as_ref().unwrap().id == "b"),
        "{diags:#?}"
    );
    let b = boxes(&json, 0);
    // Along the row only: nothing moves them up or down.
    assert!(b["b"].wiggle_reach[0] >= 60.0, "{:?}", b["b"]);
    assert_eq!(b["b"].wiggle_reach[1], 0.0, "{:?}", b["b"]);
    assert_eq!(b["a"].wiggle_reach, [60.0, 0.0], "{:?}", b["a"]);
}

#[test]
fn wrap_without_a_main_size_is_a_warning() {
    let kids = [
        rect("a", r#""w": 80, "h": 40"#),
        rect("b", r#""w": 80, "h": 40"#),
    ];
    let json = doc(&stack(r#""direction": "row", "wrap": true"#, &kids));
    let diags = lint_codes(&json);
    let d = diags
        .iter()
        .find(|d| d.code == "stack_wrap_needs_size")
        .unwrap_or_else(|| panic!("{diags:#?}"));
    assert_eq!(d.severity, Severity::Warning);
    assert_eq!(d.category, fastframes_doc::Category::Layout);
    assert!(d.next[0].contains("`box.w`"), "{:?}", d.next);
    let json = doc(&stack(r#""wrap": true"#, &kids));
    let diags = lint_codes(&json);
    let d = diags
        .iter()
        .find(|d| d.code == "stack_wrap_needs_size")
        .unwrap();
    assert!(d.next[0].contains("`box.h`"), "{:?}", d.next);
    // A parent that stretches it gives it no size when its own size on
    // that axis comes from its content, even through several stacks.
    for outer in [
        r#""align": "stretch""#,
        r#""align": "stretch", "box": {"h": 200}"#,
    ] {
        let json = doc(&stack(
            outer,
            &[format!(
                r#"{{"type": "stack", "id": "row", "dur": 2, "direction": "row", "wrap": true, "children": [{}]}}"#,
                kids.join(", ")
            )],
        ));
        let diags = lint_codes(&json);
        assert!(
            diags.iter().any(
                |d| d.code == "stack_wrap_needs_size" && d.target.as_ref().unwrap().id == "row"
            ),
            "{outer}: {diags:#?}"
        );
    }
    let deep = doc(&stack(
        r#""align": "stretch", "box": {"w": 200}"#,
        &[format!(
            r#"{{"type": "stack", "id": "mid", "dur": 2, "align": "stretch", "children": [{{"type": "stack", "id": "row", "dur": 2, "direction": "row", "wrap": true, "children": [{}]}}]}}"#,
            kids.join(", ")
        )],
    ));
    assert!(!lint_codes(&deep)
        .iter()
        .any(|d| d.code == "stack_wrap_needs_size"));
    // A box, or a parent that stretches the stack along its main axis, is
    // enough.
    for json in [
        doc(&stack(
            r#""direction": "row", "wrap": true, "box": {"w": 200}"#,
            &kids,
        )),
        doc(&stack(
            r#""align": "stretch", "box": {"w": 200}"#,
            &[format!(
                r#"{{"type": "stack", "id": "row", "dur": 2, "direction": "row", "wrap": true, "children": [{}]}}"#,
                kids.join(", ")
            )],
        )),
    ] {
        assert!(!lint_codes(&json)
            .iter()
            .any(|d| d.code == "stack_wrap_needs_size"));
    }
}

#[test]
fn off_canvas_inside_a_stack_has_no_fix() {
    let json = doc(&stack(
        r#""direction": "row", "box": {"x": 300}"#,
        &[rect("a", r#""w": 100, "h": 50"#)],
    ));
    let report = lint(&renderer(&json), &LintOptions::default());
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "off_canvas" && d.target.as_ref().is_some_and(|t| t.id == "a"))
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert!(d.fix.is_none());
}

// --- children of other kinds -----------------------------------------------------

#[test]
fn motion_moves_a_child_the_stack_sized() {
    let json = doc(&stack(
        r#""direction": "row", "gap": 10"#,
        &[
            r##"{"type": "rect", "id": "a", "dur": 2, "box": {"w": 40, "h": 20}, "fill": "#ffffff",
                "motion": {"path": "M100 100 L200 100", "progress": 0.5}}"##
                .to_string(),
            rect("b", r#""w": 60, "h": 80"#),
        ],
    ));
    let b = boxes(&json, 0);
    // Laid out like any child: B follows A's 40 px.
    assert_eq!(at(&b, "b").0, [50.0, 0.0]);
    // Then the path places A's origin (its center) at the path point.
    assert_eq!(at(&b, "a"), ([130.0, 90.0], [40.0, 20.0]));
}

#[test]
fn repeat_is_one_child_with_its_box() {
    let rep = r##"{"type": "repeat", "id": "r", "dur": 2, "count": 3, "offset": {"x": 30},
        "box": {"w": 90, "h": 20},
        "children": [{"type": "rect", "id": "dot", "dur": 2, "box": {"w": 20, "h": 20}, "fill": "#ffffff"}]}"##;
    let json = doc(&stack(
        r#""direction": "row", "gap": 10"#,
        &[rect("a", r#""w": 50, "h": 20"#), rep.to_string()],
    ));
    let b = boxes(&json, 0);
    assert_eq!(at(&b, "r"), ([60.0, 0.0], [90.0, 20.0]));
    assert_eq!(at(&b, "dot#0").0, [60.0, 0.0]);
    assert_eq!(at(&b, "dot#2").0, [120.0, 0.0]);
    assert_eq!(at(&b, "s").1, [150.0, 20.0]);
    // Without a box the repeat has no size of its own.
    let bare = rep.replace(r#""box": {"w": 90, "h": 20},"#, "");
    let json = doc(&stack(r#""direction": "row""#, &[bare]));
    let (ok, diags) = build(&json);
    assert!(!ok);
    assert!(diags.iter().any(|d| d.code == "stack_child_needs_size"));
}

#[test]
fn stack_inside_a_repeat_is_laid_out_per_copy() {
    let json = doc(&format!(
        r#"{{"type": "repeat", "id": "r", "dur": 2, "count": 2, "offset": {{"y": 100}},
            "children": [{}]}}"#,
        stack(
            r#""direction": "row", "gap": 10"#,
            &[
                rect("a", r#""w": 50, "h": 20"#),
                rect("b", r#""w": 20, "h": 20"#)
            ],
        )
    ));
    let b = boxes(&json, 0);
    assert_eq!(at(&b, "s#0"), ([0.0, 0.0], [80.0, 20.0]));
    assert_eq!(at(&b, "b#0").0, [60.0, 0.0]);
    assert_eq!(at(&b, "b#1").0, [60.0, 100.0]);
}

// --- text --------------------------------------------------------------------------

fn text_child(id: &str, text: &str, extra: &str) -> String {
    format!(
        r#"{{"type": "text", "id": "{id}", "dur": 2, "text": "{text}", "font": "bold", "size": 24 {extra}}}"#
    )
}

/// The width of `text` in the bold test font at 24 px, as measured without a
/// width limit.
fn measured_width(text: &str) -> f32 {
    let mut db = FontDb::new();
    let id = db.add("bold", font_bytes("Pretendard-Bold.otf")).unwrap();
    let run = Run {
        text,
        style: RunStyle {
            fonts: vec![id],
            size: 24.0,
            letter_spacing: 0.0,
            ligatures: true,
        },
    };
    let para = ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction: Direction::Auto,
    };
    layout_runs(&db, &[run], &para, None).unwrap().width
}

#[test]
fn column_sizes_to_its_text() {
    let json = text_doc(
        30,
        "#000000",
        &[&stack(
            r#""padding": 12"#,
            &[text_child("t", "자동 레이아웃 Auto", "")],
        )],
    );
    let b = text_boxes(&json, 0);
    let w = measured_width("자동 레이아웃 Auto");
    assert_eq!(at(&b, "s").1[0], w + 2.0 * 12.0);
    // The text's own block is exactly that wide.
    let content = b["t"].text.as_ref().unwrap().content;
    assert_eq!(content[2] - content[0], w);
}

#[test]
fn rich_text_is_sized_as_it_is_drawn() {
    let json = text_doc(
        30,
        "#000000",
        &[&stack(
            r#""direction": "row", "padding": 8, "align": "center""#,
            &[
                r##"{"type": "text", "id": "t", "dur": 2, "font": "bold", "size": 20,
                "letter_spacing": 2, "text_transform": "uppercase",
                "spans": [{"text": "big "}, {"text": "news", "size": "2x", "font": "regular"}]}"##
                    .to_string(),
            ],
        )],
    );
    let b = text_boxes(&json, 0);
    let content = b["t"].text.as_ref().unwrap().content;
    let s = at(&b, "s");
    assert_eq!(s.1[0], content[2] - content[0] + 16.0);
    assert_eq!(s.1[1], content[3] - content[1] + 16.0);
    // Uppercase and the doubled span make it wider than the plain text.
    assert!(content[2] - content[0] > measured_width("big news"));
}

#[test]
fn stretched_text_wraps_at_the_inner_width() {
    let long = "자동 레이아웃은 긴 문장을 스택의 안쪽 너비에서 줄바꿈합니다";
    let json = text_doc(
        30,
        "#000000",
        &[&stack(
            r#""box": {"w": 300}, "padding": 10, "align": "stretch""#,
            &[text_child("t", long, r#", "align": "right""#)],
        )],
    );
    let b = text_boxes(&json, 0);
    let t = &b["t"];
    let text = t.text.as_ref().expect("text facts");
    assert!(text.lines >= 2, "{text:?}");
    // Right-aligned lines end at the stretched width: 10 + 280.
    assert_eq!(text.content[2], 290.0);
    assert!(text.content[0] >= 10.0, "{text:?}");
    // The stack grows to the wrapped height.
    assert_eq!(at(&b, "s").1[1], text.content[3] - text.content[1] + 20.0);
}

const LONG: &str = "스택이 늘린 글자도 상자에 맞는지 똑같이 검사합니다 긴 문장";

/// A column `s` (`fields`) stretching text `t` (`extra`) and a rect below it.
fn stretched(fields: &str, extra: &str) -> String {
    text_doc(
        30,
        "#000000",
        &[&stack(
            &format!(r#""align": "stretch" {fields}"#),
            &[text_child("t", LONG, extra), rect("below", r#""h": 20"#)],
        )],
    )
}

/// The same text outside a stack with its own `box` fields.
fn fixed_text(boxx: &str, extra: &str) -> String {
    text_doc(
        30,
        "#000000",
        &[&text_child(
            "t",
            LONG,
            &format!(r#", "box": {{{boxx}}} {extra}"#),
        )],
    )
}

fn codes(diags: &[Diagnostic]) -> Vec<(String, Severity)> {
    diags.iter().map(|d| (d.code.clone(), d.severity)).collect()
}

#[test]
fn stretched_text_that_does_not_fit_is_text_overflow() {
    let report = text_renderer_err(&stretched(
        r#", "box": {"w": 200}"#,
        r#", "box": {"h": 40}"#,
    ));
    let fixed = text_renderer_err(&fixed_text(r#""w": 200, "h": 40"#, ""));
    assert_eq!(codes(&report.diagnostics), codes(&fixed.diagnostics));
    let d = &report.diagnostics[0];
    assert_eq!(d.code, "text_overflow");
    assert_eq!(d.path, "/tracks/0/clips/0/children/0");
    assert!(
        d.message.contains("200 px wide") || d.message.contains("40 px tall"),
        "{}",
        d.message
    );
    // In a nested stretching column the width comes from the outer one.
    let nested = text_doc(
        30,
        "#000000",
        &[&stack(
            r#""align": "stretch", "box": {"w": 220}, "padding": 10"#,
            &[format!(
                r#"{{"type": "stack", "id": "inner", "dur": 2, "align": "stretch", "children": [{}]}}"#,
                text_child("t", LONG, r#", "box": {"h": 40}"#)
            )],
        )],
    );
    let report = text_renderer_err(&nested);
    assert_eq!(codes(&report.diagnostics), codes(&fixed.diagnostics));
}

#[test]
fn stretched_text_shrinks_like_text_with_that_width() {
    let extra = r#", "box": {"h": 40}, "overflow": "shrink", "min_size": 6"#;
    let (r, report) = text_renderer(&stretched(r#", "box": {"w": 200}"#, extra));
    let (f, fixed) = text_renderer(&fixed_text(
        r#""w": 200, "h": 40"#,
        r#", "overflow": "shrink", "min_size": 6"#,
    ));
    assert_eq!(codes(&report.diagnostics), codes(&fixed.diagnostics));
    assert_eq!(report.diagnostics[0].code, "text_shrunk");
    let t = r.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    let ft = f.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    let (tt, ftt) = (t.text.unwrap(), ft.text.unwrap());
    assert!(tt.size < 24.0, "{tt:?}");
    assert_eq!(tt.size, ftt.size);
    assert_eq!(tt.lines, ftt.lines);
    assert!(tt.content[3] - tt.content[1] <= 40.01, "{tt:?}");
    // A shrinking stretched text needs no `box.w`.
    assert!(!report
        .diagnostics
        .iter()
        .any(|d| d.code == "shrink_needs_width"));
}

#[test]
fn stretched_text_with_visible_overflow_reports_it() {
    let json = stretched(
        r#", "box": {"w": 200}"#,
        r#", "box": {"h": 40}, "overflow": "visible""#,
    );
    let (r, report) = text_renderer(&json);
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    let t = r.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    let text = t.text.unwrap();
    assert!(text.overflow, "{text:?}");
    assert!(text.lines > 1, "{text:?}");
}

#[test]
fn stretched_text_is_checked_while_its_stack_animates() {
    // The column narrows from 300 to 120 px over a second; the text only
    // stops fitting its 90 px height on the way.
    let anim =
        r#", "box": {"w": 300}, "animate": [{"prop": "box.w", "from": 300, "to": 120, "dur": 1}]"#;
    let report = text_renderer_err(&stretched(anim, r#", "box": {"h": 90}"#));
    let fixed = text_renderer_err(&fixed_text(
        r#""w": 300, "h": 90"#,
        r#", "animate": [{"prop": "box.w", "from": 300, "to": 120, "dur": 1}]"#,
    ));
    assert_eq!(codes(&report.diagnostics), codes(&fixed.diagnostics));
    let (a, b) = (&report.diagnostics[0], &fixed.diagnostics[0]);
    assert_eq!(a.code, "text_overflow");
    assert!(a.at.unwrap_or(0.0) > 0.0, "{a:?}");
    assert_eq!(a.at, b.at);
    // At its first width it fits, so a visible overflow draws fine.
    let (r, report) = text_renderer(&stretched(
        anim,
        r#", "box": {"h": 90}, "overflow": "visible""#,
    ));
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    let t0 = r.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    let t1 = r.layout_at(30).into_iter().find(|b| b.id == "t").unwrap();
    assert!(!t0.text.unwrap().overflow);
    assert!(t1.text.unwrap().overflow);
}

#[test]
fn stretched_text_is_checked_at_its_stack_wiggle_extremes() {
    // The column wiggles up to 40 px narrower: the text fits its height at
    // 330 px (two lines) but not at 290 (three). Text with that `box.w` wiggle is reported the
    // same way.
    let wiggle = r#"{"prop": "box.w", "wiggle": {"amp": 40, "freq": 2, "seed": 3}}"#;
    let report = text_renderer_err(&stretched(
        &format!(r#", "box": {{"w": 330}}, "animate": [{wiggle}]"#),
        r#", "box": {"h": 60}"#,
    ));
    let fixed = text_renderer_err(&fixed_text(
        r#""w": 330, "h": 60"#,
        &format!(r#", "animate": [{wiggle}]"#),
    ));
    assert_eq!(codes(&report.diagnostics), codes(&fixed.diagnostics));
    let (a, b) = (&report.diagnostics[0], &fixed.diagnostics[0]);
    assert_eq!(a.code, "text_overflow");
    assert!(
        a.message.contains("while it wiggles between"),
        "{}",
        a.message
    );
    assert_eq!(a.at, None);
    assert_eq!(a.at, b.at);
    assert_eq!(a.message, b.message);
    // Drawing takes the exact width at each frame.
    let (r, _) = text_renderer(&stretched(
        &format!(r#", "box": {{"w": 330}}, "animate": [{wiggle}]"#),
        r#", "box": {"h": 60}, "overflow": "visible""#,
    ));
    let (f, _) = text_renderer(&fixed_text(
        r#""w": 330, "h": 60"#,
        &format!(r#", "overflow": "visible", "animate": [{wiggle}]"#),
    ));
    for frame in [0, 7, 19, 33] {
        let t = r
            .layout_at(frame)
            .into_iter()
            .find(|b| b.id == "t")
            .unwrap();
        let ft = f
            .layout_at(frame)
            .into_iter()
            .find(|b| b.id == "t")
            .unwrap();
        assert_eq!(t.text.unwrap().lines, ft.text.unwrap().lines, "{frame}");
    }
}

#[test]
fn text_stretched_in_a_row_follows_its_valign() {
    for (valign, expect) in [("top", 0.0), ("middle", 0.5), ("bottom", 1.0)] {
        let json = text_doc(
            30,
            "#000000",
            &[&stack(
                r#""direction": "row", "box": {"h": 120}, "align": "stretch""#,
                &[
                    rect("bar", r#""w": 10"#),
                    text_child("t", "가운데", &format!(r#", "valign": "{valign}""#)),
                ],
            )],
        );
        let b = text_boxes(&json, 0);
        let t = &b["t"];
        let text = t.text.as_ref().unwrap();
        let h = text.content[3] - text.content[1];
        // The box is the stretched one; the text sits in it by `valign`.
        assert_eq!(t.bounds[1], 0.0, "{valign}");
        assert_eq!(t.bounds[3], 120.0, "{valign}");
        assert_eq!(text.content[1], (120.0 - h) * expect, "{valign}");
    }
}

#[test]
fn content_sized_stretch_text_is_stable() {
    let long = "콘텐츠 크기의 스택에서 늘어난 긴 텍스트는 흔들리지 않습니다";
    let json = text_doc(
        30,
        "#000000",
        &[&stack(
            r#""align": "stretch", "gap": 8"#,
            &[
                text_child("t", long, r#", "overflow": "shrink""#),
                r#"{"type": "image", "id": "img", "dur": 2, "src": "pic.png", "box": {"w": 120, "h": 60}}"#.to_string(),
            ],
        )],
    );
    let (r, report) = text_renderer(&json);
    assert!(
        !report.diagnostics.iter().any(|d| d.code == "text_shrunk"),
        "{:#?}",
        report.diagnostics
    );
    let first = r.layout_at(0);
    let t = first.iter().find(|b| b.id == "t").unwrap();
    assert_eq!(t.text.as_ref().unwrap().lines, 1);
    let content = t.text.as_ref().unwrap().content;
    assert_eq!(content[2] - content[0], measured_width(long));
    for f in 1..30 {
        assert_eq!(r.layout_at(f), first, "frame {f}");
    }
}

#[test]
fn draw_matches_layout_at_in_stacks() {
    let inner = r##"{"type": "stack", "id": "inner", "dur": 2, "direction": "row", "gap": 6,
        "align": "center", "padding": 4,
        "children": [
            {"type": "ellipse", "id": "e", "dur": 2, "box": {"w": 30, "h": 30}, "fill": "#00ff00"},
            {"type": "text", "id": "label", "dur": 2, "text": "Hello", "font": "bold", "size": 20, "fill": "#ffffff"}]}"##;
    let doc_json = text_doc(
        30,
        "#000000",
        &[&format!(
            r##"{{"type": "stack", "id": "s", "dur": 2, "box": {{"x": 20, "y": 40, "w": 220}},
                "padding": 10, "gap": 12, "align": "stretch",
                "children": [
                    {{"type": "text", "id": "body", "dur": 2, "text": "스택이 너비를 주는 긴 본문 텍스트입니다",
                      "font": "regular", "size": 22, "fill": "#ffffff"}},
                    {{"type": "rect", "id": "bar", "dur": 2, "box": {{"h": 14}}, "fill": "#ff0000",
                      "animate": [{{"prop": "box.h", "from": 14, "to": 40, "dur": 1}}]}},
                    {inner},
                    {{"type": "rect", "id": "tilted", "dur": 2, "box": {{"w": 50, "h": 30}}, "fill": "#0000ff",
                      "transform": {{"rotate": 30}}}}]}}"##
        )],
    );
    let raw: Value = serde_json::from_str(&doc_json).unwrap();
    let leaves = ["body", "bar", "e", "label", "tilted"];
    for frame in [0u64, 12, 29] {
        let boxes = text_boxes(&doc_json, frame);
        for id in leaves {
            // Hide every other leaf: opacity does not change the layout.
            let mut v = raw.clone();
            hide_others(&mut v, id, &leaves);
            let img = render_text(&v.to_string(), frame);
            let b = boxes[id].bounds;
            let (x0, y0) = (b[0].floor() as i64 - 1, b[1].floor() as i64 - 1);
            let (x1, y1) = (b[2].ceil() as i64 + 1, b[3].ceil() as i64 + 1);
            let mut drawn = 0;
            for y in 0..img.height as i64 {
                for x in 0..img.width as i64 {
                    let i = ((y * img.width as i64 + x) * 4) as usize;
                    if img.rgba[i..i + 3] != [0, 0, 0] {
                        drawn += 1;
                        assert!(
                            (x0..x1).contains(&x) && (y0..y1).contains(&y),
                            "{id} at frame {frame}: pixel ({x}, {y}) outside {b:?}"
                        );
                    }
                }
            }
            assert!(drawn > 0, "{id} draws nothing at frame {frame}");
        }
    }
}

/// Sets `opacity: 0` on every node in `leaves` except `keep`.
fn hide_others(v: &mut Value, keep: &str, leaves: &[&str]) {
    if let Some(obj) = v.as_object_mut() {
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if leaves.contains(&id.as_str()) && id != keep {
            obj.insert("opacity".into(), json!(0));
        }
        for (_, child) in obj.iter_mut() {
            hide_others(child, keep, leaves);
        }
    } else if let Some(arr) = v.as_array_mut() {
        for child in arr {
            hide_others(child, keep, leaves);
        }
    }
}

#[test]
fn stack_badge_golden() {
    let json = text_doc(
        30,
        "#203040",
        &[
            r##"{"type": "stack", "id": "badge", "dur": 1, "box": {"x": 40, "y": 200},
            "direction": "row", "align": "center", "gap": 10,
            "padding": {"top": 12, "right": 20, "bottom": 12, "left": 14},
            "fill": "#ffcc00", "radius": 24, "stroke": {"color": "#ffffff", "width": 3},
            "shadow": {"dx": 0, "dy": 6, "blur": 12, "color": "#00000099"},
            "children": [
                {"type": "ellipse", "id": "dot", "dur": 1, "box": {"w": 22, "h": 22}, "fill": "#d62828"},
                {"type": "text", "id": "label", "dur": 1, "text": "라이브 LIVE", "font": "bold", "size": 28, "fill": "#1d1d1d"}]}"##,
        ],
    );
    let img = render_text(&json, 0);
    assert_golden("stack-badge", &img);
}

#[test]
fn stacks_render_the_same_with_and_without_cache() {
    let json = text_doc(
        30,
        "#000000",
        &[&stack(
            r##""align": "stretch", "fill": "#334455", "radius": 8, "padding": 6, "box": {"w": 200}"##,
            &[text_child(
                "t",
                "캐시 테스트 문장입니다 여러 줄로 나뉩니다",
                "",
            )],
        )],
    );
    let (r, _) = text_renderer(&json);
    let a = r
        .render_frame(0, &NoMedia, &mut FrameCache::new(true))
        .unwrap();
    let b = r
        .render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .unwrap();
    assert_eq!(a.rgba, b.rgba);
}

// --- checks and limits -------------------------------------------------------------

#[test]
fn stack_values_are_checked() {
    for (fields, code, path) in [
        (r#""gap": -1"#, "invalid_value", "/tracks/0/clips/0/gap"),
        (
            r#""padding": -2"#,
            "invalid_value",
            "/tracks/0/clips/0/padding",
        ),
        (
            r#""padding": {"left": -2}"#,
            "invalid_value",
            "/tracks/0/clips/0/padding/left",
        ),
        (
            r#""radius": -3"#,
            "invalid_value",
            "/tracks/0/clips/0/radius",
        ),
        (
            r#""animate": [{"prop": "gap", "from": 0, "to": -5, "dur": 1}]"#,
            "invalid_value",
            "/tracks/0/clips/0/animate/0",
        ),
    ] {
        let (ok, diags) = build(&doc(&stack(fields, &[rect("a", r#""w": 10, "h": 10"#)])));
        assert!(!ok, "{fields}");
        assert!(
            diags
                .iter()
                .any(|d| d.code == code && d.path.starts_with(path)),
            "{fields}: {diags:#?}"
        );
    }
    // `gap` belongs to stacks only.
    let json = doc(
        r##"{"type": "rect", "id": "r", "dur": 1, "box": {"w": 10, "h": 10}, "fill": "#fff",
            "animate": [{"prop": "gap", "from": 0, "to": 5, "dur": 1}]}"##,
    );
    let (ok, diags) = build(&json);
    assert!(!ok);
    assert!(
        diags.iter().any(|d| d.code == "invalid_anim_prop"),
        "{diags:#?}"
    );
}

#[test]
fn stack_paints_backdrop_and_styled_stroke() {
    let plain = stack(
        r##""box": {"x": 20, "y": 20, "w": 200, "h": 100}, "fill": "#ffffff40", "radius": 20"##,
        &[],
    );
    let styled = stack(
        r##""box": {"x": 20, "y": 20, "w": 200, "h": 100}, "fill": "#ffffff40", "radius": 20,
            "backdrop": {"blur": 6},
            "stroke": {"color": "#ff0000", "width": 4, "dash": [10, 6], "trim": {"end": 0.5}},
            "animate": [{"prop": "stroke.trim.end", "from": 0.2, "to": 0.5, "dur": 1}]"##,
        &[],
    );
    let under = r##"{"type": "rect", "id": "under", "dur": 2, "box": {"x": 0, "y": 40, "w": 270, "h": 20}, "fill": "#00ff00"}"##;
    let img = |s: &str| {
        let json = common::doc_tracks(&[under, s]);
        common::render_json(&json, 30)
    };
    let (a, b) = (img(&plain), img(&styled));
    assert_ne!(a.rgba, b.rgba);
    // The dashed stroke runs along the top edge from the top-left corner.
    let red = (20..120).any(|x| {
        let p = common::px(&b, x, 21);
        p[0] > 200 && p[1] < 80
    });
    assert!(red, "no stroke on the top edge");
}

#[test]
fn deeply_nested_stacks_lay_out_quickly() {
    // 30 nested stacks, each with a rect and the next stack: measuring a
    // stack's children again at every level would take 2^30 steps.
    let mut inner = rect("leaf", r#""w": 10, "h": 10"#);
    for i in 0..30 {
        inner = format!(
            r#"{{"type": "stack", "id": "s{i}", "dur": 2, "direction": "{}", "padding": 1, "align": "stretch",
                "children": [{}, {inner}]}}"#,
            if i % 2 == 0 { "row" } else { "column" },
            rect(&format!("r{i}"), r#""w": 5, "h": 5"#)
        );
    }
    let json = doc(&inner);
    let b = boxes(&json, 0);
    assert_eq!(at(&b, "leaf").1, [10.0, 10.0]);
    let img = common::render_json(&json, 0);
    assert_eq!(img.width, 270);
}

/// Seconds per text node to lay out 30 frames of a column stretching `n`
/// texts (the fastest of three runs).
fn per_text_cost(n: usize) -> f64 {
    let kids: Vec<String> = (0..n)
        .map(|i| text_child(&format!("t{i}"), "늘린 글자 stretched", ""))
        .collect();
    let json = text_doc(
        30,
        "#000000",
        &[&stack(r#""align": "stretch", "box": {"w": 200}"#, &kids)],
    );
    let (r, _) = text_renderer(&json);
    (0..3)
        .map(|_| {
            let start = std::time::Instant::now();
            for f in 0..30 {
                r.layout_at(f);
            }
            start.elapsed().as_secs_f64() / n as f64
        })
        .fold(f64::INFINITY, f64::min)
}

/// Timing is noisy on shared machines; the count of layouts is checked by
/// `stretched_text_at_a_steady_width_is_not_laid_out_again`. Run with
/// `--ignored` to compare times.
#[test]
#[ignore]
fn many_stretched_texts_cost_the_same_per_text() {
    // The layout memos are sized from the scene, so 2,000 stretched texts
    // are not laid out again at every frame.
    let (few, many) = (per_text_cost(500), per_text_cost(2000));
    assert!(
        many <= 2.0 * few,
        "{many:e} s per text with 2000, {few:e} with 500"
    );
}

#[test]
fn natural_sizes_come_from_boxes_text_and_stacks() {
    // A child that is not a stack, text or captions has no natural size on
    // an axis its box leaves open; that is what `stack_child_needs_size`
    // reports, so with `align: stretch` it simply takes the cross size.
    let json = doc(&stack(
        r#""box": {"w": 120}, "align": "stretch""#,
        &[rect("a", r#""h": 30"#)],
    ));
    assert_eq!(at(&boxes(&json, 0), "a").1, [120.0, 30.0]);
}

// --- wiggles the stack checks must see -----------------------------------------------

fn lint_text(json: &str) -> fastframes_doc::Report {
    let (r, _) = text_renderer(json);
    lint(&r, &LintOptions::default())
}

#[test]
fn text_size_wiggle_counts_toward_stack_overflow() {
    // 30 px text fits the row with the rect, but at its size wiggle's peak
    // it is wider.
    let json = bf_doc(
        json!({"type": "stack", "id": "s", "dur": 10, "direction": "row",
        "box": {"w": 337, "h": 60}, "children": [
            {"type": "text", "id": "t", "dur": 10, "text": "Hello wiggly world", "font": "regular",
             "size": 30, "fill": "#ffffff",
             "animate": [{"prop": "size", "wiggle": {"amp": 4, "freq": 3, "seed": 1}}]},
            bf_rect("r", 78.0, 20.0, vec![])]}),
    );
    let report = lint_text(&json);
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "stack_overflow")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert!(d.message.contains("while sizes wiggle"), "{}", d.message);
}

#[test]
fn a_wiggling_parent_is_taken_at_its_smallest() {
    // The column stretches the row to its width, which wiggles 40 px
    // narrower: the two 140 px rects do not fit then.
    let json = bf_doc(
        json!({"type": "stack", "id": "s", "dur": 10, "align": "stretch",
        "box": {"w": 300}, "animate": [bf_wiggle("box.w", 40.0, 0)],
        "children": [{"type": "stack", "id": "row", "dur": 10, "direction": "row", "children": [
            bf_rect("a", 140.0, 20.0, vec![]), bf_rect("b", 140.0, 20.0, vec![])]}]}),
    );
    let report = lint_text(&json);
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "stack_overflow")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert_eq!(d.target.as_ref().unwrap().id, "row");
    assert!(d.message.contains("20.0 px"), "{}", d.message);
    assert_eq!(d.at, None);
}

#[test]
fn wiggles_inside_a_sibling_move_the_next_child() {
    // A wiggle inside a nested stack, and a text size wiggle, push B past
    // the canvas's right edge.
    let nested = bf_doc(
        json!({"type": "stack", "id": "s", "dur": 4, "direction": "row",
        "box": {"x": 600, "y": 140, "w": 300, "h": 50}, "children": [
            {"type": "stack", "id": "A", "dur": 4, "direction": "row", "children": [
                {"type": "rect", "id": "a1", "dur": 4, "box": {"w": 180, "h": 20}, "fill": "#ff0000",
                 "animate": [{"prop": "box.w", "wiggle": {"amp": 60, "freq": 3, "seed": 1}}]}]},
            {"type": "rect", "id": "B", "dur": 4, "box": {"w": 20, "h": 20}, "fill": "#ff0000"}]}),
    );
    let text = bf_doc(
        json!({"type": "stack", "id": "s", "dur": 4, "direction": "row",
        "box": {"x": 540, "y": 140, "w": 300, "h": 50}, "children": [
            {"type": "text", "id": "A", "dur": 4, "text": "Hello world wide", "font": "regular",
             "size": 30, "fill": "#ffffff",
             "animate": [{"prop": "size", "wiggle": {"amp": 10, "freq": 3, "seed": 1}}]},
            {"type": "rect", "id": "B", "dur": 4, "box": {"w": 20, "h": 20}, "fill": "#ff0000"}]}),
    );
    for json in [nested, text] {
        let report = lint_text(&json);
        let d = report
            .diagnostics
            .iter()
            .find(|d| d.code == "off_canvas" && d.target.as_ref().unwrap().id == "B")
            .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
        assert!(
            d.message
                .contains("a wiggle in its stack can move it up to"),
            "{}",
            d.message
        );
        assert!(d.message.contains("while it runs between"), "{}", d.message);
        assert_eq!(d.at, None);
    }
}

#[test]
fn size_wiggles_reach_along_their_own_axis_only() {
    // A centered row of chips at the top edge whose widths wiggle, and a
    // column at the left edge whose first item's height wiggles: nothing
    // moves them off the canvas across the stack.
    let chips: Vec<Value> = (0..4)
        .map(|i| {
            bf_rect(
                &format!("c{i}"),
                120.0,
                48.0,
                vec![bf_wiggle("box.w", 15.0, i)],
            )
        })
        .collect();
    let header = json!({"type": "stack", "id": "s", "dur": 10, "direction": "row", "justify": "center",
        "gap": 12, "box": {"x": 0, "y": 0, "w": 800, "h": 64}, "children": chips});
    let mut items = vec![bf_rect("i0", 56.0, 56.0, vec![bf_wiggle("box.h", 30.0, 1)])];
    items.extend((1..5).map(|i| bf_rect(&format!("i{i}"), 56.0, 56.0, vec![])));
    let side = json!({"type": "stack", "id": "s", "dur": 10, "direction": "column", "justify": "center",
        "gap": 20, "box": {"x": 0, "y": 0, "w": 56, "h": 600}, "children": items});
    for clip in [header, side] {
        let json = bf_doc(clip);
        let report = lint_text(&json);
        assert!(
            !report.diagnostics.iter().any(|d| d.code == "off_canvas"),
            "{:#?}",
            report.diagnostics
        );
    }
    // Along the row, a centered chip is moved by the others' wiggles, not
    // its own again: 3 x 15 px.
    let json = bf_doc(
        json!({"type": "stack", "id": "s", "dur": 10, "direction": "row", "justify": "center",
        "gap": 12, "box": {"x": 0, "y": 0, "w": 800, "h": 64},
        "children": (0..4).map(|i| bf_rect(&format!("c{i}"), 120.0, 48.0, vec![bf_wiggle("box.w", 15.0, i)])).collect::<Vec<_>>()}),
    );
    let (r, _) = text_renderer(&json);
    let c0 = r.layout_at(0).into_iter().find(|b| b.id == "c0").unwrap();
    assert_eq!(c0.wiggle_reach, [15.0 + 45.0, 0.0]);
}

#[test]
fn a_stack_in_a_repeat_says_its_wiggle_peaks_are_not_checked() {
    let json = bf_doc(
        json!({"type": "repeat", "id": "rp", "dur": 10, "count": 2, "delay": 0.3,
        "box": {"w": 400, "h": 60}, "children": [{"type": "stack", "id": "s", "dur": 10, "direction": "row",
            "box": {"w": 300, "h": 50}, "children": [
                bf_rect("a", 100.0, 20.0, vec![bf_wiggle("box.w", 40.0, 1)]),
                bf_rect("b", 190.0, 20.0, vec![])]}]}),
    );
    let report = lint_text(&json);
    let s = report
        .skipped
        .iter()
        .find(|s| s.check == "stack_overflow")
        .unwrap_or_else(|| panic!("{:#?}", report.skipped));
    assert_eq!(s.target.as_ref().unwrap().id, "s");
    assert!(s.reason.contains("inside a repeat"), "{}", s.reason);
}

// --- brute force: wiggles against every frame ------------------------------------

/// A small deterministic generator for the brute-force cases.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// An integer in `lo..=hi`.
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
    /// A number in `lo..hi`.
    fn num(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (self.next() % 1_000_000) as f64 / 1_000_000.0 * (hi - lo)
    }
    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[(self.next() % from.len() as u64) as usize]
    }
}

const BF_DUR: f64 = 10.0;

fn bf_wiggle(prop: &str, amp: f64, seed: u64) -> Value {
    json!({"prop": prop, "wiggle": {"amp": amp, "freq": 2, "seed": seed}})
}

fn bf_rect(id: &str, w: f64, h: f64, anims: Vec<Value>) -> Value {
    json!({"type": "rect", "id": id, "dur": BF_DUR, "box": {"w": w, "h": h}, "fill": "#ff0000", "animate": anims})
}

fn bf_text(id: &str, anims: Vec<Value>) -> Value {
    json!({"type": "text", "id": id, "dur": BF_DUR, "text": "Hello wiggly world", "font": "regular",
           "size": 30, "fill": "#ffffff", "animate": anims})
}

fn bf_doc(clip: Value) -> String {
    json!({"format": "fastframes", "version": 1,
           "canvas": {"width": 800, "height": 600, "fps": 30, "background": "#000000"},
           "assets": {"fonts": {"bold": {"src": "fonts/Pretendard-Bold.otf"},
                                "regular": {"src": "fonts/Pretendard-Regular.otf"}}},
           "tracks": [{"id": "t", "clips": [clip]}]})
    .to_string()
}

/// The width of the brute-force text at size 30 without wiggles.
fn bf_text_width() -> f64 {
    let json = bf_doc(
        json!({"type": "stack", "id": "s", "dur": BF_DUR, "direction": "row",
                             "children": [bf_text("t", vec![])]}),
    );
    let (r, _) = text_renderer(&json);
    let b = r
        .layout_at(0)
        .into_iter()
        .find(|b| b.id == "s")
        .unwrap()
        .bounds;
    (b[2] - b[0]) as f64
}

/// What a case checks: that stack `stack` never overflows along its main
/// axis (`column`) past its last child `last`, or that node `last` is never
/// entirely past the canvas's right edge.
enum BfCheck {
    Overflow {
        stack: &'static str,
        column: bool,
    },
    OffCanvas,
    /// Text (every copy of it) reaching more than 2 px past any canvas edge.
    TextOut,
}

/// A brute-force case of `kind`: the document, what it checks and the node
/// it checks.
fn bf_case(kind: &str, seed: u64, text_w: f64) -> (String, BfCheck, String) {
    let mut r =
        Rng(0x9E37_79B9_7F4A_7C15 ^ (seed + 1).wrapping_mul(0x1000_0001) ^ kind.len() as u64);
    for _ in 0..4 {
        r.next();
    }
    let row = |w: f64, kids: Vec<Value>, anims: Vec<Value>| {
        json!({"type": "stack", "id": "s", "dur": BF_DUR, "direction": "row",
               "box": {"w": w.round(), "h": 60}, "children": kids, "animate": anims})
    };
    let over = |stack| BfCheck::Overflow {
        stack,
        column: false,
    };
    match kind {
        "child" => {
            let n = r.int(2, 3) as usize;
            let ws: Vec<f64> = (0..n).map(|_| r.int(60, 120) as f64).collect();
            let mut amps: Vec<f64> = (0..n)
                .map(|_| r.pick(&[0.0, 0.0, 15.0, 30.0, 40.0]))
                .collect();
            amps[0] = amps[0].max(20.0);
            let kids = (0..n)
                .map(|i| {
                    let a = if amps[i] > 0.0 {
                        vec![bf_wiggle("box.w", amps[i], seed * 10 + i as u64)]
                    } else {
                        vec![]
                    };
                    bf_rect(&format!("k{i}"), ws[i], 20.0, a)
                })
                .collect();
            let slack = r.num(-4.0, amps.iter().sum::<f64>() * 1.3);
            (
                bf_doc(row(ws.iter().sum::<f64>() + slack, kids, vec![])),
                over("s"),
                format!("k{}", n - 1),
            )
        }
        "own" => {
            let ws = [r.int(80, 140) as f64, r.int(80, 140) as f64];
            let amp = r.pick(&[20.0, 30.0, 50.0]);
            let kids = vec![
                bf_rect("k0", ws[0], 20.0, vec![]),
                bf_rect("k1", ws[1], 20.0, vec![]),
            ];
            let w = ws[0] + ws[1] + r.num(-4.0, amp * 1.3);
            (
                bf_doc(row(w, kids, vec![bf_wiggle("box.w", amp, seed)])),
                over("s"),
                "k1".into(),
            )
        }
        "gap" => {
            let n = r.int(3, 4) as usize;
            let ws: Vec<f64> = (0..n).map(|_| r.int(60, 100) as f64).collect();
            let amp = r.pick(&[10.0, 20.0, 30.0]);
            let kids = (0..n)
                .map(|i| bf_rect(&format!("k{i}"), ws[i], 20.0, vec![]))
                .collect();
            let gaps = 5.0 * (n - 1) as f64;
            let w = ws.iter().sum::<f64>() + gaps + r.num(-4.0, amp * (n - 1) as f64 * 1.3);
            let mut st = row(w, kids, vec![bf_wiggle("gap", amp, seed)]);
            st["gap"] = json!(5);
            (bf_doc(st), over("s"), format!("k{}", n - 1))
        }
        "tween" => {
            let ws = [r.int(60, 100) as f64, r.int(60, 100) as f64];
            let amp = r.pick(&[15.0, 30.0]);
            let to = r.int(120, 180) as f64;
            let a = vec![
                json!({"prop": "box.w", "from": ws[0], "to": to, "dur": 6}),
                bf_wiggle("box.w", amp, seed),
            ];
            let kids = vec![
                bf_rect("k0", ws[0], 20.0, a),
                bf_rect("k1", ws[1], 20.0, vec![]),
            ];
            (
                bf_doc(row(to + ws[1] + r.num(-4.0, amp * 1.3), kids, vec![])),
                over("s"),
                "k1".into(),
            )
        }
        "column" => {
            let hs: Vec<f64> = (0..3).map(|_| r.int(40, 80) as f64).collect();
            let amp = r.pick(&[10.0, 25.0]);
            let kids: Vec<Value> = (0..3)
                .map(|i| {
                    let a = if i == 1 {
                        vec![bf_wiggle("box.h", amp, seed + i as u64)]
                    } else {
                        vec![]
                    };
                    bf_rect(&format!("k{i}"), 50.0, hs[i], a)
                })
                .collect();
            let h = hs.iter().sum::<f64>() + r.num(-4.0, amp * 1.3);
            let st = json!({"type": "stack", "id": "s", "dur": BF_DUR, "direction": "column",
                            "box": {"w": 60, "h": h.round()}, "children": kids});
            (
                bf_doc(st),
                BfCheck::Overflow {
                    stack: "s",
                    column: true,
                },
                "k2".into(),
            )
        }
        "nested" => {
            let (a, b) = (r.int(80, 120) as f64, r.int(60, 100) as f64);
            let amp = r.pick(&[20.0, 40.0]);
            let inner = json!({"type": "stack", "id": "row", "dur": BF_DUR, "direction": "row",
                "children": [bf_rect("a", a, 20.0, vec![bf_wiggle("box.w", amp, seed)]), bf_rect("k", b, 20.0, vec![])]});
            let st = json!({"type": "stack", "id": "s", "dur": BF_DUR, "align": "stretch",
                "box": {"w": (a + b + r.num(-4.0, amp * 1.3)).round()}, "children": [inner]});
            (bf_doc(st), over("row"), "k".into())
        }
        "parent" => {
            let (a, b) = (r.int(60, 140) as f64, r.int(60, 140) as f64);
            let amp = r.pick(&[20.0, 40.0]);
            let inner = json!({"type": "stack", "id": "row", "dur": BF_DUR, "direction": "row",
                "children": [bf_rect("a", a, 20.0, vec![]), bf_rect("k", b, 20.0, vec![])]});
            let st = json!({"type": "stack", "id": "s", "dur": BF_DUR, "align": "stretch",
                "box": {"w": (a + b + r.num(-4.0, amp * 1.3)).round()}, "padding": 4,
                "animate": [bf_wiggle("box.w", amp, seed)], "children": [inner]});
            // The padding takes 8 px of the column's width.
            let mut st = st;
            st["box"]["w"] = json!(st["box"]["w"].as_f64().unwrap() + 8.0);
            (bf_doc(st), over("row"), "k".into())
        }
        "textsize" => {
            let amp = r.pick(&[2.0, 4.0, 6.0]);
            let rw = r.int(40, 80) as f64;
            let grow = text_w * amp / 30.0;
            let kids = vec![
                bf_text("t", vec![bf_wiggle("size", amp, seed)]),
                bf_rect("k", rw, 20.0, vec![]),
            ];
            (
                bf_doc(row(text_w + rw + r.num(-3.0, grow * 1.3), kids, vec![])),
                over("s"),
                "k".into(),
            )
        }
        "sib_nested" => {
            let a = r.int(150, 180) as f64;
            let amp = r.pick(&[20.0, 40.0, 60.0]);
            let x = 800.0 - a - 20.0 - r.num(0.0, amp * 1.3);
            let inner = json!({"type": "stack", "id": "A", "dur": BF_DUR, "direction": "row",
                "children": [bf_rect("a1", a, 20.0, vec![bf_wiggle("box.w", amp, seed)])]});
            let st = json!({"type": "stack", "id": "s", "dur": BF_DUR, "direction": "row",
                "box": {"x": x.round(), "y": 140, "w": 400, "h": 50}, "children": [inner, bf_rect("k", 20.0, 20.0, vec![])]});
            (bf_doc(st), BfCheck::OffCanvas, "k".into())
        }
        "sib_text" => {
            let amp = r.pick(&[4.0, 8.0, 10.0]);
            let grow = text_w * amp / 30.0;
            let x = 800.0 - text_w - 20.0 - r.num(0.0, grow * 1.3);
            let st = json!({"type": "stack", "id": "s", "dur": BF_DUR, "direction": "row",
                "box": {"x": x.round(), "y": 140, "w": 600, "h": 60},
                "children": [bf_text("t", vec![bf_wiggle("size", amp, seed)]), bf_rect("k", 20.0, 20.0, vec![])]});
            (bf_doc(st), BfCheck::OffCanvas, "k".into())
        }
        "box_xw" => {
            // Right-aligned text whose `box.x` and `box.w` both wiggle.
            let amp = r.pick(&[10.0, 15.0]);
            let w = 286.0;
            let x = 800.0 - w - r.num(0.0, amp * 2.6);
            let t = json!({"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                "size": 24, "fill": "#ffffff", "box": {"x": x.round(), "y": 100, "w": w}, "align": "right",
                "animate": [bf_wiggle("box.x", amp, seed), bf_wiggle("box.w", amp, seed)]});
            (bf_doc(t), BfCheck::TextOut, "txt".into())
        }
        "turned" => {
            // Text turned a quarter, whose `box.w` wiggles toward the bottom.
            let amp = r.pick(&[40.0, 80.0]);
            let y = 520.0 + r.num(-20.0, 20.0);
            let t = json!({"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                "size": 24, "fill": "#ffffff", "box": {"x": 150, "y": y.round(), "w": 100, "h": 30},
                "align": "right", "overflow": "visible", "transform": {"rotate": 90},
                "animate": [bf_wiggle("box.w", amp, seed)]});
            (bf_doc(t), BfCheck::TextOut, "txt".into())
        }
        "group_turn" => {
            // A small group turning or scaling a child far outside its box.
            let anim = if r.pick(&[1.0, 0.0]) > 0.5 {
                bf_wiggle("transform.rotate", r.pick(&[10.0, 20.0]), seed)
            } else {
                bf_wiggle("transform.scale", r.pick(&[0.1, 0.3]), seed)
            };
            let x = (650.0 + r.num(0.0, 60.0)).round();
            let g = json!({"id": "g", "type": "group", "dur": BF_DUR,
                "box": {"x": 20, "y": 300, "w": 10, "h": 10}, "animate": [anim],
                "children": [{"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                    "size": 24, "fill": "#ffffff", "box": {"x": x, "y": -110}}]});
            (bf_doc(g), BfCheck::TextOut, "txt".into())
        }
        "motion" => {
            // Text on a vertical path whose progress wiggles.
            let amp = r.pick(&[0.1, 0.2, 0.3]);
            let t = json!({"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                "size": 24, "fill": "#ffffff", "box": {},
                "motion": {"path": "M200 150 L 200 -200", "progress": 0.3 + r.num(0.0, 0.1)},
                "animate": [bf_wiggle("motion.progress", amp, seed)]});
            (bf_doc(t), BfCheck::TextOut, "txt".into())
        }
        "repeat" => {
            // Eight copies whose `offset.x` wiggles.
            let amp = r.pick(&[5.0, 10.0, 20.0]);
            let step = (95.0 + r.num(0.0, 10.0)).round();
            let rp = json!({"id": "rp", "type": "repeat", "dur": BF_DUR, "count": 8, "offset": {"x": step},
                "box": {"x": 0, "y": 0, "w": 800, "h": 600}, "animate": [bf_wiggle("offset.x", amp, seed)],
                "children": [{"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                    "size": 24, "fill": "#ffffff", "box": {"x": 10, "y": 100}}]});
            (bf_doc(rp), BfCheck::TextOut, "txt".into())
        }
        "prod_turn" | "prod_scale" => {
            // A wiggling turn or scale of a small group above a child whose
            // own position wiggles: the two multiply.
            let group = if kind == "prod_turn" {
                bf_wiggle("transform.rotate", r.pick(&[20.0, 40.0]), seed)
            } else {
                bf_wiggle("transform.scale", r.pick(&[0.5, 1.0]), seed)
            };
            let child = bf_wiggle(
                r.pick(&["transform.translate.x", "box.x"]),
                r.pick(&[100.0, 200.0]),
                seed + 7,
            );
            let (x, y) = (r.num(500.0, 700.0).round(), r.num(400.0, 560.0).round());
            let g = json!({"id": "g", "type": "group", "dur": BF_DUR, "box": {"x": x, "y": y, "w": 10, "h": 10},
                "animate": [group],
                "children": [{"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                    "size": 24, "fill": "#ffffff", "box": {"x": -25, "y": -8}, "animate": [child]}]});
            (bf_doc(g), BfCheck::TextOut, "txt".into())
        }
        "prod_origin" => {
            // A group whose `box.w` wiggle moves its centred origin, and
            // which turns about it, with a child near its far end.
            let g = json!({"id": "g", "type": "group", "dur": BF_DUR,
                "box": {"x": r.num(300.0, 500.0).round(), "y": r.num(450.0, 560.0).round(), "w": 200, "h": 20},
                "animate": [bf_wiggle("transform.rotate", r.pick(&[20.0, 40.0]), seed),
                            bf_wiggle("box.w", r.pick(&[200.0, 400.0]), seed + 7)],
                "children": [{"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                    "size": 24, "fill": "#ffffff", "box": {"x": 70, "y": 0}}]});
            (bf_doc(g), BfCheck::TextOut, "txt".into())
        }
        "wrap" => {
            // A wrapping row near the bottom right: three rects, one with a
            // size wiggle, then the text, which a break can move.
            let w = r.num(160.0, 260.0).round();
            let prop = r.pick(&["box.w", "box.h"]);
            let amp = r.pick(&[10.0, 30.0, 60.0]);
            let k = (r.num(0.0, 2.99)).floor() as usize;
            let kids: Vec<Value> = (0..3)
                .map(|i| {
                    let anim = if i == k {
                        json!([bf_wiggle(prop, amp, seed)])
                    } else {
                        json!([])
                    };
                    json!({"id": format!("k{i}"), "type": "rect", "dur": BF_DUR, "fill": "#f00",
                           "box": {"w": r.num(30.0, 90.0).round(), "h": r.num(20.0, 50.0).round()},
                           "animate": anim})
                })
                .chain([
                    json!({"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello",
                               "font": "bold", "size": 24, "fill": "#ffffff"}),
                ])
                .collect();
            let s = json!({"id": "s", "type": "stack", "dur": BF_DUR, "direction": "row", "wrap": true,
                "gap": 4, "box": {"x": (800.0 - w - r.num(0.0, 30.0)).round(),
                                  "y": (600.0 - r.num(60.0, 140.0)).round(), "w": w},
                "children": kids});
            (bf_doc(s), BfCheck::TextOut, "txt".into())
        }
        "appear" => {
            // A row child shown for a moment pushes the text after it out.
            let at = (r.num(1.0, 8.5) * 30.0).round() / 30.0 + 1.0 / 60.0;
            let s = json!({"id": "s", "type": "stack", "dur": BF_DUR, "direction": "row",
                "box": {"x": (500.0 + r.num(0.0, 100.0)).round(), "y": 100}, "gap": 4,
                "children": [
                    {"id": "a", "type": "rect", "dur": r.pick(&[0.5, 1.0]), "at": at,
                     "box": {"w": 200, "h": 40}, "fill": "#f00"},
                    {"id": "txt", "type": "text", "dur": BF_DUR, "text": "Hello", "font": "bold",
                     "size": 24, "fill": "#ffffff"}]});
            (bf_doc(s), BfCheck::TextOut, "txt".into())
        }
        _ => unreachable!(),
    }
}

/// Runs `seeds` generated documents of each of `kinds`, laid out at every
/// `step`-th frame of 10 s, and returns how many really go past (a stack
/// overflows or a node leaves the canvas), how many of those no diagnostic
/// covers (false negatives) and how many are flagged without going past
/// (false positives).
fn bf_run(kinds: &[&str], seeds: u64, step: usize) -> (usize, usize, usize) {
    let text_w = bf_text_width();
    let (mut fneg, mut fpos, mut real_cases) = (0, 0, 0);
    for &kind in kinds {
        let (mut kneg, mut kpos, mut kreal) = (0, 0, 0);
        for seed in 0..seeds {
            let (json, check, last) = bf_case(kind, seed, text_w);
            let (r, _) = text_renderer(&json);
            let mut worst = f32::MIN;
            for f in (0..(BF_DUR as u64 * 30)).step_by(step) {
                let all = r.layout_at(f);
                if matches!(check, BfCheck::TextOut) {
                    // Every copy: ids of repeat copies end in `#i`.
                    for b in all
                        .iter()
                        .filter(|b| b.id.split('#').next() == Some(&last[..]))
                    {
                        let [x0, y0, x1, y1] = b.bounds;
                        worst = worst.max((-x0).max(-y0).max(x1 - 800.0).max(y1 - 600.0));
                    }
                    continue;
                }
                let boxes: BTreeMap<String, NodeBox> =
                    all.into_iter().map(|b| (b.id.clone(), b)).collect();
                let Some(k) = boxes.get(&last) else { continue };
                worst = worst.max(match &check {
                    BfCheck::Overflow { stack, column } => {
                        let a = usize::from(*column) + 2;
                        k.bounds[a] - boxes[*stack].bounds[a]
                    }
                    BfCheck::OffCanvas => k.bounds[0] - 800.0,
                    BfCheck::TextOut => unreachable!(),
                });
            }
            let report = lint(&r, &LintOptions::default());
            let flagged = report.diagnostics.iter().any(|d| {
                let id = d.target.as_ref().map(|t| t.id.as_str());
                match &check {
                    BfCheck::Overflow { stack, .. } => {
                        d.code == "stack_overflow" && id == Some(*stack)
                    }
                    BfCheck::OffCanvas | BfCheck::TextOut => {
                        d.code == "off_canvas" && id == Some(last.as_str())
                    }
                }
            });
            let real = match check {
                BfCheck::Overflow { .. } => worst > 0.01,
                BfCheck::OffCanvas => worst >= 0.0,
                BfCheck::TextOut => worst > 2.0,
            };
            if real {
                kreal += 1;
            }
            if real && !flagged {
                kneg += 1;
                println!("false negative: {kind} seed {seed}: {worst:.2} px\n{json}");
            }
            if flagged && !real {
                kpos += 1;
            }
        }
        println!(
            "{kind}: {kreal} of {seeds} really go past, {kneg} missed, {kpos} flagged without"
        );
        fneg += kneg;
        fpos += kpos;
        real_cases += kreal;
    }
    println!("{real_cases} real, {fneg} false negatives, {fpos} false positives");
    (real_cases, fneg, fpos)
}

/// For each kind of wiggle a check has to cover, ten generated documents
/// laid out at every frame of 10 s: every case where a stack really
/// overflows (or a node really leaves the canvas) must be covered by a
/// diagnostic. Prints the false negatives (must be 0) and the false
/// positives. Slow: run with `--release -- --ignored`.
#[test]
#[ignore]
fn wiggle_checks_cover_every_frame() {
    let kinds = [
        "child",
        "own",
        "gap",
        "tween",
        "column",
        "nested",
        "parent",
        "textsize",
        "sib_nested",
        "sib_text",
        "box_xw",
        "turned",
        "group_turn",
        "motion",
        "repeat",
        "appear",
        "wrap",
        "prod_turn",
        "prod_scale",
        "prod_origin",
    ];
    let (_, fneg, _) = bf_run(&kinds, 10, 1);
    assert_eq!(fneg, 0);
}

/// The shapes the brute-force check once missed, a few of each, at every
/// frame: position plus size wiggles, size wiggles of turned text, a
/// turning or scaling group around a far child, `motion.progress`,
/// repeat offsets, a stack child shown only between sampled frames, and a
/// wiggled turn or scale above a wiggled position or size.
#[test]
fn wiggle_reach_covers_turns_paths_copies_and_brief_children() {
    let kinds = [
        "box_xw",
        "turned",
        "group_turn",
        "motion",
        "repeat",
        "appear",
        "prod_turn",
        "prod_scale",
        "prod_origin",
    ];
    let (real, fneg, _) = bf_run(&kinds, 3, 1);
    assert!(
        real >= 6,
        "the shapes should really leave the canvas: {real}"
    );
    assert_eq!(fneg, 0);
}

// --- Wrapping stacks and wiggles ------------------------------------------------

/// A `w` x `h` document with the test fonts and `clip` on one track.
fn wrap_doc(w: u32, h: u32, clip: Value) -> String {
    json!({"format": "fastframes", "version": 1,
           "canvas": {"width": w, "height": h, "fps": 30, "background": "#000000"},
           "assets": {"fonts": {"bold": {"src": "fonts/Pretendard-Bold.otf"}}},
           "tracks": [{"id": "t", "clips": [clip]}]})
    .to_string()
}

fn off_canvas_ids(json: &str) -> Vec<String> {
    let (r, _) = text_renderer(json);
    lint(&r, &LintOptions::default())
        .diagnostics
        .iter()
        .filter(|d| d.code == "off_canvas")
        .map(|d| d.target.as_ref().unwrap().id.clone())
        .collect()
}

/// A 900 px wrapping row of eight chips, the one at `wiggly` with `anim`.
fn chips(texts: bool, wiggly: usize, anim: Value) -> Value {
    let words = [
        "design", "motion", "type", "colour", "layout", "sound", "story", "edit",
    ];
    let children: Vec<Value> = words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let animate = if i == wiggly {
                json!([anim])
            } else {
                json!([])
            };
            if texts {
                json!({"id": format!("c{i}"), "type": "text", "dur": 5, "text": w, "font": "bold",
                       "size": 44, "fill": "#ffffff", "animate": animate})
            } else {
                json!({"id": format!("r{i}"), "type": "rect", "dur": 5, "fill": "#335577",
                       "box": {"w": 200, "h": 80}, "animate": animate})
            }
        })
        .collect();
    json!({"id": "chips", "type": "stack", "dur": 5, "direction": "row", "wrap": true, "gap": 16,
           "box": {"x": 90, "y": 600, "w": 900}, "children": children})
}

#[test]
fn small_wiggles_in_a_wrapping_row_that_cannot_break_elsewhere_are_fine() {
    let pulse = json!({"prop": "size", "wiggle": {"amp": 2, "freq": 2, "seed": 1}});
    let ids = off_canvas_ids(&wrap_doc(1080, 1920, chips(true, 3, pulse)));
    assert!(ids.is_empty(), "{ids:?}");
    let width = json!({"prop": "box.w", "wiggle": {"amp": 6, "freq": 2, "seed": 1}});
    let ids = off_canvas_ids(&wrap_doc(1080, 1920, chips(false, 1, width)));
    assert!(ids.is_empty(), "{ids:?}");
    // Size pulses and a gap wiggle in a wrapping row, in a gently rocking
    // full-canvas group.
    let words = [
        "alpha alpha",
        "beta beta",
        "gamma gamma",
        "delta delta",
        "epsilon epsilon",
        "zeta zeta",
        "eta eta",
        "theta theta",
    ];
    let kids: Vec<Value> = words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let animate = if i % 3 == 0 {
                json!([{"prop": "size", "wiggle": {"amp": 2, "freq": 2, "seed": i}}])
            } else {
                json!([])
            };
            json!({"id": format!("t{i}"), "type": "text", "dur": 2, "text": w, "font": "bold",
                   "size": 48, "fill": "#ffffff", "animate": animate})
        })
        .collect();
    let scene = json!({"id": "s0", "type": "group", "dur": 2, "box": {"x": 0, "y": 0, "w": 1080, "h": 1920},
        "animate": [{"prop": "transform.rotate", "wiggle": {"amp": 1, "freq": 2, "seed": 0}}],
        "children": [{"id": "st", "type": "stack", "dur": 2, "direction": "row", "gap": 16, "wrap": true,
            "box": {"x": 90, "y": 300, "w": 900}, "children": kids,
            "animate": [{"prop": "gap", "wiggle": {"amp": 3, "freq": 2, "seed": 0}}]}]});
    let ids = off_canvas_ids(&wrap_doc(1080, 1920, scene));
    assert!(ids.is_empty(), "{ids:?}");
}

#[test]
fn a_wiggle_that_moves_a_child_to_another_line_is_still_caught() {
    // A taller first line pushes the second line down past the bottom.
    let d = json!({"id": "s", "type": "stack", "dur": 10, "direction": "row", "wrap": true,
        "box": {"x": 20, "y": 180, "w": 200}, "gap": 4, "children": [
            {"id": "a", "type": "rect", "dur": 10, "box": {"w": 150, "h": 40}, "fill": "#f00",
             "animate": [{"prop": "box.h", "wiggle": {"amp": 80, "freq": 3, "seed": 1}}]},
            {"id": "txt", "type": "text", "dur": 10, "text": "Hello", "font": "bold", "size": 24,
             "fill": "#ffffff"}]});
    assert!(off_canvas_ids(&wrap_doc(400, 300, d)).contains(&"txt".to_string()));
    // A wider first child pushes the text onto a second line, below.
    let e = json!({"id": "s", "type": "stack", "dur": 10, "direction": "row", "wrap": true,
        "box": {"x": 20, "y": 255, "w": 200}, "gap": 4, "children": [
            {"id": "a", "type": "rect", "dur": 10, "box": {"w": 120, "h": 40}, "fill": "#f00",
             "animate": [{"prop": "box.w", "wiggle": {"amp": 40, "freq": 3, "seed": 1}}]},
            {"id": "txt", "type": "text", "dur": 10, "text": "Hello", "font": "bold", "size": 24,
             "fill": "#ffffff"}]});
    assert!(off_canvas_ids(&wrap_doc(400, 300, e)).contains(&"txt".to_string()));
}
