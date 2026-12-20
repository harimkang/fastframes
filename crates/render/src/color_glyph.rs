//! Color glyphs: COLR paint graphs drawn with tiny-skia and PNG bitmap glyphs
//! (sbix, CBDT) drawn with bilinear filtering.
//!
//! A color glyph is painted into its own pixmap over its device bounds, so its
//! layers composite among themselves and the glyph's opacity applies once.

use std::sync::Arc;

use fastframes_text::{
    ColorKind, ColrComposite, ColrPaint, ColrSink, Extend, FontDb, FontId, Stop, MAX_BITMAP_SIDE,
};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, IntSize, LinearGradient, Mask, Paint,
    Path, PathBuilder, Pixmap, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode,
    Transform,
};

use crate::text_prep::TextEngine;

/// Most offscreen COLR layers open at once; deeper layers paint in place.
pub(crate) const MAX_LAYERS: usize = 16;
/// Most nested COLR clips; deeper clips are ignored.
pub(crate) const MAX_CLIPS: usize = 16;
/// Most estimated work of a COLR glyph, in ems squared ([`ColorInfo::work`]):
/// a glyph over it is not drawn and counts as missing. The most detailed glyphs
/// of a full COLRv1 emoji font measure about 72; at 900 pixels per em this
/// budget is about 130 million weighted pixels.
pub(crate) const MAX_WORK: f32 = 160.0;
/// Most outline points a COLR glyph may transform and rasterize over all its
/// paints and clips ([`ColorInfo::points`]); the most detailed glyphs of a full
/// COLRv1 emoji font use about 161,000.
pub(crate) const MAX_POINTS: u64 = 400_000;
/// Wedges of the sweep gradient approximation.
const SWEEP_WEDGES: usize = 64;

fn flip() -> Transform {
    Transform::from_scale(1.0, -1.0)
}

fn row(t: [f32; 6]) -> Transform {
    Transform::from_row(t[0], t[1], t[2], t[3], t[4], t[5])
}

fn rgba(c: [u8; 4], opacity: f32) -> Color {
    let a = (c[3] as f32 / 255.0 * opacity).clamp(0.0, 1.0);
    Color::from_rgba(
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        a,
    )
    .unwrap_or(Color::TRANSPARENT)
}

/// Collects the bounds (y up) and layer glyphs of a COLR glyph.
struct Measure<'a> {
    db: &'a FontDb,
    font: FontId,
    transforms: Vec<Transform>,
    outline: Option<(u16, Transform)>,
    /// Bounds (font units, y up, transformed) of the open clips; `None` for a
    /// clip without a known region.
    clips: Vec<Option<[f32; 4]>>,
    bounds: Option<[f32; 4]>,
    layers: Vec<u16>,
    /// What each layer covers, in `push_layer` order.
    layer_bounds: Vec<Option<[f32; 4]>>,
    /// Indices into `layer_bounds` of the open layers, with their blend modes
    /// and ids.
    open: Vec<(usize, ColrComposite, u64)>,
    /// Per open clip: a unique id and whether it is a glyph clip.
    clip_ids: Vec<(u64, bool)>,
    next_id: u64,
    /// The clip mask the drawing would have made last (see `Canvas::mask_key`).
    last_mask: Option<(u64, u64)>,
    /// Outline bounds by glyph (font units, y up, untransformed).
    boxes: std::collections::HashMap<u16, Option<([f32; 4], u64)>>,
    /// Outline points transformed and rasterized, over all paints and clips.
    points: u64,
    /// Estimated pixel work in font units squared (see [`ColorInfo::work`]),
    /// and the part that scales with the whole glyph's area (in glyph areas).
    work: f64,
    glyph_areas: f64,
}

/// What filling a pixel costs, relative to a solid fill.
fn paint_weight(p: &ColrPaint) -> f64 {
    match p {
        ColrPaint::Solid(_) => 1.0,
        ColrPaint::Linear { .. } | ColrPaint::Radial { .. } => 2.0,
        // An offscreen layer, its wedges and the fill through the outline.
        ColrPaint::Sweep { .. } => 4.0,
    }
}

fn area(r: [f32; 4]) -> f64 {
    if r[2] > r[0] && r[3] > r[1] {
        (r[2] - r[0]) as f64 * (r[3] - r[1]) as f64
    } else {
        0.0
    }
}

fn union(a: Option<[f32; 4]>, r: [f32; 4]) -> [f32; 4] {
    match a {
        Some(a) => [
            a[0].min(r[0]),
            a[1].min(r[1]),
            a[2].max(r[2]),
            a[3].max(r[3]),
        ],
        None => r,
    }
}

impl Measure<'_> {
    fn current(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    /// Opens a clip (`glyph` for a glyph clip, else a clip box).
    fn open_clip(&mut self, clip: Option<[f32; 4]>, glyph: bool) {
        self.next_id += 1;
        self.clip_ids.push((self.next_id, glyph));
        self.clips.push(clip);
    }

    /// A paint inside clips other than its own glyph's needs a mask of those
    /// clips, the size of the surface; drawing makes a new one when they
    /// change. Counted as a whole glyph area each.
    fn mask_work(&mut self) {
        let skip = self.outline.is_some() && self.clip_ids.last().is_some_and(|c| c.1);
        let n = self.clip_ids.len() - usize::from(skip);
        if n == 0 {
            return;
        }
        let key = (self.open.last().map_or(0, |o| o.2), self.clip_ids[n - 1].0);
        if self.last_mask != Some(key) {
            self.last_mask = Some(key);
            // The mask, and the clip outlines rasterized into it.
            self.glyph_areas += 1.0;
            for c in self.clips[..n].iter().flatten() {
                self.work += area(*c);
            }
        }
    }

    /// Adds `r` (transformed) to the bounds; it is filled with a paint of
    /// `weight`. Clips do not reduce the work: an outline is rasterized over
    /// its whole bounds and only then masked.
    fn add_rect(&mut self, r: [f32; 4], weight: f64) {
        self.bounds = Some(union(self.bounds, r));
        if let Some(&(i, ..)) = self.open.last() {
            self.layer_bounds[i] = Some(union(self.layer_bounds[i], r));
        }
        self.work += weight * area(r);
    }

    /// Bounds of the outline of `glyph` (font units, y up, untransformed),
    /// counting its points as used once more.
    fn outline_box(&mut self, glyph: u16) -> Option<[f32; 4]> {
        let (db, font) = (self.db, self.font);
        let (b, points) = (*self.boxes.entry(glyph).or_insert_with(|| {
            let mut b = BoxSink([0.0; 4], false, 0);
            (db.outline(font, glyph, &mut b) && b.1).then_some((b.0, b.2))
        }))?;
        self.points += points;
        Some(b)
    }
}

