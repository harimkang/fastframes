//! Rich text: spans, font lists, decorations, highlights, text transform and color
//! emoji.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::{
    assert_golden, assert_px_near, px, render_text, scene, test_fonts, text_doc, text_renderer,
    MemLoader, NoMedia,
};
use fastframes_doc::{build_scene, BindInputs, Report, SKind, Scene};
use fastframes_render::{lint, FrameCache, Image, LintOptions, Renderer};
use fastframes_text::{
    layout_runs, Align, BreakMode, Direction, FontDb, ParaStyle, Run, RunStyle, TextLayout,
};
use serde_json::Value;

// --- helpers -------------------------------------------------------------------

/// The generated color font `FFTestEmoji-<name>.ttf`, or `None` with a printed note.
fn emoji_font(name: &str) -> Option<Arc<Vec<u8>>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../text/tests/fonts")
        .join(format!("FFTestEmoji-{name}.ttf"));
    match std::fs::read(&path) {
        Ok(b) => Some(Arc::new(b)),
        Err(_) => {
            if std::env::var_os("FASTFRAMES_REQUIRE_ALL").is_some_and(|v| v == "1") {
                panic!(
                    "{} is missing, and FASTFRAMES_REQUIRE_ALL=1 requires it",
                    path.display()
                );
            }
            println!(
                "skipping {}: {} not available (run crates/text/tests/fonts/make_color_fonts.py)",
                std::thread::current().name().unwrap_or("test"),
                path.display()
            );
            None
        }
    }
}

/// A 270x480, 30 fps, black document declaring the test fonts plus `emoji`, with
/// each clip on its own track.
fn emoji_doc(clips: &[&str]) -> String {
    let tracks: Vec<String> = clips
        .iter()
        .enumerate()
        .map(|(i, c)| format!(r#"{{"id": "t{i}", "clips": [{c}]}}"#))
        .collect();
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 270, "height": 480, "fps": 30, "background": "#000000"}},
            "assets": {{"fonts": {{"bold": {{"src": "fonts/Pretendard-Bold.otf"}},
                                   "regular": {{"src": "fonts/Pretendard-Regular.otf"}},
                                   "emoji": {{"src": "fonts/emoji.ttf"}}}}}},
            "tracks": [{}]}}"##,
        tracks.join(", ")
    )
}

fn emoji_renderer(json: &str, emoji: Arc<Vec<u8>>) -> (Renderer, Report) {
    let mut fonts = test_fonts();
    fonts.push(("emoji".to_string(), emoji));
    match Renderer::new(scene(json), fonts) {
        Ok(r) => r,
        Err(report) => panic!("renderer failed: {:#?}", report.diagnostics),
    }
}

fn render(r: &Renderer, frame: u64) -> Image {
    r.render_frame(frame, &NoMedia, &mut FrameCache::new(false))
        .expect("frame renders")
}

/// The report of building the scene of `json` (resolve stage only).
fn resolve(json: &str) -> (Option<Scene>, Report) {
    let raw: Value = serde_json::from_str(json).unwrap();
    build_scene(&raw, &BindInputs::default(), &MemLoader::default())
}

fn codes(report: &Report) -> Vec<String> {
    report.diagnostics.iter().map(|d| d.code.clone()).collect()
}

fn text_of(scene: &Scene) -> &fastframes_doc::SText {
    match &scene.tracks[0].nodes[0].kind {
        SKind::Text(t) => t,
        k => panic!("not text: {k:?}"),
    }
}

/// Pretendard Regular laid out like a node with these `(text, size)` spans.
fn pretendard(spans: &[(&str, f32)]) -> TextLayout {
    let mut db = FontDb::new();
    let f = db
        .add("regular", common::font_bytes("Pretendard-Regular.otf"))
        .unwrap();
    let runs: Vec<Run> = spans
        .iter()
        .map(|(t, s)| Run {
            text: t,
            style: RunStyle {
                fonts: vec![f],
                size: *s,
                letter_spacing: 0.0,
                ligatures: true,
            },
        })
        .collect();
    let para = ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction: Direction::Auto,
    };
    layout_runs(&db, &runs, &para, Some(250.0)).unwrap()
}

/// `[x0, x1]` of the glyphs of run `run` (first glyph x to last glyph x + advance).
fn run_extent(l: &TextLayout, run: u32) -> [f32; 2] {
    let gs: Vec<_> = l.glyphs.iter().filter(|g| g.run == run).collect();
    let last = gs.last().unwrap();
    [gs[0].x, last.x + last.advance]
}

/// Pixels that differ between two images.
fn diff(a: &Image, b: &Image) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for y in 0..a.height {
        for x in 0..a.width {
            if px(a, x, y) != px(b, x, y) {
                out.push((x, y));
            }
        }
    }
    out
}

fn count(img: &Image, pred: impl Fn(u32, u32, [u8; 4]) -> bool) -> usize {
    let mut n = 0;
    for y in 0..img.height {
        for x in 0..img.width {
            if pred(x, y, px(img, x, y)) {
                n += 1;
            }
        }
    }
    n
}

fn lit(img: &Image, x0: u32, x1: u32, y0: u32, y1: u32) -> usize {
    count(img, |x, y, p| {
        (x0..x1).contains(&x) && (y0..y1).contains(&y) && p[..3] != [0, 0, 0]
    })
}

// --- structure -----------------------------------------------------------------

#[test]
fn text_and_spans_together_is_an_error() {
    let (_, report) = resolve(&text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
              "box": {"x": 0, "y": 0, "w": 200}, "text": "a", "spans": [{"text": "b"}]}"##,
        ],
    ));
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "text_and_spans")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert!(d.path.ends_with("/spans"), "{}", d.path);
    assert!(!d.next.is_empty());
}

