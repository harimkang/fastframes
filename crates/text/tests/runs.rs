//! Styled runs: `layout_runs` and its relation to `layout`.

mod common;

use fastframes_text::{
    layout, layout_runs, Align, BreakMode, Direction, FontDb, FontId, ParaStyle, Run, RunStyle,
    TextLayout, TextStyle,
};

fn db() -> (FontDb, FontId, FontId) {
    let mut db = FontDb::new();
    let regular = db
        .add("regular", common::example_font("Pretendard-Regular.otf"))
        .unwrap();
    let latin = db.add("latin", common::latin()).unwrap();
    (db, regular, latin)
}

fn one_run(db: &FontDb, text: &str, s: &TextStyle, w: Option<f32>) -> TextLayout {
    let run = Run {
        text,
        style: RunStyle {
            fonts: s.fonts.clone(),
            size: s.size,
            letter_spacing: s.letter_spacing,
            ligatures: true,
        },
    };
    let para = ParaStyle {
        line_height: s.line_height,
        align: s.align,
        break_mode: s.break_mode,
        direction: Direction::Auto,
    };
    layout_runs(db, &[run], &para, w).unwrap()
}

fn para() -> ParaStyle {
    ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction: Direction::Auto,
    }
}

fn run(text: &str, fonts: Vec<FontId>, size: f32) -> Run<'_> {
    Run {
        text,
        style: RunStyle {
            fonts,
            size,
            letter_spacing: 0.0,
            ligatures: true,
        },
    }
}