/// Bounds, whether any point was seen, and the number of points.
struct BoxSink([f32; 4], bool, u64);

impl fastframes_text::OutlineSink for BoxSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.point(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.point(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.point(x1, y1);
        self.point(x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.point(x1, y1);
        self.point(x2, y2);
        self.point(x, y);
    }
    fn close(&mut self) {}
}

impl BoxSink {
    fn point(&mut self, x: f32, y: f32) {
        self.2 += 1;
        if !self.1 {
            self.0 = [x, y, x, y];
            self.1 = true;
        } else {
            self.0 = [
                self.0[0].min(x),
                self.0[1].min(y),
                self.0[2].max(x),
                self.0[3].max(y),
            ];
        }
    }
}

impl ColrSink for Measure<'_> {
    fn outline_glyph(&mut self, glyph: u16) {
        self.outline = Some((glyph, self.current()));
        if !self.layers.contains(&glyph) {
            self.layers.push(glyph);
        }
    }
    fn paint(&mut self, p: ColrPaint) {
        let weight = paint_weight(&p);
        self.mask_work();
        if let Some((g, t)) = self.outline {
            if let Some(b) = self.outline_box(g) {
                let r = crate::layout::rect_bounds(&t, b[0], b[1], b[2] - b[0], b[3] - b[1]);
                self.add_rect(r, weight);
            }
        } else if let Some(b) = self.clips.iter().rev().find_map(|c| *c) {
            // A paint without its own glyph fills the innermost known clip.
            self.add_rect(b, weight);
        }
    }
    fn push_clip(&mut self) {
        let clip = self.outline.and_then(|(g, t)| {
            let b = self.outline_box(g)?;
            Some(crate::layout::rect_bounds(
                &t,
                b[0],
                b[1],
                b[2] - b[0],
                b[3] - b[1],
            ))
        });
        self.open_clip(clip, true);
    }
    fn push_clip_box(&mut self, b: [f32; 4]) {
        let t = self.current();
        let r = crate::layout::rect_bounds(&t, b[0], b[1], b[2] - b[0], b[3] - b[1]);
        self.open_clip(Some(r), false);
    }
    fn pop_clip(&mut self) {
        self.clips.pop();
        self.clip_ids.pop();
        self.outline = None;
    }
    fn push_layer(&mut self, mode: ColrComposite) {
        self.next_id += 1;
        self.open
            .push((self.layer_bounds.len(), mode, self.next_id));
        self.layer_bounds.push(None);
    }
    fn pop_layer(&mut self) {
        if let Some((i, mode, _)) = self.open.pop() {
            // Allocating, clearing and compositing the layer.
            if unbounded(mode) {
                self.glyph_areas += 3.0;
            } else if let Some(b) = self.layer_bounds[i] {
                self.work += 3.0 * area(b);
            }
            if let (Some(&(parent, ..)), Some(b)) = (self.open.last(), self.layer_bounds[i]) {
                self.layer_bounds[parent] = Some(union(self.layer_bounds[parent], b));
            }
        }
    }
    fn push_transform(&mut self, t: [f32; 6]) {
        let next = self.current().pre_concat(row(t));
        self.transforms.push(next);
    }
    fn pop_transform(&mut self) {
        self.transforms.pop();
    }
}

/// What measuring a color glyph found.
#[derive(Clone, Debug, Default)]
pub(crate) struct ColorInfo {
    /// `[x0, y0, x1, y1]`, font units, y down.
    pub bounds: Option<[f32; 4]>,
    /// Glyphs whose outlines COLR paints use.
    pub outlines: Vec<u16>,
    /// What each COLR layer covers, in `push_layer` order (font units, y up).
    pub layers: Vec<Option<[f32; 4]>>,
    /// Estimated pixel work of drawing the glyph, in ems squared: pixels
    /// filled, cleared or composited, weighted by what they cost, for a glyph
    /// one pixel per em. At `s` pixels per em it is `work * s * s` pixels.
    pub work: f32,
    /// Outline points transformed and rasterized while drawing, whatever the
    /// size.
    pub points: u64,
}

impl ColorInfo {
    /// Whether drawing the glyph stays within [`MAX_WORK`] and [`MAX_POINTS`].
    pub fn drawable(&self) -> bool {
        self.work <= MAX_WORK && self.points <= MAX_POINTS
    }
}

/// Measures a color glyph drawn as `kind`.
pub(crate) fn measure(db: &FontDb, font: FontId, glyph: u16, kind: ColorKind) -> ColorInfo {
    match kind {
        ColorKind::Outline => ColorInfo::default(),
        ColorKind::Colr0 | ColorKind::Colr1 => {
            let mut m = Measure {
                db,
                font,
                transforms: Vec::new(),
                outline: None,
                clips: Vec::new(),
                bounds: None,
                layers: Vec::new(),
                layer_bounds: Vec::new(),
                open: Vec::new(),
                boxes: Default::default(),
                points: 0,
                clip_ids: Vec::new(),
                next_id: 0,
                last_mask: None,
                work: 0.0,
                glyph_areas: 0.0,
            };
            if !db.paint_colr(font, glyph, [0, 0, 0, 255], &mut m) {
                return ColorInfo::default();
            }
            let upem = (db.units_per_em(font) as f64).max(1.0);
            let whole = m.bounds.map_or(0.0, area);
            let work = (m.work + m.glyph_areas * whole) / (upem * upem);
            ColorInfo {
                // y up to y down.
                bounds: m.bounds.map(|b| [b[0], -b[3], b[2], -b[1]]),
                outlines: m.layers,
                layers: m.layer_bounds,
                work: work as f32,
                points: m.points,
            }
        }
        ColorKind::Bitmap { strike_ppem } => {
            let Some(b) = db.bitmap(font, glyph, strike_ppem as f32) else {
                return ColorInfo::default();
            };
            let upem = db.units_per_em(font) as f32;
            let u = upem / b.ppem.max(1) as f32;
            // Room for bilinear filtering at the edges.
            let pad = upem * 0.02;
            let x0 = b.x as f32 * u;
            let x1 = (b.x as f32 + b.width as f32) * u;
            let y0 = -(b.y as f32 + b.height as f32) * u;
            let y1 = -(b.y as f32) * u;
            let bounds = [x0 - pad, y0 - pad, x1 + pad, y1 + pad];
            ColorInfo {
                bounds: Some(bounds),
                // One filtered draw of the image.
                work: (2.0 * area(bounds) / (upem as f64 * upem as f64)) as f32,
                ..ColorInfo::default()
            }
        }
    }
}

