mod common;

use common::{scene, test_fonts, MemLoader};
use fastframes_doc::{apply_edits, BindInputs, Diagnostic, Report};
use fastframes_render::{lint, safe_zone_margins, LintOptions, Renderer, SafeZone};
use serde_json::Value;

/// A 30 fps document of `w` x `h` with the test fonts declared and each clip
/// on its own track (the first clip is the bottom layer).
fn doc_of(w: u32, h: u32, clips: &[&str]) -> String {
    let tracks: Vec<String> = clips
        .iter()
        .enumerate()
        .map(|(i, c)| format!(r#"{{"id": "t{i}", "clips": [{c}]}}"#))
        .collect();
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": {w}, "height": {h}, "fps": 30, "background": "#000000"}},
            "assets": {{"fonts": {{"bold": {{"src": "fonts/Pretendard-Bold.otf"}},
                                   "regular": {{"src": "fonts/Pretendard-Regular.otf"}}}}}},
            "tracks": [{}]}}"##,
        tracks.join(", ")
    )
}

fn doc(clips: &[&str]) -> String {
    doc_of(1080, 1920, clips)
}

fn lint_with(json: &str, options: &LintOptions) -> Report {
    let (r, _) = Renderer::new(scene(json), test_fonts()).expect("renderer builds");
    lint(&r, options)
}

fn lint_json(json: &str) -> Report {
    lint_with(json, &LintOptions::default())
}

fn codes(report: &Report) -> Vec<String> {
    report.diagnostics.iter().map(|d| d.code.clone()).collect()
}

fn find<'a>(report: &'a Report, code: &str) -> Option<&'a Diagnostic> {
    report.diagnostics.iter().find(|d| d.code == code)
}

fn has(report: &Report, code: &str) -> bool {
    find(report, code).is_some()
}

/// A title that is legible, inside the safe zones and the canvas.
const TITLE: &str = r##"{"type": "text", "id": "title", "dur": 3, "text": "Summer sale", "font": "bold",
    "size": 72, "align": "center", "box": {"x": 90, "y": 800, "w": 900}}"##;

const FULL_RECT: fn(&str) -> String =
    |c| format!(r##"{{"type": "rect", "id": "bg", "dur": 3, "fill": "{c}"}}"##);

// --- low_contrast --------------------------------------------------------------

#[test]
fn white_text_on_a_white_rect_is_low_contrast() {
    let bg = FULL_RECT("#ffffff");
    let report = lint_json(&doc(&[&bg, TITLE]));
    let d = find(&report, "low_contrast").expect("low_contrast reported");
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("title"));
    assert_eq!(d.path, "/tracks/1/clips/0");
    assert_eq!(d.category, fastframes_doc::Category::Legibility);
    assert_eq!(d.severity, fastframes_doc::Severity::Warning);
    assert!(!d.next.is_empty());
    assert!(d.at.is_some());
}

#[test]
fn white_text_on_a_black_rect_is_fine() {
    let bg = FULL_RECT("#000000");
    let report = lint_json(&doc(&[&bg, TITLE]));
    assert!(!has(&report, "low_contrast"), "{:#?}", report.diagnostics);
    assert!(report.skipped.is_empty(), "{:#?}", report.skipped);
}

#[test]
fn text_over_the_canvas_background_is_checked() {
    // Black canvas, black text.
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hi there", "font": "bold",
        "size": 72, "fill": "#101010", "box": {"x": 90, "y": 800, "w": 900}}"##;
    let report = lint_json(&doc(&[t]));
    assert!(has(&report, "low_contrast"));
}

#[test]
fn text_over_a_video_is_skipped_not_failed() {
    let v = r##"{"type": "video", "id": "v", "src": "clip.mp4", "dur": 3}"##;
    let report = lint_json(&doc(&[v, TITLE]));
    assert!(!has(&report, "low_contrast"));
    let s: Vec<_> = report
        .skipped
        .iter()
        .filter(|s| s.check == "low_contrast")
        .collect();
    assert_eq!(s.len(), 1, "{:#?}", report.skipped);
    assert_eq!(s[0].target.as_ref().map(|t| t.id.as_str()), Some("title"));
    assert_eq!(s[0].reason, "backdrop is a video");
}

#[test]
fn gradient_image_and_translucent_backdrops_are_skipped() {
    let grad = r##"{"type": "rect", "id": "bg", "dur": 3,
        "fill": {"type": "linear", "from": [0, 0], "to": [1, 1],
                 "stops": [{"offset": 0, "color": "#ffffff"}, {"offset": 1, "color": "#000000"}]}}"##;
    let report = lint_json(&doc(&[grad, TITLE]));
    assert_eq!(report.skipped[0].reason, "backdrop is a gradient");

    let img = r##"{"type": "image", "id": "bg", "dur": 3, "src": "a.png"}"##;
    let report = lint_json(&doc(&[img, TITLE]));
    assert_eq!(report.skipped[0].reason, "backdrop is an image");

    let translucent =
        r##"{"type": "rect", "id": "bg", "dur": 3, "fill": "#ffffff", "opacity": 0.5}"##;
    let report = lint_json(&doc(&[translucent, TITLE]));
    assert!(!has(&report, "low_contrast"));
    assert_eq!(report.skipped[0].reason, "backdrop is translucent");

    let alpha = r##"{"type": "rect", "id": "bg", "dur": 3, "fill": "#ffffff80"}"##;
    let report = lint_json(&doc(&[alpha, TITLE]));
    assert_eq!(report.skipped[0].reason, "backdrop is translucent");
}

#[test]
fn a_partially_covering_rect_is_skipped() {
    let r = r##"{"type": "rect", "id": "r", "dur": 3, "fill": "#ffffff",
        "box": {"x": 0, "y": 0, "w": 540, "h": 1920}}"##;
    let report = lint_json(&doc(&[r, TITLE]));
    assert!(!has(&report, "low_contrast"));
    assert_eq!(report.skipped.len(), 1);
    assert!(report.skipped[0].reason.contains("partially"));
}

