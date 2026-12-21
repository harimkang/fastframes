//! Complex scripts and bidirectional text through the renderer: decorations and
//! highlights over reordered lines, logical stagger and caption words, the
//! `font_lacks_script` warning, the ligature lint in right-to-left text, and goldens.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::{assert_golden, font_bytes, px, scene, NoMedia};
use fastframes_doc::Report;
use fastframes_render::{FrameCache, Image, Renderer};
use fastframes_text::{
    layout_runs, Align, BreakMode, Direction, FontDb, ParaStyle, Run, RunStyle, TextLayout,
};

// --- helpers -------------------------------------------------------------------

/// `crates/text/tests/fonts/NotoSans<script>-subset.ttf`, or `None` with a note.
fn script_font(script: &str) -> Option<Arc<Vec<u8>>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../text/tests/fonts")
        .join(format!("NotoSans{script}-subset.ttf"));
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
                "skipping {}: {} not available (see crates/text/tests/fonts/README.md)",
                std::thread::current().name().unwrap_or("test"),
                path.display()
            );
            None
        }
    }
}

/// Pretendard regular and bold plus the four script subsets, by document name.
fn fonts() -> Option<Vec<(String, Arc<Vec<u8>>)>> {
    let mut out = vec![
        ("regular".to_string(), font_bytes("Pretendard-Regular.otf")),
        ("bold".to_string(), font_bytes("Pretendard-Bold.otf")),
    ];
    for (name, script) in [
        ("arabic", "Arabic"),
        ("hebrew", "Hebrew"),
        ("devanagari", "Devanagari"),
        ("thai", "Thai"),
    ] {
        out.push((name.to_string(), script_font(script)?));
    }
    Some(out)
}

/// A 270x480, 30 fps document on `background` declaring the fonts of [`fonts`], each
/// clip on its own track.
fn script_doc(background: &str, clips: &[&str]) -> String {
    let tracks: Vec<String> = clips
        .iter()
        .enumerate()
        .map(|(i, c)| format!(r#"{{"id": "t{i}", "clips": [{c}]}}"#))
        .collect();
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 270, "height": 480, "fps": 30, "background": "{background}"}},
            "assets": {{"fonts": {{"regular": {{"src": "fonts/Pretendard-Regular.otf"}},
                                   "bold": {{"src": "fonts/Pretendard-Bold.otf"}},
                                   "arabic": {{"src": "fonts/arabic.ttf"}},
                                   "hebrew": {{"src": "fonts/hebrew.ttf"}},
                                   "devanagari": {{"src": "fonts/devanagari.ttf"}},
                                   "thai": {{"src": "fonts/thai.ttf"}}}}}},
            "tracks": [{}]}}"##,
        tracks.join(", ")
    )
}

fn build(json: &str, fonts: Vec<(String, Arc<Vec<u8>>)>) -> Result<(Renderer, Report), Report> {
    Renderer::new(scene(json), fonts)
}

fn renderer(json: &str) -> Option<Renderer> {
    let fonts = fonts()?;
    match build(json, fonts) {
        Ok((r, _)) => Some(r),
        Err(report) => panic!("renderer failed: {:#?}", report.diagnostics),
    }
}

fn render(r: &Renderer, frame: u64) -> Image {
    r.render_frame(frame, &NoMedia, &mut FrameCache::new(false))
        .expect("frame renders")
}

fn codes(report: &Report) -> Vec<String> {
    report.diagnostics.iter().map(|d| d.code.clone()).collect()
}

/// `spans` (text, font names) laid out like a text node at `size` in a 250 px box.
fn lay(spans: &[(&str, &[&str])], size: f32, direction: Direction) -> TextLayout {
    let mut db = FontDb::new();
    for (name, data) in fonts().expect("fonts") {
        db.add(&name, data).unwrap();
    }
    let runs: Vec<Run> = spans
        .iter()
        .map(|(t, f)| Run {
            text: t,
            style: RunStyle {
                fonts: f.iter().map(|n| db.id(n).unwrap()).collect(),
                size,
                letter_spacing: 0.0,
                ligatures: true,
            },
        })
        .collect();
    let para = ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction,
    };
    layout_runs(&db, &runs, &para, Some(250.0)).unwrap()
}

