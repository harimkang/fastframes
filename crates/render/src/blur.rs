//! Drop shadows: an alpha silhouette blurred with three box-blur passes that
//! approximate a Gaussian.

use fastframes_doc::Rgba;
use tiny_skia::{FilterQuality, Mask, Pixmap, PixmapPaint, Transform};

use crate::paint::{IRect, Target};

/// Box blurs above this sigma (in pixels) run on a downscaled silhouette, so
/// the cost and memory of any blur stay bounded.
const MAX_SIGMA: f32 = 32.0;

/// Box widths (odd) of three passes whose combination approximates a
/// Gaussian of `sigma`.
pub(crate) fn box_sizes(sigma: f32) -> [u32; 3] {
    if sigma.is_nan() || sigma <= 0.0 {
        return [1, 1, 1];
    }
    let n = 3.0f64;
    let s2 = (sigma as f64) * (sigma as f64);
    let ideal = libm::sqrt(12.0 * s2 / n + 1.0);
    let mut wl = libm::floor(ideal) as i64;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wl = wl.max(1);
    let wu = wl + 2;
    let wlf = wl as f64;
    let m = libm::round((12.0 * s2 - n * wlf * wlf - 4.0 * n * wlf - 3.0 * n) / (-4.0 * wlf - 4.0))
        as i64;
    let mut out = [0u32; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = if (i as i64) < m { wl as u32 } else { wu as u32 };
    }
    out
}

/// Total reach in pixels of the three passes.
fn reach(sizes: [u32; 3]) -> i32 {
    sizes.iter().map(|s| (*s as i32 - 1) / 2).sum()
}

/// Downscale factor and effective sigma for a requested sigma.
fn plan(sigma: f32) -> (f32, f32) {
    if sigma > MAX_SIGMA {
        let k = (sigma / MAX_SIGMA).ceil();
        (k, sigma / k)
    } else {
        (1.0, sigma)
    }
}

/// How far, in canvas pixels, a shadow of `sigma` spreads past its
/// silhouette.
pub(crate) fn spread(sigma: f32) -> f32 {
    let (k, s) = plan(sigma);
    (reach(box_sizes(s)) as f32 + 1.0) * k
}

/// Blurs an 8-bit alpha plane in place with three box passes of the given
/// widths. Pixels outside the plane count as transparent.
pub(crate) fn box_blur(alpha: &mut [u8], w: usize, h: usize, sizes: [u32; 3]) {
    if w == 0 || h == 0 || alpha.len() != w * h {
        return;
    }
    // 8.8 fixed point keeps rounding error from accumulating across passes.
    let mut a: Vec<u32> = alpha.iter().map(|v| (*v as u32) << 8).collect();
    let mut tmp = vec![0u32; w.max(h)];
    for size in sizes {
        let r = (size as usize).saturating_sub(1) / 2;
        if r == 0 {
            continue;
        }
        for y in 0..h {
            let row = &mut a[y * w..(y + 1) * w];
            blur_line(row, 1, w, r, &mut tmp);
        }
        for x in 0..w {
            blur_line(&mut a[x..], w, h, r, &mut tmp);
        }
    }
    for (dst, v) in alpha.iter_mut().zip(a) {
        *dst = ((v + 128) >> 8).min(255) as u8;
    }
}

/// One box pass over `n` samples spaced `stride` apart.
fn blur_line(data: &mut [u32], stride: usize, n: usize, r: usize, tmp: &mut [u32]) {
    let d = (2 * r + 1) as u64;
    let get = |data: &[u32], i: usize| data[i * stride] as u64;
    let mut sum: u64 = (0..=r.min(n - 1)).map(|i| get(data, i)).sum();
    for (i, out) in tmp.iter_mut().enumerate().take(n) {
        *out = ((sum + d / 2) / d) as u32;
        let add = i + r + 1;
        if add < n {
            sum += get(data, add);
        }
        if i >= r {
            sum -= get(data, i - r);
        }
    }
    for (i, v) in tmp.iter().enumerate().take(n) {
        data[i * stride] = *v;
    }
}

/// What a shadow is cast from.
pub(crate) struct ShadowSpec<'a> {
    /// Canvas-space bounds of the silhouette, offset included.
    pub bounds: [f32; 4],
    /// Blur sigma in canvas pixels.
    pub sigma: f32,
    pub color: Rgba,
    pub opacity: f32,
    pub mask: Option<&'a Mask>,
}

