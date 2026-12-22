//! Masks: mask nodes drawn in the masked node's box space and turned into
//! coverage.

use fastframes_doc::{MaskKind, SMask};
use tiny_skia::{Mask, MaskType, Transform};

use crate::paint::{IRect, Painter, Target};
use crate::RenderError;

/// The coverage of `mask` over `area` (target pixels): its nodes drawn with
/// the masked node's transform `m` and box size `size`, as alpha or
/// luminance, inverted when asked. Pixels no mask node covers are 0 (255
/// when inverted). `Ok(None)` when the area cannot be allocated.
pub(crate) fn render_mask(
    painter: &Painter<'_>,
    mask: &SMask,
    size: [f32; 2],
    m: Transform,
    area: &IRect,
) -> Result<Option<Mask>, RenderError> {
    let Some(mut target) = Target::new(*area) else {
        return Ok(None);
    };
    for node in &mask.nodes {
        painter.draw(node, &m, size, area, &mut target)?;
    }
    let kind = match mask.kind {
        MaskKind::Alpha => MaskType::Alpha,
        MaskKind::Luminance => MaskType::Luminance,
    };
    let mut out = Mask::from_pixmap(target.pixmap.as_ref(), kind);
    if mask.invert {
        for v in out.data_mut() {
            *v = 255 - *v;
        }
    }
    Ok(Some(out))
}

/// `a * b / 255`, rounded, per byte.
pub(crate) fn multiply(into: &mut [u8], by: &[u8]) {
    for (a, b) in into.iter_mut().zip(by) {
        *a = ((*a as u32 * *b as u32 + 127) / 255) as u8;
    }
}

/// `layer_mask` (covering `layer`) placed into a mask of `target`'s size,
/// multiplied with `clip` (target-sized) when there is one. Target pixels
/// outside `layer` get 0: the layer draws nothing there.
pub(crate) fn combine(
    layer_mask: &Mask,
    layer: &IRect,
    target: &IRect,
    clip: Option<&Mask>,
) -> Option<Mask> {
    let mut out = Mask::new(target.w as u32, target.h as u32)?;
    if let Some(inter) = layer.intersect(target) {
        let (lw, tw) = (layer.w as usize, target.w as usize);
        let src = layer_mask.data();
        let dst = out.data_mut();
        for row in 0..inter.h as usize {
            let ly = (inter.y - layer.y) as usize + row;
            let ty = (inter.y - target.y) as usize + row;
            let lx = (inter.x - layer.x) as usize;
            let tx = (inter.x - target.x) as usize;
            let n = inter.w as usize;
            dst[ty * tw + tx..ty * tw + tx + n]
                .copy_from_slice(&src[ly * lw + lx..ly * lw + lx + n]);
        }
    }
    if let Some(c) = clip {
        multiply(out.data_mut(), c.data());
    }
    Some(out)
}
