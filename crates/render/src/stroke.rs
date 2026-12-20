//! Stroke styling and path measurement: trims, dashes, caps and joins, and
//! arc-length lookups shared with motion paths.
//!
//! Lengths come from curves flattened at a fixed tolerance in path units, so
//! lengths, trims and dashes are the same on every platform and at every
//! scale. What is drawn is cut from the original lines and curves, so a
//! trimmed or dashed curve stays a curve however far it is scaled up.

use fastframes_doc::{Derived, SStroke, StrokeCap, StrokeJoin};
use tiny_skia::{LineCap, LineJoin, Path, PathBuilder, PathSegment, Point, Stroke};

/// Flattening tolerance for measuring, in path units.
pub(crate) const TOLERANCE: f32 = 0.1;

/// The most line pieces one curve is flattened into for measuring; a curve
/// long and bent enough to need more is measured a little less precisely.
const MAX_CURVE_PIECES: usize = 256;

/// A dash pattern that would cut the stroke into more pieces than this is
/// drawn solid instead; at that density the gaps are not visible anyway.
pub(crate) const MAX_DASH_PIECES: f32 = 100_000.0;

/// The miter limit of shape and text strokes.
pub(crate) const MITER_LIMIT: f32 = 4.0;

type P = [f32; 2];

fn lerp(a: P, b: P, t: f32) -> P {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// One line or curve of a path, with its start point.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Seg {
    Line(P, P),
    Quad(P, P, P),
    Cubic(P, P, P, P),
}

impl Seg {
    fn start(&self) -> P {
        match *self {
            Seg::Line(a, _) | Seg::Quad(a, _, _) | Seg::Cubic(a, _, _, _) => a,
        }
    }

    fn end(&self) -> P {
        match *self {
            Seg::Line(_, b) | Seg::Quad(_, _, b) | Seg::Cubic(_, _, _, b) => b,
        }
    }

    fn eval(&self, t: f32) -> P {
        match *self {
            Seg::Line(a, b) => lerp(a, b, t),
            Seg::Quad(a, c, b) => lerp(lerp(a, c, t), lerp(c, b, t), t),
            Seg::Cubic(a, c1, c2, b) => {
                let (ab, bc, cd) = (lerp(a, c1, t), lerp(c1, c2, t), lerp(c2, b, t));
                lerp(lerp(ab, bc, t), lerp(bc, cd, t), t)
            }
        }
    }

    /// The tangent at `t` (not normalized; zero where the curve stalls).
    fn deriv(&self, t: f32) -> P {
        let d = |a: P, b: P| [b[0] - a[0], b[1] - a[1]];
        match *self {
            Seg::Line(a, b) => d(a, b),
            Seg::Quad(a, c, b) => {
                let p = lerp(d(a, c), d(c, b), t);
                [2.0 * p[0], 2.0 * p[1]]
            }
            Seg::Cubic(a, c1, c2, b) => {
                let (u, v, w) = (d(a, c1), d(c1, c2), d(c2, b));
                let p = lerp(lerp(u, v, t), lerp(v, w, t), t);
                [3.0 * p[0], 3.0 * p[1]]
            }
        }
    }

    /// De Casteljau: the parts before and after `t`.
    fn split(&self, t: f32) -> (Seg, Seg) {
        match *self {
            Seg::Line(a, b) => {
                let m = lerp(a, b, t);
                (Seg::Line(a, m), Seg::Line(m, b))
            }
            Seg::Quad(a, c, b) => {
                let (ac, cb) = (lerp(a, c, t), lerp(c, b, t));
                let m = lerp(ac, cb, t);
                (Seg::Quad(a, ac, m), Seg::Quad(m, cb, b))
            }
            Seg::Cubic(a, c1, c2, b) => {
                let (ab, bc, cd) = (lerp(a, c1, t), lerp(c1, c2, t), lerp(c2, b, t));
                let (abc, bcd) = (lerp(ab, bc, t), lerp(bc, cd, t));
                let m = lerp(abc, bcd, t);
                (Seg::Cubic(a, ab, abc, m), Seg::Cubic(m, bcd, cd, b))
            }
        }
    }

