//! Bidirectional text: paragraph direction, visual reordering per line, logical indices,
//! Arabic joining across runs and fonts, and the `FontLacksScript` warning.

mod common;

use std::sync::Arc;

use fastframes_text::{
    layout_runs, needs_bidi, Align, BreakMode, Direction, FontDb, FontId, ParaStyle, Run, RunStyle,
    TextLayout, TextWarning,
};

struct Fonts {
    db: FontDb,
    latin: FontId,
    arabic: FontId,
    hebrew: FontId,
}

fn fonts() -> Option<Fonts> {
    let arabic = common::script_font("Arabic")?;
    let hebrew = common::script_font("Hebrew")?;
    let mut db = FontDb::new();
    let latin = db.add("latin", common::latin()).unwrap();
    let arabic = db.add("arabic", arabic).unwrap();
    let hebrew = db.add("hebrew", hebrew).unwrap();
    Some(Fonts {
        db,
        latin,
        arabic,
        hebrew,
    })
}

fn style(fonts: &[FontId], size: f32, ligatures: bool) -> RunStyle {
    RunStyle {
        fonts: fonts.to_vec(),
        size,
        letter_spacing: 0.0,
        ligatures,
    }
}

fn para(direction: Direction) -> ParaStyle {
    ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction,
    }
}

/// `text` in one run of `fonts` at 40 px.
fn lay(
    db: &FontDb,
    text: &str,
    fonts: &[FontId],
    direction: Direction,
    width: Option<f32>,
) -> TextLayout {
    let run = Run {
        text,
        style: style(fonts, 40.0, true),
    };
    layout_runs(db, &[run], &para(direction), width).unwrap()
}

/// The leftmost x of the glyphs of the cluster starting at `byte`.
fn x_of(l: &TextLayout, byte: u32) -> f32 {
    l.glyphs
        .iter()
        .filter(|g| g.byte == byte)
        .map(|g| g.x)
        .reduce(f32::min)
        .unwrap_or_else(|| panic!("no glyph at byte {byte}"))
}

fn ids(l: &TextLayout) -> Vec<u16> {
    l.glyphs.iter().map(|g| g.id).collect()
}

/// The glyph ids of the cluster starting at `byte`, in visual order.
fn cluster_ids(l: &TextLayout, byte: u32) -> Vec<u16> {
    l.glyphs
        .iter()
        .filter(|g| g.byte == byte)
        .map(|g| g.id)
        .collect()
}

/// Glyphs that take up space: Noto Sans Arabic draws the dots of a letter as separate
/// zero-advance glyphs.
fn spacing_glyphs(l: &TextLayout) -> usize {
    l.glyphs.iter().filter(|g| g.advance > 0.0).count()
}

// --- reordering ------------------------------------------------------------------

#[test]
fn a_hebrew_run_is_reversed_between_latin_words() {
    let Some(f) = fonts() else { return };
    // a=0 b=1 c=2 ' '=3 א=4 ב=6 ג=8 ' '=10 d=11 e=12 f=13
    let l = lay(
        &f.db,
        "abc אבג def",
        &[f.latin, f.hebrew],
        Direction::Auto,
        None,
    );
    assert!(!l.lines[0].rtl);
    assert!(x_of(&l, 4) > x_of(&l, 6) && x_of(&l, 6) > x_of(&l, 8));
    assert!(x_of(&l, 0) < x_of(&l, 11));
    assert!(x_of(&l, 2) < x_of(&l, 8) && x_of(&l, 4) < x_of(&l, 11));
    // Glyphs come left to right.
    assert!(l.glyphs.windows(2).all(|w| w[0].x <= w[1].x));
}

#[test]
fn rtl_direction_puts_the_last_word_on_the_left() {
    let Some(f) = fonts() else { return };
    let l = lay(
        &f.db,
        "abc אבג def",
        &[f.latin, f.hebrew],
        Direction::Rtl,
        None,
    );
    assert!(l.lines[0].rtl);
    // "def גבא abc" from left to right; each Latin word still reads left to right.
    assert!(x_of(&l, 11) < x_of(&l, 8));
    assert!(x_of(&l, 8) < x_of(&l, 4));
    assert!(x_of(&l, 4) < x_of(&l, 0));
    assert!(x_of(&l, 0) < x_of(&l, 2) && x_of(&l, 11) < x_of(&l, 13));
}

#[test]
fn width_does_not_depend_on_direction() {
    let Some(f) = fonts() else { return };
    let text = "abc אבג def";
    let ltr = lay(&f.db, text, &[f.latin, f.hebrew], Direction::Ltr, None);
    let rtl = lay(&f.db, text, &[f.latin, f.hebrew], Direction::Rtl, None);
    assert_eq!(ltr.width, rtl.width);
    assert_eq!(ltr.glyphs.len(), rtl.glyphs.len());
}

