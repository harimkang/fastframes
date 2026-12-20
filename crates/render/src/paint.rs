//! Drawing the node tree: paint construction, layers, clipping and
//! compositing.

use std::cell::RefCell;

use fastframes_doc::{Blend, Rgba, SFill, SKind, SNode, SRepeat, SShadow, SStroke, Ticks};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Mask, Paint, Path, Pixmap, PixmapPaint, Point,
    RadialGradient, Shader, SpreadMode, Stroke, Transform,
};

use crate::assets::Assets;
use crate::blur::{draw_shadow, spread, ShadowSpec};
use crate::cache::{draw_leaf, Fnv, FrameCache};
use crate::effects::{draw_backdrop, effects_spread, MAX_EFFECT_SPREAD};
use crate::eval::{node_state, NodeState};
use crate::html_draw::{draw_html, html_request};
use crate::layer::draw_layered;
use crate::layout::{is_active, is_finite, local_transform, rect_bounds};
use crate::media_draw::{draw_media, video_request};
use crate::raster::{clip_path, ellipse_path, rect_path, svg_path};
use crate::repeat::{copy_shows, copy_time, copy_transform};
use crate::stack::{arrange, fixed_size, Arranged, ChildBox};
use crate::stroke::styled_stroke;
use crate::text_draw::{text_state, TextFrame};
use crate::text_prep::TextEngine;
use crate::RenderError;

/// Coordinates beyond this are clamped when rounding bounds to pixels; no
/// canvas or layer comes close.
const COORD_LIMIT: f32 = (1 << 28) as f32;

/// A source picture a draw asks the assets for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Need {
    /// `(src, source time)` of a video.
    Video(String, Ticks),
    /// `(node id, local time)` of an html node.
    Html(String, Ticks),
}

