mod common;

use common::*;
use fastframes_doc::{
    AnimValue, BindInputs, Easing, Fps, Prop, SFill, SKind, Severity, Ticks, TICKS_PER_SECOND,
};
use serde_json::{json, Value};

fn ok(raw: &Value) -> fastframes_doc::Scene {
    ok_with(raw, &MemLoader::default())
}

fn ok_with(raw: &Value, loader: &MemLoader) -> fastframes_doc::Scene {
    let (scene, report) = build_with(raw, loader);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    scene.expect("scene")
}

fn fails(raw: &Value, code: &str) -> fastframes_doc::Diagnostic {
    fails_with(raw, code, &MemLoader::default())
}

fn fails_with(raw: &Value, code: &str, loader: &MemLoader) -> fastframes_doc::Diagnostic {
    let (scene, report) = build_with(raw, loader);
    assert!(scene.is_none(), "a scene must not be built for {code}");
    assert!(!report.ok());
    let d = diag(&report, code).clone();
    assert_eq!(d.severity, Severity::Error);
    d
}

// --- time resolution -----------------------------------------------------------

#[test]
fn anchor_end_minus_offset_resolves_in_ticks() {
    let scene = ok(&doc(vec![
        rect("a", json!(0), 3.0),
        rect("b", json!("a.end - 0.5"), 1.0),
    ]));
    assert_eq!(node(&scene, "b").start, secs(2.5));
    assert_eq!(node(&scene, "b").end, secs(3.5));
    assert_eq!(secs(2.5), Ticks(2_500 * TICKS_PER_SECOND / 1000));
    assert_eq!(scene.duration, secs(3.5));
    assert_eq!(scene.frames, 105);
}

#[test]
fn group_children_are_relative_to_the_group_but_scene_times_are_absolute() {
    let scene = ok(&doc(vec![json!({
        "type": "group", "id": "g", "at": 2, "dur": 5, "children": [
            {"type": "rect", "id": "a", "at": 0, "dur": 1, "fill": "#fff"},
            {"type": "rect", "id": "b", "at": "a.end", "dur": 1, "fill": "#fff"},
            {"type": "rect", "id": "c", "at": 0.5, "end": 4, "fill": "#fff"}
        ]
    })]));
    assert_eq!(node(&scene, "a").start, secs(2.0));
    assert_eq!(node(&scene, "b").start, secs(3.0));
    assert_eq!(node(&scene, "b").end, secs(4.0));
    // a numeric `end` is relative to the parent, like `at`
    assert_eq!(node(&scene, "c").start, secs(2.5));
    assert_eq!(node(&scene, "c").end, secs(6.0));
}

#[test]
fn markers_and_percent_anchors_resolve() {
    let mut raw = doc(vec![
        rect("a", json!(1), 4.0),
        rect("b", json!("@cta"), 1.0),
        rect("c", json!("a.at(50%)"), 1.0),
        rect("d", json!("@late + 0.5"), 1.0),
    ]);
    raw["markers"] = json!({"cta": 2.5, "late": "a.end"});
    let scene = ok(&raw);
    assert_eq!(node(&scene, "b").start, secs(2.5));
    assert_eq!(node(&scene, "c").start, secs(3.0));
    assert_eq!(node(&scene, "d").start, secs(5.5));
}

#[test]
fn anchors_are_frame_snapped() {
    let scene = ok(&doc(vec![rect("a", json!(0.01), 1.0)]));
    // 0.01 s is a third of a frame at 30 fps
    assert_eq!(node(&scene, "a").start, Ticks(0));
    assert_eq!(node(&scene, "a").end, secs(1.0));
    let scene = ok(&doc(vec![rect("a", json!(0.02), 1.0)]));
    assert_eq!(
        node(&scene, "a").start,
        Fps { num: 30, den: 1 }.snap(secs(0.02))
    );
    assert_eq!(node(&scene, "a").start, secs(1.0 / 30.0));
}

#[test]
fn anchor_cycle_names_both_ids() {
    let raw = doc(vec![
        rect("x", json!("y.end"), 1.0),
        rect("y", json!("x.end"), 1.0),
        rect("z", json!(0), 1.0),
    ]);
    let d = fails(&raw, "anchor_cycle");
    assert!(
        d.message.contains('x') && d.message.contains('y'),
        "{}",
        d.message
    );
    assert!(!d.message.contains("\"z\""));
    assert!(d.path.starts_with("/tracks/"), "{}", d.path);
}

#[test]
fn self_anchor_is_a_cycle() {
    fails(&doc(vec![rect("x", json!("x.end"), 1.0)]), "anchor_cycle");
}

#[test]
fn unresolved_anchor_and_unknown_marker() {
    let d = fails(
        &doc(vec![rect("a", json!("ghost.end"), 1.0)]),
        "unresolved_anchor",
    );
    assert!(d.message.contains("ghost"));
    assert_eq!(d.path, "/tracks/0/clips/0/at");
    fails(&doc(vec![rect("a", json!("@nope"), 1.0)]), "unknown_marker");
}

