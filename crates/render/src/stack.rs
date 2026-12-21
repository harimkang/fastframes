//! Auto layout: measuring and arranging the children of `stack` nodes.
//!
//! A stack is laid out afresh at every frame from the values its children
//! have then, in one measure pass and one arrange pass:
//!
//! 1. every active child's natural size: its `box.w` / `box.h` where given,
//!    else its content size (text as laid out without a width limit, a
//!    nested stack's own content size);
//! 2. the stack's inner size: its box minus padding where given, else the
//!    sum of the children's main sizes and gaps (main axis) and the largest
//!    natural cross size (cross axis);
//! 3. with `align: "stretch"`, children without a cross size of their own
//!    take the inner cross size (or their line's, when wrapping); text is
//!    laid out again at a stretched width and a nested stack is arranged
//!    again, which may change their main size;
//! 4. the main size is summed once more from those sizes;
//! 5. lines and children are placed.
//!
//! Nothing is iterated: in a stack sized by its content the stretch size
//! comes from step 1, so a child never stretches against itself and the
//! layout cannot oscillate between frames.

use std::sync::PoisonError;

use fastframes_doc::{
    AnimValue, Prop, SKind, SNode, SStack, StackAlign, StackDirection, StackJustify, Ticks,
    EFFECT_LIMIT,
};

use crate::cache::Generations;
use crate::eval::{explicit_size, value_at, wiggle_span};
use crate::layout::is_active;
use crate::text_draw::text_block;
use crate::text_prep::TextEngine;

/// Slack when deciding whether a child still fits on a line, in pixels.
const FIT_EPS: f32 = 0.01;

/// Where a stack puts one child, in the stack's box space.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChildBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The width a text child is laid out in when the stack stretches it;
    /// `None` keeps the text's own width (`box.w`, or its widest line).
    pub text_width: Option<f32>,
}

/// A stack laid out at one time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Arranged {
    /// The stack's size: its box where given, else its content size.
    pub size: [f32; 2],
    /// One entry per child, `None` for a child that is not active (or an
    /// audio node, which takes no space).
    pub children: Vec<Option<ChildBox>>,
    /// How far, in pixels, the children of the most crowded line reach past
    /// a fixed inner main size; 0 when they fit or the main size comes from
    /// the content. Only without `wrap`.
    pub overflow: f32,
}

/// A child's natural size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Measured {
    /// 0 on an axis the child gives no size for.
    size: [f32; 2],
    /// The size comes from the child's own `box` on that axis.
    explicit: [bool; 2],
}

/// Natural sizes by node id and scene time: a cache shared by every frame.
/// A natural size is a pure function of the node and the time, so the
/// cache never changes a result; it keeps nested stacks from being measured
/// once per ancestor.
pub(crate) struct Naturals {
    sizes: Generations<NaturalKey, Option<Measured>>,
}

/// Node id, scene time, how sizes are taken and the main axis of the stack
/// measuring it (which way worst-case sizes grow).
type NaturalKey = (String, i64, Sizes, usize);

/// How a layout takes the sizes of what it lays out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Sizes {
    /// The values at that time, wiggles included: what is drawn.
    Exact,
    /// Without wiggles.
    Base,
    /// Every wiggle at its full amplitude in the direction that fits worse:
    /// children longer along their stack's main axis and narrower across
    /// it, gaps wider, and a stack's own box smaller. Only for checks.
    Worst,
    /// Every wiggle at its full amplitude in the direction that makes
    /// things larger, on both axes: the most a node can grow. Only for
    /// checks.
    Grow,
}

impl Naturals {
    /// A memo keeping up to `cap` sizes per generation.
    pub fn new(cap: usize) -> Self {
        Naturals {
            sizes: Generations::new(cap),
        }
    }

    pub fn clear(&mut self) {
        self.sizes.clear();
    }
}

fn number(v: AnimValue, fallback: f32) -> f32 {
    match v {
        AnimValue::Number(n) if n.is_finite() => n,
        _ => fallback,
    }
}

/// The natural size of `node` at scene time `t` on each axis, `None` on an
/// axis where it has none (no box size and no content to size by). `Err`
/// when the node takes no part in a layout at `t` (inactive, or audio).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn natural_size(
    node: &SNode,
    t: Ticks,
    engine: &TextEngine,
) -> Result<[Option<f32>; 2], ()> {
    let m = measure(node, t, engine, Sizes::Exact, 0).ok_or(())?;
    let content = matches!(
        node.kind,
        SKind::Text(_) | SKind::Captions(_) | SKind::Stack(_)
    );
    let axis = |a: usize| (m.explicit[a] || content).then_some(m.size[a]);
    Ok([axis(0), axis(1)])
}

