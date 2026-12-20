//! Images and video frames: which source frame a node needs and how it is
//! fitted into the node's box.

use std::cell::RefCell;

use fastframes_doc::{Fit, SKind, SNode, SVideo, Ticks};
use tiny_skia::{
    FillRule, FilterQuality, Mask, Paint, Path, Pattern, PixmapPaint, PixmapRef, SpreadMode,
    Transform,
};

use crate::assets::{Assets, Image};
use crate::cache::{draw_leaf, FrameCache};
use crate::eval::NodeState;
use crate::layout::rect_bounds;
use crate::paint::{IRect, Target};
use crate::raster::rect_path;
use crate::svg::{is_svg_src, SvgImage};
use crate::RenderError;

/// Fixed-point factor of the playback speed.
const SPEED_SCALE: i128 = 1_000_000;

/// The source time shown at scene time `t` by a video that starts at
/// `node_start`: `trim_in + (t - node_start) * speed`.
///
/// The speed is converted to fixed point with six decimals (rounded to the
/// nearest millionth) and everything else is integer math in `i128`, so a
/// given `(speed, t)` always gives the same tick; the product is rounded to
/// the nearest tick (halves toward positive infinity); every step saturates, and the result is
/// clamped to the `i64` range.
pub fn video_source_time(v: &SVideo, node_start: Ticks, t: Ticks) -> Ticks {
    let speed = if v.speed.is_finite() {
        // Saturating float-to-int conversion keeps absurd speeds finite.
        (v.speed * SPEED_SCALE as f64).round() as i128
    } else {
        0
    };
    let elapsed = t.0 as i128 - node_start.0 as i128;
    // |elapsed| < 2^64 and |speed| can be as large as 2^127, so the product
    // saturates instead of overflowing.
    let advanced = elapsed
        .saturating_mul(speed)
        .saturating_add(SPEED_SCALE / 2)
        .div_euclid(SPEED_SCALE);
    let total = (v.trim_in.0 as i128).saturating_add(advanced);
    Ticks(total.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

/// The video frame `node` needs at scene time `t`, as `(src, source time)`.
/// This is the one place that decides what `Assets::video_frame` is asked for.
pub(crate) fn video_request(node: &SNode, t: Ticks) -> Option<(String, Ticks)> {
    match &node.kind {
        SKind::Video(v) => Some((v.src.clone(), video_source_time(v, node.start, t))),
        _ => None,
    }
}

/// How an image of `iw` x `ih` pixels sits in a `bw` x `bh` box.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fitted {
    /// Image pixels to box pixels.
    scale: [f32; 2],
    /// Where the image's top-left corner lands in the box.
    offset: [f32; 2],
    /// The box area that shows the image: `[x0, y0, x1, y1]`.
    region: [f32; 4],
}

fn fitted(fit: Fit, iw: f32, ih: f32, bw: f32, bh: f32) -> Fitted {
    let uniform = |s: f32| {
        let (dw, dh) = (iw * s, ih * s);
        ([s, s], [(bw - dw) / 2.0, (bh - dh) / 2.0], [dw, dh])
    };
    match fit {
        Fit::Cover => {
            let (scale, offset, _) = uniform((bw / iw).max(bh / ih));
            Fitted {
                scale,
                offset,
                region: [0.0, 0.0, bw, bh],
            }
        }
        Fit::Contain => {
            let (scale, offset, size) = uniform((bw / iw).min(bh / ih));
            Fitted {
                scale,
                offset,
                region: [
                    offset[0],
                    offset[1],
                    offset[0] + size[0],
                    offset[1] + size[1],
                ],
            }
        }
        Fit::Fill => Fitted {
            scale: [bw / iw, bh / ih],
            offset: [0.0, 0.0],
            region: [0.0, 0.0, bw, bh],
        },
    }
}

/// Draws the image or the current video frame of `node` into its box placed
/// by `m`. Raster media is not cached: the decoded pixels are borrowed and
/// sampled with a bilinear filter. SVG images are rasterized into a leaf
/// under the full transform.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_media(
    node: &SNode,
    s: &NodeState,
    t: Ticks,
    m: Transform,
    opacity: f32,
    target: &mut Target,
    assets: &dyn Assets,
    cache: &RefCell<FrameCache>,
) -> Result<(), RenderError> {
    if let SKind::Image { src, fit, .. } = &node.kind {
        if is_svg_src(src) {
            if let Some(svg) = assets.svg(src) {
                draw_svg(
                    &svg,
                    src,
                    *fit,
                    s.radius.max(0.0),
                    s,
                    m,
                    opacity,
                    target,
                    cache,
                );
                return Ok(());
            }
        }
    }
    let (src, fit, radius, image) = match &node.kind {
        // `s.radius` is the static radius with animations applied.
        SKind::Image { src, fit, .. } => (src, *fit, s.radius.max(0.0), assets.image(src)),
        SKind::Video(v) => {
            let (_, time) = video_request(node, t).expect("a video node");
            (&v.src, v.fit, 0.0, assets.video_frame(&v.src, time))
        }
        _ => return Ok(()),
    };
    let image = image.ok_or_else(|| RenderError::MissingAsset(src.clone()))?;
    draw_image(&image, src, node, fit, radius, s, m, opacity, target)
}