/// Color glyphs already rasterized during one draw of a text leaf, for reuse by
/// later occurrences that differ only by a whole-pixel offset.
#[derive(Default)]
pub(crate) struct Rasters {
    map: std::collections::HashMap<RasterKey, Option<Pixmap>>,
    bytes: usize,
}

/// Most bytes of rasterized color glyphs kept for reuse in one leaf draw.
const RASTER_BYTES: usize = 32 << 20;

/// What a raster depends on: the glyph, how it is drawn, the foreground color,
/// the transform from font units to the raster (bits), and the raster size.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RasterKey {
    font: u32,
    glyph: u16,
    kind: ColorKind,
    foreground: [u8; 4],
    local: [u32; 6],
    size: (u32, u32),
}

/// Draws the color glyph `glyph` of `font` with the transform `ts` (font units,
/// y down, to `pm`) and `opacity`. `foreground` is the text color, used by COLR
/// palette index 0xFFFF. A glyph that lies wholly inside `pm` is rasterized once
/// per (glyph, color, transform up to a whole-pixel offset) in `rasters`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    engine: &TextEngine,
    pm: &mut Pixmap,
    font: FontId,
    glyph: u16,
    kind: ColorKind,
    ts: Transform,
    foreground: [u8; 4],
    opacity: f32,
    rasters: &mut Rasters,
) {
    if opacity <= 0.0 || kind == ColorKind::Outline {
        return;
    }
    let Some(b) = engine.glyph_bounds(font, glyph, kind) else {
        return;
    };
    let r = crate::layout::rect_bounds(&ts, b[0], b[1], b[2] - b[0], b[3] - b[1]);
    if !r.iter().all(|v| v.is_finite()) {
        return;
    }
    // The device rectangle of the glyph, and that rectangle clipped to the target.
    let full = [
        r[0].floor() - 1.0,
        r[1].floor() - 1.0,
        r[2].ceil() + 1.0,
        r[3].ceil() + 1.0,
    ];
    let (pw, ph) = (pm.width() as f32, pm.height() as f32);
    let x0 = full[0].max(0.0);
    let y0 = full[1].max(0.0);
    let x1 = full[2].min(pw);
    let y1 = full[3].min(ph);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let local = Transform::from_translate(-x0, -y0).pre_concat(ts);
    let inside = full[0] >= 0.0 && full[1] >= 0.0 && full[2] <= pw && full[3] <= ph;
    let key = RasterKey {
        font: font.0,
        glyph,
        kind,
        foreground,
        local: [local.sx, local.kx, local.ky, local.sy, local.tx, local.ty].map(f32::to_bits),
        size: (w, h),
    };
    let fresh;
    let raster: &Pixmap = match inside.then(|| rasters.map.get(&key)).flatten() {
        Some(Some(p)) => p,
        Some(None) => return,
        None => {
            fresh = rasterize(engine, font, glyph, kind, local, foreground, w, h);
            if inside && rasters.bytes + (w * h * 4) as usize <= RASTER_BYTES {
                rasters.bytes += (w * h * 4) as usize;
                rasters.map.insert(key, fresh.clone());
            }
            match &fresh {
                Some(p) => p,
                None => return,
            }
        }
    };
    let paint = PixmapPaint {
        opacity,
        ..PixmapPaint::default()
    };
    pm.draw_pixmap(
        x0 as i32,
        y0 as i32,
        raster.as_ref(),
        &paint,
        Transform::identity(),
        None,
    );
}

/// Paints a color glyph into a new `w` x `h` pixmap with `local` (font units, y
/// down, to the pixmap).
#[allow(clippy::too_many_arguments)]
fn rasterize(
    engine: &TextEngine,
    font: FontId,
    glyph: u16,
    kind: ColorKind,
    local: Transform,
    foreground: [u8; 4],
    w: u32,
    h: u32,
) -> Option<Pixmap> {
    let mut glyph_pm = Pixmap::new(w, h)?;
    match kind {
        ColorKind::Outline => return None,
        ColorKind::Colr0 | ColorKind::Colr1 => {
            let upem = engine.units_per_em(font);
            let outline = |g: u16| engine.glyph(font, g).map(|p| p.into_owned());
            let measured;
            let info: &ColorInfo = match engine.color_info(font, glyph, kind) {
                Some(i) => i,
                None => {
                    measured = measure(&engine.db, font, glyph, kind);
                    &measured
                }
            };
            // Preparing reports such a glyph; a layout made later is guarded
            // here.
            if !info.drawable() {
                return None;
            }
            let layers = info.layers.as_slice();
            let mut canvas = Canvas {
                glyph: &outline,
                base: local.pre_concat(flip()),
                transforms: Vec::new(),
                outline: Outline::Unset,
                serial: 0,
                clips: Vec::new(),
                layers: Vec::new(),
                layer_bounds: layers,
                next_layer: 0,
                skipped_layers: 0,
                target: &mut glyph_pm,
                reach: upem * 4.0,
                mask: None,
                clip_ids: Vec::new(),
                next_id: 0,
            };
            engine.db.paint_colr(font, glyph, foreground, &mut canvas);
        }
        ColorKind::Bitmap { strike_ppem } => {
            draw_bitmap(engine, &mut glyph_pm, font, glyph, strike_ppem, local)
        }
    }
    Some(glyph_pm)
}

/// A decoded bitmap glyph: its image (premultiplied) and placement.
#[derive(Debug)]
pub(crate) struct Bitmap {
    pub image: Pixmap,
    /// Bottom-left corner of the image from the glyph origin, strike pixels, y up.
    pub x: i16,
    pub y: i16,
    pub ppem: u16,
}

/// Decodes the bitmap of `glyph` from the strike of `strike` pixels per em;
/// `None` when it is not a PNG the decoder accepts within the size limits.
pub(crate) fn load_bitmap(db: &FontDb, font: FontId, glyph: u16, strike: u16) -> Option<Bitmap> {
    let b = db.bitmap(font, glyph, strike as f32)?;
    Some(Bitmap {
        image: decode_png(&b.png)?,
        x: b.x,
        y: b.y,
        ppem: b.ppem,
    })
}

