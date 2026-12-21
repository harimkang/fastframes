use std::sync::Arc;

use fastframes_text::{
    layout, Align, BreakMode, FontDb, FontId, OutlineSink, TextError, TextLayout, TextStyle,
};

fn font_bytes(file: &str) -> Arc<Vec<u8>> {
    let path = format!(
        "{}/../../examples/short-9x16/fonts/{file}",
        env!("CARGO_MANIFEST_DIR")
    );
    Arc::new(std::fs::read(path).expect("font file"))
}

fn db() -> (FontDb, FontId) {
    let mut db = FontDb::new();
    let id = db
        .add("regular", font_bytes("Pretendard-Regular.otf"))
        .expect("regular parses");
    (db, id)
}

fn style(font: FontId, size: f32) -> TextStyle {
    TextStyle {
        fonts: vec![font],
        size,
        line_height: 1.2,
        letter_spacing: 0.0,
        align: Align::Left,
        break_mode: BreakMode::Word,
    }
}

const SENTENCE: &str =
    "브라우저 없이 그리는 영상 엔진은 한글 줄바꿈을 단어 단위로 자연스럽게 처리해야 합니다.";

fn line_texts<'a>(text: &'a str, l: &TextLayout) -> Vec<&'a str> {
    l.lines
        .iter()
        .map(|x| &text[x.byte_range.start as usize..x.byte_range.end as usize])
        .collect()
}

#[test]
fn short_korean_is_one_line() {
    let (db, id) = db();
    let l = layout(&db, "신제품 출시", &style(id, 56.0), Some(880.0)).unwrap();
    assert_eq!(l.lines.len(), 1);
    assert_eq!(l.chars, 5);
    assert_eq!(l.words, 2);
    assert!(l.width > 0.0);
    assert!((l.height - 56.0 * 1.2).abs() < 1e-3);
}

#[test]
fn word_mode_breaks_only_at_spaces() {
    let (db, id) = db();
    let l = layout(&db, SENTENCE, &style(id, 56.0), Some(880.0)).unwrap();
    assert!(l.lines.len() > 1);
    for (i, line) in l.lines.iter().enumerate() {
        let start = line.byte_range.start as usize;
        let end = line.byte_range.end as usize;
        assert!(
            start == 0 || SENTENCE.as_bytes()[start - 1] == b' ',
            "line {i} start"
        );
        assert!(
            end == SENTENCE.len() || SENTENCE.as_bytes()[end - 1] == b' ',
            "line {i} end"
        );
        assert!(line.width <= 880.0 + 1e-3);
    }
    let texts = line_texts(SENTENCE, &l);
    assert!(texts.iter().any(|t| t.contains("자연스럽게")));
}

#[test]
fn char_mode_has_no_more_lines_than_word_mode() {
    let (db, id) = db();
    let word = layout(&db, SENTENCE, &style(id, 56.0), Some(880.0)).unwrap();
    let mut s = style(id, 56.0);
    s.break_mode = BreakMode::Char;
    let ch = layout(&db, SENTENCE, &s, Some(880.0)).unwrap();
    assert!(ch.lines.len() <= word.lines.len());
    assert!(ch.lines.iter().all(|l| l.width <= 880.0 + 1e-3));
}

#[test]
fn long_latin_word_splits_at_grapheme_boundaries() {
    let (db, id) = db();
    let text = "abcdefghij".repeat(4);
    let l = layout(&db, &text, &style(id, 56.0), Some(400.0)).unwrap();
    assert!(l.lines.len() > 1);
    assert!(l.lines.iter().all(|x| x.width <= 400.0 + 1e-3));
    let mut next = 0;
    for line in &l.lines {
        assert_eq!(line.byte_range.start, next);
        next = line.byte_range.end;
    }
    assert_eq!(next as usize, text.len());
}

#[test]
fn missing_glyph_is_reported() {
    let (db, id) = db();
    let err = layout(&db, "A\u{1F600}\u{1F600}", &style(id, 40.0), None).unwrap_err();
    assert_eq!(
        err,
        TextError::MissingGlyph {
            chars: vec!['\u{1F600}'],
            unusable: vec![],
        }
    );
}

