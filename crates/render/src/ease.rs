//! Easing curves.
//!
//! All transcendental math goes through `libm` so results do not depend on
//! the platform's math library.

use fastframes_doc::{EaseDir, EaseFamily, Easing};

/// Evaluates `e` at progress `t`. `t` is clamped to `0..=1` (NaN counts as
/// 0). Every curve except the wiggle returns exactly 0 at the start and
/// exactly 1 at the end; curves such as `back` and underdamped springs may
/// leave `0..=1` in between. The wiggle stays within `0..=1` and is 0.5
/// wherever `t * cycles` is a whole number, the start included.
pub fn ease(e: &Easing, t: f32) -> f32 {
    if let Easing::Wiggle { cycles, seed } = *e {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        // The phase is taken in f64: many cycles would leave f32 too few
        // bits for the fraction.
        return 0.5 + 0.5 * wiggle_noise(seed, f64::from(t) * f64::from(cycles));
    }
    if t.is_nan() || t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let t = t as f64;
    let v = match *e {
        Easing::Linear => t,
        Easing::Ease(dir, fam) => directed(dir, fam, t),
        Easing::CubicBezier { x1, y1, x2, y2 } => {
            cubic_bezier(x1 as f64, y1 as f64, x2 as f64, y2 as f64, t)
        }
        Easing::Steps(n) => steps(n, t),
        Easing::Spring {
            stiffness,
            damping,
            mass,
        } => spring(stiffness as f64, damping as f64, mass as f64, t),
        Easing::Wiggle { .. } => t,
    };
    if v.is_finite() {
        v as f32
    } else {
        t as f32
    }
}

/// SplitMix32's output step: mixes `x` into a well-spread 32-bit value.
fn splitmix32(x: u32) -> u32 {
    let mut z = x.wrapping_add(0x9E37_79B9);
    z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
    z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
    z ^ (z >> 16)
}

/// The gradient at lattice point `i`, in `-1..=1`.
fn gradient(seed: u32, i: u32) -> f64 {
    let h = splitmix32(seed ^ i.wrapping_mul(0x9E37_79B9));
    (f64::from(h) / 4_294_967_296.0) * 2.0 - 1.0
}

/// One-dimensional gradient noise in `-1..=1`: 0 at every whole `x`,
/// smooth in between, and the same for the same `seed` everywhere.
pub fn wiggle_noise(seed: u32, x: f64) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let floor = libm::floor(x);
    let u = x - floor;
    // Lattice indices wrap modulo 2^32, so the noise repeats only that far
    // apart.
    let i = (floor as i64) as u32;
    let (g0, g1) = (gradient(seed, i), gradient(seed, i.wrapping_add(1)));
    let fade = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
    let (a, b) = (g0 * u, g1 * (u - 1.0));
    (2.0 * (a + (b - a) * fade)).clamp(-1.0, 1.0) as f32
}

/// Overshoot of the `back` curves.
const BACK: f64 = 1.70158;
/// The larger overshoot `in-out-back` uses, so that its halves overshoot by
/// about 10 % like the single-sided curves.
const BACK_IN_OUT: f64 = BACK * 1.525;

fn directed(dir: EaseDir, fam: EaseFamily, t: f64) -> f64 {
    match dir {
        EaseDir::In => ease_in(fam, t),
        EaseDir::Out => 1.0 - ease_in(fam, 1.0 - t),
        EaseDir::InOut => {
            let half = |u: f64| match fam {
                EaseFamily::Back => back_in(BACK_IN_OUT, u),
                _ => ease_in(fam, u),
            };
            if t < 0.5 {
                half(2.0 * t) / 2.0
            } else {
                1.0 - half(2.0 - 2.0 * t) / 2.0
            }
        }
    }
}

/// `in-back` with overshoot `c`.
fn back_in(c: f64, t: f64) -> f64 {
    (c + 1.0) * t * t * t - c * t * t
}

/// The `in` form of each family, for `t` in `0..=1`.
fn ease_in(fam: EaseFamily, t: f64) -> f64 {
    match fam {
        EaseFamily::Quad => t * t,
        EaseFamily::Cubic => t * t * t,
        EaseFamily::Quart => t * t * t * t,
        EaseFamily::Quint => t * t * t * t * t,
        EaseFamily::Sine => 1.0 - libm::cos(t * core::f64::consts::FRAC_PI_2),
        EaseFamily::Expo => {
            if t <= 0.0 {
                0.0
            } else {
                libm::exp2(10.0 * t - 10.0)
            }
        }
        EaseFamily::Circ => 1.0 - libm::sqrt((1.0 - t * t).max(0.0)),
        EaseFamily::Back => back_in(BACK, t),
    }
}

/// `steps(n)` with the jump at the end of each step: `floor(t * n) / n`.
fn steps(n: u32, t: f64) -> f64 {
    let n = n.max(1) as f64;
    libm::floor(t * n) / n
}