    /// The part from `t0` to `t1` (`0 <= t0 <= t1 <= 1`).
    fn sub(&self, t0: f32, t1: f32) -> Seg {
        let t1 = t1.clamp(0.0, 1.0);
        let t0 = t0.clamp(0.0, t1);
        let head = if t1 < 1.0 { self.split(t1).0 } else { *self };
        if t0 <= 0.0 {
            head
        } else if t1 <= 0.0 {
            let p = self.start();
            Seg::Line(p, p)
        } else {
            head.split(t0 / t1).1
        }
    }

    /// Appends the segment from the builder's current point.
    fn emit(&self, pb: &mut PathBuilder) {
        match *self {
            Seg::Line(_, b) => pb.line_to(b[0], b[1]),
            Seg::Quad(_, c, b) => pb.quad_to(c[0], c[1], b[0], b[1]),
            Seg::Cubic(_, c1, c2, b) => pb.cubic_to(c1[0], c1[1], c2[0], c2[1], b[0], b[1]),
        }
    }
}

/// Where a length falls: the flattened piece, the segment and its parameter.
#[derive(Clone, Copy)]
struct Spot {
    piece: usize,
    seg: usize,
    t: f32,
}

struct Contour {
    segs: Vec<Seg>,
    /// The flattened polyline that measures the segments.
    pts: Vec<P>,
    /// `cum[i]`: the length from the contour start to `pts[i]`.
    cum: Vec<f32>,
    /// `pieces[i]`, the piece from `pts[i]` to `pts[i + 1]`: its segment and
    /// that segment's parameter range.
    pieces: Vec<(usize, f32, f32)>,
    closed: bool,
    /// Where the contour starts in the length of the whole path.
    start: f32,
}

impl Contour {
    fn len(&self) -> f32 {
        self.cum.last().copied().unwrap_or(0.0)
    }

