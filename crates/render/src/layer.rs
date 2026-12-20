//! The layered composite path: a node drawn into an offscreen layer, then
//! effects, then composited into its target through its mask and clip with
//! its opacity and blend mode.

use fastframes_doc::Blend;
use tiny_skia::{BlendMode, FilterQuality, Mask, PixmapPaint, Transform};

use crate::effects::apply_effects;
use crate::mask::{combine, render_mask};
use crate::paint::{IRect, Painter, Placed, Target};
use crate::RenderError;

/// tiny-skia's blend mode for a document blend mode.
pub(crate) fn blend_mode(b: Blend) -> BlendMode {
    match b {
        Blend::Normal => BlendMode::SourceOver,
        Blend::Multiply => BlendMode::Multiply,
        Blend::Screen => BlendMode::Screen,
        Blend::Overlay => BlendMode::Overlay,
        Blend::Darken => BlendMode::Darken,
        Blend::Lighten => BlendMode::Lighten,
        Blend::ColorDodge => BlendMode::ColorDodge,
        Blend::ColorBurn => BlendMode::ColorBurn,
        Blend::HardLight => BlendMode::HardLight,
        Blend::SoftLight => BlendMode::SoftLight,
        Blend::Difference => BlendMode::Difference,
        Blend::Exclusion => BlendMode::Exclusion,
        Blend::Hue => BlendMode::Hue,
        Blend::Saturation => BlendMode::Saturation,
        Blend::Color => BlendMode::Color,
        Blend::Luminosity => BlendMode::Luminosity,
        Blend::Plus => BlendMode::Plus,
    }
}

#[cfg(test)]
thread_local! {
    /// The largest layer allocated on this thread, in bytes.
    pub(crate) static PEAK_LAYER_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Draws `p` through a layer covering `area` (target pixels, possibly beyond
/// the target so effects see content past its edges): content, then effects,
/// then the layer is composited into `target` through the node's mask times
/// `clip`, with the node's opacity and blend mode.
pub(crate) fn draw_layered(
    painter: &Painter<'_>,
    p: &Placed<'_>,
    area: &IRect,
    clip: Option<&Mask>,
    target: &mut Target,
) -> Result<(), RenderError> {
    let Some(mut layer) = Target::new(*area) else {
        return Err(RenderError::Canvas {
            width: area.w as u32,
            height: area.h as u32,
        });
    };
    #[cfg(test)]
    PEAK_LAYER_BYTES.with(|c| c.set(c.get().max(layer.pixmap.data().len())));
    painter.draw_content(p, area, &mut layer, 1.0)?;
    apply_effects(&mut layer.pixmap, &p.s.effects, &p.m);
    let masked = match &p.node.common.mask {
        Some(mask) => {
            let Some(coverage) = render_mask(painter, mask, [p.s.w, p.s.h], p.m, area)? else {
                return Err(RenderError::Canvas {
                    width: area.w as u32,
                    height: area.h as u32,
                });
            };
            let Some(m) = combine(&coverage, area, &target.rect(), clip) else {
                return Ok(());
            };
            Some(m)
        }
        None => None,
    };
    let clip = masked.as_ref().or(clip);
    let paint = PixmapPaint {
        opacity: p.s.opacity,
        blend_mode: blend_mode(p.node.common.blend),
        quality: FilterQuality::Nearest,
    };
    let (dx, dy) = (layer.x - target.x, layer.y - target.y);
    target.pixmap.draw_pixmap(
        dx,
        dy,
        layer.pixmap.as_ref(),
        &paint,
        Transform::identity(),
        clip,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use fastframes_doc::{build_scene, BindInputs, Loader, MediaKind};

    use super::*;
    use crate::{FrameCache, NoAssets, Renderer};

    struct NoFiles;

    impl Loader for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("no file {path}"))
        }

        fn media_duration(&self, _: &str, _: MediaKind) -> Option<f64> {
            None
        }
    }

    fn render(json: &str) -> crate::Image {
        let raw: serde_json::Value = serde_json::from_str(json).unwrap();
        let (scene, report) = build_scene(&raw, &BindInputs::default(), &NoFiles);
        let scene = scene.unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
        let (r, _) = Renderer::new(scene, Vec::new()).unwrap();
        r.render_frame(0, &NoAssets, &mut FrameCache::new(false))
            .unwrap()
    }

    const BOUND: usize = (1080 + 1500) * (1920 + 1500) * 4;

    fn canvas_doc(clip: &str) -> String {
        format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 1080, "height": 1920, "fps": 30, "background": "#000000"}},
                "tracks": [{{"id": "t", "clips": [{clip}]}}]}}"##
        )
    }

    #[test]
    fn blur_250_full_canvas_is_bounded() {
        PEAK_LAYER_BYTES.with(|c| c.set(0));
        let img = render(&canvas_doc(
            r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ffffff",
                "effects": [{"type": "blur", "radius": 250},
                            {"type": "drop_shadow", "dx": 300, "dy": 300, "blur": 0, "color": "#ff0000"}]}"##,
        ));
        let peak = PEAK_LAYER_BYTES.with(|c| c.get());
        assert!(peak > 0, "a layer was drawn");
        assert!(peak <= BOUND, "peak layer {peak} bytes");
        // The middle of a blurred full-canvas white rect stays bright.
        let i = (960 * 1080 + 540) * 4;
        assert!(img.rgba[i] > 200, "{:?}", &img.rgba[i..i + 4]);
        assert_eq!(img.rgba[i + 3], 255);
    }

    #[test]
    fn nested_blur_layers_are_bounded() {
        for depth in [3, 6] {
            let mut node = r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ffffff",
                "effects": [{"type": "blur", "radius": 250}]}"##
                .to_string();
            for d in 0..depth {
                node = format!(
                    r##"{{"type": "group", "id": "g{d}", "dur": 1,
                        "effects": [{{"type": "blur", "radius": 250}}], "children": [{node}]}}"##
                );
            }
            PEAK_LAYER_BYTES.with(|c| c.set(0));
            render(&canvas_doc(&node));
            let peak = PEAK_LAYER_BYTES.with(|c| c.get());
            assert!(
                peak > 0 && peak <= BOUND,
                "depth {depth}: peak layer {peak} bytes"
            );
        }
    }
}