/// The natural size of `node`, a child of a stack whose main axis is
/// `main`, at `t`.
fn measure(
    node: &SNode,
    t: Ticks,
    engine: &TextEngine,
    how: Sizes,
    main: usize,
) -> Option<Measured> {
    if !is_active(node, t) || matches!(node.kind, SKind::Audio(_)) {
        return None;
    }
    let key = (
        node.id.clone(),
        t.0,
        how,
        if how == Sizes::Worst { main } else { 0 },
    );
    let lock = || {
        engine
            .naturals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    if let Some(m) = lock().sizes.get(&key) {
        return m;
    }
    let mut grow = [false; 2];
    grow[main] = true;
    let explicit = box_size(node, t, how, grow);
    let size = match &node.kind {
        SKind::Text(_) | SKind::Captions(_) => {
            let laid = text_block(
                engine,
                node,
                t,
                explicit[0],
                explicit[1],
                text_size(node, t, how),
            )
            .map_or([0.0, 0.0], |b| [b.layout.width, b.layout.height]);
            [
                explicit[0].unwrap_or(laid[0]),
                explicit[1].unwrap_or(laid[1]),
            ]
        }
        SKind::Stack(_) => match explicit {
            [Some(w), Some(h)] => [w, h],
            _ => arrange_with(node, t, engine, explicit, how).size,
        },
        _ => [explicit[0].unwrap_or(0.0), explicit[1].unwrap_or(0.0)],
    };
    let m = Some(Measured {
        size: [size[0].max(0.0), size[1].max(0.0)],
        explicit: [explicit[0].is_some(), explicit[1].is_some()],
    });
    lock().sizes.insert(key, m);
    m
}

/// Lays out the children of `stack` at scene time `t`. `fixed` is the
/// stack's own size on each axis where something gives it one (its box, or
/// the stack it sits in); elsewhere it takes its content size.
pub(crate) fn arrange(
    stack: &SNode,
    t: Ticks,
    engine: &TextEngine,
    fixed: [Option<f32>; 2],
) -> Arranged {
    arrange_with(stack, t, engine, fixed, Sizes::Exact)
}

/// [`arrange`], taking sizes as `how` says.
pub(crate) fn arrange_with(
    stack: &SNode,
    t: Ticks,
    engine: &TextEngine,
    fixed: [Option<f32>; 2],
    how: Sizes,
) -> Arranged {
    let SKind::Stack(st) = &stack.kind else {
        return Arranged {
            size: [fixed[0].unwrap_or(0.0), fixed[1].unwrap_or(0.0)],
            children: Vec::new(),
            overflow: 0.0,
        };
    };
    let local = Ticks(t.0 - stack.start.0);
    let anims = &stack.common.anims;
    let gap = match how {
        Sizes::Exact => number(
            value_at(anims, Prop::Gap, local, AnimValue::Number(st.gap)),
            st.gap,
        ),
        Sizes::Base => wiggle_span(anims, Prop::Gap, local, st.gap).0,
        Sizes::Worst | Sizes::Grow => {
            let (base, reach) = wiggle_span(anims, Prop::Gap, local, st.gap);
            base + reach
        }
    };
    let (lo, hi) = Prop::Gap.value_range().unwrap_or((0.0, EFFECT_LIMIT));
    let gap = gap.clamp(lo, hi);
    let fixed = fixed.map(|v| v.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 }));
    Layout::new(st, gap, fixed, how).run(t, engine)
}

/// Whether a size wiggle (`box.w`, `box.h`, `size` or `gap`) of `node`, or
/// of what it lays out as a stack, can change its natural size.
pub(crate) fn has_size_wiggle(node: &SNode) -> bool {
    let own = node.common.anims.iter().any(|a| {
        a.wiggle.is_some() && matches!(a.prop, Prop::BoxW | Prop::BoxH | Prop::Size | Prop::Gap)
    });
    own || match &node.kind {
        SKind::Stack(st) => st.children.iter().any(has_size_wiggle),
        _ => false,
    }
}

