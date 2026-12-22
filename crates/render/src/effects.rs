//! Filter effects on a node's layer, and the backdrop blur under a shape.
//!
//! Color effects are the CSS Filter Effects 1 matrices, applied to
//! unpremultiplied sRGB values (not linear light), clamped to `0..=1` after
//! each effect and premultiplied again. Blurs run three box passes per
//! channel on premultiplied pixels, which approximates a Gaussian.

use fastframes_doc::{SBackdrop, SEffect, SShadow};
use tiny_skia::{FillRule, FilterQuality, Mask, Path, Pixmap, PixmapPaint, Transform};

use crate::blur::box_sizes;
use crate::layout::rect_bounds;
use crate::paint::{IRect, Target};

/// How far past the canvas, in device pixels, an effect layer may hold
/// content. A blur reaches about three standard deviations (a `blur` of 250
/// on an unscaled node reaches about 750 px), so this lets every such blur
/// see everything that can reach the canvas, while each layer stays within
/// the canvas grown by this much on every side. Content further out than
/// this is left out of the layer; `lint` warns when that changes pixels
/// (`effects_cut_off`).
pub(crate) const MAX_EFFECT_SPREAD: f32 = 750.0;

/// Device blurs above this are no different on any canvas; it keeps the box
/// arithmetic far from overflow.
const MAX_DEVICE_SIGMA: f32 = 10_000.0;

/// Blurs above this standard deviation (device pixels) run on a copy
/// downscaled by an integer factor, so their cost stays bounded.
const FULL_RES_SIGMA: f32 = 32.0;

/// Reaches are capped here only to stay finite; no layer gets near it.
const MAX_REACH: f32 = 1.0e7;

/// How much `m` scales lengths: the square root of its determinant.
fn length_scale(m: &Transform) -> f32 {
    let det = (m.sx * m.sy - m.kx * m.ky).abs();
    let s = det.sqrt();
    if s.is_finite() {
        s
    } else {
        0.0
    }
}

/// A node-local standard deviation in device pixels.
pub(crate) fn device_sigma(local: f32, m: &Transform) -> f32 {
    let s = local * length_scale(m);
    if s.is_finite() && s > 0.0 {
        s.min(MAX_DEVICE_SIGMA)
    } else {
        0.0
    }
}

/// A node-local offset in device pixels: `m` without its translation.
fn device_offset(dx: f32, dy: f32, m: &Transform) -> (f32, f32) {
    let ox = m.sx * dx + m.kx * dy;
    let oy = m.ky * dx + m.sy * dy;
    let ok = |v: f32| if v.is_finite() { v } else { 0.0 };
    (ok(ox), ok(oy))
}

/// The downscale factor and the sigma to blur with at that scale.
fn blur_plan(sigma: f32) -> (usize, f32) {
    if sigma > FULL_RES_SIGMA {
        let k = (sigma / FULL_RES_SIGMA).ceil();
        (k as usize, sigma / k)
    } else {
        (1, sigma)
    }
}

/// Total radius of three box passes.
fn box_reach(sizes: [u32; 3]) -> usize {
    sizes
        .iter()
        .map(|s| (*s as usize).saturating_sub(1) / 2)
        .sum()
}

/// How far, in device pixels, a blur of `sigma` actually reaches: the
/// combined radius of its box passes (about three deviations), plus a block
/// for a downscaled blur. Nothing beyond it is touched.
pub(crate) fn blur_reach(sigma: f32) -> f32 {
    if sigma.is_nan() || sigma <= 0.0 {
        return 0.0;
    }
    let (k, s) = blur_plan(sigma);
    let r = box_reach(box_sizes(s)) as f32;
    if k == 1 {
        r
    } else {
        // A block of the downscaled copy and the upscale's interpolation
        // each add up to one block.
        (r + 2.0) * k as f32
    }
}

/// How far `effects` grow what a node draws under `m`, in device pixels:
/// the reach of every blur, and the reach plus the offset of every drop
/// shadow.
pub(crate) fn effects_spread(effects: &[SEffect], m: &Transform) -> f32 {
    let mut total = 0.0f32;
    for e in effects {
        total += match e {
            SEffect::Blur(r) => blur_reach(device_sigma(*r, m)),
            SEffect::DropShadow(s) => {
                let (ox, oy) = device_offset(s.dx, s.dy, m);
                blur_reach(device_sigma(s.blur / 2.0, m)) + ox.abs().max(oy.abs()).ceil()
            }
            _ => 0.0,
        };
    }
    if total.is_finite() {
        total.min(MAX_REACH)
    } else {
        MAX_REACH
    }
}