/// Draws the PNG bitmap of `glyph` from the strike the layout chose.
fn draw_bitmap(
    engine: &TextEngine,
    pm: &mut Pixmap,
    font: FontId,
    glyph: u16,
    strike: u16,
    ts: Transform,
) {
    let upem = engine.units_per_em(font);
    let loaded;
    let b: &Bitmap = match engine.bitmap(font, glyph, strike) {
        Some(b) => b,
        None => match load_bitmap(&engine.db, font, glyph, strike) {
            Some(b) => {
                loaded = Arc::new(b);
                &loaded
            }
            None => return,
        },
    };
    let img = &b.image;
    let u = upem / b.ppem.max(1) as f32;
    let h = img.height() as f32;
    let place = ts
        .pre_translate(b.x as f32 * u, -(b.y as f32 + h) * u)
        .pre_scale(u, u);
    let paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };
    pm.draw_pixmap(0, 0, img.as_ref(), &paint, place, None);
}

/// Decodes a PNG into a premultiplied pixmap.
fn decode_png(data: &[u8]) -> Option<Pixmap> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    dec.set_limits(png::Limits {
        bytes: (MAX_BITMAP_SIDE * MAX_BITMAP_SIDE * 4) as usize,
    });
    let mut reader = dec.read_info().ok()?;
    let (w, h) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if w == 0 || h == 0 || w > MAX_BITMAP_SIDE || h > MAX_BITMAP_SIDE {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let (color, _) = reader.output_color_type();
    let n = (frame.width * frame.height) as usize;
    let mut out = Vec::with_capacity(n * 4);
    for i in 0..n {
        let (r, g, b, a) = match color {
            png::ColorType::Rgba => {
                let p = buf.get(i * 4..i * 4 + 4)?;
                (p[0], p[1], p[2], p[3])
            }
            png::ColorType::Rgb => {
                let p = buf.get(i * 3..i * 3 + 3)?;
                (p[0], p[1], p[2], 255)
            }
            png::ColorType::GrayscaleAlpha => {
                let p = buf.get(i * 2..i * 2 + 2)?;
                (p[0], p[0], p[0], p[1])
            }
            png::ColorType::Grayscale => {
                let v = *buf.get(i)?;
                (v, v, v, 255)
            }
            png::ColorType::Indexed => return None,
        };
        let pm = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
        out.extend_from_slice(&[pm(r), pm(g), pm(b), a]);
    }
    Pixmap::from_vec(out, IntSize::from_wh(frame.width, frame.height)?)
}

/// The outline COLR paints fill and clips use.
#[derive(Clone)]
enum Outline {
    /// None set yet: a paint fills the current clip.
    Unset,
    /// A glyph without an outline: paints fill nothing.
    Empty,
    /// Font units, y down, the COLR transform it was set under and its serial
    /// number (which `outline_glyph` call set it).
    Path(Path, Transform, u32),
}

/// An open clip. Masks are only made when a paint needs them.
enum Clip {
    /// An invalid clip box, a glyph clip with no outline set, or a clip past
    /// `MAX_CLIPS`: it does not clip.
    Ignored,
    /// A glyph without an outline: nothing inside is painted.
    Nothing,
    /// `path` and its bounds `rect` in target pixels. `serial` is the outline
    /// serial for a glyph clip, `None` for a clip box.
    Path {
        path: Path,
        rect: [f32; 4],
        serial: Option<u32>,
    },
}

/// A pixmap paints go to: the target or an offscreen layer covering the
/// rectangle at `(x, y)` (target pixels) of its size. `pm` is `None` when the
/// layer covers nothing.
struct Surface {
    pm: Option<Pixmap>,
    x: i32,
    y: i32,
    mode: ColrComposite,
    /// Unique per layer, for mask reuse.
    id: u64,
}

/// Paints COLR operations into a pixmap.
struct Canvas<'a> {
    /// The outline of a glyph of the font (font units, y down).
    glyph: &'a dyn Fn(u16) -> Option<Path>,
    /// Font units, y up, to target pixels.
    base: Transform,
    /// Nested COLR transforms (font units, y up); empty is the identity.
    transforms: Vec<Transform>,
    outline: Outline,
    serial: u32,
    clips: Vec<Clip>,
    /// Open offscreen layers, innermost last.
    layers: Vec<Surface>,
    /// What each layer covers, in `push_layer` order (font units, y up), from
    /// [`measure`]; a missing entry covers the layer below.
    layer_bounds: &'a [Option<[f32; 4]>],
    next_layer: usize,
    skipped_layers: usize,
    target: &'a mut Pixmap,
    /// Radius of the sweep wedges, in font units.
    reach: f32,
    /// The last clip mask made, keyed by [`Canvas::mask_key`].
    mask: Option<((u64, u64), Mask)>,
    /// Ids of the open clips (parallel to `clips`), unique per push, so a
    /// clip stack prefix is named by the id of its last clip.
    clip_ids: Vec<u64>,
    next_id: u64,
}