/// CSS-style cubic Bézier from (0,0) to (1,1): solves `x(s) = t` for `s` and
/// returns `y(s)`.
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    // Polynomial coefficients of each coordinate: c*s + b*s^2 + a*s^3.
    let coef = |p1: f64, p2: f64| {
        let c = 3.0 * p1;
        let b = 3.0 * (p2 - p1) - c;
        let a = 1.0 - c - b;
        (a, b, c)
    };
    let (ax, bx, cx) = coef(x1, x2);
    let (ay, by, cy) = coef(y1, y2);
    let x_at = |s: f64| ((ax * s + bx) * s + cx) * s;
    let dx_at = |s: f64| (3.0 * ax * s + 2.0 * bx) * s + cx;

    // Newton first, then bisection when Newton stalls. x(s) is monotone
    // because x1 and x2 are within 0..=1.
    let mut s = t;
    let mut solved = false;
    for _ in 0..8 {
        let err = x_at(s) - t;
        if err.abs() < 1e-9 {
            solved = true;
            break;
        }
        let d = dx_at(s);
        if d.abs() < 1e-9 {
            break;
        }
        s -= err / d;
        if !(0.0..=1.0).contains(&s) {
            break;
        }
    }
    if !solved {
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        s = t;
        for _ in 0..64 {
            let x = x_at(s);
            if (x - t).abs() < 1e-9 {
                break;
            }
            if x < t {
                lo = s;
            } else {
                hi = s;
            }
            s = (lo + hi) / 2.0;
        }
    }
    ((ay * s + by) * s + cy) * s
}

/// `ln(1000)`: the time constant multiple after which `exp(-k t)` is below
/// 0.001.
const LN_1000: f64 = 6.907_755_278_982_137;

/// How close to 1 the damping ratio must be to use the critically damped
/// form; it avoids dividing by a vanishing frequency or root difference.
const CRITICAL_EPS: f64 = 1e-6;

/// Unit step response of a mass-spring-damper starting at rest at 0 with
/// target 1, sampled at `p` of its settling time, so the whole response is
/// stretched over the animation's duration.
///
/// With `w0 = sqrt(k / m)` and damping ratio `zeta = c / (2 sqrt(k m))`, the
/// settling time `T` is when the decaying part of the response falls below
/// 0.001 for good:
///
/// - underdamped (`zeta < 1`): the envelope `exp(-zeta w0 t)`, so
///   `T = ln(1000) / (zeta w0)`;
/// - critically damped: `(1 + w0 t) exp(-w0 t)`, so `T = u / w0` with
///   `(1 + u) exp(-u) = 0.001` (u is about 9.23);
/// - overdamped: the slower exponential `exp(r1 t)`, so `T = ln(1000) / -r1`.
///
/// Because the decaying terms differ, `T` jumps at `zeta = 1`: springs just
/// below and just above critical damping settle on different time scales.
/// The curve ends exactly at 1 because `ease` returns 1 at `p = 1`; the
/// remaining error there is below 0.001.
fn spring(k: f64, c: f64, m: f64, p: f64) -> f64 {
    if !(k > 0.0 && c > 0.0 && m > 0.0) {
        return p;
    }
    let w0 = libm::sqrt(k / m);
    let zeta = c / (2.0 * libm::sqrt(k * m));
    if (zeta - 1.0).abs() < CRITICAL_EPS {
        let settle = critical_settle_u() / w0;
        let t = p * settle;
        let u = w0 * t;
        return 1.0 - (1.0 + u) * libm::exp(-u);
    }
    if zeta < 1.0 {
        let a = zeta * w0;
        let wd = w0 * libm::sqrt(1.0 - zeta * zeta);
        let settle = LN_1000 / a;
        let t = p * settle;
        1.0 - libm::exp(-a * t) * (libm::cos(wd * t) + a / wd * libm::sin(wd * t))
    } else {
        let root = libm::sqrt(zeta * zeta - 1.0);
        // r1 = -w0 (zeta - root), written without cancellation.
        let r1 = -w0 / (zeta + root);
        let r2 = -w0 * (zeta + root);
        let settle = LN_1000 / -r1;
        let t = p * settle;
        1.0 - (r2 * libm::exp(r1 * t) - r1 * libm::exp(r2 * t)) / (r2 - r1)
    }
}

/// The `u = w0 t` where `(1 + u) exp(-u)` reaches 0.001 (about 9.23).
fn critical_settle_u() -> f64 {
    let f = |u: f64| (1.0 + u) * libm::exp(-u) - 0.001;
    let (mut lo, mut hi) = (0.0f64, 50.0f64);
    for _ in 0..80 {
        let mid = (lo + hi) / 2.0;
        if f(mid) > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critical_and_overdamped_springs_rise_monotonically() {
        for damping in [20.0, 40.0, 400.0] {
            let e = Easing::Spring {
                stiffness: 100.0,
                damping,
                mass: 1.0,
            };
            let mut prev = 0.0;
            for i in 1..=100 {
                let v = ease(&e, i as f32 / 100.0);
                assert!(v >= prev && v <= 1.0, "damping {damping}: {v} after {prev}");
                prev = v;
            }
            assert!(ease(&e, 0.99) > 0.99, "damping {damping} settles");
        }
    }

    #[test]
    fn steps_never_divide_by_zero() {
        assert_eq!(ease(&Easing::Steps(0), 0.5), 0.0);
    }
}
