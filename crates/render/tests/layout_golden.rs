//! Exact layout goldens: the per-frame node boxes of three text-heavy scenes,
//! serialized to JSON and compared byte for byte with committed files.
//!
//! Layout does not use the platform's math library (transcendental functions
//! go through `libm`, everything else is plain IEEE arithmetic), so the
//! numbers must be identical on every platform: the files were generated on
//! macOS arm64 and CI compares them on Linux x86-64 and macOS.
//! `FF_UPDATE_GOLDEN=1` rewrites the files.

mod common;

use std::path::PathBuf;

use common::{text_doc, text_renderer};
use fastframes_render::{NodeBox, TextBox};
use serde_json::{json, Value};

/// An `f32` as a JSON number. `f64::from` is exact and serde_json writes the
/// shortest decimal that reads back as the same `f64`, so the text is exact.
fn num(v: f32) -> Value {
    json!(f64::from(v))
}

fn rect(r: [f32; 4]) -> Value {
    Value::Array(r.iter().map(|v| num(*v)).collect())
}

fn text_json(t: &TextBox) -> Value {
    json!({
        "lines": t.lines,
        "size": num(t.size),
        "rendered_size": num(t.rendered_size),
        "content": rect(t.content),
        "plate": t.plate.map(rect),
        "overflow": t.overflow,
    })
}

fn boxes_json(boxes: &[NodeBox]) -> Value {
    Value::Array(
        boxes
            .iter()
            .map(|b| {
                json!({
                    "id": b.id,
                    "kind": b.kind,
                    "track": b.track,
                    "visible": b.visible,
                    "opacity": num(b.opacity),
                    "bounds": rect(b.bounds),
                    "text": b.text.as_ref().map(text_json),
                })
            })
            .collect(),
    )
}

fn assert_layout_golden(name: &str, json_doc: &str, frames: &[u64]) {
    let (renderer, _) = text_renderer(json_doc);
    let mut out = serde_json::Map::new();
    for &f in frames {
        out.insert(f.to_string(), boxes_json(&renderer.layout_at(f)));
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(out)).unwrap();
    text.push('\n');
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("layout-{name}.json"));
    if std::env::var("FF_UPDATE_GOLDEN").is_ok_and(|v| v == "1") {
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "read {} ({e}); create it with FF_UPDATE_GOLDEN=1",
            path.display()
        )
    });
    if text != want {
        let line = text
            .lines()
            .zip(want.lines())
            .position(|(a, b)| a != b)
            .map_or(0, |i| i + 1);
        panic!(
            "layout golden {name} differs at line {line}:\n  got:  {}\n  want: {}",
            text.lines().nth(line.saturating_sub(1)).unwrap_or(""),
            want.lines().nth(line.saturating_sub(1)).unwrap_or("")
        );
    }
}

/// Mixed Korean and Latin paragraphs: word and char breaking, alignment,
/// line height, letter spacing, a shrinking title and line plates.
#[test]
fn layout_golden_paragraphs() {
    let json_doc = text_doc(
        30,
        "#101418",
        &[
            r##"{"type": "text", "id": "title", "dur": 2, "text": "여름 신상품 특가 SUMMER SALE 2026",
                "font": "bold", "size": 40, "overflow": "shrink", "min_size": 18,
                "align": "center", "box": {"x": 15, "y": 20, "w": 240, "h": 100},
                "background": {"fill": "#ffd23f", "padding": 6, "radius": 4, "mode": "line"}}"##,
            r##"{"type": "text", "id": "body", "dur": 2,
                "text": "오늘 밤 한강에서 만나요. Bring a friend, a blanket and 따뜻한 커피!\n두 번째 문단은 오른쪽 정렬입니다.",
                "font": "regular", "size": 17, "line_height": 1.45, "letter_spacing": 0.5,
                "align": "right", "box": {"x": 20, "y": 140, "w": 230}}"##,
            r##"{"type": "text", "id": "chars", "dur": 2,
                "text": "가나다라마바사아자차카타파하ABCDEFGHIJ0123456789",
                "font": "bold", "size": 22, "break": "char", "valign": "bottom",
                "box": {"x": 20, "y": 290, "w": 120, "h": 175}}"##,
        ],
    );
    assert_layout_golden("paragraphs", &json_doc, &[0, 30]);
}