#[test]
fn a_translucent_text_is_skipped() {
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hi there", "font": "bold",
        "size": 72, "fill": "#ffffff", "opacity": 0.5, "box": {"x": 90, "y": 800, "w": 900}}"##;
    let bg = FULL_RECT("#ffffff");
    let report = lint_json(&doc(&[&bg, t]));
    assert!(!has(&report, "low_contrast"));
    assert_eq!(report.skipped[0].reason, "text is translucent");
}

#[test]
fn an_opaque_plate_is_the_backdrop() {
    // White text on a white canvas rect, but on its own dark plate.
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hi there", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 800, "w": 900},
        "background": {"fill": "#102030", "padding": 12}}"##;
    let bg = FULL_RECT("#ffffff");
    let report = lint_json(&doc(&[&bg, t]));
    assert!(!has(&report, "low_contrast"), "{:#?}", report.diagnostics);
    assert!(report.skipped.is_empty());
}

#[test]
fn an_animated_fill_is_evaluated_at_the_sample_frame() {
    // Starts white (fails on white) and settles dark long before 60%.
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hi there", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 800, "w": 900},
        "animate": [{"prop": "fill", "from": "#ffffff", "to": "#000000", "dur": 0.5}]}"##;
    let bg = FULL_RECT("#ffffff");
    let report = lint_json(&doc(&[&bg, t]));
    assert!(!has(&report, "low_contrast"), "{:#?}", report.diagnostics);
}

// --- off_canvas ----------------------------------------------------------------

const WIDE_TEXT: &str = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
    "size": 72, "box": {"x": 900, "y": 800, "w": 400}}"##;

#[test]
fn text_past_the_right_edge_is_off_canvas_and_the_fix_clears_it() {
    let json = doc(&[WIDE_TEXT]);
    let report = lint_json(&json);
    let d = find(&report, "off_canvas").expect("off_canvas reported");
    assert_eq!(d.category, fastframes_doc::Category::Layout);
    let fix = d.fix.clone().expect("fix offered");
    assert!(!d.next.is_empty());

    let raw: Value = serde_json::from_str(&json).unwrap();
    let outcome = apply_edits(&raw, &fix, &BindInputs::default(), &MemLoader::default())
        .expect("the fix is a valid edit");
    let fixed = serde_json::to_string(&outcome.document).unwrap();
    let again = lint_json(&fixed);
    assert!(!has(&again, "off_canvas"), "{:#?}", again.diagnostics);
}

#[test]
fn text_on_a_motion_path_off_canvas_gets_no_box_fix() {
    // `motion` places the node, so moving `box.x` would change nothing.
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": 0, "y": 0, "w": 400}, "motion": {"path": "M1000 800 L1100 800"}}"##;
    let report = lint_json(&doc(&[t]));
    let d = find(&report, "off_canvas").expect("off_canvas reported");
    assert!(d.fix.is_none(), "{:?}", d.fix);
}

#[test]
fn text_past_the_top_left_gets_a_fix_for_both_axes() {
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": -100, "y": -60, "w": 400}}"##;
    let json = doc(&[t]);
    let report = lint_json(&json);
    let d = find(&report, "off_canvas").expect("off_canvas reported");
    let fix = d.fix.clone().expect("fix offered");
    assert_eq!(fix.len(), 2);
    let raw: Value = serde_json::from_str(&json).unwrap();
    let outcome =
        apply_edits(&raw, &fix, &BindInputs::default(), &MemLoader::default()).expect("valid");
    let again = lint_json(&serde_json::to_string(&outcome.document).unwrap());
    assert!(!has(&again, "off_canvas"), "{:#?}", again.diagnostics);
}

#[test]
fn a_slide_in_that_settles_inside_is_not_off_canvas() {
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 800, "w": 600},
        "animate": [{"prop": "transform.translate.x", "from": -1200, "to": 0, "dur": 0.5}]}"##;
    let report = lint_json(&doc(&[t]));
    assert!(!has(&report, "off_canvas"), "{:#?}", report.diagnostics);
}

#[test]
fn an_animated_node_gets_no_fix() {
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": 900, "y": 800, "w": 400},
        "animate": [{"prop": "transform.translate.y", "from": 0, "to": 10, "dur": 0.5}]}"##;
    let d = lint_json(&doc(&[t]))
        .diagnostics
        .into_iter()
        .find(|d| d.code == "off_canvas")
        .expect("off_canvas reported");
    assert!(d.fix.is_none());
}

#[test]
fn nodes_in_scaled_groups_and_components_get_no_fix() {
    let g = r##"{"type": "group", "id": "g", "dur": 2, "transform": {"scale": 0.5},
        "children": [{"type": "text", "id": "t", "text": "Hello", "font": "bold", "dur": 2,
                      "size": 72, "box": {"x": 1900, "y": 800, "w": 400}}]}"##;
    let report = lint_json(&doc(&[g]));
    let d = find(&report, "off_canvas").expect("off_canvas reported");
    assert!(d.fix.is_none());
}

#[test]
fn a_node_entirely_outside_is_off_canvas() {
    let r = r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ff0000",
        "box": {"x": 2000, "y": 100, "w": 100, "h": 100}}"##;
    let report = lint_json(&doc(&[r]));
    let d = find(&report, "off_canvas").expect("off_canvas reported");
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("r"));
    // A rect that merely bleeds over the edge is fine.
    let bleed = r##"{"type": "rect", "id": "r", "dur": 2, "fill": "#ff0000",
        "box": {"x": -100, "y": -100, "w": 1400, "h": 2200}}"##;
    assert!(!has(&lint_json(&doc(&[bleed])), "off_canvas"));
}

// --- text_overlap --------------------------------------------------------------

#[test]
fn stacked_text_overlaps_once_per_pair() {
    let a = r##"{"type": "text", "id": "b_title", "dur": 2, "text": "Hello there", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 800, "w": 900}}"##;
    let b = r##"{"type": "text", "id": "a_title", "dur": 2, "text": "Hello there", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 810, "w": 900}}"##;
    let report = lint_json(&doc(&[a, b]));
    let overlaps: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "text_overlap")
        .collect();
    assert_eq!(overlaps.len(), 1, "{:#?}", report.diagnostics);
    let d = overlaps[0];
    // Reported once, on the lexicographically smaller id, naming the other.
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("a_title"));
    assert!(d.message.contains("b_title"));
    assert_eq!(d.category, fastframes_doc::Category::Layout);
}