/// How much larger, on each axis, the wiggles of `node` (a child of a
/// stack whose main axis is `main`) and of what it lays out can make its
/// natural size at `t` than it is without them: its size with every
/// wiggle at its growing peak minus its base size, `[0, 0]` without size
/// wiggles.
pub(crate) fn wiggle_growth(node: &SNode, t: Ticks, engine: &TextEngine, main: usize) -> [f32; 2] {
    if !has_size_wiggle(node) {
        return [0.0; 2];
    }
    let Some(base) = measure(node, t, engine, Sizes::Base, main) else {
        return [0.0; 2];
    };
    let grown = measure(node, t, engine, Sizes::Grow, main);
    let grow = |a: usize| {
        let g = grown.map_or(0.0, |m| m.size[a] - base.size[a]).max(0.0);
        if g.is_finite() {
            g
        } else {
            f32::MAX
        }
    };
    [grow(0), grow(1)]
}

/// The font size text is laid out at to take its size as `how` says: at
/// the peak of its `size` wiggles in the worst case, without them in the
/// base case; `None` for the size it has at `t` (also when nothing
/// wiggles it).
fn text_size(node: &SNode, t: Ticks, how: Sizes) -> Option<f32> {
    let props = match &node.kind {
        SKind::Text(x) => &x.props,
        SKind::Captions(x) => &x.props,
        _ => return None,
    };
    if how == Sizes::Exact {
        return None;
    }
    let local = Ticks(t.0 - node.start.0);
    let (base, reach) = wiggle_span(&node.common.anims, Prop::Size, local, props.size);
    if reach <= 0.0 {
        return None;
    }
    let n = if matches!(how, Sizes::Worst | Sizes::Grow) {
        base + reach
    } else {
        base
    };
    (n.is_finite() && n > 0.0).then_some(n)
}

/// The node's own box size at `t` on each axis it has one, taken as
/// `sizes` says; in the worst case grown by its wiggles on the axes in
/// `grow` and shrunk by them on the others.
pub(crate) fn box_size(node: &SNode, t: Ticks, sizes: Sizes, grow: [bool; 2]) -> [Option<f32>; 2] {
    let exact = explicit_size(node, t);
    if sizes == Sizes::Exact {
        return exact;
    }
    let local = Ticks(t.0 - node.start.0);
    let anims = &node.common.anims;
    let own = [
        (Prop::BoxW, node.common.boxx.w),
        (Prop::BoxH, node.common.boxx.h),
    ];
    let mut out = [None; 2];
    for a in 0..2 {
        if exact[a].is_none() {
            continue;
        }
        let (prop, v) = own[a];
        let (base, reach) = wiggle_span(anims, prop, local, v.unwrap_or(0.0));
        let n = match sizes {
            Sizes::Grow => base + reach,
            Sizes::Worst if grow[a] => base + reach,
            Sizes::Worst => base - reach,
            _ => base,
        };
        out[a] = Some(if n.is_finite() { n.max(0.0) } else { 0.0 });
    }
    out
}

/// The axes and spacing of one stack.
struct Layout<'a> {
    st: &'a SStack,
    gap: f32,
    fixed: [Option<f32>; 2],
    how: Sizes,
    /// Main axis: 0 (x) in a row, 1 (y) in a column.
    m: usize,
    c: usize,
    /// Padding before the first child on each axis, and in total.
    pad_start: [f32; 2],
    pad_sum: [f32; 2],
}

impl<'a> Layout<'a> {
    fn new(st: &'a SStack, gap: f32, fixed: [Option<f32>; 2], how: Sizes) -> Self {
        let [top, right, bottom, left] = st.padding;
        let (m, c) = match st.direction {
            StackDirection::Row => (0, 1),
            StackDirection::Column => (1, 0),
        };
        Layout {
            st,
            gap,
            fixed,
            how,
            m,
            c,
            pad_start: [left, top],
            pad_sum: [left + right, top + bottom],
        }
    }

