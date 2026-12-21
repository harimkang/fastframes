//! Color glyph discovery: which color data a glyph has (COLR v1/v0, sbix, CBDT), its
//! bitmap, COLR paint operations and the decoration metrics of a font.
//!
//! This module only reads font data; it produces no pixels.

use rustybuzz::ttf_parser::{self, colr, GlyphId, RasterImageFormat, Tag};

use crate::font::{FontDb, FontId};

/// How a glyph is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
                // F2DOT14 in units of 180 degrees, stored with a bias of -1.0
                // so that 360 degrees fits.
                start_angle: (g.start_angle + 1.0) * 180.0,
                end_angle: (g.end_angle + 1.0) * 180.0,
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
    let image = raster_of(face, glyph, ppem)?;
    Some(BitmapGlyph {
        png: image.data.to_vec(),
        x: image.x,
        y: image.y,
        width: image.width,
        height: image.height,
        ppem: image.pixels_per_em,
    })
}

/// Where a bitmap glyph's PNG lies in the font file and the image size its
/// PNG header gives, read without decoding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitmapHeader {
    /// Byte offset and length of the PNG in the font data: glyphs that share
    /// one image share these.
    pub offset: usize,
    pub len: usize,
    /// The image size its PNG header gives.
    pub width: u32,
    pub height: u32,
    /// Where the strike places the image, as in [`BitmapGlyph`].
    pub x: i16,
    pub y: i16,
    pub placed: (u16, u16),
    pub ppem: u16,
}

fn raster_of<'a>(
    face: &ttf_parser::Face<'a>,
    glyph: u16,
    ppem: u16,
) -> Option<ttf_parser::RasterGlyphImage<'a>> {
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
    Some(image)
}

/// Most paint operations a COLR glyph may expand to (layers, nested glyphs and
/// paints of every kind, counted as if the paint graph were a tree). Most emoji
/// glyphs use tens of operations; the most detailed flags of a full COLRv1
/// emoji font use about 6,700. How much drawing a glyph takes at its size is
/// bounded separately by the renderer.
pub const COLR_MAX_OPERATIONS: u32 = 16_384;
/// What a `PaintComposite` counts toward [`COLR_MAX_OPERATIONS`]: it paints
/// through two offscreen layers, each as large as what it covers.
pub const COLR_COMPOSITE_COST: u32 = 10;
/// What a sweep gradient counts toward [`COLR_MAX_OPERATIONS`]: it is drawn as
/// wedges into an offscreen layer as large as what it fills.
pub const COLR_SWEEP_COST: u32 = 10;
/// Most paint records the complexity walk of one glyph looks at.
const COLR_MAX_STEPS: u32 = 100_000;
/// Deepest nesting of COLR version 1 paints.
const COLR_MAX_DEPTH: u32 = 64;
/// Most color stops of one gradient: drawing a gradient takes time in
/// proportion to its stops. Color emoji fonts use fewer than 20.
pub const COLR_MAX_STOPS: u16 = 256;
/// Largest bitmap glyph image, per side, in pixels.
pub const MAX_BITMAP_SIDE: u32 = 2048;

fn read_u24(d: &[u8], at: usize) -> Option<usize> {
    let b = d.get(at..at.checked_add(3)?)?;
    Some(((b[0] as usize) << 16) | ((b[1] as usize) << 8) | b[2] as usize)
}

/// Counts the operations of a COLR version 1 paint graph with memoization by
/// paint offset, so shared subgraphs are measured once but counted at every
/// use. Gives up (`None`) on a cycle, a bad offset, an unknown paint format,
/// too deep nesting, too many records or more than [`COLR_MAX_OPERATIONS`].
struct Walk<'a> {
    data: &'a [u8],
    /// Absolute offsets of the base glyph list and the layer list.
    list: usize,
    layers: usize,
    /// `None` while a paint is being measured (a repeat visit is a cycle).
    memo: std::collections::BTreeMap<usize, Option<u32>>,
    steps: u32,
    /// Set when the walk gave up because the glyph is too complex (rather
    /// than unreadable), with why.
    over: Option<Complexity>,
    /// Most operations allowed (exclusive).
    limit: u32,
    /// What a composite and a sweep gradient count.
    composite: u32,
    sweep: u32,
}