#[test]
fn separate_text_does_not_overlap() {
    let a = r##"{"type": "text", "id": "a", "dur": 2, "text": "One", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 400, "w": 900}}"##;
    let b = r##"{"type": "text", "id": "b", "dur": 2, "text": "Two", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 900, "w": 900}}"##;
    assert!(!has(&lint_json(&doc(&[a, b])), "text_overlap"));
}

#[test]
fn a_crossfade_between_text_clips_is_not_an_overlap() {
    let json = doc(&[
        r##"{"type": "text", "id": "a", "at": 0, "dur": 2, "text": "One", "font": "bold",
             "size": 72, "box": {"x": 90, "y": 800, "w": 900}}"##,
    ]);
    // Same track, second clip fades in over the first.
    let raw: Value = serde_json::from_str(&json).unwrap();
    let mut raw = raw;
    raw["tracks"][0]["clips"].as_array_mut().unwrap().push(
        serde_json::from_str(
            r##"{"type": "text", "id": "b", "at": 1.7, "dur": 2, "text": "Two", "font": "bold",
                 "size": 72, "box": {"x": 90, "y": 800, "w": 900},
                 "transition": {"type": "crossfade", "dur": 0.3}}"##,
        )
        .unwrap(),
    );
    let report = lint_json(&raw.to_string());
    assert!(!has(&report, "text_overlap"), "{:#?}", report.diagnostics);
}

#[test]
fn text_invisible_at_its_settled_frame_is_probed_elsewhere_or_skipped() {
    // Visible until 1.0 s, gone from 1.2 s: the 60 % frame (1.8 s) sees
    // nothing, the 20 % frame (0.6 s) does, and finds the low contrast.
    let fading = r##"{"type": "text", "id": "t1", "dur": 3, "box": {"x": 140, "y": 880, "w": 800},
        "text": "Flash", "font": "bold", "size": 110, "fill": "#fefefe", "align": "center",
        "animate": [{"prop": "opacity", "keyframes": [{"t": 0, "value": 1}, {"t": 1.0, "value": 1},
                                                      {"t": 1.2, "value": 0}]}]}"##;
    let mut raw: Value = serde_json::from_str(&doc(&[fading])).unwrap();
    raw["canvas"]["background"] = Value::from("#ffffff");
    let report = lint_json(&raw.to_string());
    assert!(has(&report, "low_contrast"), "{:#?}", report);

    // Never visible: no verdict, but the report says so.
    let hidden = r##"{"type": "text", "id": "t1", "dur": 3, "box": {"x": 140, "y": 880, "w": 800},
        "text": "Hidden", "font": "bold", "size": 110, "opacity": 0}"##;
    let report = lint_json(&doc(&[hidden]));
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    let checks: Vec<&str> = report.skipped.iter().map(|s| s.check.as_str()).collect();
    for check in ["low_contrast", "small_text", "off_canvas"] {
        assert!(checks.contains(&check), "{:#?}", report.skipped);
    }
    assert!(report.skipped[0].reason.contains("not visible"));
}

#[test]
fn transitions_between_group_scenes_are_not_overlaps() {
    let scene_group = |n: u32, at: f64, transition: &str| {
        format!(
            r##"{{"id": "s{n}", "type": "group", "at": {at}, "dur": 3, {transition} "children": [
                {{"id": "bg{n}", "type": "rect", "dur": 3, "fill": "#101010"}},
                {{"id": "title{n}", "type": "text", "dur": 3, "box": {{"x": 140, "y": 880, "w": 800}},
                  "text": "Scene {n}", "font": "bold", "size": 110, "fill": "#ffffff", "align": "center"}}]}}"##
        )
    };
    let clips = [
        scene_group(1, 0.0, ""),
        scene_group(
            2,
            2.5,
            r#""transition": {"type": "crossfade", "dur": 0.5},"#,
        ),
        scene_group(3, 5.0, r#""transition": {"type": "slide", "dur": 0.5},"#),
    ];
    let json = doc(&[]);
    let mut raw: Value = serde_json::from_str(&json).unwrap();
    raw["tracks"] = serde_json::json!([{"id": "main", "clips": clips
        .iter()
        .map(|c| serde_json::from_str::<Value>(c).unwrap())
        .collect::<Vec<_>>()}]);
    let report = lint_json(&raw.to_string());
    assert!(!has(&report, "text_overlap"), "{:#?}", report.diagnostics);
}

// --- small_text ----------------------------------------------------------------

#[test]
fn small_text_is_below_the_scaled_minimum() {
    let t = |size: u32| {
        format!(
            r##"{{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
               "size": {size}, "box": {{"x": 90, "y": 800, "w": 900}}}}"##
        )
    };
    let small = lint_json(&doc(&[&t(20)]));
    let d = find(&small, "small_text").expect("small_text reported");
    assert_eq!(d.category, fastframes_doc::Category::Legibility);
    assert!(!has(&lint_json(&doc(&[&t(32)])), "small_text"));
    // The minimum scales with the canvas: 16 px on a 540 px wide canvas.
    let half = |size: u32| {
        doc_of(
            540,
            960,
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
                   "size": {size}, "box": {{"x": 45, "y": 400, "w": 450}}}}"##
            )],
        )
    };
    assert!(has(&lint_json(&half(15)), "small_text"));
    assert!(!has(&lint_json(&half(16)), "small_text"));
    // It follows the shorter side, so landscape keeps 32 px at 1080 high.
    let landscape = |size: u32| {
        doc_of(
            1920,
            1080,
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
                   "size": {size}, "box": {{"x": 90, "y": 500, "w": 900}}}}"##
            )],
        )
    };
    assert!(!has(&lint_json(&landscape(48)), "small_text"));
    assert!(has(&lint_json(&landscape(30)), "small_text"));
}