/// `[x0, x1]` of the cluster starting at `byte`: from its leftmost glyph to its
/// rightmost advance.
fn cluster(l: &TextLayout, byte: u32) -> [f32; 2] {
    let gs: Vec<_> = l.glyphs.iter().filter(|g| g.byte == byte).collect();
    assert!(!gs.is_empty(), "no glyph at byte {byte}");
    [
        gs.iter().map(|g| g.x).fold(f32::MAX, f32::min),
        gs.iter().map(|g| g.x + g.advance).fold(f32::MIN, f32::max),
    ]
}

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

// --- decorations over reordered lines --------------------------------------------

const HEBREW_FONTS: &[&str] = &["regular", "hebrew"];

/// "ab" + "c אב" + "ג def": the middle span starts in the Latin word and ends inside
/// the Hebrew one, which is reversed: visually "ab[c ]ג[בא] def".
fn crossing(field: &str, value: &str) -> String {
    format!(
        r##"{{"type": "text", "id": "t", "dur": 1, "font": ["regular", "hebrew"], "size": 30,
            "box": {{"x": 10, "y": 10, "w": 250}},
            "spans": [{{"text": "ab"}}, {{"text": "c אב", "{field}": {value}}}, {{"text": "ג def"}}]}}"##
    )
}

fn crossing_layout() -> TextLayout {
    lay(
        &[
            ("ab", HEBREW_FONTS),
            ("c אב", HEBREW_FONTS),
            ("ג def", HEBREW_FONTS),
        ],
        30.0,
        Direction::Auto,
    )
}

#[test]
fn an_underline_across_a_direction_change_is_split() {
    let Some(off) = renderer(&script_doc("#000000", &[&crossing("underline", "false")])) else {
        return;
    };
    let on = renderer(&script_doc("#000000", &[&crossing("underline", "true")])).unwrap();
    let d = diff(&render(&off, 0), &render(&on, 0));
    assert!(!d.is_empty());
    let l = crossing_layout();
    // c=2 ' '=3 א=4 ב=6 ג=8
    let left = [cluster(&l, 2)[0], cluster(&l, 3)[1]];
    let right = [cluster(&l, 6)[0], cluster(&l, 4)[1]];
    let gimel = cluster(&l, 8);
    assert!(left[1] <= gimel[0] + 0.01 && gimel[1] <= right[0] + 0.01);
    let within =
        |x: u32, r: [f32; 2]| (x as f32) + 1.0 >= 10.0 + r[0] && (x as f32) <= 10.0 + r[1] + 1.0;
    for &(x, y) in &d {
        assert!(within(x, left) || within(x, right), "({x}, {y})");
    }
    assert!(d.iter().any(|&(x, _)| within(x, left)));
    assert!(d.iter().any(|&(x, _)| within(x, right)));
    // Nothing under the gimel, which is not in the span.
    let g0 = (10.0 + gimel[0]).ceil() as u32 + 1;
    let g1 = (10.0 + gimel[1]).floor() as u32 - 1;
    assert!(!d.iter().any(|&(x, _)| (g0..=g1).contains(&x)));
}

#[test]
fn a_highlight_across_a_direction_change_is_two_rectangles() {
    let Some(r) = renderer(&script_doc(
        "#000000",
        &[&crossing("highlight", "\"#ffff00\"")],
    )) else {
        return;
    };
    let img = render(&r, 0);
    let l = crossing_layout();
    let gimel = cluster(&l, 8);
    let yellow = |p: [u8; 4]| p[0] > 200 && p[1] > 200 && p[2] < 80;
    let columns: Vec<u32> = (0..img.width)
        .filter(|&x| (0..img.height).any(|y| yellow(px(&img, x, y))))
        .collect();
    let mid = 10.0 + (gimel[0] + gimel[1]) / 2.0;
    assert!(columns.iter().any(|&x| (x as f32) < mid));
    assert!(columns.iter().any(|&x| (x as f32) > mid));
    assert!(
        !columns.contains(&(mid as u32)),
        "the gimel is not highlighted"
    );
}

