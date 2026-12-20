//! Shape outlines: rectangles, ellipses, SVG path data and clip shapes, all in
//! box-relative pixels.

use tiny_skia::{Path, PathBuilder, Rect};

use crate::eval::ClipShape;

/// Cubic-Bézier constant for a quarter circle.
const KAPPA: f32 = 0.552_284_8;

/// A rectangle with corners rounded by `radius` (clamped to half the shorter
/// side). `None` when the rectangle is empty.
pub(crate) fn rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let r = radius.min(w / 2.0).min(h / 2.0);
    if r.is_nan() || r <= 0.0 {
        return Some(PathBuilder::from_rect(Rect::from_xywh(x, y, w, h)?));
    }
    let k = r * (1.0 - KAPPA);
    let (x1, y1) = (x + w, y + h);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - k, y, x1, y + k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - k, x1 - k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + k, y1, x, y1 - k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + k, x + k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// The ellipse inscribed in the rectangle. `None` when it is empty.
pub(crate) fn ellipse_path(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    PathBuilder::from_oval(Rect::from_xywh(x, y, w, h)?)
}

/// The outline of a clip shape. `None` when it covers nothing.
pub(crate) fn clip_path(clip: &ClipShape) -> Option<Path> {
    match clip {
        ClipShape::Rect { x, y, w, h, radius } => rect_path(*x, *y, *w, *h, *radius),
        ClipShape::Ellipse { x, y, w, h } => ellipse_path(*x, *y, *w, *h),
        ClipShape::Path(d) => svg_path(d),
    }
}

// --- SVG path data ------------------------------------------------------------

struct Lexer<'a> {
    b: &'a [u8],
    i: usize,
}

