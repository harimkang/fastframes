//! Stroke styling and path measurement: trims, dashes, caps and joins, and
//! arc-length lookups shared with motion paths.
//!
//! Curves are flattened into polylines at a fixed tolerance in path units,
//! so lengths, trims and dashes are the same on every platform and at every
//! scale.

use fastframes_doc::{SStroke, StrokeCap, StrokeJoin};
use tiny_skia::{LineCap, LineJoin, Path, PathBuilder, PathSegment, Point, Stroke};

/// Flattening tolerance for measuring, in path units.
pub(crate) const TOLERANCE: f32 = 0.1;

/// The most line pieces one curve is flattened into.
const MAX_CURVE_PIECES: usize = 256;

/// A dash pattern that would cut the stroke into more pieces than this is
/// drawn solid instead; at that density the gaps are not visible anyway.
const MAX_DASH_PIECES: f32 = 100_000.0;

/// The miter limit of shape strokes.
const MITER_LIMIT: f32 = 4.0;

struct Contour {
    pts: Vec<[f32; 2]>,
    /// `cum[i]`: the length from the contour start to `pts[i]`.
    cum: Vec<f32>,
    closed: bool,
    /// Where the contour starts in the length of the whole path.
    start: f32,
}

impl Contour {
    fn len(&self) -> f32 {
        self.cum.last().copied().unwrap_or(0.0)
    }

    /// The point at `s` (0..=len) and the index of the piece it is on.
    fn at(&self, s: f32) -> ([f32; 2], usize) {
        let n = self.pts.len();
        if n < 2 {
            return (self.pts.first().copied().unwrap_or([0.0, 0.0]), 0);
        }
        // The first piece whose end is at or past `s`.
        let i = self.cum[1..].partition_point(|&c| c < s).min(n - 2);
        let (a, b) = (self.pts[i], self.pts[i + 1]);
        let span = self.cum[i + 1] - self.cum[i];
        let f = if span > 0.0 {
            ((s - self.cum[i]) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f], i)
    }

