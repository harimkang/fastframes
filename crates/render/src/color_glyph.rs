//! Color glyphs: COLR paint graphs drawn with tiny-skia and PNG bitmap glyphs
//! (sbix, CBDT) drawn with bilinear filtering.
//!
//! A color glyph is painted into its own pixmap over its device bounds, so its
//! layers composite among themselves and the glyph's opacity applies once.

use fastframes_text::{
    ColorKind, ColrComposite, ColrPaint, ColrSink, Extend, FontDb, FontId, Stop,
};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, IntSize, LinearGradient, Mask, Paint,
    Path, PathBuilder, Pixmap, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode,
    Transform,
};

use crate::text_prep::TextEngine;

/// Most offscreen COLR layers open at once; deeper layers paint in place.
const MAX_LAYERS: usize = 16;
/// Most nested COLR clips; deeper clips are ignored.
const MAX_CLIPS: usize = 16;
/// Wedges of the sweep gradient approximation.
const SWEEP_WEDGES: usize = 64;
/// Largest decoded bitmap glyph, per side.
const MAX_BITMAP_SIDE: u32 = 2048;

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
    bounds: Option<[f32; 4]>,
    layers: Vec<u16>,
}

impl Measure<'_> {
    fn current(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn add(&mut self, b: [f32; 4], t: &Transform) {
        let r = crate::layout::rect_bounds(t, b[0], b[1], b[2] - b[0], b[3] - b[1]);
        self.bounds = Some(match self.bounds {
            Some(a) => [
                a[0].min(r[0]),
                a[1].min(r[1]),
                a[2].max(r[2]),
                a[3].max(r[3]),
            ],
            None => r,
        });
    }
}

struct BoxSink([f32; 4], bool);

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
    fn paint(&mut self, _: ColrPaint) {
        if let Some((g, t)) = self.outline {
            let mut b = BoxSink([0.0; 4], false);
            if self.db.outline(self.font, g, &mut b) && b.1 {
                self.add(b.0, &t);
            }
        }
    }
    fn push_clip(&mut self) {}
    fn push_clip_box(&mut self, _: [f32; 4]) {}
    fn pop_clip(&mut self) {}
    fn push_layer(&mut self, _: ColrComposite) {}
    fn pop_layer(&mut self) {}
    fn push_transform(&mut self, t: [f32; 6]) {
        let next = self.current().pre_concat(row(t));
        self.transforms.push(next);
    }
    fn pop_transform(&mut self) {
        self.transforms.pop();
    }
}

/// Bounds `[x0, y0, x1, y1]` (font units, y down) of a color glyph drawn as
/// `kind`, and the glyphs whose outlines it uses.
pub(crate) fn bounds(
    db: &FontDb,
    font: FontId,
    glyph: u16,
    kind: ColorKind,
) -> (Option<[f32; 4]>, Vec<u16>) {
    match kind {
        ColorKind::Outline => (None, Vec::new()),
        ColorKind::Colr0 | ColorKind::Colr1 => {
            let mut m = Measure {
                db,
                font,
                transforms: Vec::new(),
                outline: None,
                bounds: None,
                layers: Vec::new(),
            };
            db.paint_colr(font, glyph, [0, 0, 0, 255], &mut m);
            // y up to y down.
            let b = m.bounds.map(|b| [b[0], -b[3], b[2], -b[1]]);
            (b, m.layers)
        }
        ColorKind::Bitmap { strike_ppem } => {
            let Some(b) = db.bitmap(font, glyph, strike_ppem as f32) else {
                return (None, Vec::new());
            };
            let upem = db.units_per_em(font) as f32;
            let u = upem / b.ppem.max(1) as f32;
            // Other strikes may place the image slightly differently.
            let pad = upem * 0.1;
            let x0 = b.x as f32 * u;
            let x1 = (b.x as f32 + b.width as f32) * u;
            let y0 = -(b.y as f32 + b.height as f32) * u;
            let y1 = -(b.y as f32) * u;
            (Some([x0 - pad, y0 - pad, x1 + pad, y1 + pad]), Vec::new())
        }
    }
}