#[test]
fn bad_time_expression_is_reported() {
    let d = fails(
        &doc(vec![rect("a", json!("a.finish"), 1.0)]),
        "invalid_time",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/at");
    fails(&doc(vec![rect("a", json!(-1), 1.0)]), "invalid_time");
}

#[test]
fn word_anchors_resolve_from_inline_cues() {
    let raw = doc(vec![
        json!({"type": "captions", "id": "cap", "at": 1, "dur": 4, "font": "main", "size": 40,
            "cues": [{"text": "오늘 출시", "start": 0, "end": 2,
                "words": [{"text": "오늘", "start": 0.0, "end": 0.9}, {"text": "출시", "start": 1.0, "end": 1.8}]}]}),
        rect("r", json!("cap.word(\"출시\").start"), 1.0),
        rect("s", json!("cap.word(\"출시\").end + 0.2"), 1.0),
    ]);
    let scene = ok(&raw);
    assert_eq!(node(&scene, "r").start, secs(2.0));
    assert_eq!(node(&scene, "s").start, secs(3.0));
    let SKind::Captions(c) = &node(&scene, "cap").kind else {
        panic!("not captions")
    };
    // cue times are relative to the node start
    assert_eq!(c.cues[0].words[1].start, secs(1.0));
    assert_eq!(c.cues[0].end, secs(2.0));
}

#[test]
fn word_anchors_report_ambiguity_and_absence() {
    let cap = json!({"type": "captions", "id": "cap", "dur": 4, "font": "main", "size": 40,
        "cues": [{"text": "go go", "start": 0, "end": 2,
            "words": [{"text": "go", "start": 0.0, "end": 0.9}, {"text": "go", "start": 1.0, "end": 1.8}]}]});
    let d = fails(
        &doc(vec![
            cap.clone(),
            rect("r", json!("cap.word(\"go\").start"), 1.0),
        ]),
        "ambiguous_word",
    );
    assert!(d.message.contains("go"));
    let scene = ok(&doc(vec![
        cap.clone(),
        rect("r", json!("cap.word(\"go\", 2).start"), 1.0),
    ]));
    assert_eq!(node(&scene, "r").start, secs(1.0));
    fails(
        &doc(vec![
            cap.clone(),
            rect("r", json!("cap.word(\"stop\").start"), 1.0),
        ]),
        "word_not_found",
    );
    fails(
        &doc(vec![
            cap,
            rect("r", json!("cap.word(\"go\", 3).start"), 1.0),
        ]),
        "word_not_found",
    );
    fails(
        &doc(vec![
            rect("a", json!(0), 1.0),
            rect("r", json!("a.word(\"x\").start"), 1.0),
        ]),
        "unresolved_anchor",
    );
}

#[test]
fn durations_must_be_given_and_positive() {
    fails(
        &doc(vec![rect("a", json!(0), 0.0)]),
        "non_positive_duration",
    );
    fails(
        &doc(vec![rect("a", json!(0), -1.0)]),
        "non_positive_duration",
    );
    // shorter than one frame at 30 fps
    fails(
        &doc(vec![rect("a", json!(0), 0.01)]),
        "non_positive_duration",
    );
    fails(
        &doc(vec![json!({"type": "rect", "id": "a", "fill": "#fff"})]),
        "missing_duration",
    );
    fails(
        &doc(vec![
            json!({"type": "rect", "id": "a", "at": 2, "end": 1, "fill": "#fff"}),
        ]),
        "non_positive_duration",
    );
    fails(
        &doc(vec![
            json!({"type": "rect", "id": "a", "dur": 1, "end": 2, "fill": "#fff"}),
        ]),
        "duration_conflict",
    );
}

#[test]
fn video_without_duration_uses_trim_and_speed() {
    let loader = MemLoader::default().with_media("a.mp4", 10.0);
    let scene = ok_with(
        &doc(vec![
            json!({"type": "video", "id": "v", "src": "a.mp4", "trim": {"in": 2}, "speed": 2}),
        ]),
        &loader,
    );
    // (10 - 2) / 2
    assert_eq!(node(&scene, "v").end, secs(4.0));
    let SKind::Video(v) = &node(&scene, "v").kind else {
        panic!()
    };
    assert_eq!(v.trim_in, secs(2.0));
    assert_eq!(v.speed, 2.0);
    assert_eq!(v.source_duration, Some(secs(10.0)));
    assert!(!v.muted);

    let scene = ok_with(
        &doc(vec![
            json!({"type": "video", "id": "v", "src": "a.mp4", "trim": {"in": 1, "out": 4}}),
        ]),
        &loader,
    );
    assert_eq!(node(&scene, "v").end, secs(3.0));
    // an explicit out needs no known media length
    let scene = ok(&doc(vec![
        json!({"type": "video", "id": "v", "src": "x.mp4", "trim": {"in": 1, "out": 4}}),
    ]));
    assert_eq!(node(&scene, "v").end, secs(3.0));
    fails(
        &doc(vec![
            json!({"type": "video", "id": "v", "src": "unknown.mp4"}),
        ]),
        "missing_duration",
    );
}

#[test]
fn trim_and_clip_length_are_checked_against_the_media() {
    let loader = MemLoader::default().with_media("a.mp4", 10.0);
    let video = |extra: Value| {
        let mut v = json!({"type": "video", "id": "v", "src": "a.mp4", "dur": 2});
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        doc(vec![v])
    };
    fails_with(
        &video(json!({"trim": {"out": 11}})),
        "trim_out_of_range",
        &loader,
    );
    fails_with(
        &video(json!({"trim": {"in": 12}})),
        "trim_out_of_range",
        &loader,
    );
    fails_with(
        &video(json!({"trim": {"in": 3, "out": 3}})),
        "trim_out_of_range",
        &loader,
    );
    fails_with(
        &video(json!({"trim": {"in": -1}})),
        "trim_out_of_range",
        &loader,
    );
    // clip longer than the remaining source
    fails_with(
        &video(json!({"trim": {"in": 9}})),
        "video_too_short",
        &loader,
    );
    fails_with(
        &video(json!({"dur": 6, "speed": 2})),
        "video_too_short",
        &loader,
    );
    ok_with(&video(json!({"dur": 5, "speed": 2})), &loader);
    let d = fails_with(&video(json!({"speed": 0})), "invalid_value", &loader);
    assert!(d.path.ends_with("/speed"), "{}", d.path);
}

#[test]
fn a_clip_fits_when_its_last_frame_samples_inside_the_source() {
    // 1 s of video at a 30 fps canvas: 30 frames fit, 31 do not.
    let loader = MemLoader::default().with_media("a.mp4", 1.0);
    let video = |dur: Value| {
        doc(vec![
            json!({"type": "video", "id": "v", "src": "a.mp4", "dur": dur}),
        ])
    };
    ok_with(&video(json!(1.0)), &loader);
    fails_with(&video(json!(31.0 / 30.0)), "video_too_short", &loader);
    // Without `dur` the clip takes the source length, snapped up to the
    // NTSC frame grid (30 frames = 1.001 s): it still fits.
    let mut raw = doc(vec![json!({"type": "video", "id": "v", "src": "a.mp4"})]);
    raw["canvas"]["fps"] = json!({"num": 30000, "den": 1001});
    ok_with(&raw, &loader);
    assert!(fastframes_doc::media_runs_out(0.0, 1.0, 1.0, 1.0));
    assert!(!fastframes_doc::media_runs_out(0.0, 0.99, 1.0, 1.0));
}

#[test]
fn audio_longer_than_its_source_is_a_warning_and_still_builds() {
    let loader = MemLoader::default().with_media("a.wav", 2.0);
    let audio = json!({"type": "audio", "id": "music", "src": "a.wav", "dur": 3});
    let (scene, report) = build_with(&doc(vec![audio]), &loader);
    assert!(scene.is_some(), "{:#?}", report.diagnostics);
    assert!(report.ok());
    let d = diag(&report, "audio_shorter_than_clip");
    assert_eq!(d.severity, Severity::Warning);
    assert!(d.message.contains("music"), "{}", d.message);
    // An audio clip that fits gets no warning.
    let audio = json!({"type": "audio", "id": "music", "src": "a.wav", "dur": 2});
    let (_, report) = build_with(&doc(vec![audio]), &loader);
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
}

#[test]
fn unsupported_frame_rates_are_errors() {
    let mut raw = doc(vec![rect("a", json!(0), 1.0)]);
    raw["canvas"]["fps"] = json!({"num": 0, "den": 1});
    fails(&raw, "fps_not_supported");
    raw["canvas"]["fps"] = json!(29.97);
    let scene = ok(&raw);
    assert_eq!(
        scene.canvas.fps,
        Fps {
            num: 30000,
            den: 1001
        }
    );
    for bad in [json!(11), json!(13), json!({"num": 11, "den": 2})] {
        raw["canvas"]["fps"] = bad;
        fails(&raw, "fps_not_supported");
    }
    // The rational form has the same 1000 fps ceiling as the number form,
    // and a rate that is not positive is described as such.
    raw["canvas"]["fps"] = json!({"num": 705_600_000u32, "den": 1});
    fails(&raw, "fps_not_supported");
    raw["canvas"]["fps"] = json!(-30);
    let (_, report) = build(&raw);
    let d = diag(&report, "fps_not_supported");
    assert!(d.message.contains("above 0"), "{}", d.message);
    assert!(d.message.contains("-30"), "{}", d.message);
    // 25/2 and 7/3 divide the tick grid exactly, so they are accepted
    raw["canvas"]["fps"] = json!(12.5);
    assert_eq!(ok(&raw).canvas.fps, Fps { num: 25, den: 2 });
    raw["canvas"]["fps"] = json!({"num": 7, "den": 3});
    assert_eq!(ok(&raw).canvas.fps, Fps { num: 7, den: 3 });
    raw["canvas"]["fps"] = json!({"num": 60000, "den": 1001});
    assert_eq!(
        ok(&raw).canvas.fps,
        Fps {
            num: 60000,
            den: 1001
        }
    );
}

// --- semantic checks -----------------------------------------------------------

#[test]
fn clips_on_one_track_may_not_overlap_without_a_transition() {
    let raw = doc1(vec![rect("a", json!(0), 3.0), rect("b", json!(2.5), 2.0)]);
    let d = fails(&raw, "clip_overlap");
    assert!(d.message.contains('a') && d.message.contains('b'));
    // touching clips are fine
    ok(&doc1(vec![
        rect("a", json!(0), 3.0),
        rect("b", json!(3), 2.0),
    ]));
    // the same times on different tracks are fine
    let mut two = doc(vec![rect("a", json!(0), 3.0)]);
    two["tracks"].as_array_mut().unwrap().push(json!({
        "id": "other", "clips": [rect("b", json!(1), 3.0)]
    }));
    ok(&two);
}

#[test]
fn transitions_must_match_the_overlap_in_ticks() {
    let with_transition = |dur: f64| {
        let mut b = rect("b", json!(2.5), 2.0);
        b["transition"] = json!({"type": "crossfade", "dur": dur});
        doc1(vec![rect("a", json!(0), 3.0), b])
    };
    let d = fails(&with_transition(0.4), "transition_overlap_mismatch");
    assert!(d.path.ends_with("/transition"), "{}", d.path);
    let scene = ok(&with_transition(0.5));
    let t = node(&scene, "b").transition.as_ref().unwrap();
    assert_eq!(t.dur, secs(0.5));
    // a transition with nothing to overlap
    let mut lone = rect("a", json!(0), 3.0);
    lone["transition"] = json!({"type": "crossfade", "dur": 0.5});
    fails(&doc1(vec![lone]), "transition_overlap_mismatch");
}

#[test]
fn transitions_are_only_allowed_on_track_clips() {
    let mut child = json!({"type": "rect", "id": "a", "at": 0, "dur": 1, "fill": "#fff"});
    child["transition"] = json!({"type": "crossfade", "dur": 0.5});
    let raw = doc(vec![json!({
        "type": "group", "id": "g", "at": 0, "dur": 2, "children": [child]
    })]);
    let d = fails(&raw, "transition_not_top_level");
    assert_eq!(d.target.as_ref().unwrap().id, "a");
    assert!(d.path.ends_with("/transition"), "{}", d.path);
}

#[test]
fn caption_words_must_match_the_cue_text() {
    let caps = |text: &str, words: Value| {
        doc(vec![
            json!({"type": "captions", "id": "c", "dur": 3, "font": "main", "size": 40,
            "cues": [{"text": text, "start": 0, "end": 2, "words": words}]}),
        ])
    };
    let two =
        json!([{"text": "one", "start": 0, "end": 0.5}, {"text": "two", "start": 0.5, "end": 1}]);
    // matching words, also across extra whitespace
    ok(&caps("one two", two.clone()));
    ok(&caps("  one \n two ", two.clone()));
    // different spelling, count or order
    let d = fails(&caps("one too", two.clone()), "caption_words_mismatch");
    assert_eq!(d.path, "/tracks/0/clips/0/cues/0");
    assert_eq!(d.target.as_ref().unwrap().id, "c");
    assert!(!d.next.is_empty());
    fails(
        &caps("one two three", two.clone()),
        "caption_words_mismatch",
    );
    fails(&caps("one", two.clone()), "caption_words_mismatch");
    fails(&caps("two one", two), "caption_words_mismatch");
    // a cue without words is not checked
    ok(&caps("anything at all", json!(null)));
}

#[test]
fn children_may_not_extend_past_the_parent() {
    let raw = doc(vec![json!({
        "type": "group", "id": "g", "at": 1, "dur": 2, "children": [
            {"type": "rect", "id": "a", "at": 0, "dur": 3, "fill": "#fff"}
        ]
    })]);
    let d = fails(&raw, "child_outside_parent");
    assert_eq!(d.target.as_ref().unwrap().id, "a");
    let raw = doc(vec![json!({
        "type": "group", "id": "g", "at": 1, "dur": 2, "children": [
            {"type": "rect", "id": "a", "at": "@early", "dur": 1, "fill": "#fff"}
        ]
    })]);
    let mut raw = raw;
    raw["markers"] = json!({"early": 0.5});
    fails(&raw, "child_outside_parent");
}

#[test]
fn ids_are_unique_across_the_scene() {
    let raw = doc(vec![
        rect("a", json!(0), 1.0),
        json!({"type": "group", "id": "g", "dur": 1, "children": [rect("a", json!(0), 1.0)]}),
    ]);
    let d = fails(&raw, "duplicate_id");
    assert_eq!(d.target.as_ref().unwrap().id, "a");
    let mut raw = doc(vec![rect("a", json!(0), 1.0)]);
    raw["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "track-0", "clips": []}));
    let d = fails(&raw, "duplicate_id");
    assert_eq!(d.target.as_ref().unwrap().kind, "track");
    fails(&doc(vec![rect("not valid", json!(0), 1.0)]), "invalid_id");
    fails(&doc(vec![rect("a/b", json!(0), 1.0)]), "invalid_id");
}

#[test]
fn fonts_must_be_declared() {
    let text = |font: &str| json!({"type": "text", "id": "t", "dur": 1, "text": "hi", "font": font, "size": 40});
    ok(&doc(vec![text("main")]));
    let d = fails(&doc(vec![text("nope")]), "unknown_font");
    assert_eq!(d.path, "/tracks/0/clips/0/font");
    let mut t = text("main");
    t["fallback"] = json!(["main", "cjk"]);
    let d = fails(&doc(vec![t]), "unknown_font");
    assert_eq!(d.path, "/tracks/0/clips/0/fallback/1");
}

#[test]
fn colors_and_path_data_are_validated() {
    let d = fails(
        &doc(vec![
            json!({"type": "rect", "id": "a", "dur": 1, "fill": "red"}),
        ]),
        "invalid_color",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/fill");
    fails(
        &doc(vec![json!({"type": "rect", "id": "a", "dur": 1,
            "stroke": {"color": "#12", "width": 1}})]),
        "invalid_color",
    );
    let mut raw = doc(vec![rect("a", json!(0), 1.0)]);
    raw["canvas"]["background"] = json!("#12345");
    fails(&raw, "invalid_color");

    for (d, good) in [
        ("M0 0 L10 10 Z", true),
        (
            "M0,0 l10,10 h5 v-5 c1 2 3 4 5 6 s1 2 3 4 q1 2 3 4 t5 6 a5 5 0 1 0 10 10z",
            true,
        ),
        ("m0 0 10 10 20-5", true),
        ("M.5.5L1e2-3", true),
        ("M0 0 a5 5 0 10.5.5", true),
        ("", false),
        ("L0 0", false),
        ("M0", false),
        ("M0 0 X1 1", false),
        ("M0 0 L1", false),
        ("M0 0 Z 5", false),
        ("M0 0 L1 1,", false),
        ("M0 0 a5 5 0 2 0 1 1", false),
        ("M 0 0 L 1 e 1", false),
    ] {
        let raw = doc(vec![
            json!({"type": "path", "id": "p", "dur": 1, "d": d, "fill": "#fff"}),
        ]);
        let (scene, report) = build(&raw);
        if good {
            assert!(report.ok(), "{d:?}: {:#?}", report.diagnostics);
            assert!(scene.is_some());
        } else {
            assert_eq!(code_list(&report), ["invalid_path_data"], "{d:?}");
            assert_eq!(report.diagnostics[0].path, "/tracks/0/clips/0/d");
        }
    }
    // clip paths are checked too
    fails(
        &doc(vec![
            json!({"type": "rect", "id": "a", "dur": 1, "fill": "#fff",
            "clip": {"type": "path", "d": "nonsense"}}),
        ]),
        "invalid_path_data",
    );
}

#[test]
fn degenerate_geometry_is_accepted_or_reported_never_a_panic() {
    ok(&doc(vec![
        json!({"type": "rect", "id": "a", "dur": 1, "fill": "#fff",
        "box": {"x": 0, "y": 0, "w": 0, "h": 0}, "transform": {"scale": 0}}),
    ]));
    ok(&doc(vec![
        json!({"type": "text", "id": "t", "dur": 1, "text": "", "font": "main", "size": 20}),
    ]));
    fails(
        &doc(vec![
            json!({"type": "rect", "id": "a", "dur": 1, "box": {"w": -1}}),
        ]),
        "invalid_value",
    );
    fails(
        &doc(vec![
            json!({"type": "rect", "id": "a", "dur": 1, "opacity": 1.5}),
        ]),
        "invalid_value",
    );
    fails(
        &doc(vec![
            json!({"type": "text", "id": "t", "dur": 1, "text": "x", "font": "main", "size": 0}),
        ]),
        "invalid_value",
    );
    let (scene, report) = build(&doc(vec![]));
    let scene = scene.expect("an empty scene is built");
    assert_eq!(scene.frames, 0);
    assert_eq!(report.warnings(), 1);
    assert_eq!(report.diagnostics[0].code, "empty_scene");
}

/// `letter_spacing` runs from minus half the size to 10 times the size, on
/// the node and on a span (against the span's own size).
#[test]
fn letter_spacing_is_bounded_by_the_size() {
    let text = |spacing: f64, span: Value| {
        doc(vec![
            json!({"type": "text", "id": "t", "dur": 1, "font": "main", "size": 20,
            "letter_spacing": spacing, "spans": [{"text": "x"}, span]}),
        ])
    };
    ok(&text(-10.0, json!({"text": "y", "letter_spacing": 200})));
    ok(&text(
        200.0,
        json!({"text": "y", "size": 40, "letter_spacing": -20}),
    ));
    let d = fails(&text(-500.0, json!({"text": "y"})), "invalid_value");
    assert_eq!(d.path, "/tracks/0/clips/0/letter_spacing");
    assert!(d.message.contains("from -10 to 200 px"), "{}", d.message);
    let d = fails(
        &text(0.0, json!({"text": "y", "letter_spacing": 201})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/spans/1/letter_spacing");
    let d = fails(
        &text(
            0.0,
            json!({"text": "y", "size": "0.5x", "letter_spacing": -6}),
        ),
        "invalid_value",
    );
    assert!(d.message.contains("from -5 to 100 px"), "{}", d.message);
    // The node's value, inherited by a smaller span, is checked against it.
    let d = fails(
        &text(-10.0, json!({"text": "y", "size": 10})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/spans/1/size");
    assert!(d.message.contains("the node's"), "{}", d.message);
    assert!(d.message.contains("from -5 to 100 px"), "{}", d.message);
    // Its own value wins.
    ok(&text(
        -10.0,
        json!({"text": "y", "size": 10, "letter_spacing": -5}),
    ));
}

#[test]
fn nesting_is_bounded() {
    fn nested(depth: usize) -> Value {
        let mut node = json!({"type": "rect", "id": "leaf", "dur": 1, "fill": "#fff"});
        for i in 0..depth {
            node = json!({"type": "group", "id": format!("g{i}"), "dur": 1, "children": [node]});
        }
        node
    }
    ok(&doc(vec![nested(32)]));
    fails(&doc(vec![nested(33)]), "nesting_too_deep");
    fails(&doc(vec![nested(40)]), "nesting_too_deep");
}

// --- scene content -------------------------------------------------------------

#[test]
fn scene_carries_resolved_properties() {
    let raw = json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 1080, "height": 1920, "fps": {"num": 30000, "den": 1001}, "background": "#101010"},
        "assets": {"fonts": {"main": {"src": "fonts/main.ttf"}}},
        "inputs": {"title": {"type": "text", "default": "Hello"}},
        "tracks": [{"id": "main", "clips": [
            {"type": "rect", "id": "bg", "dur": 5,
             "box": {"x": 1, "y": 2, "w": 300, "h": 200},
             "fill": {"type": "linear", "from": [0, 0], "to": [1, 1],
                      "stops": [{"offset": 0, "color": "#000"}, {"offset": 1, "color": "#33445566"}]},
             "stroke": {"color": "#fff", "width": 2}, "radius": 12,
             "shadow": {"dx": 0, "dy": 4, "blur": 8, "color": "#00000080"},
             "transform": {"translate": {"x": 1, "y": 2}, "scale": {"x": 1, "y": 2}, "rotate": 3},
             "opacity": 0.9,
             "clip": {"type": "rect", "x": 0, "y": 0, "w": 100, "h": 100, "radius": 8}},
            {"type": "text", "id": "t", "at": 5, "dur": 2, "text": "$title", "font": "main", "size": 96,
             "align": "center", "valign": "middle", "overflow": "shrink", "min_size": 40,
             "background": {"fill": "#000", "padding": 8, "radius": 4, "mode": "line"},
             "stagger": {"unit": "word", "each": 0.1,
                "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.3}]}}
        ]}]
    });
    let scene = ok(&raw);
    assert_eq!(scene.canvas.width, 1080);
    assert_eq!(scene.canvas.background, [16, 16, 16, 255]);
    assert_eq!(scene.fonts["main"], "fonts/main.ttf");
    assert!(scene.inputs.contains_key("title"));
    assert_eq!(scene.tracks[0].id, "main");
    assert_eq!(scene.duration, scene.canvas.fps.snap(secs(7.0)));

    let bg = node(&scene, "bg");
    assert_eq!(bg.pointer, "/tracks/0/clips/0");
    assert_eq!(bg.common.boxx.x, 1.0);
    assert_eq!(bg.common.boxx.w, Some(300.0));
    assert_eq!(bg.common.transform.scale, [1.0, 2.0]);
    assert_eq!(bg.common.transform.translate, [1.0, 2.0]);
    assert_eq!(bg.common.transform.origin, [0.5, 0.5]);
    assert_eq!(bg.common.opacity, 0.9);
    assert!(bg.common.clip.is_some());
    let SKind::Rect {
        fill,
        stroke,
        radius,
        shadow,
    } = &bg.kind
    else {
        panic!()
    };
    let Some(SFill::Linear { stops, .. }) = fill else {
        panic!("{fill:?}")
    };
    assert_eq!(stops[1].color, [0x33, 0x44, 0x55, 0x66]);
    assert_eq!(stroke.as_ref().unwrap().width, 2.0);
    assert_eq!(*radius, 12.0);
    assert_eq!(shadow.as_ref().unwrap().color, [0, 0, 0, 0x80]);

    let t = node(&scene, "t");
    let SKind::Text(text) = &t.kind else { panic!() };
    assert_eq!(text.text, "Hello");
    assert_eq!(text.props.font, "main");
    assert_eq!(text.props.size, 96.0);
    assert_eq!(text.props.fill, [255, 255, 255, 255]);
    assert_eq!(text.props.line_height, 1.2);
    assert_eq!(text.props.min_size, Some(40.0));
    let st = text.stagger.as_ref().unwrap();
    assert_eq!(st.each, secs(0.1));
    assert_eq!(st.anims[0].keys.len(), 2);
}

#[test]
fn shorthand_animations_lower_to_two_keys() {
    let raw = doc(vec![json!({
        "type": "rect", "id": "a", "at": 1, "dur": 4, "fill": "#fff", "opacity": 0.5,
        "animate": [
            {"prop": "opacity", "to": 1, "dur": 0.5, "ease": "out-cubic"},
            {"prop": "transform.translate.x", "from": 10, "to": 0, "at": "end - 1", "dur": 1},
            {"prop": "fill", "from": "#000", "to": "#ff0000", "at": 1.5, "dur": 1, "ease": "spring"},
            {"prop": "box.y", "keyframes": [
                {"t": 0, "value": 5}, {"t": 2, "value": 9, "ease": "steps(3)"}, {"t": 4, "value": 1}]}
        ]
    })]);
    let scene = ok(&raw);
    let a = node(&scene, "a");
    assert_eq!(a.common.anims.len(), 4);
    let op = &a.common.anims[0];
    assert_eq!(op.prop, Prop::Opacity);
    // `from` omitted: the static value
    assert_eq!(op.keys[0].t, Ticks(0));
    assert_eq!(op.keys[0].value, AnimValue::Number(0.5));
    assert_eq!(op.keys[1].t, secs(0.5));
    assert_eq!(op.keys[1].value, AnimValue::Number(1.0));
    assert!(matches!(op.keys[1].ease, Easing::Ease(..)));
    let tx = &a.common.anims[1];
    assert_eq!(tx.keys[0].t, secs(3.0));
    assert_eq!(tx.keys[1].t, secs(4.0));
    let fill = &a.common.anims[2];
    assert_eq!(fill.keys[0].value, AnimValue::Color([0, 0, 0, 255]));
    assert_eq!(fill.keys[1].value, AnimValue::Color([255, 0, 0, 255]));
    assert!(matches!(fill.keys[1].ease, Easing::Spring { .. }));
    let ky = &a.common.anims[3];
    assert_eq!(ky.keys.len(), 3);
    assert_eq!(ky.keys[1].t, secs(2.0));
    assert_eq!(ky.keys[1].ease, Easing::Steps(3));
    assert_eq!(ky.keys[0].ease, Easing::Linear);
}

#[test]
fn keyframes_must_be_sorted_and_inside_the_node() {
    let anim = |a: Value| {
        doc(vec![
            json!({"type": "rect", "id": "a", "dur": 2, "fill": "#fff", "animate": [a]}),
        ])
    };
    let kf = |keys: Value| json!({"prop": "opacity", "keyframes": keys});
    ok(&anim(kf(
        json!([{"t": 0, "value": 0}, {"t": 2, "value": 1}]),
    )));
    for bad in [
        anim(kf(json!([{"t": 1, "value": 0}, {"t": 0.5, "value": 1}]))),
        anim(kf(json!([{"t": 0, "value": 0}, {"t": 2.5, "value": 1}]))),
        anim(kf(json!([{"t": -1, "value": 0}]))),
        anim(kf(json!([]))),
        anim(kf(json!([{"t": 0, "value": "#fff"}]))),
        anim(json!({"prop": "opacity", "to": 1, "at": 1.5, "dur": 1})),
        anim(json!({"prop": "opacity", "to": 1, "at": "end - 3", "dur": 1})),
        anim(json!({"prop": "opacity", "to": 1, "dur": 0})),
        anim(json!({"prop": "box.w", "to": 100, "dur": 1})),
        anim(json!({"prop": "opacity", "to": 1, "dur": 1, "ease": "wobble"})),
        anim(json!({"prop": "opacity", "to": 1, "dur": 1, "ease": "cubic-bezier(2,0,0,1)"})),
        anim(json!({"prop": "opacity", "to": 1, "dur": 1, "ease": "steps(0)"})),
        anim(json!({"prop": "opacity", "to": 1, "dur": 1, "ease": {"type": "spring", "mass": 0}})),
        anim(json!({"prop": "opacity", "to": 5, "dur": 1})),
    ] {
        let (scene, report) = build(&bad);
        assert!(scene.is_none());
        assert_eq!(code_list(&report), ["invalid_keyframes"], "{bad}");
        assert!(report.diagnostics[0]
            .path
            .starts_with("/tracks/0/clips/0/animate/0"));
    }
}

#[test]
fn animations_must_suit_the_node_type() {
    let anim = |node: Value, prop: &str, to: Value| {
        let mut n = node;
        n["animate"] = json!([{"prop": prop, "to": to, "dur": 1, "from": if prop == "fill" || prop == "shadow.color" { json!("#000") } else { json!(0) }}]);
        doc(vec![n])
    };
    let rect = json!({"type": "rect", "id": "a", "dur": 2, "fill": "#fff"});
    let img = json!({"type": "image", "id": "a", "dur": 2, "src": "a.png"});
    let text = json!({"type": "text", "id": "a", "dur": 2, "text": "x", "font": "main", "size": 9});
    for (n, prop, to) in [
        (rect.clone(), "size", json!(3)),
        (rect.clone(), "clip.x", json!(3)),
        (rect.clone(), "shadow.blur", json!(3)),
        (img.clone(), "fill", json!("#fff")),
        (img.clone(), "size", json!(3)),
        (text.clone(), "radius", json!(3)),
        (text.clone(), "clip.w", json!(3)),
    ] {
        let d = fails(&anim(n.clone(), prop, to), "invalid_anim_prop");
        assert_eq!(d.path, "/tracks/0/clips/0/animate/0/prop", "{n} {prop}");
    }
    ok(&anim(rect.clone(), "radius", json!(3)));
    ok(&anim(rect, "fill", json!("#fff")));
    ok(&anim(img, "radius", json!(3)));
    ok(&anim(text.clone(), "size", json!(30)));
    ok(&anim(text, "opacity", json!(1)));
    // a gradient cannot be animated, and clip/shadow animations need the static shape
    let grad = json!({"type": "rect", "id": "a", "dur": 2,
        "fill": {"type": "radial", "center": [0.5, 0.5], "radius": 0.5,
                 "stops": [{"offset": 0, "color": "#fff"}, {"offset": 1, "color": "#000"}]}});
    fails(&anim(grad, "fill", json!("#fff")), "invalid_anim_prop");
    let mut shadowed = json!({"type": "rect", "id": "a", "dur": 2, "fill": "#fff",
        "shadow": {"dx": 0, "dy": 0, "blur": 4, "color": "#000"}});
    ok(&anim(shadowed.clone(), "shadow.blur", json!(8)));
    shadowed["clip"] = json!({"type": "ellipse"});
    fails(
        &anim(shadowed.clone(), "clip.radius", json!(1)),
        "invalid_anim_prop",
    );
    shadowed["clip"] = json!({"type": "rect", "w": 5, "h": 5});
    ok(&anim(shadowed, "clip.radius", json!(1)));
}

#[test]
fn stagger_animations_allow_only_opacity_and_transform() {
    let stagger = |prop: &str| {
        doc(vec![
            json!({"type": "text", "id": "t", "dur": 2, "text": "ab", "font": "main", "size": 20,
            "stagger": {"unit": "char", "each": 0.1,
                "animate": [{"prop": prop, "from": 0, "to": 1, "dur": 0.2}]}}),
        ])
    };
    ok(&stagger("opacity"));
    ok(&stagger("transform.translate.y"));
    let d = fails(&stagger("size"), "invalid_anim_prop");
    assert_eq!(d.path, "/tracks/0/clips/0/stagger/animate/0/prop");
    fails(&stagger("fill"), "invalid_anim_prop");
}

#[test]
fn caption_cues_load_from_files_and_are_validated() {
    let cues = json!([
        {"text": "one two", "start": 0, "end": 1,
         "words": [{"text": "one", "start": 0, "end": 0.5}, {"text": "two", "start": 0.5, "end": 1}]},
        {"text": "three", "start": 1.5, "end": 2.5}
    ]);
    let loader = MemLoader::default().with_file("cues.json", &cues);
    let caps = |src: &str| {
        doc(vec![
            json!({"type": "captions", "id": "c", "dur": 3, "font": "main", "size": 40,
            "cues": {"src": src}, "active": {"fill": "#ff0", "scale": 1.1}}),
        ])
    };
    let scene = ok_with(&caps("cues.json"), &loader);
    let SKind::Captions(c) = &node(&scene, "c").kind else {
        panic!()
    };
    assert_eq!(c.cues.len(), 2);
    assert_eq!(c.cues[1].start, secs(1.5));
    assert!(c.cues[1].words.is_empty());
    assert_eq!(c.active.as_ref().unwrap().fill, Some([255, 255, 0, 255]));
    assert_eq!(c.active.as_ref().unwrap().scale, Some(1.1));
    assert_eq!(c.props.font, "main");

    let d = fails_with(&caps("missing.json"), "cues_not_found", &loader);
    assert_eq!(d.path, "/tracks/0/clips/0/cues/src");

    let broken = |cues: Value| {
        let l = MemLoader::default().with_file("bad.json", &cues);
        fails_with(&caps("bad.json"), "invalid_cues", &l)
    };
    broken(json!([{"text": "a", "start": 1, "end": 2}, {"text": "b", "start": 1.5, "end": 3}]));
    broken(json!([{"text": "b", "start": 3, "end": 4}, {"text": "a", "start": 1, "end": 2}]));
    broken(json!([{"text": "a", "start": 2, "end": 1}]));
    broken(json!([{"text": "a", "start": 0, "end": 1,
        "words": [{"text": "a", "start": 0.5, "end": 1.5}]}]));
    broken(json!({"not": "an array"}));
    broken(json!([{"text": "a", "start": 0, "end": 1, "extra": 1}]));
    let l = MemLoader::default().with_file("bad.json", &json!([]));
    ok_with(&caps("bad.json"), &l);
    let mut l = MemLoader::default();
    l.files.insert("bad.json".into(), b"{oops".to_vec());
    fails_with(&caps("bad.json"), "invalid_cues", &l);

    // inline cues are checked as well
    fails(
        &doc(vec![
            json!({"type": "captions", "id": "c", "dur": 3, "font": "main", "size": 40,
            "cues": [{"text": "a", "start": 2, "end": 1}]}),
        ]),
        "invalid_cues",
    );
    // a cue running past the node is only a warning
    let (scene, report) = build(&doc(vec![
        json!({"type": "captions", "id": "c", "dur": 1, "font": "main", "size": 40,
            "cues": [{"text": "a", "start": 0, "end": 2}]}),
    ]));
    assert!(scene.is_some());
    assert_eq!(code_list(&report), ["cue_outside_node"]);
}

#[test]
fn media_nodes_are_lowered() {
    let loader = MemLoader::default()
        .with_media("a.mp3", 30.0)
        .with_media("a.mp4", 4.0);
    let scene = ok_with(
        &doc(vec![
            json!({"type": "audio", "id": "m", "dur": 10, "src": "a.mp3", "volume": 0.5,
                "fade_in": 1, "fade_out": 2, "trim": {"in": 5}}),
            json!({"type": "image", "id": "i", "at": 10, "dur": 1, "src": "a.png", "radius": 6}),
            json!({"type": "video", "id": "v", "at": 11, "src": "a.mp4", "fit": "contain",
                "volume": 0.8, "muted": true}),
            json!({"type": "external", "id": "e", "at": 15, "dur": 1, "provider": "chart",
                "params": {"a": 1}}),
        ]),
        &loader,
    );
    let SKind::Audio(a) = &node(&scene, "m").kind else {
        panic!()
    };
    assert_eq!(a.trim_in, secs(5.0));
    assert_eq!(a.fade_in, secs(1.0));
    assert_eq!(a.fade_out, secs(2.0));
    assert_eq!(a.volume, 0.5);
    assert_eq!(a.source_duration, Some(secs(30.0)));
    let SKind::Image { src, radius, .. } = &node(&scene, "i").kind else {
        panic!()
    };
    assert_eq!((src.as_str(), *radius), ("a.png", 6.0));
    let SKind::Video(v) = &node(&scene, "v").kind else {
        panic!()
    };
    assert!(v.muted);
    assert_eq!(v.fit, fastframes_doc::Fit::Contain);
    let SKind::External { provider, .. } = &node(&scene, "e").kind else {
        panic!()
    };
    assert_eq!(provider, "chart");
    // fades that do not fit
    fails_with(
        &doc(vec![
            json!({"type": "audio", "id": "m", "dur": 2, "src": "a.mp3",
            "fade_in": 1.5, "fade_out": 1}),
        ]),
        "invalid_value",
        &loader,
    );
}

#[test]
fn structural_errors_stop_the_build_with_pointers_and_targets() {
    let raw = json!({"format": "fastframes", "version": 1,
        "canvas": {"width": 10, "height": 10, "fps": 30},
        "tracks": [{"id": "t", "clips": [{"type": "rect", "id": "a", "dur": 1, "sparkle": true}]}]});
    let d = fails(&raw, "unknown_field");
    assert_eq!(d.path, "/tracks/0/clips/0/sparkle");
}

#[test]
fn inputs_are_bound_and_checked() {
    let raw = json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 100, "height": 100, "fps": 30},
        "assets": {"fonts": {"main": {"src": "m.ttf"}}},
        "inputs": {"title": {"type": "text", "default": "Hi"}, "pt": {"type": "number", "min": 10, "max": 100, "default": 20}},
        "tracks": [{"id": "t", "clips": [
            {"type": "text", "id": "a", "dur": 1, "text": "$title", "font": "main", "size": "$pt"}]}]
    });
    let supply = |pairs: &[(&str, Value)]| {
        let mut b = BindInputs::default();
        for (k, v) in pairs {
            b.inputs.insert((*k).to_string(), v.clone());
        }
        fastframes_doc::build_scene(&raw, &b, &MemLoader::default())
    };
    let (scene, report) = supply(&[("title", json!("Yo")), ("pt", json!(50))]);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    let scene = scene.unwrap();
    let SKind::Text(t) = &node(&scene, "a").kind else {
        panic!()
    };
    assert_eq!((t.text.as_str(), t.props.size), ("Yo", 50.0));
    let (scene, report) = supply(&[("pt", json!(500))]);
    assert!(scene.is_none());
    assert_eq!(
        diag(&report, "invalid_input").target.as_ref().unwrap().kind,
        "input"
    );
    let (_, report) = supply(&[("title", json!(5))]);
    diag(&report, "invalid_input");
    let (_, report) = supply(&[("ghost", json!(5))]);
    diag(&report, "unknown_input");
}

#[test]
fn every_diagnostic_has_a_pointer_a_target_and_a_next_step() {
    let raw = json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 100, "height": 100, "fps": 30, "background": "nope"},
        "markers": {"m": "ghost.end"},
        "components": {"c": {"ref": "missing@1"}},
        "tracks": [{"id": "t", "clips": [
            {"type": "rect", "id": "a", "at": "@zip", "dur": 0, "fill": "bad"},
            {"type": "rect", "id": "a", "dur": 1, "fill": "#fff", "animate": [{"prop": "size", "to": 1, "dur": 1}]},
            {"type": "text", "id": "t1", "dur": 1, "text": "x", "font": "zzz", "size": 4},
            {"type": "component", "id": "c1", "dur": 1, "use": "c"},
            {"type": "component", "id": "c2", "dur": 1, "use": "undeclared"},
            {"type": "path", "id": "p", "dur": 1, "d": "x"},
            {"type": "group", "id": "g", "dur": 1, "children": [{"type": "rect", "id": "gc", "dur": 5}]}
        ]}]
    });
    let (scene, report) = build(&raw);
    assert!(scene.is_none());
    assert!(report.errors() >= 9, "{:#?}", report.diagnostics);
    for d in &report.diagnostics {
        assert!(d.path.starts_with('/') || d.path.is_empty(), "{d:?}");
        assert!(d.target.is_some(), "no target: {d:?}");
        assert!(!d.next.is_empty(), "no next: {d:?}");
        assert!(!d.message.is_empty());
        if d.target.as_ref().unwrap().kind == "node" {
            assert!(!d.path.is_empty(), "{d:?}");
        }
    }
    let codes = code_list(&report);
    for want in [
        "invalid_color",
        "unknown_marker",
        "non_positive_duration",
        "duplicate_id",
        "invalid_anim_prop",
        "unknown_font",
        "component_not_found",
        "unknown_component",
        "invalid_path_data",
        "unresolved_anchor",
    ] {
        assert!(codes.contains(&want), "missing {want} in {codes:?}");
    }
}

