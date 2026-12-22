use std::sync::Arc;

use rustybuzz::ttf_parser::{self, GlyphId};

use crate::layout::TextError;

/// Handle to a font registered in a [`FontDb`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FontId(pub u32);

/// Vertical metrics in font units (y-up). `descender` is normally negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontMetrics {
    pub ascender: i16,
    pub descender: i16,
    pub line_gap: i16,
    pub units_per_em: u16,
}

/// Receives glyph outline segments in font units, y-up, exactly as the font defines them.
/// TrueType fonts produce `quad_to`, CFF fonts produce `curve_to`.
pub trait OutlineSink {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32);
    fn close(&mut self);
}

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    data: Arc<Vec<u8>>,
    metrics: FontMetrics,
}

/// A set of named fonts. Ids are assigned in registration order.
#[derive(Clone, Debug, Default)]
pub struct FontDb {
    fonts: Vec<Entry>,
}

impl FontDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a font (first face of a TrueType/OpenType file or collection).
    pub fn add(&mut self, name: &str, data: Arc<Vec<u8>>) -> Result<FontId, TextError> {
        if self.id(name).is_some() {
            return Err(TextError::InvalidFont(format!(
                "font name `{name}` is already registered"
            )));
        }
        let face = ttf_parser::Face::parse(&data, 0)
            .map_err(|e| TextError::InvalidFont(format!("{name}: {e}")))?;
        // The shaper needs the same tables; reject anything it cannot load now.
        if rustybuzz::Face::from_slice(&data, 0).is_none() {
            return Err(TextError::InvalidFont(format!(
                "{name}: font cannot be used for shaping"
            )));
        }
        let units_per_em = face.units_per_em();
        if units_per_em == 0 {
            return Err(TextError::InvalidFont(format!("{name}: units per em is 0")));
        }
        let (mut ascender, mut descender, mut line_gap) =
            (face.ascender(), face.descender(), face.line_gap());
        if ascender == 0 && descender == 0 {
            ascender = face.typographic_ascender().unwrap_or(0);
            descender = face.typographic_descender().unwrap_or(0);
            line_gap = face.typographic_line_gap().unwrap_or(0);
        }
        let metrics = FontMetrics {
            ascender,
            descender,
            line_gap,
            units_per_em,
        };
        let id = FontId(self.fonts.len() as u32);
        self.fonts.push(Entry {
            name: name.to_string(),
            data,
            metrics,
        });
        Ok(id)
    }

    pub fn id(&self, name: &str) -> Option<FontId> {
        self.fonts
            .iter()
            .position(|f| f.name == name)
            .map(|i| FontId(i as u32))
    }

    /// The name a font was registered under. Panics on an id from another database.
    pub fn name(&self, id: FontId) -> &str {
        &self.entry(id).name
    }

    /// Units per em of a registered font. Panics on an id from another database.
    pub fn units_per_em(&self, id: FontId) -> u16 {
        self.entry(id).metrics.units_per_em
    }

    pub fn metrics(&self, id: FontId) -> FontMetrics {
        self.entry(id).metrics
    }

    /// Feeds the outline of `glyph` to `sink`. Returns false if the glyph has no outline.
    pub fn outline(&self, id: FontId, glyph: u16, sink: &mut dyn OutlineSink) -> bool {
        let Ok(face) = ttf_parser::Face::parse(&self.entry(id).data, 0) else {
            return false;
        };
        let mut b = Builder { sink };
        face.outline_glyph(GlyphId(glyph), &mut b).is_some()
    }

    pub(crate) fn contains(&self, id: FontId) -> bool {
        (id.0 as usize) < self.fonts.len()
    }

    pub(crate) fn len(&self) -> usize {
        self.fonts.len()
    }

    pub(crate) fn ttf_face(&self, id: FontId) -> Option<ttf_parser::Face<'_>> {
        ttf_parser::Face::parse(&self.entry(id).data, 0).ok()
    }

    pub(crate) fn buzz_face(&self, id: FontId) -> Option<rustybuzz::Face<'_>> {
        rustybuzz::Face::from_slice(&self.entry(id).data, 0)
    }

    fn entry(&self, id: FontId) -> &Entry {
        &self.fonts[id.0 as usize]
    }
}

struct Builder<'a> {
    sink: &'a mut dyn OutlineSink,
}

impl ttf_parser::OutlineBuilder for Builder<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.sink.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.sink.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.sink.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.sink.curve_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.sink.close();
    }
}