    fn run(&self, t: Ticks, engine: &TextEngine) -> Arranged {
        let (m, c) = (self.m, self.c);
        let kids = &self.st.children;
        // 1. Natural sizes.
        let measured: Vec<Option<Measured>> = kids
            .iter()
            .map(|k| measure(k, t, engine, self.how, m))
            .collect();
        // 2. The inner size.
        let inner_main = self.fixed[m].map(|v| (v - self.pad_sum[m]).max(0.0));
        let natural_cross = measured
            .iter()
            .flatten()
            .fold(0.0f32, |acc, k| acc.max(k.size[c]));
        let inner_cross = self.fixed[c]
            .map(|v| (v - self.pad_sum[c]).max(0.0))
            .unwrap_or(natural_cross);
        // Lines, from the natural main sizes; wrapping needs a definite main
        // size.
        let active: Vec<usize> = (0..kids.len()).filter(|&i| measured[i].is_some()).collect();
        let lines: Vec<Vec<usize>> = match inner_main {
            Some(limit) if self.st.wrap => self.break_lines(&active, &measured, limit),
            _ => vec![active.clone()],
        };
        // 3. Stretch.
        let mut sizes: Vec<[f32; 2]> = measured
            .iter()
            .map(|k| k.map_or([0.0, 0.0], |k| k.size))
            .collect();
        let mut text_width: Vec<Option<f32>> = vec![None; kids.len()];
        if self.st.align == StackAlign::Stretch {
            for line in &lines {
                let target = if lines.len() > 1 {
                    line.iter().fold(0.0f32, |acc, &i| acc.max(sizes[i][c]))
                } else {
                    inner_cross
                };
                for &i in line {
                    let Some(k) = measured[i] else { continue };
                    if k.explicit[c] {
                        continue;
                    }
                    sizes[i][c] = target;
                    let node = &kids[i];
                    let mut grow = [false; 2];
                    grow[m] = true;
                    let explicit = box_size(node, t, self.how, grow);
                    match &node.kind {
                        SKind::Text(_) if c == 0 => {
                            text_width[i] = Some(target);
                            if explicit[1].is_none() {
                                sizes[i][1] = text_block(
                                    engine,
                                    node,
                                    t,
                                    Some(target),
                                    None,
                                    text_size(node, t, self.how),
                                )
                                .map_or(0.0, |b| b.layout.height);
                            }
                        }
                        SKind::Stack(_) if !k.explicit[m] => {
                            let mut own = explicit;
                            own[c] = Some(target);
                            sizes[i][m] = arrange_with(node, t, engine, own, self.how).size[m];
                        }
                        _ => {}
                    }
                }
            }
        }
        // 4. The content size from the sizes after stretching.
        let line_main = |line: &[usize]| {
            line.iter().map(|&i| sizes[i][m]).sum::<f32>()
                + self.gap * line.len().saturating_sub(1) as f32
        };
        let line_cross: Vec<f32> = lines
            .iter()
            .map(|line| line.iter().fold(0.0f32, |acc, &i| acc.max(sizes[i][c])))
            .collect();
        let content_main = self.pad_sum[m] + lines.iter().map(|l| line_main(l)).fold(0.0, f32::max);
        let content_cross = self.pad_sum[c]
            + line_cross.iter().sum::<f32>()
            + self.gap * lines.len().saturating_sub(1) as f32;
        let mut size = [0.0; 2];
        size[m] = self.fixed[m].unwrap_or(content_main);
        size[c] = self.fixed[c].unwrap_or(content_cross);
        // 5. Place.
        let mut children: Vec<Option<ChildBox>> = vec![None; kids.len()];
        let mut overflow = 0.0f32;
        let single_cross = (size[c] - self.pad_sum[c]).max(0.0);
        let mut line_start = self.pad_start[c];
        for (li, line) in lines.iter().enumerate() {
            let cross = if lines.len() > 1 {
                line_cross[li]
            } else {
                single_cross
            };
            let used = line_main(line);
            let free = inner_main.map_or(0.0, |im| im - used);
            if !self.st.wrap && free < -FIT_EPS {
                overflow = overflow.max(-free);
            }
            let n = line.len();
            let (lead, spacing) = match self.st.justify {
                StackJustify::Start => (0.0, self.gap),
                StackJustify::Center => (free / 2.0, self.gap),
                StackJustify::End => (free, self.gap),
                StackJustify::SpaceBetween if n > 1 && free > 0.0 => {
                    (0.0, self.gap + free / (n - 1) as f32)
                }
                StackJustify::SpaceBetween => (0.0, self.gap),
            };
            let mut cursor = self.pad_start[m] + lead;
            for &i in line {
                let node = &kids[i];
                let sz = sizes[i];
                let along = match self.st.align {
                    StackAlign::Center => (cross - sz[c]) / 2.0,
                    StackAlign::End => cross - sz[c],
                    StackAlign::Start | StackAlign::Stretch => 0.0,
                };
                let mut pos = [0.0; 2];
                pos[m] = cursor;
                pos[c] = line_start + along + cross_offset(node, t, c);
                cursor += sz[m] + spacing;
                children[i] = Some(ChildBox {
                    x: pos[0],
                    y: pos[1],
                    w: sz[0],
                    h: sz[1],
                    text_width: text_width[i],
                });
            }
            line_start += cross + self.gap;
        }
        Arranged {
            size,
            children,
            overflow,
        }
    }