/// Blend modes that change the destination where the source is transparent,
/// so their layer must cover everything below it.
fn unbounded(mode: ColrComposite) -> bool {
    use ColrComposite as C;
    matches!(
        mode,
        C::Clear | C::Source | C::SourceIn | C::DestinationIn | C::SourceOut | C::DestinationAtop
    )
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

fn is_empty(r: [f32; 4]) -> bool {
    !(r[2] > r[0] && r[3] > r[1])
}

impl Canvas<'_> {
    fn current(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    /// Origin and size of the surface paints go to now.
    fn surface_rect(&self) -> (i32, i32, u32, u32, bool) {
        match self.layers.last() {
            Some(s) => match &s.pm {
                Some(pm) => (s.x, s.y, pm.width(), pm.height(), true),
                None => (s.x, s.y, 0, 0, false),
            },
            None => (0, 0, self.target.width(), self.target.height(), true),
        }
    }

    /// Target pixels to the current surface.
    fn to_surface(&self) -> Transform {
        let (x, y, ..) = self.surface_rect();
        Transform::from_translate(-x as f32, -y as f32)
    }

    /// The device transform of an outline path (stored y down).
    fn outline_ts(&self, t: &Transform) -> Transform {
        self.base.pre_concat(*t).pre_concat(flip())
    }

    /// The intersection of the rectangles of all open clips, in target pixels;
    /// `None` when a clip lets nothing through.
    fn clip_rect(&self) -> Option<[f32; 4]> {
        let mut r = [
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::INFINITY,
        ];
        for c in &self.clips {
            match c {
                Clip::Ignored => {}
                Clip::Nothing => return None,
                Clip::Path { rect, .. } => r = intersect(r, *rect),
            }
        }
        (!is_empty(r)).then_some(r)
    }

    fn push(&mut self, clip: Clip) {
        let active = self
            .clips
            .iter()
            .filter(|c| matches!(c, Clip::Path { .. }))
            .count();
        let clip = match clip {
            Clip::Path { .. } if active >= MAX_CLIPS => Clip::Ignored,
            c => c,
        };
        self.clips.push(clip);
        self.next_id += 1;
        self.clip_ids.push(self.next_id);
    }

    /// What the mask of the open clips (without the innermost when
    /// `skip_last`) depends on: the surface and the clip stack prefix. A
    /// prefix stays the same while its last clip is open, so later paints
    /// under the same outer clips reuse the mask.
    fn mask_key(&self, skip_last: bool) -> (u64, u64) {
        let n = self.clips.len() - usize::from(skip_last);
        let prefix = if n == 0 { 0 } else { self.clip_ids[n - 1] };
        let surface = self.layers.last().map_or(0, |s| s.id);
        (surface, prefix)
    }

    /// The mask of the open clips for the current surface, leaving out the
    /// innermost clip when `skip_last` (the outline being filled is that clip).
    fn clip_mask(&mut self, skip_last: bool) -> Option<&Mask> {
        let n = self.clips.len() - usize::from(skip_last);
        if !self.clips[..n]
            .iter()
            .any(|c| matches!(c, Clip::Path { .. }))
        {
            return None;
        }
        let key = self.mask_key(skip_last);
        let fresh = matches!(&self.mask, Some((k, _)) if *k == key);
        if !fresh {
            let (_, _, w, h, _) = self.surface_rect();
            let ts = self.to_surface();
            let mut mask: Option<Mask> = None;
            for c in &self.clips[..n] {
                let Clip::Path { path, .. } = c else {
                    continue;
                };
                match &mut mask {
                    Some(m) => m.intersect_path(path, FillRule::Winding, true, ts),
                    None => {
                        let mut m = Mask::new(w, h)?;
                        m.fill_path(path, FillRule::Winding, true, ts);
                        mask = Some(m);
                    }
                }
            }
            self.mask = Some((key, mask?));
        }
        self.mask.as_ref().map(|(_, m)| m)
    }

    fn fill(&mut self, shader: Shader<'_>) {
        let (sx, sy, w, h, live) = self.surface_rect();
        if !live {
            return;
        }
        let Some(clip) = self.clip_rect() else {
            return;
        };
        let surface = [
            sx as f32,
            sy as f32,
            (sx + w as i32) as f32,
            (sy + h as i32) as f32,
        ];
        let region = intersect(clip, surface);
        if is_empty(region) {
            return;
        }
        let (path, skip_last) = match &self.outline {
            Outline::Path(p, t, serial) => {
                // A glyph clip on the outline being filled clips nothing more.
                let skip = matches!(self.clips.last(), Some(Clip::Path { serial: Some(s), .. }) if s == serial);
                let ts = self.to_surface().pre_concat(self.outline_ts(t));
                (p.clone().transform(ts), skip)
            }
            Outline::Empty => return,
            Outline::Unset => {
                if !self.clips.iter().any(|c| matches!(c, Clip::Path { .. })) {
                    // Nothing bounds the paint.
                    return;
                }
                (None, false)
            }
        };
        if matches!(self.outline, Outline::Path(..)) && path.is_none() {
            return;
        }
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        let rect = Rect::from_ltrb(
            region[0] - sx as f32,
            region[1] - sy as f32,
            region[2] - sx as f32,
            region[3] - sy as f32,
        );
        // Borrow the mask and the surface apart.
        self.clip_mask(skip_last);
        let key = self.mask_key(skip_last);
        let mask = match &self.mask {
            Some((k, m)) if *k == key => {
                let needed = self.clips[..self.clips.len() - usize::from(skip_last)]
                    .iter()
                    .any(|c| matches!(c, Clip::Path { .. }));
                needed.then_some(m)
            }
            _ => None,
        };
        let pm = match self.layers.last_mut() {
            Some(s) => match s.pm.as_mut() {
                Some(pm) => pm,
                None => return,
            },
            None => &mut *self.target,
        };
        match path {
            // The path is already in surface pixels: a fill transform would also
            // move the shader, whose transform is final.
            Some(p) => pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), mask),
            None => {
                if let Some(r) = rect {
                    pm.fill_rect(r, &paint, Transform::identity(), mask);
                }
            }
        }
    }

    /// Fills the current outline with a sweep gradient approximated by
    /// `SWEEP_WEDGES` solid wedges around `center`, each the color at its middle
    /// angle.
    fn sweep(&mut self, center: [f32; 2], start: f32, end: f32, extend: Extend, stops: &[Stop]) {
        let (sx, sy, w, h, live) = self.surface_rect();
        if !live {
            return;
        }
        // The wedges only need to cover what the fill can reach: the surface,
        // within the open clips and the outline's bounds (target pixels).
        let Some(clip) = self.clip_rect() else {
            return;
        };
        let surface = [
            sx as f32,
            sy as f32,
            (sx + w as i32) as f32,
            (sy + h as i32) as f32,
        ];
        let mut region = intersect(clip, surface);
        match &self.outline {
            Outline::Path(p, t, _) => {
                let Some(d) = p.clone().transform(self.outline_ts(t)) else {
                    return;
                };
                let b = d.bounds();
                // One pixel more for anti-aliasing.
                region = intersect(
                    region,
                    [
                        b.left() - 1.0,
                        b.top() - 1.0,
                        b.right() + 1.0,
                        b.bottom() + 1.0,
                    ],
                );
            }
            Outline::Empty => return,
            Outline::Unset => {}
        }
        if is_empty(region) {
            return;
        }
        // Whole pixels, so the wedges land on the same pixels as on the surface.
        let (x0, y0) = (region[0].floor(), region[1].floor());
        let (x1, y1) = (region[2].ceil(), region[3].ceil());
        let Some(mut layer) = Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32) else {
            return;
        };
        let ts = Transform::from_translate(-x0, -y0)
            .pre_concat(self.base)
            .pre_concat(self.current());
        let step = 360.0 / SWEEP_WEDGES as f32;
        let at = |a: f32| {
            let r = a.to_radians();
            (
                center[0] + self.reach * libm::cosf(r),
                center[1] + self.reach * libm::sinf(r),
            )
        };
        for k in 0..SWEEP_WEDGES {
            let a0 = k as f32 * step;
            let mid = a0 + step / 2.0;
            let t = if end != start {
                (mid - start) / (end - start)
            } else {
                0.0
            };
            let (x0, y0) = at(a0);
            let (x1, y1) = at(a0 + step);
            let mut pb = PathBuilder::new();
            pb.move_to(center[0], center[1]);
            pb.line_to(x0, y0);
            pb.line_to(x1, y1);
            pb.close();
            let Some(path) = pb.finish() else {
                continue;
            };
            // Without anti-aliasing neighboring wedges leave no seams; the
            // outline's edge is anti-aliased when the layer is drawn through it.
            let mut paint = Paint {
                anti_alias: false,
                ..Paint::default()
            };
            paint.set_color(rgba(color_at(stops, spread(t, extend)), 1.0));
            layer.fill_path(&path, &paint, FillRule::Winding, ts, None);
        }
        let pattern = tiny_skia::Pattern::new(
            layer.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Nearest,
            1.0,
            Transform::from_translate(x0 - sx as f32, y0 - sy as f32),
        );
        self.fill(pattern);
    }
}

