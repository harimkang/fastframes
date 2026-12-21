mod common;

use common::{
    assert_golden, px, render_text, scene, test_fonts, text_doc, text_renderer, text_renderer_err,
    MemLoader, NoMedia,
};
use fastframes_doc::{apply_edits, build_scene, BindInputs, Diagnostic, Report, Severity};
use fastframes_render::{FrameCache, Image, Renderer};
use serde_json::{json, Value};

fn find<'a>(report: &'a Report, code: &str) -> &'a Diagnostic {
    report
        .diagnostics
        .iter()
        .find(|d| d.code == code)
        .unwrap_or_else(|| panic!("no {code} in {:#?}", report.diagnostics))
}

/// Sum of the color channels over `x0..x1` x `y0..y1`.
fn brightness(img: &Image, x0: u32, x1: u32, y0: u32, y1: u32) -> u64 {
    let mut sum = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = px(img, x, y);
            sum += p[0] as u64 + p[1] as u64 + p[2] as u64;
        }
    }
    sum
}

fn count(img: &Image, pred: impl Fn([u8; 4]) -> bool) -> usize {
    img.rgba
        .chunks_exact(4)
        .filter(|p| pred([p[0], p[1], p[2], p[3]]))
        .count()
}

fn all_black(img: &Image) -> bool {
    img.rgba.chunks_exact(4).all(|p| p == [0, 0, 0, 255])
}

// --- Goldens -----------------------------------------------------------------

#[test]
fn golden_text_korean_title() {
    let json = text_doc(
        30,
        "#1e293b",
        &[
            r##"{"type": "text", "id": "title", "dur": 1, "text": "신제품 출시", "font": "bold",
             "size": 44, "align": "center", "box": {"x": 0, "y": 210, "w": 270}}"##,
        ],
    );
    assert_golden("text-korean-title", &render_text(&json, 0));
}

fn plate_doc(mode: &str, fill: &str, padding: f32, radius: f32) -> String {
    let clip = format!(
        r##"{{"type": "text", "id": "t", "dur": 1, "text": "오늘의 추천\n여름 신상품 특가",
             "font": "bold", "size": 26, "align": "center", "box": {{"x": 15, "y": 190, "w": 240}},
             "background": {{"fill": "{fill}", "padding": {padding}, "radius": {radius}, "mode": "{mode}"}}}}"##
    );
    text_doc(30, "#e2e8f0", &[&clip])
}

#[test]
fn golden_text_plate_line() {
    let img = render_text(&plate_doc("line", "#0f172acc", 8.0, 8.0), 0);
    assert_golden("text-plate-line", &img);
}

#[test]
fn golden_text_plate_block() {
    let img = render_text(&plate_doc("block", "#2563eb", 12.0, 12.0), 0);
    assert_golden("text-plate-block", &img);
}

#[test]
fn golden_text_stroke_shadow() {
    let json = text_doc(
        30,
        "#38bdf8",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "자막 강조", "font": "bold",
             "size": 52, "fill": "#ffe066", "align": "center", "box": {"x": 0, "y": 200, "w": 270},
             "stroke": {"color": "#000000", "width": 6},
             "shadow": {"dx": 4, "dy": 6, "blur": 8, "color": "#00000099"}}"##,
        ],
    );
    assert_golden("text-stroke-shadow", &render_text(&json, 0));
}

// --- Diagnostics -------------------------------------------------------------

#[test]
fn text_without_box_width_is_as_wide_as_its_widest_line() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "안녕\n반갑습니다", "font": "bold",
             "size": 30, "align": "center", "box": {"x": 10, "y": 20}}"##,
        ],
    );
    let (r, report) = text_renderer(&json);
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    let b = r.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    let t = b.text.unwrap();
    assert_eq!(t.lines, 2);
    // The block starts at the box and the widest line spans it; the
    // narrower line is centered inside it.
    assert_eq!(t.content[0], 10.0);
    let widest = t.content[2] - t.content[0];
    assert!(widest > 100.0, "{t:?}");
    let img = render_text(&json, 0);
    assert!(brightness(&img, 10, (10.0 + widest) as u32, 20, 90) > 0);
}

