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

/// Shapes a paragraph. `graphemes` holds `(byte_start, font, run)` per grapheme cluster,
/// in order. Consecutive clusters with the same font and run are shaped together with the
/// default features of their script, so kerning and ligatures apply inside a run.
/// `ligatures(run)` tells whether a run may form `liga`/`clig` ligatures.
pub(crate) fn shape(
    faces: &[Option<rustybuzz::Face>],
    text: &str,
    graphemes: &[(usize, FontId, usize)],
    ligatures: impl Fn(usize) -> bool,
) -> Vec<Shaped> {
    let no_ligatures: Vec<rustybuzz::Feature> = ["liga", "clig"]
        .iter()
        .map(|t| {
            rustybuzz::Feature::new(
                rustybuzz::ttf_parser::Tag::from_bytes_lossy(t.as_bytes()),
                0,
                ..,
            )
        })
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < graphemes.len() {
        let (font, run) = (graphemes[i].1, graphemes[i].2);
        let mut j = i;
        while j < graphemes.len() && graphemes[j].1 == font && graphemes[j].2 == run {
            j += 1;
        }
        let features: &[rustybuzz::Feature] = if ligatures(run) { &[] } else { &no_ligatures };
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