#[test]
fn text_without_text_or_spans_is_missing_field() {
    let (_, report) = resolve(&text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
              "box": {"x": 0, "y": 0, "w": 200}}"##,
        ],
    ));
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "missing_field")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert!(d.message.contains("\"text\""), "{}", d.message);
}

#[test]
fn font_list_and_fallback_conflict() {
    let (_, report) = resolve(&text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": ["bold", "regular"],
              "fallback": ["regular"], "size": 40, "box": {"x": 0, "y": 0, "w": 200},
              "text": "a"}"##,
        ],
    ));
    assert!(codes(&report).contains(&"font_fallback_conflict".to_string()));
    // A list alone is the font and its fallbacks.
    let s = scene(&text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": ["bold", "regular"],
              "size": 40, "box": {"x": 0, "y": 0, "w": 200}, "text": "a"}"##,
        ],
    ));
    let t = text_of(&s);
    assert_eq!(t.props.font, "bold");
    assert_eq!(t.props.fallback, vec!["regular".to_string()]);
    assert_eq!(
        t.spans[0].fonts,
        vec!["bold".to_string(), "regular".to_string()]
    );
    // Undeclared names in a list are reported with their index.
    let (_, report) = resolve(&text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": ["bold", "nope"],
              "size": 40, "box": {"x": 0, "y": 0, "w": 200}, "text": "a"}"##,
        ],
    ));
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "unknown_font")
        .unwrap();
    assert!(d.path.ends_with("/font/1"), "{}", d.path);
}

#[test]
fn span_size_multiplier() {
    let node = |size: &str| {
        format!(
            r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
                "box": {{"x": 0, "y": 0, "w": 260}},
                "spans": [{{"text": "big", "size": {size}}}]}}"##
        )
    };
    let json = text_doc(30, "#000000", &[&node("\"1.5x\"")]);
    let s = scene(&json);
    assert_eq!(text_of(&s).spans[0].size, 60.0);
    let (r, _) = text_renderer(&json);
    let tb = r.layout_at(0)[0].text.clone().unwrap();
    assert!((tb.rendered_size - 60.0).abs() < 1e-4, "{tb:?}");
    assert!(
        (tb.content[3] - tb.content[1] - 72.0).abs() < 1e-3,
        "{tb:?}"
    );
    for bad in [
        "\"x1.5\"", "\"1.5\"", "\"-1x\"", "\"0x\"", "\".5x\"", "0", "-3",
    ] {
        let (_, report) = resolve(&text_doc(30, "#000000", &[&node(bad)]));
        let d = report
            .diagnostics
            .iter()
            .find(|d| d.code == "invalid_value")
            .unwrap_or_else(|| panic!("{bad}: {:#?}", report.diagnostics));
        assert!(d.path.ends_with("/spans/0/size"), "{}", d.path);
    }
}

#[test]
fn text_transform_maps_case() {
    let node = |tt: &str, text: &str| {
        format!(
            r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 30,
                "box": {{"x": 0, "y": 0, "w": 260}}, "text_transform": "{tt}", "text": "{text}"}}"##
        )
    };
    let s = scene(&text_doc(30, "#000000", &[&node("uppercase", "straße")]));
    assert_eq!(text_of(&s).text, "STRASSE");
    let (r, _) = text_renderer(&text_doc(30, "#000000", &[&node("uppercase", "straße")]));
    let wide = r.layout_at(0)[0].text.clone().unwrap();
    let (r, _) = text_renderer(&text_doc(30, "#000000", &[&node("none", "STRASSE")]));
    let same = r.layout_at(0)[0].text.clone().unwrap();
    assert_eq!(wide.content, same.content);
    let s = scene(&text_doc(
        30,
        "#000000",
        &[&node("capitalize", "hello  world")],
    ));
    assert_eq!(text_of(&s).text, "Hello  World");
    let s = scene(&text_doc(30, "#000000", &[&node("lowercase", "ÀB")]));
    assert_eq!(text_of(&s).text, "àb");
    // Capitalize looks across span boundaries.
    let s = scene(&text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 30,
              "box": {"x": 0, "y": 0, "w": 260}, "text_transform": "capitalize",
              "spans": [{"text": "one t"}, {"text": "wo "}, {"text": "three"}]}"##,
        ],
    ));
    let t = text_of(&s);
    assert_eq!(t.text, "One Two Three");
    assert_eq!(t.spans[1].text, "wo ");
}

// --- decorations ---------------------------------------------------------------

const SPANS_20: [(&str, f32); 2] = [("Plain ", 20.0), ("under", 20.0)];

fn deco_node(field: &str, on: bool) -> String {
    format!(
        r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 20,
            "box": {{"x": 10, "y": 10, "w": 250}},
            "spans": [{{"text": "Plain "}}, {{"text": "under", "{field}": {on}}}]}}"##
    )
}

#[test]
fn underline_is_below_the_baseline_under_its_span_only() {
    let off = render_text(
        &text_doc(30, "#000000", &[&deco_node("underline", false)]),
        0,
    );
    let on = render_text(
        &text_doc(30, "#000000", &[&deco_node("underline", true)]),
        0,
    );
    let l = pretendard(&SPANS_20);
    let baseline = 10.0 + l.lines[0].baseline;
    let [x0, x1] = run_extent(&l, 1);
    let d = diff(&off, &on);
    assert!(!d.is_empty());
    for &(x, y) in &d {
        let (x, y) = (x as f32, y as f32);
        assert!(
            y + 1.0 >= baseline && y <= baseline + 4.0,
            "y {y}, baseline {baseline}"
        );
        assert!(
            x + 1.0 >= 10.0 + x0 && x <= 10.0 + x1 + 1.0,
            "x {x} outside {x0}..{x1}"
        );
    }
    let b = baseline.floor() as u32;
    assert!(d.iter().any(|&(_, y)| (b..=b + 3).contains(&y)));
}