#[test]
fn a_pill_shaped_backdrop_counts_as_cover() {
    let json = doc(&[
        r##"{"type": "rect", "id": "pill", "dur": 3, "fill": "#222222", "radius": 999,
             "box": {"x": 60, "y": 760, "w": 960, "h": 240}}"##,
        r##"{"type": "text", "id": "title", "dur": 3, "text": "Sale", "font": "bold",
             "size": 72, "fill": "#333333", "align": "center", "box": {"x": 140, "y": 830, "w": 800}}"##,
    ]);
    let report = lint_json(&json);
    assert!(has(&report, "low_contrast"), "{report:#?}");
}

// --- reading_speed ---------------------------------------------------------------

#[test]
fn a_dense_caption_cue_is_too_fast() {
    let c = |end: f64| {
        format!(
            r##"{{"type": "captions", "id": "c", "dur": 3, "font": "bold", "size": 48,
               "align": "center", "box": {{"x": 40, "y": 1000, "w": 1000}},
               "cues": [{{"text": "abcdefghij abcdefghij abcdefghij abcdefghij", "start": 0, "end": {end}}}]}}"##
        )
    };
    let fast = lint_json(&doc(&[&c(1.0)]));
    let d = find(&fast, "reading_speed").expect("reading_speed reported");
    assert!(d.message.contains("cue 0"), "{}", d.message);
    assert_eq!(d.category, fastframes_doc::Category::Legibility);
    // 40 graphemes in 3 s is 13.3 per second.
    assert!(!has(&lint_json(&doc(&[&c(3.0)])), "reading_speed"));
}

#[test]
fn one_diagnostic_per_captions_node_names_the_worst_cue() {
    let c = r##"{"type": "captions", "id": "c", "dur": 6, "font": "bold", "size": 48,
        "align": "center", "box": {"x": 40, "y": 1000, "w": 1000},
        "cues": [{"text": "abcdefghij abcdefghij abcdefghij", "start": 0, "end": 1.5},
                 {"text": "abcdefghij abcdefghij abcdefghij abcdefghij", "start": 2, "end": 3}]}"##;
    let report = lint_json(&doc(&[c]));
    let all: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "reading_speed")
        .collect();
    assert_eq!(all.len(), 1);
    assert!(all[0].message.contains("cue 1"), "{}", all[0].message);
}

#[test]
fn a_text_node_counts_non_space_graphemes_over_its_duration() {
    let t = |dur: f64| {
        format!(
            r##"{{"type": "text", "id": "t", "dur": {dur}, "text": "한국어 문장 하나 둘 셋 넷 다섯 여섯",
               "font": "bold", "size": 48, "box": {{"x": 40, "y": 800, "w": 1000}}}}"##
        )
    };
    // 15 non-space graphemes: 15 per second is fine, 30 per second is not.
    assert!(!has(&lint_json(&doc(&[&t(1.0)])), "reading_speed"));
    assert!(has(&lint_json(&doc(&[&t(0.5)])), "reading_speed"));
}

// --- outside_safe_zone -----------------------------------------------------------

const LOW_TEXT: &str = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
    "size": 72, "box": {"x": 90, "y": 1800, "w": 900}}"##;

#[test]
fn text_in_the_bottom_margin_is_outside_the_safe_zone() {
    let json = doc(&[LOW_TEXT]);
    let report = lint_with(
        &json,
        &LintOptions {
            safe_zone: Some(SafeZone::Shorts),
        },
    );
    let d = find(&report, "outside_safe_zone").expect("outside_safe_zone reported");
    assert_eq!(d.category, fastframes_doc::Category::SafeZone);
    assert!(!d.next.is_empty());
    assert!(!has(&lint_json(&json), "outside_safe_zone"));
    assert!(lint_json(&json)
        .skipped
        .iter()
        .all(|s| s.check != "outside_safe_zone"));
}

#[test]
fn each_platform_has_its_own_margins() {
    // The bottom margin starts at 1536 px for Shorts and TikTok (20%) and at
    // 1497.6 px for Reels (22%); this text ends at about 1506 px.
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 1420, "w": 900}}"##;
    let json = doc(&[t]);
    let reels = lint_with(
        &json,
        &LintOptions {
            safe_zone: Some(SafeZone::Reels),
        },
    );
    let shorts = lint_with(
        &json,
        &LintOptions {
            safe_zone: Some(SafeZone::Shorts),
        },
    );
    let tiktok = lint_with(
        &json,
        &LintOptions {
            safe_zone: Some(SafeZone::Tiktok),
        },
    );
    assert!(has(&reels, "outside_safe_zone"));
    assert!(!has(&shorts, "outside_safe_zone"));
    assert!(!has(&tiktok, "outside_safe_zone"));

    let m = safe_zone_margins(SafeZone::Shorts);
    assert_eq!((m.top, m.bottom, m.left, m.right), (0.10, 0.20, 0.04, 0.14));
    let m = safe_zone_margins(SafeZone::Reels);
    assert_eq!((m.top, m.bottom, m.left, m.right), (0.12, 0.22, 0.04, 0.14));
    let m = safe_zone_margins(SafeZone::Tiktok);
    assert_eq!((m.top, m.bottom, m.left, m.right), (0.08, 0.20, 0.04, 0.13));
}

#[test]
fn the_right_margin_applies() {
    // Right margin of Shorts: 14% of 1080 = 151 px; text running to x 1040.
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "align": "right", "box": {"x": 90, "y": 800, "w": 950}}"##;
    let report = lint_with(
        &doc(&[t]),
        &LintOptions {
            safe_zone: Some(SafeZone::Shorts),
        },
    );
    assert!(has(&report, "outside_safe_zone"));
}

#[test]
fn safe_zones_are_skipped_on_other_aspect_ratios() {
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": 90, "y": 900, "w": 900}}"##;
    let report = lint_with(
        &doc_of(1920, 1080, &[t]),
        &LintOptions {
            safe_zone: Some(SafeZone::Shorts),
        },
    );
    assert!(!has(&report, "outside_safe_zone"));
    let s: Vec<_> = report
        .skipped
        .iter()
        .filter(|s| s.check == "outside_safe_zone")
        .collect();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].reason, "safe zones are defined for 9:16 only");
    assert_eq!(s[0].target.as_ref().map(|t| t.id.as_str()), Some("t"));
}

// --- the whole report --------------------------------------------------------------