/// An integer pixel rectangle with a positive size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IRect {
    /// The smallest pixel rectangle covering `[x0, y0, x1, y1]`; `None` when it
    /// is empty or not a number.
    pub fn round_out(b: [f32; 4]) -> Option<IRect> {
        if b.iter().any(|v| v.is_nan()) {
            return None;
        }
        let c = |v: f32| v.clamp(-COORD_LIMIT, COORD_LIMIT);
        let x0 = c(b[0]).floor() as i32;
        let y0 = c(b[1]).floor() as i32;
        let x1 = c(b[2]).ceil() as i32;
        let y1 = c(b[3]).ceil() as i32;
        (x1 > x0 && y1 > y0).then_some(IRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    }

    pub fn intersect(&self, o: &IRect) -> Option<IRect> {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        (x1 > x0 && y1 > y0).then_some(IRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    }

    /// Grows every side by `r` pixels (rounded up).
    pub fn grow(&self, r: f32) -> IRect {
        let r = r.clamp(0.0, COORD_LIMIT).ceil() as i32;
        let lim = COORD_LIMIT as i32;
        let x0 = (self.x - r).max(-lim);
        let y0 = (self.y - r).max(-lim);
        let x1 = (self.x + self.w + r).min(lim);
        let y1 = (self.y + self.h + r).min(lim);
        IRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

/// A pixmap placed at `(x, y)` in canvas pixels, with the clip in effect
/// for drawing into it.
pub(crate) struct Target {
    pub pixmap: Pixmap,
    pub x: i32,
    pub y: i32,
    /// Same size as `pixmap`.
    pub mask: Option<Mask>,
}

impl Target {
    pub fn new(area: IRect) -> Option<Target> {
        Some(Target {
            pixmap: Pixmap::new(area.w as u32, area.h as u32)?,
            x: area.x,
            y: area.y,
            mask: None,
        })
    }

    pub fn rect(&self) -> IRect {
        IRect {
            x: self.x,
            y: self.y,
            w: self.pixmap.width() as i32,
            h: self.pixmap.height() as i32,
        }
    }

    /// Canvas-space transform `m` as a transform into this pixmap.
    pub fn local(&self, m: Transform) -> Transform {
        m.post_translate(-(self.x as f32), -(self.y as f32))
    }
}

pub(crate) fn color(c: Rgba, opacity: f32) -> Color {
    let mut col = Color::from_rgba8(c[0], c[1], c[2], c[3]);
    col.apply_opacity(opacity);
    col
}

/// The shader of `fill` for a `w` x `h` box: gradient coordinates are
/// fractions of the box. A degenerate gradient paints its last stop.
pub(crate) fn shader(fill: &SFill, w: f32, h: f32) -> Option<Shader<'static>> {
    let stops = |stops: &[fastframes_doc::SStop]| -> Vec<GradientStop> {
        stops
            .iter()
            .map(|s| GradientStop::new(s.offset, color(s.color, 1.0)))
            .collect()
    };
    let last =
        |s: &[fastframes_doc::SStop]| s.last().map(|s| Shader::SolidColor(color(s.color, 1.0)));
    let unit = Transform::from_scale(w, h);
    match fill {
        SFill::Solid(c) => Some(Shader::SolidColor(color(*c, 1.0))),
        SFill::Linear { from, to, stops: s } => LinearGradient::new(
            Point::from_xy(from[0], from[1]),
            Point::from_xy(to[0], to[1]),
            stops(s),
            SpreadMode::Pad,
            unit,
        )
        .or_else(|| last(s)),
        SFill::Radial {
            center,
            radius,
            stops: s,
        } => {
            let c = Point::from_xy(center[0], center[1]);
            RadialGradient::new(c, 0.0, c, *radius, stops(s), SpreadMode::Pad, unit)
                .or_else(|| last(s))
        }
    }
}

/// A shape node ready to draw: its outline in box-relative pixels and paint.
pub(crate) struct Shape {
    pub path: Path,
    pub fill: Option<SFill>,
    pub stroke: Option<SStroke>,
    /// What the stroke draws along, after trim and dash, with its style;
    /// `None` when the stroke draws nothing.
    stroke_path: Option<(Path, Stroke)>,
    pub shadow: Option<SShadow>,
    pub w: f32,
    pub h: f32,
}

impl Shape {
    fn of(node: &SNode, s: &NodeState) -> Option<Shape> {
        let path = match &node.kind {
            SKind::Rect { .. } => rect_path(0.0, 0.0, s.w, s.h, s.radius),
            // A stack draws a rounded rectangle behind its children when it
            // has anything to paint there.
            SKind::Stack(_)
                if s.fill.is_some()
                    || s.stroke.is_some()
                    || s.shadow.is_some()
                    || s.backdrop.is_some() =>
            {
                rect_path(0.0, 0.0, s.w, s.h, s.radius)
            }
            SKind::Ellipse { .. } => ellipse_path(0.0, 0.0, s.w, s.h),
            SKind::Path { d, .. } => svg_path(d),
            _ => return None,
        }?;
        let stroke = s
            .stroke
            .clone()
            .filter(|st| st.width > 0.0 && st.color[3] > 0);
        let stroke_path = stroke.as_ref().and_then(|st| {
            // A `path` node's outline never changes: measure it once.
            let cache = match &node.kind {
                SKind::Path { d, .. } => Some((&st.measured, d.as_str())),
                _ => None,
            };
            match styled_stroke(&path, st, cache) {
                (Some(p), style) => Some((p, style)),
                (None, _) => None,
            }
        });
        // A stroke trimmed or dashed away draws nothing.
        let stroke = stroke.filter(|_| stroke_path.is_some());
        Some(Shape {
            path,
            fill: s.fill.clone(),
            stroke,
            stroke_path,
            shadow: s.shadow.filter(|sh| sh.color[3] > 0),
            w: s.w,
            h: s.h,
        })
    }

    fn draw_ops(&self) -> usize {
        self.fill.is_some() as usize
            + self.stroke.is_some() as usize
            + self.shadow.is_some() as usize
    }

    /// The outline bounds in box space, grown to cover a mitered stroke.
    fn local_bounds(&self) -> [f32; 4] {
        let b = self.path.bounds();
        let e = self.stroke.as_ref().map_or(0.0, |st| st.width * 2.0);
        [b.left() - e, b.top() - e, b.right() + e, b.bottom() + e]
    }

    fn shadow_sigma(sh: &SShadow, m: &Transform) -> f32 {
        let det = (m.sx * m.sy - m.kx * m.ky).abs();
        sh.blur / 2.0 * det.sqrt()
    }

    /// Canvas-space bounds of everything the shape draws under `m`.
    fn bounds(&self, m: &Transform) -> [f32; 4] {
        let l = self.local_bounds();
        let mut b = grow(rect_bounds(m, l[0], l[1], l[2] - l[0], l[3] - l[1]), 1.0);
        if let Some(sh) = &self.shadow {
            let o = rect_bounds(m, l[0] + sh.dx, l[1] + sh.dy, l[2] - l[0], l[3] - l[1]);
            b = union(b, grow(o, spread(Self::shadow_sigma(sh, m)) + 1.0));
        }
        b
    }

    /// Fill then stroke into `pixmap` with transform `ts`.
    fn paint(&self, pixmap: &mut Pixmap, ts: Transform, opacity: f32, mask: Option<&Mask>) {
        if let Some(fill) = &self.fill {
            if let Some(mut sh) = shader(fill, self.w, self.h) {
                sh.apply_opacity(opacity);
                let paint = Paint {
                    shader: sh,
                    anti_alias: true,
                    ..Paint::default()
                };
                pixmap.fill_path(&self.path, &paint, FillRule::Winding, ts, mask);
            }
        }
        if let (Some(st), Some((path, stroke))) = (&self.stroke, &self.stroke_path) {
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            paint.set_color(color(st.color, opacity));
            pixmap.stroke_path(path, &paint, stroke, ts, mask);
        }
    }

    fn draw(&self, target: &mut Target, m: Transform, opacity: f32, cache: &RefCell<FrameCache>) {
        if let Some(sh) = &self.shadow {
            // The shadow is a leaf of its own, blitted under the shape.
            let l = self.local_bounds();
            let offset = Transform::from_translate(sh.dx, sh.dy);
            let silhouette = |mf: &Transform| {
                grow(
                    rect_bounds(&mf.pre_concat(offset), l[0], l[1], l[2] - l[0], l[3] - l[1]),
                    1.0,
                )
            };
            draw_leaf(
                cache,
                target,
                m,
                opacity,
                |mf| Some(grow(silhouette(mf), spread(Self::shadow_sigma(sh, mf)))),
                |h| self.shadow_key(h, sh),
                |leaf, mf| {
                    let spec = ShadowSpec {
                        bounds: silhouette(&mf),
                        sigma: Self::shadow_sigma(sh, &mf),
                        color: sh.color,
                        opacity: 1.0,
                        mask: None,
                    };
                    draw_shadow(leaf, &spec, |pm, to_buf| {
                        self.paint(pm, to_buf.pre_concat(mf).pre_concat(offset), 1.0, None);
                    });
                },
            );
        }
        let ts = target.local(m);
        self.paint(&mut target.pixmap, ts, opacity, target.mask.as_ref());
    }

    /// Everything besides the transform that affects the shadow's pixels.
    fn shadow_key(&self, h: &mut Fnv, sh: &SShadow) {
        h.str("shadow");
        h.debug(&self.path.verbs());
        for p in self.path.points() {
            h.f32(p.x);
            h.f32(p.y);
        }
        h.debug(&self.fill);
        h.debug(&self.stroke);
        h.debug(sh);
        h.f32(self.w);
        h.f32(self.h);
    }
}

fn grow(b: [f32; 4], r: f32) -> [f32; 4] {
    [b[0] - r, b[1] - r, b[2] + r, b[3] + r]
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

fn path_bounds(p: &Path, m: &Transform) -> [f32; 4] {
    let b = p.bounds();
    grow(
        rect_bounds(m, b.left(), b.top(), b.width(), b.height()),
        1.0,
    )
}

/// Draws the scene's nodes at one time.
pub(crate) struct Painter<'a> {
    pub t: Ticks,
    pub assets: &'a dyn Assets,
    pub text: &'a TextEngine,
    pub cache: &'a RefCell<FrameCache>,
    /// The whole canvas. Effect layers never reach further past it than
    /// [`MAX_EFFECT_SPREAD`], however deeply they nest.
    pub canvas: IRect,
}

/// A node evaluated and placed, ready to draw.
pub(crate) struct Placed<'n> {
    pub node: &'n SNode,
    pub s: NodeState,
    pub m: Transform,
    clip: Option<Path>,
    shape: Option<Shape>,
    text: Option<TextFrame>,
    /// Where a stack puts its children at this frame.
    arranged: Option<Arranged>,
}

impl Painter<'_> {
    /// Places `node` inside a parent with transform `parent` and size
    /// `psize`; a stack child gets its box from the stack through `over`.
    fn place<'n>(
        &self,
        node: &'n SNode,
        parent: &Transform,
        psize: [f32; 2],
        over: Option<&ChildBox>,
    ) -> Option<Placed<'n>> {
        if !is_active(node, self.t) {
            return None;
        }
        if matches!(node.kind, SKind::Audio(_) | SKind::External { .. }) {
            return None;
        }
        let mut arranged = None;
        let (s, text) = match node.kind {
            SKind::Text(_) | SKind::Captions(_) => {
                let (s, frame) = text_state(self.text, node, self.t, psize, over);
                // No active cue or nothing laid out: nothing to draw.
                (s, Some(frame?))
            }
            SKind::Stack(_) => {
                let a = arrange(node, self.t, self.text, fixed_size(node, self.t, over));
                let s = node_state(node, self.t, psize, over, Some(a.size));
                arranged = Some(a);
                (s, None)
            }
            _ => (node_state(node, self.t, psize, over, None), None),
        };
        if s.is_degenerate() {
            return None;
        }
        let m = parent.pre_concat(local_transform(&s));
        if !is_finite(&m) {
            return None;
        }
        let clip = match &s.clip {
            Some(c) => Some(clip_path(c)?),
            None => None,
        };
        let shape = Shape::of(node, &s);
        let is_shape = matches!(
            node.kind,
            SKind::Rect { .. } | SKind::Ellipse { .. } | SKind::Path { .. }
        );
        if is_shape && shape.is_none() {
            return None;
        }
        Some(Placed {
            node,
            s,
            m,
            clip,
            shape,
            text,
            arranged,
        })
    }

    /// The children of stack `p` with the boxes it gives them, skipping
    /// those that are not active.
    fn stack_children<'p, 'n>(
        p: &'p Placed<'n>,
    ) -> impl Iterator<Item = (&'n SNode, &'p ChildBox)> + 'p
    where
        'n: 'p,
    {
        let kids: &'n [SNode] = match &p.node.kind {
            SKind::Stack(st) => &st.children,
            _ => &[],
        };
        let boxes: &'p [Option<ChildBox>] = p.arranged.as_ref().map_or(&[], |a| &a.children);
        kids.iter()
            .zip(boxes)
            .filter_map(|(k, b)| b.as_ref().map(|b| (k, b)))
    }

    /// Canvas-space bounds of everything `p` draws, or `None` when it draws
    /// nothing.
    fn bounds(&self, p: &Placed<'_>) -> Option<[f32; 4]> {
        let b = match &p.node.kind {
            SKind::Group { children, .. } => {
                let mut acc: Option<[f32; 4]> = None;
                for child in children {
                    if let Some(cp) = self.place(child, &p.m, [p.s.w, p.s.h], None) {
                        if let Some(cb) = self.bounds(&cp) {
                            acc = Some(acc.map_or(cb, |a| union(a, cb)));
                        }
                    }
                }
                acc?
            }
            SKind::Stack(_) => {
                let mut acc: Option<[f32; 4]> = p.shape.as_ref().map(|sh| sh.bounds(&p.m));
                for (child, over) in Self::stack_children(p) {
                    if let Some(cp) = self.place(child, &p.m, [p.s.w, p.s.h], Some(over)) {
                        if let Some(cb) = self.bounds(&cp) {
                            acc = Some(acc.map_or(cb, |a| union(a, cb)));
                        }
                    }
                }
                acc?
            }
            SKind::Repeat(r) => {
                let mut acc: Option<[f32; 4]> = None;
                for copy in self.copies(p, r) {
                    if let Some(cb) = copy.bounds(&r.children, [p.s.w, p.s.h]) {
                        acc = Some(acc.map_or(cb, |a| union(a, cb)));
                    }
                }
                acc?
            }
            _ => match (&p.shape, &p.text) {
                (Some(shape), _) => shape.bounds(&p.m),
                (None, Some(text)) => text.bounds(&p.m)?,
                // Images and video: their box.
                (None, None) => grow(rect_bounds(&p.m, 0.0, 0.0, p.s.w, p.s.h), 1.0),
            },
        };
        // Effects reach past what the node draws; its clip still cuts them.
        let b = if p.s.effects.is_empty() {
            b
        } else {
            grow(b, effects_spread(&p.s.effects, &p.m))
        };
        Some(match &p.clip {
            Some(c) => intersect(b, path_bounds(c, &p.m)),
            None => b,
        })
    }

    /// Places `node` and decides whether it is drawn at all: it must be
    /// active, not degenerate, and have pixels inside `rect`. Drawing and
    /// the list of needed video frames both go through here.
    fn plan<'n>(
        &self,
        node: &'n SNode,
        parent: &Transform,
        psize: [f32; 2],
        rect: &IRect,
        over: Option<&ChildBox>,
    ) -> Option<Plan<'n>> {
        let p = self.place(node, parent, psize, over)?;
        let bounds = self.bounds(&p).and_then(IRect::round_out)?;
        let area = bounds.intersect(rect)?;
        let is_group = matches!(
            p.node.kind,
            SKind::Group { .. } | SKind::Repeat(_) | SKind::Stack(_)
        );
        let ops = p.shape.as_ref().map_or(1, Shape::draw_ops);
        let effects = !p.s.effects.is_empty();
        let layered = (p.s.opacity < 1.0 && (is_group || ops > 1))
            || effects
            || p.node.common.blend != Blend::Normal
            || p.node.common.mask.is_some();
        // A layer with effects also holds what lies within their reach
        // outside `rect`, so a blur near an edge sees past it. Every layer
        // stays within the canvas grown by MAX_EFFECT_SPREAD (not the
        // parent's grown layer), so nesting does not grow layers.
        let layer = if effects {
            let reach = rect.grow(effects_spread(&p.s.effects, &p.m));
            bounds
                .intersect(&reach)
                .and_then(|r| r.intersect(&self.canvas.grow(MAX_EFFECT_SPREAD)))
                .unwrap_or(area)
        } else {
            area
        };
        Some(Plan {
            p,
            area,
            layer,
            layered,
        })
    }

    /// Draws `node` (and its children) into `target`; `rect` is the part of
    /// the canvas that can still receive pixels.
    pub fn draw(
        &self,
        node: &SNode,
        parent: &Transform,
        psize: [f32; 2],
        rect: &IRect,
        target: &mut Target,
    ) -> Result<(), RenderError> {
        self.draw_in(node, parent, psize, rect, target, None)
    }

    /// [`Painter::draw`] for a node that may sit in a stack, which gives it
    /// its box through `over`.
    fn draw_in(
        &self,
        node: &SNode,
        parent: &Transform,
        psize: [f32; 2],
        rect: &IRect,
        target: &mut Target,
        over: Option<&ChildBox>,
    ) -> Result<(), RenderError> {
        match self.plan(node, parent, psize, rect, over) {
            Some(plan) => self.draw_plan(plan, target, 1.0),
            None => Ok(()),
        }
    }

    /// Draws a planned node into `target`, its opacity scaled by `fade`;
    /// a `fade` below 1 is only for plans that [`Plan::fades`] allows.
    fn draw_plan(&self, plan: Plan<'_>, target: &mut Target, fade: f32) -> Result<(), RenderError> {
        debug_assert!(fade >= 1.0 || plan.fades());
        let Plan {
            p,
            area,
            layer,
            layered,
        } = plan;
        let opacity = p.s.opacity * fade;
        // The clip in effect for this node: the target's, narrowed by its own.
        let mut mask = match &p.clip {
            Some(c) => {
                let ts = target.local(p.m);
                let mut mask = match &target.mask {
                    Some(m) => m.clone(),
                    None => match Mask::new(target.pixmap.width(), target.pixmap.height()) {
                        Some(mut m) => {
                            m.data_mut().fill(255);
                            m
                        }
                        None => return Ok(()),
                    },
                };
                mask.intersect_path(c, FillRule::Winding, true, ts);
                Some(mask)
            }
            None => None,
        };
        // The backdrop goes into the target first, under the node.
        if let (Some(b), Some(shape)) = (&p.s.backdrop, &p.shape) {
            if mask.is_some() {
                let saved = std::mem::replace(&mut target.mask, mask.take());
                draw_backdrop(target, &shape.path, p.m, b, p.s.opacity, &self.canvas);
                mask = std::mem::replace(&mut target.mask, saved);
            } else {
                draw_backdrop(target, &shape.path, p.m, b, p.s.opacity, &self.canvas);
            }
        }
        if layered {
            // The layer is drawn on its own; the target's clip is only
            // needed for the final composite.
            let parent = target.mask.take();
            let r = draw_layered(self, &p, &layer, mask.as_ref().or(parent.as_ref()), target);
            target.mask = parent;
            r
        } else if mask.is_some() {
            let saved = std::mem::replace(&mut target.mask, mask);
            let r = self.draw_content(&p, &area, target, opacity);
            target.mask = saved;
            r
        } else {
            self.draw_content(&p, &area, target, opacity)
        }
    }

    /// Draws the node's own content with `opacity` (1 for groups, which only
    /// get here with full opacity or inside a layer). Children are culled
    /// against `area`, the part of the node that can show.
    pub(crate) fn draw_content(
        &self,
        p: &Placed<'_>,
        area: &IRect,
        target: &mut Target,
        opacity: f32,
    ) -> Result<(), RenderError> {
        match &p.node.kind {
            SKind::Group { children, .. } => {
                for child in children {
                    self.draw(child, &p.m, [p.s.w, p.s.h], area, target)?;
                }
            }
            SKind::Repeat(r) => {
                for copy in self.copies(p, r) {
                    copy.draw(&r.children, [p.s.w, p.s.h], area, target)?;
                }
            }
            SKind::Stack(_) => {
                // The background goes under the children, at full opacity
                // like a group's content.
                if let Some(shape) = &p.shape {
                    shape.draw(target, p.m, opacity, self.cache);
                }
                for (child, over) in Self::stack_children(p) {
                    self.draw_in(child, &p.m, [p.s.w, p.s.h], area, target, Some(over))?;
                }
            }
            SKind::Rect { .. } | SKind::Ellipse { .. } | SKind::Path { .. } => {
                if let Some(shape) = &p.shape {
                    shape.draw(target, p.m, opacity, self.cache);
                }
            }
            SKind::Text(_) | SKind::Captions(_) => {
                if let Some(text) = &p.text {
                    text.draw(self.text, p.node, self.cache, target, p.m, opacity)?;
                }
            }
            SKind::Image { .. } | SKind::Video(_) => {
                draw_media(
                    p.node,
                    &p.s,
                    self.t,
                    p.m,
                    opacity,
                    target,
                    self.assets,
                    self.cache,
                )?;
            }
            SKind::Html(_) => {
                draw_html(p.node, &p.s, self.t, p.m, opacity, target, self.assets)?;
            }
            SKind::Audio(_) | SKind::External { .. } => {}
        }
        Ok(())
    }

    /// Appends the pictures `node` needs to `out` without drawing: the
    /// same traversal as [`Painter::draw`], through the same planning, with
    /// the same culling.
    pub fn needs(
        &self,
        node: &SNode,
        parent: &Transform,
        psize: [f32; 2],
        rect: &IRect,
        out: &mut Vec<Need>,
    ) {
        self.needs_in(node, parent, psize, rect, out, None);
    }

    fn needs_in(
        &self,
        node: &SNode,
        parent: &Transform,
        psize: [f32; 2],
        rect: &IRect,
        out: &mut Vec<Need>,
        over: Option<&ChildBox>,
    ) {
        let Some(Plan {
            p,
            area,
            layer,
            layered,
        }) = self.plan(node, parent, psize, rect, over)
        else {
            return;
        };
        // Children are culled as `draw` culls them: against the layer when
        // there is one.
        let area = if layered { layer } else { area };
        match &p.node.kind {
            SKind::Group { children, .. } => {
                for child in children {
                    self.needs(child, &p.m, [p.s.w, p.s.h], &area, out);
                }
            }
            SKind::Repeat(r) => {
                for copy in self.copies(&p, r) {
                    for child in &r.children {
                        copy.painter
                            .needs(child, &copy.m, [p.s.w, p.s.h], &area, out);
                    }
                }
            }
            SKind::Stack(_) => {
                for (child, over) in Self::stack_children(&p) {
                    self.needs_in(child, &p.m, [p.s.w, p.s.h], &area, out, Some(over));
                }
            }
            SKind::Video(_) => {
                out.extend(video_request(p.node, self.t).map(|(s, t)| Need::Video(s, t)))
            }
            SKind::Html(_) => {
                out.extend(html_request(p.node, self.t).map(|(s, t)| Need::Html(s, t)))
            }
            _ => {}
        }
        // Mask nodes are drawn over the layer, as `draw_layered` does.
        if let Some(mask) = &p.node.common.mask {
            for node in &mask.nodes {
                self.needs(node, &p.m, [p.s.w, p.s.h], &layer, out);
            }
        }
    }
}