    /// The spot at contour length `s`. At the joint of two pieces, `after`
    /// picks the later piece, otherwise the earlier one. Within a piece the
    /// segment parameter is interpolated by length; pieces are short enough
    /// (0.1 units from the curve) for that to stay on the measured length.
    fn locate(&self, s: f32, after: bool) -> Option<Spot> {
        let n = self.pieces.len();
        if n == 0 {
            return None;
        }
        let ends = &self.cum[1..];
        let i = if after {
            ends.partition_point(|&c| c <= s)
        } else {
            ends.partition_point(|&c| c < s)
        }
        .min(n - 1);
        let span = self.cum[i + 1] - self.cum[i];
        let f = if span > 0.0 {
            ((s - self.cum[i]) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (seg, t0, t1) = self.pieces[i];
        Some(Spot {
            piece: i,
            seg,
            t: t0 + (t1 - t0) * f,
        })
    }

    /// The direction of the flattened piece `i`, in degrees; pieces of zero
    /// length take the direction of the next piece that has one, else of the
    /// previous one.
    fn piece_angle(&self, i: usize) -> f32 {
        let dir = |j: usize| {
            let (a, b) = (self.pts[j], self.pts[j + 1]);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            (dx != 0.0 || dy != 0.0).then(|| libm::atan2f(dy, dx).to_degrees())
        };
        let pieces = self.pts.len().saturating_sub(1);
        (i..pieces)
            .find_map(dir)
            .or_else(|| (0..i.min(pieces)).rev().find_map(dir))
            .unwrap_or(0.0)
    }

    /// Emits the segments from `from` to `to` (`to` not before `from`),
    /// continuing the current subpath. Returns whether anything was emitted.
    fn run(&self, pb: &mut PathBuilder, from: Spot, to: Spot) -> bool {
        let mut emitted = false;
        let mut emit = |s: Seg| {
            // Lines without length add nothing but could disturb a join.
            if !matches!(s, Seg::Line(a, b) if a == b) {
                s.emit(pb);
                emitted = true;
            }
        };
        if from.seg == to.seg {
            emit(self.segs[from.seg].sub(from.t, to.t));
        } else {
            emit(self.segs[from.seg].sub(from.t, 1.0));
            for s in &self.segs[from.seg + 1..to.seg] {
                emit(*s);
            }
            emit(self.segs[to.seg].sub(0.0, to.t));
        }
        emitted
    }

    /// Appends the part from contour length `a` to `b` as one subpath. On a
    /// closed contour `b` may pass its length, up to one more lap: the part
    /// then runs through the start point without a break, so the corner
    /// there keeps its join.
    fn append(&self, pb: &mut PathBuilder, a: f32, b: f32) {
        let len = self.len();
        let (a, b) = if self.closed && a >= len && len > 0.0 {
            (a - len, b - len)
        } else {
            (a, b)
        };
        let Some(first) = self.locate(a, true) else {
            // A lone point: a dot with round caps.
            if let Some(p) = self.pts.first() {
                pb.move_to(p[0], p[1]);
                pb.line_to(p[0], p[1]);
            }
            return;
        };
        if a <= 0.0 && b >= len {
            let p = self.segs[0].start();
            pb.move_to(p[0], p[1]);
            let last = self.segs.len() - 1;
            let end = Spot {
                piece: self.pieces.len() - 1,
                seg: last,
                t: 1.0,
            };
            let start = Spot {
                piece: 0,
                seg: 0,
                t: 0.0,
            };
            if !self.run(pb, start, end) {
                pb.line_to(p[0], p[1]);
            }
            if self.closed {
                pb.close();
            }
            return;
        }
        let p = self.segs[first.seg].eval(first.t);
        pb.move_to(p[0], p[1]);
        let emitted = if b <= len {
            let to = self.locate(b, false).unwrap_or(first);
            b > a && self.run(pb, first, to)
        } else {
            let end = Spot {
                piece: self.pieces.len() - 1,
                seg: self.segs.len() - 1,
                t: 1.0,
            };
            let start = Spot {
                piece: 0,
                seg: 0,
                t: 0.0,
            };
            let to = self.locate(b - len, false).unwrap_or(start);
            let one = self.run(pb, first, end);
            self.run(pb, start, to) || one
        };
        if !emitted {
            pb.line_to(p[0], p[1]);
        }
    }
}

/// A path measured by flattening, keeping its original segments for drawing.
pub(crate) struct Measured {
    contours: Vec<Contour>,
    total: f32,
}

/// How many line pieces flatten a curve whose control polygon bends by `dd`
/// (the largest second difference) to within `tol`.
fn pieces(dd: f32, tol: f32) -> usize {
    let n = (dd / tol).sqrt().ceil();
    if n.is_finite() {
        (n as usize).clamp(1, MAX_CURVE_PIECES)
    } else {
        MAX_CURVE_PIECES
    }
}

fn second_diff(a: P, b: P, c: P) -> f32 {
    let (x, y) = (a[0] - 2.0 * b[0] + c[0], a[1] - 2.0 * b[1] + c[1]);
    (x * x + y * y).sqrt()
}

fn xy(p: Point) -> P {
    [p.x, p.y]
}

impl Contour {
    fn new(p: P) -> Contour {
        Contour {
            segs: Vec::new(),
            pts: vec![p],
            cum: vec![0.0],
            pieces: Vec::new(),
            closed: false,
            start: 0.0,
        }
    }

    /// Adds `seg`, flattened into `n` pieces of equal parameter steps.
    fn push(&mut self, seg: Seg, n: usize) {
        let k = self.segs.len();
        self.segs.push(seg);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let p = if i == n { seg.end() } else { seg.eval(t) };
            let prev = *self.pts.last().unwrap_or(&p);
            let (dx, dy) = (p[0] - prev[0], p[1] - prev[1]);
            let step = (dx * dx + dy * dy).sqrt();
            let step = if step.is_finite() { step } else { 0.0 };
            self.cum
                .push(self.cum.last().copied().unwrap_or(0.0) + step);
            self.pts.push(p);
            self.pieces.push((k, (i - 1) as f32 / n as f32, t));
        }
    }

    fn last(&self) -> P {
        *self.pts.last().unwrap_or(&[0.0, 0.0])
    }
}

impl Measured {
    pub fn new(path: &Path, tolerance: f32) -> Measured {
        let mut contours: Vec<Contour> = Vec::new();
        let mut cur: Option<Contour> = None;
        for seg in path.segments() {
            match seg {
                PathSegment::MoveTo(p) => {
                    contours.extend(cur.take());
                    cur = Some(Contour::new(xy(p)));
                }
                PathSegment::LineTo(p) => {
                    if let Some(c) = cur.as_mut() {
                        c.push(Seg::Line(c.last(), xy(p)), 1);
                    }
                }
                PathSegment::QuadTo(p1, p2) => {
                    if let Some(c) = cur.as_mut() {
                        let (a, b, d) = (c.last(), xy(p1), xy(p2));
                        let n = pieces(second_diff(a, b, d) / 4.0, tolerance);
                        c.push(Seg::Quad(a, b, d), n);
                    }
                }
                PathSegment::CubicTo(p1, p2, p3) => {
                    if let Some(c) = cur.as_mut() {
                        let (a, b, d, e) = (c.last(), xy(p1), xy(p2), xy(p3));
                        let dd = second_diff(a, b, d).max(second_diff(b, d, e));
                        c.push(Seg::Cubic(a, b, d, e), pieces(dd * 0.75, tolerance));
                    }
                }
                PathSegment::Close => {
                    if let Some(c) = cur.as_mut() {
                        let first = c.pts[0];
                        c.push(Seg::Line(c.last(), first), 1);
                        c.closed = true;
                    }
                }
            }
        }
        contours.extend(cur.take());
        let mut total = 0.0;
        for c in &mut contours {
            c.start = total;
            total += c.len();
        }
        Measured { contours, total }
    }

