//! Contrast math and the search for the color behind a piece of text.

use fastframes_doc::{BackgroundMode, Blend, Prop, Rgba, SFill, SKind, SNode, STextProps};

use super::{is_text, text_props, Cx, FrameView, Info, OPAQUE};

pub(super) enum Outcome {
    Ratio(f64),
    Skip(String),
}

fn linear(channel: u8) -> f64 {
    let c = channel as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        libm::pow((c + 0.055) / 1.055, 2.4)
    }
}

/// WCAG 2.x relative luminance of an sRGB color.
fn luminance(c: [u8; 3]) -> f64 {
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

/// The WCAG 2.x contrast ratio of two opaque colors, from 1 to 21.
pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Whether two canvas rectangles share more than a pixel in both axes.
pub(super) fn intersects(a: [f32; 4], b: [f32; 4]) -> bool {
    a[2].min(b[2]) - a[0].max(b[0]) > 1.0 && a[3].min(b[3]) - a[1].max(b[1]) > 1.0
}

fn covers(outer: [f32; 4], inner: [f32; 4]) -> bool {
    outer[0] <= inner[0] + 0.5
        && outer[1] <= inner[1] + 0.5
        && outer[2] >= inner[2] - 0.5
        && outer[3] >= inner[3] - 0.5
}

/// `r` shrunk by `by` on every side: a rounded shape of radius `by / 0.3`
/// covers at least this much of its bounds.
fn inset(r: [f32; 4], by: f32) -> [f32; 4] {
    [r[0] + by, r[1] + by, r[2] - by, r[3] - by]
}

/// No rotation other than multiples of 90 degrees on the node or its groups.
pub(super) fn axis_aligned(info: &Info) -> bool {
    std::iter::once(&info.node)
        .chain(info.ancestors.iter())
        .all(|n| {
            n.common.transform.rotate % 90.0 == 0.0
                && !n
                    .common
                    .anims
                    .iter()
                    .any(|a| a.prop == Prop::TransformRotate)
        })
}

/// Why the text's color is not its fill, if it is not: the node or an
/// enclosing group changes its pixels after drawing (effects, blend) or
/// draws a backdrop. The reason says which, and where.
fn effects_reason(info: &Info) -> Option<String> {
    let what = |n: &SNode| {
        if !n.common.effects.is_empty() {
            Some("effects")
        } else if n.common.blend != Blend::Normal {
            Some("a blend mode")
        } else if n.common.backdrop.is_some() {
            Some("a backdrop")
        } else {
            None
        }
    };
    if let Some(w) = what(info.node) {
        return Some(format!("text has {w}"));
    }
    info.ancestors.iter().rev().find_map(|n| {
        Some(format!(
            "group \"{}\" around the text has {}",
            n.id,
            what(n)?
        ))
    })
}

impl Cx<'_> {
    /// The contrast of the text node at `view.boxes[idx]` against its
    /// backdrop, or why it cannot be judged.
    pub(super) fn contrast(
        &self,
        view: &FrameView,
        idx: usize,
        i: usize,
        props: &STextProps,
    ) -> Outcome {
        let node = self.infos[i].node;
        let nb = &view.boxes[idx];
        let Some(tb) = &nb.text else {
            return Outcome::Skip("text is not shown".to_string());
        };
        if let Some(reason) = effects_reason(&self.infos[i]) {
            return Outcome::Skip(reason);
        }
        // Text colors (the fill at this frame, each span's own fill, the
        // active-word color), each with the highlight behind it.
        let fill = match &nb.fill {
            Some(SFill::Solid(c)) => *c,
            _ => props.fill,
        };
        let mut colors: Vec<(Rgba, Option<Rgba>)> = match &node.kind {
            SKind::Text(t) => t
                .spans
                .iter()
                .filter(|s| !s.text.trim().is_empty())
                .map(|s| (if s.inherits_fill { fill } else { s.fill }, s.highlight))
                .collect(),
            _ => Vec::new(),
        };
        if colors.is_empty() {
            colors.push((fill, props.highlight));
        }
        if let SKind::Captions(c) = &node.kind {
            if let Some(a) = c.active.and_then(|a| a.fill) {
                colors.push((a, props.highlight));
            }
        }
        if colors
            .iter()
            .any(|(c, _)| nb.opacity * (c[3] as f32 / 255.0) < OPAQUE)
        {
            return Outcome::Skip("text is translucent".to_string());
        }
        if colors.iter().any(|(_, h)| h.is_some_and(|h| h[3] < 255)) {
            return Outcome::Skip("highlight is translucent".to_string());
        }
        // The backdrop is needed only for text without an opaque highlight.
        let back = if colors.iter().any(|(_, h)| h.is_none()) {
            match self.backdrop(view, idx, props, tb.content) {
                Ok(c) => Some(c),
                Err(reason) => return Outcome::Skip(reason),
            }
        } else {
            None
        };
        let ratio = colors
            .iter()
            .map(|(c, h)| {
                let back = match (h, back) {
                    (Some(h), _) => [h[0], h[1], h[2]],
                    (None, Some(b)) => b,
                    (None, None) => [0, 0, 0],
                };
                let a = c[3] as f64 / 255.0;
                let mixed = [0, 1, 2].map(|k| {
                    (c[k] as f64 * a + back[k] as f64 * (1.0 - a))
                        .round()
                        .clamp(0.0, 255.0) as u8
                });
                contrast_ratio(mixed, back)
            })
            .fold(f64::INFINITY, f64::min);
        Outcome::Ratio(ratio)
    }

    /// The opaque color behind the text content box `content`, or why it
    /// cannot be known. Layers painted before the text are searched from the
    /// top; the first one that touches the content box decides.
    fn backdrop(
        &self,
        view: &FrameView,
        idx: usize,
        props: &STextProps,
        content: [f32; 4],
    ) -> Result<[u8; 3], String> {
        if let Some(bg) = &props.background {
            return match &bg.fill {
                SFill::Solid(c) if c[3] == 255 => Ok([c[0], c[1], c[2]]),
                SFill::Solid(_) => Err("backdrop is translucent".to_string()),
                _ => Err("backdrop is a gradient".to_string()),
            };
        }
        let own = super::base_id(&view.boxes[idx].id);
        for b in view.boxes[..idx].iter().rev() {
            if !b.visible || !intersects(b.bounds, content) {
                continue;
            }
            let base = super::base_id(&b.id);
            let Some(&j) = self.by_id.get(base) else {
                continue;
            };
            let info = &self.infos[j];
            if effects_reason(info).is_some() {
                return Err("backdrop has effects".to_string());
            }
            match &info.node.kind {
                // Containers draw nothing themselves.
                SKind::Group { .. } | SKind::Repeat(_) | SKind::Audio(_) => {}
                SKind::Text(_) | SKind::Captions(_) => {
                    // Another copy of the same text is not other text: its
                    // glyphs are not taken for the backdrop, only its plate.
                    if let Some(color) = self.text_layer(b, info, content, base == own)? {
                        return Ok(color);
                    }
                }
                SKind::Image { .. } => return Err("backdrop is an image".to_string()),
                SKind::Video(_) => return Err("backdrop is a video".to_string()),
                SKind::Html(_) => return Err("backdrop is an html layer".to_string()),
                SKind::External { .. } => return Err("backdrop is an external layer".to_string()),
                SKind::Rect { radius, .. }
                | SKind::Stack(fastframes_doc::SStack { radius, .. }) => match &b.fill {
                    None => {}
                    Some(SFill::Solid(c)) => {
                        if b.opacity < OPAQUE || c[3] < 255 {
                            return Err("backdrop is translucent".to_string());
                        }
                        if info.node.common.clip.is_some() || !axis_aligned(info) {
                            return Err(
                                "backdrop is clipped or rotated, so its coverage is unknown"
                                    .to_string(),
                            );
                        }
                        // Corners are drawn with the radius clamped to half
                        // the shorter side, so a pill is not inverted.
                        let [x0, y0, x1, y1] = b.bounds;
                        let r = radius.max(0.0).min(0.5 * (x1 - x0).min(y1 - y0));
                        if !covers(inset(b.bounds, r * 0.3), content) {
                            return Err(format!(
                                "backdrop is only partially covered by {} \"{}\"",
                                b.kind, b.id
                            ));
                        }
                        return Ok([c[0], c[1], c[2]]);
                    }
                    Some(_) => return Err("backdrop is a gradient".to_string()),
                },
                SKind::Ellipse { .. } | SKind::Path { .. } => {
                    if b.fill.is_some() {
                        let what = if matches!(info.node.kind, SKind::Ellipse { .. }) {
                            "an ellipse"
                        } else {
                            "a path"
                        };
                        return Err(format!("backdrop is {what}"));
                    }
                }
            }
        }
        let bg = self.scene.canvas.background;
        if bg[3] == 255 {
            Ok([bg[0], bg[1], bg[2]])
        } else {
            Err("canvas background is translucent".to_string())
        }
    }

    /// An earlier text or captions node that touches `content`: `Ok(Some)`
    /// when its background plate is an opaque solid block that fully covers
    /// the content box, `Ok(None)` when it does not matter, `Err` with the
    /// reason when the color behind the text cannot be known. The glyphs of
    /// `copy`, another copy of the text being judged, do not count.
    fn text_layer(
        &self,
        b: &crate::NodeBox,
        info: &Info,
        content: [f32; 4],
        copy: bool,
    ) -> Result<Option<[u8; 3]>, String> {
        let Some(tb) = &b.text else {
            return Ok(None);
        };
        if !copy && intersects(tb.content, content) {
            return Err("overlaps other text".to_string());
        }
        let Some(bg) = text_props(info.node).and_then(|p| p.background.as_ref()) else {
            return Ok(None);
        };
        let Some(plate) = tb.plate.filter(|p| intersects(*p, content)) else {
            return Ok(None);
        };
        debug_assert!(is_text(info.node));
        match &bg.fill {
            SFill::Solid(c) if c[3] == 255 => {
                if b.opacity < OPAQUE {
                    return Err("backdrop is translucent".to_string());
                }
                if info.node.common.clip.is_some() || !axis_aligned(info) {
                    return Err(
                        "backdrop is clipped or rotated, so its coverage is unknown".to_string()
                    );
                }
                let whole = bg.mode == BackgroundMode::Block
                    && covers(inset(plate, bg.radius * 0.3), content);
                if whole {
                    Ok(Some([c[0], c[1], c[2]]))
                } else {
                    Err(format!(
                        "backdrop is only partially covered by the plate of text \"{}\"",
                        b.id
                    ))
                }
            }
            SFill::Solid(_) => Err("backdrop is translucent".to_string()),
            _ => Err("backdrop is a gradient".to_string()),
        }
    }
}