/// Draws the color glyph `glyph` of `font` with the transform `ts` (font units,
/// y down, to `pm`) and `opacity`. `foreground` is the text color, used by COLR
/// palette index 0xFFFF. Returns false when nothing could be drawn.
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
) {
    if opacity <= 0.0 {
        return;
    }
    let Some(b) = engine.glyph_bounds(font, glyph, kind) else {
        return;
    };
    let r = crate::layout::rect_bounds(&ts, b[0], b[1], b[2] - b[0], b[3] - b[1]);
    if !r.iter().all(|v| v.is_finite()) {
        return;
    }
    // The device rectangle of the glyph, clipped to the target.
    let x0 = (r[0].floor() - 1.0).max(0.0);
    let y0 = (r[1].floor() - 1.0).max(0.0);
    let x1 = (r[2].ceil() + 1.0).min(pm.width() as f32);
    let y1 = (r[3].ceil() + 1.0).min(pm.height() as f32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let Some(mut glyph_pm) = Pixmap::new(w, h) else {
        return;
    };
    let local = Transform::from_translate(-x0, -y0).pre_concat(ts);
    match kind {
        ColorKind::Outline => return,
        ColorKind::Colr0 | ColorKind::Colr1 => {
            let upem = engine.units_per_em(font);
            let mut canvas = Canvas {
                engine,
                font,
                base: local.pre_concat(flip()),
                transforms: Vec::new(),
                outline: Outline::Unset,
                clips: Vec::new(),
                layers: Vec::new(),
                skipped_layers: 0,
                skipped_clips: 0,
                target: &mut glyph_pm,
                reach: upem * 4.0,
            };
            engine.db.paint_colr(font, glyph, foreground, &mut canvas);
        }
        ColorKind::Bitmap { .. } => draw_bitmap(engine, &mut glyph_pm, font, glyph, local),
    }
    let paint = PixmapPaint {
        opacity,
        ..PixmapPaint::default()
    };
    pm.draw_pixmap(
        x0 as i32,
        y0 as i32,
        glyph_pm.as_ref(),
        &paint,
        Transform::identity(),
        None,
    );
}

/// Draws the PNG bitmap of `glyph` for the device size of `ts`.
fn draw_bitmap(engine: &TextEngine, pm: &mut Pixmap, font: FontId, glyph: u16, ts: Transform) {
    let upem = engine.units_per_em(font);
    let det = (ts.sx * ts.sy - ts.kx * ts.ky).abs();
    let ppem = det.sqrt() * upem;
    let Some(b) = engine.db.bitmap(font, glyph, ppem) else {
        return;
    };
    let Some(img) = decode_png(&b.png) else {
        return;
    };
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
    /// Font units, y down, and the COLR transform it was set under.
    Path(Path, Transform),
}

/// Paints COLR operations into a pixmap.
struct Canvas<'a> {
    engine: &'a TextEngine,
    font: FontId,
    /// Font units, y up, to the pixmap.
    base: Transform,
    /// Nested COLR transforms (font units, y up); empty is the identity.
    transforms: Vec<Transform>,
    outline: Outline,
    clips: Vec<Mask>,
    layers: Vec<(Pixmap, ColrComposite)>,
    skipped_layers: usize,
    skipped_clips: usize,
    target: &'a mut Pixmap,
    /// Radius of the sweep wedges, in font units.
    reach: f32,
}

