//! Color glyph discovery: which color data a glyph has (COLR v1/v0, sbix, CBDT), its
//! bitmap, COLR paint operations and the decoration metrics of a font.
//!
//! This module only reads font data; it produces no pixels.

use rustybuzz::ttf_parser::{self, colr, GlyphId, RasterImageFormat, Tag};

use crate::font::{FontDb, FontId};

/// How a glyph is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorKind {
    /// A plain outline filled with the text color.
    Outline,
    /// A COLR version 1 paint graph.
    Colr1,
    /// COLR version 0 layers.
    Colr0,
    /// A PNG bitmap (sbix or CBDT) from the strike of `strike_ppem` pixels per em.
    Bitmap { strike_ppem: u16 },
}

/// A PNG bitmap glyph of one strike.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BitmapGlyph {
    /// The PNG file.
    pub png: Vec<u8>,
    /// Offset of the image's bottom-left corner from the glyph origin, in strike
    /// pixels, y up.
    pub x: i16,
    pub y: i16,
    /// Image size in strike pixels as the font declares it.
    pub width: u16,
    pub height: u16,
    /// Pixels per em of the strike.
    pub ppem: u16,
}

/// Underline and strikeout positions (of the line's top edge, y up, relative to the
/// baseline) and thicknesses, in font units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decorations {
    pub underline_position: f32,
    pub underline_thickness: f32,
    pub strike_position: f32,
    pub strike_thickness: f32,
}

/// How a gradient continues outside its color line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Extend {
    Pad,
    Repeat,
    Reflect,
}

/// One color stop of a gradient. `color` is non-premultiplied RGBA.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub offset: f32,
    pub color: [u8; 4],
}

/// A COLR paint, in font units (y up). Stops are sorted by offset.
#[derive(Clone, Debug, PartialEq)]
pub enum ColrPaint {
    Solid([u8; 4]),
    /// Points 0 and 1 define the gradient; point 2 the rotation (COLR v1 semantics).
    Linear {
        p0: [f32; 2],
        p1: [f32; 2],
        p2: [f32; 2],
        extend: Extend,
        stops: Vec<Stop>,
    },
    /// A two-point conical gradient.
    Radial {
        c0: [f32; 2],
        r0: f32,
        c1: [f32; 2],
        r1: f32,
        extend: Extend,
        stops: Vec<Stop>,
    },
    /// Angles in degrees, counter-clockwise from the positive x axis.
    Sweep {
        center: [f32; 2],
        start_angle: f32,
        end_angle: f32,
        extend: Extend,
        stops: Vec<Stop>,
    },
}

/// Porter-Duff and blend modes of a COLR layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColrComposite {
    Clear,
    Source,
    Destination,
    SourceOver,
    DestinationOver,
    SourceIn,
    DestinationIn,
    SourceOut,
    DestinationOut,
    SourceAtop,
    DestinationAtop,
    Xor,
    Plus,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Multiply,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

/// Receives the drawing operations of a COLR glyph (font units, y up). Mirrors the
/// COLR painter model: an outline is set, then painted or pushed as a clip; layers
/// composite with a mode when popped; transforms nest.
pub trait ColrSink {
    /// Sets the current outline to the outline of `glyph` in the same font.
    fn outline_glyph(&mut self, glyph: u16);
    /// Fills the current outline (or the current clip when no outline is set).
    fn paint(&mut self, paint: ColrPaint);
    /// Intersects the clip with the current outline.
    fn push_clip(&mut self);
    /// Intersects the clip with a rectangle `[x_min, y_min, x_max, y_max]`.
    fn push_clip_box(&mut self, rect: [f32; 4]);
    fn pop_clip(&mut self);
    /// Starts an offscreen layer that is composited with `mode` when popped.
    fn push_layer(&mut self, mode: ColrComposite);
    fn pop_layer(&mut self);
    /// Pre-multiplies the current transform by `[a, b, c, d, e, f]`
    /// (`x' = a x + c y + e`, `y' = b x + d y + f`).
    fn push_transform(&mut self, t: [f32; 6]);
    fn pop_transform(&mut self);
}

fn rgba(c: ttf_parser::RgbaColor) -> [u8; 4] {
    [c.red, c.green, c.blue, c.alpha]
}

fn extend(e: colr::GradientExtend) -> Extend {
    match e {
        colr::GradientExtend::Pad => Extend::Pad,
        colr::GradientExtend::Repeat => Extend::Repeat,
        colr::GradientExtend::Reflect => Extend::Reflect,
    }
}

fn sorted(stops: impl Iterator<Item = colr::ColorStop>) -> Vec<Stop> {
    let mut v: Vec<Stop> = stops
        .map(|s| Stop {
            offset: s.stop_offset,
            color: rgba(s.color),
        })
        .collect();
    // Stable: equal offsets keep their order (a hard edge).
    v.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    v
}

