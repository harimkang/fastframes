//! `html` nodes: captured pages drawn like video frames.
//!
//! The renderer never runs a browser. It names the captures it needs as
//! `(node id, local time)` (see `Renderer::required_html_frames`) and draws
//! whatever [`Assets::html_frame`] hands back, fitted into the node's box.

use fastframes_doc::{SKind, SNode, Ticks};
use tiny_skia::Transform;

use crate::assets::Assets;
use crate::eval::NodeState;
use crate::media_draw::draw_image;
use crate::paint::Target;
use crate::RenderError;

/// The capture `node` shows at scene time `t`, as `(node id, local time)`.
/// This is the one place that decides what `Assets::html_frame` is asked for.
pub(crate) fn html_request(node: &SNode, t: Ticks) -> Option<(String, Ticks)> {
    match &node.kind {
        SKind::Html(_) => Some((node.id.clone(), Ticks(t.0.saturating_sub(node.start.0)))),
        _ => None,
    }
}

/// Draws the capture of `node` at scene time `t` into its box placed by `m`.
/// A capture the assets do not have is [`RenderError::MissingAsset`] naming
/// the node.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_html(
    node: &SNode,
    s: &NodeState,
    t: Ticks,
    m: Transform,
    opacity: f32,
    target: &mut Target,
    assets: &dyn Assets,
) -> Result<(), RenderError> {
    let (SKind::Html(h), Some((id, local))) = (&node.kind, html_request(node, t)) else {
        return Ok(());
    };
    let image = assets
        .html_frame(&id, local)
        .ok_or_else(|| RenderError::MissingAsset(id.clone()))?;
    draw_image(&image, &id, node, h.fit, 0.0, s, m, opacity, target)
}

/// The viewport of a page shown in a `w` x `h` box: the box size rounded,
/// each side clamped to `1..=4096`.
pub(crate) fn default_viewport(w: f32, h: f32) -> [u32; 2] {
    let side = |v: f32| {
        if v.is_finite() {
            v.round().clamp(1.0, 4096.0) as u32
        } else {
            1
        }
    };
    [side(w), side(h)]
}