    /// The direction of the path at piece `i`, in degrees; pieces of zero
    /// length take the direction of the next piece that has one, else of the
    /// previous one.
    fn angle(&self, i: usize) -> f32 {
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

    /// Appends the part from `a` to `b` (contour lengths, `a <= b`).
    fn append(&self, pb: &mut PathBuilder, a: f32, b: f32) {
        if self.pts.is_empty() {
            return;
        }
        let whole = a <= 0.0 && b >= self.len();
        let (p0, _) = self.at(a);
        pb.move_to(p0[0], p0[1]);
        for (p, c) in self.pts.iter().zip(&self.cum) {
            if *c > a && *c < b {
                pb.line_to(p[0], p[1]);
            }
        }
        let (p1, _) = self.at(b);
        pb.line_to(p1[0], p1[1]);
        if whole && self.closed {
            pb.close();
        }
    }
}

/// A path flattened into polylines with cumulative lengths.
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

fn second_diff(a: Point, b: Point, c: Point) -> f32 {
    let (x, y) = (a.x - 2.0 * b.x + c.x, a.y - 2.0 * b.y + c.y);
    (x * x + y * y).sqrt()
}

impl Measured {
    pub fn new(path: &Path, tolerance: f32) -> Measured {
        let mut contours: Vec<Contour> = Vec::new();
        let mut cur: Option<Contour> = None;
        let mut last = Point::zero();
        let push = |c: &mut Contour, p: Point| {
            let prev = *c.pts.last().unwrap_or(&[p.x, p.y]);
            let (dx, dy) = (p.x - prev[0], p.y - prev[1]);
            let step = (dx * dx + dy * dy).sqrt();
            let step = if step.is_finite() { step } else { 0.0 };
            c.cum.push(c.cum.last().copied().unwrap_or(0.0) + step);
            c.pts.push([p.x, p.y]);
        };
        for seg in path.segments() {
            match seg {
                PathSegment::MoveTo(p) => {
                    contours.extend(cur.take());
                    let mut c = Contour {
                        pts: Vec::new(),
                        cum: Vec::new(),
                        closed: false,
                        start: 0.0,
                    };
                    push(&mut c, p);
                    cur = Some(c);
                    last = p;
                }
                PathSegment::LineTo(p) => {
                    if let Some(c) = cur.as_mut() {
                        push(c, p);
                    }
                    last = p;
                }
                PathSegment::QuadTo(p1, p2) => {
                    if let Some(c) = cur.as_mut() {
                        let n = pieces(second_diff(last, p1, p2) / 4.0, tolerance);
                        for k in 1..=n {
                            let t = k as f32 / n as f32;
                            let u = 1.0 - t;
                            let x = u * u * last.x + 2.0 * u * t * p1.x + t * t * p2.x;
                            let y = u * u * last.y + 2.0 * u * t * p1.y + t * t * p2.y;
                            push(c, Point::from_xy(x, y));
                        }
                    }
                    last = p2;
                }
                PathSegment::CubicTo(p1, p2, p3) => {
                    if let Some(c) = cur.as_mut() {
                        let dd = second_diff(last, p1, p2).max(second_diff(p1, p2, p3));
                        let n = pieces(dd * 0.75, tolerance);
                        for k in 1..=n {
                            let t = k as f32 / n as f32;
                            let u = 1.0 - t;
                            let (a, b, cc, d) =
                                (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                            let x = a * last.x + b * p1.x + cc * p2.x + d * p3.x;
                            let y = a * last.y + b * p1.y + cc * p2.y + d * p3.y;
                            push(c, Point::from_xy(x, y));
                        }
                    }
                    last = p3;
                }
                PathSegment::Close => {
                    if let Some(c) = cur.as_mut() {
                        let first = c.pts[0];
                        push(c, Point::from_xy(first[0], first[1]));
                        c.closed = true;
                        last = Point::from_xy(first[0], first[1]);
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

    /// The point at arc length `s` (clamped to the path) and the path's
    /// direction there in degrees (`atan2` of the tangent). A path without
    /// length gives its start point and 0.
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
        let (p, i) = c.at(s - c.start);
        (p, c.angle(i))
    }

    /// The part of the path from arc length `from` to `to`, as one path with
    /// a subpath per contour it touches. `None` when it is empty.
    #[allow(dead_code)] // the drawing code appends pieces directly
    pub fn segment(&self, from: f32, to: f32) -> Option<Path> {
        let mut pb = PathBuilder::new();
        self.append(&mut pb, from, to);
        pb.finish()
    }

    fn append(&self, pb: &mut PathBuilder, from: f32, to: f32) {
        if from.is_nan() || to.is_nan() || from > to {
            return;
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

fn is_whole(trim: [f32; 3]) -> bool {
    trim[0].min(trim[1]) <= 0.0 && trim[0].max(trim[1]) >= 1.0 && (trim[2] == 0.0 || trim[2] == 1.0)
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

/// The path to stroke after trim and dash, and the stroke style. The path
/// is `path` itself for a whole, solid stroke, and `None` when nothing of
/// the stroke is left.
pub(crate) fn styled_stroke(path: &Path, st: &SStroke) -> (Option<Path>, Stroke) {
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
    let base = if trimmed {
        let m = Measured::new(path, TOLERANCE);
        let mut pb = PathBuilder::new();
        for (a, b) in trim_ranges(st.trim, m.length()) {
            m.append(&mut pb, a, b);
        }
        match pb.finish() {
            Some(p) => p,
            None => return (None, stroke),
        }
    } else {
        path.clone()
    };
    if st.dash.is_empty() {
        return (Some(base), stroke);
    }
    (dashed(&base, &st.dash, st.dash_offset), stroke)
}

/// `base` cut by the dash pattern, which runs from the start of `base`
/// across its contours, shifted by `offset`.
fn dashed(base: &Path, dash: &[f32], offset: f32) -> Option<Path> {
    let mut pattern: Vec<f32> = dash
        .iter()
        .map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 })
        .collect();
    if pattern.len() % 2 == 1 {
        pattern.extend_from_within(..);
    }
    let period: f32 = pattern.iter().sum();
    let m = Measured::new(base, TOLERANCE);
    let length = m.length();
    if !(period > 0.0 && period.is_finite()) {
        return Some(base.clone());
    }
    if length / period * pattern.len() as f32 > MAX_DASH_PIECES {
        return Some(base.clone());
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
    let mut s = 0.0f32;
    let mut pb = PathBuilder::new();
    while s < length {
        let e = (s + rem).min(length);
        if i % 2 == 0 {
            m.append(&mut pb, s, e);
        }
        s += rem;
        i = (i + 1) % pattern.len();
        rem = pattern[i];
    }
    pb.finish()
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
        let path = line(&[(0.0, 0.0), (1.0e6, 0.0)]);
        assert!(dashed(&path, &[0.001, 0.001], 0.0).is_some());
        assert!(dashed(&path, &[f32::NAN, 1.0], f32::INFINITY).is_some());
    }
}