fn composite(m: colr::CompositeMode) -> ColrComposite {
    use colr::CompositeMode as M;
    match m {
        M::Clear => ColrComposite::Clear,
        M::Source => ColrComposite::Source,
        M::Destination => ColrComposite::Destination,
        M::SourceOver => ColrComposite::SourceOver,
        M::DestinationOver => ColrComposite::DestinationOver,
        M::SourceIn => ColrComposite::SourceIn,
        M::DestinationIn => ColrComposite::DestinationIn,
        M::SourceOut => ColrComposite::SourceOut,
        M::DestinationOut => ColrComposite::DestinationOut,
        M::SourceAtop => ColrComposite::SourceAtop,
        M::DestinationAtop => ColrComposite::DestinationAtop,
        M::Xor => ColrComposite::Xor,
        M::Plus => ColrComposite::Plus,
        M::Screen => ColrComposite::Screen,
        M::Overlay => ColrComposite::Overlay,
        M::Darken => ColrComposite::Darken,
        M::Lighten => ColrComposite::Lighten,
        M::ColorDodge => ColrComposite::ColorDodge,
        M::ColorBurn => ColrComposite::ColorBurn,
        M::HardLight => ColrComposite::HardLight,
        M::SoftLight => ColrComposite::SoftLight,
        M::Difference => ColrComposite::Difference,
        M::Exclusion => ColrComposite::Exclusion,
        M::Multiply => ColrComposite::Multiply,
        M::Hue => ColrComposite::Hue,
        M::Saturation => ColrComposite::Saturation,
        M::Color => ColrComposite::Color,
        M::Luminosity => ColrComposite::Luminosity,
    }
}

/// Adapts a [`ColrSink`] to the parser's painter.
struct Adapter<'s> {
    sink: &'s mut dyn ColrSink,
}

impl<'a> colr::Painter<'a> for Adapter<'_> {
    fn outline_glyph(&mut self, glyph_id: GlyphId) {
        self.sink.outline_glyph(glyph_id.0);
    }

    fn paint(&mut self, paint: colr::Paint<'a>) {
        let p = match paint {
            colr::Paint::Solid(c) => ColrPaint::Solid(rgba(c)),
            colr::Paint::LinearGradient(g) => ColrPaint::Linear {
                p0: [g.x0, g.y0],
                p1: [g.x1, g.y1],
                p2: [g.x2, g.y2],
                extend: extend(g.extend),
                stops: sorted(g.stops(0, &[])),
            },
            colr::Paint::RadialGradient(g) => ColrPaint::Radial {
                c0: [g.x0, g.y0],
                r0: g.r0,
                c1: [g.x1, g.y1],
                r1: g.r1,
                extend: extend(g.extend),
                stops: sorted(g.stops(0, &[])),
            },
            colr::Paint::SweepGradient(g) => ColrPaint::Sweep {
                center: [g.center_x, g.center_y],
                // F2DOT14 in units of 180 degrees.
                start_angle: g.start_angle * 180.0,
                end_angle: g.end_angle * 180.0,
                extend: extend(g.extend),
                stops: sorted(g.stops(0, &[])),
            },
        };
        self.sink.paint(p);
    }

    fn push_clip(&mut self) {
        self.sink.push_clip();
    }

    fn push_clip_box(&mut self, b: colr::ClipBox) {
        self.sink
            .push_clip_box([b.x_min, b.y_min, b.x_max, b.y_max]);
    }

    fn pop_clip(&mut self) {
        self.sink.pop_clip();
    }

    fn push_layer(&mut self, mode: colr::CompositeMode) {
        self.sink.push_layer(composite(mode));
    }

    fn pop_layer(&mut self) {
        self.sink.pop_layer();
    }

    fn push_transform(&mut self, t: ttf_parser::Transform) {
        self.sink.push_transform([t.a, t.b, t.c, t.d, t.e, t.f]);
    }

    fn pop_transform(&mut self) {
        self.sink.pop_transform();
    }
}

