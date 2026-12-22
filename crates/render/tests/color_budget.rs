//! Color glyph budgets: the drawing cost of a color glyph is estimated at the
//! size it is drawn at, and text over a budget is refused with a diagnostic
//! when the document is checked, never dropped silently.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use common::{scene, test_fonts, NoMedia};
use fastframes_doc::{Diagnostic, Report};
use fastframes_render::{FrameCache, Renderer};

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
                "skipping: {} not available (run crates/text/tests/fonts/make_color_fonts.py)",
                path.display()
            );
            None
        }
    }
}

/// A `side` x `side` document declaring `regular`, `emoji` (the font under
/// test) and `colr` (the plain COLRv1 fixture), with one clip.
fn doc(side: u32, clip: &str) -> String {
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": {side}, "height": {side}, "fps": 30, "background": "#000000"}},
            "assets": {{"fonts": {{"regular": {{"src": "fonts/Pretendard-Regular.otf"}},
                                   "emoji": {{"src": "fonts/emoji.ttf"}},
                                   "colr": {{"src": "fonts/colr.ttf"}}}}}},
            "tracks": [{{"id": "t", "clips": [{clip}]}}]}}"##
    )
}

/// A text clip of `text` at `size` in `fonts`, `extra` added to its fields.
fn text(fonts: &str, size: u32, text: &str, extra: &str) -> String {
    format!(
        r##"{{"type": "text", "id": "x", "dur": 1, "font": {fonts}, "size": {size},
             "box": {{"x": 0, "y": 0, "w": 4000}}, "text": "{text}"{extra}}}"##
    )
}

/// The fonts [`doc`] declares, `emoji` being the font under test.
fn fonts_with(emoji: Arc<Vec<u8>>) -> Vec<(String, Arc<Vec<u8>>)> {
    let mut fonts = test_fonts();
    fonts.push(("emoji".to_string(), emoji));
    fonts.push((
        "colr".to_string(),
        emoji_font("COLRv1").expect("COLRv1 fixture"),
    ));
    fonts
}

fn build(json: &str, emoji: Arc<Vec<u8>>) -> Result<Renderer, Report> {
    Renderer::new(scene(json), fonts_with(emoji)).map(|(r, _)| r)
}

fn missing(report: &Report) -> &Diagnostic {
    report
        .diagnostics
        .iter()
        .find(|d| d.code == "missing_glyph")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics))
}

/// Checking a document that is refused, and how long it took.
fn refused(json: &str, emoji: Arc<Vec<u8>>) -> (Diagnostic, f64) {
    let start = Instant::now();
    let report = match build(json, emoji) {
        Ok(_) => panic!("renderer built"),
        Err(r) => r,
    };
    (missing(&report).clone(), start.elapsed().as_secs_f64())
}

/// How long it takes to build `json` and render its first frame.
fn render_time(json: &str, emoji: Arc<Vec<u8>>) -> f64 {
    let start = Instant::now();
    let r = build(json, emoji).unwrap_or_else(|r| panic!("{:#?}", r.diagnostics));
    r.render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .expect("frame renders");
    start.elapsed().as_secs_f64()
}