#[test]
fn a_clean_reference_scene_has_no_diagnostics() {
    let bg = FULL_RECT("#0f172a");
    let caption = r##"{"type": "captions", "id": "cap", "dur": 3, "font": "bold", "size": 56,
        "align": "center", "box": {"x": 90, "y": 1300, "w": 900},
        "cues": [{"text": "A short caption", "start": 0, "end": 1.5},
                 {"text": "And another one", "start": 1.5, "end": 3}]}"##;
    let report = lint_with(
        &doc(&[&bg, TITLE, caption]),
        &LintOptions {
            safe_zone: Some(SafeZone::Shorts),
        },
    );
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    assert!(report.skipped.is_empty(), "{:#?}", report.skipped);
    assert!(report.ok());
}

#[test]
fn output_is_sorted_and_deterministic() {
    let a = r##"{"type": "text", "id": "z", "dur": 2, "text": "Hello", "font": "bold",
        "size": 20, "box": {"x": 900, "y": 800, "w": 400}}"##;
    let b = r##"{"type": "text", "id": "m", "dur": 2, "text": "Hello", "font": "bold",
        "size": 20, "box": {"x": 900, "y": 1000, "w": 400}}"##;
    let json = doc(&[a, b]);
    let one = lint_json(&json);
    let two = lint_json(&json);
    assert_eq!(one, two);
    let key = |d: &Diagnostic| {
        (
            d.at.unwrap_or(0.0),
            d.code.clone(),
            d.target.as_ref().map(|t| t.id.clone()),
        )
    };
    let keys: Vec<_> = one.diagnostics.iter().map(key).collect();
    let mut sorted = keys.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(keys, sorted);
    // One diagnostic per (code, node).
    let mut seen = std::collections::BTreeSet::new();
    for d in &one.diagnostics {
        assert!(
            seen.insert((d.code.clone(), d.target.clone().map(|t| t.id))),
            "{:?}",
            codes(&one)
        );
    }
}

#[test]
fn the_report_serializes_to_the_pinned_json_shape() {
    let report = lint_json(&doc(&[WIDE_TEXT]));
    let v = report.to_json();
    let d = &v["diagnostics"][0];
    assert_eq!(d["severity"], "warning");
    assert_eq!(d["category"], "layout");
    assert_eq!(d["target"]["kind"], "node");
    assert!(d["at"].is_number());
}

// --- Plates of other text ----------------------------------------------------------

fn plate_owner(fill: &str, mode: &str, y: u32) -> String {
    format!(
        r##"{{"type": "text", "id": "owner", "dur": 3, "text": "x", "font": "bold", "size": 72,
           "fill": "#000000", "align": "center", "box": {{"x": 90, "y": {y}, "w": 900}},
           "background": {{"fill": "{fill}", "padding": 300, "mode": "{mode}"}}}}"##
    )
}

const WHITE_ON_PLATE: &str = r##"{"type": "text", "id": "a", "dur": 3, "text": "Hi", "font": "bold",
    "size": 72, "fill": "#ffffff", "align": "center", "box": {"x": 90, "y": 900, "w": 900}}"##;

fn skipped_reason(report: &Report, id: &str) -> Option<String> {
    report
        .skipped
        .iter()
        .find(|s| s.check == "low_contrast" && s.target.as_ref().is_some_and(|t| t.id == id))
        .map(|s| s.reason.clone())
}

fn low_contrast_ids(report: &Report) -> Vec<String> {
    report
        .diagnostics
        .iter()
        .filter(|d| d.code == "low_contrast")
        .filter_map(|d| d.target.as_ref().map(|t| t.id.clone()))
        .collect()
}

#[test]
fn an_opaque_plate_of_other_text_is_the_backdrop() {
    let white = lint_json(&doc(&[
        &plate_owner("#ffffff", "block", 700),
        WHITE_ON_PLATE,
    ]));
    assert_eq!(low_contrast_ids(&white), vec!["a"]);
    let dark = lint_json(&doc(&[
        &plate_owner("#101820", "block", 700),
        WHITE_ON_PLATE,
    ]));
    assert!(!low_contrast_ids(&dark).contains(&"a".to_string()));
    assert_eq!(skipped_reason(&dark, "a"), None);
}

#[test]
fn a_translucent_or_partial_plate_of_other_text_is_skipped() {
    let translucent = lint_json(&doc(&[
        &plate_owner("#ffffff80", "block", 700),
        WHITE_ON_PLATE,
    ]));
    assert!(!low_contrast_ids(&translucent).contains(&"a".to_string()));
    assert_eq!(
        skipped_reason(&translucent, "a").as_deref(),
        Some("backdrop is translucent")
    );
    // Line plates only cover the lines, not the block between them.
    let line = lint_json(&doc(&[
        &plate_owner("#ffffff", "line", 700),
        WHITE_ON_PLATE,
    ]));
    assert!(skipped_reason(&line, "a").is_some_and(|r| r.contains("partially")));
}

#[test]
fn text_over_other_text_is_skipped() {
    let report = lint_json(&doc(&[
        &plate_owner("#101820", "block", 900),
        WHITE_ON_PLATE,
    ]));
    assert_eq!(
        skipped_reason(&report, "a").as_deref(),
        Some("overlaps other text")
    );
    assert!(!low_contrast_ids(&report).contains(&"a".to_string()));
}

// --- Cost ------------------------------------------------------------------------------