/// Adds `c` operations to `total`, flagging `over` at `limit` or more.
fn add_cost(total: &mut u32, c: u32, limit: u32, over: &mut Option<Complexity>) -> Option<()> {
    match total.checked_add(c) {
        Some(t) if t < limit => {
            *total = t;
            Some(())
        }
        _ => {
            *over = Some(Complexity::Operations);
            None
        }
    }
}

impl Walk<'_> {
    fn base_paint(&self, glyph: u16) -> Option<usize> {
        let count = read_u32(self.data, self.list)? as usize;
        let (mut lo, mut hi) = (0usize, count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let rec = self.list.checked_add(4)?.checked_add(mid.checked_mul(6)?)?;
            let g = read_u16(self.data, rec)?;
            match g.cmp(&glyph) {
                std::cmp::Ordering::Equal => {
                    let off = read_u32(self.data, rec + 2)? as usize;
                    return (off != 0).then(|| self.list.checked_add(off)).flatten();
                }
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    fn child(&self, at: usize, field: usize) -> Option<usize> {
        let off = read_u24(self.data, at.checked_add(field)?)?;
        (off != 0).then(|| at.checked_add(off)).flatten()
    }

    fn cost(&mut self, at: usize, depth: u32) -> Option<u32> {
        self.steps += 1;
        if self.steps > COLR_MAX_STEPS {
            self.over = Some(Complexity::Operations);
            return None;
        }
        if depth > COLR_MAX_DEPTH {
            self.over = Some(Complexity::Depth);
            return None;
        }
        match self.memo.get(&at) {
            Some(Some(c)) => return Some(*c),
            Some(None) => return None,
            None => {}
        }
        self.memo.insert(at, None);
        let mut total: u32 = 1;
        let format = *self.data.get(at)?;
        match format {
            1 => {
                let n = *self.data.get(at + 1)? as usize;
                let first = read_u32(self.data, at + 2)? as usize;
                if self.layers == 0 {
                    return None;
                }
                let count = read_u32(self.data, self.layers)? as usize;
                if first.checked_add(n)? > count {
                    return None;
                }
                for i in first..first + n {
                    let off = read_u32(self.data, self.layers + 4 + 4 * i)? as usize;
                    if off == 0 {
                        return None;
                    }
                    let c = self.cost(self.layers.checked_add(off)?, depth + 1)?;
                    add_cost(&mut total, c, self.limit, &mut self.over)?;
                }
            }
            2 | 3 => {}
            4..=9 => {
                // Drawing a gradient takes time in proportion to its stops.
                let line = self.child(at, 1)?;
                if read_u16(self.data, line.checked_add(1)?)? > COLR_MAX_STOPS {
                    self.over = Some(Complexity::Stops);
                    return None;
                }
                if format >= 8 {
                    add_cost(&mut total, self.sweep - 1, self.limit, &mut self.over)?;
                }
            }
            10 | 12..=31 => {
                let c = self.cost(self.child(at, 1)?, depth + 1)?;
                add_cost(&mut total, c, self.limit, &mut self.over)?;
            }
            11 => {
                let glyph = read_u16(self.data, at + 1)?;
                let c = self.cost(self.base_paint(glyph)?, depth + 1)?;
                add_cost(&mut total, c, self.limit, &mut self.over)?;
            }
            32 => {
                add_cost(&mut total, self.composite - 1, self.limit, &mut self.over)?;
                let a = self.cost(self.child(at, 1)?, depth + 1)?;
                add_cost(&mut total, a, self.limit, &mut self.over)?;
                let b = self.cost(self.child(at, 5)?, depth + 1)?;
                add_cost(&mut total, b, self.limit, &mut self.over)?;
            }
            _ => return None,
        }
        self.memo.insert(at, Some(total));
        Some(total)
    }
}

/// Whether the COLR paint of `glyph` stays within [`COLR_MAX_OPERATIONS`] and can
/// be read.
fn colr_check(face: &ttf_parser::Face<'_>, glyph: u16) -> Result<(), ColorProblem> {
    let Some(data) = face.raw_face().table(Tag::from_bytes(b"COLR")) else {
        return Err(ColorProblem::Damaged);
    };
    // `None` when the table cannot be read.
    let within = || -> Option<Result<(), ColorProblem>> {
        if colr_v1_has(face, glyph) {
            let list = read_u32(data, 14)? as usize;
            let layers = read_u32(data, 18)? as usize;
            let mut w = Walk {
                data,
                list,
                layers,
                memo: Default::default(),
                steps: 0,
                over: None,
                limit: COLR_MAX_OPERATIONS,
                composite: COLR_COMPOSITE_COST,
                sweep: COLR_SWEEP_COST,
            };
            let root = w.base_paint(glyph)?;
            return match w.cost(root, 0) {
                Some(_) => Some(Ok(())),
                None => w.over.map(|why| Err(ColorProblem::TooComplex(why))),
            };
        }
        // Version 0: one record per base glyph, with a layer count.
        let count = read_u16(data, 2)? as usize;
        let records = read_u32(data, 4)? as usize;
        let (mut lo, mut hi) = (0usize, count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let rec = records.checked_add(mid.checked_mul(6)?)?;
            let g = read_u16(data, rec)?;
            match g.cmp(&glyph) {
                std::cmp::Ordering::Equal => {
                    let layers = read_u16(data, rec + 4)? as u32;
                    return Some(if 1 + layers < COLR_MAX_OPERATIONS {
                        Ok(())
                    } else {
                        Err(ColorProblem::TooComplex(Complexity::Operations))
                    });
                }
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    };
    within().unwrap_or(Err(ColorProblem::Damaged))?;
    // Within budget: a dry run tells whether the paint can be read.
    struct Nothing;
    impl colr::Painter<'_> for Nothing {
        fn outline_glyph(&mut self, _: GlyphId) {}
        fn paint(&mut self, _: colr::Paint<'_>) {}
        fn push_clip(&mut self) {}
        fn push_clip_box(&mut self, _: colr::ClipBox) {}
        fn pop_clip(&mut self) {}
        fn push_layer(&mut self, _: colr::CompositeMode) {}
        fn pop_layer(&mut self) {}
        fn push_transform(&mut self, _: ttf_parser::Transform) {}
        fn pop_transform(&mut self) {}
    }
    face.paint_color_glyph(
        GlyphId(glyph),
        0,
        ttf_parser::RgbaColor::new(0, 0, 0, 255),
        &mut Nothing,
    )
    .ok_or(ColorProblem::Damaged)
}

/// Whether `png` starts like a PNG image of at most [`MAX_BITMAP_SIDE`] pixels
/// per side (its pixel data is checked when it is decoded).
pub(crate) fn png_check(png: &[u8]) -> Result<(), ColorProblem> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if png.get(..8) != Some(&SIGNATURE[..]) || png.get(12..16) != Some(&b"IHDR"[..]) {
        return Err(ColorProblem::Damaged);
    }
    let (Some(len), Some(w), Some(h)) = (read_u32(png, 8), read_u32(png, 16), read_u32(png, 20))
    else {
        return Err(ColorProblem::Damaged);
    };
    let (Some(&depth), Some(&color)) = (png.get(24), png.get(25)) else {
        return Err(ColorProblem::Damaged);
    };
    let depth_ok = match color {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        _ => false,
    };
    if len != 13 || !depth_ok || w == 0 || h == 0 {
        return Err(ColorProblem::Damaged);
    }
    if w > MAX_BITMAP_SIDE || h > MAX_BITMAP_SIDE {
        return Err(ColorProblem::TooLarge);
    }
    Ok(())
}

/// What makes a COLR glyph too complex to draw at any size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Complexity {
    /// [`COLR_MAX_OPERATIONS`] paint operations or more.
    #[default]
    Operations,
    /// Paints nested more than 64 deep.
    Depth,
    /// A gradient of more than [`COLR_MAX_STOPS`] color stops.
    Stops,
    /// An outline used to fill or clip with too many points (judged by the
    /// renderer).
    Points,
    /// More drawing work than a glyph may take at any size, from its layers
    /// and masks alone (judged by the renderer).
    FixedWork,
}

/// Why a glyph's color data cannot be drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColorProblem {
    /// A COLR paint graph too complex to draw at any size.
    TooComplex(Complexity),
    /// A bitmap larger than [`MAX_BITMAP_SIDE`] pixels on a side.
    TooLarge,
    /// Color data that cannot be read or decoded.
    Damaged,
    /// Drawing the glyph at this many pixels per em (rounded up) would take
    /// more work than the renderer allows; it may be drawn smaller.
    TooMuchWork { px: u32 },
}

/// How `glyph` is drawn at `ppem` pixels per em, or why its color data cannot
/// be drawn: a COLR paint that is too complex or unreadable, or a bitmap that
/// is not a valid PNG of a supported size.
pub(crate) fn glyph_state(
    face: &ttf_parser::Face<'_>,
    glyph: u16,
    ppem: u16,
) -> Result<ColorKind, ColorProblem> {
    if face.is_color_glyph(GlyphId(glyph)) {
        colr_check(face, glyph)?;
        return Ok(if colr_v1_has(face, glyph) {
            ColorKind::Colr1
        } else {
            ColorKind::Colr0
        });
    }
    // The PNG header only: the image is neither copied nor decoded here.
    match raster_of(face, glyph, ppem) {
        Some(image) => {
            png_check(image.data)?;
            Ok(ColorKind::Bitmap {
                strike_ppem: image.pixels_per_em,
            })
        }
        None => Ok(ColorKind::Outline),
    }
}

/// Whether `glyph` draws something at `ppem` pixels per em: valid color data, or
/// else an outline.
pub(crate) fn drawable(face: &ttf_parser::Face<'_>, glyph: u16, ppem: u16) -> bool {
    match glyph_state(face, glyph, ppem) {
        Err(_) => false,
        Ok(ColorKind::Outline) => has_outline(face, glyph),
        Ok(_) => true,
    }
}

fn has_outline(face: &ttf_parser::Face<'_>, glyph: u16) -> bool {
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
    face.outline_glyph(GlyphId(glyph), &mut any).is_some() && any.0
}

impl FontDb {
    /// How `glyph` of `font` is drawn at `ppem` pixels per em (COLR v1, then COLR v0,
    /// then sbix or CBDT PNG bitmaps, else its outline).
    pub fn color_kind(&self, font: FontId, glyph: u16, ppem: f32) -> ColorKind {
        match self.ttf_face(font) {
            Some(face) => glyph_state(&face, glyph, ppem_of(ppem)).unwrap_or(ColorKind::Outline),
            None => ColorKind::Outline,
        }
    }

    /// The PNG bitmap of `glyph` from the strike chosen for `ppem` pixels per em.
    pub fn bitmap(&self, font: FontId, glyph: u16, ppem: f32) -> Option<BitmapGlyph> {
        bitmap_of(&self.ttf_face(font)?, glyph, ppem_of(ppem))
    }

    /// The header of the PNG [`FontDb::bitmap`] gives, without copying or
    /// decoding the image; `None` without one or with a damaged header.
    pub fn bitmap_header(&self, font: FontId, glyph: u16, ppem: f32) -> Option<BitmapHeader> {
        let face = self.ttf_face(font)?;
        let image = raster_of(&face, glyph, ppem_of(ppem))?;
        png_check(image.data).ok()?;
        let base = face.raw_face().data.as_ptr() as usize;
        let at = image.data.as_ptr() as usize;
        Some(BitmapHeader {
            offset: at.checked_sub(base)?,
            len: image.data.len(),
            width: read_u32(image.data, 16)?,
            height: read_u32(image.data, 20)?,
            x: image.x,
            y: image.y,
            placed: (image.width, image.height),
            ppem: image.pixels_per_em,
        })
    }

    /// The pixels per em of every bitmap strike `glyph` is drawn from at
    /// some size from `lo` to `hi` pixels per em, in increasing order (a
    /// strike is chosen for each size: the smallest of at least that size,
    /// else the largest).
    pub fn bitmap_strikes(&self, font: FontId, glyph: u16, lo: f32, hi: f32) -> Vec<u16> {
        let Some(face) = self.ttf_face(font) else {
            return Vec::new();
        };
        let (mut p, hi) = (ppem_of(lo), ppem_of(hi));
        let mut out: Vec<u16> = Vec::new();
        // One step per strike, so a font's few strikes bound the loop.
        for _ in 0..256 {
            let Some(image) = raster_of(&face, glyph, p) else {
                // No image at this size: try the next strike up, if any.
                match p.checked_add(1) {
                    Some(n) if n <= hi && out.len() < 256 => {
                        p = n;
                        continue;
                    }
                    _ => break,
                }
            };
            let s = image.pixels_per_em;
            if !out.contains(&s) {
                out.push(s);
            }
            // Every larger size picks the same strike once none is larger.
            if s < p || s >= hi {
                break;
            }
            p = s + 1;
        }
        out.sort_unstable();
        out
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
        if !face.is_color_glyph(GlyphId(glyph)) || colr_check(&face, glyph).is_err() {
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

#[cfg(test)]
mod measure {
    use super::*;

    /// Prints the cost distribution of every COLR glyph of the font at
    /// `FASTFRAMES_COLR_FONT` (a local measurement; no font is checked in).
    #[test]
    #[ignore]
    fn colr_cost_distribution() {
        let Ok(path) = std::env::var("FASTFRAMES_COLR_FONT") else {
            println!("set FASTFRAMES_COLR_FONT to a font path");
            return;
        };
        let data = std::fs::read(&path).expect("font reads");
        let face = ttf_parser::Face::parse(&data, 0).expect("font parses");
        let colr = face.raw_face().table(Tag::from_bytes(b"COLR")).unwrap();
        let list = read_u32(colr, 14).unwrap() as usize;
        let layers = read_u32(colr, 18).unwrap() as usize;
        let mut costs: Vec<(u32, u16)> = Vec::new();
        let mut refused = Vec::new();
        let walk = |g: u16, composite: u32, sweep: u32| {
            let mut w = Walk {
                data: colr,
                list,
                layers,
                memo: Default::default(),
                steps: 0,
                over: None,
                limit: u32::MAX,
                composite,
                sweep,
            };
            let root = w.base_paint(g).unwrap();
            (w.cost(root, 0), w.over)
        };
        let mut plain = std::collections::BTreeMap::new();
        for g in 0..face.number_of_glyphs() {
            if !colr_v1_has(&face, g) {
                continue;
            }
            match walk(g, COLR_COMPOSITE_COST, COLR_SWEEP_COST) {
                (Some(c), _) => costs.push((c, g)),
                (None, over) => refused.push((g, over)),
            }
            let ops = walk(g, 1, 1).0.unwrap_or(0);
            let comps = (walk(g, 2, 1).0.unwrap_or(0) - ops) as i64;
            let sweeps = (walk(g, 1, 2).0.unwrap_or(0) - ops) as i64;
            plain.insert(g, (ops, comps, sweeps));
        }
        costs.sort();
        let n = costs.len();
        let pct = |p: usize| costs[(n - 1) * p / 100].0;
        println!(
            "{n} glyphs measured, {} refused {:?}",
            refused.len(),
            refused
        );
        println!(
            "p50 {} p90 {} p99 {} max {}",
            pct(50),
            pct(90),
            pct(99),
            pct(100)
        );
        for (c, g) in costs.iter().rev().take(20) {
            let (ops, comps, sweeps) = plain[g];
            println!("glyph {g}: {c} ({ops} paints, {comps} composites, {sweeps} sweeps)");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Why a paint graph is too complex is kept: a chain of paints nested
    /// deeper than allowed is `Depth`, a gradient of too many stops `Stops`.
    #[test]
    fn walks_name_why_a_glyph_is_too_complex() {
        let walk = |data: &[u8]| {
            let mut w = Walk {
                data,
                list: 0,
                layers: 0,
                memo: Default::default(),
                steps: 0,
                over: None,
                limit: COLR_MAX_OPERATIONS,
                composite: COLR_COMPOSITE_COST,
                sweep: COLR_SWEEP_COST,
            };
            (w.cost(0, 0), w.over)
        };
        // PaintGlyph (format 10, child 6 bytes on, glyph 0) nested `n` deep
        // around a solid fill.
        let chain = |n: usize| {
            let mut d = Vec::new();
            for _ in 0..n {
                d.extend_from_slice(&[10, 0, 0, 6, 0, 0]);
            }
            d.extend_from_slice(&[2, 0, 0, 0x40, 0]);
            d
        };
        assert_eq!(walk(&chain(COLR_MAX_DEPTH as usize)), (Some(65), None));
        assert_eq!(walk(&chain(100)), (None, Some(Complexity::Depth)));
        // A radial gradient (format 6) whose color line starts 16 bytes on.
        let radial = |stops: u16| {
            let mut d = vec![6, 0, 0, 16];
            d.extend_from_slice(&[0; 12]);
            d.push(0);
            d.extend_from_slice(&stops.to_be_bytes());
            d.extend(std::iter::repeat_n(0, 6 * stops as usize));
            d
        };
        assert_eq!(walk(&radial(COLR_MAX_STOPS)), (Some(1), None));
        assert_eq!(
            walk(&radial(COLR_MAX_STOPS + 1)),
            (None, Some(Complexity::Stops))
        );
    }
}