/// Draws a shadow into `target`. `silhouette` paints the shape, already
/// offset, into a pixmap given the canvas-to-pixmap transform.
pub(crate) fn draw_shadow(
    target: &mut Target,
    spec: &ShadowSpec<'_>,
    silhouette: impl Fn(&mut Pixmap, Transform),
) {
    if spec.color[3] == 0 || spec.opacity <= 0.0 || !spec.sigma.is_finite() {
        return;
    }
    let (k, sigma) = plan(spec.sigma);
    let sizes = box_sizes(sigma);
    let r = (reach(sizes) + 1) as f32 * k;
    let t = target.rect();
    let t_grown = t.grow(r);
    // Source that can reach the target, then everything it can blur into,
    // within reach of the target.
    let Some(src) = IRect::round_out(spec.bounds).and_then(|s| s.intersect(&t_grown)) else {
        return;
    };
    let Some(buf) = src.grow(r).intersect(&t_grown) else {
        return;
    };
    if buf.intersect(&t).is_none() {
        return;
    }
    let bw = ((buf.w as f32) / k).ceil().max(1.0) as u32;
    let bh = ((buf.h as f32) / k).ceil().max(1.0) as u32;
    let Some(mut pm) = Pixmap::new(bw, bh) else {
        return;
    };
    let to_buf =
        Transform::from_translate(-(buf.x as f32), -(buf.y as f32)).post_scale(1.0 / k, 1.0 / k);
    silhouette(&mut pm, to_buf);

    let mut alpha: Vec<u8> = pm.data().chunks_exact(4).map(|p| p[3]).collect();
    box_blur(&mut alpha, bw as usize, bh as usize, sizes);

    let [cr, cg, cb, ca] = spec.color;
    for (px, a) in pm.data_mut().chunks_exact_mut(4).zip(alpha) {
        let a_out = (ca as u32 * a as u32 + 127) / 255;
        let pre = |c: u8| ((c as u32 * a_out + 127) / 255) as u8;
        px.copy_from_slice(&[pre(cr), pre(cg), pre(cb), a_out as u8]);
    }
    let paint = PixmapPaint {
        opacity: spec.opacity,
        quality: if k > 1.0 {
            FilterQuality::Bilinear
        } else {
            FilterQuality::Nearest
        },
        ..PixmapPaint::default()
    };
    let place =
        Transform::from_scale(k, k).post_translate((buf.x - t.x) as f32, (buf.y - t.y) as f32);
    target
        .pixmap
        .draw_pixmap(0, 0, pm.as_ref(), &paint, place, spec.mask);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_sizes_match_the_requested_variance() {
        for sigma in [0.5f32, 1.0, 3.0, 10.0, 31.0] {
            let sizes = box_sizes(sigma);
            // Variance of a box of width w is (w^2 - 1) / 12.
            let var: f32 = sizes.iter().map(|w| ((w * w) as f32 - 1.0) / 12.0).sum();
            assert!((var.sqrt() - sigma).abs() < 0.6, "{sigma}: {sizes:?}");
            assert!(sizes.iter().all(|w| w % 2 == 1));
        }
        assert_eq!(box_sizes(0.0), [1, 1, 1]);
        assert_eq!(box_sizes(f32::NAN), [1, 1, 1]);
    }

    #[test]
    fn blur_preserves_mass_away_from_edges() {
        let (w, h) = (41, 41);
        let mut a = vec![0u8; w * h];
        for y in 15..26 {
            for x in 15..26 {
                a[y * w + x] = 255;
            }
        }
        let before: u32 = a.iter().map(|v| *v as u32).sum();
        box_blur(&mut a, w, h, box_sizes(2.0));
        let after: u32 = a.iter().map(|v| *v as u32).sum();
        assert!(before.abs_diff(after) < before / 50, "{before} {after}");
        assert!(a[20 * w + 20] > 200);
        assert!(a[20 * w + 12] > 0 && a[20 * w + 12] < 128);
    }

    #[test]
    fn huge_sigma_is_downscaled() {
        let (k, s) = plan(1.0e6);
        assert!(k > 1.0 && s <= MAX_SIGMA);
        assert!(spread(1.0e6).is_finite());
    }
}