/// Maps a gradient parameter by the extend mode into 0..=1.
fn spread(t: f32, extend: Extend) -> f32 {
    if !t.is_finite() {
        return 0.0;
    }
    match extend {
        Extend::Pad => t.clamp(0.0, 1.0),
        Extend::Repeat => t - t.floor(),
        Extend::Reflect => {
            let m = t.rem_euclid(2.0);
            if m > 1.0 {
                2.0 - m
            } else {
                m
            }
        }
    }
}

/// The color of sorted `stops` at `t` (non-premultiplied interpolation).
fn color_at(stops: &[Stop], t: f32) -> [u8; 4] {
    let Some(first) = stops.first() else {
        return [0; 4];
    };
    if t <= first.offset {
        return first.color;
    }
    for pair in stops.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t <= b.offset {
            let span = b.offset - a.offset;
            let f = if span > 0.0 {
                (t - a.offset) / span
            } else {
                1.0
            };
            let mix = |i: usize| {
                (a.color[i] as f32 + (b.color[i] as f32 - a.color[i] as f32) * f).round() as u8
            };
            return [mix(0), mix(1), mix(2), mix(3)];
        }
    }
    stops[stops.len() - 1].color
}

fn spread_mode(e: Extend) -> SpreadMode {
    match e {
        Extend::Pad => SpreadMode::Pad,
        Extend::Repeat => SpreadMode::Repeat,
        Extend::Reflect => SpreadMode::Reflect,
    }
}

/// Stops normalized into 0..=1 and the fractions `(lo, hi)` of the original
/// gradient geometry they now span. `None` when there are no stops.
fn normalize(stops: &[Stop]) -> Option<(Vec<GradientStop>, f32, f32)> {
    let lo = stops.first()?.offset;
    let hi = stops.last()?.offset;
    if !(lo.is_finite() && hi.is_finite()) {
        return None;
    }
    let (lo, hi) = if lo >= 0.0 && hi <= 1.0 {
        (0.0, 1.0)
    } else {
        (lo, hi)
    };
    let span = hi - lo;
    let out = stops
        .iter()
        .map(|s| {
            let pos = if span > 0.0 {
                (s.offset - lo) / span
            } else {
                0.0
            };
            GradientStop::new(pos.clamp(0.0, 1.0), rgba(s.color, 1.0))
        })
        .collect();
    Some((out, lo, hi))
}

fn lerp(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn solid_of(stops: &[Stop]) -> Option<Shader<'static>> {
    stops.last().map(|s| Shader::SolidColor(rgba(s.color, 1.0)))
}