#[test]
fn a_highlight_covers_a_letter_whose_dots_come_first() {
    // In Noto Sans Arabic the dot of ب is its own zero-advance glyph, drawn before the
    // letter's body; the highlight still starts at the body's left edge.
    let Some(r) = renderer(&script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "arabic", "size": 60,
              "fill": "#00000000", "box": {"x": 10, "y": 10, "w": 250},
              "spans": [{"text": "مرح"}, {"text": "ب", "highlight": "#ffff00"}, {"text": "ا"}]}"##,
        ],
    )) else {
        return;
    };
    let img = render(&r, 0);
    let l = lay(
        &[("مرح", &["arabic"]), ("ب", &["arabic"]), ("ا", &["arabic"])],
        60.0,
        Direction::Auto,
    );
    let [x0, x1] = cluster(&l, 6);
    let yellow = |p: [u8; 4]| p[0] > 200 && p[1] > 200 && p[2] < 80;
    for x in ((10.0 + x0).ceil() as u32 + 1)..((10.0 + x1).floor() as u32) {
        assert!(
            (0..img.height).any(|y| yellow(px(&img, x, y))),
            "column {x} of {x0}..{x1} has no highlight"
        );
    }
    let outside = count(&img, |x, _, p| {
        yellow(p) && ((x as f32) < 10.0 + x0 - 1.0 || (x as f32) > 10.0 + x1 + 1.0)
    });
    assert_eq!(outside, 0);
}

// --- logical order ----------------------------------------------------------------

#[test]
fn stagger_over_hebrew_shows_the_first_letter_first() {
    // Unit i appears at i seconds; the first letter is the rightmost.
    let Some(r) = renderer(&script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 5, "font": "hebrew", "size": 60,
              "box": {"x": 10, "y": 10, "w": 250}, "text": "אבג",
              "stagger": {"unit": "char", "each": 1,
                          "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.03}]}}"##,
        ],
    )) else {
        return;
    };
    let l = lay(&[("אבג", &["hebrew"])], 60.0, Direction::Auto);
    let alef = cluster(&l, 0);
    let gimel = cluster(&l, 4);
    let img = render(&r, 15);
    let lit_in = |r: [f32; 2]| {
        count(&img, |x, _, p| {
            p[..3] != [0, 0, 0] && (x as f32) >= 10.0 + r[0] && (x as f32) < 10.0 + r[1]
        })
    };
    assert!(lit_in(alef) > 20);
    assert_eq!(lit_in(gimel), 0);
}

#[test]
fn captions_mark_the_active_arabic_word() {
    let Some(r) = renderer(&script_doc(
        "#000000",
        &[
            r##"{"type": "captions", "id": "c", "dur": 2, "font": "arabic", "size": 40,
              "align": "center", "box": {"x": 10, "y": 100, "w": 250, "h": 120},
              "active": {"fill": "#ff0000"},
              "cues": [{"text": "مرحبا بالعالم", "start": 0, "end": 2,
                        "words": [{"text": "مرحبا", "start": 0, "end": 1},
                                  {"text": "بالعالم", "start": 1, "end": 2}]}]}"##,
        ],
    )) else {
        return;
    };
    let red_x = |img: &Image| {
        let xs: Vec<u32> = (0..img.width)
            .filter(|&x| (0..img.height).any(|y| px(img, x, y) == [255, 0, 0, 255]))
            .collect();
        (xs.iter().sum::<u32>() as f32) / (xs.len().max(1) as f32)
    };
    // The first word is on the right, the second on the left.
    let first = red_x(&render(&r, 15));
    let second = red_x(&render(&r, 45));
    assert!(first > 135.0 && second < 135.0, "{first} {second}");
}

// --- auto layout -------------------------------------------------------------------

