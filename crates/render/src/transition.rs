//! Clip transitions.
//!
//! A clip's `transition` describes how it enters over the previous clip of
//! its track. The resolver guarantees the two overlap by exactly the
//! transition's duration, so the window is `[b.start, b.start + dur)`. While
//! it runs, both clips are drawn to canvas-sized layers (or directly, for
//! slides and wipes) and combined; the track's result is then composited over
//! the tracks below. Outside the window clips draw normally.
//!
//! Directions name the way things move: in a `slide` to the `left`, the
//! outgoing clip leaves to the left and the incoming one arrives from the
//! right; in a `wipe` to the `right`, the incoming clip is revealed from the
//! left edge toward the right. Without a `direction`, `slide` goes left and
//! `wipe` goes right.
//!
//! The resolver also rejects windows of one track that run at the same time
//! (`overlapping_transitions`), so at most one window per track is active at
//! any frame.

use fastframes_doc::{
    Direction, EaseDir, EaseFamily, Easing, SNode, STransition, Ticks, TransitionKind,
};
use tiny_skia::{BlendMode, FillRule, Mask, PathBuilder, PixmapPaint, Rect, Transform};

use crate::ease::ease;
use crate::layout::is_active;
use crate::paint::{IRect, Painter, Target};
use crate::RenderError;

/// A transition in progress on one track.
pub(crate) struct Window<'n> {
    pub a: &'n SNode,
    pub b: &'n SNode,
    pub kind: TransitionKind,
    /// Eased progress in `0..1`.
    pub p: f32,
    /// Transforms the clips are drawn under (slides move them).
    pub a_parent: Transform,
    pub b_parent: Transform,
    /// Whether the clip contributes anything at this progress.
    pub draw_a: bool,
    pub draw_b: bool,
    /// For wipes: the canvas area where `b` shows, `[x0, y0, x1, y1]`.
    pub wipe: [f32; 4],
}

/// What to draw for one clip position of a track.
pub(crate) enum Item<'n> {
    Plain(&'n SNode),
    Window(Window<'n>),
}

fn direction_vector(d: Direction) -> [f32; 2] {
    match d {
        Direction::Left => [-1.0, 0.0],
        Direction::Right => [1.0, 0.0],
        Direction::Up => [0.0, -1.0],
        Direction::Down => [0.0, 1.0],
    }
}

fn window<'n>(
    a: &'n SNode,
    b: &'n SNode,
    tr: &STransition,
    t: Ticks,
    canvas: [f32; 2],
) -> Window<'n> {
    let raw = (t.0 - b.start.0) as f64 / tr.dur.0 as f64;
    let p = ease(&Easing::Ease(EaseDir::InOut, EaseFamily::Cubic), raw as f32);
    let (w, h) = (canvas[0], canvas[1]);
    let mut win = Window {
        a,
        b,
        kind: tr.kind,
        p,
        a_parent: Transform::identity(),
        b_parent: Transform::identity(),
        draw_a: true,
        draw_b: true,
        wipe: [0.0, 0.0, w, h],
    };
    match tr.kind {
        TransitionKind::Crossfade => {
            win.draw_a = p < 1.0;
            win.draw_b = p > 0.0;
        }
        TransitionKind::Slide => {
            let d = direction_vector(tr.direction.unwrap_or(Direction::Left));
            win.a_parent = Transform::from_translate(d[0] * w * p, d[1] * h * p);
            win.b_parent = Transform::from_translate(d[0] * w * (p - 1.0), d[1] * h * (p - 1.0));
        }
        TransitionKind::Wipe => {
            win.draw_b = p > 0.0;
            win.wipe = match tr.direction.unwrap_or(Direction::Right) {
                Direction::Right => [0.0, 0.0, w * p, h],
                Direction::Left => [w * (1.0 - p), 0.0, w, h],
                Direction::Down => [0.0, 0.0, w, h * p],
                Direction::Up => [0.0, h * (1.0 - p), w, h],
            };
        }
    }
    win
}

/// The things to draw for a track at scene time `t`, in paint order. A clip
/// that takes part in a running transition is drawn by its window instead
/// of on its own.
pub(crate) fn track_items<'n>(nodes: &'n [SNode], t: Ticks, canvas: [f32; 2]) -> Vec<Item<'n>> {
    let mut windows: Vec<Option<Window<'n>>> = (0..nodes.len()).map(|_| None).collect();
    let mut outgoing = vec![false; nodes.len()];
    for (bi, b) in nodes.iter().enumerate() {
        let Some(tr) = &b.transition else { continue };
        if tr.dur.0 <= 0 || !is_active(b, t) || t >= b.start + tr.dur {
            continue;
        }
        // The previous clip: started before `b` (or earlier in the document
        // at the same time) and still running when `b` starts; the one that
        // ends last, the first of equals.
        let mut prev: Option<usize> = None;
        for (ai, a) in nodes.iter().enumerate() {
            let before = a.start < b.start || (a.start == b.start && ai < bi);
            if ai == bi || !before || a.end <= b.start {
                continue;
            }
            if prev.is_none_or(|pi| a.end > nodes[pi].end) {
                prev = Some(ai);
            }
        }
        let Some(ai) = prev.filter(|&ai| is_active(&nodes[ai], t)) else {
            continue;
        };
        outgoing[ai] = true;
        windows[bi] = Some(window(&nodes[ai], b, tr, t, canvas));
    }
    let mut items = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        match windows[i].take() {
            Some(w) => items.push(Item::Window(w)),
            None if outgoing[i] => {}
            None => items.push(Item::Plain(node)),
        }
    }
    items
}