/// The rectangle of the box that shows the media, with rounded corners.
fn region_path(f: &Fitted, radius: f32) -> Option<Path> {
    let r = &f.region;
    rect_path(r[0], r[1], r[2] - r[0], r[3] - r[1], radius)
}

/// Draws an SVG fitted into the node's box through the leaf cache: the
/// document is rasterized at the device transform (so it stays sharp under
/// any scale) and cut to the fitted region, rounded by `radius`.
#[allow(clippy::too_many_arguments)]
fn draw_svg(
    svg: &SvgImage,
    src: &str,
    fit: Fit,
    radius: f32,
    s: &NodeState,
    m: Transform,
    opacity: f32,
    target: &mut Target,
    cache: &RefCell<FrameCache>,
) {
    let [iw, ih] = svg.size();
    let f = fitted(fit, iw, ih, s.w, s.h);
    let Some(clip) = region_path(&f, radius) else {
        return;
    };
    let place = Transform::from_row(f.scale[0], 0.0, 0.0, f.scale[1], f.offset[0], f.offset[1]);
    let r = f.region;
    draw_leaf(
        cache,
        target,
        m,
        opacity,
        |mf| {
            let b = rect_bounds(mf, r[0], r[1], r[2] - r[0], r[3] - r[1]);
            Some([b[0] - 1.0, b[1] - 1.0, b[2] + 1.0, b[3] + 1.0])
        },
        |h| {
            h.str("svg");
            h.str(src);
            for v in f.region.iter().chain(&f.scale).chain(&f.offset) {
                h.f32(*v);
            }
            h.f32(radius);
        },
        |leaf, mf| {
            let ts = leaf.local(mf);
            let (w, h) = (leaf.pixmap.width(), leaf.pixmap.height());
            resvg::render(svg.tree(), ts.pre_concat(place), &mut leaf.pixmap.as_mut());
            if let Some(mut mask) = Mask::new(w, h) {
                mask.fill_path(&clip, FillRule::Winding, true, ts);
                leaf.pixmap.apply_mask(&mask);
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_image(
    image: &Image,
    src: &str,
    node: &SNode,
    fit: Fit,
    radius: f32,
    s: &NodeState,
    m: Transform,
    opacity: f32,
    target: &mut Target,
) -> Result<(), RenderError> {
    let unusable = || RenderError::Unsupported {
        id: node.id.clone(),
        what: format!("\"{src}\" is not a usable decoded image"),
    };
    let pixels =
        PixmapRef::from_bytes(&image.rgba, image.width, image.height).ok_or_else(unusable)?;
    let f = fitted(fit, image.width as f32, image.height as f32, s.w, s.h);
    let Some(path) = region_path(&f, radius) else {
        return Ok(());
    };
    let pattern = Pattern::new(
        pixels,
        SpreadMode::Pad,
        FilterQuality::Bilinear,
        1.0,
        Transform::from_row(f.scale[0], 0.0, 0.0, f.scale[1], f.offset[0], f.offset[1]),
    );
    let paint = Paint {
        shader: pattern,
        anti_alias: true,
        ..Paint::default()
    };
    if opacity >= 1.0 {
        let ts = target.local(m);
        target
            .pixmap
            .fill_path(&path, &paint, FillRule::Winding, ts, target.mask.as_ref());
        return Ok(());
    }
    // A pattern's own opacity does not mix with anti-aliased edge coverage
    // correctly (a bright fringe on rounded edges), so a translucent image is
    // drawn opaque into a layer over its bounds and composited with its
    // opacity, as a translucent group would be.
    let r = f.region;
    let b = rect_bounds(&m, r[0], r[1], r[2] - r[0], r[3] - r[1]);
    let Some(area) = IRect::round_out([b[0] - 1.0, b[1] - 1.0, b[2] + 1.0, b[3] + 1.0])
        .and_then(|a| a.intersect(&target.rect()))
    else {
        return Ok(());
    };
    let Some(mut layer) = Target::new(area) else {
        return Err(RenderError::Canvas {
            width: area.w as u32,
            height: area.h as u32,
        });
    };
    let ts = layer.local(m);
    layer
        .pixmap
        .fill_path(&path, &paint, FillRule::Winding, ts, None);
    let paint = PixmapPaint {
        opacity,
        quality: FilterQuality::Nearest,
        ..PixmapPaint::default()
    };
    target.pixmap.draw_pixmap(
        layer.x - target.x,
        layer.y - target.y,
        layer.pixmap.as_ref(),
        &paint,
        Transform::identity(),
        target.mask.as_ref(),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_contain_and_fill_geometry() {
        let c = fitted(Fit::Cover, 4.0, 2.0, 100.0, 100.0);
        assert_eq!(c.scale, [50.0, 50.0]);
        assert_eq!(c.offset, [-50.0, 0.0]);
        assert_eq!(c.region, [0.0, 0.0, 100.0, 100.0]);
        let c = fitted(Fit::Contain, 4.0, 2.0, 100.0, 100.0);
        assert_eq!(c.scale, [25.0, 25.0]);
        assert_eq!(c.region, [0.0, 25.0, 100.0, 75.0]);
        let c = fitted(Fit::Fill, 4.0, 2.0, 100.0, 100.0);
        assert_eq!(c.scale, [25.0, 50.0]);
    }
}