#[test]
fn strike_crosses_the_glyph_middle() {
    let off = render_text(&text_doc(30, "#000000", &[&deco_node("strike", false)]), 0);
    let on = render_text(&text_doc(30, "#000000", &[&deco_node("strike", true)]), 0);
    let l = pretendard(&SPANS_20);
    let baseline = 10.0 + l.lines[0].baseline;
    let [x0, x1] = run_extent(&l, 1);
    let d = diff(&off, &on);
    assert!(!d.is_empty());
    // Pretendard's x-height is about 0.53 em: its middle is about 5.3 px up at 20 px.
    let middle = baseline - 5.3;
    for &(x, y) in &d {
        let (x, y) = (x as f32, y as f32);
        assert!((y - middle).abs() <= 3.0, "y {y}, middle {middle}");
        assert!(x + 1.0 >= 10.0 + x0 && x <= 10.0 + x1 + 1.0);
    }
    assert!(d.iter().any(|&(_, y)| (y as f32 - middle).abs() <= 1.0));
}

#[test]
fn highlight_fills_behind_its_span_only() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 20,
              "box": {"x": 10, "y": 10, "w": 250},
              "spans": [{"text": "Plain "}, {"text": "under", "highlight": "#ffff00"}]}"##,
        ],
    );
    let img = render_text(&json, 0);
    let l = pretendard(&SPANS_20);
    let [x0, x1] = run_extent(&l, 1);
    let yellow = |p: [u8; 4]| p[0] > 200 && p[1] > 200 && p[2] < 80;
    let inside = count(&img, |x, _, p| {
        yellow(p) && (x as f32) >= 10.0 + x0 && (x as f32) < 10.0 + x1
    });
    let outside = count(&img, |x, _, p| {
        yellow(p) && ((x as f32) < 10.0 + x0 - 1.0 || (x as f32) > 10.0 + x1 + 1.0)
    });
    assert!(inside > 100, "{inside}");
    assert_eq!(outside, 0);
}

#[test]
fn captions_draw_node_underline_under_the_active_cue() {
    let doc = |u: bool| {
        text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "captions", "id": "c", "dur": 3, "font": "bold", "size": 32,
                   "underline": {u}, "box": {{"x": 10, "y": 300, "w": 250, "h": 120}},
                   "cues": [{{"text": "first", "start": 0, "end": 1}},
                            {{"text": "second", "start": 1.5, "end": 2.5}}]}}"##
            )],
        )
    };
    let (off, _) = text_renderer(&doc(false));
    let (on, _) = text_renderer(&doc(true));
    for frame in [15, 60] {
        let d = diff(&render(&off, frame), &render(&on, frame));
        assert!(!d.is_empty(), "frame {frame}");
        assert!(d.iter().all(|&(_, y)| (300..420).contains(&y)));
    }
    // Between cues nothing is drawn.
    assert!(diff(&render(&off, 36), &render(&on, 36)).is_empty());
}

#[test]
fn shrink_keeps_span_ratios() {
    let json = text_doc(
        30,
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 80,
              "overflow": "shrink", "min_size": 10, "box": {"x": 0, "y": 0, "w": 200, "h": 90},
              "spans": [{"text": "Large"}, {"text": " small words", "size": 40}]}"##,
        ],
    );
    let (r, report) = text_renderer(&json);
    assert!(codes(&report).contains(&"text_shrunk".to_string()));
    let tb = r.layout_at(0)[0].text.clone().unwrap();
    assert!(tb.size < 80.0);
    assert!((tb.size / tb.rendered_size - 2.0).abs() < 1e-4, "{tb:?}");
}

// --- emoji ---------------------------------------------------------------------

#[test]
fn stagger_counts_a_zwj_family_as_one_unit() {
    let Some(emoji) = emoji_font("COLRv0") else {
        return;
    };
    // 10 fps; unit i appears at i seconds.
    let json = emoji_doc(&[
        r##"{"type": "text", "id": "t", "dur": 5, "font": ["regular", "emoji"],
        "size": 40, "box": {"x": 0, "y": 0, "w": 270},
        "spans": [{"text": "Hi "}, {"text": "👨‍👩‍👧"}],
        "stagger": {"unit": "char", "each": 1,
                    "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.03}]}}"##,
    ]);
    let (r, _) = emoji_renderer(&json, emoji);
    // "Hi " is about 45 px wide at 40 px; the family glyph follows.
    let family = |img: &Image| lit(img, 50, 120, 0, 60);
    let hi = |img: &Image| lit(img, 0, 45, 0, 60);
    let at = |s: f64| render(&r, (s * 30.0) as u64);
    assert_eq!(family(&at(1.5)), 0);
    assert!(hi(&at(1.5)) > 0);
    assert!(family(&at(2.5)) > 100);
    // Three units: nothing new appears after 2 s.
    assert_eq!(at(2.5).rgba, at(4.5).rgba);
}

/// The `missing_glyph` diagnostic of laying out "A😀" with the regular font and
/// `FFTestEmoji-<name>.ttf`, or `None` when the font is not generated.
fn smile_missing(name: &str) -> Option<fastframes_doc::Diagnostic> {
    let emoji = emoji_font(name)?;
    let json = emoji_doc(&[
        r##"{"type": "text", "id": "t", "dur": 1, "font": ["regular", "emoji"],
        "size": 40, "box": {"x": 0, "y": 0, "w": 270}, "text": "A😀"}"##,
    ]);
    let mut fonts = test_fonts();
    fonts.push(("emoji".to_string(), emoji));
    let report = match Renderer::new(scene(&json), fonts) {
        Ok(_) => panic!("renderer built"),
        Err(r) => r,
    };
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "missing_glyph")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert!(d.message.contains("U+1F600"), "{}", d.message);
    Some(d.clone())
}