#[test]
fn long_anchor_chains_do_not_recurse() {
    let n = 20_000;
    let clips: Vec<Value> = (0..n)
        .map(|i| {
            let at = if i == 0 {
                json!(0)
            } else {
                json!(format!("n{}.end", i - 1))
            };
            json!({"type": "rect", "id": format!("n{i}"), "at": at, "dur": 0.1, "fill": "#fff"})
        })
        .collect();
    let mut raw = doc(vec![]);
    raw["tracks"] = json!([{"id": "t", "clips": clips}]);
    let scene = ok(&raw);
    assert_eq!(scene.tracks[0].nodes.len(), n);
    assert_eq!(scene.frames, (n as u64) * 3);
}

#[test]
fn marker_cycles_are_reported_on_the_marker() {
    let mut raw = doc(vec![rect("a", json!("@one"), 1.0)]);
    raw["markers"] = json!({"one": "@two", "two": "@one + 1"});
    let d = fails(&raw, "anchor_cycle");
    assert!(
        d.message.contains("@one") && d.message.contains("@two"),
        "{}",
        d.message
    );
    assert_eq!(d.target.as_ref().unwrap().kind, "marker");
    assert!(d.path.starts_with("/markers/"));
}

#[test]
fn self_is_only_meaningful_inside_components() {
    fails(
        &doc(vec![rect("a", json!("self.end"), 1.0)]),
        "unresolved_anchor",
    );
}