    pub fn length(&self) -> f32 {
        self.total
    }

    /// The only contour with length, when it is closed: a part that wraps
    /// past the end of such a path continues through its start point.
    fn single_closed(&self) -> Option<&Contour> {
        let mut long = self.contours.iter().filter(|c| c.len() > 0.0);
        match (long.next(), long.next()) {
            (Some(c), None) if c.closed => Some(c),
            _ => None,
        }
    }

    /// The point at arc length `s` (clamped to the path) and the path's
    /// direction there in degrees (`atan2` of the tangent), taken from the
    /// curve itself so it turns smoothly. A path without length gives its
    /// start point and 0.
    pub fn point_at(&self, s: f32) -> ([f32; 2], f32) {
        let Some(first) = self.contours.first() else {
            return ([0.0, 0.0], 0.0);
        };
        if self.total.is_nan() || self.total <= 0.0 {
            return (first.pts[0], 0.0);
        }
        let s = if s.is_nan() {
            0.0
        } else {
            s.clamp(0.0, self.total)
        };
        // The contour holding `s`; one without length never does.
        let c = self
            .contours
            .iter()
            .filter(|c| c.len() > 0.0)
            .find(|c| s <= c.start + c.len())
            .or_else(|| self.contours.iter().rev().find(|c| c.len() > 0.0))
            .unwrap_or(first);
        let Some(spot) = c.locate(s - c.start, false) else {
            return (c.pts[0], 0.0);
        };
        let seg = &c.segs[spot.seg];
        let d = seg.deriv(spot.t);
        let angle = if d[0] != 0.0 || d[1] != 0.0 {
            libm::atan2f(d[1], d[0]).to_degrees()
        } else {
            c.piece_angle(spot.piece)
        };
        (seg.eval(spot.t), angle)
    }

    /// The part of the path from arc length `from` to `to`, as one path with
    /// a subpath per contour it touches. `None` when it is empty.
    #[allow(dead_code)] // the drawing code appends parts directly
    pub fn segment(&self, from: f32, to: f32) -> Option<Path> {
        let mut pb = PathBuilder::new();
        self.append(&mut pb, from, to);
        pb.finish()
    }

    /// Appends the part from `from` to `to`. On a path whose only contour
    /// with length is closed, `to` may pass the total length (by up to one
    /// lap) to continue through the start point.
    fn append(&self, pb: &mut PathBuilder, from: f32, to: f32) {
        if from.is_nan() || to.is_nan() || from > to {
            return;
        }
        if to > self.total {
            if let Some(c) = self.single_closed() {
                c.append(pb, from - c.start, to - c.start);
                return;
            }
        }
        for c in &self.contours {
            let (a, b) = ((from - c.start).max(0.0), (to - c.start).min(c.len()));
            // A zero-length request still draws (a dot with round caps), but
            // only on the contour it falls in.
            if b > a || (b == a && from == to && a >= 0.0 && a <= c.len()) {
                c.append(pb, a, b);
                if from == to {
                    return;
                }
            }
        }
    }
}

/// The visible ranges of a trim `[start, end, offset]` over a length:
/// none, one, or two pieces when the offset wraps past the end.
fn trim_ranges(trim: [f32; 3], length: f32) -> Vec<(f32, f32)> {
    let [s, e, off] = trim.map(|v| if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) });
    let (lo, hi) = (s.min(e), s.max(e));
    if hi <= lo {
        return Vec::new();
    }
    let (mut a, mut b) = (lo + off, hi + off);
    if a >= 1.0 {
        a -= 1.0;
        b -= 1.0;
    }
    if b <= 1.0 {
        vec![(a * length, b * length)]
    } else {
        vec![(a * length, length), (0.0, (b - 1.0) * length)]
    }
}