/// The inputs of `tests/layout.rs` that lay out successfully give the same layout
/// through `layout_runs` with one run.
#[test]
fn one_run_equals_layout() {
    let (db, regular, latin) = db();
    let sentence =
        "브라우저 없이 그리는 영상 엔진은 한글 줄바꿈을 단어 단위로 자연스럽게 처리해야 합니다.";
    let long = "abcdefghij".repeat(4);
    let many = "word ".repeat(40);
    let texts: Vec<&str> = vec![
        "신제품 출시",
        sentence,
        &long,
        "",
        "one\ntwo",
        "Hello",
        "Hello   ",
        "A\u{AC00}B",
        "e\u{301}x",
        "\u{1100}\u{1161}\u{11A8}",
        "ab\ncd",
        "a\tb",
        "a\r\nb\rc",
        "abc",
        "abc def",
        "ffi",
        &many,
        "ab cd",
        "O",
    ];
    for text in texts {
        for fonts in [vec![regular], vec![latin, regular]] {
            for (size, ls) in [(56.0, 0.0), (40.0, 4.0), (20.0, -1.5)] {
                for align in [Align::Left, Align::Center, Align::Right] {
                    for break_mode in [BreakMode::Word, BreakMode::Char] {
                        for w in [None, Some(880.0), Some(300.0), Some(0.0)] {
                            let s = TextStyle {
                                fonts: fonts.clone(),
                                size,
                                line_height: 1.2,
                                letter_spacing: ls,
                                align,
                                break_mode,
                            };
                            let Ok(a) = layout(&db, text, &s, w) else {
                                continue;
                            };
                            let b = one_run(&db, text, &s, w);
                            assert_eq!(a, b, "{text:?} {s:?} {w:?}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn mixed_sizes_share_a_baseline_and_the_tallest_line_box() {
    let (db, regular, _) = db();
    let runs = [
        run("Big ", vec![regular], 80.0),
        run("small", vec![regular], 40.0),
    ];
    let l = layout_runs(&db, &runs, &para(), None).unwrap();
    assert_eq!(l.lines.len(), 1);
    assert!((l.lines[0].height - 96.0).abs() < 1e-4);
    assert!((l.height - 96.0).abs() < 1e-4);
    let big: Vec<_> = l.glyphs.iter().filter(|g| g.run == 0).collect();
    let small: Vec<_> = l.glyphs.iter().filter(|g| g.run == 1).collect();
    assert!(!big.is_empty() && !small.is_empty());
    assert!(big.iter().all(|g| g.size == 80.0));
    assert!(small.iter().all(|g| g.size == 40.0));
    let baseline = l.lines[0].baseline;
    assert!(l.glyphs.iter().all(|g| g.y == baseline));
    // The baseline is that of the 80 px run alone.
    let alone = layout_runs(&db, &runs[..1], &para(), None).unwrap();
    assert_eq!(alone.lines[0].baseline, baseline);
    assert!(l.lines[0].ascent > 0.0);
}

#[test]
fn lines_of_different_heights_stack() {
    let (db, regular, _) = db();
    let runs = [
        run("Big\n", vec![regular], 80.0),
        run("small", vec![regular], 40.0),
    ];
    let l = layout_runs(&db, &runs, &para(), None).unwrap();
    assert_eq!(l.lines.len(), 2);
    assert!((l.lines[0].height - 96.0).abs() < 1e-4);
    assert!((l.lines[1].height - 48.0).abs() < 1e-4);
    assert!((l.lines[1].top - 96.0).abs() < 1e-4);
    assert!((l.height - 144.0).abs() < 1e-4);
}

#[test]
fn run_letter_spacing_applies_to_its_clusters() {
    let (db, regular, _) = db();
    let plain = layout_runs(
        &db,
        &[
            run("ab", vec![regular], 40.0),
            run("cd", vec![regular], 40.0),
        ],
        &para(),
        None,
    )
    .unwrap();
    let mut spaced = run("cd", vec![regular], 40.0);
    spaced.style.letter_spacing = 10.0;
    let l = layout_runs(
        &db,
        &[run("ab", vec![regular], 40.0), spaced],
        &para(),
        None,
    )
    .unwrap();
    // Only the space after `c` is added (`d` ends the line).
    assert!((l.width - plain.width - 10.0).abs() < 1e-3);
}

#[test]
fn runs_index_clusters_across_boundaries() {
    let (db, regular, _) = db();
    let runs = [
        run("He", vec![regular], 40.0),
        run("llo wo", vec![regular], 40.0),
        run("rld", vec![regular], 40.0),
    ];
    let l = layout_runs(&db, &runs, &para(), None).unwrap();
    assert_eq!(l.chars, 10);
    assert_eq!(l.words, 2);
    let runs_of: Vec<u32> = l.glyphs.iter().map(|g| g.run).collect();
    assert_eq!(runs_of, vec![0, 0, 1, 1, 1, 1, 1, 1, 2, 2, 2]);
    assert_eq!(l.glyphs[8].byte, 8);
}

#[test]
fn empty_runs_are_skipped() {
    let (db, regular, _) = db();
    let runs = [
        run("", vec![regular], 80.0),
        run("ab", vec![regular], 40.0),
        run("", vec![regular], 80.0),
    ];
    let l = layout_runs(&db, &runs, &para(), None).unwrap();
    assert!(l.glyphs.iter().all(|g| g.run == 1));
    assert!((l.height - 48.0).abs() < 1e-4);
    let none = layout_runs(&db, &[], &para(), None).unwrap();
    assert!(none.lines.is_empty() && none.glyphs.is_empty());
}

#[test]
fn invalid_run_style_is_rejected() {
    let (db, regular, _) = db();
    let mut bad = run("x", vec![regular], f32::NAN);
    assert!(layout_runs(
        &db,
        &[run("a", vec![regular], 10.0), bad.clone()],
        &para(),
        None
    )
    .is_err());
    bad.style.size = 10.0;
    bad.style.fonts.clear();
    assert!(layout_runs(&db, &[bad], &para(), None).is_err());
}

#[test]
fn decoration_metrics_come_from_post_and_os2() {
    let (db, _, latin) = db();
    let d = db.decoration_metrics(latin);
    assert_eq!(d.underline_position, -258.0);
    assert_eq!(d.underline_thickness, 139.0);
    assert_eq!(d.strike_position, 652.0);
    assert_eq!(d.strike_thickness, 139.0);
}

/// Shaping does not stop at a run boundary when font, size and ligature setting
/// are the same: kerning (and contextual forms) continue across runs that only
/// differ in paint.
#[test]
fn runs_that_differ_only_in_paint_shape_as_one() {
    let (db, regular, _) = db();
    let text = "AVAVAVAVAV To Wa -> fi";
    let one = layout_runs(&db, &[run(text, vec![regular], 64.0)], &para(), None).unwrap();
    let pieces: Vec<Run<'_>> = text
        .char_indices()
        .map(|(i, c)| run(&text[i..i + c.len_utf8()], vec![regular], 64.0))
        .collect();
    let split = layout_runs(&db, &pieces, &para(), None).unwrap();
    assert_eq!(one.width, split.width);
    let ids = |l: &TextLayout| l.glyphs.iter().map(|g| (g.id, g.x)).collect::<Vec<_>>();
    assert_eq!(ids(&one), ids(&split));
    // Pretendard joins "->" into one arrow glyph (`clig`), also across the
    // boundary of the runs "-" and ">"; the glyph takes the run of its first
    // character. Every other glyph keeps the run of its own character.
    assert_eq!(split.glyphs.len(), text.len() - 1);
    for g in &split.glyphs {
        assert_eq!(g.run, g.byte, "glyph at byte {}", g.byte);
    }
    // "AV" kerns the same in one run or two.
    let av = layout_runs(&db, &[run("AV", vec![regular], 64.0)], &para(), None).unwrap();
    let a_v = layout_runs(
        &db,
        &[run("A", vec![regular], 64.0), run("V", vec![regular], 64.0)],
        &para(),
        None,
    )
    .unwrap();
    assert_eq!(av.glyphs[1].x, a_v.glyphs[1].x);
    assert_eq!(av.width, a_v.width);
}

/// A different size still starts a new shaping segment.
#[test]
fn runs_of_different_sizes_shape_apart() {
    let (db, regular, _) = db();
    let l = layout_runs(
        &db,
        &[run("A", vec![regular], 64.0), run("V", vec![regular], 32.0)],
        &para(),
        None,
    )
    .unwrap();
    let a = layout_runs(&db, &[run("A", vec![regular], 64.0)], &para(), None).unwrap();
    assert_eq!(l.glyphs[1].x, a.width);
}

/// A run with `ligatures: false` keeps "->" as two glyphs, and starts a new
/// shaping segment so no ligature forms across its boundary.
#[test]
fn ligatures_can_be_turned_off_per_run() {
    let (db, regular, _) = db();
    let lay = |runs: &[Run<'_>]| layout_runs(&db, runs, &para(), None).unwrap();
    let l = lay(&[run("a->b", vec![regular], 40.0)]);
    assert_eq!(l.glyphs.len(), 3);
    let mut off = run("a->b", vec![regular], 40.0);
    off.style.ligatures = false;
    assert_eq!(lay(&[off]).glyphs.len(), 4);
    let mut tail = run(">b", vec![regular], 40.0);
    tail.style.ligatures = false;
    assert_eq!(lay(&[run("a-", vec![regular], 40.0), tail]).glyphs.len(), 4);
}
