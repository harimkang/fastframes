//! Repeaters: where each copy of a repeat's children goes and when it runs.
//!
//! Copy `i` (0-based) is drawn with `T^i`, where `T` translates by
//! `(x, y)`, rotates by `rotate` and scales by `scale` about the repeat's
//! transform origin, with opacity `opacity^i`, and its children run
//! `i * delay` behind the repeat's clock.

use fastframes_doc::{SRepeat, Ticks};
use tiny_skia::Transform;

use crate::layout::cos_sin;

/// The transform (in the repeat's box space) and opacity of copy `i`, for
/// the offset `[x, y, rotate, scale, opacity]` in effect now and the
/// transform origin in box pixels. `i` is capped at the last copy.
pub(crate) fn copy_transform(
    r: &SRepeat,
    offset_now: [f32; 5],
    origin: [f32; 2],
    i: u32,
) -> (Transform, f32) {
    let i = i.min(r.count.saturating_sub(1));
    let [x, y, rotate, scale, opacity] = offset_now;
    let (cos, sin) = cos_sin(rotate);
    let (a, b, c, d) = (cos * scale, sin * scale, -sin * scale, cos * scale);
    // The origin maps to itself before the step's translation.
    let [ox, oy] = origin;
    let step = Transform::from_row(
        a,
        b,
        c,
        d,
        x + ox - (a * ox + c * oy),
        y + oy - (b * ox + d * oy),
    );
    (power(step, i), libm::powf(opacity, i as f32))
}

/// `m` multiplied by itself `n` times (the identity for 0), by squaring so
/// the cost grows with the number of bits of `n`.
fn power(m: Transform, mut n: u32) -> Transform {
    let mut result = Transform::identity();
    let mut base = m;
    while n > 0 {
        if n & 1 == 1 {
            result = result.pre_concat(base);
        }
        n >>= 1;
        if n > 0 {
            base = base.pre_concat(base);
        }
    }
    result
}

/// The scene time copy `i`'s children see at scene time `t`.
pub(crate) fn copy_time(t: Ticks, delay: Ticks, i: u32) -> Ticks {
    Ticks(t.0.saturating_sub(delay.0.saturating_mul(i64::from(i))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repeat(count: u32) -> SRepeat {
        SRepeat {
            count,
            offset: [0.0, 0.0, 0.0, 1.0, 1.0],
            delay: Ticks(0),
            children: Vec::new(),
        }
    }

    fn apply(m: &Transform, x: f32, y: f32) -> (f32, f32) {
        (m.sx * x + m.kx * y + m.tx, m.ky * x + m.sy * y + m.ty)
    }

    #[test]
    fn copy_zero_is_the_identity() {
        let (m, o) = copy_transform(&repeat(3), [10.0, 5.0, 30.0, 2.0, 0.5], [7.0, 7.0], 0);
        assert_eq!(m, Transform::identity());
        assert_eq!(o, 1.0);
    }

    #[test]
    fn powers_match_repeated_steps() {
        let r = repeat(100);
        let offset = [3.0, -2.0, 17.0, 0.97, 0.9];
        let (step, _) = copy_transform(&r, offset, [40.0, 60.0], 1);
        let mut acc = Transform::identity();
        for i in 0..40 {
            let (m, o) = copy_transform(&r, offset, [40.0, 60.0], i);
            let (px, py) = apply(&m, 12.0, 34.0);
            let (qx, qy) = apply(&acc, 12.0, 34.0);
            assert!((px - qx).abs() < 1e-2 && (py - qy).abs() < 1e-2, "{i}");
            assert!((o - 0.9f32.powi(i as i32)).abs() < 1e-5);
            acc = acc.pre_concat(step);
        }
    }

    #[test]
    fn rotation_turns_about_the_origin() {
        let (m, _) = copy_transform(&repeat(4), [0.0, 0.0, 90.0, 1.0, 1.0], [100.0, 100.0], 1);
        // The top middle goes to the right middle.
        assert_eq!(apply(&m, 100.0, 0.0), (200.0, 100.0));
        let (m, _) = copy_transform(&repeat(4), [0.0, 0.0, 90.0, 1.0, 1.0], [100.0, 100.0], 2);
        assert_eq!(apply(&m, 100.0, 0.0), (100.0, 200.0));
    }

    #[test]
    fn copy_times_saturate() {
        assert_eq!(copy_time(Ticks(100), Ticks(10), 3), Ticks(70));
        assert_eq!(
            copy_time(Ticks(i64::MIN + 1), Ticks(i64::MAX), 1000),
            Ticks(i64::MIN)
        );
    }
}