fn read_u16(d: &[u8], at: usize) -> Option<u16> {
    let b = d.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn read_u32(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Whether the COLR version 1 base glyph list of `face` has `glyph`.
fn colr_v1_has(face: &ttf_parser::Face<'_>, glyph: u16) -> bool {
    let Some(data) = face.raw_face().table(Tag::from_bytes(b"COLR")) else {
        return false;
    };
    let lookup = || -> Option<bool> {
        if read_u16(data, 0)? < 1 {
            return Some(false);
        }
        let list = read_u32(data, 14)? as usize;
        if list == 0 {
            return Some(false);
        }
        let count = read_u32(data, list)? as usize;
        let (mut lo, mut hi) = (0usize, count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let g = read_u16(data, list.checked_add(4)?.checked_add(mid.checked_mul(6)?)?)?;
            match g.cmp(&glyph) {
                std::cmp::Ordering::Equal => return Some(true),
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        Some(false)
    };
    lookup().unwrap_or(false)
}

/// The requested pixels per em for a size in pixels: rounded up, at least 1.
pub(crate) fn ppem_of(size: f32) -> u16 {
    if size.is_finite() && size > 1.0 {
        size.ceil().min(u16::MAX as f32) as u16
    } else {
        1
    }
}

/// The PNG bitmap of `glyph` from the strike chosen for `ppem`: the smallest strike
/// of at least `ppem` pixels per em, else the largest. sbix first, then CBDT.
pub(crate) fn bitmap_of(face: &ttf_parser::Face<'_>, glyph: u16, ppem: u16) -> Option<BitmapGlyph> {
    let tables = face.tables();
    let image = tables
        .sbix
        .and_then(|t| t.best_strike(ppem))
        .and_then(|s| s.get(GlyphId(glyph)))
        .filter(|i| i.format == RasterImageFormat::PNG)
        .or_else(|| {
            tables
                .cbdt
                .and_then(|t| t.get(GlyphId(glyph), ppem))
                .filter(|i| i.format == RasterImageFormat::PNG)
        })?;
    if image.pixels_per_em == 0 || image.data.is_empty() {
        return None;
    }
    Some(BitmapGlyph {
        png: image.data.to_vec(),
        x: image.x,
        y: image.y,
        width: image.width,
        height: image.height,
        ppem: image.pixels_per_em,
    })
}

/// How `glyph` is drawn at `ppem` pixels per em.
pub(crate) fn kind_of(face: &ttf_parser::Face<'_>, glyph: u16, ppem: u16) -> ColorKind {
    if face.is_color_glyph(GlyphId(glyph)) {
        return if colr_v1_has(face, glyph) {
            ColorKind::Colr1
        } else {
            ColorKind::Colr0
        };
    }
    match bitmap_of(face, glyph, ppem) {
        Some(b) => ColorKind::Bitmap {
            strike_ppem: b.ppem,
        },
        None => ColorKind::Outline,
    }
}

/// Whether `glyph` draws anything: an outline, COLR data or a PNG bitmap in any strike.
pub(crate) fn drawable(face: &ttf_parser::Face<'_>, glyph: u16) -> bool {
    struct Any(bool);
    impl ttf_parser::OutlineBuilder for Any {
        fn move_to(&mut self, _: f32, _: f32) {}
        fn line_to(&mut self, _: f32, _: f32) {
            self.0 = true;
        }
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
            self.0 = true;
        }
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
            self.0 = true;
        }
        fn close(&mut self) {}
    }
    let mut any = Any(false);
    if face.outline_glyph(GlyphId(glyph), &mut any).is_some() && any.0 {
        return true;
    }
    face.is_color_glyph(GlyphId(glyph)) || bitmap_of(face, glyph, u16::MAX).is_some()
}

impl FontDb {
    /// How `glyph` of `font` is drawn at `ppem` pixels per em (COLR v1, then COLR v0,
    /// then sbix or CBDT PNG bitmaps, else its outline).
    pub fn color_kind(&self, font: FontId, glyph: u16, ppem: f32) -> ColorKind {
        match self.ttf_face(font) {
            Some(face) => kind_of(&face, glyph, ppem_of(ppem)),
            None => ColorKind::Outline,
        }
    }

    /// The PNG bitmap of `glyph` from the strike chosen for `ppem` pixels per em.
    pub fn bitmap(&self, font: FontId, glyph: u16, ppem: f32) -> Option<BitmapGlyph> {
        bitmap_of(&self.ttf_face(font)?, glyph, ppem_of(ppem))
    }

    /// Feeds the COLR paint operations of `glyph` (palette 0) to `painter`.
    /// `foreground` (non-premultiplied RGBA) is used for palette index 0xFFFF.
    /// Returns false if the glyph has no COLR data.
    pub fn paint_colr(
        &self,
        font: FontId,
        glyph: u16,
        foreground: [u8; 4],
        painter: &mut dyn ColrSink,
    ) -> bool {
        let Some(face) = self.ttf_face(font) else {
            return false;
        };
        if !face.is_color_glyph(GlyphId(glyph)) {
            return false;
        }
        let fg =
            ttf_parser::RgbaColor::new(foreground[0], foreground[1], foreground[2], foreground[3]);
        let mut adapter = Adapter { sink: painter };
        face.paint_color_glyph(GlyphId(glyph), 0, fg, &mut adapter)
            .is_some()
    }

    /// Underline (`post`) and strikeout (`OS/2`) metrics of `font` in font units.
    /// Without the table, or with a non-positive thickness, the underline is 0.1 em
    /// below the baseline and the strikeout 0.3 em above it, both 1/18 em thick.
    pub fn decoration_metrics(&self, font: FontId) -> Decorations {
        let upem = self.units_per_em(font) as f32;
        let face = self.ttf_face(font);
        let pick = |m: Option<ttf_parser::LineMetrics>, pos: f32| match m {
            Some(m) if m.thickness > 0 => (m.position as f32, m.thickness as f32),
            _ => (pos * upem, upem / 18.0),
        };
        let u = pick(face.as_ref().and_then(|f| f.underline_metrics()), -0.1);
        let s = pick(face.as_ref().and_then(|f| f.strikeout_metrics()), 0.3);
        Decorations {
            underline_position: u.0,
            underline_thickness: u.1,
            strike_position: s.0,
            strike_thickness: s.1,
        }
    }
}