/// Pixels of `img` that are not the black background, as `[x0, y0, x1, y1]`
/// (exclusive ends), or `None` when there are none.
fn ink(img: &Image) -> Option<[u32; 4]> {
    let mut b: Option<[u32; 4]> = None;
    for y in 0..img.height {
        for x in 0..img.width {
            if px(img, x, y)[..3] != [0, 0, 0] {
                let r = b.get_or_insert([x, y, x + 1, y + 1]);
                *r = [r[0].min(x), r[1].min(y), r[2].max(x + 1), r[3].max(y + 1)];
            }
        }
    }
    b
}

#[test]
fn arabic_in_a_stack_is_measured_as_it_is_drawn() {
    const WORDS: &str = "مرحبا بالعالم";
    let long = format!("{WORDS} {WORDS} {WORDS}");
    // Sized by its content in a row, and stretched by a 160 px column.
    let content = format!(
        r##"{{"type": "stack", "id": "row", "dur": 2, "direction": "row", "box": {{"x": 20, "y": 40}},
            "children": [{{"type": "text", "id": "t", "dur": 2, "text": "{WORDS}", "font": "arabic",
                          "size": 32, "fill": "#ffffff"}}]}}"##
    );
    let stretched = format!(
        r##"{{"type": "stack", "id": "col", "dur": 2, "align": "stretch", "box": {{"x": 20, "y": 40, "w": 160}},
            "children": [{{"type": "text", "id": "t", "dur": 2, "text": "{long}", "font": "arabic",
                          "size": 28, "fill": "#ffffff"}}]}}"##
    );
    let fixed = format!(
        r##"{{"type": "text", "id": "t", "dur": 2, "text": "{long}", "font": "arabic", "size": 28,
            "fill": "#ffffff", "box": {{"x": 20, "y": 40, "w": 160}}}}"##
    );
    let Some(r) = renderer(&script_doc("#000000", &[&content])) else {
        return;
    };
    let t = r.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    let row = r
        .layout_at(0)
        .into_iter()
        .find(|b| b.id == "row")
        .unwrap()
        .bounds;
    // The row is as wide as the laid-out text.
    let content = t.text.unwrap().content;
    assert!(
        (content[2] - content[0] - (row[2] - row[0])).abs() < 0.01,
        "{content:?} in {row:?}"
    );
    // The ink lies across the row (marks may overhang it by a pixel or two)
    // and spans nearly all of it: the text was measured with the shaping it
    // is drawn with.
    let drawn = ink(&render(&r, 0)).expect("text draws");
    assert!(
        drawn[0] as f32 >= row[0] - 2.0 && drawn[2] as f32 <= row[2] + 2.0,
        "{drawn:?} in {row:?}"
    );
    assert!(
        (drawn[2] - drawn[0]) as f32 > 0.85 * (row[2] - row[0]),
        "{drawn:?} in {row:?}"
    );
    // Stretched, it is laid out and drawn exactly like text with that width.
    let s = renderer(&script_doc("#000000", &[&stretched])).unwrap();
    let f = renderer(&script_doc("#000000", &[&fixed])).unwrap();
    let st = s.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    let ft = f.layout_at(0).into_iter().find(|b| b.id == "t").unwrap();
    assert_eq!(st.bounds, ft.bounds);
    let (stx, ftx) = (st.text.unwrap(), ft.text.unwrap());
    assert!(stx.lines > 1, "{stx:?}");
    assert_eq!(stx.lines, ftx.lines);
    assert_eq!(stx.content, ftx.content);
    let (si, fi) = (render(&s, 0), render(&f, 0));
    assert!(
        diff(&si, &fi).is_empty(),
        "stretched and fixed draw differently"
    );
    let col = s
        .layout_at(0)
        .into_iter()
        .find(|b| b.id == "col")
        .unwrap()
        .bounds;
    let drawn = ink(&si).expect("text draws");
    assert!(
        drawn[0] as f32 >= col[0] - 2.0 && drawn[2] as f32 <= col[2] + 2.0,
        "{drawn:?} in {col:?}"
    );
}