/// The 4x5 row-major color matrix of a color effect (rows r, g, b, a;
/// columns r, g, b, a, offset), on unpremultiplied values in `0..=1`.
/// `None` for blurs and drop shadows.
pub(crate) fn color_matrix(e: &SEffect) -> Option<[f32; 20]> {
    let alpha = [0.0, 0.0, 0.0, 1.0, 0.0];
    let rows = |r: [f32; 5], g: [f32; 5], b: [f32; 5]| {
        let mut m = [0.0f32; 20];
        for (i, row) in [r, g, b, alpha].iter().enumerate() {
            m[i * 5..i * 5 + 5].copy_from_slice(row);
        }
        m
    };
    Some(match *e {
        SEffect::Brightness(a) => linear(a, 0.0),
        SEffect::Contrast(a) => linear(a, 0.5 - 0.5 * a),
        SEffect::Invert(a) => linear(1.0 - 2.0 * a, a),
        SEffect::Saturate(s) => saturate(s),
        SEffect::Grayscale(a) => {
            let s = 1.0 - a;
            rows(
                [
                    0.2126 + 0.7874 * s,
                    0.7152 - 0.7152 * s,
                    0.0722 - 0.0722 * s,
                    0.0,
                    0.0,
                ],
                [
                    0.2126 - 0.2126 * s,
                    0.7152 + 0.2848 * s,
                    0.0722 - 0.0722 * s,
                    0.0,
                    0.0,
                ],
                [
                    0.2126 - 0.2126 * s,
                    0.7152 - 0.7152 * s,
                    0.0722 + 0.9278 * s,
                    0.0,
                    0.0,
                ],
            )
        }
        SEffect::Sepia(a) => {
            let s = 1.0 - a;
            rows(
                [
                    0.393 + 0.607 * s,
                    0.769 - 0.769 * s,
                    0.189 - 0.189 * s,
                    0.0,
                    0.0,
                ],
                [
                    0.349 - 0.349 * s,
                    0.686 + 0.314 * s,
                    0.168 - 0.168 * s,
                    0.0,
                    0.0,
                ],
                [
                    0.272 - 0.272 * s,
                    0.534 - 0.534 * s,
                    0.131 + 0.869 * s,
                    0.0,
                    0.0,
                ],
            )
        }
        SEffect::HueRotate(deg) => {
            let rad = libm::fmodf(deg, 360.0) * (core::f32::consts::PI / 180.0);
            let (c, s) = (libm::cosf(rad), libm::sinf(rad));
            rows(
                [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                    0.0,
                    0.0,
                ],
                [
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                    0.0,
                    0.0,
                ],
                [
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                    0.0,
                    0.0,
                ],
            )
        }
        SEffect::Blur(_) | SEffect::DropShadow(_) => return None,
    })
}

/// The matrix that scales every color channel by `slope` and adds
/// `intercept`.
fn linear(slope: f32, intercept: f32) -> [f32; 20] {
    let mut m = [0.0f32; 20];
    for c in 0..3 {
        m[c * 5 + c] = slope;
        m[c * 5 + 4] = intercept;
    }
    m[18] = 1.0;
    m
}

fn saturate(s: f32) -> [f32; 20] {
    [
        0.213 + 0.787 * s,
        0.715 - 0.715 * s,
        0.072 - 0.072 * s,
        0.0,
        0.0,
        0.213 - 0.213 * s,
        0.715 + 0.285 * s,
        0.072 - 0.072 * s,
        0.0,
        0.0,
        0.213 - 0.213 * s,
        0.715 - 0.715 * s,
        0.072 + 0.928 * s,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
    ]
}