#[test]
fn absurd_numbers_are_errors_not_panics() {
    let nodes = |at: Value, dur: Value| {
        doc(vec![
            json!({"type": "rect", "id": "a", "at": at, "dur": dur, "fill": "#fff",
            "animate": [{"prop": "opacity", "to": 1, "at": 1e300, "dur": 1e300}]}),
        ])
    };
    for raw in [
        nodes(json!(1e300), json!(1)),
        nodes(json!(0), json!(1e300)),
        nodes(json!("a.end + 1e300"), json!(1)),
        nodes(json!(0), json!(f64::MAX)),
        nodes(json!(1e18), json!(1e18)),
    ] {
        let (scene, report) = build(&raw);
        assert!(scene.is_none());
        assert!(!report.ok());
    }
    let kf = doc(vec![
        json!({"type": "rect", "id": "a", "dur": 1, "fill": "#fff",
        "animate": [{"prop": "opacity", "keyframes": [{"t": 1e300, "value": 1}]}]}),
    ]);
    let report = build(&kf).1;
    let d = diag(&report, "invalid_keyframes");
    // The time is written in exponent form, not as 300 digits.
    assert!(d.message.contains("1e300 s"), "{}", d.message);
    assert!(d.message.len() < 120, "{}", d.message);
    let back = doc(vec![
        json!({"type": "rect", "id": "a", "dur": 1, "fill": "#fff",
        "animate": [{"prop": "opacity", "keyframes": [{"t": 0.5, "value": 1}, {"t": 1e-9, "value": 0}]}]}),
    ]);
    let report = build(&back).1;
    let d = diag(&report, "invalid_keyframes");
    assert!(d.message.contains("1e-9 s"), "{}", d.message);
    let clip = doc(vec![
        json!({"type": "video", "id": "v", "src": "a.mp4", "speed": 1e-300, "dur": 1e300}),
    ]);
    assert!(build(&clip).0.is_none());
    // chains of large offsets saturate instead of overflowing
    let clips: Vec<Value> = (0..40)
        .map(|i| {
            let at = if i == 0 {
                json!(0)
            } else {
                json!(format!("n{}.end + 999999", i - 1))
            };
            json!({"type": "rect", "id": format!("n{i}"), "at": at, "dur": 999999, "fill": "#fff"})
        })
        .collect();
    let mut raw = doc(vec![]);
    raw["tracks"] = json!([{"id": "t", "clips": clips}]);
    let (scene, _) = build(&raw);
    assert!(scene.is_some());
}