    /// Splits the active children into lines no longer than `limit`; a child
    /// that does not fit after another starts a new line.
    fn break_lines(
        &self,
        active: &[usize],
        measured: &[Option<Measured>],
        limit: f32,
    ) -> Vec<Vec<usize>> {
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut line: Vec<usize> = Vec::new();
        let mut used = 0.0f32;
        for &i in active {
            let s = measured[i].map_or(0.0, |k| k.size[self.m]);
            if !line.is_empty() && used + self.gap + s > limit + FIT_EPS {
                lines.push(std::mem::take(&mut line));
                used = 0.0;
            }
            used = if line.is_empty() {
                s
            } else {
                used + self.gap + s
            };
            line.push(i);
        }
        if !line.is_empty() || lines.is_empty() {
            lines.push(line);
        }
        lines
    }
}

/// The child's own cross-axis box coordinate at `t` (`box.y` in a row,
/// `box.x` in a column), added after alignment.
fn cross_offset(node: &SNode, t: Ticks, c: usize) -> f32 {
    let local = Ticks(t.0 - node.start.0);
    let (prop, v) = if c == 1 {
        (Prop::BoxY, node.common.boxx.y)
    } else {
        (Prop::BoxX, node.common.boxx.x)
    };
    number(
        value_at(&node.common.anims, prop, local, AnimValue::Number(v)),
        v,
    )
}

/// The stack's own size on each axis where its box gives one, or the box
/// its parent stack gave it.
pub(crate) fn fixed_size(node: &SNode, t: Ticks, over: Option<&ChildBox>) -> [Option<f32>; 2] {
    match over {
        Some(b) => [Some(b.w), Some(b.h)],
        None => explicit_size(node, t),
    }
}

#[cfg(test)]
mod tests {
    use fastframes_doc::{build_scene, BindInputs, Loader, MediaKind, Scene, Ticks};

    use super::*;

    struct NoFiles;

