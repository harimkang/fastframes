//! Bidirectional text: paragraph direction, visual reordering per line, logical indices,
//! Arabic joining across runs and fonts, and the `FontLacksScript` warning.

mod common;

use std::sync::Arc;

use fastframes_text::{
    layout_runs, needs_bidi, Align, BreakMode, Direction, FontDb, FontId, ParaStyle, Run, RunStyle,
    TextError, TextLayout, TextWarning,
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
            script: "Arabic".into(),
            run: 0,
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

// --- explicit controls -----------------------------------------------------------

#[test]
fn bidi_controls_are_zero_width() {
    let Some(f) = fonts() else { return };
    let fonts = [f.latin, f.hebrew];
    let plain = lay(&f.db, "abc אבג def", &fonts, Direction::Auto, None);
    for text in [
        "abc \u{2067}אבג\u{2069} def",
        "abc \u{2066}אבג\u{2069} def",
        "abc \u{2068}אבג\u{2069} def",
        "abc \u{202B}אבג\u{202C} def",
        "abc \u{202A}אבג\u{202C} def",
        "abc \u{061C}אבג def",
    ] {
        let l = lay(&f.db, text, &fonts, Direction::Auto, None);
        assert!((l.width - plain.width).abs() < 0.01, "{text:?}");
        assert_eq!(
            l.chars, plain.chars,
            "controls are not characters: {text:?}"
        );
        for g in &l.glyphs {
            let c = text[g.byte as usize..].chars().next().unwrap();
            if matches!(c, '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') {
                assert_eq!(g.advance, 0.0, "{text:?}");
            }
        }
    }
}

#[test]
fn an_isolate_changes_the_visual_order() {
    let Some(f) = fonts() else { return };
    let fonts = [f.latin, f.hebrew];
    // "abc " 0..4, RLI 4..7, d 7, ' ' 10, א 11, PDI 17..20, " ghi"
    let isolated = lay(
        &f.db,
        "abc \u{2067}def אבג\u{2069} ghi",
        &fonts,
        Direction::Auto,
        None,
    );
    assert!(
        x_of(&isolated, 11) < x_of(&isolated, 7),
        "right to left inside"
    );
    // Without the isolate "def" reads before the Hebrew word.
    let plain = lay(&f.db, "abc def אבג ghi", &fonts, Direction::Auto, None);
    assert!(x_of(&plain, 4) < x_of(&plain, 8));
}

#[test]
fn an_override_reverses_latin() {
    let Some(f) = fonts() else { return };
    // RLO 0..3, a 3, b 4, c 5, PDF 6..9
    let l = lay(
        &f.db,
        "\u{202E}abc\u{202C}",
        &[f.latin],
        Direction::Ltr,
        None,
    );
    assert!(x_of(&l, 5) < x_of(&l, 4) && x_of(&l, 4) < x_of(&l, 3));
}

#[test]
fn unmatched_controls_do_not_panic() {
    let Some(f) = fonts() else { return };
    for text in [
        "abc \u{2067}אבג",
        "\u{2069}abc",
        "\u{202C}",
        "\u{2067}\u{2067}\u{2067}",
        "\u{202E}\u{202E}a\u{202C}\u{2069}",
    ] {
        lay(
            &f.db,
            text,
            &[f.latin, f.hebrew],
            Direction::Auto,
            Some(50.0),
        );
    }
}

// --- letter spacing --------------------------------------------------------------

fn spaced(
    db: &FontDb,
    runs: &[(&str, &[FontId], f32)],
    direction: Direction,
    align: Align,
    width: Option<f32>,
) -> TextLayout {
    let runs: Vec<Run> = runs
        .iter()
        .map(|(t, f, ls)| {
            let mut s = style(f, 40.0, true);
            s.letter_spacing = *ls;
            Run { text: t, style: s }
        })
        .collect();
    let mut p = para(direction);
    p.align = align;
    layout_runs(db, &runs, &p, width).unwrap()
}

/// Asserts that the drawn glyphs of each line fill exactly `[x, x + width]`.
fn drawn_matches_width(l: &TextLayout, text: &str) {
    for line in &l.lines {
        let gs: Vec<_> = l.glyphs[line.glyphs.start as usize..line.glyphs.end as usize]
            .iter()
            .filter(|g| !text[g.byte as usize..].starts_with(' '))
            .collect();
        let left = gs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
        let right = gs.iter().map(|g| g.x + g.advance).fold(f32::MIN, f32::max);
        assert!(
            (left - line.x).abs() < 0.01,
            "{text:?}: left {left} vs {}",
            line.x
        );
        assert!(
            (right - (line.x + line.width)).abs() < 0.01,
            "{text:?}: right {right} vs {}",
            line.x + line.width
        );
    }
}

#[test]
fn per_span_spacing_in_right_to_left_text_stays_inside_the_width() {
    let Some(f) = fonts() else { return };
    let h: &[FontId] = &[f.latin, f.hebrew];
    for runs in [
        vec![("אב", h, 0.0), ("ג", h, 20.0)],
        vec![("אב", h, 20.0), ("ג", h, 0.0)],
        vec![("ab ", h, 7.0), ("אב", h, 0.0), ("ג cd", h, 20.0)],
        vec![("ab ", h, 20.0), ("אב", h, 3.0), ("ג cd", h, 0.0)],
    ] {
        let text: String = runs.iter().map(|r| r.0).collect();
        for dir in [Direction::Ltr, Direction::Rtl] {
            for align in [Align::Left, Align::Right, Align::Center] {
                let l = spaced(&f.db, &runs, dir, align, Some(400.0));
                drawn_matches_width(&l, &text);
                if align == Align::Right {
                    let line = &l.lines[0];
                    assert!((line.x + line.width - 400.0).abs() < 0.01);
                }
            }
        }
    }
}

#[test]
fn letter_spacing_does_not_split_joined_arabic() {
    let Some(f) = fonts() else { return };
    let a: &[FontId] = &[f.arabic];
    let tight = spaced(
        &f.db,
        &[("مرحبا", a, 0.0)],
        Direction::Auto,
        Align::Left,
        None,
    );
    let wide = spaced(
        &f.db,
        &[("مرحبا", a, 10.0)],
        Direction::Auto,
        Align::Left,
        None,
    );
    let pos = |l: &TextLayout| l.glyphs.iter().map(|g| (g.id, g.x)).collect::<Vec<_>>();
    assert_eq!(pos(&wide), pos(&tight));
    assert!(wide
        .warnings
        .contains(&TextWarning::SpacingInCursiveScript {
            script: "Arabic".into(),
            run: 0,
        }));
    assert!(!tight
        .warnings
        .iter()
        .any(|w| matches!(w, TextWarning::SpacingInCursiveScript { .. })));
    // Spacing still applies around the space between words.
    let tight = spaced(
        &f.db,
        &[("مرحبا بالعالم", a, 0.0)],
        Direction::Auto,
        Align::Left,
        None,
    );
    let wide = spaced(
        &f.db,
        &[("مرحبا بالعالم", a, 10.0)],
        Direction::Auto,
        Align::Left,
        None,
    );
    assert!((wide.width - tight.width - 20.0).abs() < 0.01);
    drawn_matches_width(&wide, "مرحبا بالعالم");
    // Hebrew letters do not join: they are spaced.
    let h: &[FontId] = &[f.hebrew];
    let tight = spaced(
        &f.db,
        &[("שלום", h, 0.0)],
        Direction::Auto,
        Align::Left,
        None,
    );
    let wide = spaced(
        &f.db,
        &[("שלום", h, 10.0)],
        Direction::Auto,
        Align::Left,
        None,
    );
    assert!((wide.width - tight.width - 30.0).abs() < 0.01);
    assert!(wide.warnings.is_empty());
}

// --- rule L1 at segment separators -----------------------------------------------

#[test]
fn a_tab_separates_left_to_right_runs_in_right_to_left_text() {
    let Some(f) = fonts() else { return };
    // א=0 ב=2 ' '=4 c=5 d=6 tab=7 e=8 f=9 ' '=10 ג=11 ש=13
    let l = lay(
        &f.db,
        "אב cd\tef גש",
        &[f.latin, f.hebrew],
        Direction::Auto,
        None,
    );
    assert!(l.lines[0].rtl);
    assert!(x_of(&l, 8) < x_of(&l, 5), "ef is left of cd");
    assert!(x_of(&l, 11) < x_of(&l, 8) && x_of(&l, 5) < x_of(&l, 0));
}

// --- shaping context ---------------------------------------------------------------

#[test]
fn joining_context_skips_marks() {
    let Some(f) = fonts() else { return };
    // ب, five harakat, ب: the second letter is the 13th byte.
    let text = "بًٌٍَُب";
    let whole = lay(&f.db, text, &[f.arabic], Direction::Auto, None);
    let runs = [
        Run {
            text: "بًٌٍَُ",
            style: style(&[f.arabic], 40.0, true),
        },
        Run {
            text: "ب",
            style: style(&[f.arabic], 60.0, true),
        },
    ];
    let split = layout_runs(&f.db, &runs, &para(Direction::Auto), None).unwrap();
    assert_eq!(cluster_ids(&split, 0), cluster_ids(&whole, 0));
    assert_eq!(cluster_ids(&split, 12), cluster_ids(&whole, 12));
}

#[test]
fn lam_alef_split_by_paint_only_is_one_shaping_run() {
    let Some(f) = fonts() else { return };
    let whole = lay(&f.db, "لا", &[f.arabic], Direction::Auto, None);
    let runs = [
        Run {
            text: "ل",
            style: style(&[f.arabic], 40.0, true),
        },
        Run {
            text: "ا",
            style: style(&[f.arabic], 40.0, true),
        },
    ];
    let split = layout_runs(&f.db, &runs, &para(Direction::Auto), None).unwrap();
    assert_eq!(ids(&split), ids(&whole));
}

#[test]
fn arabic_digits_alone_need_no_rules() {
    let Some(arabic) = common::script_font("Arabic") else {
        return;
    };
    let mut db = FontDb::new();
    let bare = db.add("bare", common::without_gsub(&arabic)).unwrap();
    // Digits are not letters of the script: nothing to join or reorder.
    let l = lay(&db, "2026", &[bare], Direction::Auto, None);
    assert!(l.warnings.is_empty());
}

// --- letter spacing by level run ---------------------------------------------------

/// Whether the character at `byte` draws nothing (bidi controls and marks, zero-width
/// space, word joiner, byte order mark).
fn invisible_at(text: &str, byte: u32) -> bool {
    matches!(
        text[byte as usize..].chars().next().unwrap(),
        '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn arabic_letter(c: char) -> bool {
    ('\u{0600}'..='\u{06FF}').contains(&c) && (c.is_alphabetic() || c == '\u{0640}')
}

/// The bidi embedding level of each byte of `text`.
fn byte_levels(text: &str, dir: Direction) -> Vec<u8> {
    use unicode_bidi::{BidiInfo, Level};
    let level = match dir {
        Direction::Ltr => Some(Level::ltr()),
        Direction::Rtl => Some(Level::rtl()),
        _ => None,
    };
    BidiInfo::new(text, level)
        .levels
        .iter()
        .map(|l| l.number())
        .collect()
}

/// Checks the letter spacing of `l` against `zero`, the same layout with `runs`
/// (text, spacing) taking away that much spacing: on every line that breaks alike, each
/// cluster is shifted as a whole, the content stays flush with both ends of the
/// measured line, and inside a level run two visually adjacent clusters that are
/// also logically adjacent are pushed apart by the logically earlier one's
/// spacing, or not at all when both are Arabic letters (joined). Returns the
/// number of lines checked.
fn check_spacing(
    l: &TextLayout,
    zero: &TextLayout,
    runs: &[(&str, f32)],
    dir: Direction,
    what: &str,
) -> usize {
    let text: String = runs.iter().map(|r| r.0).collect();
    let levels = byte_levels(&text, dir);
    let mut starts = Vec::new();
    let mut at = 0;
    for r in runs {
        starts.push(at);
        at += r.0.len();
    }
    let spacing_at = |b: u32| runs[starts.partition_point(|s| *s <= b as usize) - 1].1;
    let mut checked = 0;
    for (li, ln) in l.lines.iter().enumerate() {
        let Some(zl) = zero.lines.iter().find(|z| z.byte_range == ln.byte_range) else {
            continue;
        };
        let gs = &l.glyphs[ln.glyphs.start as usize..ln.glyphs.end as usize];
        let zs = &zero.glyphs[zl.glyphs.start as usize..zl.glyphs.end as usize];
        let key = |g: &fastframes_text::Glyph| (g.byte, g.id);
        if !gs.iter().map(key).eq(zs.iter().map(key)) {
            continue;
        }
        checked += 1;
        let content_end = text[..ln.byte_range.end as usize].trim_end().len() as u32;
        // (byte, shift) of each content cluster, in visual order.
        let mut cls: Vec<(u32, f32)> = Vec::new();
        for (g, z) in gs.iter().zip(zs) {
            if g.byte >= content_end || invisible_at(&text, g.byte) {
                continue;
            }
            let shift = (g.x - ln.x) - (z.x - zl.x);
            match cls.iter().find(|c| c.0 == g.byte) {
                Some(c) => assert!((c.1 - shift).abs() < 0.01, "{what}: cluster split"),
                None => cls.push((g.byte, shift)),
            }
        }
        let (Some(first), Some(last)) = (cls.first(), cls.last()) else {
            continue;
        };
        assert!(
            first.1.abs() < 0.01,
            "{what} line {li}: left edge moved by {}",
            first.1
        );
        let grow = ln.width - zl.width;
        assert!(
            (last.1 - grow).abs() < 0.01,
            "{what} line {li}: right edge moved by {}, line grew by {grow}",
            last.1
        );
        let mut logical: Vec<u32> = cls.iter().map(|c| c.0).collect();
        logical.sort();
        let uniform = runs.iter().all(|r| r.1 == runs[0].1);
        for w in cls.windows(2) {
            let (a, b) = (w[0], w[1]);
            let ia = logical.binary_search(&a.0).unwrap();
            let ib = logical.binary_search(&b.0).unwrap();
            let neighbours = ia.abs_diff(ib) == 1;
            if uniform {
                // With one spacing, every gap but those inside a joined word has it.
                let ca = text[a.0 as usize..].chars().next().unwrap();
                let cb = text[b.0 as usize..].chars().next().unwrap();
                let joined = neighbours && arabic_letter(ca) && arabic_letter(cb);
                let want = if joined { 0.0 } else { runs[0].1 };
                let gap = b.1 - a.1;
                assert!(
                    (gap - want).abs() < 0.01,
                    "{what} line {li}: gap {gap} between {ca:?} and {cb:?}, want {want}"
                );
            }
            if !neighbours || levels[a.0 as usize] != levels[b.0 as usize] {
                continue;
            }
            let (e, f) = if ia < ib { (a.0, b.0) } else { (b.0, a.0) };
            let ce = text[e as usize..].chars().next().unwrap();
            let cf = text[f as usize..].chars().next().unwrap();
            let want = if arabic_letter(ce) && arabic_letter(cf) {
                0.0
            } else {
                spacing_at(e)
            };
            let gap = b.1 - a.1;
            assert!(
                (gap - want).abs() < 0.01,
                "{what} line {li}: gap {gap} between {ce:?} and {cf:?}, want {want}"
            );
        }
    }
    checked
}

/// `text` cut into three runs at char boundaries near its thirds.
fn thirds(text: &str) -> [&str; 3] {
    let n = text.chars().count();
    let at = |k: usize| text.char_indices().nth(k).map_or(text.len(), |(i, _)| i);
    let (a, b) = (at(n / 3), at(2 * n / 3));
    [&text[..a], &text[a..b], &text[b..]]
}

#[test]
fn letter_spacing_follows_level_runs() {
    let Some(f) = fonts() else { return };
    let fonts: &[FontId] = &[f.latin, f.arabic];
    let texts = [
        "مرحبا بالعالم",
        "مرحبا abc بالعالم",
        "Hello مرحبا world",
        "abc مرحبا 2026 بالعالم def",
        "مرحباabc",
        "abcمرحبا",
        // Invisible characters: overrides, embeddings, isolates, a zero-width space
        // after an Arabic word and at the end, a leading mark.
        "Hello \u{202E}abc\u{202C} world",
        "Hello \u{202B}مرحبا\u{202C} world",
        "Hello \u{2067}مرحبا\u{2069} world",
        "Hello مرحبا\u{200B} world",
        "مرحبا abc\u{200B}",
        "\u{200E}abc مرحبا def",
        "\u{200F}مرحبا abc \u{2067}بالعالم\u{2069} ",
    ];
    let (mut checked, mut total) = (0, 0);
    let orders = [
        [0.0, 20.0, 40.0],
        [40.0, 20.0, 0.0],
        [20.0, 20.0, 20.0],
        [0.0, 20.0, 0.0],
    ];
    for text in texts {
        let parts = thirds(text);
        for sp in orders {
            let runs: Vec<(&str, f32)> = parts.iter().copied().zip(sp).collect();
            let styled: Vec<(&str, &[FontId], f32)> =
                runs.iter().map(|(t, s)| (*t, fonts, *s)).collect();
            for dir in [Direction::Auto, Direction::Ltr, Direction::Rtl] {
                for align in [Align::Left, Align::Right, Align::Center] {
                    for width in [Some(900.0), Some(170.0)] {
                        // Spacing `s` against spacing `2 s`: both shape alike (spacing
                        // turns ligatures off), so they differ by the spacing alone.
                        let zero = spaced(&f.db, &styled, dir, align, width);
                        let double: Vec<(&str, &[FontId], f32)> =
                            styled.iter().map(|(t, f, s)| (*t, *f, 2.0 * s)).collect();
                        let l = spaced(&f.db, &double, dir, align, width);
                        let what = format!("{text:?} {sp:?} {dir:?} {align:?} {width:?}");
                        checked += check_spacing(&l, &zero, &runs, dir, &what);
                        total += l.lines.len();
                    }
                }
            }
        }
    }
    assert!(
        checked * 2 >= total,
        "only {checked} of {total} lines compared"
    );
}

#[test]
fn joined_words_keep_their_shape_under_spacing_in_every_direction() {
    let Some(f) = fonts() else { return };
    let fonts: &[FontId] = &[f.latin, f.arabic];
    for text in ["Hello مرحبا world", "مرحبا بالعالم", "abc مرحبا"] {
        for dir in [Direction::Auto, Direction::Ltr, Direction::Rtl] {
            let at = |ls: f32| spaced(&f.db, &[(text, fonts, ls)], dir, Align::Left, None);
            let (tight, wide) = (at(0.0), at(20.0));
            // Offsets of the glyphs of the first Arabic word from its leftmost glyph.
            let word = |l: &TextLayout| {
                let gs: Vec<_> = l
                    .glyphs
                    .iter()
                    .filter(|g| {
                        let c = text[g.byte as usize..].chars().next().unwrap();
                        arabic_letter(c)
                            && text[..g.byte as usize].split(' ').count()
                                == text
                                    .split(' ')
                                    .position(|w| w.chars().any(arabic_letter))
                                    .unwrap()
                                    + 1
                    })
                    .collect();
                let left = gs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
                gs.iter().map(|g| (g.id, g.x - left)).collect::<Vec<_>>()
            };
            let (a, b) = (word(&tight), word(&wide));
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(&b) {
                assert!(
                    x.0 == y.0 && (x.1 - y.1).abs() < 0.01,
                    "{text:?} {dir:?}: {a:?} vs {b:?}"
                );
            }
        }
    }
}

#[test]
fn an_arabic_word_between_latin_words_is_spaced_on_both_sides() {
    let Some(f) = fonts() else { return };
    let fonts: &[FontId] = &[f.latin, f.arabic];
    let text = "Hello مرحبا world";
    let at = |ls: f32| {
        spaced(
            &f.db,
            &[(text, fonts, ls)],
            Direction::Ltr,
            Align::Left,
            None,
        )
    };
    let (zero, wide) = (at(0.0), at(20.0));
    let shift = |b: u32| x_of(&wide, b) - x_of(&zero, b);
    // Hello=0..5, space 5, the word 6..16 (meem first, alef last), space 16.
    let (meem, alef) = (6, 14);
    // Five letters and a space before the word, all spaced.
    assert!((shift(alef) - 120.0).abs() < 0.01);
    // No spacing inside the joined word.
    for b in [8, 10, 12] {
        assert!((shift(b) - shift(alef)).abs() < 0.01, "{b}");
    }
    assert!((shift(meem) - shift(alef)).abs() < 0.01);
    // The word's own spacing, then the space's.
    assert!((shift(16) - shift(meem) - 20.0).abs() < 0.01);
    assert!((shift(17) - shift(16) - 20.0).abs() < 0.01);
}

#[test]
fn tatweel_joins_for_letter_spacing() {
    let Some(f) = fonts() else { return };
    let a: &[FontId] = &[f.arabic];
    let at = |ls: f32| spaced(&f.db, &[("بـب", a, ls)], Direction::Auto, Align::Left, None);
    let pos = |l: &TextLayout| l.glyphs.iter().map(|g| (g.id, g.x)).collect::<Vec<_>>();
    assert_eq!(pos(&at(10.0)), pos(&at(0.0)));
}

// --- controls inside shaping runs ----------------------------------------------------

#[test]
fn controls_do_not_cut_shaping_runs() {
    let Some(f) = fonts() else { return };
    let visible = |l: &TextLayout, text: &str| {
        l.glyphs
            .iter()
            .filter(|g| {
                let c = text[g.byte as usize..].chars().next().unwrap();
                !matches!(
                    c,
                    '\u{061C}'
                        | '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2060}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{FEFF}'
                )
            })
            .map(|g| (g.id, (g.x * 100.0).round()))
            .collect::<Vec<_>>()
    };
    let fonts = [f.latin, f.arabic];
    let plain = lay(&f.db, "مرحبا", &fonts, Direction::Auto, None);
    // Controls that change no level here (unmatched closers, marks, spaces).
    let controls = [
        '\u{2069}', '\u{202C}', '\u{200E}', '\u{200F}', '\u{061C}', '\u{200B}', '\u{2060}',
        '\u{FEFF}',
    ];
    for ctl in controls {
        // Between two letters that join (hah, beh) and between two that do not.
        let text = format!("مرح{ctl}با");
        let l = lay(&f.db, &text, &fonts, Direction::Rtl, None);
        assert_eq!(visible(&l, &text), visible(&plain, "مرحبا"), "{ctl:?}");
        let text = format!("مر{ctl}حبا");
        let l = lay(&f.db, &text, &fonts, Direction::Rtl, None);
        assert_eq!(visible(&l, &text), visible(&plain, "مرحبا"), "{ctl:?}");
    }
    let lam_alef = lay(&f.db, "لا", &fonts, Direction::Auto, None);
    let split = lay(&f.db, "ل\u{2069}ا", &fonts, Direction::Rtl, None);
    assert_eq!(visible(&split, "ل\u{2069}ا"), visible(&lam_alef, "لا"));
    // Kerning goes on across an invisible mark.
    let fonts = [f.latin];
    let plain = lay(&f.db, "abcd", &fonts, Direction::Ltr, None);
    let text = "ab\u{200E}cd";
    let l = lay(&f.db, text, &fonts, Direction::Ltr, None);
    assert_eq!(visible(&l, text), visible(&plain, "abcd"));
}

#[test]
fn invisible_characters_at_line_ends_take_no_spacing() {
    let Some(f) = fonts() else { return };
    let fonts: &[FontId] = &[f.latin, f.arabic];
    let width = |t: &str, w: Option<f32>| {
        let l = spaced(&f.db, &[(t, fonts, 20.0)], Direction::Auto, Align::Left, w);
        l.lines.iter().map(|l| l.width).collect::<Vec<_>>()
    };
    assert_eq!(width("abc\u{200B}", None), width("abc", None));
    assert_eq!(width("\u{200E}abc", None), width("abc", None));
    assert_eq!(width("مرحبا\u{2069}", None), width("مرحبا", None));
    // Wrapped: the first line ends with an isolate closer before the space.
    assert_eq!(
        width("Hello \u{2067}مرحبا\u{2069} world", Some(320.0))[0],
        width("Hello \u{2067}مرحبا", None)[0]
    );
}

/// A font whose layout tables make the shaper fail (one byte of the Arabic
/// subset changed, found by mutating it) is an invalid font, not a crash; a
/// sound font shapes the same text afterwards.
#[test]
fn a_font_that_crashes_shaping_is_invalid() {
    let Some(sound) = common::script_font("Arabic") else {
        return;
    };
    let mut damaged = (*sound).clone();
    assert_eq!(damaged[7015], 1, "the subset changed: find another byte");
    damaged[7015] = 80;
    let mut db = FontDb::new();
    let bad = db.add("damaged", Arc::new(damaged)).unwrap();
    let good = db.add("arabic", sound).unwrap();
    let text = "مرحبا بالعالم لا 2026";
    let run = |font: FontId| Run {
        text,
        style: style(&[font], 40.0, true),
    };
    for _ in 0..2 {
        match layout_runs(&db, &[run(bad)], &para(Direction::Auto), None) {
            Err(TextError::InvalidFont(m)) => assert!(m.contains("\"damaged\""), "{m}"),
            other => panic!(
                "expected an invalid font, got {:?}",
                other.map(|l| l.glyphs.len())
            ),
        }
        assert!(!fastframes_text::shaping_panic_is_handled());
        assert!(layout_runs(&db, &[run(good)], &para(Direction::Auto), None).is_ok());
    }
}