#[test]
fn thousands_of_text_nodes_lint_in_bounded_time() {
    // 2700 sequential clips (one at a time) and a group of 300 simultaneous
    // grid cells, 3 of which are covered by another text.
    let seq: Vec<String> = (0..2700)
        .map(|i| {
            format!(
                r##"{{"type": "text", "id": "s{i}", "at": {}.{}, "dur": 0.2, "text": "ok",
                   "font": "bold", "size": 48, "box": {{"x": 400, "y": 1800, "w": 300}}}}"##,
                i / 5,
                (i % 5) * 2
            )
        })
        .collect();
    let mut cells: Vec<String> = (0..300)
        .map(|n| {
            format!(
                r##"{{"type": "text", "id": "g{n}", "dur": 0.5, "text": "a", "font": "bold",
                   "size": 40, "box": {{"x": {}, "y": {}, "w": 60}}}}"##,
                (n % 15) * 72 + 6,
                (n / 15) * 80 + 100
            )
        })
        .collect();
    for n in 0..3 {
        cells.push(format!(
            r##"{{"type": "text", "id": "dup{n}", "dur": 0.5, "text": "a", "font": "bold",
               "size": 40, "box": {{"x": {}, "y": 100, "w": 60}}}}"##,
            n * 72 + 6
        ));
    }
    let group = format!(
        r##"{{"type": "group", "id": "grid", "dur": 0.5, "children": [{}]}}"##,
        cells.join(", ")
    );
    let tracks = format!(
        r##"{{"id": "seq", "clips": [{}]}}, {{"id": "grid", "clips": [{group}]}}"##,
        seq.join(", ")
    );
    let json = format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 1080, "height": 1920, "fps": 30, "background": "#000000"}},
            "assets": {{"fonts": {{"bold": {{"src": "fonts/Pretendard-Bold.otf"}}}}}},
            "tracks": [{tracks}]}}"##
    );
    let (r, _) = Renderer::new(scene(&json), test_fonts()).expect("renderer builds");
    let started = std::time::Instant::now();
    let report = lint(&r, &LintOptions::default());
    let took = started.elapsed();
    assert!(took.as_secs() < 20, "lint took {took:?}");
    let count = |code: &str| report.diagnostics.iter().filter(|d| d.code == code).count();
    assert_eq!(count("text_overlap"), 3, "{:?}", codes(&report));
    assert_eq!(report.diagnostics.len(), 3, "{:?}", codes(&report));
    assert_eq!(report.skipped.len(), 3, "{:#?}", report.skipped);
}

// --- Degenerate durations -----------------------------------------------------------------

#[test]
fn a_one_frame_text_never_reports_infinite_or_nan_speeds() {
    let t = r##"{"type": "text", "id": "t", "dur": 0.0333333, "text": "abcdefghijklmnopqrst",
        "font": "bold", "size": 48, "box": {"x": 40, "y": 800, "w": 1000}}"##;
    let report = lint_json(&doc(&[t]));
    let d = find(&report, "reading_speed").expect("reading_speed reported");
    // 20 graphemes in one frame at 30 fps.
    assert!(d.message.contains("600.0"), "{}", d.message);
    for d in &report.diagnostics {
        assert!(!d.message.contains("inf") && !d.message.contains("NaN"));
    }
}

#[test]
fn a_tiny_caption_cue_is_clamped_to_one_frame() {
    let c = r##"{"type": "captions", "id": "c", "dur": 2, "font": "bold", "size": 48,
        "box": {"x": 40, "y": 1000, "w": 1000},
        "cues": [{"text": "abcdefghijklmnopqrst", "start": 0, "end": 0.001}]}"##;
    let report = lint_json(&doc(&[c]));
    let d = find(&report, "reading_speed").expect("reading_speed reported");
    assert!(d.message.contains("600.0"), "{}", d.message);
}

// --- Fix only when it works -----------------------------------------------------------------

#[test]
fn a_node_larger_than_the_canvas_gets_no_fix() {
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": 0, "y": 800, "w": 1200}}"##;
    let report = lint_json(&doc(&[t]));
    let d = find(&report, "off_canvas").expect("off_canvas reported");
    assert!(d.fix.is_none());
    assert!(d.next.iter().any(|n| n.contains("larger than the canvas")));
    // Too large on one axis blocks the fix for the other too.
    let t = r##"{"type": "text", "id": "t", "dur": 2, "text": "Hello", "font": "bold",
        "size": 72, "box": {"x": 900, "y": 800, "w": 1200}}"##;
    assert!(find(&lint_json(&doc(&[t])), "off_canvas")
        .unwrap()
        .fix
        .is_none());
}

// --- Groups and transforms -------------------------------------------------------------------

#[test]
fn a_group_without_a_box_is_not_off_canvas() {
    let g = r##"{"type": "group", "id": "g", "dur": 2, "children": [
        {"type": "rect", "id": "r", "dur": 2, "fill": "#ff0000",
         "box": {"x": 100, "y": 100, "w": 200, "h": 200}}]}"##;
    let report = lint_json(&doc(&[g]));
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
}

#[test]
fn text_in_a_rotated_group_uses_its_transformed_bounds() {
    // A 1080x1080 group rotated by 90 degrees about its center maps the point
    // (x, y) to (1080 - y, x).
    let group = r##"{"type": "group", "id": "g", "dur": 3,
        "box": {"x": 0, "y": 0, "w": 1080, "h": 1080}, "transform": {"rotate": 90},
        "children": [{"type": "text", "id": "rot_t", "dur": 3, "text": "Hello world",
                      "font": "bold", "size": 72, "box": {"x": 100, "y": 100, "w": 600}}]}"##;
    let plain = |y: u32| {
        format!(
            r##"{{"type": "text", "id": "plain", "dur": 3, "text": "Hi", "font": "bold",
               "size": 72, "box": {{"x": 880, "y": {y}, "w": 150}}}}"##
        )
    };
    // Rotated, the text runs down x 894..980 from y 100; unrotated it would
    // run along y 100..186 and never reach x 880.
    let hit = lint_json(&doc(&[group, &plain(300)]));
    let d = find(&hit, "text_overlap").expect("overlap of the rotated text");
    assert_eq!(d.target.as_ref().map(|t| t.id.as_str()), Some("plain"));
    assert!(!has(&hit, "off_canvas"), "{:#?}", hit.diagnostics);
    let miss = lint_json(&doc(&[group, &plain(700)]));
    assert!(!has(&miss, "text_overlap"), "{:#?}", miss.diagnostics);
}