#[test]
fn empty_color_glyph_is_missing_glyph() {
    smile_missing("Empty");
}

/// A COLR glyph whose paint graph fans out past the operation budget is
/// refused at once instead of being expanded.
#[test]
fn colr_fanout_is_missing_glyph_quickly() {
    let start = std::time::Instant::now();
    if let Some(d) = smile_missing("COLRv1Fanout") {
        assert!(
            d.next.iter().any(|n| n.contains("too complex")),
            "{:?}",
            d.next
        );
    }
    assert!(start.elapsed().as_secs_f32() < 1.0, "{:?}", start.elapsed());
}

/// With a usable color font after the hostile one, the smile comes from it.
#[test]
fn colr_fanout_falls_back_to_the_next_font() {
    let (Some(bomb), Some(good)) = (emoji_font("COLRv1Fanout"), emoji_font("COLRv1")) else {
        return;
    };
    let json = emoji_doc(&[
        r##"{"type": "text", "id": "t", "dur": 1, "font": ["regular", "emoji", "good"],
        "size": 100, "box": {"x": 20, "y": 20, "w": 250}, "text": "😀"}"##,
    ])
    .replace(
        r#""emoji": {"src": "fonts/emoji.ttf"}"#,
        r#""emoji": {"src": "fonts/emoji.ttf"}, "good": {"src": "fonts/good.ttf"}"#,
    );
    let mut fonts = test_fonts();
    fonts.push(("emoji".to_string(), bomb));
    fonts.push(("good".to_string(), good));
    let r = match Renderer::new(scene(&json), fonts) {
        Ok((r, _)) => r,
        Err(report) => panic!("{:#?}", report.diagnostics),
    };
    let img = render(&r, 0);
    assert!(count(&img, |_, _, p| p[2] > 128 || p[0] > 128) > 500);
}

/// The nested clip smile is drawn whole: a paint with no glyph of its own fills
/// the body that clips it, all the way to the body's edge.
#[test]
fn a_paint_inside_a_glyph_clip_fills_the_clip() {
    let Some(emoji) = emoji_font("COLRv1NestedClip") else {
        return;
    };
    let json = emoji_doc(&[
        r##"{"type": "text", "id": "t", "dur": 1, "font": ["regular", "emoji"],
        "size": 250, "box": {"x": 0, "y": 0, "w": 270}, "text": "😀"}"##,
    ]);
    let (r, _) = emoji_renderer(&json, emoji);
    let img = render(&r, 0);
    // The body: a circle of radius 105 px around (125, 125) below the top of the
    // em box; palette color 0 is #ff3060.
    let pink = |x: u32, y: u32| {
        let p = px(&img, x, y);
        p[0] > 240 && p[1] < 70 && p[2] > 70 && p[2] < 120
    };
    let pinks = count(&img, |x, y, _| pink(x, y));
    // pi * 105^2 = 34636, less the eyes.
    assert!(pinks > 28000, "{pinks} pink pixels");
    // Near the bottom and the sides of the body, far from the eyes.
    let lit_rows: Vec<u32> = (0..img.height)
        .filter(|y| (0..img.width).any(|x| pink(x, *y)))
        .collect();
    let (top, bottom) = (lit_rows[0], *lit_rows.last().unwrap());
    assert!(bottom - top > 200, "rows {top}..{bottom}");
}

/// Repeated color glyphs whole pixels apart draw exactly the same pixels (one
/// raster is reused for all of them).
#[test]
fn repeated_color_glyphs_draw_the_same_pixels() {
    let Some(emoji) = emoji_font("COLRv1") else {
        return;
    };
    // 1000 units per em at 40 px: every smile is 40 px after the previous one.
    let json = emoji_doc(&[
        r##"{"type": "text", "id": "t", "dur": 1, "font": ["regular", "emoji"],
        "size": 40, "box": {"x": 10, "y": 10, "w": 260}, "text": "😀😀😀😀😀😀"}"##,
    ]);
    let (r, _) = emoji_renderer(&json, emoji);
    let img = render(&r, 0);
    let block = |x0: u32| -> Vec<[u8; 4]> {
        (0..60)
            .flat_map(|y| (0..40).map(move |x| (x0 + x, y)))
            .map(|(x, y)| px(&img, x, y))
            .collect()
    };
    let first = block(10);
    assert!(first.iter().any(|p| p[0] > 200), "the first smile is drawn");
    for k in 1..6 {
        assert_eq!(block(10 + 40 * k), first, "smile {k}");
    }
}

