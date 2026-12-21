//! Color glyphs: COLR paint graphs drawn with tiny-skia and PNG bitmap glyphs
//! (sbix, CBDT) drawn with bilinear filtering.
//!
//! A color glyph is painted into its own pixmap over its device bounds, so its
//! layers composite among themselves and the glyph's opacity applies once.

use std::sync::Arc;

use fastframes_text::{
    ColorKind, ColrComposite, ColrPaint, ColrSink, Complexity, Extend, FontDb, FontId, Stop,
    MAX_BITMAP_SIDE,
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
/// Most outline points of one path a COLR glyph fills or clips with; a glyph
/// using a larger path is not drawn at any size. The largest path of a full
/// COLRv1 emoji font has about 14,700.
pub(crate) const MAX_PATH_POINTS: u64 = 36_000;
/// Most estimated cost ([`ColorInfo::estimate`]) of drawing one color glyph
/// once, about half a second of drawing (the costliest draws measured took
/// up to 0.56 ns per unit). The most costly glyphs of a full COLRv1 emoji
/// font come to about 600 million at 2,000 pixels per em, 1.66 times under
/// the budget.
pub(crate) const GLYPH_BUDGET: f64 = 1e9;
/// Most estimated cost of all the distinct color glyph rasters one text node
/// draws in a frame.
pub(crate) const NODE_BUDGET: f64 = 3e9;

/// The most the color glyphs of all text on screen together may cost in one
/// frame (see `check_frame_colors` in `text_prep`): about 4 to 5 seconds of
/// drawing at the costliest rate measured.
pub(crate) const FRAME_BUDGET: f64 = 8.0e9;
/// How much more the check made before drawing each frame allows than the
/// budgets `check` applies: estimates at a frame's exact scale and sub-pixel
/// position may differ from those at the largest scale by rounding.
pub(crate) const GUARD_SLACK: f64 = 1.05;
/// Most bytes of offscreen layers, clip masks and its own raster one color
/// glyph holds at once. The glyphs of a full COLRv1 emoji font need at most
/// about 124 MB at 2,000 pixels per em.
pub(crate) const MAX_GLYPH_BYTES: f64 = (256u64 << 20) as f64;
/// Wedges of the sweep gradient approximation.
const SWEEP_WEDGES: usize = 64;

/// Whether `m` keeps rows of the source in rows of the device: its skew
/// `ky` is nothing next to its scale. Transforms composed of rotations that
/// cancel (a group turned one way, its child the other) leave a skew of the
/// order of 1e-8, which counts as none, the same when checking and drawing.
pub(crate) fn rows_aligned(m: &Transform) -> bool {
    m.ky.abs() <= ALIGNED * m.sx.abs().max(m.sy.abs())
}

/// Whether `m` keeps both rows and columns (see [`rows_aligned`]).
pub(crate) fn axis_aligned(m: &Transform) -> bool {
    let k = ALIGNED * m.sx.abs().max(m.sy.abs());
    m.ky.abs() <= k && m.kx.abs() <= k
}

const ALIGNED: f32 = 1e-6;

/// The size of the raster a color glyph is drawn into, as checking and the
/// draw-time check estimate it: its device box (`w` by `h` pixels) with a
/// pixel of anti-aliasing and rounding out on each side, at most the
/// surface it is drawn on.
pub(crate) fn raster_extent(w: f64, h: f64, surface: (f64, f64)) -> (f64, f64) {
    let side = |v: f64, s: f64| {
        if v.is_finite() {
            (v.max(0.0) + 4.0).min(s)
        } else {
            s
        }
    };
    (side(w, surface.0), side(h, surface.1))
}

pub(crate) fn flip() -> Transform {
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

// --- Estimated cost -----------------------------------------------------------
//
// Drawing a color glyph is estimated once per size from a plan recorded in
// font units: the outlines it fills and clips with, the masks it builds and
// the layers it opens. The cost of rasterizing one outline is its points, the
// rows of device pixels its edges cross, the segments its curves are
// flattened into, how often its edges may cross each other, and the pixels it
// covers weighted by the paint. Units are about a
// nanosecond on a recent desktop CPU; the weights were measured on such a
// machine with paths built to be slow (dense self-intersecting outlines,
// stacked gradients, rebuilt masks, nested layers).

/// Cost of one outline point: transformed, made into an edge and sorted.
const W_POINT: f64 = 40.0;
/// Cost of one edge crossing one row of device pixels (anti-aliasing samples
/// every row four times).
const W_ROW: f64 = 150.0;
/// Cost of one possible crossing of two edges of an outline, which reorders
/// the edges the rasterizer keeps sorted.
const W_TANGLE: f64 = 10.0;
/// Cost of one pixel filled with a solid color or cleared.
const W_PIXEL: f64 = 1.0;
/// Cost of one pixel of an offscreen layer: allocated, cleared and
/// composited with its blend mode.
const LAYER_PIXEL: f64 = 8.0;
/// Cost of setting up one fill, mask pass or layer.
const W_CALL: f64 = 3000.0;
/// Cost of one line segment a curve is flattened into (up to 64 per curve,
/// more for curves that bend further on the device).
const W_SEGMENT: f64 = 25.0;
/// Cost of decoding one pixel of a bitmap glyph's PNG.
pub(crate) const W_DECODE: f64 = 12.0;
/// The numbers of bands an outline's height is cut into to bound how often
/// its edges cross.
const TANGLE_BANDS: [usize; 5] = [16, 64, 256, 1024, 4096];

/// Size-independent facts about an outline (font units, y up).
#[derive(Clone, Copy, Debug)]
struct PathStats {
    bbox: [f32; 4],
    points: u64,
    /// Edges of the control polygon that are not horizontal.
    edges: u64,
    /// Sums of `|dx|` and `|dy|` over the edges of the control polygon, which
    /// bound the extent of the curves.
    dx: f64,
    dy: f64,
    /// An upper bound of the number of times two edges cross.
    tangles: f64,
    /// Quadratic and cubic curves, and the sum over them of the square root
    /// of how far each bends from its chord (font units): the rasterizer
    /// flattens a curve into more segments the further it bends.
    curves: u64,
    bends: f64,
}

/// The y spans of a path's edges, sorted, for counting the edges a band of
/// rows can meet, and those of its curves alone.
#[derive(Clone, Debug, Default)]
struct Spans {
    lows: Vec<f32>,
    highs: Vec<f32>,
    /// Sums of the first `i` of `lows` and of `highs`.
    low_sums: Vec<f64>,
    high_sums: Vec<f64>,
    curves: Option<Box<Spans>>,
}

impl Spans {
    fn new(spans: &[(f32, f32)]) -> Self {
        let mut lows: Vec<f32> = spans.iter().map(|s| s.0).collect();
        let mut highs: Vec<f32> = spans.iter().map(|s| s.1).collect();
        lows.sort_by(f32::total_cmp);
        highs.sort_by(f32::total_cmp);
        let sums = |v: &[f32]| {
            let mut acc = 0.0f64;
            std::iter::once(0.0)
                .chain(v.iter().map(|x| {
                    acc += *x as f64;
                    acc
                }))
                .collect()
        };
        Spans {
            low_sums: sums(&lows),
            high_sums: sums(&highs),
            lows,
            highs,
            curves: None,
        }
    }

    /// The spans meeting `[a, b]`, and the total length of their parts
    /// inside it.
    fn within(&self, a: f32, b: f32) -> (u64, f64) {
        // Sum over sorted values of v clamped to [a, b].
        let clamped = |v: &[f32], sums: &[f64]| {
            let i = v.partition_point(|x| *x < a);
            let j = v.partition_point(|x| *x <= b);
            i as f64 * a as f64 + (sums[j] - sums[i]) + (v.len() - j) as f64 * b as f64
        };
        let meeting =
            self.lows.partition_point(|x| *x <= b) - self.highs.partition_point(|x| *x < a);
        let length = clamped(&self.highs, &self.high_sums) - clamped(&self.lows, &self.low_sums);
        (meeting as u64, length.max(0.0))
    }

    /// The most edges any band `height` tall (font units) meets.
    fn most_in_band(&self, height: f32) -> u64 {
        // A band [t, t + height] meets a span when low <= t + height and
        // high >= t; the count is largest with t at some span's high.
        let (mut i, mut best) = (0usize, 0usize);
        for (j, &t) in self.highs.iter().enumerate() {
            while i < self.lows.len() && self.lows[i] <= t + height {
                i += 1;
            }
            // Spans ending before t: those before j in `highs` (ties count
            // as meeting).
            let before = self.highs[..j].partition_point(|&h| h < t);
            best = best.max(i - before);
        }
        best as u64
    }
}

impl PathStats {
    /// The part of rasterizing the outline once that does not depend on size.
    fn fixed(&self) -> f64 {
        self.points as f64 * W_POINT + self.tangles * W_TANGLE
    }

    /// The cost of the edges under `m` (font units to device pixels) on a
    /// surface `rows` tall: the rows of device pixels they cross, and the
    /// segments curves are flattened into. With `any_rotation` the bound
    /// holds for `m` followed by any rotation (and any linear map no larger
    /// than that). `spans` limits the rows to the edges a band as tall as
    /// the surface can meet, for paths much taller than the surface.
    fn edge_cost(&self, spans: &Spans, m: &Transform, rows: f64, any_rotation: bool) -> f64 {
        let col = |a: f32, b: f32| libm::hypot(a as f64, b as f64);
        let (cx, cy) = (col(m.sx, m.ky), col(m.kx, m.sy));
        let v = if any_rotation {
            cx * self.dx + cy * self.dy
        } else {
            (m.ky.abs() as f64) * self.dx + (m.sy.abs() as f64) * self.dy
        };
        let mut edges = self.edges as f64;
        let mut curves = self.curves as f64;
        // Only axis-aligned transforms map a band of rows to a band of the
        // path: then edges outside the rows the surface shows cost nothing
        // per row, and curves outside it are dropped before they are
        // flattened.
        let sy = m.sy.abs() as f64;
        let tall = sy * (self.bbox[3] - self.bbox[1]) as f64 > rows;
        if !any_rotation && rows_aligned(m) && sy > 0.0 && tall && !spans.lows.is_empty() {
            let band = ((rows + 2.0) / sy) as f32;
            edges = edges.min(spans.most_in_band(band) as f64);
            if let Some(c) = &spans.curves {
                curves = curves.min(c.most_in_band(band) as f64);
            }
        }
        let crossed = v.min(edges * rows) + self.edges as f64;
        let segments = (4.0 * libm::sqrt(cx.max(cy)) * self.bends + 2.0 * self.curves as f64)
            .min(64.0 * curves);
        crossed * W_ROW + segments * W_SEGMENT
    }

    /// [`PathStats::edge_cost`] of the edges within device rows `[a, b]`,
    /// for an axis-aligned `m`: the rows they cross there, and the segments
    /// of the curves that reach there.
    fn edge_cost_within(&self, spans: &Spans, m: &Transform, a: f32, b: f32) -> f64 {
        let (fa, fb) = ((a - m.ty) / m.sy, (b - m.ty) / m.sy);
        let (fa, fb) = (fa.min(fb), fa.max(fb));
        let (edges, length) = spans.within(fa, fb);
        let crossed = m.sy.abs() as f64 * length + edges as f64;
        let curves = spans
            .curves
            .as_ref()
            .map_or(self.curves, |c| c.within(fa, fb).0);
        let k = (m.sx.abs().max(m.sy.abs())) as f64;
        let segments =
            (4.0 * libm::sqrt(k) * self.bends + 2.0 * self.curves as f64).min(64.0 * curves as f64);
        crossed * W_ROW + segments * W_SEGMENT
    }
}

/// Bounds the fills of a glyph much larger than its raster by where the
/// raster can lie on it: the glyph is cut into cells at least as large as
/// the raster, and a raster meets at most two by two of them, so the fills
/// cost at most what they cost in the worst two by two block.
struct Grid {
    origin: (f32, f32),
    cell: (f32, f32),
    n: (usize, usize),
    /// The raster's size: no fill covers more of it.
    window: (f64, f64),
    /// Pixel cost per two by two block (by its first cell), row by row.
    pixels: Vec<f64>,
    /// Edge cost per row of cells and block column, added over column
    /// ranges (differences along each row).
    edges: Vec<f64>,
}

/// Cells along each side of a [`Grid`], at most.
const GRID_CELLS: usize = 128;

impl Grid {
    fn new(bounds: [f32; 4], w: f64, h: f64) -> Option<Grid> {
        let (gw, gh) = (bounds[2] - bounds[0], bounds[3] - bounds[1]);
        if !(gw.is_finite() && gh.is_finite()) || (gw as f64 <= 2.0 * w && gh as f64 <= 2.0 * h) {
            return None;
        }
        let cw = (w as f32 + 2.0).max(gw / GRID_CELLS as f32);
        let ch = (h as f32 + 2.0).max(gh / GRID_CELLS as f32);
        let n = (
            ((gw / cw).ceil() as usize).clamp(1, GRID_CELLS),
            ((gh / ch).ceil() as usize).clamp(1, GRID_CELLS),
        );
        Some(Grid {
            origin: (bounds[0], bounds[1]),
            cell: (cw, ch),
            n,
            window: (w + 2.0, h + 2.0),
            pixels: vec![0.0; n.0 * n.1],
            edges: vec![0.0; (n.0 + 1) * n.1],
        })
    }

    /// The cells `d` (device) covers: columns and rows, inclusive.
    fn range(&self, d: [f32; 4]) -> Option<((usize, usize), (usize, usize))> {
        if !d.iter().all(|v| v.is_finite()) {
            return None;
        }
        let at =
            |v: f32, o: f32, c: f32, n: usize| (((v - o) / c).floor().max(0.0) as usize).min(n - 1);
        Some((
            (
                at(d[0], self.origin.0, self.cell.0, self.n.0),
                at(d[2], self.origin.0, self.cell.0, self.n.0),
            ),
            (
                at(d[1], self.origin.1, self.cell.1, self.n.1),
                at(d[3], self.origin.1, self.cell.1, self.n.1),
            ),
        ))
    }

    /// Adds a fill covering `d` (device) at `weight` per pixel, whose edges
    /// cost `edges(a, b)` within device rows `[a, b]`.
    fn add(&mut self, d: [f32; 4], weight: f64, edges: &dyn Fn(f32, f32) -> f64) {
        let Some(((c0, c1), (r0, r1))) = self.range(d) else {
            return;
        };
        let (wx, wy) = self.window;
        // Blocks starting one cell before the fill's first meet it.
        for r in r0.saturating_sub(1)..=r1 {
            let y0 = self.origin.1 + r as f32 * self.cell.1;
            let y1 = y0 + 2.0 * self.cell.1;
            let oy = ((d[3].min(y1) - d[1].max(y0)).max(0.0) as f64 + 2.0).min(wy);
            for c in c0.saturating_sub(1)..=c1 {
                let x0 = self.origin.0 + c as f32 * self.cell.0;
                let x1 = x0 + 2.0 * self.cell.0;
                let ox = ((d[2].min(x1) - d[0].max(x0)).max(0.0) as f64 + 2.0).min(wx);
                self.pixels[r * self.n.0 + c] += weight * ox * oy * W_PIXEL;
            }
        }
        for r in r0..=r1 {
            let y0 = self.origin.1 + r as f32 * self.cell.1;
            let y1 = y0 + self.cell.1;
            // Block columns c0 - 1 ..= c1 meet the fill's columns.
            let e = edges(y0 - 1.0, y1 + 1.0);
            let row = &mut self.edges[r * (self.n.0 + 1)..(r + 1) * (self.n.0 + 1)];
            row[c0.saturating_sub(1)] += e;
            row[c1 + 1] -= e;
        }
    }

    /// The most the fills cost, edges and pixels, in any two by two block.
    fn worst(&self) -> (f64, f64) {
        let (nx, ny) = self.n;
        // Edge cost per row of cells and block column.
        let mut rows = vec![0.0; nx * ny];
        for r in 0..ny {
            let mut acc = 0.0;
            for c in 0..nx {
                acc += self.edges[r * (nx + 1) + c];
                rows[r * nx + c] = acc;
            }
        }
        let mut worst = (0.0, 0.0);
        for r in 0..ny {
            for c in 0..nx {
                let r1 = (r + 1).min(ny - 1);
                let px = self.pixels[r * nx + c];
                let e = rows[r * nx + c] + if r1 != r { rows[r1 * nx + c] } else { 0.0 };
                if px + e > worst.0 + worst.1 {
                    worst = (e, px);
                }
            }
        }
        worst
    }
}

/// Collects [`PathStats`] from an outline.
#[derive(Default)]
struct StatSink {
    bbox: [f32; 4],
    any: bool,
    points: u64,
    dx: f64,
    dy: f64,
    /// `(lowest, highest)` y of every edge that is not horizontal.
    spans: Vec<(f32, f32)>,
    start: (f32, f32),
    last: (f32, f32),
    curves: u64,
    bends: f64,
    /// `(lowest, highest)` y of every curve's control points.
    curve_spans: Vec<(f32, f32)>,
}

impl StatSink {
    fn point(&mut self, x: f32, y: f32) {
        self.points += 1;
        if !self.any {
            self.bbox = [x, y, x, y];
            self.any = true;
        } else {
            self.bbox = [
                self.bbox[0].min(x),
                self.bbox[1].min(y),
                self.bbox[2].max(x),
                self.bbox[3].max(y),
            ];
        }
    }

    fn edge(&mut self, x: f32, y: f32) {
        let (x0, y0) = self.last;
        self.dx += (x - x0).abs() as f64;
        self.dy += (y - y0).abs() as f64;
        // A path over the limit is refused; its edges need not be kept.
        if y != y0 && self.points <= MAX_PATH_POINTS {
            self.spans.push((y0.min(y), y0.max(y)));
        }
        self.last = (x, y);
    }

    /// How far a curve from the current point bends (`d` is a second
    /// difference of its control points), as the rasterizer measures it.
    fn bend(&mut self, d: (f32, f32), weight: f64) {
        let (a, b) = (d.0.abs().max(d.1.abs()), d.0.abs().min(d.1.abs()));
        let far = (a + b / 2.0) as f64 / 4.0;
        self.curves += 1;
        self.bends += weight * libm::sqrt(far.max(0.0));
    }

    fn stats(self) -> Option<(PathStats, Spans)> {
        if !self.any {
            return None;
        }
        let stats = PathStats {
            bbox: self.bbox,
            points: self.points,
            edges: self.spans.len() as u64,
            dx: self.dx,
            dy: self.dy,
            tangles: tangles(&self.spans, self.bbox[1], self.bbox[3]),
            curves: self.curves,
            bends: self.bends,
        };
        let mut spans = Spans::new(&self.spans);
        // Spans are kept only while the path is small enough to be drawn.
        if self.curve_spans.len() as u64 == self.curves {
            spans.curves = Some(Box::new(Spans::new(&self.curve_spans)));
        }
        Some((stats, spans))
    }
}

impl fastframes_text::OutlineSink for StatSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.point(x, y);
        self.start = (x, y);
        self.last = (x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.point(x, y);
        self.edge(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x0, y0) = self.last;
        self.bend((2.0 * x1 - x0 - x, 2.0 * y1 - y0 - y), 1.0);
        if self.points <= MAX_PATH_POINTS {
            self.curve_spans
                .push((y0.min(y1).min(y), y0.max(y1).max(y)));
        }
        self.point(x1, y1);
        self.point(x, y);
        self.edge(x1, y1);
        self.edge(x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (x0, y0) = self.last;
        let d1 = (x0 - 2.0 * x1 + x2, y0 - 2.0 * y1 + y2);
        let d2 = (x1 - 2.0 * x2 + x, y1 - 2.0 * y2 + y);
        let d = (
            if d1.0.abs() > d2.0.abs() { d1.0 } else { d2.0 },
            if d1.1.abs() > d2.1.abs() { d1.1 } else { d2.1 },
        );
        self.bend(d, 2.0);
        if self.points <= MAX_PATH_POINTS {
            self.curve_spans
                .push((y0.min(y1).min(y2).min(y), y0.max(y1).max(y2).max(y)));
        }
        self.point(x1, y1);
        self.point(x2, y2);
        self.point(x, y);
        self.edge(x1, y1);
        self.edge(x2, y2);
        self.edge(x, y);
    }
    fn close(&mut self) {
        if self.any && self.last != self.start {
            let (x, y) = self.start;
            self.edge(x, y);
        }
    }
}

/// An upper bound of how often edges spanning `spans` (lowest, highest y)
/// cross. The height `y0..y1` is cut into bands: two edges that both span a
/// band cross in it at most once, and an edge that ends in a band may cross
/// every other edge there. Every cut gives a bound; the least of a few is
/// kept (fine cuts suit short edges, coarse ones long edges).
fn tangles(spans: &[(f32, f32)], y0: f32, y1: f32) -> f64 {
    // More bands than edges cannot help.
    TANGLE_BANDS
        .iter()
        .filter(|&&n| n == TANGLE_BANDS[0] || n <= spans.len())
        .map(|&n| tangles_in(spans, y0, y1, n))
        .fold(f64::INFINITY, f64::min)
}

fn tangles_in(spans: &[(f32, f32)], y0: f32, y1: f32, n: usize) -> f64 {
    let h = (y1 - y0) / n as f32;
    if !(h > 0.0 && h.is_finite()) {
        return 0.0;
    }
    let band = |y: f32| (((y - y0) / h) as usize).min(n - 1);
    let mut through = vec![0i64; n + 1];
    let mut ends = vec![0u64; n];
    for &(lo, hi) in spans {
        let (a, b) = (band(lo), band(hi));
        ends[a] += 1;
        if b != a {
            ends[b] += 1;
            through[a + 1] += 1;
            through[b] -= 1;
        }
    }
    let mut full = 0i64;
    let mut total = 0.0;
    for (k, e) in ends.iter().enumerate() {
        full += through[k];
        let (f, e) = (full.max(0) as f64, *e as f64);
        total += f * (f - 1.0).max(0.0) / 2.0 + e * (f + e - 1.0).max(0.0);
    }
    total
}

/// What a step draws with: an outline (a [`Plan::paths`] index) under a
/// transform (font units, y up), or a rectangle (font units, y up).
#[derive(Clone, Copy, Debug)]
enum Shape {
    Path(u32, Transform),
    Rect([f32; 4]),
}

/// A clip, with the clip around it.
#[derive(Clone, Copy, Debug)]
struct ClipNode {
    parent: Option<u32>,
    shape: Option<Shape>,
    /// Clips with a shape, this one and those around it.
    depth: u32,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    /// A fill through an outline, or of a rectangle, with a paint of `weight`.
    Fill {
        shape: Shape,
        weight: f64,
    },
    /// A sweep gradient: wedges into a layer, filled through the outline.
    Sweep {
        shape: Shape,
    },
    /// A clip mask of the clip and every clip around it, made anew.
    Mask {
        clip: u32,
    },
    /// An offscreen layer covering [`ColorInfo::layers`] entry `layer`.
    Push {
        layer: u32,
        unbounded: bool,
    },
    Pop,
}

/// What drawing a COLR glyph does, recorded in font units.
#[derive(Clone, Debug, Default)]
struct Plan {
    paths: Vec<PathStats>,
    /// The edge spans of each path of `paths`.
    spans: Vec<Spans>,
    clips: Vec<ClipNode>,
    steps: Vec<Step>,
    /// The cost that does not depend on size: points and edge crossings of
    /// every outline rasterized, for fills and for every mask built.
    fixed: f64,
}

/// What a paint costs per pixel, relative to a solid fill.
fn paint_weight(p: &ColrPaint) -> f64 {
    match p {
        ColrPaint::Solid(_) => 1.0,
        ColrPaint::Linear { .. } => 3.0,
        ColrPaint::Radial { .. } => 6.0,
        ColrPaint::Sweep { .. } => SWEEP_WEIGHT,
    }
}

/// What a sweep gradient costs per pixel: an offscreen layer, its wedges and
/// the fill through the outline.
const SWEEP_WEIGHT: f64 = 6.0;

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

fn transformed(t: &Transform, b: [f32; 4]) -> [f32; 4] {
    crate::layout::rect_bounds(t, b[0], b[1], b[2] - b[0], b[3] - b[1])
}

/// Walks a COLR glyph's paint graph once: its bounds (y up), layer glyphs and
/// the [`Plan`] of drawing it. It stops recording once the glyph cannot be
/// drawn at any size.
struct Measure<'a> {
    db: &'a FontDb,
    font: FontId,
    transforms: Vec<Transform>,
    outline: Option<(u16, Transform)>,
    /// Bounds (font units, y up, transformed) of the open clips; `None` for a
    /// clip without a known region.
    clips: Vec<Option<[f32; 4]>>,
    /// Per open clip: a unique id, whether it is a glyph clip, and its
    /// [`Plan::clips`] index.
    clip_ids: Vec<(u64, bool, u32)>,
    next_id: u64,
    /// The clip mask the drawing would have made last (see `Canvas::mask_key`).
    last_mask: Option<(u64, u64)>,
    bounds: Option<[f32; 4]>,
    layers: Vec<u16>,
    /// What each layer covers, in `push_layer` order.
    layer_bounds: Vec<Option<[f32; 4]>>,
    /// Indices into `layer_bounds` of the open layers, with their blend modes
    /// and ids.
    open: Vec<(usize, ColrComposite, u64)>,
    /// [`Plan::paths`] index by glyph.
    paths: std::collections::HashMap<u16, Option<u32>>,
    plan: Plan,
    /// Per [`Plan::clips`] entry, the fixed cost of its mask.
    mask_fixed: Vec<f64>,
    /// The glyph cannot be drawn at any size, and the first reason found.
    refused: bool,
    why: Complexity,
}

impl Measure<'_> {
    fn refuse(&mut self, why: Complexity) {
        if !self.refused {
            self.refused = true;
            self.why = why;
        }
    }

    fn current(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn charge(&mut self, fixed: f64) {
        self.plan.fixed += fixed;
        if self.plan.fixed > GLYPH_BUDGET {
            self.refuse(Complexity::FixedWork);
        }
    }

    /// The [`Plan::paths`] index of the outline of `glyph`.
    fn path(&mut self, glyph: u16) -> Option<u32> {
        if let Some(i) = self.paths.get(&glyph) {
            return *i;
        }
        let mut sink = StatSink::default();
        let ok = self.db.outline(self.font, glyph, &mut sink);
        fastframes_text::OutlineSink::close(&mut sink);
        let i = if sink.points > MAX_PATH_POINTS {
            self.refuse(Complexity::Points);
            None
        } else {
            ok.then(|| sink.stats()).flatten().map(|(s, spans)| {
                self.plan.paths.push(s);
                self.plan.spans.push(spans);
                (self.plan.paths.len() - 1) as u32
            })
        };
        self.paths.insert(glyph, i);
        i
    }

    fn stats(&self, i: u32) -> PathStats {
        self.plan.paths[i as usize]
    }

    /// Opens a clip (`glyph` for a glyph clip, else a clip box).
    fn open_clip(&mut self, rect: Option<[f32; 4]>, shape: Option<Shape>, glyph: bool) {
        let parent = self.clip_ids.last().map(|c| c.2);
        let (depth, outer) = parent.map_or((0, 0.0), |p| {
            (
                self.plan.clips[p as usize].depth,
                self.mask_fixed[p as usize],
            )
        });
        let own = match shape {
            Some(Shape::Path(i, _)) => self.stats(i).fixed(),
            Some(Shape::Rect(_)) => 4.0 * W_POINT,
            None => 0.0,
        };
        self.plan.clips.push(ClipNode {
            parent,
            shape,
            depth: depth + u32::from(shape.is_some()),
        });
        self.mask_fixed.push(outer + own);
        self.next_id += 1;
        self.clip_ids
            .push((self.next_id, glyph, (self.plan.clips.len() - 1) as u32));
        self.clips.push(rect);
    }

    /// A paint inside clips other than its own glyph's needs a mask of those
    /// clips, the size of the surface; drawing makes a new one when they
    /// change.
    fn mask(&mut self) {
        let skip = self.outline.is_some() && self.clip_ids.last().is_some_and(|c| c.1);
        let n = self.clip_ids.len() - usize::from(skip);
        if n == 0 {
            return;
        }
        let (id, _, node) = self.clip_ids[n - 1];
        let key = (self.open.last().map_or(0, |o| o.2), id);
        if self.last_mask != Some(key) {
            self.last_mask = Some(key);
            self.plan.steps.push(Step::Mask { clip: node });
            let fixed = self.mask_fixed[node as usize];
            self.charge(fixed);
        }
    }

    /// Adds `r` (transformed) to the bounds of the glyph and the open layer.
    fn add_rect(&mut self, r: [f32; 4]) {
        self.bounds = Some(union(self.bounds, r));
        if let Some(&(i, ..)) = self.open.last() {
            self.layer_bounds[i] = Some(union(self.layer_bounds[i], r));
        }
    }
}

impl ColrSink for Measure<'_> {
    fn outline_glyph(&mut self, glyph: u16) {
        if self.refused {
            return;
        }
        self.outline = Some((glyph, self.current()));
        if !self.layers.contains(&glyph) {
            self.layers.push(glyph);
        }
    }
    fn paint(&mut self, p: ColrPaint) {
        if self.refused {
            return;
        }
        let weight = paint_weight(&p);
        let sweep = matches!(p, ColrPaint::Sweep { .. });
        self.mask();
        let shape = if let Some((g, t)) = self.outline {
            let Some(i) = self.path(g) else {
                return;
            };
            let s = self.stats(i);
            self.add_rect(transformed(&t, s.bbox));
            self.charge(s.fixed());
            Shape::Path(i, t)
        } else if let Some(b) = self.clips.iter().rev().find_map(|c| *c) {
            // A paint without its own glyph fills the innermost known clip.
            self.add_rect(b);
            Shape::Rect(b)
        } else {
            return;
        };
        self.plan.steps.push(if sweep {
            Step::Sweep { shape }
        } else {
            Step::Fill { shape, weight }
        });
    }
    fn push_clip(&mut self) {
        if self.refused {
            return;
        }
        match self.outline {
            Some((g, t)) => match self.path(g) {
                Some(i) => {
                    let r = transformed(&t, self.stats(i).bbox);
                    self.open_clip(Some(r), Some(Shape::Path(i, t)), true);
                }
                None => self.open_clip(None, None, true),
            },
            None => self.open_clip(None, None, true),
        }
    }
    fn push_clip_box(&mut self, b: [f32; 4]) {
        if self.refused {
            return;
        }
        let r = transformed(&self.current(), b);
        self.open_clip(Some(r), Some(Shape::Rect(r)), false);
    }
    fn pop_clip(&mut self) {
        self.clips.pop();
        self.clip_ids.pop();
        self.outline = None;
    }
    fn push_layer(&mut self, mode: ColrComposite) {
        if self.refused {
            return;
        }
        self.next_id += 1;
        self.open
            .push((self.layer_bounds.len(), mode, self.next_id));
        self.plan.steps.push(Step::Push {
            layer: self.layer_bounds.len() as u32,
            unbounded: unbounded(mode),
        });
        self.layer_bounds.push(None);
    }
    fn pop_layer(&mut self) {
        if self.refused {
            return;
        }
        if let Some((i, ..)) = self.open.pop() {
            self.plan.steps.push(Step::Pop);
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
    /// The glyph cannot be drawn at any size: it fills or clips with an
    /// outline of more than [`MAX_PATH_POINTS`] points, or the part of its
    /// cost that does not depend on size is over [`GLYPH_BUDGET`].
    pub refused: bool,
    /// Why, when refused.
    pub why: Complexity,
    plan: Plan,
}

/// The estimated cost of drawing a color glyph once, and the most bytes it
/// holds at once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Estimate {
    pub cost: f64,
    pub bytes: f64,
    /// The cost by kind of work: points and edge crossings, rows of pixels
    /// crossed by edges, pixels filled, pixels of masks, pixels of layers.
    #[cfg_attr(not(test), allow(dead_code))]
    pub parts: [f64; 5],
}

impl Estimate {
    /// Whether one glyph may be drawn.
    pub fn fits(&self) -> bool {
        self.cost <= GLYPH_BUDGET && self.bytes <= MAX_GLYPH_BYTES
    }
}

impl ColorInfo {
    /// The estimated cost of drawing the glyph with `base` (font units, y up,
    /// to device pixels) into a raster of `w` x `h` pixels (what of the glyph
    /// lies inside the target). Surfaces never exceed that raster, so the
    /// estimate does not depend on where the glyph is.
    pub fn estimate(&self, base: &Transform, w: f64, h: f64) -> Estimate {
        self.estimate_with(base, w, h, false)
    }

    /// [`ColorInfo::estimate`], bounding also `base` followed by any rotation
    /// (and by any linear map that stretches no direction more than the
    /// identity) when `any_rotation` is set: every box is taken as tall and
    /// wide as its diagonal.
    pub fn estimate_with(&self, base: &Transform, w: f64, h: f64, any_rotation: bool) -> Estimate {
        let p = &self.plan;
        let (w, h) = (w.max(0.0), h.max(0.0));
        // Points and edge crossings, rows crossed, pixels filled, pixels of
        // masks, pixels of layers (the raster's own included).
        let mut parts = [p.fixed, 0.0, 0.0, 0.0, LAYER_PIXEL * w * h];
        let mut bytes = 4.0 * w * h;
        let mut peak = bytes;
        let mut mask_bytes = 0.0;
        // Open surfaces (width, height), `None` for a layer painted in place.
        let mut surfaces: Vec<Option<(f64, f64)>> = Vec::new();
        let mut live = 0usize;
        let mut chains: Vec<Option<f64>> = vec![None; p.clips.len()];
        // Device width and height of `r` (font units, y up) under `m`, within
        // the surface, with a pixel of anti-aliasing on each side.
        let dims = |m: &Transform, r: [f32; 4], s: (f64, f64)| -> (f64, f64) {
            let d = transformed(m, r);
            let (mut fw, mut fh) = ((d[2] - d[0]) as f64 + 2.0, (d[3] - d[1]) as f64 + 2.0);
            if any_rotation {
                fw = libm::hypot(fw, fh);
                fh = fw;
            }
            if fw.is_finite() && fh.is_finite() {
                (fw.clamp(0.0, s.0), fh.clamp(0.0, s.1))
            } else {
                s
            }
        };
        // Rows crossed and pixels covered by a fill of `shape`.
        let fill = |shape: &Shape, s: (f64, f64)| -> (f64, (f64, f64)) {
            match shape {
                Shape::Path(i, t) => {
                    let st = &p.paths[*i as usize];
                    let m = base.pre_concat(*t);
                    let edges = st.edge_cost(&p.spans[*i as usize], &m, s.1, any_rotation);
                    (edges, dims(&m, st.bbox, s))
                }
                Shape::Rect(r) => (0.0, dims(base, *r, s)),
            }
        };
        // A glyph much larger than its raster without a turn: its fills are
        // bounded by where the raster can lie on it.
        let mut grid = match self.bounds {
            Some(b) if !any_rotation && axis_aligned(base) => Grid::new(transformed(base, b), w, h),
            _ => None,
        };
        let gridded = |shape: &Shape, weight: f64, grid: &mut Grid| match shape {
            Shape::Path(i, t) => {
                let st = &p.paths[*i as usize];
                let spans = &p.spans[*i as usize];
                let m = base.pre_concat(*t);
                let d = transformed(&m, st.bbox);
                if axis_aligned(&m) && m.sy != 0.0 {
                    grid.add(d, weight, &|a, b| st.edge_cost_within(spans, &m, a, b));
                } else {
                    let all = st.edge_cost(spans, &m, h, false);
                    grid.add(d, weight, &|_, _| all);
                }
            }
            Shape::Rect(r) => {
                let d = transformed(base, *r);
                grid.add(d, weight, &|a, b| {
                    (2.0 * (d[3].min(b) - d[1].max(a)).max(0.0) as f64 + 4.0) * W_ROW
                });
            }
        };
        for step in &p.steps {
            let s = surfaces.iter().rev().find_map(|s| *s).unwrap_or((w, h));
            match step {
                Step::Fill { shape, weight } => {
                    parts[0] += W_CALL;
                    if let Some(g) = grid.as_mut() {
                        gridded(shape, *weight, g);
                        continue;
                    }
                    let (edges, (dw, dh)) = fill(shape, s);
                    parts[1] += edges;
                    parts[2] += weight * dw * dh * W_PIXEL;
                }
                Step::Sweep { shape } => {
                    let (edges, (dw, dh)) = fill(shape, s);
                    parts[0] += W_CALL + SWEEP_WEDGES as f64 * (W_CALL + 3.0 * W_POINT);
                    parts[1] += SWEEP_WEDGES as f64 * 3.0 * dh * W_ROW;
                    peak = peak.max(bytes + mask_bytes + 4.0 * dw * dh);
                    if let Some(g) = grid.as_mut() {
                        gridded(shape, SWEEP_WEIGHT, g);
                        continue;
                    }
                    parts[1] += edges;
                    parts[2] += SWEEP_WEIGHT * dw * dh * W_PIXEL;
                }
                Step::Mask { clip } => {
                    let edges = chain_edges(p, base, *clip, h, any_rotation, &mut chains);
                    let n = p.clips[*clip as usize].depth as f64;
                    // A mask, and a mask-sized pass per clip in it.
                    parts[0] += W_CALL * (1.0 + n);
                    parts[1] += edges;
                    parts[3] += (1.0 + 2.0 * n) * s.0 * s.1 * W_PIXEL;
                    mask_bytes = 2.0 * s.0 * s.1;
                    peak = peak.max(bytes + mask_bytes);
                }
                Step::Push { layer, unbounded } => {
                    if live >= MAX_LAYERS {
                        surfaces.push(None);
                        continue;
                    }
                    let covers = self.layers.get(*layer as usize).copied().flatten();
                    let d = match (unbounded, covers) {
                        (false, Some(b)) => dims(base, b, s),
                        _ => s,
                    };
                    live += 1;
                    surfaces.push(Some(d));
                    parts[0] += W_CALL;
                    parts[4] += LAYER_PIXEL * d.0 * d.1;
                    bytes += 4.0 * d.0 * d.1;
                    peak = peak.max(bytes + mask_bytes);
                }
                Step::Pop => {
                    if let Some(Some(d)) = surfaces.pop() {
                        live -= 1;
                        bytes -= 4.0 * d.0 * d.1;
                    }
                }
            }
        }
        if let Some(g) = grid {
            let (edges, pixels) = g.worst();
            parts[1] += edges;
            parts[2] += pixels;
        }
        Estimate {
            cost: parts.iter().sum(),
            bytes: peak,
            parts,
        }
    }
}

/// The edge cost ([`PathStats::edge_cost`]) of `clip` and every clip around
/// it on a raster `h` tall, kept per clip in `memo`.
fn chain_edges(
    p: &Plan,
    base: &Transform,
    clip: u32,
    h: f64,
    any_rotation: bool,
    memo: &mut [Option<f64>],
) -> f64 {
    // Walk out to the first clip already known, then back in.
    let mut path = Vec::new();
    let mut at = Some(clip);
    let mut known = 0.0;
    while let Some(c) = at {
        if let Some(v) = memo[c as usize] {
            known = v;
            break;
        }
        path.push(c);
        at = p.clips[c as usize].parent;
    }
    for c in path.into_iter().rev() {
        let own = match p.clips[c as usize].shape {
            Some(Shape::Path(i, t)) => p.paths[i as usize].edge_cost(
                &p.spans[i as usize],
                &base.pre_concat(t),
                h,
                any_rotation,
            ),
            Some(Shape::Rect(r)) => {
                let d = transformed(base, r);
                let tall = if any_rotation {
                    libm::hypot((d[2] - d[0]) as f64, (d[3] - d[1]) as f64)
                } else {
                    (d[3] - d[1]) as f64
                };
                (2.0 * tall.clamp(0.0, h) + 4.0) * W_ROW
            }
            None => 0.0,
        };
        known += own;
        memo[c as usize] = Some(known);
    }
    known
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
                clip_ids: Vec::new(),
                next_id: 0,
                last_mask: None,
                bounds: None,
                layers: Vec::new(),
                layer_bounds: Vec::new(),
                open: Vec::new(),
                paths: Default::default(),
                plan: Plan::default(),
                mask_fixed: Vec::new(),
                refused: false,
                why: Complexity::default(),
            };
            if !db.paint_colr(font, glyph, [0, 0, 0, 255], &mut m) {
                return ColorInfo::default();
            }
            ColorInfo {
                // y up to y down.
                bounds: m.bounds.map(|b| [b[0], -b[3], b[2], -b[1]]),
                outlines: m.layers,
                layers: m.layer_bounds,
                refused: m.refused,
                why: m.why,
                plan: m.plan,
            }
        }
        ColorKind::Bitmap { strike_ppem } => {
            // The header only: the image is decoded when drawn.
            let Some(b) = db.bitmap_header(font, glyph, strike_ppem as f32) else {
                return ColorInfo::default();
            };
            let (bw, bh) = b.placed;
            let upem = db.units_per_em(font) as f32;
            let u = upem / b.ppem.max(1) as f32;
            // Room for bilinear filtering at the edges.
            let pad = upem * 0.02;
            let x0 = b.x as f32 * u;
            let x1 = (b.x as f32 + bw as f32) * u;
            let y0 = -(b.y as f32 + bh as f32) * u;
            let y1 = -(b.y as f32) * u;
            let bounds = [x0 - pad, y0 - pad, x1 + pad, y1 + pad];
            ColorInfo {
                bounds: Some(bounds),
                plan: Plan {
                    // One filtered draw of the image.
                    steps: vec![Step::Fill {
                        shape: Shape::Rect([bounds[0], -bounds[3], bounds[2], -bounds[1]]),
                        weight: 2.0,
                    }],
                    ..Plan::default()
                },
                ..ColorInfo::default()
            }
        }
    }
}