#[test]
fn captions_without_box_width_are_an_error() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "captions", "id": "c", "dur": 3, "font": "bold", "size": 30,
             "cues": [{"start": 0, "end": 1, "text": "안녕"}]}"##,
        ],
    );
    let report = text_renderer_err(&json);
    let d = find(&report, "missing_box_width");
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("c"));
    assert!(!d.next.is_empty());
}

#[test]
fn shrink_without_a_width_is_an_error() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "안녕", "font": "bold", "size": 30,
             "overflow": "shrink", "box": {"h": 20}}"##,
        ],
    );
    let report = text_renderer_err(&json);
    let d = find(&report, "shrink_needs_width");
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(d.category, fastframes_doc::Category::Layout);
    assert_eq!(d.path, "/tracks/0/clips/0/overflow");
    assert_eq!(
        d.fix,
        Some(vec![
            json!({"op": "set", "id": "t", "path": "overflow", "value": null})
        ])
    );
}

fn overflow_doc() -> Value {
    serde_json::from_str(&text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "아주 긴 제목 텍스트입니다",
             "font": "bold", "size": 40, "box": {"x": 10, "y": 10, "w": 200, "h": 100}}"##,
        ],
    ))
    .unwrap()
}

#[test]
fn overflow_is_an_error_whose_fix_shrinks_the_text() {
    let raw = overflow_doc();
    let report = text_renderer_err(&raw.to_string());
    let d = find(&report, "text_overflow");
    assert_eq!(d.severity, Severity::Error);
    // the node itself: `overflow` is not necessarily in the document
    assert_eq!(d.path, "/tracks/0/clips/0");
    let fix = d.fix.clone().expect("text_overflow has a fix");
    assert_eq!(
        Value::Array(fix.clone()),
        json!([{"op": "set", "id": "t", "path": "overflow", "value": "shrink"}])
    );

    let outcome = apply_edits(&raw, &fix, &BindInputs::default(), &MemLoader::default())
        .expect("the fix applies");
    let (scene, doc_report) = build_scene(
        &outcome.document,
        &BindInputs::default(),
        &MemLoader::default(),
    );
    assert!(doc_report.ok(), "{:#?}", doc_report.diagnostics);
    let (r, report) = Renderer::new(scene.unwrap(), test_fonts()).expect("fixed document renders");
    let w = find(&report, "text_shrunk");
    assert_eq!(w.severity, Severity::Warning);
    assert_eq!(report.errors(), 0);
    r.render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .expect("frame renders");
    let tb = r.layout_at(0)[0].text.clone().expect("text box");
    assert!(tb.size < 40.0 && tb.size >= 20.0, "{}", tb.size);
    assert!(!tb.overflow);
    assert!(tb.content[3] <= 10.0 + 100.0 + 0.01, "{:?}", tb.content);
}

#[test]
fn shrink_that_cannot_fit_is_an_overflow_error() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "아주 긴 제목 텍스트입니다",
             "font": "bold", "size": 40, "min_size": 38, "overflow": "shrink",
             "box": {"x": 10, "y": 10, "w": 200, "h": 60}}"##,
        ],
    );
    let report = text_renderer_err(&json);
    let d = find(&report, "text_overflow");
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(d.path, "/tracks/0/clips/0");
    assert!(d.fix.is_none());
}

#[test]
fn missing_glyph_names_the_code_points() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "A😀", "font": "bold", "size": 30,
             "box": {"x": 0, "y": 0, "w": 200}}"##,
        ],
    );
    let report = text_renderer_err(&json);
    let d = find(&report, "missing_glyph");
    assert!(d.message.contains("U+1F600"), "{}", d.message);
    assert!(d.message.contains("'😀'"), "{}", d.message);
    assert_eq!(d.path, "/tracks/0/clips/0/text");
}

