use crate::font::FontId;

/// A shaped glyph, still in integer font units.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shaped {
    pub font: FontId,
    pub id: u16,
    /// Index of the grapheme cluster this glyph belongs to.
    pub grapheme: usize,
    pub advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
}

/// Which ligature features a run turns off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Joining {
    /// The font's defaults.
    All,
    /// `liga` and `clig` off (letter-spaced text).
    Spaced,
    /// `liga`, `clig`, `dlig` and `calt` off (`ligatures: false`).
    None,
}

/// Shapes a paragraph. `graphemes` holds `(byte_start, font, run)` per grapheme cluster,
/// in order. `style(run)` gives what of a run matters to shaping: its size (as bits)
/// and which ligatures it may form. Consecutive clusters with the same
/// font and shaping style are shaped together with the default features of their
/// script, so kerning and ligatures continue across runs that differ only in paint
/// (fill, decorations); a glyph belongs to the cluster of its first character.
/// A cluster that starts with a regional indicator starts a new shaping run.
pub(crate) fn shape(
    faces: &[Option<rustybuzz::Face>],
    text: &str,
    graphemes: &[(usize, FontId, usize)],
    style: impl Fn(usize) -> (u32, Joining),
) -> Vec<Shaped> {
    let off = |tags: &[&str]| -> Vec<rustybuzz::Feature> {
        tags.iter()
            .map(|t| {
                rustybuzz::Feature::new(
                    rustybuzz::ttf_parser::Tag::from_bytes_lossy(t.as_bytes()),
                    0,
                    ..,
                )
            })
            .collect()
    };
    let spaced = off(&["liga", "clig"]);
    let none = off(&["liga", "clig", "dlig", "calt"]);
    // Regional indicators pair up from the start of a run of them, and each
    // pair is a cluster; shaping stops before every such cluster so a font's
    // flag ligature cannot join the second letter of one pair with the first
    // of the next.
    let flag_start = |k: usize| {
        text.get(graphemes[k].0..)
            .and_then(|t| t.chars().next())
            .is_some_and(|c| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c))
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < graphemes.len() {
        let (font, key) = (graphemes[i].1, style(graphemes[i].2));
        let mut j = i + 1;
        while j < graphemes.len()
            && graphemes[j].1 == font
            && style(graphemes[j].2) == key
            && !flag_start(j)
        {
            j += 1;
        }
        let features: &[rustybuzz::Feature] = match key.1 {
            Joining::All => &[],
            Joining::Spaced => &spaced,
            Joining::None => &none,
        };
        let run_start = graphemes[i].0;
        let run_end = if j < graphemes.len() {
            graphemes[j].0
        } else {
            text.len()
        };
        let slot = font.0 as usize;
        if let Some(face) = faces[slot].as_ref() {
            let mut buf = rustybuzz::UnicodeBuffer::new();
            buf.push_str(&text[run_start..run_end]);
            buf.guess_segment_properties();
            let glyphs = rustybuzz::shape(face, features, buf);
            for (info, pos) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
                let byte = run_start + info.cluster as usize;
                let grapheme = graphemes[i..j].partition_point(|g| g.0 <= byte) + i - 1;
                out.push(Shaped {
                    font,
                    id: info.glyph_id as u16,
                    grapheme,
                    advance: pos.x_advance,
                    x_offset: pos.x_offset,
                    y_offset: pos.y_offset,
                });
            }
        }
        i = j;
    }
    out
}