// --- diagnostics ------------------------------------------------------------------

/// `data` with its `GSUB` table renamed (keeping the table directory sorted).
fn without_gsub(data: &[u8]) -> Arc<Vec<u8>> {
    let mut out = data.to_vec();
    let tables = u16::from_be_bytes([out[4], out[5]]) as usize;
    for i in 0..tables {
        let at = 12 + 16 * i;
        if &out[at..at + 4] == b"GSUB" {
            out[at..at + 4].copy_from_slice(b"GSUA");
        }
    }
    Arc::new(out)
}

#[test]
fn a_font_without_arabic_rules_is_a_warning() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    for f in &mut fonts {
        if f.0 == "arabic" {
            f.1 = without_gsub(&f.1);
        }
    }
    let json = script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "arabic", "size": 40,
              "box": {"x": 10, "y": 10, "w": 250}, "text": "مرحبا"}"##,
        ],
    );
    let (_, report) = build(&json, fonts.clone()).expect("a warning does not stop rendering");
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "font_lacks_script")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert_eq!(d.severity, fastframes_doc::Severity::Warning);
    assert_eq!(d.category, fastframes_doc::Category::Legibility);
    assert!(
        d.message.contains("Arabic") && d.message.contains("\"arabic\""),
        "{}",
        d.message
    );
    assert!(!d.next.is_empty());
    assert_eq!(d.path, "/tracks/0/clips/0/font");
    // A span with its own font is pointed at.
    let spans = script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
              "box": {"x": 10, "y": 10, "w": 250},
              "spans": [{"text": "Hi "}, {"text": "مرحبا", "font": "arabic"}]}"##,
        ],
    );
    let (_, report) = build(&spans, fonts.clone()).unwrap();
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "font_lacks_script")
        .unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
    assert_eq!(d.path, "/tracks/0/clips/0/spans/1/font");
    // With the font's rules, no warning.
    let (_, report) = build(&json, self::fonts().unwrap()).unwrap();
    assert!(!codes(&report).contains(&"font_lacks_script".to_string()));
}

#[test]
fn mongolian_is_unsupported() {
    let Some(fonts) = fonts() else {
        return;
    };
    let json = script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
              "box": {"x": 10, "y": 10, "w": 250}, "text": "ᠮᠣᠩᠭᠣᠯ"}"##,
        ],
    );
    let report = build(&json, fonts).err().expect("an error");
    assert!(codes(&report).contains(&"unsupported_script".to_string()));
}

#[test]
fn a_ligature_split_by_spans_in_right_to_left_text_warns() {
    // "->" forms one glyph in Pretendard; here it sits in a right-to-left paragraph.
    let doc = |later: &str| {
        script_doc(
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": ["regular", "arabic"], "size": 40,
                    "direction": "rtl", "box": {{"x": 0, "y": 0, "w": 260}},
                    "spans": [{{"text": "مرحبا x-"}}, {later}, {{"text": "y"}}]}}"##
            )],
        )
    };
    let report = |later: &str| build(&doc(later), fonts().unwrap()).unwrap().1;
    if fonts().is_none() {
        return;
    }
    let r = report(r##"{"text": ">", "fill": "#ff0000"}"##);
    assert!(
        codes(&r).contains(&"span_splits_ligature".to_string()),
        "{:#?}",
        r.diagnostics
    );
    let r = report(r##"{"text": ">", "fill": "#ff0000", "ligatures": false}"##);
    assert!(!codes(&r).contains(&"span_splits_ligature".to_string()));
    // Arabic letters keep their own glyphs across a span boundary: no warning.
    let json = script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "arabic", "size": 40,
              "box": {"x": 0, "y": 0, "w": 260},
              "spans": [{"text": "مر"}, {"text": "حبا", "fill": "#ff0000"}]}"##,
        ],
    );
    let (_, r) = build(&json, fonts().unwrap()).unwrap();
    assert!(!codes(&r).contains(&"span_splits_ligature".to_string()));
}