#[test]
fn text_with_effects_or_blend_is_skipped() {
    let bg = FULL_RECT("#ffffff");
    for (extra, reason) in [
        (
            r#""effects": [{"type": "invert", "amount": 1}]"#,
            "text has effects",
        ),
        (r#""blend": "difference""#, "text has a blend mode"),
    ] {
        let t = TITLE.replace(
            r#""font": "bold","#,
            &format!(r#""font": "bold", {extra},"#),
        );
        let report = lint_json(&doc(&[&bg, &t]));
        assert!(!has(&report, "low_contrast"), "{extra}");
        assert_eq!(report.skipped[0].reason, reason, "{extra}");
    }
    // Inside a group that has effects: the reason names the group.
    let g = format!(
        r#"{{"type": "group", "id": "g", "dur": 3, "effects": [{{"type": "blur", "radius": 2}}], "children": [{TITLE}]}}"#
    );
    let report = lint_json(&doc(&[&bg, &g]));
    assert_eq!(
        report.skipped[0].reason,
        "group \"g\" around the text has effects"
    );
}

#[test]
fn text_in_a_stack_with_a_backdrop_says_the_stack_has_it() {
    let bg = FULL_RECT("#ffffff");
    let s = format!(
        r##"{{"type": "stack", "id": "card", "dur": 3, "fill": "#ffffff20", "backdrop": {{"blur": 8}},
            "box": {{"x": 90, "y": 800}}, "children": [{}]}}"##,
        TITLE.replace(r#", "box": {"x": 90, "y": 800, "w": 900}"#, "")
    );
    let report = lint_json(&doc(&[&bg, &s]));
    let skip = report
        .skipped
        .iter()
        .find(|k| k.check == "low_contrast")
        .expect("skipped");
    assert_eq!(skip.reason, "group \"card\" around the text has a backdrop");
}

#[test]
fn a_backdrop_with_effects_is_skipped() {
    for extra in [
        r#""effects": [{"type": "brightness", "amount": 0.2}]"#,
        r#""blend": "multiply""#,
        r#""backdrop": {"blur": 10}"#,
    ] {
        let bg =
            format!(r##"{{"type": "rect", "id": "bg", "dur": 3, "fill": "#ffffff", {extra}}}"##);
        let report = lint_json(&doc(&[&bg, TITLE]));
        assert!(!has(&report, "low_contrast"), "{extra}");
        assert_eq!(report.skipped[0].reason, "backdrop has effects", "{extra}");
    }
}

#[test]
fn a_blur_reaching_past_the_effect_bound_is_cut_off() {
    // 1080 px wide canvas; the rect starts 1500 px left of it and its blur
    // (device sigma 400, reach about 1200 px) carries content from further
    // out than 750 px onto the canvas.
    let far = r##"{"type": "rect", "id": "far", "dur": 2, "fill": "#ffffff",
        "box": {"x": -2000, "y": 0, "w": 2100, "h": 200},
        "effects": [{"type": "blur", "radius": 200}], "transform": {"scale": 2, "origin": {"x": 0, "y": 0}}}"##;
    let report = lint_json(&doc_of(1080, 1920, &[far]));
    let d = find(&report, "effects_cut_off").expect("effects_cut_off");
    assert_eq!(d.path, "/tracks/0/clips/0");
    assert!(d.message.contains("\"far\""), "{}", d.message);
    assert!(!d.next.is_empty());
    // A blur that stays within the bound, or content that does, is fine.
    let near = r##"{"type": "rect", "id": "near", "dur": 2, "fill": "#ffffff",
        "box": {"x": -600, "y": 0, "w": 700, "h": 200},
        "effects": [{"type": "blur", "radius": 250}]}"##;
    let small = r##"{"type": "rect", "id": "small", "dur": 2, "fill": "#ffffff",
        "box": {"x": -3000, "y": 0, "w": 3100, "h": 200},
        "effects": [{"type": "blur", "radius": 10}]}"##;
    assert!(!has(
        &lint_json(&doc_of(1080, 1920, &[near, small])),
        "effects_cut_off"
    ));
    // An unscaled blur of 250 reaches just past the bound; what it leaves
    // out does not show, so a huge blurred background does not warn.
    let backdrop = r##"{"type": "rect", "id": "bg", "dur": 2, "fill": "#ffffff",
        "box": {"x": -20000, "y": -20000, "w": 40000, "h": 40000},
        "effects": [{"type": "blur", "radius": 250}]}"##;
    assert!(!has(
        &lint_json(&doc_of(1080, 1920, &[backdrop])),
        "effects_cut_off"
    ));
    // Scaled by 1.2 it reaches about 900 px, well past the bound: it warns.
    let scaled = backdrop.replace(r#""effects""#, r#""transform": {"scale": 1.2}, "effects""#);
    assert!(has(
        &lint_json(&doc_of(1080, 1920, &[&scaled])),
        "effects_cut_off"
    ));
}

// --- dash_too_dense -------------------------------------------------------------

#[test]
fn a_dash_pattern_drawn_solid_is_reported() {
    let dense = r##"{"type": "rect", "id": "dots", "dur": 2, "box": {"x": 100, "y": 100, "w": 400, "h": 400},
        "stroke": {"color": "#ffffff", "width": 4, "dash": [0.01]}}"##;
    let report = lint_json(&doc(&[dense]));
    let d = find(&report, "dash_too_dense").expect("dash_too_dense reported");
    assert_eq!(d.path, "/tracks/0/clips/0");
    assert!(d.message.contains("\"dots\""), "{}", d.message);
    assert!(!d.next.is_empty());
    // Coarser dashes, or a trim that leaves little of the stroke, are fine.
    let coarse = dense.replace("[0.01]", "[4, 2]");
    assert!(!has(&lint_json(&doc(&[&coarse])), "dash_too_dense"));
    let trimmed = dense.replace(
        r#""dash": [0.01]"#,
        r#""dash": [0.01], "trim": {"end": 0.01}"#,
    );
    assert!(!has(&lint_json(&doc(&[&trimmed])), "dash_too_dense"));
}

// --- blend_in_transition --------------------------------------------------------