#[test]
fn unresolvable_media_speeds_and_lengths_are_reported() {
    let d = fails(
        &doc(vec![
            json!({"type": "video", "id": "v", "src": "a.mp4", "speed": 1e-320, "trim": {"out": 5}}),
        ]),
        "invalid_value",
    );
    assert!(d.path.ends_with("/speed"), "{}", d.path);
    let loader = MemLoader::default().with_media("z.mp4", 0.0);
    let d = fails_with(
        &doc(vec![json!({"type": "video", "id": "v", "src": "z.mp4"})]),
        "invalid_value",
        &loader,
    );
    assert!(d.message.contains("zero length"), "{}", d.message);
    assert!(d.path.ends_with("/src"));
    let (_, report) = build_with(
        &doc(vec![json!({"type": "video", "id": "v", "src": "z.mp4"})]),
        &loader,
    );
    assert!(!code_list(&report).contains(&"missing_duration"));
}

#[test]
fn keyframe_errors_name_the_node() {
    let raw = doc(vec![
        json!({"type": "rect", "id": "boxy", "dur": 1, "fill": "#fff",
        "animate": [{"prop": "opacity", "keyframes": []}]}),
    ]);
    assert!(fails(&raw, "invalid_keyframes").message.contains("boxy"));
}

#[test]
fn style_filled_fields_are_annotated_in_late_diagnostics() {
    let mut raw = doc(vec![
        json!({"type": "rect", "id": "a", "dur": 1, "style": "s"}),
    ]);
    raw["styles"] = json!({"s": {"fill": "$tokens.c"}});
    raw["tokens"] = json!({"c": "nope"});
    let d = fails(&raw, "invalid_color");
    assert!(d.message.contains("(from $tokens.c)"), "{}", d.message);
}

