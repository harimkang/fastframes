use std::sync::Arc;

use fastframes_text::{
    layout, Align, BreakMode, FontDb, FontId, OutlineSink, TextError, TextLayout, TextStyle,
};

fn font_bytes(file: &str) -> Arc<Vec<u8>> {
    let path = format!(
        "{}/../../examples/assets/fonts/{file}",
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
            chars: vec!['\u{1F600}']
        }
    );
}

#[test]
fn right_to_left_script_is_unsupported() {
    let (db, id) = db();
    let err = layout(&db, "مرحبا", &style(id, 40.0), None).unwrap_err();
    assert!(matches!(err, TextError::UnsupportedScript { .. }));
    let err = layout(&db, "สวัสดี", &style(id, 40.0), None).unwrap_err();
    assert!(matches!(err, TextError::UnsupportedScript { .. }));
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

#[test]
fn fallback_font_is_used_per_cluster() {
    let (mut db, regular) = db();
    // A second font with the same coverage: the first font wins when it has the glyphs.
    let bold = db.add("bold", font_bytes("Pretendard-Bold.otf")).unwrap();
    let mut s = style(regular, 40.0);
    s.fonts = vec![regular, bold];
    let l = layout(&db, "가A", &s, None).unwrap();
    assert!(l.glyphs.iter().all(|g| g.font == regular));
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