/// Color glyphs already rasterized during one draw of a text leaf, for reuse by
/// later occurrences that differ only by a whole-pixel offset.
#[derive(Default)]
pub(crate) struct Rasters {
    /// Rasters of whole glyphs and their top left corners.
    map: Anchors<(Option<Pixmap>, f32, f32)>,
    bytes: usize,
    /// Bitmap images decoded during this draw, kept up to
    /// [`crate::text_prep::DECODED_BYTES`] so each is decoded once.
    images: std::collections::HashMap<crate::text_prep::BitmapId, Option<Arc<Bitmap>>>,
    image_bytes: usize,
}

/// Most bytes of rasterized color glyphs kept for reuse in one leaf draw.
pub(crate) const RASTER_BYTES: usize = 32 << 20;

/// What a raster depends on besides where it is drawn: the glyph, how it is
/// drawn, the foreground color, and the linear part of its transform (bits).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct AnchorKey {
    font: u32,
    glyph: u16,
    kind: ColorKind,
    foreground: [u8; 4],
    linear: [u32; 4],
}

impl AnchorKey {
    pub(crate) fn new(
        font: FontId,
        glyph: u16,
        kind: ColorKind,
        foreground: [u8; 4],
        ts: &Transform,
    ) -> Self {
        AnchorKey {
            font: font.0,
            glyph,
            kind,
            foreground,
            linear: [ts.sx, ts.kx, ts.ky, ts.sy].map(f32::to_bits),
        }
    }
}

