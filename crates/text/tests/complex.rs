//! Complex scripts: Indic reordering and conjuncts, Thai marks, script itemization and
//! the scripts that stay unsupported.

mod common;

use fastframes_text::{
    layout_runs, Align, BreakMode, Direction, FontDb, FontId, OutlineSink, ParaStyle, Run,
    RunStyle, TextError, TextLayout,
};

fn lay(db: &FontDb, text: &str, fonts: &[FontId], width: Option<f32>) -> TextLayout {
    let runs = [Run {
        text,
        style: RunStyle {
            fonts: fonts.to_vec(),
            size: 40.0,
            letter_spacing: 0.0,
            ligatures: true,
        },
    }];
    let para = ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction: Direction::Auto,
    };
    layout_runs(db, &runs, &para, width).unwrap()
}

/// The horizontal extent of a glyph's outline, in font units.
fn ink_x(db: &FontDb, font: FontId, glyph: u16) -> [f32; 2] {
    struct Ext([f32; 2]);
    impl OutlineSink for Ext {
        fn move_to(&mut self, x: f32, _: f32) {
            self.0 = [self.0[0].min(x), self.0[1].max(x)];
        }
        fn line_to(&mut self, x: f32, _: f32) {
            self.0 = [self.0[0].min(x), self.0[1].max(x)];
        }
        fn quad_to(&mut self, _: f32, _: f32, x: f32, _: f32) {
            self.0 = [self.0[0].min(x), self.0[1].max(x)];
        }
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, x: f32, _: f32) {
            self.0 = [self.0[0].min(x), self.0[1].max(x)];
        }
        fn close(&mut self) {}
    }
    let mut e = Ext([f32::MAX, f32::MIN]);
    assert!(db.outline(font, glyph, &mut e));
    e.0
}

fn one(script: &str) -> Option<(FontDb, FontId)> {
    let data = common::script_font(script)?;
    let mut db = FontDb::new();
    let id = db.add(script, data).unwrap();
    Some((db, id))
}

#[test]
fn devanagari_vowel_sign_i_is_drawn_before_its_conjunct() {
    let Some((db, deva)) = one("Devanagari") else {
        return;
    };
    let conjunct = lay(&db, "क्ष", &[deva], None);
    assert_eq!(conjunct.glyphs.len(), 1, "क्ष is one conjunct glyph");
    let kssa = conjunct.glyphs[0].id;
    let l = lay(&db, "क्षि", &[deva], None);
    assert!(!l.lines[0].rtl);
    let k = l
        .glyphs
        .iter()
        .find(|g| g.id == kssa)
        .expect("the conjunct");
    let others: Vec<_> = l.glyphs.iter().filter(|g| g.id != kssa).collect();
    assert!(!others.is_empty(), "the vowel sign has its own glyph");
    // U+093F is written after the consonants but drawn to their left.
    assert!(others.iter().all(|g| g.x < k.x), "{:?}", l.glyphs);
    // The syllable is one cluster: one stagger unit.
    assert!(l.glyphs.iter().all(|g| g.char_index == 0 && g.byte == 0));
}

#[test]
fn devanagari_words_break_at_spaces() {
    let Some((db, deva)) = one("Devanagari") else {
        return;
    };
    let text = "नमस्ते दुनिया";
    let widest = ["नमस्ते", "दुनिया"]
        .iter()
        .map(|w| lay(&db, w, &[deva], None).width)
        .fold(0.0, f32::max);
    let l = lay(&db, text, &[deva], Some(widest + 1.0));
    let lines: Vec<&str> = l
        .lines
        .iter()
        .map(|ln| &text[ln.byte_range.start as usize..ln.byte_range.end as usize])
        .collect();
    assert_eq!(lines, vec!["नमस्ते ", "दुनिया"]);
}

#[test]
fn thai_marks_stack_on_their_base() {
    let Some((db, thai)) = one("Thai") else {
        return;
    };
    let l = lay(&db, "สวัสดี", &[thai], None);
    assert!(!l.lines[0].rtl);
    // ส วั ส ดี: two clusters carry an above-base mark of zero advance.
    let marks: Vec<_> = l.glyphs.iter().filter(|g| g.advance == 0.0).collect();
    assert_eq!(marks.len(), 2, "{:?}", l.glyphs);
    for m in marks {
        let base = l
            .glyphs
            .iter()
            .find(|g| g.byte == m.byte && g.advance > 0.0)
            .expect("the mark's base");
        // The mark's ink is centered over its base's advance.
        let [x0, x1] = ink_x(&db, m.font, m.id);
        let k = m.size / db.units_per_em(m.font) as f32;
        let center = m.x + (x0 + x1) / 2.0 * k;
        assert!(
            center > base.x && center < base.x + base.advance,
            "{m:?} on {base:?}"
        );
    }
    // Four clusters, four characters for stagger.
    assert_eq!(l.chars, 4);
}

#[test]
fn mongolian_stays_unsupported() {
    let mut db = FontDb::new();
    let latin = db.add("latin", common::latin()).unwrap();
    let runs = [Run {
        text: "ᠮᠣᠩᠭᠣᠯ",
        style: RunStyle {
            fonts: vec![latin],
            size: 40.0,
            letter_spacing: 0.0,
            ligatures: true,
        },
    }];
    let para = ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction: Direction::Auto,
    };
    match layout_runs(&db, &runs, &para, None) {
        Err(TextError::UnsupportedScript { script, chars }) => {
            assert_eq!(script, "Mongolian");
            assert_eq!(chars.len(), 5);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn latin_and_hangul_in_one_font_shape_as_before() {
    // Itemizing by script splits "Hello 안녕" into a Latin and a Hangul segment; the
    // glyphs and advances equal shaping each part alone.
    let mut db = FontDb::new();
    let f = db
        .add("regular", common::example_font("Pretendard-Regular.otf"))
        .unwrap();
    let mixed = lay(&db, "Hello 안녕", &[f], None);
    let hello = lay(&db, "Hello ", &[f], None);
    let hangul = lay(&db, "안녕", &[f], None);
    let ids: Vec<u16> = mixed.glyphs.iter().map(|g| g.id).collect();
    let mut want: Vec<u16> = hello.glyphs.iter().map(|g| g.id).collect();
    want.extend(hangul.glyphs.iter().map(|g| g.id));
    assert_eq!(ids, want);
}