#[test]
fn playback_speed_is_bounded() {
    for kind in ["video", "audio"] {
        let with = |speed: f64| {
            doc(vec![
                json!({"type": kind, "id": "m", "src": "a.mp4", "dur": 1, "speed": speed}),
            ])
        };
        for bad in [0.0, -1.0, 0.005, 101.0, 1e30] {
            let d = fails(&with(bad), "invalid_value");
            assert!(d.path.ends_with("/speed"), "{}", d.path);
            assert!(!d.next.is_empty());
        }
        ok(&with(0.01));
        ok(&with(100.0));
    }
}

#[test]
fn reserved_and_unusable_names_are_rejected() {
    let base = doc(vec![rect("a", json!(0), 1.0)]);
    let mut raw = base.clone();
    raw["inputs"] = json!({"tokens": {"type": "text", "default": "x"}});
    fails(&raw, "invalid_value");
    let mut raw = base.clone();
    raw["inputs"] = json!({"my input": {"type": "text", "default": "x"}});
    fails(&raw, "invalid_value");
    let mut raw = base.clone();
    raw["markers"] = json!({"bad name!": 1});
    fails(&raw, "invalid_id");
    let mut raw = base.clone();
    raw["tracks"][0]["id"] = json!("");
    fails(&raw, "invalid_id");
    let mut raw = base.clone();
    raw["tracks"][0]["clips"][0]["id"] = json!("self");
    fails(&raw, "invalid_id");
}