impl Lexer<'_> {
    fn skip_sep(&mut self) {
        while self.i < self.b.len()
            && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r' | 0x0c | b',')
        {
            self.i += 1;
        }
    }

    fn at_number(&mut self) -> bool {
        self.skip_sep();
        self.i < self.b.len()
            && (self.b[self.i].is_ascii_digit() || matches!(self.b[self.i], b'.' | b'+' | b'-'))
    }

    fn command(&mut self) -> Option<u8> {
        self.skip_sep();
        let c = *self.b.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }

    /// `[+-]? (digits [. digits?] | . digits) ([eE] [+-]? digits)?`
    fn number(&mut self) -> Option<f32> {
        self.skip_sep();
        let b = self.b;
        let start = self.i;
        let mut p = self.i;
        if p < b.len() && (b[p] == b'+' || b[p] == b'-') {
            p += 1;
        }
        let digits = |p: &mut usize| {
            let from = *p;
            while *p < b.len() && b[*p].is_ascii_digit() {
                *p += 1;
            }
            *p > from
        };
        let int = digits(&mut p);
        let mut frac = false;
        if p < b.len() && b[p] == b'.' {
            p += 1;
            frac = digits(&mut p);
        }
        if !int && !frac {
            return None;
        }
        if p < b.len() && (b[p] == b'e' || b[p] == b'E') {
            let mut q = p + 1;
            if q < b.len() && (b[q] == b'+' || b[q] == b'-') {
                q += 1;
            }
            if digits(&mut q) {
                p = q;
            }
        }
        self.i = p;
        let s = core::str::from_utf8(&b[start..p]).ok()?;
        s.parse::<f32>().ok().filter(|v| v.is_finite())
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip_sep();
        let c = *self.b.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

/// Builds a path from SVG path data (`M L H V C S Q T A Z`, absolute and
/// relative, with implicit repetition). The resolver has already checked the
/// syntax; malformed input stops at the first error and keeps what was read.
/// `None` when nothing drawable remains.
pub(crate) fn svg_path(d: &str) -> Option<Path> {
    let mut lx = Lexer {
        b: d.as_bytes(),
        i: 0,
    };
    let mut pb = PathBuilder::new();
    // Current point, subpath start, and the last control point for S and T.
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    let mut last_cubic: Option<(f32, f32)> = None;
    let mut last_quad: Option<(f32, f32)> = None;

    'commands: while let Some(cmd) = lx.command() {
        let rel = cmd.is_ascii_lowercase();
        let upper = cmd.to_ascii_uppercase();
        let mut first = true;
        loop {
            if !first && (upper == b'Z' || !lx.at_number()) {
                break;
            }
            let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
            let mut cubic_ctrl = None;
            let mut quad_ctrl = None;
            match upper {
                b'M' => {
                    let (Some(x), Some(y)) = (lx.number(), lx.number()) else {
                        break 'commands;
                    };
                    let (x, y) = (x + ox, y + oy);
                    if first {
                        pb.move_to(x, y);
                        sx = x;
                        sy = y;
                    } else {
                        pb.line_to(x, y);
                    }
                    cx = x;
                    cy = y;
                }
                b'L' => {
                    let (Some(x), Some(y)) = (lx.number(), lx.number()) else {
                        break 'commands;
                    };
                    cx = x + ox;
                    cy = y + oy;
                    pb.line_to(cx, cy);
                }
                b'H' => {
                    let Some(x) = lx.number() else {
                        break 'commands;
                    };
                    cx = x + ox;
                    pb.line_to(cx, cy);
                }
                b'V' => {
                    let Some(y) = lx.number() else {
                        break 'commands;
                    };
                    cy = y + oy;
                    pb.line_to(cx, cy);
                }
                b'C' => {
                    let mut v = [0.0f32; 6];
                    for slot in &mut v {
                        let Some(n) = lx.number() else {
                            break 'commands;
                        };
                        *slot = n;
                    }
                    let (x1, y1, x2, y2) = (v[0] + ox, v[1] + oy, v[2] + ox, v[3] + oy);
                    cx = v[4] + ox;
                    cy = v[5] + oy;
                    pb.cubic_to(x1, y1, x2, y2, cx, cy);
                    cubic_ctrl = Some((x2, y2));
                }
                b'S' => {
                    let mut v = [0.0f32; 4];
                    for slot in &mut v {
                        let Some(n) = lx.number() else {
                            break 'commands;
                        };
                        *slot = n;
                    }
                    let (x1, y1) = match last_cubic {
                        Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                        None => (cx, cy),
                    };
                    let (x2, y2) = (v[0] + ox, v[1] + oy);
                    cx = v[2] + ox;
                    cy = v[3] + oy;
                    pb.cubic_to(x1, y1, x2, y2, cx, cy);
                    cubic_ctrl = Some((x2, y2));
                }
                b'Q' => {
                    let mut v = [0.0f32; 4];
                    for slot in &mut v {
                        let Some(n) = lx.number() else {
                            break 'commands;
                        };
                        *slot = n;
                    }
                    let (x1, y1) = (v[0] + ox, v[1] + oy);
                    cx = v[2] + ox;
                    cy = v[3] + oy;
                    pb.quad_to(x1, y1, cx, cy);
                    quad_ctrl = Some((x1, y1));
                }
                b'T' => {
                    let (Some(x), Some(y)) = (lx.number(), lx.number()) else {
                        break 'commands;
                    };
                    let (x1, y1) = match last_quad {
                        Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                        None => (cx, cy),
                    };
                    cx = x + ox;
                    cy = y + oy;
                    pb.quad_to(x1, y1, cx, cy);
                    quad_ctrl = Some((x1, y1));
                }
                b'A' => {
                    let (Some(rx), Some(ry), Some(rot)) = (lx.number(), lx.number(), lx.number())
                    else {
                        break 'commands;
                    };
                    let (Some(large), Some(sweep)) = (lx.flag(), lx.flag()) else {
                        break 'commands;
                    };
                    let (Some(x), Some(y)) = (lx.number(), lx.number()) else {
                        break 'commands;
                    };
                    let (x, y) = (x + ox, y + oy);
                    arc_to(&mut pb, (cx, cy), rx, ry, rot, large, sweep, (x, y));
                    cx = x;
                    cy = y;
                }
                b'Z' => {
                    pb.close();
                    cx = sx;
                    cy = sy;
                }
                _ => break 'commands,
            }
            last_cubic = cubic_ctrl;
            last_quad = quad_ctrl;
            first = false;
        }
    }
    pb.finish()
}