#[test]
fn overflow_error_is_enforced_for_animated_size_and_width() {
    // Fits at the static size; grows out of its box while animating.
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "Hello world", "font": "bold",
             "size": 30, "box": {"x": 10, "y": 10, "w": 200, "h": 80},
             "animate": [{"prop": "size", "from": 30, "to": 200, "dur": 1}]}"##,
        ],
    );
    let report = text_renderer_err(&json);
    let d = find(&report, "text_overflow");
    let at = d.at.expect("the first frame that overflows");
    assert!(at > 0.0 && at < 1.0, "{at}");

    // A shrinking width, with `shrink` that cannot go low enough.
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "Hello world", "font": "bold",
             "size": 30, "overflow": "shrink", "min_size": 28, "box": {"x": 10, "y": 10, "w": 200, "h": 80},
             "animate": [{"prop": "box.w", "from": 200, "to": 20, "dur": 1}]}"##,
        ],
    );
    let report = text_renderer_err(&json);
    find(&report, "text_overflow");

    // A height that animates below the text.
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "Hello world", "font": "bold",
             "size": 30, "box": {"x": 10, "y": 10, "w": 200, "h": 80},
             "animate": [{"prop": "box.h", "from": 80, "to": 10, "dur": 1}]}"##,
        ],
    );
    find(&text_renderer_err(&json), "text_overflow");

    // Animations that stay inside the box are fine, and `visible` opts out.
    for overflow in ["error", "visible"] {
        let to = if overflow == "error" { 34 } else { 200 };
        let json = text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "text": "Hello world", "font": "bold",
                 "size": 30, "overflow": "{overflow}", "box": {{"x": 10, "y": 10, "w": 200, "h": 80}},
                 "animate": [{{"prop": "size", "from": 30, "to": {to}, "dur": 1}}]}}"##
            )],
        );
        text_renderer(&json);
    }
}

#[test]
fn control_characters_are_an_error_not_tofu() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "ab\u0001cd\u007fef", "font": "bold",
             "size": 30, "box": {"x": 0, "y": 0, "w": 200}}"##,
        ],
    );
    let report = text_renderer_err(&json);
    let d = find(&report, "control_character");
    assert!(d.message.contains("U+0001, U+007F"), "{}", d.message);
    assert_eq!(d.path, "/tracks/0/clips/0/text");
}

#[test]
fn missing_glyph_in_a_cue_is_found_at_check_time() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "captions", "id": "c", "dur": 3, "font": "bold", "size": 30,
             "box": {"x": 0, "y": 0, "w": 200},
             "cues": [{"text": "좋아요", "start": 0, "end": 1}, {"text": "최고 😀", "start": 2, "end": 3}]}"##,
        ],
    );
    let report = text_renderer_err(&json);
    let d = find(&report, "missing_glyph");
    assert!(d.message.contains("U+1F600"), "{}", d.message);
    assert_eq!(d.path, "/tracks/0/clips/0/cues/1/text");
}

#[test]
fn undelivered_and_broken_fonts_are_errors() {
    let json = text_doc(30, "#000000", &[]);
    let fonts = vec![test_fonts().remove(0)];
    let report = match Renderer::new(scene(&json), fonts) {
        Ok(_) => panic!("expected font_not_loaded"),
        Err(r) => r,
    };
    let d = find(&report, "font_not_loaded");
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("regular"));

    let mut fonts = test_fonts();
    fonts[1].1 = std::sync::Arc::new(vec![1, 2, 3, 4]);
    let report = match Renderer::new(scene(&json), fonts) {
        Ok(_) => panic!("expected invalid_font"),
        Err(r) => r,
    };
    find(&report, "invalid_font");
}