impl<'a> Painter<'a> {
    /// The same painter at another scene time.
    fn at(&self, t: Ticks) -> Painter<'a> {
        Painter {
            t,
            assets: self.assets,
            text: self.text,
            cache: self.cache,
            canvas: self.canvas,
        }
    }

    /// The copies of repeat `p` that can show: those with some opacity and a
    /// finite transform, in paint order.
    fn copies(&self, p: &Placed<'_>, r: &SRepeat) -> Vec<RepeatCopy<'a>> {
        let origin = [p.s.origin[0] * p.s.w, p.s.origin[1] * p.s.h];
        (0..r.count)
            .filter_map(|i| {
                let (ct, opacity) = copy_transform(r, p.s.offset, origin, i);
                let m = p.m.pre_concat(ct);
                (copy_shows(opacity) && is_finite(&m)).then(|| RepeatCopy {
                    painter: self.at(copy_time(self.t, r.delay, i)),
                    m,
                    opacity,
                })
            })
            .collect()
    }
}

/// What the layers of translucent repeat copies cost on this thread.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CopyLayers {
    pub layers: usize,
    pub max_pixels: usize,
    pub total_pixels: usize,
}

#[cfg(test)]
thread_local! {
    pub(crate) static COPY_LAYERS: std::cell::Cell<CopyLayers> =
        const { std::cell::Cell::new(CopyLayers { layers: 0, max_pixels: 0, total_pixels: 0 }) };
}

