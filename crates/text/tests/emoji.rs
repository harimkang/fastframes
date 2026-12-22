//! Emoji: fallback per grapheme cluster, ZWJ and modifier sequences, color glyph kinds.

mod common;

use std::sync::Arc;

use fastframes_text::{
    layout_runs, layout_runs_with, Align, BreakMode, ColorKind, ColorProblem, ColrComposite,
    ColrPaint, ColrSink, Complexity, Direction, FontDb, FontId, ParaStyle, Run, RunStyle,
    TextError, TextLayout,
};

fn para() -> ParaStyle {
    ParaStyle {
        line_height: 1.2,
        align: Align::Left,
        break_mode: BreakMode::Word,
        direction: Direction::Auto,
    }
}

/// A database with the Latin test font and `FFTestEmoji-<name>.ttf`.
fn db(name: &str) -> Option<(FontDb, FontId, FontId)> {
    let emoji = common::emoji_font(name)?;
    let mut db = FontDb::new();
    let latin = db.add("latin", common::latin()).unwrap();
    let emoji = db.add("emoji", emoji).unwrap();
    Some((db, latin, emoji))
}

fn lay(db: &FontDb, fonts: Vec<FontId>, text: &str, size: f32) -> Result<TextLayout, TextError> {
    let run = Run {
        text,
        style: RunStyle {
            fonts,
            size,
            letter_spacing: 0.0,
            ligatures: true,
        },
    };
    layout_runs(db, &[run], &para(), None)
}

fn glyph_id(data: &Arc<Vec<u8>>, c: char) -> u16 {
    let mut db = FontDb::new();
    let f = db.add("f", data.clone()).unwrap();
    let l = lay(&db, vec![f], &c.to_string(), 40.0).unwrap();
    l.glyphs[0].id
}

#[test]
fn emoji_falls_back_to_the_emoji_font() {
    let Some((db, latin, emoji)) = db("COLRv0") else {
        return;
    };
    let l = lay(&db, vec![latin, emoji], "A\u{1F600}", 40.0).unwrap();
    assert_eq!(l.glyphs.len(), 2);
    assert_eq!(l.glyphs[0].font, latin);
    assert_eq!(l.glyphs[1].font, emoji);
    assert_eq!(l.glyphs[0].color, ColorKind::Outline);
    assert_eq!(l.glyphs[1].color, ColorKind::Colr0);
}

#[test]
fn zwj_family_is_one_cluster() {
    let Some((db, latin, emoji)) = db("COLRv1") else {
        return;
    };
    let text = "A\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}B";
    let l = lay(&db, vec![latin, emoji], text, 40.0).unwrap();
    assert_eq!(l.chars, 3);
    let family: Vec<_> = l.glyphs.iter().filter(|g| g.char_index == 1).collect();
    assert_eq!(family.len(), 1, "{:?}", l.glyphs);
    assert_eq!(family[0].font, emoji);
    assert_eq!(family[0].byte, 1);
    assert_eq!(family[0].color, ColorKind::Colr1);
    // `family` is the glyph after the six cmap-mapped emoji (see make_color_fonts.py).
    assert_eq!(family[0].id, 9);
    assert_eq!(l.glyphs.last().unwrap().font, latin);
}

#[test]
fn skin_tone_modifier_forms_one_glyph() {
    let Some((db, _, emoji)) = db("CBDT") else {
        return;
    };
    let l = lay(&db, vec![emoji], "\u{1F44D}\u{1F3FD}", 40.0).unwrap();
    assert_eq!(l.chars, 1);
    assert_eq!(l.glyphs.len(), 1);
    assert_eq!(l.glyphs[0].id, 10, "thumbs_tone3");
}

#[test]
fn variation_selector_does_not_block_fallback() {
    let Some((db, latin, emoji)) = db("COLRv0") else {
        return;
    };
    // U+FE0F is ignored when testing coverage; the latin font lacks it.
    let l = lay(&db, vec![latin, emoji], "A\u{1F600}\u{FE0F}", 40.0).unwrap();
    assert_eq!(l.chars, 2);
    assert!(l
        .glyphs
        .iter()
        .filter(|g| g.char_index == 1)
        .all(|g| g.font == emoji));
}