#[test]
fn input_declaration_fields_that_do_not_apply_are_rejected() {
    let base = doc(vec![rect("a", json!(0), 1.0)]);
    for decl in [
        json!({"type": "number", "default": 1, "options": ["a"]}),
        json!({"type": "text", "default": "x", "min": 1}),
        json!({"type": "enum", "default": "x"}),
        json!({"type": "number", "default": 1, "min": 5, "max": 2}),
    ] {
        let mut raw = base.clone();
        raw["inputs"] = json!({"v": decl.clone()});
        let (_, report) = build(&raw);
        assert!(
            code_list(&report).contains(&"invalid_value"),
            "{decl}: {:?}",
            report.diagnostics
        );
    }
    let mut raw = base.clone();
    raw["inputs"] = json!({"v": {"type": "enum", "default": "x", "options": ["x", "y"]},
                           "n": {"type": "duration", "default": 1, "min": 0, "max": 9}});
    ok(&raw);
}

#[test]
fn huge_invalid_times_are_printed_short() {
    let raw = doc(vec![rect("a", json!(1e308), 1.0)]);
    let (_, report) = build(&raw);
    let d = diag(&report, "invalid_time");
    assert!(d.message.len() < 120, "{}", d.message);
}

#[test]
fn a_clip_whose_incoming_and_outgoing_transitions_overlap_is_rejected() {
    let clip = |id: &str, at: f64, dur: f64, tr: Option<f64>| {
        let mut c = json!({"type": "rect", "id": id, "at": at, "dur": dur, "fill": "#fff"});
        if let Some(t) = tr {
            c["transition"] = json!({"type": "crossfade", "dur": t});
        }
        c
    };
    // x 0-3, a 2.5-3.1 (in 0.5), b 2.6-4.6 (in 0.5): a's window 2.5..3.0
    // and b's window 2.6..3.1 run at the same time.
    let raw = doc1(vec![
        clip("x", 0.0, 3.0, None),
        clip("a", 2.5, 0.6, Some(0.5)),
        clip("b", 2.6, 2.0, Some(0.5)),
    ]);
    let d = fails(&raw, "overlapping_transitions");
    assert_eq!(d.target.as_ref().unwrap().id, "b");
    assert!(d.message.contains("\"a\""), "{}", d.message);

    // Back to back windows are fine: a's window ends where b's starts.
    let raw = doc1(vec![
        clip("x", 0.0, 3.0, None),
        clip("a", 2.5, 1.0, Some(0.5)),
        clip("b", 3.0, 2.0, Some(0.5)),
    ]);
    ok(&raw);
}

// --- effects, blend and backdrop ------------------------------------------------

fn fx(extra: Value) -> Value {
    let mut r = json!({"type": "rect", "id": "r", "dur": 1, "fill": "#fff"});
    for (k, v) in extra.as_object().unwrap() {
        r[k] = v.clone();
    }
    doc(vec![r])
}

#[test]
fn effects_lower_to_the_scene() {
    use fastframes_doc::{Blend, SBackdrop, SEffect, SShadow};
    let scene = ok(&fx(json!({
        "effects": [{"type": "blur", "radius": 8},
                    {"type": "drop_shadow", "dx": 0, "dy": 8, "blur": 24, "color": "#00000080"}],
        "blend": "color-dodge",
        "backdrop": {"blur": 20}
    })));
    let c = &node(&scene, "r").common;
    assert_eq!(
        c.effects,
        vec![
            SEffect::Blur(8.0),
            SEffect::DropShadow(SShadow {
                dx: 0.0,
                dy: 8.0,
                blur: 24.0,
                color: [0, 0, 0, 128]
            })
        ]
    );
    assert_eq!(c.blend, Blend::ColorDodge);
    assert_eq!(
        c.backdrop,
        Some(SBackdrop {
            blur: 20.0,
            brightness: 1.0,
            saturate: 1.0
        })
    );
    // Defaults.
    let plain = ok(&fx(json!({})));
    let c = &node(&plain, "r").common;
    assert!(c.effects.is_empty());
    assert_eq!(c.blend, Blend::Normal);
    assert_eq!(c.backdrop, None);
}

