//! Auto layout: `stack` nodes and content-sized text.

mod common;

use std::collections::BTreeMap;

use common::{
    assert_golden, doc, font_bytes, layout_json, render_text, renderer, text_doc, text_renderer,
    MemLoader, NoMedia,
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