/// How far (pixels) from a whole-pixel offset of an earlier copy a glyph may
/// be drawn and still reuse its raster. Copies the layout places at the same
/// fraction of a pixel differ by rounding only (far less); the shift is
/// invisible.
const SNAP: f32 = 1.0 / 256.0;

/// Rasters (or anything else) by the copy of a glyph they were made for:
/// another copy reuses one when it lies a whole number of pixels away, up
/// to [`SNAP`]. Drawing and the check made before it find copies alike.
pub(crate) struct Anchors<T> {
    map: std::collections::HashMap<AnchorKey, Vec<(f32, f32, T)>>,
}

impl<T> Default for Anchors<T> {
    fn default() -> Self {
        Anchors {
            map: Default::default(),
        }
    }
}

impl<T> Anchors<T> {
    /// What was kept for a copy of `key` a whole number of pixels from
    /// (`tx`, `ty`), and that number on each axis.
    pub(crate) fn find(&self, key: &AnchorKey, tx: f32, ty: f32) -> Option<(&T, f32, f32)> {
        self.map.get(key)?.iter().find_map(|(ax, ay, t)| {
            let (dx, dy) = (tx - ax, ty - ay);
            let (nx, ny) = (dx.round(), dy.round());
            ((dx - nx).abs() <= SNAP && (dy - ny).abs() <= SNAP).then_some((t, nx, ny))
        })
    }

