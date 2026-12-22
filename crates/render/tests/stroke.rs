//! Stroke styling (trim, dash, caps, joins) and motion paths.

mod common;

use common::{
    assert_golden, doc, doc_tracks, layout_json, px, render_json, render_text, renderer, text_doc,
    NoMedia,
};
use fastframes_render::FrameCache;

const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// A horizontal line from local (0, 50) to (200, 50), 10 px wide and white,
/// in a box at (20, 100): it covers canvas x 20..220 at y 145..155.
fn line(stroke_extra: &str, extra: &str) -> String {
    doc(&format!(
        r##"{{"type": "path", "id": "p", "dur": 2, "d": "M0 50 L200 50",
            "box": {{"x": 20, "y": 100, "w": 240, "h": 100}},
            "stroke": {{"color": "#ffffff", "width": 10{stroke_extra}}}{extra}}}"##
    ))
}

/// The pixel at local x `x` on the line's center row.
fn at(img: &fastframes_render::Image, x: u32) -> [u8; 4] {
    px(img, 20 + x, 150)
}

fn white(p: [u8; 4]) -> bool {
    p[..3].iter().all(|c| *c >= 250)
}

fn black(p: [u8; 4]) -> bool {
    p[..3].iter().all(|c| *c <= 5)
}

#[test]
fn trim_end_draws_the_first_half() {
    let img = render_json(&line(r#", "trim": {"end": 0.5}"#, ""), 0);
    assert!(white(at(&img, 50)), "{:?}", at(&img, 50));
    assert!(black(at(&img, 150)), "{:?}", at(&img, 150));
}

#[test]
fn trim_offset_wraps_into_two_pieces() {
    let img = render_json(
        &line(r#", "trim": {"start": 0, "end": 0.5, "offset": 0.75}"#, ""),
        0,
    );
    assert!(white(at(&img, 25)), "{:?}", at(&img, 25));
    assert!(black(at(&img, 100)), "{:?}", at(&img, 100));
    assert!(white(at(&img, 175)), "{:?}", at(&img, 175));
}

#[test]
fn trim_start_after_end_is_swapped_and_equal_ends_draw_nothing() {
    let a = render_json(&line(r#", "trim": {"start": 0.6, "end": 0.2}"#, ""), 0);
    let b = render_json(&line(r#", "trim": {"start": 0.2, "end": 0.6}"#, ""), 0);
    assert_eq!(a.rgba, b.rgba);
    let none = render_json(&line(r#", "trim": {"start": 0.4, "end": 0.4}"#, ""), 0);
    for x in (0..=200).step_by(10) {
        assert_eq!(at(&none, x), BLACK, "x {x}");
    }
}

#[test]
fn dash_pattern_and_offset() {
    let img = render_json(&line(r#", "dash": [20, 20]"#, ""), 0);
    assert!(white(at(&img, 10)));
    assert!(black(at(&img, 30)));
    assert!(white(at(&img, 50)));
    let shifted = render_json(&line(r#", "dash": [20, 20], "dash_offset": 20"#, ""), 0);
    assert!(black(at(&shifted, 10)));
    assert!(white(at(&shifted, 30)));
    assert!(black(at(&shifted, 50)));
    // An odd pattern repeats: [10] is 10 on, 10 off.
    let odd = render_json(&line(r#", "dash": [10]"#, ""), 0);
    assert!(white(at(&odd, 5)) && black(at(&odd, 15)) && white(at(&odd, 25)));
}

#[test]
fn caps_reach_past_the_end() {
    // The pixel at local x 204 is 4.5 px from the cap's center, so a round
    // cap of radius 5 covers most of it.
    let round = render_json(&line(r#", "cap": "round""#, ""), 0);
    assert!(at(&round, 204)[0] >= 200, "{:?}", at(&round, 204));
    assert!(white(at(&round, 202)), "{:?}", at(&round, 202));
    let butt = render_json(&line(r#", "cap": "butt""#, ""), 0);
    assert!(black(at(&butt, 204)), "{:?}", at(&butt, 204));
    let square = render_json(&line(r#", "cap": "square""#, ""), 0);
    assert!(white(at(&square, 204)), "{:?}", at(&square, 204));
}

#[test]
fn joins_differ_at_the_outer_corner() {
    // An L-corner at local (100, 0), 20 px wide: the miter fills the outer
    // square up to (110, -10), the bevel cuts it diagonally.
    let corner = |join: &str| {
        render_json(
            &doc(&format!(
                r##"{{"type": "path", "id": "p", "dur": 1, "d": "M0 0 L100 0 L100 100",
                    "box": {{"x": 20, "y": 100, "w": 200, "h": 200}},
                    "stroke": {{"color": "#ffffff", "width": 20, "join": "{join}"}}}}"##
            )),
            0,
        )
    };
    let tip = |img: &fastframes_render::Image| px(img, 20 + 108, 100 - 8);
    assert!(white(tip(&corner("miter"))), "{:?}", tip(&corner("miter")));
    assert!(black(tip(&corner("bevel"))), "{:?}", tip(&corner("bevel")));
    assert!(black(tip(&corner("round"))), "{:?}", tip(&corner("round")));
}

#[test]
fn animated_trim_grows_the_line() {
    let json = line(
        "",
        r#", "animate": [{"prop": "stroke.trim.end", "from": 0, "to": 1, "dur": 1}]"#,
    );
    let r = renderer(&json);
    let mut cache = FrameCache::new(false);
    let first = r.render_frame(0, &NoMedia, &mut cache).unwrap();
    for x in (0..=200).step_by(10) {
        assert_eq!(at(&first, x), BLACK, "frame 0, x {x}");
    }
    let full = r.render_frame(30, &NoMedia, &mut cache).unwrap();
    let plain = render_json(&line("", ""), 0);
    assert_eq!(full.rgba, plain.rgba);
}

#[test]
fn trim_leaves_the_fill_whole() {
    let img = render_json(
        &doc(
            r##"{"type": "path", "id": "p", "dur": 1, "d": "M0 0 L100 0 L100 100 L0 100 Z",
                "box": {"x": 20, "y": 100, "w": 100, "h": 100}, "fill": "#ff0000",
                "stroke": {"color": "#ffffff", "width": 4, "trim": {"start": 0.3, "end": 0.3}}}"##,
        ),
        0,
    );
    assert_eq!(px(&img, 70, 150), [255, 0, 0, 255]);
    assert_eq!(px(&img, 20, 100), [255, 0, 0, 255]);
}

#[test]
fn animated_stroke_width_and_color() {
    let json = line(
        "",
        r##", "animate": [{"prop": "stroke.width", "from": 2, "to": 20, "dur": 1},
                          {"prop": "stroke.color", "from": "#ffffff", "to": "#ff0000", "dur": 1}]"##,
    );
    let r = renderer(&json);
    let end = r
        .render_frame(30, &NoMedia, &mut FrameCache::new(false))
        .unwrap();
    assert_eq!(px(&end, 120, 158), [255, 0, 0, 255]);
    let start = r
        .render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .unwrap();
    assert_eq!(px(&start, 120, 158), BLACK);
    assert_eq!(px(&start, 120, 150), WHITE);
}

// --- motion paths ---------------------------------------------------------------

fn bounds_of(json: &str, frame: u64, id: &str) -> [f32; 4] {
    layout_json(json, frame)
        .into_iter()
        .find(|b| b.id == id)
        .unwrap_or_else(|| panic!("no box {id}"))
        .bounds
}

fn near(a: [f32; 4], b: [f32; 4]) {
    assert!(
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01),
        "{a:?} vs {b:?}"
    );
}

fn mover(w: u32, h: u32, motion: &str, extra: &str) -> String {
    doc(&format!(
        r##"{{"type": "rect", "id": "m", "dur": 2, "fill": "#ffffff",
            "box": {{"x": 500, "y": 500, "w": {w}, "h": {h}}}, "motion": {motion}{extra}}}"##
    ))
}

#[test]
fn motion_centers_the_node_on_the_path() {
    let json = mover(
        10,
        10,
        r#"{"path": "M20 100 L220 100", "progress": 0.5}"#,
        "",
    );
    near(bounds_of(&json, 0, "m"), [115.0, 95.0, 125.0, 105.0]);
    let img = render_json(&json, 0);
    assert_eq!(px(&img, 120, 100), WHITE);
    assert_eq!(px(&img, 130, 100), BLACK);
    let json = mover(
        10,
        10,
        r#"{"path": "M0 0 L100 0 L100 100", "progress": 0.75}"#,
        "",
    );
    near(bounds_of(&json, 0, "m"), [95.0, 45.0, 105.0, 55.0]);
}

#[test]
fn motion_rotate_follows_the_tangent() {
    let json = mover(40, 10, r#"{"path": "M50 50 L50 150", "rotate": true}"#, "");
    let b = bounds_of(&json, 0, "m");
    assert!((b[2] - b[0] - 10.0).abs() < 0.01, "{b:?}");
    assert!((b[3] - b[1] - 40.0).abs() < 0.01, "{b:?}");
    near(b, [45.0, 30.0, 55.0, 70.0]);
    // Without rotate the node keeps its orientation.
    let json = mover(40, 10, r#"{"path": "M50 50 L50 150"}"#, "");
    near(bounds_of(&json, 0, "m"), [30.0, 45.0, 70.0, 55.0]);
}

#[test]
fn zero_length_motion_stays_at_the_start() {
    for path in ["M60 70", "M60 70 L60 70"] {
        let json = mover(
            10,
            10,
            &format!(r#"{{"path": "{path}", "progress": 0.5}}"#),
            "",
        );
        near(bounds_of(&json, 0, "m"), [55.0, 65.0, 65.0, 75.0]);
    }
}

#[test]
fn spring_overshoot_of_motion_progress_clamps_to_the_path_end() {
    let json = mover(
        10,
        10,
        r#"{"path": "M0 100 L100 100"}"#,
        r#", "animate": [{"prop": "motion.progress", "from": 0, "to": 1, "dur": 1,
                          "ease": {"type": "spring", "stiffness": 400, "damping": 8}}]"#,
    );
    let mut hit_end_early = false;
    for f in 0..30 {
        let b = bounds_of(&json, f, "m");
        let cx = (b[0] + b[2]) / 2.0;
        assert!(cx <= 100.0 + 1e-3, "frame {f}: center {cx}");
        hit_end_early |= f < 29 && cx >= 100.0 - 1e-3;
    }
    assert!(hit_end_early, "the spring overshoots and is clamped");
}

// --- goldens and cache ------------------------------------------------------------

#[test]
fn golden_stroke_dash_trim() {
    let clips = [
        r##"{"type": "ellipse", "id": "ring", "dur": 1, "box": {"x": 35, "y": 30, "w": 200, "h": 200},
         "stroke": {"color": "#4cc9f0", "width": 12, "cap": "round", "dash": [30, 18], "dash_offset": 10}}"##,
        r##"{"type": "rect", "id": "frame", "dur": 1, "box": {"x": 60, "y": 55, "w": 150, "h": 150}, "radius": 24,
         "fill": "#1b263b",
         "stroke": {"color": "#f72585", "width": 8, "trim": {"start": 0.1, "end": 0.7, "offset": 0.6}}}"##,
        r##"{"type": "path", "id": "wave", "dur": 1, "box": {"x": 15, "y": 270},
         "d": "M0 40 C40 0 80 0 120 40 S200 80 240 40",
         "stroke": {"color": "#ffd166", "width": 6, "cap": "round", "dash": [2, 12], "trim": {"end": 0.8}}}"##,
        r##"{"type": "path", "id": "miter", "dur": 1, "box": {"x": 25, "y": 360},
         "d": "M0 60 L30 0 L60 60", "stroke": {"color": "#ffffff", "width": 14, "join": "miter"}}"##,
        r##"{"type": "path", "id": "round", "dur": 1, "box": {"x": 105, "y": 360},
         "d": "M0 60 L30 0 L60 60", "stroke": {"color": "#ffffff", "width": 14, "join": "round", "cap": "round"}}"##,
        r##"{"type": "path", "id": "bevel", "dur": 1, "box": {"x": 185, "y": 360},
         "d": "M0 60 L30 0 L60 60", "stroke": {"color": "#ffffff", "width": 14, "join": "bevel", "cap": "square"}}"##,
    ];
    let json = doc_tracks(&clips);
    assert_golden("stroke-dash-trim", &render_json(&json, 0));
}

#[test]
fn golden_motion_path() {
    let path = "M30 420 C30 200 240 300 240 60";
    let mut clips = vec![format!(
        r##"{{"type": "path", "id": "track", "dur": 1, "d": "{path}",
            "stroke": {{"color": "#5c677d", "width": 2, "dash": [6, 6]}}}}"##
    )];
    for (i, p) in [0.0, 0.2, 0.4, 0.6, 0.8, 1.0].iter().enumerate() {
        clips.push(format!(
            r##"{{"type": "path", "id": "arrow{i}", "dur": 1, "box": {{"w": 28, "h": 20}},
                "d": "M0 0 L28 10 L0 20 L6 10 Z", "fill": "#ff9f1c",
                "motion": {{"path": "{path}", "rotate": true, "progress": {p}}}}}"##
        ));
    }
    let refs: Vec<&str> = clips.iter().map(String::as_str).collect();
    let json = doc_tracks(&refs);
    assert_golden("motion-path", &render_json(&json, 0));
}

#[test]
fn cache_on_and_off_agree_for_trim_dash_and_mask() {
    let json = doc(
        r##"{"type": "rect", "id": "r", "dur": 1, "box": {"x": 20, "y": 40, "w": 200, "h": 200},
            "fill": "#203040", "radius": 20,
            "shadow": {"dx": 4, "dy": 4, "blur": 8, "color": "#000000"},
            "stroke": {"color": "#ffffff", "width": 6, "dash": [16, 8], "trim": {"end": 0.2}},
            "animate": [{"prop": "stroke.trim.end", "to": 1, "dur": 0.6},
                        {"prop": "stroke.dash_offset", "from": 0, "to": 48, "dur": 0.6}],
            "mask": {"type": "alpha", "nodes": [
                {"type": "ellipse", "id": "m", "dur": 1, "fill": "#ffffff",
                 "animate": [{"prop": "box.w", "from": 20, "to": 200, "dur": 0.6}]}]}}"##,
    );
    let r = renderer(&json);
    let mut on = FrameCache::new(true);
    for f in 0..20 {
        let a = r.render_frame(f, &NoMedia, &mut on).unwrap();
        let b = r
            .render_frame(f, &NoMedia, &mut FrameCache::new(false))
            .unwrap();
        assert!(a.rgba == b.rgba, "frame {f} differs with the cache on");
    }
}

// --- trims across the start of a closed outline ----------------------------------

/// A 100x100 square at (50, 50) with a 20 px white stroke and `trim`.
fn square(trim: &str, extra: &str) -> String {
    doc(&format!(
        r##"{{"type": "rect", "id": "sq", "dur": 2, "box": {{"x": 50, "y": 50, "w": 100, "h": 100}},
            "stroke": {{"color": "#ffffff", "width": 20{trim}}}{extra}}}"##
    ))
}

/// The pixels of the 20x20 block of the square's top-left (start) corner.
fn corner(img: &fastframes_render::Image) -> Vec<[u8; 4]> {
    (40..60)
        .flat_map(|y| (40..60).map(move |x| (x, y)))
        .map(|(x, y)| px(img, x, y))
        .collect()
}

#[test]
fn a_wrapped_trim_keeps_the_join_at_the_start_corner() {
    let plain = render_json(&square("", ""), 0);
    // From the middle of the left side round the top-left corner to the
    // middle of the right side: the corner is mitered as in the plain stroke.
    let wrapped = render_json(
        &square(r#", "trim": {"start": 0, "end": 0.5, "offset": 0.875}"#, ""),
        0,
    );
    assert_eq!(corner(&wrapped), corner(&plain));
    assert_eq!(px(&wrapped, 42, 42), WHITE);
    // The bottom side is not drawn.
    assert_eq!(px(&wrapped, 100, 150), BLACK);
    // A full span is the whole outline, whatever the offset.
    let full = render_json(
        &square(r#", "trim": {"start": 0, "end": 1, "offset": 0.3}"#, ""),
        0,
    );
    assert_eq!(full.rgba, plain.rgba);
}

#[test]
fn an_animated_offset_over_a_full_span_never_changes_the_stroke() {
    let plain = render_json(&square("", ""), 0);
    let json = square(
        r#", "trim": {"start": 0, "end": 1}"#,
        r#", "animate": [{"prop": "stroke.trim.offset", "from": 0, "to": 1, "dur": 2}]"#,
    );
    let r = renderer(&json);
    let mut cache = FrameCache::new(false);
    for frame in [0, 7, 15, 22, 30, 45, 59] {
        let img = r.render_frame(frame, &NoMedia, &mut cache).unwrap();
        assert!(img.rgba == plain.rgba, "frame {frame} differs");
    }
}

#[test]
fn dashes_meeting_at_the_start_of_a_closed_outline_are_one_dash() {
    let plain = render_json(&square("", ""), 0);
    // 400 long: on 0..200, off 200..300, on 300..400. The dashes at the end
    // and at the start meet at the top-left corner, which keeps its miter.
    let img = render_json(&square(r#", "dash": [200, 100]"#, ""), 0);
    assert_eq!(px(&img, 42, 42), WHITE);
    assert_eq!(corner(&img), corner(&plain));
    // The gap is still there: the bottom side.
    assert_eq!(px(&img, 100, 150), BLACK);
}

#[test]
fn marching_dashes_keep_the_start_corner_while_a_dash_covers_it() {
    let plain = render_json(&square("", ""), 0);
    // Period 200 over a 400 outline: the phase at the start point equals
    // the phase at the end, so whenever the start is inside a dash the
    // dashes at both ends join. The offset runs 0..200 over 60 frames.
    let json = square(
        r#", "dash": [150, 50]"#,
        r#", "animate": [{"prop": "stroke.dash_offset", "from": 0, "to": 200, "dur": 2}]"#,
    );
    let r = renderer(&json);
    let mut cache = FrameCache::new(false);
    // Phases 30, 50, 80, 110: at least 20 px of dash on both sides.
    for frame in [9, 15, 24, 33] {
        let img = r.render_frame(frame, &NoMedia, &mut cache).unwrap();
        assert_eq!(px(&img, 42, 42), WHITE, "frame {frame}");
        assert!(corner(&img) == corner(&plain), "frame {frame}");
    }
}

// --- trimmed curves stay curves at any scale ---------------------------------------

#[test]
fn a_trimmed_curve_scaled_up_stays_round() {
    // A 20x20 circle scaled 12x: radius 120 around (135, 240); its outline
    // starts at the rightmost point (255, 240).
    let circle = |trim: &str| {
        doc(&format!(
            r##"{{"type": "ellipse", "id": "c", "dur": 1, "box": {{"x": 125, "y": 230, "w": 20, "h": 20}},
                "transform": {{"scale": 12}},
                "stroke": {{"color": "#ffffff", "width": 0.5{trim}}}}}"##
        ))
    };
    let whole = render_json(&circle(""), 0);
    let trimmed = render_json(&circle(r#", "trim": {"end": 0.9999}"#), 0);
    // Cut from the real curve, the trimmed stroke matches the whole one
    // except for anti-aliasing steps (one 16th of coverage) where the
    // stroker's offset curves round differently; drawn as the measuring
    // polygon it would be off all round the circle.
    let mut differing = 0;
    for y in 0..whole.height {
        for x in 0..whole.width {
            let (a, b) = (px(&whole, x, y), px(&trimmed, x, y));
            let diff = a.iter().zip(&b).map(|(p, q)| p.abs_diff(*q)).max().unwrap();
            if diff > 2 {
                differing += 1;
                let (dx, dy) = (x as f32 - 255.0, y as f32 - 240.0);
                assert!(
                    diff <= 17 || (dx * dx + dy * dy).sqrt() < 8.0,
                    "({x}, {y}) differs away from the gap: {a:?} vs {b:?}"
                );
            }
        }
    }
    assert!(differing <= 12, "{differing} pixels differ");
}

// --- text strokes with miter joins -----------------------------------------------

#[test]
fn mitered_text_strokes_are_not_cut_off() {
    let text = |join: &str| {
        text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "text": "<>^7", "font": "bold", "size": 90,
                    "fill": "#ff0000", "box": {{"x": 40, "y": 150, "w": 220}},
                    "stroke": {{"color": "#ffffff", "width": 24, "join": "{join}"}}}}"##
            )],
        )
    };
    // The extent of the white stroke: [x0, y0, x1, y1].
    let extent = |img: &fastframes_render::Image| {
        let mut e = [u32::MAX, u32::MAX, 0, 0];
        for y in 0..img.height {
            for x in 0..img.width {
                if px(img, x, y)[1] > 128 {
                    e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
                }
            }
        }
        e
    };
    let (miter, round) = (text("miter"), text("round"));
    // Miter tips reach further than round joins somewhere; with the bounds
    // grown only by half the width they were cut off flat at the round
    // extent.
    let (m, r) = (
        extent(&render_text(&miter, 0)),
        extent(&render_text(&round, 0)),
    );
    let further =
        (m[0] + 4 <= r[0]) || (m[1] + 4 <= r[1]) || (m[2] >= r[2] + 4) || (m[3] >= r[3] + 4);
    assert!(further, "miter {m:?} vs round {r:?}");
    // And the bounds cover it.
    let text_bounds = |json: &str| {
        common::text_renderer(json)
            .0
            .layout_at(0)
            .into_iter()
            .find(|b| b.id == "t")
            .unwrap()
            .bounds
    };
    let b = text_bounds(&miter);
    assert!(
        b[0] <= m[0] as f32 && b[1] <= m[1] as f32 && b[2] > m[2] as f32 && b[3] > m[3] as f32,
        "bounds {b:?}, stroke {m:?}"
    );
}