/// One copy of a repeat's children: its own clock, transform and opacity.
struct RepeatCopy<'a> {
    painter: Painter<'a>,
    m: Transform,
    opacity: f32,
}

impl RepeatCopy<'_> {
    /// Canvas-space bounds of everything the copy draws.
    fn bounds(&self, children: &[SNode], size: [f32; 2]) -> Option<[f32; 4]> {
        let mut acc: Option<[f32; 4]> = None;
        for child in children {
            if let Some(cp) = self.painter.place(child, &self.m, size, None) {
                if let Some(cb) = self.painter.bounds(&cp) {
                    acc = Some(acc.map_or(cb, |a| union(a, cb)));
                }
            }
        }
        acc
    }

    /// Draws the children of the copy. A translucent copy is drawn through
    /// a layer of its own, just big enough for it, so overlapping children
    /// do not show through each other; a lone child that cannot overlap
    /// itself is drawn straight into `target` with the copy's opacity.
    fn draw(
        &self,
        children: &[SNode],
        size: [f32; 2],
        area: &IRect,
        target: &mut Target,
    ) -> Result<(), RenderError> {
        if self.opacity >= 1.0 {
            for child in children {
                self.painter.draw(child, &self.m, size, area, target)?;
            }
            return Ok(());
        }
        if let [child] = children {
            let Some(plan) = self.painter.plan(child, &self.m, size, area, None) else {
                return Ok(());
            };
            if plan.fades() {
                return self.painter.draw_plan(plan, target, self.opacity);
            }
        }
        let Some(area) = self
            .bounds(children, size)
            .and_then(IRect::round_out)
            .and_then(|b| b.intersect(area))
        else {
            return Ok(());
        };
        let area = &area;
        let Some(mut layer) = Target::new(*area) else {
            return Err(RenderError::Canvas {
                width: area.w as u32,
                height: area.h as u32,
            });
        };
        #[cfg(test)]
        COPY_LAYERS.with(|c| {
            let mut s = c.get();
            let pixels = (area.w * area.h) as usize;
            s.layers += 1;
            s.max_pixels = s.max_pixels.max(pixels);
            s.total_pixels += pixels;
            c.set(s);
        });
        for child in children {
            self.painter.draw(child, &self.m, size, area, &mut layer)?;
        }
        let paint = PixmapPaint {
            opacity: self.opacity,
            quality: tiny_skia::FilterQuality::Nearest,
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
}

/// A placed node that is drawn: its pixel area inside the target and whether
/// it needs an offscreen layer.
struct Plan<'n> {
    p: Placed<'n>,
    area: IRect,
    /// Where an offscreen layer goes: `area`, or more when effects need to
    /// see past `rect`.
    layer: IRect,
    layered: bool,
}