/// A clip outline is rasterized again every time a mask is built from it: a
/// 2,000-point zigzag around 100 blocks that each need a new mask is too
/// complex at any size the text could use, and the glyph comes from the next
/// font when there is one.
#[test]
fn rebuilt_clip_masks_are_too_complex() {
    let Some(font) = emoji_font("COLRv1Remask") else {
        return;
    };
    let json = doc(1080, &text(r#"["regular", "emoji"]"#, 100, "A😀", ""));
    let (d, _) = refused(&json, font.clone());
    assert!(d.message.contains("U+1F600"), "{}", d.message);
    assert!(
        d.message.contains("too complex to draw at 100 px"),
        "{}",
        d.message
    );
    assert!(
        d.next.iter().any(|n| n.contains("smaller size")),
        "{:?}",
        d.next
    );
    let json = doc(
        1080,
        &text(r#"["regular", "emoji", "colr"]"#, 100, "A😀", ""),
    );
    let r = build(&json, font.clone()).unwrap_or_else(|r| panic!("{:#?}", r.diagnostics));
    r.render_frame(0, &NoMedia, &mut FrameCache::new(false))
        .expect("the fallback draws");
    // The same character at two sizes is named at the larger one.
    let spans = r#"{"type": "text", "id": "x", "dur": 1, "box": {"x": 10, "y": 10, "w": 1000},
        "font": ["regular", "emoji"], "size": 100,
        "spans": [{"text": "A😀 "}, {"text": "B😀", "size": "2.5x"}]}"#;
    let (d, _) = refused(&doc(1080, spans), font);
    assert!(
        d.message.contains("too complex to draw at 250 px"),
        "{}",
        d.message
    );
}

/// An outline whose edges cross one another everywhere (three fills of a
/// 3,000-point star) is too complex at any size: smaller text does not help.
#[test]
fn tangled_outlines_are_too_complex_at_any_size() {
    let Some(font) = emoji_font("COLRv1Tangled") else {
        return;
    };
    let json = doc(270, &text(r#"["regular", "emoji"]"#, 10, "😀", ""));
    let (d, _) = refused(&json, font.clone());
    assert!(d.message.contains("at any size"), "{}", d.message);
    // The cause is named: the work of its outlines, not their points.
    assert!(
        d.message.contains("its layers and masks alone"),
        "{}",
        d.message
    );
    assert!(
        !d.next.iter().any(|n| n.contains("smaller size")),
        "{:?}",
        d.next
    );
    let json = doc(270, &text(r#"["emoji", "colr"]"#, 40, "😀", ""));
    assert!(build(&json, font).is_ok());
}

/// Twelve glyphs of 110 radial gradient fills each: fine together at 300 px,
/// too much for one node at 900 px (though each fits on its own), and a
/// single one is too complex at 2,000 px.
#[test]
fn gradient_heavy_glyphs_are_bounded_per_glyph_and_per_node() {
    let Some(font) = emoji_font("COLRv1Gradients") else {
        return;
    };
    let line: String = (0..12)
        .map(|i| char::from_u32(0x1F900 + i).unwrap())
        .collect();
    let json = doc(1080, &text(r#"["emoji"]"#, 300, &line, ""));
    assert!(build(&json, font.clone()).is_ok());
    let json = doc(1080, &text(r#"["emoji"]"#, 900, &line, ""));
    let (d, _) = refused(&json, font.clone());
    assert!(
        d.message.contains("drawn together at 900 px"),
        "{}",
        d.message
    );
    let json = doc(2048, &text(r#"["emoji"]"#, 2000, "\u{1F900}", ""));
    let (d, _) = refused(&json, font.clone());
    assert!(
        d.message.contains("too complex to draw at 2000 px"),
        "{}",
        d.message
    );
    let json = doc(2048, &text(r#"["emoji"]"#, 900, "\u{1F900}", ""));
    assert!(build(&json, font).is_ok());
}

/// Sixteen nested composites hold sixteen layers at once: at 4,000 px that
/// is more memory than one glyph may hold; at 2,000 px it is not.
#[test]
fn nested_layers_are_bounded_by_memory() {
    let Some(font) = emoji_font("COLRv1Nested") else {
        return;
    };
    let json = doc(4096, &text(r#"["emoji"]"#, 4000, "😀", ""));
    let (d, _) = refused(&json, font.clone());
    assert!(
        d.message.contains("too complex to draw at 4000 px"),
        "{}",
        d.message
    );
    let json = doc(4096, &text(r#"["emoji"]"#, 2000, "😀", ""));
    assert!(build(&json, font).is_ok());
}

/// An animated size is checked at the largest size it reaches.
#[test]
fn an_animated_size_is_checked_at_its_largest() {
    let Some(font) = emoji_font("COLRv1Gradients") else {
        return;
    };
    let anim = r#", "animate": [{"prop": "size", "from": 100, "to": 2000, "dur": 1}]"#;
    let json = doc(2048, &text(r#"["emoji"]"#, 100, "\u{1F900}", anim));
    let (d, _) = refused(&json, font);
    assert!(d.message.contains("at 2000 px"), "{}", d.message);
}

/// Text is checked at the size its parents scale it to: a group scaling a
/// 200 px glyph by 10 draws it at 2,000 px, and `check` says so.
#[test]
fn text_scaled_by_its_parents_is_checked_at_the_drawn_size() {
    let Some(font) = emoji_font("COLRv1Gradients") else {
        return;
    };
    let clip = format!(
        r#"{{"type": "group", "id": "g", "dur": 1, "transform": {{"scale": 10}},
            "children": [{{"type": "text", "id": "x", "dur": 1, "font": "emoji", "size": 200,
                "box": {{"x": 924, "y": 904, "w": 300}}, "text": "{}"}}]}}"#,
        '\u{1F900}'
    );
    let (d, _) = refused(&doc(2048, &clip), font);
    assert!(
        d.message
            .contains("too complex to draw at 2000 px after its group \"g\"'s scale 10"),
        "{}",
        d.message
    );
}

fn heavy(report: &Report) -> &Diagnostic {
    report
        .diagnostics
        .iter()
        .find(|d| d.code == "color_glyphs_too_heavy")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics))
}

/// One gradient glyph at 1,300 px, near the most one glyph may cost, in a
/// clip `id` from `start` for `dur` seconds.
fn near_cap(id: &str, start: f64, dur: f64) -> String {
    format!(
        r#"{{"type": "text", "id": "{id}", "at": {start}, "dur": {dur}, "font": "emoji",
             "size": 1300, "box": {{"x": 0, "y": 0, "w": 2048}}, "text": "{}"}}"#,
        '\u{1F900}'
    )
}

/// Each node fits its own budget, but the frame draws them all: forty
/// copies of a repeat, or twelve nodes at once, are refused before any frame
/// is drawn; the same nodes one after another are fine.
#[test]
fn color_glyphs_on_screen_together_are_bounded_per_frame() {
    let Some(font) = emoji_font("COLRv1Gradients") else {
        return;
    };
    let repeat = format!(
        r#"{{"type": "repeat", "id": "r", "dur": 1, "count": 40,
            "offset": {{"x": 0.37, "y": 0.11}}, "children": [{}]}}"#,
        near_cap("x", 0.0, 1.0)
    );
    let report = build(&doc(2048, &repeat), font.clone())
        .err()
        .expect("refused");
    let d = heavy(&report);
    assert!(d.message.contains("at 0.00 s"), "{}", d.message);
    assert!(d.message.contains("\"x\" (40 copies)"), "{}", d.message);
    assert!(
        d.next.iter().any(|n| n.contains("fewer copies")),
        "{:?}",
        d.next
    );
    let together: Vec<String> = (0..12)
        .map(|i| near_cap(&format!("n{i}"), 0.5, 1.0))
        .collect();
    let group = |children: &[String]| {
        format!(
            r#"{{"type": "group", "id": "g", "dur": 13, "children": [{}]}}"#,
            children.join(", ")
        )
    };
    let report = build(&doc(2048, &group(&together)), font.clone())
        .err()
        .expect("refused");
    let d = heavy(&report);
    assert!(d.message.contains("at 0.50 s"), "{}", d.message);
    // Each of many nodes has a small share; the heaviest together, more.
    assert!(d.message.contains("8.3%"), "{}", d.message);
    assert!(
        d.message.contains("(these 3 of 12 nodes: 25%)"),
        "{}",
        d.message
    );
    let apart: Vec<String> = (0..12)
        .map(|i| near_cap(&format!("n{i}"), i as f64, 1.0))
        .collect();
    assert!(build(&doc(2048, &group(&apart)), font).is_ok());
}

/// Copies of a repeat with a delay show at their own times: ten copies of a
/// heavy glyph each shown for half a second, a second apart, are never on
/// screen together; without the delay they are.
#[test]
fn delayed_repeat_copies_count_while_they_show() {
    let Some(font) = emoji_font("COLRv1Gradients") else {
        return;
    };
    let repeat = |delay: f64| {
        format!(
            r#"{{"type": "repeat", "id": "r", "dur": 11, "count": 10, "delay": {delay},
                "offset": {{"x": 0.37}}, "children": [{}]}}"#,
            near_cap("x", 0.0, 0.5)
        )
    };
    assert!(build(&doc(2048, &repeat(1.0)), font.clone()).is_ok());
    let report = build(&doc(2048, &repeat(0.02)), font)
        .err()
        .expect("refused");
    heavy(&report);
}

/// Text whose layout changes over time is priced for every layout it can
/// take: re-wrapping moves glyphs to other sub-pixel positions, so each
/// color glyph counts as a raster of its own. Three 1,300 px glyphs that
/// wrap one per line at the start share one raster there, but not once the
/// box is wide enough for one line; `check` refuses what a frame would.
#[test]
fn text_that_rewraps_is_priced_for_every_layout() {
    let Some(font) = emoji_font("COLRv1Gradients") else {
        return;
    };
    let three = "\u{1F900}\u{1F900}\u{1F900}";
    let wrapping = |extra: &str| {
        let clip = format!(
            r##"{{"type": "text", "id": "x", "dur": 1, "font": "emoji", "size": 1300,
                "box": {{"x": 0, "y": 0, "w": 1400}}, "text": "{three}", "overflow": "visible",
                "line_height": 1.0, "letter_spacing": 0.5,
                "shadow": {{"dx": 3, "dy": 3, "blur": 0, "color": "#000000"}}{extra}}}"##
        );
        doc(3840, &clip)
    };
    // Static: one line per glyph, one raster.
    assert!(build(&wrapping(""), font.clone()).is_ok());
    let animated = r#", "animate": [{"prop": "box.w", "from": 1400, "to": 3840, "dur": 1}]"#;
    let (d, _) = refused(&wrapping(animated), font.clone());
    assert!(d.message.contains("drawn together"), "{}", d.message);
    // A column stack stretching the text to its animated width.
    let stack = format!(
        r##"{{"type": "stack", "id": "s", "dur": 1, "direction": "column", "align": "stretch",
            "box": {{"x": 0, "y": 0, "w": 4000}},
            "animate": [{{"prop": "box.w", "from": 4000, "to": 1400, "dur": 1}}],
            "children": [{{"type": "text", "id": "x", "dur": 1, "font": "emoji", "size": 1300,
                "text": "{three}", "overflow": "visible", "line_height": 1.0003,
                "shadow": {{"dx": 3, "dy": 3, "blur": 0, "color": "#000000"}}}}]}}"##
    );
    let report = build(&doc(3840, &stack), font).err().expect("refused");
    missing(&report);
}

/// A gradient of more color stops than drawing allows is refused at any
/// size, and the message says so.
#[test]
fn a_gradient_with_too_many_stops_is_named() {
    let Some(font) = emoji_font("COLRv1ManyStops") else {
        return;
    };
    let json = doc(1080, &text(r#"["emoji"]"#, 40, "\u{1F600}", ""));
    let report = build(&json, font).err().expect("refused");
    let d = missing(&report);
    assert!(
        d.message
            .contains("a gradient of more than 256 color stops"),
        "{}",
        d.message
    );
}

/// A bitmap font whose 64 ppem strike is damaged, with text whose size
/// moves through every strike: the font is refused for the whole animation
/// (the next font draws the glyph at every frame, with a warning), or, with
/// no later font, the text is refused. No frame is drawn blank. Small images
/// are found damaged while laying out, large ones once the document is
/// within its budgets: the rule is the same.
#[test]
fn a_damaged_strike_is_refused_for_the_whole_animation() {
    for fixture in ["sbixStrikes", "sbixStrikesLarge"] {
        let Some(font) = emoji_font(fixture) else {
            return;
        };
        let grow = r#", "animate": [{"prop": "size", "from": 20, "to": 300, "dur": 1}]"#;
        // With the plain COLR font after it.
        let json = doc(1080, &text(r#"["emoji", "colr"]"#, 20, "\u{1F600}", grow));
        let (r, report) = Renderer::new(scene(&json), fonts_with(font.clone()))
            .unwrap_or_else(|r| panic!("{fixture}: {:#?}", r.diagnostics));
        let w = report
            .diagnostics
            .iter()
            .find(|d| d.code == "color_glyph_fallback")
            .unwrap_or_else(|| panic!("{fixture}: {:#?}", report.diagnostics));
        assert!(w.message.contains("damaged"), "{}", w.message);
        for frame in 0..30 {
            let img = r
                .render_frame(frame, &NoMedia, &mut FrameCache::new(false))
                .unwrap_or_else(|e| panic!("{fixture}: frame {frame}: {e}"));
            assert!(
                img.rgba.chunks(4).any(|p| p[0] > 0 || p[1] > 0 || p[2] > 0),
                "{fixture}: frame {frame} is blank"
            );
        }
        // Without one.
        let json = doc(1080, &text(r#"["emoji"]"#, 20, "\u{1F600}", grow));
        let report = build(&json, font.clone()).err().expect("refused");
        let d = missing(&report);
        assert!(d.message.contains("damaged"), "{fixture}: {}", d.message);
        // A size that only ever uses a good strike is fine.
        let json = doc(1080, &text(r#"["emoji"]"#, 20, "\u{1F600}", ""));
        assert!(build(&json, font).is_ok(), "{fixture}");
    }
}

/// Text that shrinks into a width that changes (animated, or given by a
/// stack) may be drawn at any size down to `min_size`: a damaged strike in
/// that range is found by `check`. The next font draws the glyph at every
/// frame with a warning, inside a stack too; a large damaged image in text a
/// stack stretches is refused.
#[test]
fn shrinking_text_is_checked_at_every_size_it_may_take() {
    let (Some(small), Some(large)) = (emoji_font("sbixStrikes"), emoji_font("sbixStrikesLarge"))
    else {
        return;
    };
    let smiles = "\u{1F600}".repeat(10);
    let animated = format!(
        r#"{{"id": "x", "type": "text", "dur": 1, "box": {{"x": 40, "y": 100, "w": 1000, "h": 130}},
            "font": ["emoji", "colr"], "size": 100, "min_size": 20, "overflow": "shrink",
            "text": "{}", "animate": [{{"prop": "box.w", "from": 1000, "to": 300, "dur": 0.5}}]}}"#,
        "\u{1F600}".repeat(6)
    );
    let stacked = |fonts: &str| {
        format!(
            r#"{{"id": "s", "type": "stack", "dur": 1, "direction": "column", "align": "stretch",
                "box": {{"x": 40, "y": 100, "w": 520}},
                "children": [{{"id": "x", "type": "text", "dur": 1, "box": {{"h": 130}},
                "font": {fonts}, "size": 100, "min_size": 20, "overflow": "shrink", "text": "{smiles}"}}]}}"#
        )
    };
    for clip in [animated, stacked(r#"["emoji", "colr"]"#)] {
        let (r, report) = Renderer::new(scene(&doc(1080, &clip)), fonts_with(small.clone()))
            .unwrap_or_else(|r| panic!("{:#?}", r.diagnostics));
        let w = report
            .diagnostics
            .iter()
            .find(|d| d.code == "color_glyph_fallback")
            .unwrap_or_else(|| panic!("{clip}: {:#?}", report.diagnostics));
        assert!(w.message.contains("damaged"), "{}", w.message);
        for frame in 0..30 {
            r.render_frame(frame, &NoMedia, &mut FrameCache::new(false))
                .unwrap_or_else(|e| panic!("{clip}: frame {frame}: {e}"));
        }
    }
    let report = build(&doc(1080, &stacked(r#"["emoji", "colr"]"#)), large)
        .err()
        .expect("refused");
    assert!(missing(&report).message.contains("damaged"));
}

/// A fallback is reported once per character and font, also when several
/// spans or cues use the character.
#[test]
fn a_color_glyph_fallback_is_reported_once() {
    let Some(font) = emoji_font("sbixStrikes") else {
        return;
    };
    let spans = r##"{"id": "x", "type": "text", "dur": 1, "box": {"x": 10, "y": 10, "w": 1000},
        "font": ["regular", "emoji", "colr"], "size": 48,
        "spans": [{"text": "A😀 "}, {"text": "😀", "size": "1.2x", "fill": "#ff0000"}]}"##;
    let cues = r#"{"id": "x", "type": "captions", "dur": 2, "box": {"x": 10, "y": 10, "w": 1000},
        "font": "regular", "fallback": ["emoji", "colr"], "size": 48,
        "cues": [{"text": "😀 one", "start": 0, "end": 1}, {"text": "two 😀", "start": 1, "end": 2}]}"#;
    for clip in [spans, cues] {
        let (_, report) = Renderer::new(scene(&doc(1080, clip)), fonts_with(font.clone()))
            .unwrap_or_else(|r| panic!("{:#?}", r.diagnostics));
        let n = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "color_glyph_fallback")
            .count();
        assert_eq!(n, 1, "{clip}: {:#?}", report.diagnostics);
    }
}

/// Bitmap images are decoded (to find damaged ones) only once the frame
/// budget is met: fifteen nodes of twenty different 2,048 x 2,048 images
/// each are refused together from the images' headers, quickly.
#[test]
fn bitmap_images_are_not_decoded_for_a_refused_document() {
    let Some(font) = emoji_font("sbixLarge") else {
        return;
    };
    let nodes: Vec<String> = (0..15)
        .map(|n| {
            let line: String = (0..20)
                .map(|i| char::from_u32(0x1FA00 + n * 4 + i).unwrap())
                .collect();
            text(r#"["emoji"]"#, 40, &line, "").replace(r#""id": "x""#, &format!(r#""id": "n{n}""#))
        })
        .collect();
    let group = format!(
        r#"{{"type": "group", "id": "g", "dur": 1, "children": [{}]}}"#,
        nodes.join(", ")
    );
    let start = Instant::now();
    let report = build(&doc(1080, &group), font).err().expect("refused");
    let took = start.elapsed().as_secs_f64();
    heavy(&report);
    assert!(
        !report.diagnostics.iter().any(|d| d.code == "missing_glyph"),
        "{:#?}",
        report.diagnostics
    );
    assert!(took < 1.0, "{took}");
}

/// Decoding a bitmap glyph costs as much as its PNG header says it holds:
/// a hundred different 2,048 x 2,048 images in one node are too much even
/// at 40 px, refused from their headers without decoding any. Two are
/// within the budget, so they are decoded, and found damaged.
#[test]
fn bitmap_glyphs_are_charged_for_decoding() {
    let Some(font) = emoji_font("sbixLarge") else {
        return;
    };
    let line: String = (0..100)
        .map(|i| char::from_u32(0x1FA00 + i).unwrap())
        .collect();
    let json = doc(1080, &text(r#"["emoji"]"#, 40, &line, ""));
    let (d, took) = refused(&json, font.clone());
    assert!(
        d.message.contains("drawn together at 40 px"),
        "{}",
        d.message
    );
    assert!(took < 2.0, "{took}");
    let json = doc(1080, &text(r#"["emoji"]"#, 40, "\u{1FA00}\u{1FA01}", ""));
    let (d, _) = refused(&json, font);
    assert!(d.message.contains("damaged"), "{}", d.message);
}

/// Wall-clock checks of the attacks above on this machine: an accepted frame
/// stays within a few seconds and a refusal is quick. Run with `--ignored`
/// on an otherwise idle machine.
#[test]
#[ignore]
fn budget_attacks_are_quick() {
    let fonts = [
        "COLRv1Remask",
        "COLRv1Tangled",
        "COLRv1Gradients",
        "COLRv1Nested",
    ];
    let Some(fonts) = fonts
        .iter()
        .map(|f| emoji_font(f))
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let line: String = (0..12)
        .map(|i| char::from_u32(0x1F900 + i).unwrap())
        .collect();
    let refusals = [
        (0, doc(1080, &text(r#"["emoji"]"#, 100, "😀", ""))),
        (1, doc(1080, &text(r#"["emoji"]"#, 100, "😀", ""))),
        (2, doc(1080, &text(r#"["emoji"]"#, 900, &line, ""))),
        (3, doc(4096, &text(r#"["emoji"]"#, 4000, "😀", ""))),
    ];
    for (i, json) in &refusals {
        let (_, took) = refused(json, fonts[*i].clone());
        println!("refused {i}: {took:.3} s");
        assert!(took < 0.5, "{i}: {took}");
    }
    let accepted = [
        (2, doc(1080, &text(r#"["emoji"]"#, 300, &line, ""))),
        (2, doc(2048, &text(r#"["emoji"]"#, 900, "\u{1F900}", ""))),
        (3, doc(2048, &text(r#"["emoji"]"#, 2000, "😀", ""))),
    ];
    for (i, json) in &accepted {
        let took = render_time(json, fonts[*i].clone());
        println!("accepted {i}: {took:.3} s");
        assert!(took < 3.0, "{i}: {took}");
    }
}