#[test]
fn component_text_overflow_has_no_fix() {
    let comp = json!({
        "format": "fastframes-component", "version": 1, "name": "cap", "revision": 1,
        "params": {"label": {"type": "text"}}, "size": {"w": 270, "h": 100},
        "nodes": [{"type": "text", "id": "label", "end": "self.end", "text": "$label",
                   "font": "bold", "size": 40, "box": {"x": 0, "y": 0, "w": 60, "h": 30}}]
    });
    let mut raw: Value = serde_json::from_str(&text_doc(
        30,
        "#000000",
        &[r##"{"type": "component", "id": "c1", "dur": 1, "use": "cap", "vars": {"label": "가나다라마바사"}}"##],
    ))
    .unwrap();
    raw["components"] = json!({"cap": {"ref": "cap@1"}});
    let mut loader = MemLoader::default();
    loader.files.insert(
        "components/cap@1.ffc.json".into(),
        comp.to_string().into_bytes(),
    );
    let (scene, rep) = build_scene(&raw, &BindInputs::default(), &loader);
    assert!(rep.ok(), "{:#?}", rep.diagnostics);
    let report = match Renderer::new(scene.unwrap(), test_fonts()) {
        Ok(_) => panic!("expected text_overflow"),
        Err(r) => r,
    };
    let d = find(&report, "text_overflow");
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("c1/label"));
    assert!(d.fix.is_none());
    assert_eq!(d.path, "/tracks/0/clips/0");
}

// --- Layout facts --------------------------------------------------------------

#[test]
fn text_box_reports_lines_size_and_content() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "가나\n다라", "font": "bold",
             "size": 40, "box": {"x": 20, "y": 30, "w": 200}}"##,
        ],
    );
    let (r, report) = text_renderer(&json);
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    let b = &r.layout_at(0)[0];
    let tb = b.text.clone().expect("text box");
    assert_eq!(tb.lines, 2);
    assert_eq!(tb.size, 40.0);
    assert!(!tb.overflow);
    // Auto height: the box is as tall as the two 48 px lines.
    assert!((tb.content[1] - 30.0).abs() < 0.01, "{:?}", tb.content);
    assert!((tb.content[3] - 126.0).abs() < 0.01, "{:?}", tb.content);
    assert!(tb.content[0] >= 20.0 && tb.content[2] <= 220.0);
    assert!(
        b.bounds[1] <= 30.0 && b.bounds[3] >= 126.0,
        "{:?}",
        b.bounds
    );
}

#[test]
fn valign_bottom_places_the_block_at_the_box_bottom() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "가나", "font": "bold", "size": 40,
             "valign": "bottom", "box": {"x": 20, "y": 30, "w": 200, "h": 200}}"##,
        ],
    );
    let tb = text_renderer(&json).0.layout_at(0)[0].text.clone().unwrap();
    assert!((tb.content[3] - 230.0).abs() < 0.01, "{:?}", tb.content);
    assert!((tb.content[1] - 182.0).abs() < 0.01, "{:?}", tb.content);
}

#[test]
fn visible_overflow_is_reported_and_drawn() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "가나\n다라", "font": "bold",
             "size": 40, "overflow": "visible", "box": {"x": 20, "y": 30, "w": 200, "h": 40}}"##,
        ],
    );
    let (r, report) = text_renderer(&json);
    assert_eq!(report.errors(), 0);
    let b = &r.layout_at(0)[0];
    let tb = b.text.clone().unwrap();
    assert!(tb.overflow);
    // The bounds cover the glyphs of the overflowing second line (78..126).
    assert!(b.bounds[3] >= 110.0, "{:?}", b.bounds);
    assert!((tb.content[3] - 126.0).abs() < 0.01, "{:?}", tb.content);
    let img = r
        .render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .unwrap();
    assert!(brightness(&img, 0, 270, 80, 126) > 0);
}

#[test]
fn animated_size_relays_out_each_frame() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 2, "text": "가나다", "font": "bold", "size": 20,
             "box": {"x": 0, "y": 0, "w": 270},
             "animate": [{"prop": "size", "from": 20, "to": 40, "dur": 1}]}"##,
        ],
    );
    let (r, _) = text_renderer(&json);
    let a = r.layout_at(0)[0].text.clone().unwrap();
    let b = r.layout_at(30)[0].text.clone().unwrap();
    assert_eq!(a.size, 20.0);
    assert_eq!(b.size, 40.0);
    assert!(b.content[3] - b.content[1] > a.content[3] - a.content[1]);
}