/// Word-timed captions with an active-word scale, sampled on several cues.
#[test]
fn layout_golden_captions() {
    let json_doc = text_doc(
        30,
        "#000000",
        &[r##"{"type": "captions", "id": "cap", "dur": 6,
                "font": "bold", "size": 24, "align": "center", "valign": "bottom",
                "box": {"x": 20, "y": 300, "w": 230, "h": 120},
                "background": {"fill": "#101418", "padding": 8, "radius": 6, "mode": "block"},
                "active": {"fill": "#ffd23f", "scale": 1.15},
                "cues": [
                  {"text": "오늘 밤 한강으로 산책 가요", "start": 0, "end": 2,
                   "words": [{"text": "오늘", "start": 0, "end": 0.4},
                             {"text": "밤", "start": 0.4, "end": 0.8},
                             {"text": "한강으로", "start": 0.8, "end": 1.3},
                             {"text": "산책", "start": 1.3, "end": 1.6},
                             {"text": "가요", "start": 1.6, "end": 2}]},
                  {"text": "Captions wrap when a cue is longer than its box", "start": 2.2, "end": 4.5},
                  {"text": "끝까지 보고 구독도 눌러 주세요", "start": 4.6, "end": 6,
                   "words": [{"text": "끝까지", "start": 4.6, "end": 5},
                             {"text": "보고", "start": 5, "end": 5.2},
                             {"text": "구독도", "start": 5.2, "end": 5.5},
                             {"text": "눌러", "start": 5.5, "end": 5.7},
                             {"text": "주세요", "start": 5.7, "end": 6}]}
                ]}"##],
    );
    assert_layout_golden("captions", &json_doc, &[0, 25, 45, 70, 140, 160, 175]);
}

/// A staggered title inside a scaled, rotated group, sampled while the
/// characters arrive and after they settle.
#[test]
fn layout_golden_stagger_in_group() {
    let json_doc = text_doc(
        30,
        "#1e293b",
        &[r##"{"type": "group", "id": "g", "dur": 3,
                "transform": {"scale": 0.9, "rotate": -4, "translate": {"x": 6, "y": -10}},
                "children": [
                  {"type": "text", "id": "kicker", "dur": 3, "text": "서울 산책 · EP.12",
                   "font": "bold", "size": 16, "fill": "#101418",
                   "box": {"x": 24, "y": 120, "w": 220},
                   "background": {"fill": "#ffd23f", "padding": 5, "radius": 3, "mode": "line"}},
                  {"type": "text", "id": "title", "at": 0.2, "dur": 2.8,
                   "text": "한강에서 보내는 여름 밤", "font": "bold", "size": 34,
                   "box": {"x": 24, "y": 160, "w": 200},
                   "background": {"fill": "#101418", "padding": 8, "radius": 6, "mode": "line"},
                   "stagger": {"unit": "char", "each": 0.05,
                     "animate": [
                       {"prop": "opacity", "from": 0, "to": 1, "dur": 0.3},
                       {"prop": "transform.translate.y", "from": 20, "to": 0, "dur": 0.4, "ease": "out-cubic"},
                       {"prop": "transform.scale", "from": 0.5, "to": 1, "dur": 0.4, "ease": "spring"}
                     ]}}
                ]}"##],
    );
    assert_layout_golden("stagger", &json_doc, &[0, 9, 15, 60]);
}

/// Three levels of stacks: a card column holding a header row (with a
/// content-sized pill stack inside), stretched body text and a wrapping
/// row of chips whose gap animates.
#[test]
fn layout_golden_stack() {
    let json_doc = text_doc(
        30,
        "#101010",
        &[
            r##"{"type": "stack", "id": "card", "dur": 2, "box": {"x": 15, "y": 40, "w": 240},
            "padding": 12, "gap": 10, "align": "stretch", "fill": "#ffffff", "radius": 16,
            "children": [
              {"type": "stack", "id": "header", "dur": 2, "direction": "row", "gap": 8,
               "align": "center", "justify": "space-between",
               "children": [
                 {"type": "text", "id": "title", "dur": 2, "text": "오늘의 소식", "font": "bold", "size": 22, "fill": "#111111"},
                 {"type": "stack", "id": "pill", "dur": 2, "padding": {"top": 4, "bottom": 4, "left": 10, "right": 10},
                  "fill": "#d62828", "radius": 12,
                  "children": [{"type": "text", "id": "pill_text", "dur": 2, "text": "NEW", "font": "bold", "size": 14, "fill": "#ffffff"}]}]},
              {"type": "text", "id": "body", "dur": 2, "text": "스택은 매 프레임 자식의 크기를 다시 재고 배치합니다. 긴 본문은 카드의 안쪽 너비에서 줄바꿈됩니다.",
               "font": "regular", "size": 16, "fill": "#333333"},
              {"type": "stack", "id": "chips", "dur": 2, "direction": "row", "box": {"h": 70}, "wrap": true, "gap": 6,
               "animate": [{"prop": "gap", "from": 6, "to": 16, "dur": 1}],
               "children": [
                 {"type": "rect", "id": "c0", "dur": 2, "box": {"w": 60, "h": 24}, "fill": "#2a9d8f", "radius": 12},
                 {"type": "rect", "id": "c1", "dur": 2, "box": {"w": 80, "h": 24}, "fill": "#e9c46a", "radius": 12},
                 {"type": "rect", "id": "c2", "dur": 2, "box": {"w": 50, "h": 24}, "fill": "#f4a261", "radius": 12,
                  "animate": [{"prop": "box.w", "from": 50, "to": 90, "dur": 1}]},
                 {"type": "rect", "id": "c3", "dur": 2, "box": {"w": 70, "h": 24}, "fill": "#e76f51", "radius": 12}]}]}"##,
        ],
    );
    assert_layout_golden("stack", &json_doc, &[0, 15, 30]);
}