/// Appends an SVG elliptical arc as cubic Béziers, following the
/// endpoint-to-center conversion of the SVG specification.
#[allow(clippy::too_many_arguments)]
fn arc_to(
    pb: &mut PathBuilder,
    from: (f32, f32),
    rx: f32,
    ry: f32,
    rotation_deg: f32,
    large: bool,
    sweep: bool,
    to: (f32, f32),
) {
    let (x1, y1) = (from.0 as f64, from.1 as f64);
    let (x2, y2) = (to.0 as f64, to.1 as f64);
    if x1 == x2 && y1 == y2 {
        return;
    }
    let (mut rx, mut ry) = ((rx as f64).abs(), (ry as f64).abs());
    if rx == 0.0 || ry == 0.0 {
        pb.line_to(to.0, to.1);
        return;
    }
    let phi = (rotation_deg as f64).to_radians();
    let (cos_p, sin_p) = (libm::cos(phi), libm::sin(phi));
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cos_p * dx + sin_p * dy;
    let y1p = -sin_p * dx + cos_p * dy;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = libm::sqrt(lambda);
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = if den > 0.0 {
        libm::sqrt((num / den).max(0.0))
    } else {
        0.0
    };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_p * cxp - sin_p * cyp + (x1 + x2) / 2.0;
    let cy = sin_p * cxp + cos_p * cyp + (y1 + y2) / 2.0;

    let angle =
        |ux: f64, uy: f64, vx: f64, vy: f64| libm::atan2(ux * vy - uy * vx, ux * vx + uy * vy);
    let (ux, uy) = ((x1p - cxp) / rx, (y1p - cyp) / ry);
    let (vx, vy) = ((-x1p - cxp) / rx, (-y1p - cyp) / ry);
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut delta = angle(ux, uy, vx, vy);
    let tau = core::f64::consts::TAU;
    if !sweep && delta > 0.0 {
        delta -= tau;
    } else if sweep && delta < 0.0 {
        delta += tau;
    }
    if !delta.is_finite() {
        pb.line_to(to.0, to.1);
        return;
    }

    let segments = libm::ceil(delta.abs() / core::f64::consts::FRAC_PI_2).clamp(1.0, 4.0) as usize;
    let step = delta / segments as f64;
    let alpha = 4.0 / 3.0 * libm::tan(step / 4.0);
    let map = |ex: f64, ey: f64| {
        let x = cx + rx * cos_p * ex - ry * sin_p * ey;
        let y = cy + rx * sin_p * ex + ry * cos_p * ey;
        (x as f32, y as f32)
    };
    let mut theta = theta1;
    for i in 0..segments {
        let next = if i + 1 == segments {
            theta1 + delta
        } else {
            theta + step
        };
        let (c0, s0) = (libm::cos(theta), libm::sin(theta));
        let (c1, s1) = (libm::cos(next), libm::sin(next));
        let p1 = map(c0 - alpha * s0, s0 + alpha * c0);
        let p2 = map(c1 + alpha * s1, s1 - alpha * c1);
        let p3 = if i + 1 == segments { to } else { map(c1, s1) };
        pb.cubic_to(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
        theta = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(p: &Path) -> [f32; 4] {
        let b = p.bounds();
        [b.left(), b.top(), b.right(), b.bottom()]
    }

    #[test]
    fn relative_and_implicit_commands() {
        let p = svg_path("m10 10 20 0 0 20 h-20 z").unwrap();
        assert_eq!(bounds(&p), [10.0, 10.0, 30.0, 30.0]);
    }

    #[test]
    fn compact_numbers() {
        let p = svg_path("M0,0L1.5.5L-1-1e1z").unwrap();
        assert_eq!(bounds(&p), [-1.0, -10.0, 1.5, 0.5]);
    }

    #[test]
    fn half_circle_arc_reaches_its_apex() {
        // From (0, 50) to (100, 50) with radius 50, sweeping through the top.
        let p = svg_path("M 0 50 A 50 50 0 0 1 100 50 Z").unwrap();
        let b = bounds(&p);
        assert!((b[1] - 0.0).abs() < 0.5, "{b:?}");
        assert!((b[3] - 50.0).abs() < 1e-3, "{b:?}");
    }

    #[test]
    fn smooth_curves_reflect_the_previous_control_point() {
        let p = svg_path("M0 0 C 0 10 10 10 10 0 S 20 -10 20 0").unwrap();
        let b = bounds(&p);
        assert!(b[1] < -5.0 && b[3] > 5.0, "{b:?}");
        let q = svg_path("M0 0 Q 5 10 10 0 T 20 0").unwrap();
        let b = bounds(&q);
        assert!(b[1] < -5.0 && b[3] > 5.0, "{b:?}");
    }

    #[test]
    fn degenerate_inputs_give_no_path() {
        assert!(svg_path("M 0 0").is_none());
        assert!(rect_path(0.0, 0.0, 0.0, 10.0, 2.0).is_none());
        assert!(ellipse_path(0.0, 0.0, 10.0, -1.0).is_none());
        assert!(rect_path(0.0, 0.0, f32::NAN, 10.0, 0.0).is_none());
    }
}