/// The parts of `m` a trim leaves, in order. A part that wraps past the end
/// of a single closed outline stays one part running through its start.
fn trim_runs(m: &Measured, trim: [f32; 3]) -> Vec<(f32, f32)> {
    let r = trim_ranges(trim, m.length());
    if r.len() == 2 && m.single_closed().is_some() {
        vec![(r[0].0, m.length() + r[1].1)]
    } else {
        r
    }
}

/// Whether a trim keeps the whole stroke: its span covers the length,
/// whatever the offset.
fn is_whole(trim: [f32; 3]) -> bool {
    let [s, e] = [trim[0], trim[1]].map(|v| if v.is_nan() { 0.0 } else { v });
    s.min(e) <= 0.0 && s.max(e) >= 1.0
}

pub(crate) fn line_cap(c: StrokeCap) -> LineCap {
    match c {
        StrokeCap::Butt => LineCap::Butt,
        StrokeCap::Round => LineCap::Round,
        StrokeCap::Square => LineCap::Square,
    }
}

pub(crate) fn line_join(j: StrokeJoin) -> LineJoin {
    match j {
        StrokeJoin::Miter => LineJoin::Miter,
        StrokeJoin::Round => LineJoin::Round,
        StrokeJoin::Bevel => LineJoin::Bevel,
    }
}

/// How far a stroke of `st` can reach past its outline, in path units: a
/// miter up to its limit, a square cap by half a diagonal, otherwise half
/// the width.
pub(crate) fn reach(st: &SStroke) -> f32 {
    let half = st.width / 2.0;
    match (st.join, st.cap) {
        (StrokeJoin::Miter, _) => half * MITER_LIMIT,
        (_, StrokeCap::Square) => half * std::f32::consts::SQRT_2,
        _ => half,
    }
}

/// Whether `st`'s dash pattern is so fine over what its trim leaves of
/// `path` that it is drawn solid (see [`MAX_DASH_PIECES`]).
pub(crate) fn dash_too_dense(st: &SStroke, path: &Path) -> bool {
    if st.dash.is_empty() {
        return false;
    }
    let [s, e] = [st.trim[0], st.trim[1]].map(|v| if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) });
    let span = if is_whole(st.trim) {
        1.0
    } else {
        (s - e).abs()
    };
    let length = Measured::new(path, TOLERANCE).length() * span;
    let period: f32 = st.dash.iter().map(|v| v.max(0.0)).sum::<f32>()
        * if st.dash.len() % 2 == 1 { 2.0 } else { 1.0 };
    let count = st.dash.len() * if st.dash.len() % 2 == 1 { 2 } else { 1 };
    period > 0.0 && period.is_finite() && length / period * count as f32 > MAX_DASH_PIECES
}

/// The path to stroke after trim and dash, and the stroke style. The path
/// is `path` itself for a whole, solid stroke, and `None` when nothing of
/// the stroke is left. `cache`, when given, is a slot and the source `path`
/// was built from (its path data): the measured `path` is kept there for the
/// next call with the same source.
pub(crate) fn styled_stroke(
    path: &Path,
    st: &SStroke,
    cache: Option<(&Derived, &str)>,
) -> (Option<Path>, Stroke) {
    let stroke = Stroke {
        width: st.width,
        miter_limit: MITER_LIMIT,
        line_cap: line_cap(st.cap),
        line_join: line_join(st.join),
        dash: None,
    };
    let trimmed = !is_whole(st.trim);
    if st.dash.is_empty() && !trimmed {
        return (Some(path.clone()), stroke);
    }
    let m = match cache {
        Some((slot, source)) => slot.get_or_init(source, || Measured::new(path, TOLERANCE)),
        None => std::sync::Arc::new(Measured::new(path, TOLERANCE)),
    };
    let m = &*m;
    let runs = if trimmed {
        trim_runs(m, st.trim)
    } else {
        vec![(0.0, m.length())]
    };
    if runs.is_empty() {
        return (None, stroke);
    }
    let mut pb = PathBuilder::new();
    if st.dash.is_empty() || !dashed(&mut pb, m, &runs, &st.dash, st.dash_offset) {
        for &(a, b) in &runs {
            m.append(&mut pb, a, b);
        }
    }
    (pb.finish(), stroke)
}

