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