#[test]
fn right_to_left_and_complex_scripts_are_shaped() {
    let fonts_dir = format!("{}/tests/fonts", env!("CARGO_MANIFEST_DIR"));
    for (file, text) in [
        ("NotoSansArabic-subset.ttf", "مرحبا"),
        ("NotoSansThai-subset.ttf", "สวัสดี"),
    ] {
        let Ok(data) = std::fs::read(format!("{fonts_dir}/{file}")) else {
            if std::env::var_os("FASTFRAMES_REQUIRE_ALL").is_some_and(|v| v == "1") {
                panic!("{fonts_dir}/{file} is missing, and FASTFRAMES_REQUIRE_ALL=1 requires it");
            }
            println!("skipping right_to_left_and_complex_scripts_are_shaped: {file} not available (see crates/text/tests/fonts/README.md)");
            continue;
        };
        let mut db = FontDb::new();
        let id = db.add("script", Arc::new(data)).unwrap();
        let l = layout(&db, text, &style(id, 40.0), None).unwrap();
        assert!(!l.glyphs.is_empty());
        assert_eq!(l.lines[0].rtl, text == "مرحبا");
    }
    // Without a font for them, the characters are missing rather than unsupported.
    let (db, id) = db();
    let err = layout(&db, "مرحبا", &style(id, 40.0), None).unwrap_err();
    assert!(matches!(err, TextError::MissingGlyph { .. }));
}

#[test]
fn empty_text_has_no_lines() {
    let (db, id) = db();
    let l = layout(&db, "", &style(id, 40.0), Some(500.0)).unwrap();
    assert!(l.lines.is_empty());
    assert!(l.glyphs.is_empty());
    assert_eq!(l.height, 0.0);
    assert_eq!(l.width, 0.0);
}

#[test]
fn explicit_newline_breaks_lines() {
    let (db, id) = db();
    let l = layout(&db, "one\ntwo", &style(id, 40.0), None).unwrap();
    assert_eq!(l.lines.len(), 2);
    assert!((l.height - 2.0 * 40.0 * 1.2).abs() < 1e-3);
    assert!((l.lines[1].top - 48.0).abs() < 1e-3);
}

#[test]
fn center_and_right_alignment() {
    let (db, id) = db();
    let mut s = style(id, 56.0);
    s.align = Align::Center;
    let l = layout(&db, "신제품 출시", &s, Some(880.0)).unwrap();
    let line = &l.lines[0];
    assert_eq!(line.x, (880.0 - line.width) / 2.0);
    s.align = Align::Right;
    let l = layout(&db, "신제품 출시", &s, Some(880.0)).unwrap();
    assert_eq!(l.lines[0].x, 880.0 - l.lines[0].width);
}

#[test]
fn layout_is_deterministic() {
    let (db, id) = db();
    let a = layout(&db, SENTENCE, &style(id, 56.0), Some(880.0)).unwrap();
    let b = layout(&db, SENTENCE, &style(id, 56.0), Some(880.0)).unwrap();
    assert_eq!(a, b);
}

#[test]
fn letter_spacing_widens_single_line() {
    let (db, id) = db();
    let text = "Hello";
    let base = layout(&db, text, &style(id, 40.0), None).unwrap();
    let mut s = style(id, 40.0);
    s.letter_spacing = 4.0;
    let spaced = layout(&db, text, &s, None).unwrap();
    assert_eq!(base.lines.len(), 1);
    let n = base.glyphs.len() as f32;
    assert!((spaced.width - base.width - 4.0 * (n - 1.0)).abs() < 1e-2);
}

#[test]
fn trailing_spaces_do_not_count() {
    let (db, id) = db();
    let a = layout(&db, "Hello", &style(id, 40.0), None).unwrap();
    let b = layout(&db, "Hello   ", &style(id, 40.0), None).unwrap();
    assert_eq!(a.width, b.width);
}

fn latin_only() -> Arc<Vec<u8>> {
    let path = format!(
        "{}/tests/fonts/FFTestLatin-Regular.otf",
        env!("CARGO_MANIFEST_DIR")
    );
    Arc::new(std::fs::read(path).expect("latin test font"))
}