/// Whether the glyph for `text` of the font `name`, alone at `size` px on a
/// 2048 x 2048 canvas, is `missing_glyph` (with the diagnostic) or drawn.
fn big_emoji(name: &str, text: &str, size: u32) -> Option<Option<fastframes_doc::Diagnostic>> {
    let emoji = emoji_font(name)?;
    let json = format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 2048, "height": 2048, "fps": 30, "background": "#000000"}},
            "assets": {{"fonts": {{"emoji": {{"src": "fonts/emoji.ttf"}}}}}},
            "tracks": [{{"id": "t", "clips": [{{"type": "text", "id": "t", "dur": 1,
                "font": "emoji", "size": {size}, "box": {{"x": 0, "y": 0, "w": 2048}},
                "text": "{text}"}}]}}]}}"##
    );
    let mut fonts = test_fonts();
    fonts.push(("emoji".to_string(), emoji));
    Some(match Renderer::new(scene(&json), fonts) {
        Ok(_) => None,
        Err(report) => Some(
            report
                .diagnostics
                .iter()
                .find(|d| d.code == "missing_glyph")
                .unwrap_or_else(|| panic!("{:#?}", report.diagnostics))
                .clone(),
        ),
    })
}

/// Within the operation budget, but hundreds of fills of the whole body
/// (or 70 composites of it): fine at text sizes, too much drawing work for
/// one glyph at 2,000 px.
#[test]
fn glyphs_with_too_much_drawing_work_are_missing_glyph() {
    for name in ["COLRv1Heavy", "COLRv1HeavyComposite"] {
        let Some(small) = big_emoji(name, "😀", 40) else {
            return;
        };
        assert!(small.is_none(), "{name}: {small:?}");
        let d = big_emoji(name, "😀", 2000).flatten().expect("refused");
        assert!(
            d.message.contains("too complex to draw at 2000 px"),
            "{name}: {}",
            d.message
        );
        assert!(
            d.next.iter().any(|n| n.contains("smaller size")),
            "{name}: {:?}",
            d.next
        );
    }
}

/// "->" forms one glyph in Pretendard; with the ">" in a span of its own look,
/// that look is lost on the joined glyph, so the layout warns.
#[test]
fn a_ligature_across_spans_with_different_looks_warns() {
    let report = |later: &str| {
        let json = text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
                    "box": {{"x": 0, "y": 0, "w": 1000}},
                    "spans": [{{"text": "x-"}}, {later}, {{"text": "y"}}]}}"##
            )],
        );
        let (_, report) = text_renderer(&json);
        report
    };
    let r = report(r##"{"text": ">", "fill": "#ff0000", "highlight": "#0000ff"}"##);
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "span_splits_ligature")
        .unwrap_or_else(|| panic!("{:#?}", r.diagnostics));
    assert_eq!(d.path, "/tracks/0/clips/0/spans/1");
    assert!(
        d.next.iter().any(|n| n.contains("ligatures")),
        "{:?}",
        d.next
    );
    // The same look, or no ligatures, is fine.
    for later in [
        r##"{"text": ">"}"##,
        r##"{"text": ">", "fill": "#ff0000", "highlight": "#0000ff", "ligatures": false}"##,
    ] {
        let r = report(later);
        assert!(
            !codes(&r).contains(&"span_splits_ligature".to_string()),
            "{later}"
        );
    }
}

#[test]
fn a_ligature_between_inherited_and_explicit_equal_fills_warns_only_when_animated() {
    let warns = |animate: &str| {
        let json = text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
                    "fill": "#ffffff", "box": {{"x": 0, "y": 0, "w": 1000}}{animate},
                    "spans": [{{"text": "x-"}}, {{"text": ">", "fill": "#ffffff"}}, {{"text": "y"}}]}}"##
            )],
        );
        let (_, report) = text_renderer(&json);
        codes(&report).contains(&"span_splits_ligature".to_string())
    };
    // The inherited fill resolves to the same white.
    assert!(!warns(""));
    // With the node fill animated, only the inheriting span changes color.
    assert!(warns(
        r##", "animate": [{"prop": "fill", "from": "#ffffff", "to": "#ff0000", "dur": 1}]"##
    ));
}

/// `ligatures: false` keeps the characters as separate glyphs.
#[test]
fn ligatures_false_keeps_characters_apart() {
    let glyphs = |extra: &str| {
        let json = text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
                    "box": {{"x": 0, "y": 0, "w": 1000}}, "text": "a->b"{extra}}}"##
            )],
        );
        let s = scene(&json);
        let t = text_of(&s).clone();
        t.spans[0].ligatures
    };
    assert!(glyphs(""));
    assert!(!glyphs(r#", "ligatures": false"#));
    let joined = pretendard(&[("a->b", 40.0)]).glyphs.len();
    assert_eq!(joined, 3);
}

/// A bitmap whose PNG data is damaged, or whose image is larger than the limit,
/// makes its character missing.
#[test]
fn damaged_or_huge_bitmaps_are_missing_glyph() {
    // The hint names the reason, and only that one.
    let hint = |name: &str, says: &str, not: &[&str]| {
        if let Some(d) = smile_missing(name) {
            assert!(d.next.iter().any(|n| n.contains(says)), "{:?}", d.next);
            for n in not {
                assert!(!d.next.iter().any(|h| h.contains(n)), "{:?}", d.next);
            }
        }
    };
    hint("CBDTCorrupt", "damaged", &["too complex", "larger than"]);
    hint(
        "CBDTHuge",
        "larger than 2048 px",
        &["too complex", "damaged"],
    );
    hint("COLRv1Fanout", "too complex", &["damaged", "larger than"]);
}

#[test]
fn a_plain_missing_character_has_no_color_hint() {
    let json = text_doc(
        30,
        "#000000",
        &[&format!(
            r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
                "box": {{"x": 0, "y": 0, "w": 270}}, "text": "A{}"}}"##,
            '\u{10FFFD}'
        )],
    );
    let report = common::text_renderer_err(&json);
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "missing_glyph")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert_eq!(d.next.len(), 1, "{:?}", d.next);
}