/// Applies a color matrix to premultiplied pixels: unpremultiply, transform,
/// clamp to `0..=1`, premultiply. Fully transparent pixels stay transparent.
fn apply_matrix(pm: &mut Pixmap, m: &[f32; 20]) {
    for px in pm.data_mut().chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32;
        let u = [
            (px[0] as f32 / af).min(1.0),
            (px[1] as f32 / af).min(1.0),
            (px[2] as f32 / af).min(1.0),
            af / 255.0,
        ];
        let mut out = [0.0f32; 4];
        for (r, o) in out.iter_mut().enumerate() {
            let row = &m[r * 5..r * 5 + 5];
            let v = row[0] * u[0] + row[1] * u[1] + row[2] * u[2] + row[3] * u[3] + row[4];
            *o = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
        }
        let a_out = (out[3] * 255.0 + 0.5) as u32;
        for c in 0..3 {
            px[c] = ((out[c] * a_out as f32 + 0.5) as u32).min(a_out) as u8;
        }
        px[3] = a_out.min(255) as u8;
    }
}

/// What a blur sees past the edge of its pixmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    /// Nothing: transparent pixels.
    Transparent,
    /// The edge pixels repeated, as browsers do for `backdrop-filter`.
    Clamp,
}

/// Blurs a plane of 8.8 fixed-point samples with three box passes of the
/// given widths.
fn blur_plane(plane: &mut [u16], w: usize, h: usize, sizes: [u32; 3], edge: Edge) {
    if w == 0 || h == 0 || plane.len() != w * h {
        return;
    }
    let mut tmp = vec![0u16; w];
    let mut out = vec![0u16; 0];
    let mut sums = vec![0u64; 0];
    for size in sizes {
        let r = (size as usize).saturating_sub(1) / 2;
        if r == 0 {
            continue;
        }
        for y in 0..h {
            box_line(&mut plane[y * w..(y + 1) * w], w, r, edge, &mut tmp);
        }
        // Columns run row by row with one running sum per column, which
        // reads memory in order.
        out.resize(w * h, 0);
        sums.clear();
        sums.resize(w, 0);
        let d = 2 * r as u64 + 1;
        let row = |i: isize| -> Option<&[u16]> {
            let i = match edge {
                Edge::Transparent if i < 0 || i >= h as isize => return None,
                Edge::Transparent => i as usize,
                Edge::Clamp => i.clamp(0, h as isize - 1) as usize,
            };
            Some(&plane[i * w..(i + 1) * w])
        };
        for i in -(r as isize)..=r as isize {
            if let Some(src) = row(i) {
                for (s, v) in sums.iter_mut().zip(src) {
                    *s += u64::from(*v);
                }
            }
        }
        for y in 0..h {
            for (o, s) in out[y * w..(y + 1) * w].iter_mut().zip(&sums) {
                *o = ((s + d / 2) / d) as u16;
            }
            if let Some(src) = row((y + r + 1) as isize) {
                for (s, v) in sums.iter_mut().zip(src) {
                    *s += u64::from(*v);
                }
            }
            if let Some(src) = row(y as isize - r as isize) {
                for (s, v) in sums.iter_mut().zip(src) {
                    *s -= u64::from(*v);
                }
            }
        }
        plane.copy_from_slice(&out);
    }
}

/// One box pass over a line of `n` samples.
fn box_line(data: &mut [u16], n: usize, r: usize, edge: Edge, tmp: &mut [u16]) {
    let d = 2 * r as u64 + 1;
    let at = |i: isize| -> u64 {
        match edge {
            Edge::Transparent if i < 0 || i >= n as isize => 0,
            Edge::Transparent => u64::from(data[i as usize]),
            Edge::Clamp => u64::from(data[i.clamp(0, n as isize - 1) as usize]),
        }
    };
    let mut sum: u64 = (-(r as isize)..=r as isize).map(at).sum();
    for (i, out) in tmp.iter_mut().enumerate().take(n) {
        *out = ((sum + d / 2) / d) as u16;
        sum += at((i + r + 1) as isize);
        sum -= at(i as isize - r as isize);
    }
    data[..n].copy_from_slice(&tmp[..n]);
}

/// Averages `k` x `k` blocks of a plane; blocks past the edge count missing
/// pixels as zero (`Transparent`) or leave them out (`Clamp`).
fn downscale(plane: &[u16], w: usize, h: usize, k: usize, edge: Edge) -> (Vec<u16>, usize, usize) {
    let (sw, sh) = (w.div_ceil(k), h.div_ceil(k));
    let mut sums = vec![0u64; sw * sh];
    for y in 0..h {
        let sy = y / k;
        for (x, v) in plane[y * w..(y + 1) * w].iter().enumerate() {
            sums[sy * sw + x / k] += u64::from(*v);
        }
    }
    let small = sums
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (sx, sy) = (i % sw, i / sw);
            let n = match edge {
                Edge::Transparent => (k * k) as u64,
                Edge::Clamp => ((w - sx * k).min(k) * (h - sy * k).min(k)) as u64,
            };
            ((s + n / 2) / n) as u16
        })
        .collect();
    (small, sw, sh)
}