#[test]
fn empty_text_draws_nothing() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "", "font": "bold", "size": 30,
             "box": {"x": 0, "y": 0, "w": 200}, "background": {"fill": "#ff0000", "padding": 4}}"##,
        ],
    );
    assert!(all_black(&render_text(&json, 0)));
}

// --- Stagger -------------------------------------------------------------------

#[test]
fn stagger_reveals_graphemes_in_order() {
    // 20 fps: frame 3 is t = 0.15 s. Grapheme i starts at 0.1 i.
    let json = text_doc(
        20,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 2, "text": "가나다라", "font": "bold", "size": 48,
             "align": "center", "box": {"x": 0, "y": 200, "w": 270},
             "stagger": {"unit": "char", "each": 0.1,
                         "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.2}]}}"##,
        ],
    );
    let img = render_text(&json, 3);
    let first = brightness(&img, 0, 100, 190, 270);
    let last = brightness(&img, 170, 270, 190, 270);
    assert!(first > last, "first {first} last {last}");
    assert_eq!(last, 0);
    // Later everything is shown.
    let img = render_text(&json, 20);
    assert!(brightness(&img, 170, 270, 190, 270) > first);
}

#[test]
fn stagger_transforms_each_unit_about_its_center() {
    // Words scale from 0: before a word starts it is invisible.
    let json = text_doc(
        20,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 2, "text": "가나 다라", "font": "bold", "size": 48,
             "align": "center", "box": {"x": 0, "y": 200, "w": 270},
             "stagger": {"unit": "word", "each": 0.5,
                         "animate": [{"prop": "transform.scale", "from": 0, "to": 1, "dur": 0.2}]}}"##,
        ],
    );
    let img = render_text(&json, 4);
    assert!(brightness(&img, 0, 120, 190, 270) > 0);
    assert_eq!(brightness(&img, 150, 270, 150, 320), 0);
}

// --- Captions ------------------------------------------------------------------

fn captions_doc() -> String {
    text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "captions", "id": "c", "dur": 3, "font": "bold", "size": 32,
             "align": "center", "valign": "bottom", "box": {"x": 10, "y": 300, "w": 250, "h": 120},
             "active": {"fill": "#ff0000", "scale": 1.1},
             "cues": [
               {"text": "첫 번째 자막 줄입니다", "start": 0, "end": 1,
                "words": [{"text": "첫", "start": 0, "end": 0.3},
                          {"text": "번째", "start": 0.3, "end": 0.7},
                          {"text": "자막", "start": 0.7, "end": 0.9},
                          {"text": "줄입니다", "start": 0.9, "end": 1}]},
               {"text": "둘째", "start": 1.5, "end": 2.5}
             ]}"##,
        ],
    )
}

#[test]
fn captions_draw_the_active_cue_and_word() {
    let json = captions_doc();
    let (r, report) = text_renderer(&json);
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    let mut cache = FrameCache::new(false);
    // 0.5 s: the first cue, with "번째" active.
    let img = r.render_frame(15, &NoMedia, &mut cache).unwrap();
    let red = count(&img, |p| p == [255, 0, 0, 255]);
    let white = count(&img, |p| p == [255, 255, 255, 255]);
    assert!(red > 20, "red {red}");
    assert!(white > 20, "white {white}");
    // 1.2 s: between cues, nothing.
    let img = r.render_frame(36, &NoMedia, &mut cache).unwrap();
    assert!(all_black(&img));
    // 2 s: the second cue, which has no word timing, so nothing is red.
    let img = r.render_frame(60, &NoMedia, &mut cache).unwrap();
    assert!(!all_black(&img));
    assert_eq!(count(&img, |p| p[0] > 200 && p[1] < 60), 0);
}