#[test]
fn effect_values_out_of_range_are_invalid() {
    let d = fails(
        &fx(json!({"effects": [{"type": "blur", "radius": 300}]})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/effects/0/radius");
    assert!(!d.next.is_empty());
    for (effect, path) in [
        (json!({"type": "brightness", "amount": 10.5}), "amount"),
        (json!({"type": "grayscale", "amount": 1.5}), "amount"),
        (json!({"type": "invert", "amount": -0.1}), "amount"),
        (
            json!({"type": "drop_shadow", "dx": 0, "dy": 0, "blur": 251, "color": "#000"}),
            "blur",
        ),
    ] {
        let d = fails(&fx(json!({"effects": [effect]})), "invalid_value");
        assert_eq!(d.path, format!("/tracks/0/clips/0/effects/0/{path}"));
    }
    let d = fails(
        &fx(json!({"backdrop": {"blur": 10, "saturate": 11}})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/backdrop/saturate");
    let d = fails(
        &fx(
            json!({"effects": [{"type": "drop_shadow", "dx": 0, "dy": 0, "blur": 1, "color": "red"}]}),
        ),
        "invalid_color",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/effects/0/color");
    // Extremes of the ranges are fine.
    ok(&fx(
        json!({"effects": [{"type": "blur", "radius": 250}, {"type": "brightness", "amount": 10},
                              {"type": "hue_rotate", "deg": -720}]}),
    ));
}

#[test]
fn backdrop_needs_a_shape() {
    let raw = doc(vec![json!({
        "type": "text", "id": "t", "dur": 1, "text": "Hi", "font": "main", "size": 40,
        "box": {"w": 100}, "backdrop": {"blur": 10}
    })]);
    let d = fails(&raw, "backdrop_needs_shape");
    assert_eq!(d.path, "/tracks/0/clips/0/backdrop");
    assert!(!d.next.is_empty());
    for shape in [
        json!({"type": "ellipse", "id": "e", "dur": 1, "fill": "#fff", "backdrop": {"blur": 4}}),
        json!({"type": "path", "id": "p", "dur": 1, "d": "M0 0 L10 0 L10 10 Z", "backdrop": {"blur": 4}}),
    ] {
        ok(&doc(vec![shape]));
    }
}

#[test]
fn effects_on_audio_are_not_applicable() {
    let loader = MemLoader::default().with_media("a.wav", 5.0);
    let raw = doc(vec![json!({
        "type": "audio", "id": "a", "src": "a.wav", "dur": 1,
        "effects": [{"type": "blur", "radius": 1}], "blend": "screen"
    })]);
    let d = fails_with(&raw, "field_not_applicable", &loader);
    assert_eq!(d.path, "/tracks/0/clips/0/effects");
    assert!(!d.next.is_empty());
    assert_eq!(
        d.fix,
        Some(vec![
            json!({"op": "set", "id": "a", "path": "effects", "value": null})
        ])
    );
    let (_, report) = build_with(&raw, &loader);
    assert_eq!(
        code_list(&report)
            .iter()
            .filter(|c| **c == "field_not_applicable")
            .count(),
        2
    );
}

#[test]
fn effect_props_must_match_the_effect() {
    let anim = |prop: &str, to: Value| json!([{"prop": prop, "to": to, "dur": 1}]);
    let d = fails(
        &fx(json!({"effects": [{"type": "blur", "radius": 4}],
                   "animate": anim("effects.0.amount", json!(0.5))})),
        "invalid_anim_prop",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/animate/0/prop");
    assert!(d.message.contains("blur"), "{}", d.message);
    let d = fails(
        &fx(json!({"effects": [{"type": "blur", "radius": 4}],
                   "animate": anim("effects.1.radius", json!(1))})),
        "invalid_anim_prop",
    );
    assert!(d.message.contains("effect 1"), "{}", d.message);
    fails(
        &fx(json!({"animate": anim("backdrop.blur", json!(1))})),
        "invalid_anim_prop",
    );

    let scene = ok(&fx(json!({
        "effects": [{"type": "brightness", "amount": 1},
                    {"type": "drop_shadow", "dx": 0, "dy": 0, "blur": 4, "color": "#000"}],
        "backdrop": {"blur": 2},
        "animate": [anim("effects.0.amount", json!(2))[0].clone(),
                    anim("effects.1.color", json!("#ff0000"))[0].clone(),
                    anim("backdrop.saturate", json!(3))[0].clone()]
    })));
    let anims = &node(&scene, "r").common.anims;
    assert_eq!(anims.len(), 3);
    // `from` defaults to the static value.
    assert_eq!(anims[0].keys[0].value, AnimValue::Number(1.0));
    assert_eq!(anims[1].keys[0].value, AnimValue::Color([0, 0, 0, 255]));
    assert_eq!(anims[1].keys[1].value, AnimValue::Color([255, 0, 0, 255]));
    assert_eq!(anims[2].keys[0].value, AnimValue::Number(1.0));
}

#[test]
fn animated_effect_values_must_be_in_range() {
    let d = fails(
        &fx(json!({"effects": [{"type": "grayscale", "amount": 0}],
                   "animate": [{"prop": "effects.0.amount", "to": 2, "dur": 1}]})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/animate/0/to");
    let d = fails(
        &fx(json!({"backdrop": {"blur": 2},
                   "animate": [{"prop": "backdrop.blur", "keyframes": [{"t": 0, "value": 0}, {"t": 1, "value": 300}]}]})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/animate/0/keyframes/1/value");
}

#[test]
fn overrides_reach_into_effects() {
    use fastframes_doc::{Override, SEffect};
    let raw = fx(json!({"effects": [{"type": "blur", "radius": 8}]}));
    let extra = BindInputs {
        overrides: vec![Override {
            id: "r".into(),
            set: [("effects.0.radius".to_string(), json!(4))]
                .into_iter()
                .collect(),
        }],
        ..BindInputs::default()
    };
    let (scene, report) = fastframes_doc::build_scene(&raw, &extra, &MemLoader::default());
    assert!(report.ok(), "{:#?}", report.diagnostics);
    assert_eq!(
        node(&scene.unwrap(), "r").common.effects,
        vec![SEffect::Blur(4.0)]
    );
}

#[test]
fn effect_offsets_and_angles_are_bounded() {
    let d = fails(
        &fx(
            json!({"effects": [{"type": "drop_shadow", "dx": 1e300, "dy": 0, "blur": 0, "color": "#000"}]}),
        ),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/effects/0/dx");
    assert!(d.message.contains("too large"), "{}", d.message);
    assert!(d.message.contains("1e300"), "{}", d.message);
    assert!(d.message.contains("1e6"), "{}", d.message);
    assert!(d.message.len() < 200, "{}", d.message);
    // Animated values obey the same limit.
    let d = fails(
        &fx(json!({"effects": [{"type": "hue_rotate", "deg": 0}],
                   "animate": [{"prop": "effects.0.deg", "to": 2e6, "dur": 1}]})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/animate/0/to");
    assert!(d.message.contains("2e6"), "{}", d.message);
    fails(
        &fx(
            json!({"effects": [{"type": "drop_shadow", "dx": 0, "dy": 0, "blur": 0, "color": "#000"}],
                   "animate": [{"prop": "effects.0.dy", "from": -2e6, "to": 0, "dur": 1}]}),
        ),
        "invalid_value",
    );
    ok(&fx(json!({"effects": [{"type": "hue_rotate", "deg": 0}],
                  "animate": [{"prop": "effects.0.deg", "to": 720, "dur": 1}]})));
}

// --- html layers -------------------------------------------------------------------

fn html(extra: Value) -> Value {
    let mut node = json!({"type": "html", "id": "page", "dur": 2, "src": "page.html",
                          "box": {"x": 0, "y": 0, "w": 1080, "h": 1920}});
    for (k, v) in extra.as_object().unwrap() {
        node[k] = v.clone();
    }
    doc(vec![node])
}

#[test]
fn html_nodes_lower_with_defaults() {
    use fastframes_doc::{Fit, HtmlSeek};
    let scene = ok(&html(json!({})));
    let SKind::Html(h) = &scene.tracks[0].nodes[0].kind else {
        panic!("html")
    };
    assert_eq!(h.src, "page.html");
    assert_eq!(h.vars, json!({}));
    assert_eq!(h.viewport, None);
    assert!(h.transparent);
    assert_eq!(h.seek, HtmlSeek::Auto);
    assert_eq!(h.fit, Fit::Fill);

    let scene = ok(&html(
        json!({"src": "intro/", "viewport": {"w": 4096, "h": 1},
        "transparent": false, "seek": "function", "fit": "cover", "vars": {"a": [1, 2]}}),
    ));
    let SKind::Html(h) = &scene.tracks[0].nodes[0].kind else {
        panic!("html")
    };
    assert_eq!(h.src, "intro/index.html");
    assert_eq!(h.viewport, Some([4096, 1]));
    assert!(!h.transparent);
    assert_eq!(h.seek, HtmlSeek::Function);
    assert_eq!(h.fit, Fit::Cover);
    assert_eq!(h.vars, json!({"a": [1, 2]}));
    for src in ["a.HTM", "b.Html", "c/d.htm"] {
        ok(&html(json!({"src": src})));
    }
}

#[test]
fn html_needs_a_duration() {
    let mut raw = html(json!({}));
    raw["tracks"][0]["clips"][0]
        .as_object_mut()
        .unwrap()
        .remove("dur");
    let d = fails(&raw, "missing_duration");
    assert!(!d.next.is_empty());
}

#[test]
fn html_src_must_be_an_html_file_or_a_directory() {
    for src in ["page.txt", "page.html.png", "", "page"] {
        let d = fails(&html(json!({"src": src})), "invalid_value");
        assert_eq!(d.path, "/tracks/0/clips/0/src", "{src}");
        assert!(d.message.contains(".html"), "{}", d.message);
        assert!(!d.next.is_empty());
    }
}

#[test]
fn html_viewport_and_vars_are_checked() {
    for (w, h) in [(0, 10), (10, 0), (4097, 10), (10, 5000)] {
        let d = fails(
            &html(json!({"viewport": {"w": w, "h": h}})),
            "invalid_value",
        );
        assert!(
            d.path.starts_with("/tracks/0/clips/0/viewport/"),
            "{}",
            d.path
        );
    }
    fails(&html(json!({"viewport": {"w": 10}})), "missing_field");
    fails(&html(json!({"vars": [1, 2]})), "wrong_type");
    fails(&html(json!({"seek": "gsap"})), "invalid_value");
}

#[test]
fn html_vars_may_hold_bindings() {
    let mut raw = html(json!({"vars": {"title": "$title", "nested": {"c": "$tokens.accent"}}}));
    raw["inputs"] = json!({"title": {"type": "text", "default": "Hello"}});
    raw["tokens"] = json!({"accent": "#ff0000"});
    let scene = ok(&raw);
    let SKind::Html(h) = &scene.tracks[0].nodes[0].kind else {
        panic!("html")
    };
    assert_eq!(
        h.vars,
        json!({"title": "Hello", "nested": {"c": "#ff0000"}})
    );
}