#[test]
fn color_kinds_by_format() {
    for (name, size, want) in [
        ("COLRv1", 40.0, ColorKind::Colr1),
        ("COLRv0", 40.0, ColorKind::Colr0),
        ("sbix", 48.0, ColorKind::Bitmap { strike_ppem: 64 }),
        ("sbix", 20.0, ColorKind::Bitmap { strike_ppem: 32 }),
        ("sbix", 200.0, ColorKind::Bitmap { strike_ppem: 64 }),
        ("CBDT", 48.0, ColorKind::Bitmap { strike_ppem: 109 }),
    ] {
        let Some(data) = common::emoji_font(name) else {
            return;
        };
        let smile = glyph_id(&data, '\u{1F600}');
        let mut db = FontDb::new();
        let f = db.add(name, data).unwrap();
        assert_eq!(db.color_kind(f, smile, size), want, "{name} at {size}");
        let l = lay(&db, vec![f], "\u{1F600}", size).unwrap();
        assert_eq!(l.glyphs[0].color, want, "{name} layout at {size}");
        if let ColorKind::Bitmap { strike_ppem } = want {
            let b = db.bitmap(f, smile, size).expect("bitmap");
            assert_eq!(b.ppem, strike_ppem);
            assert!(b.png.starts_with(b"\x89PNG"));
        } else {
            assert!(db.bitmap(f, smile, size).is_none());
        }
    }
}

#[test]
fn empty_color_glyph_is_missing_glyph() {
    let Some((db, latin, emoji)) = db("Empty") else {
        return;
    };
    let err = lay(&db, vec![latin, emoji], "A\u{1F600}", 40.0).unwrap_err();
    assert_eq!(
        err,
        TextError::MissingGlyph {
            chars: vec!['\u{1F600}'],
            unusable: vec![],
        }
    );
    assert!(err.to_string().contains("U+1F600"));
    // A font that draws it, later in the list, is used instead.
    let colr = common::emoji_font("COLRv0").unwrap();
    let mut db2 = db.clone();
    let colr = db2.add("colr", colr).unwrap();
    let l = lay(&db2, vec![latin, emoji, colr], "A\u{1F600}", 40.0).unwrap();
    assert_eq!(l.glyphs[1].font, colr);
}

#[derive(Default)]
struct Record(Vec<String>);

impl ColrSink for Record {
    fn outline_glyph(&mut self, glyph: u16) {
        self.0.push(format!("outline {glyph}"));
    }
    fn paint(&mut self, paint: ColrPaint) {
        self.0.push(match paint {
            ColrPaint::Solid(c) => format!("solid {c:?}"),
            ColrPaint::Linear { stops, .. } => format!("linear {}", stops.len()),
            ColrPaint::Radial { .. } => "radial".into(),
            ColrPaint::Sweep { .. } => "sweep".into(),
        });
    }
    fn push_clip(&mut self) {
        self.0.push("clip".into());
    }
    fn push_clip_box(&mut self, _: [f32; 4]) {
        self.0.push("clip box".into());
    }
    fn pop_clip(&mut self) {
        self.0.push("pop clip".into());
    }
    fn push_layer(&mut self, mode: ColrComposite) {
        self.0.push(format!("layer {mode:?}"));
    }
    fn pop_layer(&mut self) {
        self.0.push("pop layer".into());
    }
    fn push_transform(&mut self, _: [f32; 6]) {
        self.0.push("transform".into());
    }
    fn pop_transform(&mut self) {
        self.0.push("pop transform".into());
    }
}

#[test]
fn colr_paint_operations_are_reported() {
    let Some(v0) = common::emoji_font("COLRv0") else {
        return;
    };
    let Some(v1) = common::emoji_font("COLRv1") else {
        return;
    };
    let smile = glyph_id(&v0, '\u{1F600}');
    let mut db = FontDb::new();
    let f0 = db.add("v0", v0).unwrap();
    let f1 = db.add("v1", v1).unwrap();
    let mut r = Record::default();
    assert!(db.paint_colr(f0, smile, [1, 2, 3, 255], &mut r));
    assert_eq!(
        r.0,
        vec![
            "outline 11",
            "solid [255, 204, 0, 255]",
            "outline 12",
            "solid [64, 32, 0, 255]"
        ]
    );
    let mut r = Record::default();
    assert!(db.paint_colr(f1, smile, [1, 2, 3, 255], &mut r));
    assert!(r.0.iter().any(|s| s == "linear 2"), "{:?}", r.0);
    // Palette index 0xFFFF is the foreground color.
    assert!(r.0.iter().any(|s| s == "solid [1, 2, 3, 255]"), "{:?}", r.0);
    // Glyphs without COLR data paint nothing.
    let mut r = Record::default();
    assert!(!db.paint_colr(f1, 1, [0; 4], &mut r));
    assert!(r.0.is_empty());
}