#[test]
fn fallback_font_is_used_per_cluster() {
    let (mut db, pretendard) = db();
    let latin = db.add("latin", latin_only()).unwrap();
    let mut s = style(latin, 40.0);
    s.fonts = vec![latin, pretendard];
    let l = layout(&db, "A\u{AC00}B", &s, None).unwrap();
    assert_eq!(l.glyphs.len(), 3);
    assert_eq!(l.glyphs[0].font, latin);
    assert_eq!(l.glyphs[1].font, pretendard);
    assert_eq!(l.glyphs[2].font, latin);
    // Latin alone cannot lay out Hangul and reports it.
    s.fonts = vec![latin];
    let err = layout(&db, "A\u{AC00}", &s, None).unwrap_err();
    assert_eq!(
        err,
        TextError::MissingGlyph {
            chars: vec!['\u{AC00}'],
            unusable: vec![],
        }
    );
}

#[test]
fn combining_mark_stays_one_cluster() {
    let (db, id) = db();
    let l = layout(&db, "e\u{301}x", &style(id, 40.0), None).unwrap();
    assert_eq!(l.chars, 2);
    assert!(l.glyphs.iter().any(|g| g.char_index == 0));
    assert!(l.glyphs.iter().all(|g| g.char_index < 2));
}

#[test]
fn emoji_zwj_sequence_is_missing_glyph() {
    let (db, id) = db();
    let err = layout(&db, "\u{1F468}\u{200D}\u{1F469}", &style(id, 40.0), None).unwrap_err();
    assert_eq!(
        err,
        TextError::MissingGlyph {
            chars: vec!['\u{1F468}', '\u{1F469}'],
            unusable: vec![],
        }
    );
}

#[test]
fn decomposed_hangul_does_not_panic() {
    let (db, id) = db();
    let r = layout(
        &db,
        "\u{1112}\u{1161}\u{11AB}",
        &style(id, 40.0),
        Some(300.0),
    );
    match r {
        Ok(l) => assert_eq!(l.lines.len(), 1),
        Err(e) => assert!(matches!(e, TextError::MissingGlyph { .. })),
    }
}

#[test]
fn newline_resets_word_counting() {
    let (db, id) = db();
    let l = layout(&db, "ab\ncd", &style(id, 40.0), None).unwrap();
    assert_eq!(l.words, 2);
    let words: Vec<u32> = l.glyphs.iter().map(|g| g.word_index).collect();
    assert_eq!(words, vec![0, 0, 1, 1]);
}

#[test]
fn tab_is_a_space() {
    let (db, id) = db();
    let tab = layout(&db, "a\tb", &style(id, 40.0), None).unwrap();
    let space = layout(&db, "a b", &style(id, 40.0), None).unwrap();
    assert_eq!(tab.width, space.width);
    assert_eq!(tab.words, 2);
}

#[test]
fn line_break_controls_are_normalized() {
    let (db, id) = db();
    let lf = layout(&db, "one\ntwo", &style(id, 40.0), None).unwrap();
    for text in ["one\r\ntwo", "one\rtwo"] {
        let l = layout(&db, text, &style(id, 40.0), None).unwrap();
        assert_eq!(l.lines.len(), 2, "{text:?}");
        assert_eq!(l.width, lf.width, "{text:?}");
        assert_eq!(l.glyphs.len(), lf.glyphs.len(), "{text:?}");
    }
}

#[test]
fn other_control_characters_are_an_error_not_tofu() {
    let (db, id) = db();
    let err = layout(&db, "ab\u{1}cd\u{7f}ef\u{b}gh\u{1}", &style(id, 40.0), None).unwrap_err();
    assert_eq!(
        err,
        TextError::ControlCharacter {
            chars: vec!['\u{1}', '\u{7f}', '\u{b}']
        }
    );
}