/// Spans that differ only in color are shaped together: kerning stays.
#[test]
fn a_fill_change_does_not_break_kerning() {
    let width = |spans: &str| {
        let json = text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 64,
                    "box": {{"x": 0, "y": 0, "w": 1000}}, "spans": {spans}}}"##
            )],
        );
        let (r, _) = text_renderer(&json);
        let b = r.layout_at(0);
        let t = b[0].text.as_ref().unwrap();
        t.content[2] - t.content[0]
    };
    let one = width(r##"[{"text": "AVAVAVAVAV To Wa"}]"##);
    let split: Vec<String> = "AVAVAVAVAV To Wa"
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let fill = if i % 2 == 0 { "#ff0000" } else { "#00ff00" };
            format!(r##"{{"text": "{c}", "fill": "{fill}"}}"##)
        })
        .collect();
    let many = width(&format!("[{}]", split.join(", ")));
    assert_eq!(one, many);
}

/// A 100 px smile at (20, 20) in the emoji font alone; its face center is at
/// (70, 80): the em box is 100 px wide and the face is centered 0.3 em above the
/// baseline, which sits 0.9 em below the top.
fn smile(emoji: Arc<Vec<u8>>) -> Image {
    let json = emoji_doc(&[r##"{"type": "text", "id": "t", "dur": 1, "font": "emoji",
        "size": 100, "box": {"x": 20, "y": 20, "w": 200}, "text": "😀"}"##]);
    let (r, report) = emoji_renderer(&json, emoji);
    assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    render(&r, 0)
}

#[test]
fn colr0_smile_uses_the_palette_color() {
    let Some(emoji) = emoji_font("COLRv0") else {
        return;
    };
    assert_px_near(&smile(emoji), 70, 80, [255, 204, 0, 255], 2);
}

#[test]
fn bitmap_smiles_are_not_the_text_fill() {
    for name in ["CBDT", "sbix"] {
        let Some(emoji) = emoji_font(name) else {
            return;
        };
        let img = smile(emoji);
        let p = px(&img, 70, 80);
        assert_ne!(p, [255, 255, 255, 255], "{name}");
        assert_eq!(p[3], 255, "{name}");
        assert!(p[0] > 200 || p[1] > 150, "{name}: {p:?}");
    }
}

#[test]
fn colr1_smile_draws_its_gradient_and_foreground() {
    let Some(emoji) = emoji_font("COLRv1") else {
        return;
    };
    let img = smile(emoji);
    // The body is a red-to-blue gradient: neither white nor black at the center.
    let p = px(&img, 70, 80);
    assert!(p[0] > 60 && p[2] > 60 && p[1] < 200, "{p:?}");
    // The eyes use the foreground color (the text fill, white). Left eye center:
    // (350, 420) font units.
    assert_px_near(&img, 55, 68, [255, 255, 255, 255], 2);
}

/// A 200 px smile of the sweep fixture with its box at (`x`, 100).
fn sweep_smile(emoji: Arc<Vec<u8>>, x: i32) -> Image {
    let json = emoji_doc(&[&format!(
        r##"{{"type": "text", "id": "t", "dur": 1, "font": "emoji", "size": 200,
            "box": {{"x": {x}, "y": 100, "w": 400}}, "text": "😀"}}"##
    )]);
    render(&emoji_renderer(&json, emoji).0, 0)
}

/// The sweep turns counterclockwise (font space) from red at 0 degrees to blue
/// at 360, around the body's center.
#[test]
fn a_sweep_gradient_turns_around_its_center() {
    let Some(emoji) = emoji_font("COLRv1Sweep") else {
        return;
    };
    let img = sweep_smile(emoji, 35);
    // The body circle (radius 420 units, 84 px) is centered on the sweep center.
    let mut b = [u32::MAX, u32::MAX, 0, 0];
    for y in 0..img.height {
        for x in 0..img.width {
            if px(&img, x, y)[..3] != [0, 0, 0] {
                b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            }
        }
    }
    let (cx, cy) = ((b[0] + b[2]) as i32 / 2, (b[1] + b[3]) as i32 / 2);
    // The angle of each sample (screen y down) and the color at that angle.
    for (dx, dy) in [(60, -10), (10, -60), (-60, -10), (-10, 60), (60, 10)] {
        let angle = angle_of(-(dy as f32), dx as f32);
        let t = angle / 360.0;
        let p = px(&img, (cx + dx) as u32, (cy + dy) as u32);
        let want = [255.0 * (1.0 - t), 0.0, 255.0 * t];
        for c in [0, 2] {
            assert!(
                (p[c] as f32 - want[c]).abs() <= 12.0,
                "({dx}, {dy}) at {angle} degrees: {p:?}, want {want:?}"
            );
        }
        assert!(p[1] < 8, "{p:?}");
    }
}

fn angle_of(y: f32, x: f32) -> f32 {
    let a = y.atan2(x).to_degrees();
    if a < 0.0 {
        a + 360.0
    } else {
        a
    }
}

/// The sweep is drawn only where it can show, and the same wherever the glyph
/// is, partly off the canvas included.
#[test]
fn a_sweep_gradient_moves_with_its_glyph() {
    let Some(emoji) = emoji_font("COLRv1Sweep") else {
        return;
    };
    let at = sweep_smile(emoji.clone(), 35);
    let left = sweep_smile(emoji, 35 - 80);
    let mut lit = 0;
    for y in 0..at.height {
        for x in 80..at.width {
            let (a, b) = (px(&at, x, y), px(&left, x - 80, y));
            // A pixel on a wedge edge may take the neighboring wedge (1/64 of
            // the red-to-blue turn, 4 levels).
            for c in 0..4 {
                assert!(
                    (a[c] as i32 - b[c] as i32).abs() <= 5,
                    "({x}, {y}): {a:?} vs {b:?}"
                );
            }
            if a[..3] != [0, 0, 0] {
                lit += 1;
            }
        }
    }
    assert!(lit > 1000, "{lit}");
}