    impl Loader for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("no file {path}"))
        }
        fn media_duration(&self, _: &str, _: MediaKind) -> Option<f64> {
            None
        }
    }

    fn scene(clips: &str) -> Scene {
        let doc: serde_json::Value = serde_json::from_str(&format!(
            r#"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 100, "height": 100, "fps": 10}},
                "tracks": [{{"id": "t", "clips": [{clips}]}}]}}"#
        ))
        .unwrap();
        build_scene(&doc, &BindInputs::default(), &NoFiles)
            .0
            .expect("scene builds")
    }

    #[test]
    fn layout_memo_stays_bounded_while_widths_animate() {
        // Two texts stretched by a column whose width changes every frame
        // for 1,800 frames: every frame lays them out at a new width.
        let kids: Vec<String> = (0..2)
            .map(|i| {
                format!(
                    r##"{{"type": "text", "id": "t{i}", "dur": 60, "text": "줄 {i} wraps here", "font": "bold", "size": 20}}"##
                )
            })
            .collect();
        let raw: serde_json::Value = serde_json::from_str(&format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 400, "height": 400, "fps": 30}},
                "assets": {{"fonts": {{"bold": {{"src": "bold.otf"}}}}}},
                "tracks": [{{"id": "t", "clips": [
                    {{"type": "stack", "id": "s", "dur": 60, "align": "stretch", "box": {{"w": 300}},
                      "animate": [{{"prop": "box.w", "from": 300, "to": 60, "dur": 60}}],
                      "children": [{}]}}]}}]}}"##,
            kids.join(", ")
        ))
        .unwrap();
        let scene = build_scene(&raw, &BindInputs::default(), &NoFiles)
            .0
            .expect("scene builds");
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/short-9x16/fonts/Pretendard-Bold.otf");
        let fonts = vec![(
            "bold".to_string(),
            std::sync::Arc::new(std::fs::read(path).unwrap()),
        )];
        let engine = crate::text_prep::prepare(&scene, &fonts, &mut Vec::new(), &mut Vec::new());
        let (_, cap) = engine.relayouts_kept();
        for f in 0..1800 {
            let t = crate::layout::frame_time(scene.canvas.fps, f);
            crate::layout::layout(&scene, &engine, t);
            let (kept, _) = engine.relayouts_kept();
            assert!(kept <= 2 * cap, "frame {f}: {kept} layouts kept, cap {cap}");
        }
        // The widths changed, so text was laid out again.
        assert!(engine.fits.load(std::sync::atomic::Ordering::Relaxed) > 0);
    }

    /// A scene with a 300 px column that moves across the canvas and
    /// stretches `n` texts, some of them staggered, in the bold test font.
    fn moving_column(n: usize) -> (Scene, crate::text_prep::TextEngine) {
        let kids: Vec<String> = (0..n)
            .map(|i| {
                format!(
                    r##"{{"type": "text", "id": "t{i}", "dur": 2, "at": {at}, "text": "Line {i} wraps somewhere in here", "font": "bold", "size": 20}}"##,
                    at = (i % 4) as f32 * 0.1
                )
            })
            .collect();
        let raw: serde_json::Value = serde_json::from_str(&format!(
            r##"{{"format": "fastframes", "version": 1,
                "canvas": {{"width": 400, "height": 4000, "fps": 30}},
                "assets": {{"fonts": {{"bold": {{"src": "bold.otf"}}}}}},
                "tracks": [{{"id": "t", "clips": [
                    {{"type": "stack", "id": "s", "dur": 3, "align": "stretch", "box": {{"w": 300}},
                      "animate": [{{"prop": "box.x", "from": 0, "to": 100, "dur": 3}}],
                      "children": [{}]}}]}}]}}"##,
            kids.join(", ")
        ))
        .unwrap();
        let scene = build_scene(&raw, &BindInputs::default(), &NoFiles)
            .0
            .expect("scene builds");
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/short-9x16/fonts/Pretendard-Bold.otf");
        let fonts = vec![(
            "bold".to_string(),
            std::sync::Arc::new(std::fs::read(path).unwrap()),
        )];
        let engine = crate::text_prep::prepare(&scene, &fonts, &mut Vec::new(), &mut Vec::new());
        (scene, engine)
    }

    #[test]
    fn stretched_text_at_a_steady_width_is_not_laid_out_again() {
        // Once frames 0 and 1 are drawn, frames whose widths do not change
        // reuse the layouts made while preparing: none is made again, for
        // few texts or many.
        use std::sync::atomic::Ordering;
        for n in [2, 50] {
            let (scene, engine) = moving_column(n);
            let frame = |f: u64| {
                let t = crate::layout::frame_time(scene.canvas.fps, f);
                crate::layout::layout(&scene, &engine, t)
            };
            frame(0);
            frame(1);
            engine.fits.store(0, Ordering::Relaxed);
            for f in 2..32 {
                assert!(!frame(f).is_empty());
            }
            assert_eq!(
                engine.fits.load(Ordering::Relaxed),
                0,
                "{n} texts laid out again"
            );
        }
    }

    #[test]
    fn natural_size_per_axis() {
        let scene = scene(
            r##"{"type": "stack", "id": "s", "dur": 1, "direction": "row", "align": "stretch", "gap": 5,
                "children": [
                    {"type": "rect", "id": "a", "dur": 1, "box": {"w": 20}, "fill": "#fff"},
                    {"type": "rect", "id": "b", "dur": 1, "box": {"w": 10, "h": 30}, "fill": "#fff"},
                    {"type": "rect", "id": "late", "at": 0.5, "dur": 0.5, "box": {"w": 10, "h": 10}, "fill": "#fff"}]}"##,
        );
        let engine = crate::text_prep::prepare(&scene, &[], &mut Vec::new(), &mut Vec::new());
        let s = &scene.tracks[0].nodes[0];
        let SKind::Stack(st) = &s.kind else {
            panic!("a stack")
        };
        let t = Ticks(0);
        assert_eq!(
            natural_size(&st.children[0], t, &engine),
            Ok([Some(20.0), None])
        );
        assert_eq!(
            natural_size(&st.children[1], t, &engine),
            Ok([Some(10.0), Some(30.0)])
        );
        assert_eq!(natural_size(&st.children[2], t, &engine), Err(()));
        assert_eq!(natural_size(s, t, &engine), Ok([Some(35.0), Some(30.0)]));
        let a = arrange(s, t, &engine, [None, None]);
        assert_eq!(a.size, [35.0, 30.0]);
        assert_eq!(a.children[2], None);
        assert_eq!(
            a.children[0],
            Some(ChildBox {
                x: 0.0,
                y: 0.0,
                w: 20.0,
                h: 30.0,
                text_width: None
            })
        );
        assert_eq!(a.overflow, 0.0);
        let fixed = arrange(s, t, &engine, [Some(25.0), None]);
        assert_eq!(fixed.overflow, 10.0);
    }
}