#[test]
fn captions_stay_anchored_by_valign() {
    let (r, _) = text_renderer(&captions_doc());
    let first = r.layout_at(15)[0].text.clone().unwrap();
    let second = r.layout_at(60)[0].text.clone().unwrap();
    assert!(
        (first.content[3] - 420.0).abs() < 0.01,
        "{:?}",
        first.content
    );
    assert!(
        (second.content[3] - 420.0).abs() < 0.01,
        "{:?}",
        second.content
    );
    assert!(first.lines > second.lines || first.content[1] < second.content[1]);
    assert!(r.layout_at(36)[0].text.is_none());
}

// --- Leaf cache ----------------------------------------------------------------

#[test]
fn cache_on_and_off_give_identical_frames() {
    let json = text_doc(
        30,
        "#203040",
        &[
            r##"{"type": "rect", "id": "r", "dur": 2, "box": {"x": 20, "y": 20, "w": 100, "h": 60},
                "fill": "#22cc88", "shadow": {"dx": 3, "dy": 5, "blur": 8, "color": "#000000aa"},
                "animate": [{"prop": "box.x", "from": 20, "to": 57.3, "dur": 0.5}]}"##,
            r##"{"type": "text", "id": "t", "dur": 2, "text": "안녕하세요 여러분", "font": "bold",
                "size": 36, "align": "center", "box": {"x": 0, "y": 150, "w": 270},
                "stroke": {"color": "#000000", "width": 4},
                "shadow": {"dx": 2, "dy": 3, "blur": 4, "color": "#00000080"},
                "background": {"fill": "#ffffff40", "padding": 6, "radius": 6, "mode": "line"},
                "animate": [{"prop": "transform.translate.x", "from": -10, "to": 13.7, "dur": 0.3}],
                "stagger": {"unit": "char", "each": 0.03,
                            "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.2},
                                        {"prop": "transform.translate.y", "from": 20, "to": 0, "dur": 0.2}]}}"##,
            r##"{"type": "group", "id": "g", "dur": 2, "opacity": 0.7, "box": {"x": 0, "y": 300, "w": 270, "h": 150},
                "children": [{"type": "text", "id": "gt", "dur": 2, "text": "그룹 안의 글", "font": "regular",
                              "size": 30, "align": "right", "box": {"x": 0, "y": 0, "w": 270}}]}"##,
        ],
    );
    let (r, _) = text_renderer(&json);
    let mut on = FrameCache::new(true);
    let mut off = FrameCache::new(false);
    let mut frames = Vec::new();
    for f in 0..20 {
        let a = r.render_frame(f, &NoMedia, &mut on).unwrap();
        let b = r.render_frame(f, &NoMedia, &mut off).unwrap();
        assert!(a == b, "frame {f} differs with the cache");
        frames.push(a);
    }
    // A second pass hits the cache and still matches.
    for (f, want) in frames.iter().enumerate() {
        let a = r.render_frame(f as u64, &NoMedia, &mut on).unwrap();
        assert!(&a == want, "cached frame {f} differs");
    }
    assert!(!on.is_empty());
    assert_eq!(off.len(), 0);
}

#[test]
fn valign_middle_centers_a_short_block_in_a_tall_box() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "가나", "font": "bold", "size": 40,
             "valign": "middle", "box": {"x": 20, "y": 30, "w": 200, "h": 200}}"##,
        ],
    );
    let tb = text_renderer(&json).0.layout_at(0)[0].text.clone().unwrap();
    // One line of 40 px text with the default 1.2 line height is 48 px tall.
    assert!((tb.content[1] - 106.0).abs() < 0.01, "{:?}", tb.content);
    assert!((tb.content[3] - 154.0).abs() < 0.01, "{:?}", tb.content);
}