/// Bilinear upscale of a `sw` x `sh` plane by `k` to `w` x `h`, sampling at
/// pixel centers, as 8-bit values.
fn upscale(small: &[u16], sw: usize, sh: usize, k: usize, w: usize, h: usize) -> Vec<u8> {
    let axis = |i: usize, n: usize| {
        let f = (i as f32 + 0.5) / k as f32 - 0.5;
        if f <= 0.0 {
            return (0, 0, 0.0f32);
        }
        let i0 = (f.floor() as usize).min(n - 1);
        let i1 = (i0 + 1).min(n - 1);
        (i0, i1, f - f.floor())
    };
    let cols: Vec<(usize, usize, f32)> = (0..w).map(|x| axis(x, sw)).collect();
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1, ty) = axis(y, sh);
        let (r0, r1) = (
            &small[y0 * sw..(y0 + 1) * sw],
            &small[y1 * sw..(y1 + 1) * sw],
        );
        for &(x0, x1, tx) in &cols {
            let top = f32::from(r0[x0]) + (f32::from(r0[x1]) - f32::from(r0[x0])) * tx;
            let bottom = f32::from(r1[x0]) + (f32::from(r1[x1]) - f32::from(r1[x0])) * tx;
            let v = top + (bottom - top) * ty;
            out.push(((v / 256.0) + 0.5).clamp(0.0, 255.0) as u8);
        }
    }
    out
}

/// Blurs one channel held in 8.8 fixed point (`plane`, which it uses as
/// scratch) with `sigma` device pixels and returns it as 8-bit values;
/// downscaled by an integer factor when `sigma` is above [`FULL_RES_SIGMA`].
fn blur_channel(plane: &mut [u16], w: usize, h: usize, sigma: f32, edge: Edge) -> Vec<u8> {
    let (k, s) = blur_plan(sigma);
    let sizes = box_sizes(s);
    if k == 1 {
        blur_plane(plane, w, h, sizes, edge);
        plane
            .iter()
            .map(|v| ((u32::from(*v) + 128) >> 8).min(255) as u8)
            .collect()
    } else {
        let (mut small, sw, sh) = downscale(plane, w, h, k, edge);
        blur_plane(&mut small, sw, sh, sizes, edge);
        upscale(&small, sw, sh, k, w, h)
    }
}

/// Gaussian blur of a premultiplied pixmap with `sigma` device pixels:
/// three box passes on each channel, on a copy downscaled by an integer
/// factor when `sigma` is above [`FULL_RES_SIGMA`].
pub(crate) fn blur_rgba(pm: &mut Pixmap, sigma: f32, edge: Edge) {
    let (k, s) = blur_plan(sigma);
    let sizes = box_sizes(s);
    if k == 1 && sizes == [1, 1, 1] {
        return;
    }
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let mut plane = vec![0u16; w * h];
    let mut out = [vec![0u8; 0], vec![], vec![], vec![]];
    for (c, dst) in out.iter_mut().enumerate() {
        for (p, px) in plane.iter_mut().zip(pm.data().chunks_exact(4)) {
            *p = u16::from(px[c]) << 8;
        }
        *dst = blur_channel(&mut plane, w, h, sigma, edge);
    }
    for (i, px) in pm.data_mut().chunks_exact_mut(4).enumerate() {
        let a = out[3][i];
        px[0] = out[0][i].min(a);
        px[1] = out[1][i].min(a);
        px[2] = out[2][i].min(a);
        px[3] = a;
    }
}