    pub(crate) fn insert(&mut self, key: AnchorKey, tx: f32, ty: f32, t: T) {
        self.map.entry(key).or_default().push((tx, ty, t));
    }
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
    if full[2].min(pw) <= full[0].max(0.0) || full[3].min(ph) <= full[1].max(0.0) {
        return;
    }
    // A glyph no larger than the canvas is rasterized whole, also when the
    // target cuts it, so every copy at the same sub-pixel position reuses
    // one raster; a larger one only where the target shows it.
    let (cw, ch) = engine.canvas();
    let whole = ((full[2] - full[0]) as f64) <= cw && ((full[3] - full[1]) as f64) <= ch;
    let [x0, y0, x1, y1] = if whole {
        full
    } else {
        [
            full[0].max(0.0),
            full[1].max(0.0),
            full[2].min(pw),
            full[3].min(ph),
        ]
    };
    let key = AnchorKey::new(font, glyph, kind, foreground, &ts);
    let fresh;
    let (raster, x0, y0): (&Pixmap, f32, f32) = match whole
        .then(|| rasters.map.find(&key, ts.tx, ts.ty))
        .flatten()
    {
        Some(((Some(p), ax, ay), dx, dy)) => (p, *ax + dx, *ay + dy),
        Some(((None, ..), ..)) => return,
        None => {
            let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
            let local = Transform::from_translate(-x0, -y0).pre_concat(ts);
            fresh = rasterize(engine, font, glyph, kind, local, foreground, w, h, rasters);
            if whole && rasters.bytes + (w * h * 4) as usize <= RASTER_BYTES {
                rasters.bytes += (w * h * 4) as usize;
                rasters
                    .map
                    .insert(key, ts.tx, ts.ty, (fresh.clone(), x0, y0));
            }
            match &fresh {
                Some(p) => (p, x0, y0),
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
    rasters: &mut Rasters,
) -> Option<Pixmap> {
    let mut glyph_pm = Pixmap::new(w, h)?;
    match kind {
        ColorKind::Outline => return None,
        ColorKind::Colr0 | ColorKind::Colr1 => {
            let outline = |g: u16| engine.glyph(font, g).map(|p| p.into_owned());
            let info = engine.color_info(font, glyph, kind);
            // Text checks its glyphs against the budgets before drawing
            // (and fails the frame rather than leave a glyph out).
            if info.refused {
                return None;
            }
            paint_colr(
                &engine.db,
                font,
                glyph,
                &info,
                &outline,
                local,
                foreground,
                &mut glyph_pm,
            );
        }
        ColorKind::Bitmap { strike_ppem } => draw_bitmap(
            engine,
            &mut glyph_pm,
            font,
            glyph,
            strike_ppem,
            local,
            rasters,
        ),
    }
    Some(glyph_pm)
}

/// Paints the COLR glyph `glyph` measured as `info` into `pm` with `local`
/// (font units, y down, to the pixmap); `outline` gives the outlines of the
/// font's glyphs (font units, y down).
#[allow(clippy::too_many_arguments)]
fn paint_colr(
    db: &FontDb,
    font: FontId,
    glyph: u16,
    info: &ColorInfo,
    outline: &dyn Fn(u16) -> Option<Path>,
    local: Transform,
    foreground: [u8; 4],
    pm: &mut Pixmap,
) {
    let mut canvas = Canvas {
        glyph: outline,
        base: local.pre_concat(flip()),
        transforms: Vec::new(),
        outline: Outline::Unset,
        serial: 0,
        clips: Vec::new(),
        layers: Vec::new(),
        layer_bounds: &info.layers,
        next_layer: 0,
        skipped_layers: 0,
        target: pm,
        reach: db.units_per_em(font) as f32 * 4.0,
        mask: None,
        clip_ids: Vec::new(),
        next_id: 0,
    };
    db.paint_colr(font, glyph, foreground, &mut canvas);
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
    rasters: &mut Rasters,
) {
    let upem = engine.units_per_em(font);
    let Some((id, iw, ih)) = engine.bitmap_id(font, glyph, strike) else {
        return;
    };
    let b: Arc<Bitmap> = match rasters.images.get(&id) {
        Some(Some(b)) => b.clone(),
        Some(None) => return,
        None => {
            let b = engine.bitmap(font, glyph, strike);
            let bytes = 4 * iw as usize * ih as usize;
            if rasters.image_bytes + bytes <= crate::text_prep::DECODED_BYTES {
                rasters.image_bytes += bytes;
                rasters.images.insert(id, b.clone());
            }
            match b {
                Some(b) => b,
                None => return,
            }
        }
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

    /// The estimate of `glyph` of the fixture `name` at `px` pixels per em
    /// on a canvas `side` pixels square.
    fn cost_at(name: &str, glyph: u16, px: f32, side: f64) -> Option<(ColorInfo, Estimate)> {
        let (db, font) = fixture(name)?;
        let info = measure(&db, font, glyph, ColorKind::Colr1);
        let k = px / db.units_per_em(font) as f32;
        let b = info.bounds?;
        let w = (((b[2] - b[0]) * k) as f64 + 3.0).min(side);
        let h = (((b[3] - b[1]) * k) as f64 + 3.0).min(side);
        let e = info.estimate(&Transform::from_scale(k, k), w, h);
        Some((info, e))
    }

    /// The cost of the plain smile (a gradient body and two solid eyes)
    /// grows with the pixels it covers: about 9 times from 300 to 900 px.
    #[test]
    fn the_cost_grows_with_the_size() {
        let (Some((_, small)), Some((_, large))) = (
            cost_at("COLRv1", 3, 300.0, 4096.0),
            cost_at("COLRv1", 3, 900.0, 4096.0),
        ) else {
            return;
        };
        assert!(large.cost > 6.0 * small.cost, "{small:?} {large:?}");
        assert!(
            large.fits() && large.cost < GLYPH_BUDGET / 100.0,
            "{large:?}"
        );
        // The pixels filled: 3 x 756 x 756 for the gradient body, about 1.7
        // million, and a little for the eyes.
        assert!(
            large.parts[2] > 1.7e6 && large.parts[2] < 2.0e6,
            "{large:?}"
        );
    }

    /// Far zoomed in, a glyph is much taller than the canvas: only the edges
    /// that a band as tall as the canvas meets cross its rows. A 100 px smile
    /// zoomed 1,000 times fits the budget.
    #[test]
    fn far_zoomed_glyphs_count_the_edges_the_canvas_shows() {
        let (Some((_, near)), Some((info, far))) = (
            cost_at("COLRv1", 3, 1000.0, 1080.0),
            cost_at("COLRv1", 3, 100_000.0, 1080.0),
        ) else {
            return;
        };
        assert!(far.fits(), "{far:?}");
        assert!(far.cost < 3.0 * near.cost, "{near:?} {far:?}");
        // The body circle's 64 edges, against at most a few in any band.
        let body = &info.plan.spans[0];
        assert!(body.lows.len() >= 32, "{}", body.lows.len());
        assert!(body.most_in_band(1.0) <= 4);
        assert_eq!(body.most_in_band(1e6), body.lows.len() as u64);
    }

    /// A curve is flattened into more segments the more it bends on the
    /// device, up to 64.
    #[test]
    fn curves_are_charged_for_their_segments() {
        // 100 curves bending 4 font units each (a square root of 2).
        let path = PathStats {
            bbox: [0.0, 0.0, 1000.0, 1000.0],
            points: 200,
            edges: 200,
            dx: 1000.0,
            dy: 1000.0,
            tangles: 0.0,
            curves: 100,
            bends: 200.0,
        };
        let spans = Spans::default();
        let at = |p: &PathStats, k: f32| {
            p.edge_cost(&spans, &Transform::from_scale(k, k), 4096.0, false)
        };
        let straight = PathStats {
            curves: 0,
            bends: 0.0,
            ..path
        };
        let segments = |k: f32| (at(&path, k) - at(&straight, k)) / W_SEGMENT;
        assert!(segments(0.01) >= 2.0 * path.curves as f64);
        assert!(segments(4.0) > segments(1.0));
        assert_eq!(segments(1e4), 64.0 * path.curves as f64);
    }

    /// Bounding any rotation bounds each angle.
    #[test]
    fn any_rotation_bounds_every_angle() {
        for (name, glyph) in [("COLRv1", 3), ("COLRv1Gradients", 3), ("COLRv1Remask", 3)] {
            let Some((db, font)) = fixture(name) else {
                return;
            };
            let info = measure(&db, font, glyph, ColorKind::Colr1);
            let Some(b) = info.bounds else {
                continue;
            };
            for px in [40.0f32, 400.0, 1500.0] {
                let k = px / db.units_per_em(font) as f32;
                let d = libm::hypotf(b[2] - b[0], b[3] - b[1]) * k + 3.0;
                let any =
                    info.estimate_with(&Transform::from_scale(k, k), d as f64, d as f64, true);
                for angle in [0.0f32, 1.0, 10.0, 30.0, 45.0, 60.0, 89.0, 90.0, 135.0] {
                    let (cos, sin) = crate::layout::cos_sin(angle);
                    let m = Transform::from_row(cos, sin, -sin, cos, 0.0, 0.0).pre_scale(k, k);
                    let r = crate::layout::rect_bounds(
                        &m.pre_concat(flip()),
                        b[0],
                        -b[3],
                        b[2] - b[0],
                        b[3] - b[1],
                    );
                    let e = info.estimate(
                        &m.pre_concat(flip()),
                        (r[2] - r[0]) as f64 + 3.0,
                        (r[3] - r[1]) as f64 + 3.0,
                    );
                    assert!(
                        e.cost <= any.cost * 1.0001 && e.bytes <= any.bytes * 1.0001,
                        "{name} {px} {angle}: {e:?} > {any:?}"
                    );
                }
            }
        }
    }

    /// Paints under the same outer clip share one mask: the nested clip
    /// fixture builds the body mask once for its three paints.
    #[test]
    fn paints_under_the_same_clips_share_a_mask() {
        let Some((db, font)) = fixture("COLRv1NestedClip") else {
            return;
        };
        let info = measure(&db, font, 3, ColorKind::Colr1);
        let masks = info
            .plan
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Mask { .. }))
            .count();
        assert_eq!(masks, 1);
    }

    /// Every mask built charges every outline of its clips again: 100 masks
    /// of a 2,000-point zigzag cost at least 100 rasterizations of it, which
    /// is over the budget at any size.
    #[test]
    fn rebuilt_masks_charge_their_clip_outlines_each_time() {
        let Some((info, e)) = cost_at("COLRv1Remask", 3, 10.0, 4096.0) else {
            return;
        };
        let masks = info
            .plan
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Mask { .. }))
            .count();
        assert_eq!(masks, 100);
        let zigzag = info
            .plan
            .paths
            .iter()
            .max_by_key(|p| p.points)
            .copied()
            .expect("paths");
        assert_eq!(zigzag.points, 2001);
        assert!(
            info.plan.fixed >= 100.0 * zigzag.fixed(),
            "{:?}",
            info.plan.fixed
        );
        assert!(e.cost > GLYPH_BUDGET, "{e:?}");
    }