#[test]
fn captions_with_the_cache_match_across_an_active_word_change() {
    // Frames 6..14 cross the end of the first word (0.3 s = frame 9) and the
    // start of the second.
    let (r, _) = text_renderer(&captions_doc());
    let mut on = FrameCache::new(true);
    let mut off = FrameCache::new(false);
    let mut frames = Vec::new();
    for f in 6..14 {
        let a = r.render_frame(f, &NoMedia, &mut on).unwrap();
        let b = r.render_frame(f, &NoMedia, &mut off).unwrap();
        assert!(a == b, "frame {f} differs with the cache");
        frames.push(a);
    }
    assert!(frames[0] != frames[7], "the active word must change");
    assert!(!on.is_empty());
    // A second pass is served from the cache and still matches.
    for (i, want) in frames.iter().enumerate() {
        let a = r.render_frame(6 + i as u64, &NoMedia, &mut on).unwrap();
        assert!(&a == want, "cached frame {} differs", 6 + i);
    }
}

/// A text node of `dur` seconds whose size goes from `from` to `to` with
/// `ease`; "Hello world" overflows its 200x80 box from size 38 on.
fn sized(id: &str, dur: u32, from: u32, to: u32, ease: &str) -> String {
    format!(
        r##"{{"type": "text", "id": "{id}", "dur": {dur}, "text": "Hello world", "font": "bold",
         "size": {to}, "box": {{"x": 10, "y": 10, "w": 200, "h": 80}},
         "animate": [{{"prop": "size", "from": {from}, "to": {to}, "dur": {dur}, "ease": "{ease}"}}]}}"##
    )
}

#[test]
fn an_overshooting_ease_is_caught_between_keyframes_of_a_long_animation() {
    // Both ends fit (37 < 38), the overshoot of `out-back` does not.
    let json = text_doc(30, "#000000", &[&sized("t", 100, 20, 37, "out-back")]);
    find(&text_renderer_err(&json), "text_overflow");
    let json = text_doc(30, "#000000", &[&sized("t", 100, 20, 37, "linear")]);
    text_renderer(&json);
}

#[test]
fn a_long_animation_is_sampled_and_the_report_says_so() {
    let json = text_doc(30, "#000000", &[&sized("t", 100, 20, 37, "linear")]);
    let (_, report) = text_renderer(&json);
    let s = report
        .skipped
        .iter()
        .find(|s| s.check == "text_overflow")
        .unwrap_or_else(|| panic!("{:?}", report.skipped));
    assert_eq!(s.target.as_ref().unwrap().id, "t");
    assert!(s.reason.contains("of 3000 frames"), "{}", s.reason);
    // The number of frames laid out stays small however long the node is.
    let checked: u64 = s.reason.split_whitespace().nth(2).unwrap().parse().unwrap();
    assert!(checked <= 64, "{}", s.reason);

    // A short animation is checked at every frame: nothing to say.
    let json = text_doc(30, "#000000", &[&sized("t", 1, 20, 37, "linear")]);
    let (_, report) = text_renderer(&json);
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
}

/// A font whose layout tables make the shaper fail is `invalid_font` on the
/// text that uses it, not a crash (the mutated Arabic subset of the text
/// crate's tests: see its `a_font_that_crashes_shaping_is_invalid`).
#[test]
fn a_font_that_crashes_shaping_is_an_invalid_font() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../text/tests/fonts/NotoSansArabic-subset.ttf");
    let Ok(mut damaged) = std::fs::read(&path) else {
        if std::env::var_os("FASTFRAMES_REQUIRE_ALL").is_some_and(|v| v == "1") {
            panic!(
                "{} is missing, and FASTFRAMES_REQUIRE_ALL=1 requires it",
                path.display()
            );
        }
        println!("skipping: {} not available", path.display());
        return;
    };
    damaged[7015] = 80;
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "text": "مرحبا بالعالم لا 2026", "font": "regular",
             "size": 30, "box": {"x": 0, "y": 0, "w": 260}}"##,
        ],
    );
    let mut fonts = test_fonts();
    fonts[1].1 = std::sync::Arc::new(damaged);
    let report = match Renderer::new(scene(&json), fonts) {
        Ok(_) => panic!("expected invalid_font"),
        Err(r) => r,
    };
    let d = find(&report, "invalid_font");
    assert!(d.message.contains("\"regular\""), "{}", d.message);
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("t"));
}
