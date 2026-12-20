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

/// The lowest copy opacity that can change a pixel: below half of one 8-bit
/// step, a copy rounds to nothing.
const MIN_COPY_OPACITY: f32 = 1.0 / 510.0;

/// Whether a copy with this opacity shows at all.
pub(crate) fn copy_shows(opacity: f32) -> bool {
    opacity >= MIN_COPY_OPACITY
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

    use fastframes_doc::{build_scene, BindInputs, Loader, MediaKind};

    use crate::paint::COPY_LAYERS;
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

    /// Renders frame 0 of a 1080x1920 canvas holding `clip`, with the copy
    /// layer counters reset first.
    fn render(clip: &str) -> crate::Image {
        let json = format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 1080, "height": 1920, "fps": 30, "background": "#000000"}},
                "tracks": [{{"id": "t", "clips": [{clip}]}}]}}"##
        );
        let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
        let (scene, report) = build_scene(&raw, &BindInputs::default(), &NoFiles);
        let scene = scene.unwrap_or_else(|| panic!("{:#?}", report.diagnostics));
        let (r, _) = Renderer::new(scene, Vec::new()).unwrap();
        COPY_LAYERS.with(|c| c.set(Default::default()));
        r.render_frame(0, &NoAssets, &mut FrameCache::new(false))
            .unwrap()
    }

    fn dots(count: u32, step: [f32; 2], opacity: f64, child: &str) -> String {
        format!(
            r##"{{"type": "repeat", "id": "rep", "dur": 1,
                "box": {{"x": 20, "y": 20, "w": 1040, "h": 1880}},
                "count": {count}, "offset": {{"x": {}, "y": {}, "opacity": {opacity}}},
                "children": [{child}]}}"##,
            step[0], step[1]
        )
    }

    const DOT: &str = r##"{"type": "ellipse", "id": "dot", "dur": 1,
        "box": {"x": 0, "y": 0, "w": 12, "h": 12}, "fill": "#ffcc00"}"##;

    /// Two overlapping children, so a translucent copy needs a layer.
    const PAIR: &str = r##"{"type": "rect", "id": "a", "dur": 1,
            "box": {"x": 0, "y": 0, "w": 30, "h": 30}, "fill": "#ff0000"},
        {"type": "ellipse", "id": "b", "dur": 1,
            "box": {"x": 10, "y": 10, "w": 30, "h": 30}, "fill": "#00ff00"}"##;

    #[test]
    fn copy_layers_cover_only_their_copy() {
        render(&dots(10, [100.0, 180.0], 0.9, PAIR));
        let stats = COPY_LAYERS.with(|c| c.get());
        // Copy 0 is opaque; the other nine each get a layer around their
        // 40x40 children, rounded out by at most a pixel on each side.
        assert_eq!(stats.layers, 9, "{stats:?}");
        assert!(stats.max_pixels <= 42 * 42, "{stats:?}");
    }

    #[test]
    fn a_thousand_translucent_dots_stay_cheap() {
        let img = render(&dots(1000, [1.0, 1.8], 0.999, DOT));
        let stats = COPY_LAYERS.with(|c| c.get());
        assert!(stats.total_pixels <= 4 * 1000 * 12 * 12, "{stats:?}");
        // The last dot is still drawn.
        let (x, y) = (20 + 999 + 6, 20 + (999.0f32 * 1.8) as usize + 6);
        assert!(img.rgba[(y * 1080 + x) * 4] > 0);
    }

    #[test]
    fn single_children_fade_without_a_layer() {
        // One ellipse per copy needs no layer; wrapped in a group it does.
        // Both draw the same pixels.
        let direct = render(&dots(8, [60.0, 40.0], 0.7, DOT));
        assert_eq!(COPY_LAYERS.with(|c| c.get()).layers, 0);
        let group = format!(
            r##"{{"type": "group", "id": "g", "dur": 1,
                "box": {{"x": 0, "y": 0, "w": 1040, "h": 1880}}, "children": [{DOT}]}}"##
        );
        let layered = render(&dots(8, [60.0, 40.0], 0.7, &group));
        assert_eq!(COPY_LAYERS.with(|c| c.get()).layers, 7);
        let worst = direct
            .rgba
            .iter()
            .zip(&layered.rgba)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(worst <= 1, "pixels differ by {worst}");
    }

    #[test]
    fn invisible_copies_are_skipped() {
        // 0.5^8 = 1/256 still shows; 0.5^9 = 1/512 rounds to nothing.
        render(&dots(20, [50.0, 50.0], 0.5, PAIR));
        assert_eq!(COPY_LAYERS.with(|c| c.get()).layers, 8);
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