/// Puts a shadow of the layer's alpha under the layer.
fn drop_shadow(pm: &mut Pixmap, s: &SShadow, m: &Transform) {
    if s.color[3] == 0 {
        return;
    }
    let (ox, oy) = device_offset(s.dx, s.dy, m);
    let sigma = device_sigma(s.blur / 2.0, m);
    let Some(mut shadow) = Pixmap::new(pm.width(), pm.height()) else {
        return;
    };
    let whole = ox.fract() == 0.0 && oy.fract() == 0.0;
    let paint = PixmapPaint {
        quality: if whole {
            FilterQuality::Nearest
        } else {
            FilterQuality::Bilinear
        },
        ..PixmapPaint::default()
    };
    shadow.draw_pixmap(
        0,
        0,
        pm.as_ref(),
        &paint,
        Transform::from_translate(ox, oy),
        None,
    );
    // Only the alpha matters for the shadow.
    let (w, h) = (shadow.width() as usize, shadow.height() as usize);
    let mut plane: Vec<u16> = shadow
        .data()
        .chunks_exact(4)
        .map(|p| u16::from(p[3]) << 8)
        .collect();
    let alpha = blur_channel(&mut plane, w, h, sigma, Edge::Transparent);
    let [cr, cg, cb, ca] = s.color;
    for (px, a) in shadow.data_mut().chunks_exact_mut(4).zip(alpha) {
        let a = u32::from(a);
        let a_out = (u32::from(ca) * a + 127) / 255;
        let pre = |c: u8| ((u32::from(c) * a_out + 127) / 255) as u8;
        px.copy_from_slice(&[pre(cr), pre(cg), pre(cb), a_out as u8]);
    }
    shadow.draw_pixmap(
        0,
        0,
        pm.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    *pm = shadow;
}

/// Applies `effects` in order to a node's layer; `m` is the node's canvas
/// transform, which scales blur radii and shadow offsets.
pub(crate) fn apply_effects(layer: &mut Pixmap, effects: &[SEffect], m: &Transform) {
    for e in effects {
        match e {
            SEffect::Blur(r) => blur_rgba(layer, device_sigma(*r, m), Edge::Transparent),
            SEffect::DropShadow(s) => drop_shadow(layer, s, m),
            other => {
                if let Some(matrix) = color_matrix(other) {
                    apply_matrix(layer, &matrix);
                }
            }
        }
    }
}

/// Blurs what `target` already holds under `outline` (box-relative, drawn
/// with the canvas transform `m`), adjusts its brightness and saturation and
/// puts it back through the anti-aliased outline, the target's clip and
/// `opacity`.
///
/// The backdrop samples only the pixels inside the outline's device
/// bounding box that are also on the canvas (`canvas`, in canvas pixels)
/// and in the target, and repeats the edge pixels of that region, as
/// browsers bound `backdrop-filter`: nothing outside the glass is blurred
/// in, so an opaque backdrop stays opaque up to the glass's edges, while
/// transparency inside the glass is kept and blurs with the rest. The
/// blurred copy replaces what is under the outline (mixed by coverage).
pub(crate) fn draw_backdrop(
    target: &mut Target,
    outline: &Path,
    m: Transform,
    b: &SBackdrop,
    opacity: f32,
    canvas: &IRect,
) {
    if opacity <= 0.0 {
        return;
    }
    let ts = target.local(m);
    let sigma = device_sigma(b.blur, &m);
    let (tw, th) = (target.pixmap.width() as i32, target.pixmap.height() as i32);
    let whole = IRect {
        x: 0,
        y: 0,
        w: tw,
        h: th,
    };
    let ob = outline.bounds();
    let Some(bbox) = IRect::round_out(rect_bounds(
        &ts,
        ob.left(),
        ob.top(),
        ob.width(),
        ob.height(),
    )) else {
        return;
    };
    // Coverage may reach one pixel further for anti-aliasing.
    let Some(inner) = bbox.grow(1.0).intersect(&whole) else {
        return;
    };
    // What the blur sees: the glass's own box on the canvas, in the target.
    let on_canvas = IRect {
        x: canvas.x - target.x,
        y: canvas.y - target.y,
        ..*canvas
    };
    let Some(src) = bbox.intersect(&whole).and_then(|r| r.intersect(&on_canvas)) else {
        return;
    };
    let Some(mut sample) = Pixmap::new(src.w as u32, src.h as u32) else {
        return;
    };
    let row = src.w as usize * 4;
    for y in 0..src.h as usize {
        let from = ((src.y as usize + y) * tw as usize + src.x as usize) * 4;
        sample.data_mut()[y * row..(y + 1) * row]
            .copy_from_slice(&target.pixmap.data()[from..from + row]);
    }
    blur_rgba(&mut sample, sigma, Edge::Clamp);
    apply_matrix(&mut sample, &linear(b.brightness, 0.0));
    apply_matrix(&mut sample, &saturate(b.saturate));

    let Some(mut cover) = Mask::new(inner.w as u32, inner.h as u32) else {
        return;
    };
    cover.fill_path(
        outline,
        FillRule::Winding,
        true,
        ts.post_translate(-(inner.x as f32), -(inner.y as f32)),
    );
    let clip = target.mask.as_ref().map(Mask::data);
    let k = opacity.clamp(0.0, 1.0) / (255.0 * 255.0);
    let data = target.pixmap.data_mut();
    for y in 0..inner.h as usize {
        for x in 0..inner.w as usize {
            let (cx, cy) = (inner.x as usize + x, inner.y as usize + y);
            let ti = cy * tw as usize + cx;
            let c = u32::from(cover.data()[y * inner.w as usize + x])
                * clip.map_or(255, |m| u32::from(m[ti]));
            if c == 0 {
                continue;
            }
            let f = c as f32 * k;
            // Past the sampled region, its edge pixels repeat.
            let sx = (cx as i32).clamp(src.x, src.x + src.w - 1) - src.x;
            let sy = (cy as i32).clamp(src.y, src.y + src.h - 1) - src.y;
            let si = (sy as usize * src.w as usize + sx as usize) * 4;
            let s = &sample.data()[si..si + 4];
            let d = &mut data[ti * 4..ti * 4 + 4];
            // The blurred copy replaces the pixel, mixed in by coverage.
            for ch in 0..4 {
                let (sv, dv) = (s[ch] as f32, d[ch] as f32);
                d[ch] = (dv + (sv - dv) * f + 0.5).clamp(0.0, 255.0) as u8;
            }
            // Keep the pixel premultiplied.
            for ch in 0..3 {
                d[ch] = d[ch].min(d[3]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(c: [u8; 4]) -> Pixmap {
        let mut pm = Pixmap::new(1, 1).unwrap();
        pm.data_mut().copy_from_slice(&c);
        pm
    }

    fn run(e: SEffect, c: [u8; 4]) -> [u8; 4] {
        let mut pm = px(c);
        apply_effects(&mut pm, &[e], &Transform::identity());
        let d = pm.data();
        [d[0], d[1], d[2], d[3]]
    }

    #[test]
    fn identity_amounts_leave_opaque_pixels_alone() {
        let c = [12, 200, 99, 255];
        for e in [
            SEffect::Brightness(1.0),
            SEffect::Contrast(1.0),
            SEffect::Saturate(1.0),
            SEffect::Grayscale(0.0),
            SEffect::Invert(0.0),
            SEffect::Sepia(0.0),
            SEffect::HueRotate(0.0),
            SEffect::HueRotate(360.0),
        ] {
            let got = run(e, c);
            for k in 0..4 {
                assert!(got[k].abs_diff(c[k]) <= 1, "{e:?}: {got:?}");
            }
        }
    }

    #[test]
    fn transparent_pixels_stay_transparent() {
        for e in [
            SEffect::Invert(1.0),
            SEffect::Contrast(0.0),
            SEffect::Brightness(10.0),
        ] {
            assert_eq!(run(e, [0, 0, 0, 0]), [0, 0, 0, 0]);
        }
    }

    #[test]
    fn half_transparent_pixels_stay_premultiplied() {
        let got = run(SEffect::Brightness(10.0), [100, 50, 0, 128]);
        assert_eq!(got, [128, 128, 0, 128]);
        let got = run(SEffect::Invert(1.0), [128, 0, 0, 128]);
        assert_eq!(got, [0, 128, 128, 128]);
    }

    #[test]
    fn spread_is_bounded() {
        let big = Transform::from_scale(1.0e6, 1.0e6);
        let huge = effects_spread(&[SEffect::Blur(250.0)], &big);
        assert!(huge.is_finite() && huge <= MAX_REACH, "{huge}");
        // The reach of the box passes is close to three deviations.
        for sigma in [4.0f32, 20.0, 32.0, 33.0, 100.0, 250.0, 500.0] {
            let r = effects_spread(&[SEffect::Blur(sigma)], &Transform::identity());
            assert!(
                r >= 2.5 * sigma && r <= 3.3 * sigma + 4.0,
                "sigma {sigma}: reach {r}"
            );
        }
        let nan = Transform::from_row(f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0);
        assert!(effects_spread(&[SEffect::Blur(4.0)], &nan).is_finite());
    }
}