/// A track of two clips, `a` then `b` entering over it with a slide from
/// 0.5 s to 1 s; `extra` goes into `b` (and `a_extra` into `a`).
fn transition_track(a_extra: &str, b_extra: &str) -> String {
    let a = format!(
        r##"{{"id": "a", "type": "rect", "dur": 1, "box": {{"x": 10, "y": 10, "w": 100, "h": 60}},
            "fill": "#ffffff20"{a_extra}}}"##
    );
    let b = format!(
        r##"{{"id": "b", "type": "group", "at": 0.5, "dur": 2, "box": {{"w": 300, "h": 100}},
            "transition": {{"type": "slide", "dur": 0.5}},
            "children": [{{"id": "glass", "type": "rect", "dur": 2,
                "box": {{"x": 150, "y": 10, "w": 100, "h": 60}}, "fill": "#ffffff20"{b_extra}}}]}}"##
    );
    let bg = r##"{"id": "bg", "type": "rect", "dur": 3, "fill": "#c00000"}"##;
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 300, "height": 100, "fps": 30, "background": "#000000"}},
            "tracks": [{{"id": "under", "clips": [{bg}]}}, {{"id": "t", "clips": [{a}, {b}]}}]}}"##
    )
}

#[test]
fn a_backdrop_on_a_track_with_a_transition_is_reported() {
    let r = lint_json(&transition_track("", r#", "backdrop": {"blur": 8}"#));
    let d = find(&r, "blend_in_transition").expect("reported");
    assert_eq!(d.target.as_ref().unwrap().id, "glass");
    assert!(d.message.contains("backdrop"), "{}", d.message);
    // The transition is named by its incoming clip, with its time window.
    assert!(d.message.contains("\"b\""), "{}", d.message);
    assert!(
        d.message.contains("0.50 s") && d.message.contains("1.00 s"),
        "{}",
        d.message
    );
    assert_eq!(d.at, Some(0.5));
    assert!(d.next[0].contains("another track"), "{:?}", d.next);
}

#[test]
fn a_blend_on_the_outgoing_clip_is_reported_too() {
    let r = lint_json(&transition_track(r#", "blend": "multiply""#, ""));
    let d = find(&r, "blend_in_transition").expect("reported");
    assert_eq!(d.target.as_ref().unwrap().id, "a");
    assert!(d.message.contains("multiply"), "{}", d.message);
    let r = lint_json(&transition_track(r#", "blend": "overlay""#, ""));
    let d = find(&r, "blend_in_transition").expect("reported");
    assert!(d.message.contains("an `overlay` blend"), "{}", d.message);
}

#[test]
fn blend_and_backdrop_without_a_transition_are_fine() {
    let clip = r##"{"id": "g", "type": "rect", "dur": 1, "box": {"w": 10, "h": 10},
        "fill": "#ffffff20", "blend": "screen", "backdrop": {"blur": 4}}"##;
    assert!(!has(&lint_json(&doc(&[clip])), "blend_in_transition"));
    // A normal blend and no backdrop on the transition track: nothing to say.
    assert!(!has(
        &lint_json(&transition_track("", "")),
        "blend_in_transition"
    ));
}

#[test]
fn a_node_that_ends_before_the_transition_is_fine() {
    // `early` ends at 1 s; the transition into `d` runs from 2.5 s to 3 s.
    let two = r##"{"format": "fastframes", "version": 1,
        "canvas": {"width": 300, "height": 100, "fps": 30, "background": "#000000"},
        "tracks": [{"id": "t", "clips": [
            {"id": "early", "type": "rect", "dur": 1, "box": {"w": 10, "h": 10}, "fill": "#ffffff20",
             "backdrop": {"blur": 8}},
            {"id": "c", "type": "rect", "at": 1, "dur": 2, "fill": "#000"},
            {"id": "d", "type": "rect", "at": 2.5, "dur": 1, "fill": "#fff",
             "transition": {"type": "crossfade", "dur": 0.5}}]}]}"##;
    assert!(!has(&lint_json(two), "blend_in_transition"));
}

// --- repeat_too_heavy -----------------------------------------------------------

/// A repeat of `count` copies of a `w` x `h` rect with a blur of `radius`.
fn blurred_copies(count: u32, w: u32, h: u32, radius: u32) -> String {
    format!(
        r##"{{"type": "repeat", "id": "rp", "dur": 1, "count": {count}, "offset": {{"x": 1}},
            "children": [{{"id": "k", "type": "rect", "dur": 1, "box": {{"w": {w}, "h": {h}}},
                "fill": "#ff000010", "effects": [{{"type": "blur", "radius": {radius}}}]}}]}}"##
    )
}

#[test]
fn many_copies_with_effects_are_reported() {
    // 1000 full-canvas blurred copies: billions of layer pixels a frame.
    let r = lint_json(&doc(&[&blurred_copies(1000, 1080, 1920, 40)]));
    let d = find(&r, "repeat_too_heavy").expect("reported");
    assert_eq!(d.target.as_ref().unwrap().id, "rp");
    assert!(d.message.contains("1000 copies"), "{}", d.message);
    assert!(d.message.contains("\"k\""), "{}", d.message);
    assert!(d.next[0].contains("fewer copies"), "{:?}", d.next);
    // 30 such copies (about 85 million layer pixels) are past the line too.
    assert!(has(
        &lint_json(&doc(&[&blurred_copies(30, 1080, 1920, 40)])),
        "repeat_too_heavy"
    ));
}

#[test]
fn a_few_copies_or_small_ones_are_fine() {
    for clip in [
        blurred_copies(10, 1080, 1920, 40),
        blurred_copies(1000, 50, 50, 10),
        // Copies without effects are not layers of their own.
        blurred_copies(1000, 1080, 1920, 40)
            .replace(r#", "effects": [{"type": "blur", "radius": 40}]"#, ""),
    ] {
        let r = lint_json(&doc(&[&clip]));
        assert!(!has(&r, "repeat_too_heavy"), "{clip}: {:#?}", r.diagnostics);
    }
}

#[test]
fn a_heavy_repeat_inside_another_is_reported_once() {
    let inner = blurred_copies(20, 1080, 1920, 40);
    let outer = format!(
        r#"{{"type": "repeat", "id": "outer", "dur": 1, "count": 3, "children": [{inner}]}}"#
    );
    let r = lint_json(&doc(&[&outer]));
    let found: Vec<_> = r
        .diagnostics
        .iter()
        .filter(|d| d.code == "repeat_too_heavy")
        .collect();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].target.as_ref().unwrap().id, "outer");
    assert!(
        found[0].message.contains("60 copies"),
        "{}",
        found[0].message
    );
}