impl Plan<'_> {
    /// Whether the node can be drawn with its opacity scaled and look as if
    /// it were faded through a layer: it paints once, with no layer or
    /// backdrop of its own, so it never covers itself.
    fn fades(&self) -> bool {
        let single = match &self.p.node.kind {
            SKind::Rect { .. } | SKind::Ellipse { .. } | SKind::Path { .. } => {
                self.p.shape.as_ref().is_some_and(|s| s.draw_ops() <= 1)
            }
            SKind::Image { .. } | SKind::Video(_) => true,
            _ => false,
        };
        single && !self.layered && self.p.s.backdrop.is_none()
    }
}

/// The first `external` node active at `t`, depth first in paint order.
pub(crate) fn find_external(nodes: &[SNode], t: Ticks) -> Option<RenderError> {
    for node in nodes {
        if !is_active(node, t) {
            continue;
        }
        match &node.kind {
            SKind::External { provider, .. } => {
                return Some(RenderError::Unsupported {
                    id: node.id.clone(),
                    what: format!("external node with provider \"{provider}\""),
                })
            }
            SKind::Group { children, .. }
            | SKind::Stack(fastframes_doc::SStack { children, .. }) => {
                if let Some(e) = find_external(children, t) {
                    return Some(e);
                }
            }
            SKind::Repeat(r) => {
                for i in 0..r.count {
                    if let Some(e) = find_external(&r.children, copy_time(t, r.delay, i)) {
                        return Some(e);
                    }
                }
            }
            _ => {}
        }
        if let Some(m) = &node.common.mask {
            if let Some(e) = find_external(&m.nodes, t) {
                return Some(e);
            }
        }
    }
    None
}