/// A COLR v1 glyph whose paint graph expands past the operation budget (ten
/// layers pointing at the next level, twelve levels deep) is refused quickly:
/// the character is missing, or comes from the next font that can draw it.
#[test]
fn colr_paint_graph_over_budget_is_not_drawable() {
    let (Some(bomb), Some(good)) = (
        common::emoji_font("COLRv1Fanout"),
        common::emoji_font("COLRv1"),
    ) else {
        return;
    };
    let mut db = FontDb::new();
    let bomb = db.add("bomb", bomb).unwrap();
    let good = db.add("good", good).unwrap();
    let start = std::time::Instant::now();
    let err = lay(&db, vec![bomb], "\u{1F600}", 40.0).unwrap_err();
    assert_eq!(
        err,
        TextError::MissingGlyph {
            chars: vec!['\u{1F600}'],
            unusable: vec![(
                '\u{1F600}',
                ColorProblem::TooComplex(Complexity::Operations)
            )],
        }
    );
    let l = lay(&db, vec![bomb, good], "\u{1F600}", 40.0).unwrap();
    assert_eq!(l.glyphs[0].font, good);
    assert_eq!(db.color_kind(bomb, 3, 40.0), ColorKind::Outline);
    struct Count(usize);
    impl ColrSink for Count {
        fn outline_glyph(&mut self, _: u16) {}
        fn paint(&mut self, _: ColrPaint) {
            self.0 += 1;
        }
        fn push_clip(&mut self) {}
        fn push_clip_box(&mut self, _: [f32; 4]) {}
        fn pop_clip(&mut self) {}
        fn push_layer(&mut self, _: ColrComposite) {}
        fn pop_layer(&mut self) {}
        fn push_transform(&mut self, _: [f32; 6]) {}
        fn pop_transform(&mut self) {}
    }
    let mut count = Count(0);
    assert!(!db.paint_colr(bomb, 3, [0, 0, 0, 255], &mut count));
    assert_eq!(count.0, 0);
    assert!(start.elapsed().as_secs_f32() < 1.0, "{:?}", start.elapsed());
}

/// A bitmap glyph whose PNG declares an image larger than the limit is not drawable.
#[test]
fn oversized_bitmap_is_not_drawable() {
    let (Some(huge), Some(good)) = (common::emoji_font("CBDTHuge"), common::emoji_font("CBDT"))
    else {
        return;
    };
    let mut db = FontDb::new();
    let huge = db.add("huge", huge).unwrap();
    let good = db.add("good", good).unwrap();
    assert_eq!(
        lay(&db, vec![huge], "\u{1F600}", 40.0).unwrap_err(),
        TextError::MissingGlyph {
            chars: vec!['\u{1F600}'],
            unusable: vec![('\u{1F600}', ColorProblem::TooLarge)],
        }
    );
    let l = lay(&db, vec![huge, good], "\u{1F600}", 40.0).unwrap();
    assert_eq!(l.glyphs[0].font, good);
}

/// Glyphs within the operation budget (994 operations of layers and glyphs;
/// 70 composites counted at 10 operations each, 981 in all) are laid out in
/// color (the renderer bounds their drawing work separately).
#[test]
fn glyphs_just_under_the_budget_are_drawable() {
    for name in ["COLRv1Heavy", "COLRv1HeavyComposite", "COLRv1NestedClip"] {
        let Some(font) = common::emoji_font(name) else {
            return;
        };
        let mut db = FontDb::new();
        let font = db.add("emoji", font).unwrap();
        let l = lay(&db, vec![font], "\u{1F600}", 40.0).unwrap();
        assert_eq!(l.glyphs[0].color, ColorKind::Colr1, "{name}");
    }
}