/// A sweep fills through a layer of its own: 100 stacked sweeps of the body are
/// too much drawing work at 2,000 px.
#[test]
fn stacked_sweeps_are_too_complex() {
    let Some(small) = big_emoji("COLRv1Sweep", "👨", 40) else {
        return;
    };
    assert!(small.is_none(), "{small:?}");
    let d = big_emoji("COLRv1Sweep", "👨", 2000)
        .flatten()
        .expect("refused");
    assert!(
        d.message.contains("too complex to draw at 2000 px"),
        "{}",
        d.message
    );
}

// --- lint ----------------------------------------------------------------------

fn lint_doc(clip: &str) -> String {
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 1080, "height": 1920, "fps": 30, "background": "#000000"}},
            "assets": {{"fonts": {{"bold": {{"src": "fonts/Pretendard-Bold.otf"}},
                                   "regular": {{"src": "fonts/Pretendard-Regular.otf"}}}}}},
            "tracks": [{{"id": "t0", "clips": [{clip}]}}]}}"##
    )
}

fn lint_codes(json: &str) -> Vec<String> {
    let (r, _) = Renderer::new(scene(json), test_fonts()).expect("renderer builds");
    codes(&lint(&r, &LintOptions::default()))
}

#[test]
fn low_contrast_uses_the_worst_span() {
    let node = |second: &str| {
        format!(
            r##"{{"type": "text", "id": "t", "dur": 2, "font": "bold", "size": 72,
                "box": {{"x": 90, "y": 800, "w": 900}},
                "spans": [{{"text": "Summer "}}, {{"text": "sale", "fill": "{second}"}}]}}"##
        )
    };
    assert!(!lint_codes(&lint_doc(&node("#ffcc00"))).contains(&"low_contrast".to_string()));
    assert!(lint_codes(&lint_doc(&node("#111111"))).contains(&"low_contrast".to_string()));
    // A span's opaque highlight is its backdrop.
    let lit = r##"{"type": "text", "id": "t", "dur": 2, "font": "bold", "size": 72,
        "box": {"x": 90, "y": 800, "w": 900},
        "spans": [{"text": "Summer "}, {"text": "sale", "fill": "#111111", "highlight": "#ffffff"}]}"##;
    assert!(!lint_codes(&lint_doc(lit)).contains(&"low_contrast".to_string()));
}

#[test]
fn small_text_uses_the_smallest_span() {
    let node = |second: u32| {
        format!(
            r##"{{"type": "text", "id": "t", "dur": 2, "font": "bold", "size": 72,
                "box": {{"x": 90, "y": 800, "w": 900}},
                "spans": [{{"text": "Summer "}}, {{"text": "sale", "size": {second}}}]}}"##
        )
    };
    assert!(lint_codes(&lint_doc(&node(20))).contains(&"small_text".to_string()));
    assert!(!lint_codes(&lint_doc(&node(40))).contains(&"small_text".to_string()));
    // A tiny space draws nothing, so it is not small text.
    let space = r##"{"type": "text", "id": "t", "dur": 2, "font": "bold", "size": 72,
        "box": {"x": 90, "y": 800, "w": 900},
        "spans": ["Summer", {"text": " ", "size": 6}, "sale"]}"##;
    let space = space
        .replace(r#"["Summer""#, r#"[{"text": "Summer"}"#)
        .replace(r#""sale"]"#, r#"{"text": "sale"}]"#);
    assert!(!lint_codes(&lint_doc(&space)).contains(&"small_text".to_string()));
}

// --- cache ---------------------------------------------------------------------

#[test]
fn span_decorations_are_in_the_leaf_key() {
    // Two nodes, identical but for one span's underline, shown one after the other
    // at the same place.
    let node = |id: &str, start: u32, u: bool| {
        format!(
            r##"{{"type": "text", "id": "{id}", "at": {start}, "dur": 1, "font": "regular",
                "size": 30, "box": {{"x": 10, "y": 10, "w": 250}},
                "spans": [{{"text": "Plain "}}, {{"text": "under", "underline": {u}}}]}}"##
        )
    };
    let json = text_doc(30, "#000000", &[&node("a", 0, false), &node("b", 1, true)]);
    let (r, _) = text_renderer(&json);
    let mut cached = FrameCache::new(true);
    let a = r.render_frame(0, &NoMedia, &mut cached).unwrap();
    let b = r.render_frame(30, &NoMedia, &mut cached).unwrap();
    assert_ne!(a.rgba, b.rgba, "a stale leaf was reused");
    for f in 0..20 {
        let frame = f * 3;
        let on = r.render_frame(frame, &NoMedia, &mut cached).unwrap();
        let off = r
            .render_frame(frame, &NoMedia, &mut FrameCache::new(false))
            .unwrap();
        assert_eq!(on.rgba, off.rgba, "frame {frame}");
    }
}

// --- goldens -------------------------------------------------------------------