impl ColrSink for Canvas<'_> {
    fn outline_glyph(&mut self, glyph: u16) {
        let t = self.current();
        self.serial += 1;
        self.outline = match (self.glyph)(glyph) {
            Some(p) => Outline::Path(p, t, self.serial),
            None => Outline::Empty,
        };
    }

    fn paint(&mut self, paint: ColrPaint) {
        let ts = self
            .to_surface()
            .pre_concat(self.base)
            .pre_concat(self.current());
        let shader = match &paint {
            ColrPaint::Solid(c) => Some(Shader::SolidColor(rgba(*c, 1.0))),
            ColrPaint::Linear {
                p0,
                p1,
                p2,
                extend,
                stops,
            } => {
                // The color line runs from p0 to p1 projected onto the normal of
                // p0 -> p2.
                let v = [p2[0] - p0[0], p2[1] - p0[1]];
                let n = [-v[1], v[0]];
                let nn = n[0] * n[0] + n[1] * n[1];
                let p3 = if nn > 0.0 {
                    let d = ((p1[0] - p0[0]) * n[0] + (p1[1] - p0[1]) * n[1]) / nn;
                    [p0[0] + n[0] * d, p0[1] + n[1] * d]
                } else {
                    *p1
                };
                match normalize(stops) {
                    Some((st, lo, hi)) if (hi - lo).abs() > 0.0 && p3 != *p0 => {
                        let a = lerp(*p0, p3, lo);
                        let b = lerp(*p0, p3, hi);
                        LinearGradient::new(
                            Point::from_xy(a[0], a[1]),
                            Point::from_xy(b[0], b[1]),
                            st,
                            spread_mode(*extend),
                            ts,
                        )
                    }
                    _ => solid_of(stops),
                }
            }
            ColrPaint::Radial {
                c0,
                r0,
                c1,
                r1,
                extend,
                stops,
            } => match normalize(stops) {
                Some((st, lo, hi)) if (hi - lo).abs() > 0.0 => {
                    let a = lerp(*c0, *c1, lo);
                    let b = lerp(*c0, *c1, hi);
                    let ra = r0 + (r1 - r0) * lo;
                    let rb = r0 + (r1 - r0) * hi;
                    RadialGradient::new(
                        Point::from_xy(a[0], a[1]),
                        ra.max(0.0),
                        Point::from_xy(b[0], b[1]),
                        rb.max(0.0),
                        st,
                        spread_mode(*extend),
                        ts,
                    )
                }
                _ => solid_of(stops),
            },
            ColrPaint::Sweep {
                center,
                start_angle,
                end_angle,
                extend,
                stops,
            } => {
                self.sweep(*center, *start_angle, *end_angle, *extend, stops);
                None
            }
        };
        if let Some(sh) = shader {
            self.fill(sh);
        }
    }

    fn push_clip(&mut self) {
        let clip = match &self.outline {
            Outline::Path(path, t, serial) => {
                let ts = self.outline_ts(t);
                match path.clone().transform(ts) {
                    Some(path) => {
                        let b = path.bounds();
                        Clip::Path {
                            rect: [b.left(), b.top(), b.right(), b.bottom()],
                            path,
                            serial: Some(*serial),
                        }
                    }
                    None => Clip::Nothing,
                }
            }
            Outline::Empty => Clip::Nothing,
            Outline::Unset => Clip::Ignored,
        };
        self.push(clip);
    }

    fn push_clip_box(&mut self, r: [f32; 4]) {
        let ts = self.base.pre_concat(self.current());
        let path = Rect::from_ltrb(r[0], r[1], r[2], r[3])
            .map(PathBuilder::from_rect)
            .and_then(|p| p.transform(ts));
        let clip = match path {
            Some(path) => {
                let b = path.bounds();
                Clip::Path {
                    rect: [b.left(), b.top(), b.right(), b.bottom()],
                    path,
                    serial: None,
                }
            }
            None => Clip::Ignored,
        };
        self.push(clip);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
        self.clip_ids.pop();
        // The outline belonged to the clip just closed; a later paint without a
        // glyph of its own fills the clip that is now current.
        self.outline = Outline::Unset;
    }

    fn push_layer(&mut self, mode: ColrComposite) {
        let index = self.next_layer;
        self.next_layer += 1;
        if self.layers.len() >= MAX_LAYERS {
            self.skipped_layers += 1;
            return;
        }
        let (px, py, pw, ph, live) = self.surface_rect();
        let parent = [
            px as f32,
            py as f32,
            (px + pw as i32) as f32,
            (py + ph as i32) as f32,
        ];
        // A layer covers what its paints reach (within the open clips) unless
        // its blend mode also changes what lies outside.
        let mut region = parent;
        if !unbounded(mode) {
            if let Some(Some(b)) = self.layer_bounds.get(index) {
                let r =
                    crate::layout::rect_bounds(&self.base, b[0], b[1], b[2] - b[0], b[3] - b[1]);
                let r = [
                    r[0].floor() - 1.0,
                    r[1].floor() - 1.0,
                    r[2].ceil() + 1.0,
                    r[3].ceil() + 1.0,
                ];
                region = intersect(region, r);
            }
            match self.clip_rect() {
                Some(c) => {
                    let c = [
                        c[0].floor() - 1.0,
                        c[1].floor() - 1.0,
                        c[2].ceil() + 1.0,
                        c[3].ceil() + 1.0,
                    ];
                    region = intersect(region, c);
                }
                None => region = [0.0; 4],
            }
        }
        let pm = if live && !is_empty(region) && region.iter().all(|v| v.is_finite()) {
            Pixmap::new(
                (region[2] - region[0]) as u32,
                (region[3] - region[1]) as u32,
            )
        } else {
            None
        };
        self.next_id += 1;
        self.layers.push(Surface {
            x: region[0] as i32,
            y: region[1] as i32,
            pm,
            mode,
            id: self.next_id,
        });
    }

    fn pop_layer(&mut self) {
        if self.skipped_layers > 0 {
            self.skipped_layers -= 1;
            return;
        }
        let Some(top) = self.layers.pop() else {
            return;
        };
        let (px, py, ..) = self.surface_rect();
        let parent = match self.layers.last_mut() {
            Some(s) => s.pm.as_mut(),
            None => Some(&mut *self.target),
        };
        let (Some(parent), Some(pm)) = (parent, top.pm) else {
            return;
        };
        let paint = PixmapPaint {
            blend_mode: blend(top.mode),
            ..PixmapPaint::default()
        };
        parent.draw_pixmap(
            top.x - px,
            top.y - py,
            pm.as_ref(),
            &paint,
            Transform::identity(),
            None,
        );
    }

    fn push_transform(&mut self, t: [f32; 6]) {
        let next = self.current().pre_concat(row(t));
        self.transforms.push(next);
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }
}