#[test]
fn invalid_style_is_rejected() {
    let (db, id) = db();
    let ok = style(id, 40.0);
    let bad = |s: TextStyle, w: Option<f32>| {
        assert!(matches!(
            layout(&db, "abc", &s, w),
            Err(TextError::InvalidStyle(_))
        ));
    };
    bad(ok.clone(), Some(-1.0));
    bad(ok.clone(), Some(f32::NAN));
    bad(ok.clone(), Some(f32::INFINITY));
    bad(
        TextStyle {
            size: f32::NAN,
            ..ok.clone()
        },
        None,
    );
    bad(
        TextStyle {
            size: -1.0,
            ..ok.clone()
        },
        None,
    );
    bad(
        TextStyle {
            line_height: -1.0,
            ..ok.clone()
        },
        None,
    );
    bad(
        TextStyle {
            line_height: f32::NAN,
            ..ok.clone()
        },
        None,
    );
    bad(
        TextStyle {
            letter_spacing: f32::INFINITY,
            ..ok.clone()
        },
        None,
    );
    bad(
        TextStyle {
            fonts: vec![],
            ..ok.clone()
        },
        None,
    );
    bad(
        TextStyle {
            fonts: vec![FontId(99)],
            ..ok.clone()
        },
        None,
    );
}

#[test]
fn zero_size_and_zero_width_do_not_panic() {
    let (db, id) = db();
    let l = layout(&db, "abc def", &style(id, 0.0), Some(100.0)).unwrap();
    assert_eq!(l.width, 0.0);
    assert_eq!(l.height, 0.0);
    assert!(l.glyphs.iter().all(|g| g.advance == 0.0));
    let l = layout(&db, "abc def", &style(id, 40.0), Some(0.0)).unwrap();
    // Every cluster that has width gets its own line; spaces trim to nothing.
    assert!(l.lines.len() >= 6);
    assert!(l.lines.iter().all(|x| x.width <= 40.0 * 1.0));
    assert_eq!(l.lines.last().unwrap().byte_range.end, 7);
}

#[test]
fn ligatures_are_disabled_with_letter_spacing() {
    let (db, id) = db();
    let plain = layout(&db, "ffi", &style(id, 40.0), None).unwrap();
    let mut s = style(id, 40.0);
    s.letter_spacing = 1.0;
    let spaced = layout(&db, "ffi", &s, None).unwrap();
    assert!(spaced.glyphs.len() >= plain.glyphs.len());
    assert_eq!(spaced.glyphs.len(), 3);
}

#[test]
fn long_text_breaks_into_many_lines() {
    let (db, id) = db();
    let text = "word ".repeat(2000);
    let l = layout(&db, &text, &style(id, 20.0), Some(300.0)).unwrap();
    assert!(l.lines.len() > 100);
    assert!(l.lines.iter().all(|x| x.width <= 300.0 + 1e-3));
}

#[test]
fn indices_count_words_and_clusters() {
    let (db, id) = db();
    let l = layout(&db, "ab cd", &style(id, 40.0), None).unwrap();
    let words: Vec<u32> = l.glyphs.iter().map(|g| g.word_index).collect();
    let chars: Vec<u32> = l.glyphs.iter().map(|g| g.char_index).collect();
    assert_eq!(words, vec![0, 0, 0, 1, 1]);
    assert_eq!(chars[0], 0);
    assert_eq!(chars[1], 1);
    assert_eq!(chars[3], 2);
    assert_eq!(chars[4], 3);
    assert_eq!((l.words, l.chars), (2, 4));
}

#[derive(Default)]
struct Count {
    moves: usize,
    quads: usize,
    cubics: usize,
    closes: usize,
}

impl OutlineSink for Count {
    fn move_to(&mut self, _: f32, _: f32) {
        self.moves += 1;
    }
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.quads += 1;
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.cubics += 1;
    }
    fn close(&mut self) {
        self.closes += 1;
    }
}

#[test]
fn outlines_and_metrics_are_available() {
    let (db, id) = db();
    let l = layout(&db, "O", &style(id, 40.0), None).unwrap();
    let mut c = Count::default();
    assert!(db.outline(id, l.glyphs[0].id, &mut c));
    assert!(c.moves >= 1 && c.closes >= 1);
    assert!(c.cubics > 0, "CFF outlines are cubic");
    let m = db.metrics(id);
    assert!(m.ascender > 0 && m.descender < 0);
    assert_eq!(m.units_per_em, db.units_per_em(id));
    assert_eq!(db.id("regular"), Some(id));
    assert_eq!(db.id("nope"), None);
}

#[test]
fn invalid_font_data_is_rejected() {
    let mut db = FontDb::new();
    let err = db.add("bad", Arc::new(vec![0, 1, 2, 3])).unwrap_err();
    assert!(matches!(err, TextError::InvalidFont(_)));
}