    /// The edges of a star polygon cross one another almost everywhere,
    /// which costs the rasterizer whatever the size: three fills of a
    /// 3,000-point star are refused at any size. A circle of the plain
    /// fixture has hardly any possible crossings.
    #[test]
    fn crossing_edges_are_charged_whatever_the_size() {
        let (Some((db, font)), Some((plain, _))) = (
            fixture("COLRv1Tangled"),
            cost_at("COLRv1", 3, 100.0, 4096.0),
        ) else {
            return;
        };
        let info = measure(&db, font, 3, ColorKind::Colr1);
        assert!(info.refused);
        let star = info.plan.paths[0];
        assert_eq!(star.points, 3001);
        // A star of n points crosses itself about n * n / 2 times.
        assert!(star.tangles >= 4.5e6, "{}", star.tangles);
        for p in &plain.plan.paths {
            assert!(p.tangles < 2000.0, "{p:?}");
        }
    }

    /// Sixteen nested composites hold sixteen layers at once: over the
    /// memory limit at 4,000 px, within it at 2,000 px.
    #[test]
    fn nested_layers_count_their_memory() {
        let (Some((_, big)), Some((_, smaller))) = (
            cost_at("COLRv1Nested", 3, 4000.0, 4096.0),
            cost_at("COLRv1Nested", 3, 2000.0, 4096.0),
        ) else {
            return;
        };
        assert!(big.bytes > MAX_GLYPH_BYTES, "{big:?}");
        assert!(!big.fits());
        assert!(smaller.bytes < MAX_GLYPH_BYTES / 1.2, "{smaller:?}");
        assert!(smaller.fits());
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
mod cost_measure {
    //! Local measurements of the cost model against a real font or fonts
    //! built to be slow; no such font is checked in. `FASTFRAMES_COLR_FONT`
    //! holds absolute font paths separated by `:`, `FASTFRAMES_COLR_SIZES`
    //! sizes in pixels per em (default 100,900,2000) and
    //! `FASTFRAMES_COLR_GLYPHS` glyph ids (default: every COLR glyph).
    use super::*;

    fn env_list<T: std::str::FromStr>(name: &str, sep: char) -> Option<Vec<T>> {
        let v = std::env::var(name).ok()?;
        Some(v.split(sep).filter_map(|s| s.trim().parse().ok()).collect())
    }

    fn fonts() -> Vec<(String, FontDb, FontId)> {
        let Ok(paths) = std::env::var("FASTFRAMES_COLR_FONT") else {
            println!("set FASTFRAMES_COLR_FONT to font paths");
            return Vec::new();
        };
        paths
            .split(':')
            .map(|path| {
                let data = std::fs::read(path).expect("font reads");
                let mut db = FontDb::new();
                let font = db.add("f", Arc::new(data)).expect("font loads");
                (path.to_string(), db, font)
            })
            .collect()
    }

    fn glyphs(db: &FontDb, font: FontId) -> Vec<u16> {
        env_list("FASTFRAMES_COLR_GLYPHS", ',').unwrap_or_else(|| {
            (0..=u16::MAX)
                .filter(|g| {
                    matches!(
                        db.color_kind(font, *g, 64.0),
                        ColorKind::Colr0 | ColorKind::Colr1
                    )
                })
                .collect()
        })
    }

    /// The transform and raster of a glyph at `px` pixels per em, as text
    /// draws it on a canvas `side` pixels square.
    fn placed(
        db: &FontDb,
        font: FontId,
        info: &ColorInfo,
        px: f32,
        side: f32,
    ) -> (Transform, u32, u32) {
        let k = px / db.units_per_em(font) as f32;
        let b = info.bounds.unwrap_or([0.0; 4]);
        // `FASTFRAMES_COLR_ROTATE` turns the glyphs by that many degrees.
        let turn: f32 = std::env::var("FASTFRAMES_COLR_ROTATE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0);
        let (cos, sin) = crate::layout::cos_sin(turn);
        let ts = Transform::from_row(cos * k, sin * k, -sin * k, cos * k, 0.0, 0.0);
        let r = crate::layout::rect_bounds(&ts, b[0], b[1], b[2] - b[0], b[3] - b[1]);
        let (x0, y0) = (r[0].floor() - 1.0, r[1].floor() - 1.0);
        let w = (r[2].ceil() + 1.0 - x0).clamp(0.0, side);
        let h = (r[3].ceil() + 1.0 - y0).clamp(0.0, side);
        (
            Transform::from_translate(-x0, -y0).pre_concat(ts),
            w as u32,
            h as u32,
        )
    }

    /// Prints the cost of every COLR glyph at each size and the largest
    /// outline any of them uses.
    #[test]
    #[ignore]
    fn colr_cost_distribution() {
        let sizes: Vec<f32> =
            env_list("FASTFRAMES_COLR_SIZES", ',').unwrap_or(vec![100.0, 900.0, 2000.0]);
        for (path, db, font) in fonts() {
            let start = std::time::Instant::now();
            let mut biggest = (0u64, 0u16);
            let mut refused = 0;
            let mut costs: Vec<Vec<(f64, f64, u16)>> = vec![Vec::new(); sizes.len()];
            let gs = glyphs(&db, font);
            for &g in &gs {
                let kind = db.color_kind(font, g, 64.0);
                let info = measure(&db, font, g, kind);
                for p in &info.plan.paths {
                    biggest = biggest.max((p.points, g));
                }
                if info.refused {
                    refused += 1;
                    continue;
                }
                for (i, px) in sizes.iter().enumerate() {
                    let (local, w, h) = placed(&db, font, &info, *px, 4096.0);
                    let e = info.estimate(&local.pre_concat(flip()), w as f64, h as f64);
                    costs[i].push((e.cost, e.bytes, g));
                }
            }
            println!(
                "{path}: {} glyphs in {:?}, {refused} refused",
                gs.len(),
                start.elapsed()
            );
            println!(
                "largest outline: {} points (glyph {})",
                biggest.0, biggest.1
            );
            for (px, c) in sizes.iter().zip(costs.iter_mut()) {
                if c.is_empty() {
                    continue;
                }
                c.sort_by(|a, b| a.0.total_cmp(&b.0));
                let n = c.len();
                let at = |p: usize| c[(n - 1) * p / 100].0;
                let bytes = c.iter().map(|x| x.1).fold(0.0, f64::max);
                println!(
                    "{px} px: cost p50 {:.3e} p99 {:.3e} max {:.3e} (glyph {}), most bytes {:.1} MB",
                    at(50),
                    at(99),
                    at(100),
                    c[n - 1].2,
                    bytes / 1e6
                );
            }
        }
    }

    /// Times drawing glyphs (measuring included) against their estimated
    /// cost, slowest first.
    #[test]
    #[ignore]
    fn colr_cost_timing() {
        let sizes: Vec<f32> =
            env_list("FASTFRAMES_COLR_SIZES", ',').unwrap_or(vec![100.0, 900.0, 2000.0]);
        let mut rows = Vec::new();
        for (path, db, font) in fonts() {
            let name = path.rsplit('/').next().unwrap_or("").to_string();
            for g in glyphs(&db, font) {
                let kind = db.color_kind(font, g, 64.0);
                for px in &sizes {
                    let start = std::time::Instant::now();
                    let info = measure(&db, font, g, kind);
                    let measured = start.elapsed().as_secs_f64();
                    if info.refused {
                        rows.push((measured, 0.0, f64::INFINITY, name.clone(), g, *px));
                        continue;
                    }
                    let (local, w, h) = placed(&db, font, &info, *px, 4096.0);
                    let e = info.estimate(&local.pre_concat(flip()), w as f64, h as f64);
                    let Some(mut pm) = Pixmap::new(w.max(1), h.max(1)) else {
                        continue;
                    };
                    let outline = |o: u16| crate::text_prep::outline(&db, font, o);
                    // The quickest of three draws, to see past a busy machine.
                    let mut took = f64::INFINITY;
                    for _ in 0..3 {
                        let start = std::time::Instant::now();
                        paint_colr(
                            &db,
                            font,
                            g,
                            &info,
                            &outline,
                            local,
                            [0, 0, 0, 255],
                            &mut pm,
                        );
                        took = took.min(start.elapsed().as_secs_f64() + measured);
                    }
                    rows.push((
                        took,
                        e.bytes,
                        e.cost,
                        format!("{name} [{}]", e.parts.map(|v| format!("{v:.1e}")).join(" ")),
                        g,
                        *px,
                    ));
                }
            }
        }
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        // `FASTFRAMES_COLR_ORDER=rate` lists the draws over 10 ms by time per
        // cost unit instead of by time.
        if std::env::var("FASTFRAMES_COLR_ORDER").is_ok_and(|v| v == "rate") {
            let rate = |r: &(f64, f64, f64, String, u16, f32)| {
                if r.2.is_finite() && r.0 > 0.01 {
                    r.0 / r.2
                } else {
                    0.0
                }
            };
            rows.sort_by(|a, b| rate(b).total_cmp(&rate(a)));
        }
        let worst = rows
            .iter()
            .filter(|r| r.2.is_finite() && r.0 > 0.01)
            .map(|r| r.0 * 1e9 / r.2)
            .fold(0.0, f64::max);
        println!("most ns per cost unit (draws over 10 ms): {worst:.3}");
        for (took, bytes, cost, name, g, px) in rows.iter().take(40) {
            println!(
                "{name} glyph {g} at {px} px: {:.3} s, cost {cost:.3e} ({:.2} ns/unit), {:.1} MB, fits {}",
                took,
                took * 1e9 / cost,
                bytes / 1e6,
                *cost <= GLYPH_BUDGET && *bytes <= MAX_GLYPH_BYTES
            );
        }
    }
}