/// A Devanagari syllable is one cluster whatever the ligature setting, so the lint
/// only suggests moving the span boundary.
#[test]
fn a_syllable_split_by_spans_suggests_moving_the_boundary() {
    let Some(fonts) = fonts() else {
        return;
    };
    let json = script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "devanagari", "size": 40,
              "ligatures": false, "box": {"x": 0, "y": 0, "w": 260},
              "spans": [{"text": "क्ष"}, {"text": "ि", "fill": "#ff0000"}]}"##,
        ],
    );
    let (_, r) = build(&json, fonts).unwrap();
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "span_splits_ligature")
        .unwrap_or_else(|| panic!("{:#?}", r.diagnostics));
    assert!(
        !d.next.iter().any(|n| n.contains("Set `ligatures`")),
        "{:?}",
        d.next
    );
    assert!(
        d.next.iter().any(|n| n.contains("boundary")),
        "{:?}",
        d.next
    );
}

#[test]
fn a_span_boundary_inside_an_arabic_word_keeps_joining() {
    let whole = lay(&[("مرحبا", &["arabic"])], 40.0, Direction::Auto);
    let split = lay(
        &[("مر", &["arabic"]), ("حبا", &["arabic"])],
        40.0,
        Direction::Auto,
    );
    let ids = |l: &TextLayout| l.glyphs.iter().map(|g| (g.id, g.x)).collect::<Vec<_>>();
    assert_eq!(ids(&split), ids(&whole));
}

// --- goldens ---------------------------------------------------------------------

#[test]
fn golden_text_arabic_bidi() {
    let Some(r) = renderer(&script_doc(
        "#101820",
        &[
            r##"{"type": "text", "id": "title", "dur": 1, "font": "arabic", "size": 44,
              "align": "right", "box": {"x": 15, "y": 30, "w": 240}, "text": "مرحبا بالعالم"}"##,
            r##"{"type": "text", "id": "rtl", "dur": 1, "font": ["arabic", "regular"], "size": 28,
              "align": "right", "line_height": 1.4, "box": {"x": 15, "y": 120, "w": 240},
              "spans": [{"text": "مرحبا "},
                        {"text": "fastframes", "fill": "#ffcc00", "underline": true},
                        {"text": " 2026 بالعالم", "highlight": "#2a6df4"}]}"##,
            r##"{"type": "text", "id": "ltr", "dur": 1, "font": ["regular", "arabic"], "size": 28,
              "line_height": 1.4, "box": {"x": 15, "y": 250, "w": 240},
              "spans": [{"text": "Hell"},
                        {"text": "o مر", "fill": "#ff5a5a", "underline": true},
                        {"text": "حبا world"}]}"##,
            r##"{"type": "text", "id": "hebrew", "dur": 1, "font": "hebrew", "size": 34,
              "align": "center", "box": {"x": 15, "y": 370, "w": 240}, "text": "שלום עולם",
              "shadow": {"dx": 0, "dy": 3, "blur": 4, "color": "#000000aa"}}"##,
        ],
    )) else {
        return;
    };
    assert_golden("text-arabic-bidi", &render(&r, 0));
}

#[test]
fn golden_text_devanagari() {
    let Some(r) = renderer(&script_doc(
        "#1a1020",
        &[
            r##"{"type": "text", "id": "hello", "dur": 1, "font": "devanagari", "size": 40,
              "align": "center", "box": {"x": 15, "y": 40, "w": 240}, "text": "नमस्ते दुनिया"}"##,
            r##"{"type": "text", "id": "kshi", "dur": 1, "font": "devanagari", "size": 72,
              "align": "center", "fill": "#ffcc00", "box": {"x": 15, "y": 130, "w": 240},
              "text": "क्षि"}"##,
            r##"{"type": "text", "id": "under", "dur": 1, "font": "devanagari", "size": 36,
              "align": "center", "underline": true, "box": {"x": 15, "y": 260, "w": 240},
              "text": "नमस्ते"}"##,
            r##"{"type": "text", "id": "thai", "dur": 1, "font": "thai", "size": 48,
              "align": "center", "fill": "#7fd4ff", "box": {"x": 15, "y": 350, "w": 240},
              "text": "สวัสดี"}"##,
        ],
    )) else {
        return;
    };
    assert_golden("text-devanagari", &render(&r, 0));
}