/// Regional indicators pair from the start of their run; a flag ligature of the
/// font never joins letters of two different pairs.
#[test]
fn flag_ligatures_stay_inside_their_pair() {
    let Some(data) = common::emoji_font("Flags") else {
        return;
    };
    let mut db = FontDb::new();
    let f = db.add("flags", data).unwrap();
    let ri = |s: &str| -> String {
        s.chars()
            .map(|c| char::from_u32(0x1F1E6 + (c as u32 - 'A' as u32)).unwrap())
            .collect()
    };
    let flag_bc = |l: &TextLayout| l.glyphs.iter().filter(|g| g.advance > 60.0).count();
    // B+C as a pair is the flag.
    let l = lay(&db, vec![f], &ri("BC"), 40.0).unwrap();
    assert_eq!((l.glyphs.len(), flag_bc(&l)), (1, 1));
    // In "AB CD" and "DB CA" the B and C belong to different pairs.
    for text in ["ABCD", "DBCA"] {
        let l = lay(&db, vec![f], &ri(text), 40.0).unwrap();
        assert_eq!((l.glyphs.len(), flag_bc(&l)), (4, 0), "{text}");
        // Two glyphs per pair cluster.
        let bytes: Vec<u32> = l.glyphs.iter().map(|g| g.byte).collect();
        assert_eq!(bytes, vec![0, 0, 8, 8], "{text}");
    }
    // "A BC D" pairs as AB, CD too; "BC" after a pair is a flag again.
    let l = lay(&db, vec![f], &ri("ADBC"), 40.0).unwrap();
    assert_eq!((l.glyphs.len(), flag_bc(&l)), (3, 1));
}

/// Regional indicators pair up over the whole paragraph, whatever the spans:
/// with spans "B" and "CA", B and C still make a pair (the flag, drawn in the
/// first span's style) and A stands alone.
#[test]
fn flag_pairs_cross_span_boundaries() {
    let Some(data) = common::emoji_font("Flags") else {
        return;
    };
    let mut db = FontDb::new();
    let f = db.add("flags", data).unwrap();
    let ri = |s: &str| -> String {
        s.chars()
            .map(|c| char::from_u32(0x1F1E6 + (c as u32 - 'A' as u32)).unwrap())
            .collect()
    };
    let run = |text: &str| Run {
        text: Box::leak(text.to_string().into_boxed_str()),
        style: RunStyle {
            fonts: vec![f],
            size: 40.0,
            letter_spacing: 0.0,
            ligatures: true,
        },
    };
    let l = layout_runs(&db, &[run(&ri("B")), run(&ri("CA"))], &para(), None).unwrap();
    let flags: Vec<(u32, u32)> = l
        .glyphs
        .iter()
        .filter(|g| g.advance > 60.0)
        .map(|g| (g.byte, g.run))
        .collect();
    assert_eq!(flags, vec![(0, 0)], "{:?}", l.glyphs);
    assert_eq!(l.glyphs.len(), 2);
    // The pair after a full pair in the first span is not pulled across.
    let l = layout_runs(&db, &[run(&ri("AD")), run(&ri("BC"))], &para(), None).unwrap();
    assert_eq!(l.glyphs.iter().filter(|g| g.advance > 60.0).count(), 1);
    let bytes: Vec<u32> = l.glyphs.iter().map(|g| g.byte).collect();
    assert_eq!(bytes, vec![0, 0, 8]);
}