#[test]
fn an_arabic_word_reads_right_to_left() {
    let Some(f) = fonts() else { return };
    let text = "مرحبا";
    let l = lay(&f.db, text, &[f.arabic], Direction::Auto, None);
    assert!(l.lines[0].rtl, "auto takes the first strong character");
    assert!(spacing_glyphs(&l) <= text.chars().count());
    let first = x_of(&l, 0);
    assert!(l.glyphs.iter().all(|g| g.x <= first), "{:?}", l.glyphs);
    // The content spans the line's width from its start.
    let line = &l.lines[0];
    let right = l
        .glyphs
        .iter()
        .map(|g| g.x + g.advance)
        .fold(f32::MIN, f32::max);
    assert!((right - (line.x + line.width)).abs() < 0.01);
}

#[test]
fn numbers_inside_right_to_left_text_read_left_to_right() {
    let Some(f) = fonts() else { return };
    // א=0 ' '=2 '1'=3 '2'=4
    let l = lay(&f.db, "א 12", &[f.latin, f.hebrew], Direction::Auto, None);
    assert!(x_of(&l, 3) < x_of(&l, 4));
    assert!(x_of(&l, 4) < x_of(&l, 0));
}

#[test]
fn char_and_word_indices_stay_logical() {
    let Some(f) = fonts() else { return };
    let l = lay(&f.db, "אבג", &[f.hebrew], Direction::Auto, None);
    let first = l.glyphs.iter().find(|g| g.char_index == 0).unwrap();
    assert!(l.glyphs.iter().all(|g| g.x <= first.x));
    assert_eq!(first.byte, 0);
    let l = lay(&f.db, "مرحبا بالعالم", &[f.arabic], Direction::Auto, None);
    let word0 = l
        .glyphs
        .iter()
        .filter(|g| g.word_index == 0)
        .map(|g| g.x)
        .reduce(f32::min)
        .unwrap();
    let word1 = l
        .glyphs
        .iter()
        .filter(|g| g.word_index == 1)
        .map(|g| g.x)
        .reduce(f32::max)
        .unwrap();
    assert!(word1 < word0, "the second word is on the left");
}

// --- lines -----------------------------------------------------------------------

#[test]
fn mixed_text_breaks_between_words_and_reorders_each_line() {
    let Some(f) = fonts() else { return };
    let fonts = [f.latin, f.arabic];
    let text = "Hello مرحبا world";
    let one = lay(&f.db, "Hello مرحبا", &fonts, Direction::Auto, None);
    let l = lay(&f.db, text, &fonts, Direction::Auto, Some(one.width + 1.0));
    let lines: Vec<&str> = l
        .lines
        .iter()
        .map(|ln| &text[ln.byte_range.start as usize..ln.byte_range.end as usize])
        .collect();
    assert_eq!(lines, vec!["Hello مرحبا ", "world"]);
    // Line 0: Hello on the left, the Arabic word on the right with its first letter
    // rightmost.
    let line0: Vec<_> = l.glyphs[l.lines[0].glyphs.start as usize..l.lines[0].glyphs.end as usize]
        .iter()
        .collect();
    let arabic: Vec<_> = line0.iter().filter(|g| (6..16).contains(&g.byte)).collect();
    let first = x_of(&l, 6);
    assert!(arabic.iter().all(|g| g.x <= first));
    assert!(x_of(&l, 4) < arabic.iter().map(|g| g.x).fold(f32::MAX, f32::min));
    assert!((l.lines[0].width - one.width).abs() < 0.01);
}

#[test]
fn right_to_left_lines_break_in_logical_order() {
    let Some(f) = fonts() else { return };
    let text = "مرحبا بالعالم";
    let full = lay(&f.db, text, &[f.arabic], Direction::Auto, None);
    let l = lay(
        &f.db,
        text,
        &[f.arabic],
        Direction::Auto,
        Some(full.width - 1.0),
    );
    assert_eq!(l.lines.len(), 2);
    assert_eq!(l.lines[0].byte_range, 0..11, "the first word and its space");
    assert!(l.lines.iter().all(|ln| ln.rtl));
    // The trailing space of the first line sits left of the line, outside its width.
    let line = &l.lines[0];
    let space = l.glyphs.iter().find(|g| g.byte == 10).unwrap();
    assert!(space.x < line.x, "{} < {}", space.x, line.x);
    for g in &l.glyphs[line.glyphs.start as usize..line.glyphs.end as usize] {
        if g.byte != 10 {
            assert!(g.x + 0.01 >= line.x && g.x + g.advance <= line.x + line.width + 0.01);
        }
    }
}

#[test]
fn letter_spacing_in_right_to_left_text_matches_the_line_width() {
    let Some(f) = fonts() else { return };
    let mut s = style(&[f.hebrew], 40.0, true);
    s.letter_spacing = 5.0;
    let runs = [Run {
        text: "שלום עולם",
        style: s,
    }];
    let l = layout_runs(&f.db, &runs, &para(Direction::Auto), None).unwrap();
    let left = l.glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let right = l
        .glyphs
        .iter()
        .map(|g| g.x + g.advance)
        .fold(f32::MIN, f32::max);
    assert!((right - left - l.lines[0].width).abs() < 0.01);
}