#[test]
fn letter_spacing_in_arabic_is_a_warning_pointing_at_the_spacing() {
    let Some(fonts) = fonts() else {
        return;
    };
    let report = |extra: &str, spans: &str| {
        let json = script_doc(
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": ["arabic", "regular"], "size": 40,
                    "box": {{"x": 10, "y": 10, "w": 250}}{extra}, "spans": {spans}}}"##
            )],
        );
        build(&json, fonts.clone()).unwrap().1
    };
    let find = |r: &Report| {
        r.diagnostics
            .iter()
            .find(|d| d.code == "letter_spacing_in_cursive_script")
            .cloned()
    };
    let r = report(r#", "letter_spacing": 6"#, r#"[{"text": "مرحبا"}]"#);
    let d = find(&r).unwrap_or_else(|| panic!("{:#?}", r.diagnostics));
    assert_eq!(d.path, "/tracks/0/clips/0/letter_spacing");
    assert_eq!(d.severity, fastframes_doc::Severity::Warning);
    assert!(!d.next.is_empty());
    let r = report(
        "",
        r#"[{"text": "Hi "}, {"text": "مرحبا", "letter_spacing": 6}]"#,
    );
    assert_eq!(
        find(&r).unwrap().path,
        "/tracks/0/clips/0/spans/1/letter_spacing"
    );
    // Hebrew and Latin letters do not join: no warning.
    let r = report(r#", "letter_spacing": 6"#, r#"[{"text": "fast 2026"}]"#);
    assert!(find(&r).is_none());
}

#[test]
fn a_single_explicit_span_is_pointed_at_as_a_span() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let one = |span: &str| {
        script_doc(
            "#000000",
            &[&format!(
                r##"{{"type": "text", "id": "t", "dur": 1, "font": "regular", "size": 40,
                    "box": {{"x": 10, "y": 10, "w": 250}}, "spans": [{span}]}}"##
            )],
        )
    };
    let path = |r: &Report, code: &str| {
        r.diagnostics
            .iter()
            .find(|d| d.code == code)
            .unwrap_or_else(|| panic!("{:#?}", r.diagnostics))
            .path
            .clone()
    };
    let spaced = one(r#"{"text": "مرحبا", "font": "arabic", "letter_spacing": 6}"#);
    let (_, r) = build(&spaced, fonts.clone()).unwrap();
    assert_eq!(
        path(&r, "letter_spacing_in_cursive_script"),
        "/tracks/0/clips/0/spans/0/letter_spacing"
    );
    // A missing glyph points at the spans, not at a `text` the node does not have.
    let missing = one(r#"{"text": "مرحبا"}"#);
    let r = build(&missing, fonts.clone()).err().expect("an error");
    assert_eq!(path(&r, "missing_glyph"), "/tracks/0/clips/0/spans");
    for f in &mut fonts {
        if f.0 == "arabic" {
            f.1 = without_gsub(&f.1);
        }
    }
    let bare = one(r#"{"text": "مرحبا", "font": "arabic"}"#);
    let (_, r) = build(&bare, fonts.clone()).unwrap();
    assert_eq!(
        path(&r, "font_lacks_script"),
        "/tracks/0/clips/0/spans/0/font"
    );
    // A span that takes the node's font points at the node's.
    let json = script_doc(
        "#000000",
        &[
            r##"{"type": "text", "id": "t", "dur": 1, "font": "arabic", "size": 40,
              "box": {"x": 10, "y": 10, "w": 250}, "spans": [{"text": "مرحبا"}]}"##,
        ],
    );
    let (_, r) = build(&json, fonts).unwrap();
    assert_eq!(path(&r, "font_lacks_script"), "/tracks/0/clips/0/font");
}