fn blend(m: ColrComposite) -> BlendMode {
    use ColrComposite as C;
    match m {
        C::Clear => BlendMode::Clear,
        C::Source => BlendMode::Source,
        C::Destination => BlendMode::Destination,
        C::SourceOver => BlendMode::SourceOver,
        C::DestinationOver => BlendMode::DestinationOver,
        C::SourceIn => BlendMode::SourceIn,
        C::DestinationIn => BlendMode::DestinationIn,
        C::SourceOut => BlendMode::SourceOut,
        C::DestinationOut => BlendMode::DestinationOut,
        C::SourceAtop => BlendMode::SourceAtop,
        C::DestinationAtop => BlendMode::DestinationAtop,
        C::Xor => BlendMode::Xor,
        C::Plus => BlendMode::Plus,
        C::Screen => BlendMode::Screen,
        C::Overlay => BlendMode::Overlay,
        C::Darken => BlendMode::Darken,
        C::Lighten => BlendMode::Lighten,
        C::ColorDodge => BlendMode::ColorDodge,
        C::ColorBurn => BlendMode::ColorBurn,
        C::HardLight => BlendMode::HardLight,
        C::SoftLight => BlendMode::SoftLight,
        C::Difference => BlendMode::Difference,
        C::Exclusion => BlendMode::Exclusion,
        C::Multiply => BlendMode::Multiply,
        C::Hue => BlendMode::Hue,
        C::Saturation => BlendMode::Saturation,
        C::Color => BlendMode::Color,
        C::Luminosity => BlendMode::Luminosity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas<'a>(target: &'a mut Pixmap, glyph: &'a dyn Fn(u16) -> Option<Path>) -> Canvas<'a> {
        Canvas {
            glyph,
            base: Transform::identity(),
            transforms: Vec::new(),
            outline: Outline::Unset,
            serial: 0,
            clips: Vec::new(),
            layers: Vec::new(),
            layer_bounds: &[],
            next_layer: 0,
            skipped_layers: 0,
            target,
            reach: 100.0,
            mask: None,
            clip_ids: Vec::new(),
            next_id: 0,
        }
    }

    fn lit(pm: &Pixmap, x: u32, y: u32) -> bool {
        pm.pixel(x, y).is_some_and(|p| p.alpha() > 0)
    }

    fn fixture(name: &str) -> Option<(FontDb, FontId)> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../text/tests/fonts")
            .join(format!("FFTestEmoji-{name}.ttf"));
        let data = std::fs::read(path).ok()?;
        let mut db = FontDb::new();
        let font = db.add("emoji", Arc::new(data)).ok()?;
        Some((db, font))
    }

    /// The smile of the COLRv1 fixture is a gradient body (840 x 840 units,
    /// twice the weight of a solid fill) and solid eyes (360 x 120): about
    /// 1.46 square ems. 495 solid fills of the body are far over the budget,
    /// and so are 70 composites of it.
    #[test]
    fn work_counts_the_area_of_every_fill() {
        let Some((db, font)) = fixture("COLRv1") else {
            return;
        };
        let info = measure(&db, font, 3, ColorKind::Colr1);
        assert!((info.work - 1.46).abs() < 0.05, "{}", info.work);
        assert!(info.drawable());
        for name in ["COLRv1Heavy", "COLRv1HeavyComposite"] {
            let Some((db, font)) = fixture(name) else {
                return;
            };
            let info = measure(&db, font, 3, ColorKind::Colr1);
            assert!(info.work > MAX_WORK, "{name}: {}", info.work);
            assert!(!info.drawable(), "{name}");
        }
    }

    /// Paints under the same outer clip share one mask: the nested clip
    /// fixture makes one body mask for its three paints (about 2.2 square
    /// ems in all, where a mask per paint would make it over 3.6).
    #[test]
    fn paints_under_the_same_clips_share_a_mask() {
        let Some((db, font)) = fixture("COLRv1NestedClip") else {
            return;
        };
        let info = measure(&db, font, 3, ColorKind::Colr1);
        assert!(info.work > 2.0 && info.work < 2.5, "{}", info.work);
    }

    /// A paint without a glyph of its own inside a glyph clip covers that
    /// glyph's outline: the smile of the nested clip fixture measures as its
    /// whole body (a circle of radius 420 around (500, 300)), not just the eyes.
    #[test]
    fn a_glyph_clip_bounds_the_paints_inside_it() {
        let Some((db, font)) = fixture("COLRv1NestedClip") else {
            return;
        };
        let info = measure(&db, font, 3, ColorKind::Colr1);
        let b = info.bounds.expect("bounds");
        let want = [80.0, -720.0, 920.0, 120.0];
        for (got, want) in b.iter().zip(want) {
            assert!((got - want).abs() < 2.0, "{b:?}");
        }
    }

    /// An ignored clip box keeps its place on the clip stack: closing the clip
    /// nested in it closes that clip, not the ignored one.
    #[test]
    fn an_invalid_clip_box_pops_in_order() {
        let mut pm = Pixmap::new(40, 40).unwrap();
        let none = |_: u16| None;
        let mut c = canvas(&mut pm, &none);
        c.push_clip_box([30.0, 0.0, 10.0, 10.0]); // left > right: ignored
        c.push_clip_box([0.0, 0.0, 10.0, 10.0]);
        c.pop_clip();
        c.push_clip_box([20.0, 20.0, 30.0, 30.0]);
        c.paint(ColrPaint::Solid([255, 0, 0, 255]));
        c.pop_clip();
        c.pop_clip();
        assert!(lit(&pm, 25, 25));
        assert!(!lit(&pm, 5, 5));
    }

    /// After a glyph clip is closed, a paint without its own glyph fills the
    /// clip now in effect, not the outline of the closed one.
    #[test]
    fn a_closed_clip_forgets_its_outline() {
        let mut pm = Pixmap::new(40, 40).unwrap();
        let square = |_: u16| {
            let r = Rect::from_ltrb(0.0, 0.0, 10.0, 10.0)?;
            Some(PathBuilder::from_rect(r))
        };
        let mut c = canvas(&mut pm, &square);
        c.push_clip_box([0.0, 0.0, 40.0, 40.0]);
        c.outline_glyph(1);
        c.push_clip();
        c.paint(ColrPaint::Solid([0, 0, 255, 255]));
        c.pop_clip();
        c.paint(ColrPaint::Solid([255, 0, 0, 255]));
        c.pop_clip();
        let p = pm.pixel(30, 30).unwrap();
        assert_eq!((p.red(), p.alpha()), (255, 255));
    }
}

#[cfg(test)]
mod work_measure {
    use super::*;

    /// Prints the distribution of the estimated pixel work of every COLR glyph
    /// of the font at `FASTFRAMES_COLR_FONT` (a local measurement; no font is
    /// checked in).
    #[test]
    #[ignore]
    fn colr_work_distribution() {
        let Ok(path) = std::env::var("FASTFRAMES_COLR_FONT") else {
            println!("set FASTFRAMES_COLR_FONT to a font path");
            return;
        };
        let data = std::fs::read(&path).expect("font reads");
        let mut db = FontDb::new();
        let font = db.add("f", Arc::new(data)).expect("font loads");
        let mut works: Vec<(f32, u16)> = Vec::new();
        let mut points: Vec<(u64, u16)> = Vec::new();
        let start = std::time::Instant::now();
        for g in 0..=u16::MAX {
            let kind = db.color_kind(font, g, 64.0);
            if !matches!(kind, ColorKind::Colr0 | ColorKind::Colr1) {
                continue;
            }
            let info = measure(&db, font, g, kind);
            works.push((info.work, g));
            points.push((info.points, g));
        }
        let took = start.elapsed();
        works.sort_by(|a, b| a.0.total_cmp(&b.0));
        let n = works.len();
        if n == 0 {
            println!("no COLR glyphs");
            return;
        }
        let pct = |p: usize| works[(n - 1) * p / 100].0;
        println!("{n} glyphs measured in {took:?}");
        println!(
            "work (em^2): p50 {:.2} p90 {:.2} p99 {:.2} max {:.2}",
            pct(50),
            pct(90),
            pct(99),
            pct(100)
        );
        for (w, g) in works.iter().rev().take(20) {
            println!("glyph {g}: {w:.2}");
        }
        points.sort();
        let ppct = |p: usize| points[(n - 1) * p / 100].0;
        println!(
            "points: p50 {} p90 {} p99 {} max {}",
            ppct(50),
            ppct(90),
            ppct(99),
            ppct(100)
        );
        for (p, g) in points.iter().rev().take(5) {
            println!("glyph {g}: {p} points");
        }
    }
}