impl Painter<'_> {
    /// Draws one track's clips into `target`, a canvas-sized target at the
    /// origin. A track with a running transition is drawn to a layer first
    /// and then composited as a whole.
    pub fn draw_track(&self, nodes: &[SNode], target: &mut Target) -> Result<(), RenderError> {
        let rect = target.rect();
        let canvas = [rect.w as f32, rect.h as f32];
        let items = track_items(nodes, self.t, canvas);
        let identity = Transform::identity();
        if items.iter().all(|i| matches!(i, Item::Plain(_))) {
            for item in &items {
                if let Item::Plain(node) = item {
                    self.draw(node, &identity, canvas, &rect, target)?;
                }
            }
            return Ok(());
        }
        let mut layer = new_layer(&rect)?;
        for item in &items {
            match item {
                Item::Plain(node) => self.draw(node, &identity, canvas, &rect, &mut layer)?,
                Item::Window(w) => self.draw_window(w, &rect, &mut layer)?,
            }
        }
        target.pixmap.draw_pixmap(
            layer.x - target.x,
            layer.y - target.y,
            layer.pixmap.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            target.mask.as_ref(),
        );
        Ok(())
    }

    fn draw_window(
        &self,
        w: &Window<'_>,
        rect: &IRect,
        dst: &mut Target,
    ) -> Result<(), RenderError> {
        let canvas = [rect.w as f32, rect.h as f32];
        match w.kind {
            TransitionKind::Crossfade => {
                // a * (1 - p) + b * p, computed on premultiplied layers.
                // Two canvas layers: the mix, and one reused for each clip.
                let mut mix = new_layer(rect)?;
                let mut layer = new_layer(rect)?;
                for (node, draw, weight) in [(w.a, w.draw_a, 1.0 - w.p), (w.b, w.draw_b, w.p)] {
                    if !draw {
                        continue;
                    }
                    layer.pixmap.fill(tiny_skia::Color::TRANSPARENT);
                    self.draw(node, &Transform::identity(), canvas, rect, &mut layer)?;
                    let paint = PixmapPaint {
                        opacity: weight,
                        blend_mode: BlendMode::Plus,
                        ..PixmapPaint::default()
                    };
                    mix.pixmap.draw_pixmap(
                        0,
                        0,
                        layer.pixmap.as_ref(),
                        &paint,
                        Transform::identity(),
                        None,
                    );
                }
                dst.pixmap.draw_pixmap(
                    0,
                    0,
                    mix.pixmap.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    dst.mask.as_ref(),
                );
            }
            TransitionKind::Slide => {
                if w.draw_a {
                    self.draw(w.a, &w.a_parent, canvas, rect, dst)?;
                }
                if w.draw_b {
                    self.draw(w.b, &w.b_parent, canvas, rect, dst)?;
                }
            }
            TransitionKind::Wipe => {
                if w.draw_a {
                    self.draw(w.a, &Transform::identity(), canvas, rect, dst)?;
                }
                if w.draw_b {
                    let Some(mask) = wipe_mask(dst, w.wipe) else {
                        return Ok(());
                    };
                    let saved = dst.mask.replace(mask);
                    let r = self.draw(w.b, &Transform::identity(), canvas, rect, dst);
                    dst.mask = saved;
                    r?;
                }
            }
        }
        Ok(())
    }

    /// Appends the pictures one track needs, mirroring [`draw_track`].
    pub fn needs_track(&self, nodes: &[SNode], rect: &IRect, out: &mut Vec<crate::paint::Need>) {
        let canvas = [rect.w as f32, rect.h as f32];
        let identity = Transform::identity();
        for item in track_items(nodes, self.t, canvas) {
            match item {
                Item::Plain(node) => self.needs(node, &identity, canvas, rect, out),
                Item::Window(w) => {
                    // Parents are the identity for everything but slides.
                    if w.draw_a {
                        self.needs(w.a, &w.a_parent, canvas, rect, out);
                    }
                    if w.draw_b {
                        self.needs(w.b, &w.b_parent, canvas, rect, out);
                    }
                }
            }
        }
    }
}

fn new_layer(rect: &IRect) -> Result<Target, RenderError> {
    Target::new(*rect).ok_or(RenderError::Canvas {
        width: rect.w as u32,
        height: rect.h as u32,
    })
}

/// A mask that is 1 inside `r` (canvas pixels, anti-aliased), or `None` when
/// the area is empty.
fn wipe_mask(dst: &Target, r: [f32; 4]) -> Option<Mask> {
    let rect = Rect::from_ltrb(r[0], r[1], r[2], r[3])?;
    let path = PathBuilder::from_rect(rect);
    let mut mask = Mask::new(dst.pixmap.width(), dst.pixmap.height())?;
    mask.fill_path(
        &path,
        FillRule::Winding,
        true,
        dst.local(Transform::identity()),
    );
    Some(mask)
}