// --- joining ---------------------------------------------------------------------

#[test]
fn joining_forms_are_applied() {
    let Some(f) = fonts() else { return };
    let alone = lay(&f.db, "ب", &[f.arabic], Direction::Auto, None);
    let pair = lay(&f.db, "بب", &[f.arabic], Direction::Auto, None);
    assert_ne!(cluster_ids(&pair, 0), cluster_ids(&alone, 0));
    assert_ne!(
        cluster_ids(&pair, 0),
        cluster_ids(&pair, 2),
        "initial and final"
    );
}

#[test]
fn arabic_after_a_latin_font_falls_back_and_joins() {
    let Some(f) = fonts() else { return };
    let mixed = lay(
        &f.db,
        "Hello مرحبا world",
        &[f.latin, f.arabic],
        Direction::Auto,
        None,
    );
    let alone = lay(&f.db, "مرحبا", &[f.arabic], Direction::Auto, None);
    let arabic: Vec<u16> = mixed
        .glyphs
        .iter()
        .filter(|g| (6..16).contains(&g.byte))
        .map(|g| g.id)
        .collect();
    assert!(mixed
        .glyphs
        .iter()
        .filter(|g| (6..16).contains(&g.byte))
        .all(|g| g.font == f.arabic));
    assert_eq!(arabic, ids(&alone));
    assert!(mixed.warnings.is_empty(), "{:?}", mixed.warnings);
}

#[test]
fn a_run_boundary_inside_a_word_keeps_joining() {
    let Some(f) = fonts() else { return };
    let whole = lay(&f.db, "مرحبا", &[f.arabic], Direction::Auto, None);
    // Same shaping style: shaped together.
    let runs = [
        Run {
            text: "مر",
            style: style(&[f.arabic], 40.0, true),
        },
        Run {
            text: "حبا",
            style: style(&[f.arabic], 40.0, true),
        },
    ];
    let split = layout_runs(&f.db, &runs, &para(Direction::Auto), None).unwrap();
    assert_eq!(ids(&split), ids(&whole));
    assert_eq!(split.glyphs.iter().find(|g| g.byte == 4).unwrap().run, 1);
    // Different sizes are shaped apart, yet joining continues across them.
    let pair = lay(&f.db, "بب", &[f.arabic], Direction::Auto, None);
    let runs = [
        Run {
            text: "ب",
            style: style(&[f.arabic], 40.0, true),
        },
        Run {
            text: "ب",
            style: style(&[f.arabic], 60.0, true),
        },
    ];
    let sized = layout_runs(&f.db, &runs, &para(Direction::Auto), None).unwrap();
    assert_eq!(cluster_ids(&sized, 0), cluster_ids(&pair, 0));
    assert_eq!(cluster_ids(&sized, 2), cluster_ids(&pair, 2));
    // The larger second letter is on the left.
    assert!(x_of(&sized, 2) < x_of(&sized, 0));
}

#[test]
fn ligatures_off_keeps_required_joining() {
    let Some(f) = fonts() else { return };
    let off = |text: &str| {
        let runs = [Run {
            text,
            style: style(&[f.arabic], 40.0, false),
        }];
        layout_runs(&f.db, &runs, &para(Direction::Auto), None).unwrap()
    };
    let on = |text: &str| lay(&f.db, text, &[f.arabic], Direction::Auto, None);
    assert_eq!(ids(&off("بب")), ids(&on("بب")));
    // Lam-alef takes its required forms (`rlig`) either way.
    let mut apart = ids(&on("ا"));
    apart.extend(ids(&on("ل")));
    assert_ne!(ids(&on("لا")), apart);
    assert_eq!(ids(&off("لا")), ids(&on("لا")));
}

// --- warnings --------------------------------------------------------------------

#[test]
fn a_font_without_arabic_rules_warns() {
    let Some(arabic) = common::script_font("Arabic") else {
        return;
    };
    let mut db = FontDb::new();
    let bare = db.add("bare", common::without_gsub(&arabic)).unwrap();
    let full = db.add("full", Arc::clone(&arabic)).unwrap();
    let l = lay(&db, "مرحبا", &[bare], Direction::Auto, None);
    assert_eq!(
        l.warnings,
        vec![TextWarning::FontLacksScript {
            font: bare,
            script: "Arabic".into()
        }]
    );
    assert!(lay(&db, "مرحبا", &[full], Direction::Auto, None)
        .warnings
        .is_empty());
    // Digits of the font are not a complex script.
    assert!(lay(&db, "2026", &[bare], Direction::Auto, None)
        .warnings
        .is_empty());
}

#[test]
fn needs_bidi_finds_right_to_left_characters() {
    assert!(needs_bidi("abc אבג"));
    assert!(needs_bidi("مرحبا"));
    assert!(!needs_bidi("Hello 안녕 123"));
}