/// Appends the parts `runs` of `m` cut by the dash pattern, which runs from
/// the start of the first part across all of them, shifted by `offset`.
/// Returns `false`, appending nothing, when the pattern draws solid: it has
/// no length, or is too fine to show.
fn dashed(
    pb: &mut PathBuilder,
    m: &Measured,
    runs: &[(f32, f32)],
    dash: &[f32],
    offset: f32,
) -> bool {
    let mut pattern: Vec<f32> = dash
        .iter()
        .map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 })
        .collect();
    if pattern.len() % 2 == 1 {
        pattern.extend_from_within(..);
    }
    let period: f32 = pattern.iter().sum();
    let length: f32 = runs.iter().map(|(a, b)| b - a).sum();
    if !(period > 0.0 && period.is_finite()) {
        return false;
    }
    if length / period * pattern.len() as f32 > MAX_DASH_PIECES {
        return false;
    }
    // Where the pattern is at the start of the path.
    let mut phase = if offset.is_finite() {
        offset.rem_euclid(period)
    } else {
        0.0
    };
    let mut i = 0;
    while phase >= pattern[i] && phase > 0.0 {
        phase -= pattern[i];
        i = (i + 1) % pattern.len();
        if i == 0 && phase >= period {
            phase = 0.0;
        }
    }
    let mut rem = pattern[i] - phase;
    // The dashes, as lengths over the parts laid end to end.
    let mut dashes: Vec<(f32, f32)> = Vec::new();
    let mut s = 0.0f32;
    while s < length {
        if i % 2 == 0 {
            dashes.push((s, (s + rem).min(length)));
        }
        s += rem;
        i = (i + 1) % pattern.len();
        rem = pattern[i];
    }
    // On a whole closed outline, a dash running into the end and one
    // starting at the start are one dash through the start point, so the
    // corner there keeps its join.
    let whole_closed =
        matches!(runs, [(a, b)] if *a <= 0.0 && *b >= m.length()) && m.single_closed().is_some();
    if whole_closed && dashes.len() > 1 {
        let (first, last) = (dashes[0], dashes[dashes.len() - 1]);
        if first.0 <= 0.0 && last.1 >= length {
            dashes.remove(0);
            let n = dashes.len();
            dashes[n - 1].1 = length + first.1;
        }
    }
    for (s, e) in dashes {
        if e > length {
            // Through the start: the outline itself continues there.
            m.append(pb, s, e);
            continue;
        }
        let mut v = 0.0;
        for &(a, b) in runs {
            let len = b - a;
            if e >= v && s <= v + len {
                let from = a + (s - v).max(0.0);
                let to = (a + (e - v)).min(b);
                if from < to || s == e {
                    m.append(pb, from, to.max(from));
                }
            }
            v += len;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(d: &[(f32, f32)]) -> Path {
        let mut pb = PathBuilder::new();
        pb.move_to(d[0].0, d[0].1);
        for p in &d[1..] {
            pb.line_to(p.0, p.1);
        }
        pb.finish().unwrap()
    }

    #[test]
    fn measures_lines_and_curves() {
        let m = Measured::new(
            &line(&[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0)]),
            TOLERANCE,
        );
        assert_eq!(m.length(), 200.0);
        let (p, a) = m.point_at(150.0);
        assert_eq!(p, [100.0, 50.0]);
        assert_eq!(a, 90.0);
        assert_eq!(m.point_at(-5.0), ([0.0, 0.0], 0.0));
        assert_eq!(m.point_at(1e9).0, [100.0, 100.0]);
        // A quarter circle of radius 100 (cubic approximation).
        let mut pb = PathBuilder::new();
        pb.move_to(100.0, 0.0);
        pb.cubic_to(100.0, 55.228, 55.228, 100.0, 0.0, 100.0);
        let m = Measured::new(&pb.finish().unwrap(), TOLERANCE);
        let quarter = std::f32::consts::PI * 50.0;
        assert!((m.length() - quarter).abs() < 0.2, "{}", m.length());
    }

    #[test]
    fn segments_span_contours() {
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, 0.0);
        pb.line_to(10.0, 0.0);
        pb.move_to(0.0, 10.0);
        pb.line_to(10.0, 10.0);
        let m = Measured::new(&pb.finish().unwrap(), TOLERANCE);
        assert_eq!(m.length(), 20.0);
        let s = m.segment(5.0, 15.0).unwrap();
        let b = s.bounds();
        assert_eq!(
            (b.left(), b.top(), b.right(), b.bottom()),
            (0.0, 0.0, 10.0, 10.0)
        );
        assert!(m.segment(15.0, 5.0).is_none());
    }

    #[test]
    fn trim_wraps_into_two_pieces() {
        assert_eq!(
            trim_ranges([0.0, 0.5, 0.75], 200.0),
            vec![(150.0, 200.0), (0.0, 50.0)]
        );
        assert_eq!(
            trim_ranges([0.6, 0.2, 0.0], 100.0),
            trim_ranges([0.2, 0.6, 0.0], 100.0)
        );
        assert!(trim_ranges([0.3, 0.3, 0.1], 100.0).is_empty());
        assert_eq!(trim_ranges([0.5, 1.0, 1.0], 10.0), vec![(5.0, 10.0)]);
    }

    #[test]
    fn outlines_start_where_the_docs_say() {
        use crate::raster::{ellipse_path, rect_path};
        let start = |p: Path| Measured::new(&p, TOLERANCE).point_at(0.0);
        // Rect: top-left corner (after the radius), heading right.
        assert_eq!(
            start(rect_path(0.0, 0.0, 100.0, 50.0, 0.0).unwrap()),
            ([0.0, 0.0], 0.0)
        );
        assert_eq!(
            start(rect_path(0.0, 0.0, 100.0, 50.0, 10.0).unwrap()),
            ([10.0, 0.0], 0.0)
        );
        // Ellipse: the rightmost point, heading down (clockwise on screen).
        let (p, a) = start(ellipse_path(0.0, 0.0, 100.0, 50.0).unwrap());
        assert_eq!(p, [100.0, 25.0]);
        assert!((a - 90.0).abs() < 10.0, "{a}");
    }

    #[test]
    fn dense_or_degenerate_dashes_do_not_explode() {
        let m = Measured::new(&line(&[(0.0, 0.0), (1.0e6, 0.0)]), TOLERANCE);
        let runs = [(0.0, m.length())];
        let mut pb = PathBuilder::new();
        assert!(!dashed(&mut pb, &m, &runs, &[0.001, 0.001], 0.0));
        assert!(dashed(
            &mut pb,
            &m,
            &runs,
            &[f32::NAN, 1000.0],
            f32::INFINITY
        ));
        assert!(!dashed(&mut pb, &m, &runs, &[f32::NAN, 0.0], 0.0));
    }

    fn square() -> Path {
        crate::raster::rect_path(0.0, 0.0, 100.0, 100.0, 0.0).unwrap()
    }

    fn count_moves(p: &Path) -> usize {
        p.segments()
            .filter(|s| matches!(s, PathSegment::MoveTo(_)))
            .count()
    }

    fn st(trim: [f32; 3], dash: &[f32]) -> SStroke {
        SStroke {
            color: [255; 4],
            width: 20.0,
            cap: StrokeCap::Butt,
            join: StrokeJoin::Miter,
            dash: dash.to_vec(),
            dash_offset: 0.0,
            trim,
            measured: Derived::default(),
        }
    }

    #[test]
    fn a_trim_wrapping_a_closed_outline_is_one_subpath() {
        let (p, _) = styled_stroke(&square(), &st([0.0, 0.5, 0.875], &[]), None);
        let p = p.unwrap();
        assert_eq!(count_moves(&p), 1);
        // From the middle of the left side, through the top-left corner, to
        // the middle of the right side.
        let pts: Vec<PathSegment> = p.segments().collect();
        assert_eq!(pts[0], PathSegment::MoveTo(Point::from_xy(0.0, 50.0)));
        assert!(pts.contains(&PathSegment::LineTo(Point::from_xy(0.0, 0.0))));
        // A full span is the whole closed outline, whatever the offset.
        for off in [0.0, 0.3, 0.999, 1.0] {
            let (p, _) = styled_stroke(&square(), &st([0.0, 1.0, off], &[]), None);
            assert_eq!(p.unwrap(), square(), "offset {off}");
        }
        // On an open path, a wrapped trim is two pieces.
        let open = line(&[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0)]);
        let (p, _) = styled_stroke(&open, &st([0.0, 0.5, 0.75], &[]), None);
        assert_eq!(count_moves(&p.unwrap()), 2);
    }

    #[test]
    fn dashes_across_the_wrap_stay_whole() {
        // Trim 0.75..1.25 (offset 0.75) of a 400-long square with one dash
        // of 200: one subpath through the top-left corner.
        let (p, _) = styled_stroke(&square(), &st([0.0, 0.5, 0.75], &[200.0, 10.0]), None);
        assert_eq!(count_moves(&p.unwrap()), 1);
    }

    #[test]
    fn trimmed_curves_stay_curves() {
        let circle = crate::raster::ellipse_path(0.0, 0.0, 20.0, 20.0).unwrap();
        let (p, _) = styled_stroke(&circle, &st([0.0, 0.9999, 0.0], &[]), None);
        let p = p.unwrap();
        let curves = p
            .segments()
            .filter(|s| matches!(s, PathSegment::QuadTo(..) | PathSegment::CubicTo(..)))
            .count();
        let lines = p
            .segments()
            .filter(|s| matches!(s, PathSegment::LineTo(..)))
            .count();
        assert!(curves >= 4 && lines == 0, "{curves} curves, {lines} lines");
    }

    #[test]
    fn cut_points_lie_on_the_curve_at_the_measured_length() {
        let circle = crate::raster::ellipse_path(0.0, 0.0, 200.0, 200.0).unwrap();
        let m = Measured::new(&circle, TOLERANCE);
        for k in 1..8 {
            let s = m.length() * k as f32 / 8.0;
            let (p, _) = m.point_at(s);
            let r = ((p[0] - 100.0).powi(2) + (p[1] - 100.0).powi(2)).sqrt();
            assert!((r - 100.0).abs() < 0.05, "radius {r} at {s}");
            let cut = m.segment(0.0, s).unwrap();
            let end = cut.segments().last().unwrap();
            let e = match end {
                PathSegment::LineTo(e)
                | PathSegment::QuadTo(_, e)
                | PathSegment::CubicTo(_, _, e) => e,
                _ => unreachable!(),
            };
            assert!((e.x - p[0]).abs() < 1e-3 && (e.y - p[1]).abs() < 1e-3);
        }
    }

    #[test]
    fn direction_turns_smoothly_along_a_circle() {
        let circle = crate::raster::ellipse_path(0.0, 0.0, 100.0, 100.0).unwrap();
        let m = Measured::new(&circle, TOLERANCE);
        let n = 720;
        let angles: Vec<f32> = (0..=n)
            .map(|k| m.point_at(m.length() * k as f32 / n as f32).1)
            .collect();
        let steps: Vec<f32> = angles
            .windows(2)
            .map(|w| (w[1] - w[0]).rem_euclid(360.0))
            .collect();
        let (lo, hi) = steps
            .iter()
            .fold((f32::MAX, 0.0f32), |(lo, hi), &s| (lo.min(s), hi.max(s)));
        // 0.5 degrees a step, clockwise, evenly.
        assert!(lo > 0.4 && hi < 0.6, "steps {lo}..{hi}");
    }

    #[test]
    fn reach_covers_miters_and_square_caps() {
        let mut s = st([0.0, 1.0, 0.0], &[]);
        assert_eq!(reach(&s), 40.0);
        s.join = StrokeJoin::Round;
        assert_eq!(reach(&s), 10.0);
        s.cap = StrokeCap::Square;
        assert!((reach(&s) - 14.142).abs() < 0.01);
    }

    #[test]
    fn dash_density() {
        let long = line(&[(0.0, 0.0), (1000.0, 0.0)]);
        assert!(dash_too_dense(&st([0.0, 1.0, 0.0], &[0.001]), &long));
        assert!(!dash_too_dense(&st([0.0, 1.0, 0.0], &[1.0]), &long));
        // Trimmed to a tenth, the same pattern fits.
        assert!(!dash_too_dense(&st([0.0, 0.1, 0.0], &[0.009]), &long));
        assert!(!dash_too_dense(&st([0.0, 1.0, 0.0], &[]), &long));
    }
}