/// Regional indicators pair across spans inside a right-to-left paragraph too,
/// and a bidi control before them does not change the pairing: in "שלום ",
/// RLM, "B" | "CA", B and C make the flag (in the first span's run) and A
/// stands alone.
#[test]
fn flag_pairs_cross_span_boundaries_in_rtl_text() {
    let (Some(flags), Some(hebrew)) = (common::emoji_font("Flags"), common::script_font("Hebrew"))
    else {
        return;
    };
    let mut db = FontDb::new();
    let f = db.add("flags", flags).unwrap();
    let h = db.add("hebrew", hebrew).unwrap();
    let ri = |s: &str| -> String {
        s.chars()
            .map(|c| char::from_u32(0x1F1E6 + (c as u32 - 'A' as u32)).unwrap())
            .collect()
    };
    let run = |text: String| Run {
        text: Box::leak(text.into_boxed_str()),
        style: RunStyle {
            fonts: vec![h, f],
            size: 40.0,
            letter_spacing: 0.0,
            ligatures: true,
        },
    };
    let lead = "\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{200F}";
    let para = ParaStyle {
        direction: Direction::Rtl,
        ..para()
    };
    let runs = [run(format!("{lead}{}", ri("B"))), run(ri("CA"))];
    let l = layout_runs(&db, &runs, &para, None).unwrap();
    let first = lead.len() as u32;
    let flags: Vec<(u32, u32)> = l
        .glyphs
        .iter()
        .filter(|g| g.font == f && g.advance > 60.0)
        .map(|g| (g.byte, g.run))
        .collect();
    assert_eq!(flags, vec![(first, 0)], "{:?}", l.glyphs);
    let singles: Vec<u32> = l
        .glyphs
        .iter()
        .filter(|g| g.font == f && g.advance <= 60.0)
        .map(|g| g.byte)
        .collect();
    assert_eq!(singles, vec![first + 8], "{:?}", l.glyphs);
}

/// A color glyph the caller refuses sends its cluster to the next font of
/// the run; with no other font the character is missing, with the reason.
#[test]
fn refused_color_glyphs_fall_back_to_the_next_font() {
    let (Some(colr), Some(sbix)) = (common::emoji_font("COLRv1"), common::emoji_font("sbix"))
    else {
        return;
    };
    let mut db = FontDb::new();
    let latin = db.add("latin", common::latin()).unwrap();
    let colr = db.add("colr", colr).unwrap();
    let sbix = db.add("sbix", sbix).unwrap();
    let run = |text: &'static str, fonts: Vec<FontId>, size: f32| Run {
        text,
        style: RunStyle {
            fonts,
            size,
            letter_spacing: 0.0,
            ligatures: true,
        },
    };
    // COLR glyphs are refused above 100 px.
    let refuse = |f: FontId, _: u16, k: ColorKind, size: f32| {
        (f == colr && k == ColorKind::Colr1 && size > 100.0).then_some(ColorProblem::TooMuchWork {
            px: size.ceil() as u32,
        })
    };
    let fonts = vec![latin, colr, sbix];
    let small = layout_runs_with(
        &db,
        &[run("A\u{1F600}", fonts.clone(), 40.0)],
        &para(),
        None,
        &refuse,
    )
    .unwrap();
    assert_eq!(small.glyphs[1].font, colr);
    let big = layout_runs_with(
        &db,
        &[run("A\u{1F600}", fonts, 200.0)],
        &para(),
        None,
        &refuse,
    )
    .unwrap();
    assert_eq!((big.glyphs[0].font, big.glyphs[1].font), (latin, sbix));
    assert!(matches!(big.glyphs[1].color, ColorKind::Bitmap { .. }));
    let err = layout_runs_with(
        &db,
        &[run("A\u{1F600}", vec![latin, colr], 200.0)],
        &para(),
        None,
        &refuse,
    )
    .unwrap_err();
    assert_eq!(
        err,
        TextError::MissingGlyph {
            chars: vec!['\u{1F600}'],
            unusable: vec![('\u{1F600}', ColorProblem::TooMuchWork { px: 200 })],
        }
    );
}

/// A gradient of more color stops than drawing allows (one more than
/// `COLR_MAX_STOPS`) makes the glyph too complex at any size: the next font
/// draws it.
#[test]
fn a_gradient_with_too_many_stops_is_refused() {
    let (Some(many), Some(good)) = (
        common::emoji_font("COLRv1ManyStops"),
        common::emoji_font("COLRv1"),
    ) else {
        return;
    };
    let mut db = FontDb::new();
    let many = db.add("many", many).unwrap();
    let good = db.add("good", good).unwrap();
    assert_eq!(
        lay(&db, vec![many], "\u{1F600}", 40.0).unwrap_err(),
        TextError::MissingGlyph {
            chars: vec!['\u{1F600}'],
            unusable: vec![('\u{1F600}', ColorProblem::TooComplex(Complexity::Stops))],
        }
    );
    let l = lay(&db, vec![many, good], "\u{1F600}", 40.0).unwrap();
    assert_eq!(l.glyphs[0].font, good);
}