#[test]
fn golden_text_spans_decorations() {
    let json = text_doc(
        30,
        "#101820",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "bold", "size": 34,
              "line_height": 1.3, "box": {"x": 15, "y": 60, "w": 240},
              "shadow": {"dx": 0, "dy": 3, "blur": 6, "color": "#00000099"},
              "spans": [
                {"text": "Big ", "size": "1.6x", "fill": "#ffcc00"},
                {"text": "sale ", "underline": true},
                {"text": "today", "strike": true, "fill": "#ff5a5a"},
                {"text": " only ", "highlight": "#2a6df4", "font": "regular"},
                {"text": "다 함께", "size": 26, "underline": true, "letter_spacing": 3}
              ]}"##,
        ],
    );
    assert_golden("text-spans-decorations", &render_text(&json, 0));
}

#[test]
fn golden_text_emoji_colr1() {
    let Some(emoji) = emoji_font("COLRv1") else {
        return;
    };
    let json = emoji_doc(&[
        r##"{"type": "text", "id": "t", "dur": 1, "font": ["bold", "emoji"],
        "size": 48, "fill": "#ffffff", "box": {"x": 15, "y": 80, "w": 240},
        "shadow": {"dx": 0, "dy": 4, "blur": 8, "color": "#000000aa"},
        "text": "Hi 😀 👨‍👩‍👧\n👍🏽 좋아요"}"##,
    ]);
    let (r, _) = emoji_renderer(&json, emoji);
    assert_golden("text-emoji-colr1", &render(&r, 0));
}

#[test]
fn golden_text_emoji_cbdt() {
    let Some(emoji) = emoji_font("CBDT") else {
        return;
    };
    let json = emoji_doc(&[
        r##"{"type": "text", "id": "t", "dur": 1, "font": ["bold", "emoji"],
        "size": 48, "fill": "#ffffff", "box": {"x": 15, "y": 80, "w": 240},
        "text": "Hi 😀 👨‍👩‍👧\n👍🏽 좋아요"}"##,
    ]);
    let (r, _) = emoji_renderer(&json, emoji);
    assert_golden("text-emoji-cbdt", &render(&r, 0));
}

// --- interactions with strokes, repeats and masks ------------------------------

#[test]
fn mitered_stroke_on_rich_text_is_not_cut_off() {
    let text = |join: &str| {
        text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": "bold", "size": 90,
                    "box": {{"x": 40, "y": 150, "w": 220}},
                    "stroke": {{"color": "#ffffff", "width": 24, "join": "{join}"}},
                    "spans": [{{"text": "<>", "fill": "#ff0000"}},
                              {{"text": "^7", "fill": "#0000ff", "underline": true}}]}}"##
            )],
        )
    };
    // The extent of the white stroke (the fills have no green): [x0, y0, x1, y1].
    let extent = |img: &Image| {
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
    let mimg = render_text(&miter, 0);
    let (m, r) = (extent(&mimg), extent(&render_text(&round, 0)));
    let further =
        (m[0] + 4 <= r[0]) || (m[1] + 4 <= r[1]) || (m[2] >= r[2] + 4) || (m[3] >= r[3] + 4);
    assert!(further, "miter {m:?} vs round {r:?}");
    // Both span fills and the underline still draw.
    let red = count(&mimg, |_, _, p| p[0] > 200 && p[1] < 60 && p[2] < 60);
    let blue = count(&mimg, |_, _, p| p[2] > 200 && p[0] < 60 && p[1] < 60);
    assert!(red > 100 && blue > 100, "red {red}, blue {blue}");
    let b = text_renderer(&miter)
        .0
        .layout_at(0)
        .into_iter()
        .find(|b| b.id == "t")
        .unwrap()
        .bounds;
    assert!(
        b[0] <= m[0] as f32 && b[1] <= m[1] as f32 && b[2] > m[2] as f32 && b[3] > m[3] as f32,
        "bounds {b:?}, stroke {m:?}"
    );
}

#[test]
fn rich_text_inside_a_masked_repeat_draws_every_copy() {
    let json = |mask: bool| {
        let mask = if mask {
            r##", "mask": {"type": "alpha", "nodes": [
                {"type": "rect", "id": "left", "dur": 1, "box": {"x": 0, "y": 0, "w": 35, "h": 60},
                 "fill": "#ffffff"}]}"##
        } else {
            ""
        };
        text_doc(
            30,
            "#000000",
            &[&format!(
                r##"{{"type": "repeat", "id": "row", "dur": 1, "count": 3, "offset": {{"x": 90}},
                    "children": [{{"type": "text", "id": "t", "dur": 1, "font": "bold", "size": 18,
                        "box": {{"x": 0, "y": 0, "w": 85}}{mask},
                        "spans": [{{"text": "MM", "fill": "#ff0000"}},
                                  {{"text": "MM", "fill": "#00ff00", "underline": true}}]}}]}}"##
            )],
        )
    };
    let plain = render_text(&json(false), 0);
    let masked = render_text(&json(true), 0);
    for i in 0..3u32 {
        let x = i * 90;
        // Without the mask each copy draws on both sides of x + 35 ...
        assert!(lit(&plain, x, x + 35, 0, 60) > 50, "copy {i} left");
        assert!(lit(&plain, x + 37, x + 85, 0, 60) > 50, "copy {i} right");
        // ... and with it only on the left, in its span fills.
        assert!(lit(&masked, x, x + 35, 0, 60) > 50, "masked copy {i} left");
        assert_eq!(
            lit(&masked, x + 36, x + 85, 0, 60),
            0,
            "masked copy {i} right"
        );
        let red = count(&masked, |px, _, p| {
            (x..x + 35).contains(&px) && p[0] > 200 && p[1] < 60
        });
        assert!(red > 20, "copy {i} red {red}");
    }
}