impl Canvas<'_> {
    fn current(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn surface(&mut self) -> &mut Pixmap {
        match self.layers.last_mut() {
            Some((pm, _)) => pm,
            None => self.target,
        }
    }

    /// The device transform of the current outline path (stored y down).
    fn outline_ts(&self, t: &Transform) -> Transform {
        self.base.pre_concat(*t).pre_concat(flip())
    }

    fn size(&self) -> (u32, u32) {
        (self.target.width(), self.target.height())
    }

    fn push_mask(&mut self, path: &Path, ts: Transform) {
        if self.clips.len() >= MAX_CLIPS {
            self.skipped_clips += 1;
            return;
        }
        let mask = match self.clips.last() {
            Some(m) => {
                let mut m = m.clone();
                m.intersect_path(path, FillRule::Winding, true, ts);
                Some(m)
            }
            None => {
                let (w, h) = self.size();
                Mask::new(w, h).map(|mut m| {
                    m.fill_path(path, FillRule::Winding, true, ts);
                    m
                })
            }
        };
        match mask {
            Some(m) => self.clips.push(m),
            None => self.skipped_clips += 1,
        }
    }

    fn fill(&mut self, shader: Shader<'_>) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        let path = match &self.outline {
            Outline::Path(p, t) => Some((p.clone(), self.outline_ts(t))),
            Outline::Empty => return,
            Outline::Unset => None,
        };
        let mask = self.clips.last().cloned();
        let (w, h) = self.size();
        let surface = self.surface();
        match path {
            // The path goes to device space first: a fill's transform would
            // also apply to the shader, whose transform is already final.
            Some((p, ts)) => {
                if let Some(p) = p.transform(ts) {
                    surface.fill_path(
                        &p,
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        mask.as_ref(),
                    );
                }
            }
            None => {
                if let Some(r) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                    surface.fill_rect(r, &paint, Transform::identity(), mask.as_ref());
                }
            }
        }
    }

    /// Fills the current outline with a sweep gradient approximated by
    /// `SWEEP_WEDGES` solid wedges around `center`, each the color at its middle
    /// angle.
    fn sweep(&mut self, center: [f32; 2], start: f32, end: f32, extend: Extend, stops: &[Stop]) {
        let ts = self.base.pre_concat(self.current());
        let (w, h) = self.size();
        let Some(mut layer) = Pixmap::new(w, h) else {
            return;
        };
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
            Transform::identity(),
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
        self.outline = match self.engine.glyph(self.font, glyph) {
            Some(p) => Outline::Path(p.into_owned(), t),
            None => Outline::Empty,
        };
    }

    fn paint(&mut self, paint: ColrPaint) {
        if matches!(self.outline, Outline::Unset) && self.clips.is_empty() {
            // Nothing bounds the paint.
            return;
        }
        let ts = self.base.pre_concat(self.current());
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
        match self.outline.clone() {
            Outline::Path(path, t) => {
                let ts = self.outline_ts(&t);
                self.push_mask(&path, ts);
            }
            // Clipping to nothing.
            Outline::Empty => match Mask::new(self.size().0, self.size().1) {
                Some(m) if self.clips.len() < MAX_CLIPS => self.clips.push(m),
                _ => self.skipped_clips += 1,
            },
            Outline::Unset => self.skipped_clips += 1,
        }
    }

    fn push_clip_box(&mut self, r: [f32; 4]) {
        let ts = self.base.pre_concat(self.current());
        match Rect::from_ltrb(r[0], r[1], r[2], r[3]).map(PathBuilder::from_rect) {
            Some(path) => self.push_mask(&path, ts),
            None => self.skipped_clips += 1,
        }
    }

    fn pop_clip(&mut self) {
        if self.skipped_clips > 0 {
            self.skipped_clips -= 1;
        } else {
            self.clips.pop();
        }
    }

    fn push_layer(&mut self, mode: ColrComposite) {
        let (w, h) = self.size();
        match (self.layers.len() < MAX_LAYERS)
            .then(|| Pixmap::new(w, h))
            .flatten()
        {
            Some(pm) => self.layers.push((pm, mode)),
            None => self.skipped_layers += 1,
        }
    }

    fn pop_layer(&mut self) {
        if self.skipped_layers > 0 {
            self.skipped_layers -= 1;
            return;
        }
        let Some((top, mode)) = self.layers.pop() else {
            return;
        };
        let paint = PixmapPaint {
            blend_mode: blend(mode),
            ..PixmapPaint::default()
        };
        self.surface()
            .draw_pixmap(0, 0, top.as_ref(), &paint, Transform::identity(), None);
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
