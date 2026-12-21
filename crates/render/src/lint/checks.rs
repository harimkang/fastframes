//! The individual checks and the frame-by-frame driver that runs them.

use std::collections::{BTreeMap, BTreeSet};

use fastframes_doc::{Category, Prop, SAnim, SKind, StackDirection};
use serde_json::{json, Value};
use unicode_segmentation::UnicodeSegmentation;

use super::contrast::Outcome;
use super::{
    base_id, copy_path, is_text, kind_label, text_props, Cx, FrameView, OffText, Worst, EDGE_PX,
    MAX_GRAPHEMES_PER_SECOND, MIN_CONTRAST, MIN_SIZE_PER_SIDE, OVERLAP_PX,
};
use crate::effects::MAX_EFFECT_SPREAD;
use crate::eval::node_state;
use crate::layout::{frame_time, BoxFacts, NodeBox};
use crate::raster::{ellipse_path, rect_path, svg_path};
use crate::stack::ChildBox;
use crate::stroke::{dash_too_dense, MAX_DASH_PIECES};

/// What to do at one sampled frame.
#[derive(Default)]
struct FramePlan {
    /// Nodes that are not text: `off_canvas` for nodes entirely outside.
    shapes: Vec<usize>,
    /// Text-like nodes (with the cue, for captions) to run the layout and
    /// legibility checks on.
    probes: Vec<(usize, Option<usize>)>,
    /// Text-like nodes that take part in the overlap check at this frame.
    sampled: BTreeSet<usize>,
    /// Nodes with effects: `effects_cut_off`.
    effects: Vec<usize>,
    /// Outermost repeats holding nodes with effects or a backdrop:
    /// `repeat_too_heavy`.
    repeats: Vec<usize>,
    /// Shapes with dashed strokes: `dash_too_dense`.
    dashes: Vec<usize>,
    /// Stacks that do not wrap: `stack_overflow` when something gives them
    /// a main size their children do not fit.
    stacks: Vec<usize>,
}

/// What a text probe could do at its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    /// The checks ran.
    Checked,
    /// The text exists but is not visible at this frame.
    Hidden,
    /// Nothing to check (no text, or not on screen at all).
    Nothing,
}

/// The `set` commands that move a node fully inside the canvas.
struct Fix {
    commands: Option<Vec<Value>>,
    /// The node is larger than the canvas on some axis, so no position works.
    too_large: bool,
}

impl Cx<'_> {
    pub(super) fn run(&mut self) {
        let mut plan: BTreeMap<u64, FramePlan> = BTreeMap::new();
        for i in 0..self.infos.len() {
            let node = self.infos[i].node;
            if !node.common.effects.is_empty() {
                plan.entry(self.settled(node)).or_default().effects.push(i);
            }
            if matches!(node.kind, SKind::Repeat(_))
                && !self.infos[i]
                    .ancestors
                    .iter()
                    .any(|a| matches!(a.kind, SKind::Repeat(_)))
                && !self.layered_inside(i).is_empty()
            {
                plan.entry(self.settled(node)).or_default().repeats.push(i);
            }
            if let SKind::Rect {
                stroke: Some(st), ..
            }
            | SKind::Ellipse {
                stroke: Some(st), ..
            }
            | SKind::Path {
                stroke: Some(st), ..
            }
            | SKind::Stack(fastframes_doc::SStack {
                stroke: Some(st), ..
            }) = &node.kind
            {
                if !st.dash.is_empty() {
                    plan.entry(self.settled(node)).or_default().dashes.push(i);
                }
            }
            if let SKind::Stack(st) = &node.kind {
                if st.wrap {
                    self.check_wrap_size(i);
                } else {
                    for frame in self.stack_frames(i) {
                        plan.entry(frame).or_default().stacks.push(i);
                    }
                }
            }
            match &node.kind {
                SKind::Audio(_) => {}
                SKind::Text(_) | SKind::Captions(_) => {
                    let probes = self.probes(node);
                    let samples: Vec<u64> = match &node.kind {
                        SKind::Captions(_) => probes.iter().map(|p| p.0).collect(),
                        _ => [0.2, 0.6, 0.9]
                            .iter()
                            .map(|&f| self.sample(node, f))
                            .collect(),
                    };
                    let mut moved = match &node.kind {
                        SKind::Text(_) => self.stack_change_frames(i),
                        _ => BTreeSet::new(),
                    };
                    if matches!(node.kind, SKind::Text(_)) {
                        moved.extend(self.wiggle_window_frames(i));
                    }
                    for (frame, cue) in probes {
                        plan.entry(frame).or_default().probes.push((i, cue));
                    }
                    for frame in moved {
                        let probes = &mut plan.entry(frame).or_default().probes;
                        if !probes.contains(&(i, None)) {
                            probes.push((i, None));
                        }
                    }
                    for frame in samples {
                        plan.entry(frame).or_default().sampled.insert(i);
                    }
                }
                _ => {
                    let mut frames = self.stack_change_frames(i);
                    frames.extend(self.wiggle_window_frames(i));
                    frames.insert(self.settled(node));
                    for frame in frames {
                        plan.entry(frame).or_default().shapes.push(i);
                    }
                }
            }
        }
        // One layout at a time, in time order.
        let mut hidden: BTreeSet<(usize, Option<usize>)> = BTreeSet::new();
        for (frame, fp) in plan {
            let (boxes, facts) = self.renderer.layout_facts_at(frame);
            let view = FrameView::new(&boxes);
            for &i in &fp.shapes {
                self.check_shape_off_canvas(i, frame, &view);
            }
            for &i in &fp.effects {
                self.check_effects_cut_off(i, frame, &view);
            }
            for &i in &fp.repeats {
                self.check_repeat_cost(i, frame, &view);
            }
            for &i in &fp.dashes {
                self.check_dash_density(i, frame, &view, &facts);
            }
            for &i in &fp.stacks {
                self.check_stack_overflow(i, frame, &view, &facts);
            }
            for &(i, cue) in &fp.probes {
                if self.probe_text(i, cue, frame, &view) == Probe::Hidden {
                    hidden.insert((i, cue));
                }
            }
            if !fp.sampled.is_empty() {
                self.overlaps_at(frame, &view, &fp.sampled);
            }
        }
        self.retry_hidden(hidden);
        for i in 0..self.infos.len() {
            self.check_wiggle_aliases(i);
            self.check_blend_in_transition(i);
        }
        for i in 0..self.infos.len() {
            if is_text(self.infos[i].node) {
                self.emit_text(i);
                self.check_reading_speed(i);
            }
        }
        self.emit_overlaps();
    }

    // --- off_canvas for shapes and media ------------------------------------------

    fn check_shape_off_canvas(&mut self, i: usize, frame: u64, view: &FrameView) {
        let node = self.infos[i].node;
        // Checked at several frames inside a stack: reported once.
        let reported = self
            .out
            .iter()
            .any(|d| d.code == "off_canvas" && d.target.as_ref().is_some_and(|t| t.id == node.id));
        if reported {
            return;
        }
        let (w, h) = self.canvas();
        // The first box (of the first copy, inside a repeat) that is outside.
        // A wiggle may carry the box that far at its peaks.
        let outside = view.boxes_of(&node.id).iter().find(|&&idx| {
            let b = &view.boxes[idx];
            let [x0, y0, x1, y1] = b.bounds;
            let [l, u, r, d] = wiggle_sides(b);
            b.visible && (x1 - l <= 0.0 || x0 + r >= w || y1 - u <= 0.0 || y0 + d >= h)
        });
        let Some(&idx) = outside else {
            return;
        };
        let b = &view.boxes[idx];
        let [x0, y0, x1, y1] = b.bounds;
        let fix = self.fix_inside(i, b.bounds);
        let mut next = vec![format!(
            "Move \"{}\" so that it is on the canvas, or remove it.",
            node.id
        )];
        next.extend(fix_note(&fix));
        let reach = wiggle_sides(b).into_iter().fold(0.0f32, f32::max);
        // Outside only at the wiggle's peaks: no one frame shows it, so
        // name the span the wiggles that move it run in.
        let only_peaks = !(x1 <= 0.0 || x0 >= w || y1 <= 0.0 || y0 >= h);
        let (peaks, when, window) = self.wiggle_words(i, frame, reach, only_peaks);
        let peaks_only = only_peaks && window.is_some();
        let msg = format!(
            "{} \"{}\" lies entirely outside the {}x{} canvas{peaks} {when} (x {:.0}..{:.0}, y {:.0}..{:.0}).",
            kind_label(node),
            b.id,
            w,
            h,
            x0,
            x1,
            y0,
            y1
        );
        let mut d = self.diag(
            "off_canvas",
            Category::Layout,
            node,
            frame,
            msg,
            next,
            fix.commands,
        );
        if peaks_only {
            d.at = None;
        }
        self.push(d);
    }

    /// How the `off_canvas` message of node `i` at `frame` names the
    /// wiggles that can carry it `reach` px: whose wiggle it is (" at the
    /// peaks of its wiggle (which moves it up to N px)", or one of its stack
    /// or a group around it), and when (the span those wiggles run in when
    /// `only_peaks`, else the frame). Also returns that span.
    fn wiggle_words(
        &self,
        i: usize,
        frame: u64,
        reach: f32,
        only_peaks: bool,
    ) -> (String, String, Option<(f64, f64)>) {
        let node = self.infos[i].node;
        // Whose wiggles move it: its own, or other nodes' (a stack it is
        // in, a group around it).
        let local = frame_time(self.fps, frame).0 - node.start.0;
        let running = |n: &fastframes_doc::SNode, local: i64| {
            n.common
                .anims
                .iter()
                .filter_map(|a| a.wiggle.as_ref())
                .any(|wg| wg.start.0 <= local && local < wg.start.0 + wg.dur.0)
        };
        let in_stack = self.infos[i]
            .ancestors
            .iter()
            .any(|a| matches!(a.kind, SKind::Stack(_)));
        let own = running(node, local);
        let peaks = if reach <= 0.0 {
            String::new()
        } else if own {
            format!(" at the peaks of its wiggle (which moves it up to {reach:.0} px)")
        } else if in_stack {
            format!(" where a wiggle in its stack can move it up to {reach:.0} px")
        } else {
            format!(" where a wiggle of a group around it can move it up to {reach:.0} px")
        };
        let t = frame_time(self.fps, frame);
        let window = if own {
            moving_wiggles(node, &[], t)
        } else {
            moving_wiggles(node, &self.infos[i].ancestors, t)
        };
        let when = match window {
            Some((a, z)) if only_peaks && own => {
                format!("while it wiggles between {a:.2} s and {z:.2} s")
            }
            Some((a, z)) if only_peaks => format!("while it runs between {a:.2} s and {z:.2} s"),
            _ => format!("at {:.2}s", self.seconds(frame)),
        };
        (peaks, when, window)
    }

    /// A blur or drop shadow that would carry content from further outside
    /// the canvas than effect layers hold onto the canvas.
    fn check_effects_cut_off(&mut self, i: usize, frame: u64, view: &FrameView) {
        let node = self.infos[i].node;
        let (w, h) = self.canvas();
        let m = MAX_EFFECT_SPREAD;
        // The first box (of the first copy, inside a repeat) that is cut off.
        let cut = view.boxes_of(&node.id).iter().find(|&&idx| {
            let b = &view.boxes[idx];
            let reach = b.effects_reach;
            // A blur that reaches only a little past the bound loses a tail
            // too faint to show; warn when it reaches 10% further than the
            // bound.
            if !b.visible || reach <= m * 1.1 {
                return false;
            }
            let [x0, y0, x1, y1] = b.bounds;
            let beyond = x0 < -m || y0 < -m || x1 > w + m || y1 > h + m;
            let within_reach = x1 > -reach && y1 > -reach && x0 < w + reach && y0 < h + reach;
            beyond && within_reach
        });
        let Some(&idx) = cut else {
            return;
        };
        let b = &view.boxes[idx];
        let reach = b.effects_reach;
        // Named by its box, so a copy of a repeat is named with its number.
        let msg = format!(
            "The effects of {} \"{}\" reach {:.0} px, but content more than {m:.0} px outside the canvas is left out of them, so the blur may end in a hard edge at {:.2}s.",
            kind_label(node).to_lowercase(),
            b.id,
            reach,
            self.seconds(frame)
        );
        let next = vec![format!(
            "Reduce the blur or the scale of \"{}\", or keep what it draws within {m:.0} px of the canvas.",
            node.id
        )];
        let d = self.diag(
            "effects_cut_off",
            Category::Layout,
            node,
            frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    /// A dash pattern so fine over the stroke that it is drawn solid.
    fn check_dash_density(&mut self, i: usize, frame: u64, view: &FrameView, facts: &[BoxFacts]) {
        let node = self.infos[i].node;
        let t = frame_time(self.fps, frame);
        // The node's size as laid out (by its stack, if it is in one).
        let Some(f) = view.boxes_of(&node.id).first().and_then(|&b| facts.get(b)) else {
            return;
        };
        let sized = ChildBox {
            x: 0.0,
            y: 0.0,
            w: f.size[0],
            h: f.size[1],
            text_width: None,
        };
        let s = node_state(node, t, f.size, Some(&sized), None);
        let Some(st) = s.stroke.as_ref().filter(|st| st.width > 0.0) else {
            return;
        };
        let path = match &node.kind {
            SKind::Rect { .. } | SKind::Stack(_) => rect_path(0.0, 0.0, s.w, s.h, s.radius),
            SKind::Ellipse { .. } => ellipse_path(0.0, 0.0, s.w, s.h),
            SKind::Path { d, .. } => svg_path(d),
            _ => None,
        };
        if !path.is_some_and(|p| dash_too_dense(st, &p)) {
            return;
        }
        let msg = format!(
            "The dash pattern of {} \"{}\" would cut its stroke into more than {} pieces, so the stroke is drawn solid at {:.2}s.",
            kind_label(node).to_lowercase(),
            node.id,
            MAX_DASH_PIECES,
            self.seconds(frame)
        );
        let next = vec![format!(
            "Lengthen the dashes and gaps in `stroke.dash` of \"{}\", or remove `stroke.dash` for a solid stroke.",
            node.id
        )];
        let d = self.diag(
            "dash_too_dense",
            Category::Layout,
            node,
            frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    /// Frames at which a stack is checked for `stack_overflow`: its settled
    /// frame, and the frames at which anything that sizes it or its children
    /// changes: every keyframe of a size or `gap` of the stack, the stacks
    /// around it and everything it lays out, and every start of a child.
    fn stack_frames(&self, i: usize) -> BTreeSet<u64> {
        let node = self.infos[i].node;
        let (first, last) = (self.first_frame(node), self.last_frame(node));
        let mut frames = BTreeSet::from([self.settled(node)]);
        let mut sized: Vec<&fastframes_doc::SNode> = self.infos[i]
            .ancestors
            .iter()
            .copied()
            .filter(|a| matches!(a.kind, SKind::Stack(_)))
            .collect();
        fn tree<'n>(n: &'n fastframes_doc::SNode, out: &mut Vec<&'n fastframes_doc::SNode>) {
            out.push(n);
            if let SKind::Stack(st) = &n.kind {
                for c in &st.children {
                    tree(c, out);
                }
            }
        }
        tree(node, &mut sized);
        for n in sized {
            if !std::ptr::eq(n, node) && n.start > node.start {
                frames.insert(self.frame_ceil(n.start.0).clamp(first, last));
            }
            for a in &n.common.anims {
                if matches!(a.prop, Prop::BoxW | Prop::BoxH | Prop::Size | Prop::Gap) {
                    let wiggle = a.wiggle.iter().map(|w| w.start.0);
                    for t in a.keys.iter().map(|k| k.t.0).chain(wiggle) {
                        let t = n.start.0.saturating_add(t);
                        frames.insert(self.frame_ceil(t).clamp(first, last));
                    }
                }
            }
        }
        frames
    }

    /// Frames, while node `i` is on screen, at which something in the
    /// outermost stack around it starts or ends, so the stack may place it
    /// elsewhere: a child that appears only between the frames checked
    /// otherwise still moves its siblings. Empty outside stacks.
    fn stack_change_frames(&self, i: usize) -> BTreeSet<u64> {
        let node = self.infos[i].node;
        let mut frames = BTreeSet::new();
        let Some(root) = self.infos[i]
            .ancestors
            .iter()
            .find(|a| matches!(a.kind, SKind::Stack(_)))
        else {
            return frames;
        };
        let (first, last) = (self.first_frame(node), self.last_frame(node));
        fn tree(n: &fastframes_doc::SNode, out: &mut Vec<(i64, i64)>) {
            out.push((n.start.0, n.end.0));
            if let SKind::Stack(st) = &n.kind {
                for c in &st.children {
                    tree(c, out);
                }
            }
        }
        let mut spans = Vec::new();
        tree(root, &mut spans);
        for (a, z) in spans {
            for t in [a, z] {
                if node.start.0 < t && t < node.end.0 {
                    frames.insert(self.frame_ceil(t).clamp(first, last));
                }
            }
        }
        frames
    }

    /// Frames in the middle of each wiggle of node `i` or a group around it
    /// that runs only part of the time and not at the node's settled frame:
    /// the reach of a wiggle counts only while it runs.
    fn wiggle_window_frames(&self, i: usize) -> BTreeSet<u64> {
        let node = self.infos[i].node;
        let (first, last) = (self.first_frame(node), self.last_frame(node));
        let settled = frame_time(self.fps, self.settled(node)).0;
        let mut frames = BTreeSet::new();
        for n in self.infos[i].ancestors.iter().copied().chain([node]) {
            for w in n.common.anims.iter().filter_map(|a| a.wiggle.as_ref()) {
                let from = n.start.0.saturating_add(w.start.0);
                let to = from.saturating_add(w.dur.0);
                if from <= settled && settled < to {
                    continue;
                }
                let lo = from.max(node.start.0);
                let hi = to.min(node.end.0);
                if lo >= hi {
                    continue;
                }
                let mid = lo + (hi - lo) / 2;
                frames.insert(self.frame_floor(mid).clamp(first, last));
            }
        }
        frames
    }

    /// `stack_wrap_needs_size`: a wrapping stack whose main size comes from
    /// its children has nowhere to wrap.
    fn check_wrap_size(&mut self, i: usize) {
        let node = self.infos[i].node;
        let SKind::Stack(st) = &node.kind else {
            return;
        };
        let field = match st.direction {
            StackDirection::Row => "w",
            StackDirection::Column => "h",
        };
        if definite(node, &self.infos[i].ancestors, main_axis(st)) {
            return;
        }
        let (along, axis) = match st.direction {
            StackDirection::Row => ("row", "width"),
            StackDirection::Column => ("column", "height"),
        };
        let msg = format!(
            "Stack \"{}\" has `wrap` but nothing sets its {axis}, so it grows with its children and they never wrap.",
            node.id
        );
        let next = vec![
            format!(
                "Give \"{}\" a `box.{field}` to wrap its {along} at.",
                node.id
            ),
            "Or remove `wrap`.".to_string(),
        ];
        let frame = self.settled(node);
        let d = self.diag(
            "stack_wrap_needs_size",
            Category::Layout,
            node,
            frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    /// Children that reach past the inner main size of a stack that neither
    /// grows with them nor wraps; reported once, at the first checked frame.
    fn check_stack_overflow(&mut self, i: usize, frame: u64, view: &FrameView, facts: &[BoxFacts]) {
        let node = self.infos[i].node;
        let reported = self.out.iter().any(|d| {
            d.code == "stack_overflow" && d.target.as_ref().is_some_and(|t| t.id == node.id)
        });
        if reported {
            return;
        }
        let SKind::Stack(st) = &node.kind else {
            return;
        };
        let (axis, field) = match st.direction {
            StackDirection::Row => ("wide", "w"),
            StackDirection::Column => ("tall", "h"),
        };
        let exact = view
            .boxes_of(&node.id)
            .iter()
            .filter_map(|&b| facts.get(b).map(|f| (b, f.overflow)))
            .find(|(_, o)| *o > 0.0);
        let (msg, wiggling) = match exact {
            Some((b, over)) => (
                format!(
                    "The children of stack \"{}\" are {:.1} px too {axis} for it at {:.2}s, so the last ones reach past its edge.",
                    view.boxes[b].id,
                    over,
                    self.seconds(frame)
                ),
                false,
            ),
            None => {
                // Wiggles can make the children longer, the gaps wider or
                // the stack shorter between the checked frames: take them
                // at their full amplitude. Copies of a repeat run at times
                // of their own, so a stack inside one is checked only at
                // the exact frames.
                let t = frame_time(self.fps, frame);
                let ancestors = &self.infos[i].ancestors;
                let window = [size_wiggles(node, t), chain_wiggles(ancestors, t)]
                    .into_iter()
                    .flatten()
                    .reduce(|(a0, z0), (a1, z1)| (a0.min(a1), z0.max(z1)));
                let Some((a, z)) = window else {
                    return;
                };
                let in_repeat = ancestors
                    .iter()
                    .any(|a| matches!(a.kind, SKind::Repeat(_)));
                if in_repeat {
                    self.skip(
                        "stack_overflow",
                        &node.id,
                        format!(
                            "stack \"{}\" is inside a repeat, whose copies run at times of their own, so it is checked only at the sampled frames, not at the peaks of the size wiggles in it; an overflow at a peak may be missed",
                            node.id
                        ),
                    );
                    return;
                }
                let m = main_axis(st);
                let own = node_has_box(node, m);
                // The size the stacks around it give it, with their own
                // size wiggles at their peaks.
                let given = if own {
                    None
                } else {
                    worst_given(ancestors, m, t)
                };
                if !own && given.is_none() {
                    return;
                }
                let over = self.renderer.stack_worst_overflow(node, t, given);
                if over <= 0.0 {
                    return;
                }
                (
                    format!(
                        "The children of stack \"{}\" can be {over:.1} px too {axis} for it while sizes wiggle between {a:.2} s and {z:.2} s, so the last ones reach past its edge.",
                        node.id
                    ),
                    true,
                )
            }
        };
        let own = match st.direction {
            StackDirection::Row => node.common.boxx.w.is_some(),
            StackDirection::Column => node.common.boxx.h.is_some(),
        };
        let parent = self.infos[i]
            .ancestors
            .last()
            .filter(|p| matches!(p.kind, SKind::Stack(_)));
        let mut next = vec![format!(
            "Set `wrap` to true on \"{}\" to move children that do not fit to a new line.",
            node.id
        )];
        match parent {
            Some(p) if !own => next.push(format!(
                "Or make stack \"{}\", which gives \"{}\" its size, larger, or make the children or `gap` smaller.",
                p.id, node.id
            )),
            _ => next.push(format!(
                "Or enlarge `box.{field}` of \"{}\", remove it so the stack grows with its children, or make the children or `gap` smaller.",
                node.id
            )),
        }
        next.dedup();
        let mut d = self.diag(
            "stack_overflow",
            Category::Layout,
            node,
            frame,
            msg,
            next,
            None,
        );
        if wiggling {
            // No single frame shows it.
            d.at = None;
        }
        self.push(d);
    }

    /// `set box.x` / `set box.y` commands that move a node with canvas-space
    /// `bounds` to the nearest fully-inside position. They are only offered
    /// when applying them makes the node fully inside on both axes and the
    /// change is safe to express: no animation or motion path of the node's
    /// position, no `/`
    /// in the id (component instance), no enclosing group that moves, scales
    /// or rotates its children.
    fn fix_inside(&self, i: usize, bounds: [f32; 4]) -> Fix {
        let info = &self.infos[i];
        let node = info.node;
        let (w, h) = self.canvas();
        let too_large = bounds[2] - bounds[0] > w || bounds[3] - bounds[1] > h;
        // A motion path places the node, so `box.x`/`box.y` would not move it.
        // Inside a repeat, one `box` places every copy, so moving it cannot
        // be told to fix just one; inside a stack, the stack places it.
        let movable = !node.id.contains('/')
            && !moves(&node.common.anims)
            && node.common.motion.is_none()
            && !info.ancestors.iter().any(|g| {
                let t = &g.common.transform;
                matches!(g.kind, SKind::Repeat(_) | SKind::Stack(_))
                    || t.translate != [0.0, 0.0]
                    || t.scale != [1.0, 1.0]
                    || t.rotate != 0.0
                    || g.common.motion.is_some()
                    || moves(&g.common.anims)
            });
        if too_large || !movable {
            return Fix {
                commands: None,
                too_large,
            };
        }
        let mut cmds = Vec::new();
        for (path, lo, hi, size, base) in [
            ("box.x", bounds[0], bounds[2], w, node.common.boxx.x),
            ("box.y", bounds[1], bounds[3], h, node.common.boxx.y),
        ] {
            let shift = if lo < 0.0 {
                -lo
            } else if hi > size {
                size - hi
            } else {
                continue;
            };
            // Round away from the old position so the result is inside.
            let v = base as f64 + shift as f64;
            let v = if shift > 0.0 {
                (v * 1000.0).ceil() / 1000.0
            } else {
                (v * 1000.0).floor() / 1000.0
            };
            cmds.push(json!({"op": "set", "id": node.id, "path": path, "value": v}));
        }
        Fix {
            commands: (!cmds.is_empty()).then_some(cmds),
            too_large: false,
        }
    }

    // --- Text and captions ---------------------------------------------------------

    /// Probes that found their text invisible try the 20 % and 90 % frames
    /// (of the node, or of the cue); text that is visible at none of them
    /// gets `skipped` entries for the per-frame checks instead of a verdict.
    fn retry_hidden(&mut self, hidden: BTreeSet<(usize, Option<usize>)>) {
        let mut plan: BTreeMap<u64, Vec<(usize, Option<usize>)>> = BTreeMap::new();
        for &(i, cue) in &hidden {
            for frame in self.fallback_frames(i, cue) {
                plan.entry(frame).or_default().push((i, cue));
            }
        }
        let mut pending = hidden;
        for (frame, probes) in plan {
            let probes: Vec<_> = probes.into_iter().filter(|p| pending.contains(p)).collect();
            if probes.is_empty() {
                continue;
            }
            let boxes = self.renderer.layout_at(frame);
            let view = FrameView::new(&boxes);
            for (i, cue) in probes {
                if self.probe_text(i, cue, frame, &view) == Probe::Checked {
                    pending.remove(&(i, cue));
                }
            }
        }
        for (i, cue) in pending {
            let node = self.infos[i].node;
            let what = match cue {
                Some(k) => format!("cue {k} is"),
                None => "the text is".to_string(),
            };
            let reason = format!("{what} not visible at any sampled frame");
            let mut checks = vec!["low_contrast", "small_text", "off_canvas"];
            if self.zone.is_some() {
                checks.push("outside_safe_zone");
            }
            let id = node.id.clone();
            for check in checks {
                self.skip(check, &id, reason.clone());
            }
        }
    }

    /// The other frames to probe an invisible text node or cue at.
    fn fallback_frames(&self, i: usize, cue: Option<usize>) -> Vec<u64> {
        let node = self.infos[i].node;
        match (cue, &node.kind) {
            (Some(k), SKind::Captions(c)) => {
                let Some(q) = c.cues.get(k) else {
                    return Vec::new();
                };
                [0.2, 0.9]
                    .iter()
                    .map(|&f| {
                        let t =
                            node.start.0 + q.start.0 + ((q.end.0 - q.start.0) as f64 * f) as i64;
                        self.frame_floor(t)
                            .clamp(self.first_frame(node), self.last_frame(node))
                    })
                    .collect()
            }
            _ => [0.2, 0.9].iter().map(|&f| self.sample(node, f)).collect(),
        }
    }

    /// Runs the per-frame checks of one text probe and folds the result into
    /// the node's aggregate.
    fn probe_text(&mut self, i: usize, cue: Option<usize>, frame: u64, view: &FrameView) -> Probe {
        // Every copy of a node inside a repeat is probed; the node is
        // checked when any copy was.
        let mut result = Probe::Nothing;
        for &idx in view.boxes_of(&self.infos[i].node.id) {
            match self.probe_box(i, cue, frame, view, idx) {
                Probe::Checked => result = Probe::Checked,
                Probe::Hidden if result == Probe::Nothing => result = Probe::Hidden,
                _ => {}
            }
        }
        result
    }

    /// [`Cx::probe_text`] for the box at `idx`.
    fn probe_box(
        &mut self,
        i: usize,
        cue: Option<usize>,
        frame: u64,
        view: &FrameView,
        idx: usize,
    ) -> Probe {
        let node = self.infos[i].node;
        let Some(props) = text_props(node) else {
            return Probe::Nothing;
        };
        let nb = &view.boxes[idx];
        let Some(tb) = &nb.text else {
            return Probe::Nothing;
        };
        if !nb.visible {
            return Probe::Hidden;
        }
        let (cw, ch) = self.canvas();
        let min_size = MIN_SIZE_PER_SIDE * cw.min(ch);
        let outcome = self.contrast(view, idx, i, props);
        let zone = self.zone;
        let agg = &mut self.aggs[i];

        // A wiggle may carry the text that much further at its peaks.
        let [sl, su, sr, sd] = wiggle_sides(nb);
        let over = [
            sl - nb.bounds[0],
            su - nb.bounds[1],
            nb.bounds[2] + sr - cw,
            nb.bounds[3] + sd - ch,
        ];
        let worst_over = over.iter().cloned().fold(f32::MIN, f32::max);
        if worst_over > EDGE_PX {
            let b = nb.bounds;
            let bare = (-b[0]).max(-b[1]).max(b[2] - cw).max(b[3] - ch);
            let reach = [sl, su, sr, sd].into_iter().fold(0.0f32, f32::max);
            let off = OffText {
                bounds: b,
                reach,
                only_peaks: bare <= EDGE_PX,
            };
            Worst::offer(&mut agg.off, worst_over as f64, frame, cue, off);
        }
        if tb.rendered_size < min_size {
            Worst::offer(
                &mut agg.small,
                (min_size - tb.rendered_size) as f64,
                frame,
                cue,
                tb.rendered_size,
            );
        }
        match outcome {
            Outcome::Ratio(r) if r < MIN_CONTRAST => {
                Worst::offer(&mut agg.contrast, MIN_CONTRAST - r, frame, cue, r);
            }
            Outcome::Ratio(_) => {}
            Outcome::Skip(reason) => {
                agg.skip.get_or_insert(reason);
            }
        }
        if let Some(m) = zone {
            let c = tb.content;
            let over = [
                m.top * ch - c[1] + su,
                c[3] + sd - (ch - m.bottom * ch),
                m.left * cw - c[0] + sl,
                c[2] + sr - (cw - m.right * cw),
            ];
            let worst_over = over.iter().cloned().fold(f32::MIN, f32::max);
            if worst_over > 0.01 {
                Worst::offer(&mut agg.safe, worst_over as f64, frame, cue, c);
            }
        }
        Probe::Checked
    }

    /// Turns the aggregate of text node `i` into diagnostics and skips.
    fn emit_text(&mut self, i: usize) {
        let node = self.infos[i].node;
        let agg = std::mem::take(&mut self.aggs[i]);
        let (cw, ch) = self.canvas();
        let min_size = MIN_SIZE_PER_SIDE * cw.min(ch);
        let label = kind_label(node);
        let id = node.id.clone();
        let cue_note = |cue: Option<usize>| cue.map_or(String::new(), |k| format!(" (cue {k})"));

        if let Some(w) = agg.off {
            let [x0, y0, x1, y1] = w.value.bounds;
            let fix = self.fix_inside(i, w.value.bounds);
            let mut next = vec![
                "Move the node inside the canvas or give it a narrower box.".to_string(),
                "If it is meant to slide in or out, animate transform.translate.* so that it rests inside the canvas.".to_string(),
            ];
            next.extend(fix_note(&fix));
            // Only a wiggle carries it out: no one frame shows it, so say
            // how far and when, as for shapes, without a time.
            let (peaks, when, window) = if w.value.only_peaks {
                self.wiggle_words(i, w.frame, w.value.reach, true)
            } else {
                (String::new(), String::new(), None)
            };
            let peaks_only = w.value.only_peaks && window.is_some();
            let msg = if peaks_only {
                format!(
                    "{label} \"{id}\"{} can be carried outside the {}x{} canvas{peaks} {when} (x {:.0}..{:.0}, y {:.0}..{:.0} where it is drawn at {:.2}s).",
                    cue_note(w.cue),
                    cw,
                    ch,
                    x0,
                    x1,
                    y0,
                    y1,
                    self.seconds(w.frame),
                )
            } else {
                format!(
                    "{label} \"{id}\"{} extends outside the {}x{} canvas at {:.2}s (x {:.0}..{:.0}, y {:.0}..{:.0}).",
                    cue_note(w.cue),
                    cw,
                    ch,
                    self.seconds(w.frame),
                    x0,
                    x1,
                    y0,
                    y1
                )
            };
            let mut d = self.diag(
                "off_canvas",
                Category::Layout,
                node,
                w.frame,
                msg,
                next,
                fix.commands,
            );
            if peaks_only {
                d.at = None;
            }
            self.push(d);
        }
        if let Some(w) = agg.small {
            let msg = format!(
                "{label} \"{id}\"{} is drawn at {:.1} px; the minimum for a {}x{} canvas is {:.1} px.",
                cue_note(w.cue),
                w.value,
                cw,
                ch,
                min_size
            );
            let next = vec![
                format!("Raise the text size to at least {:.0}.", min_size.ceil()),
                "Shorten the text if it no longer fits at the larger size.".to_string(),
            ];
            let d = self.diag(
                "small_text",
                Category::Legibility,
                node,
                w.frame,
                msg,
                next,
                None,
            );
            self.push(d);
        }
        if let Some(w) = agg.contrast {
            let msg = format!(
                "{label} \"{id}\"{} has a contrast ratio of {:.2}:1 against its backdrop at {:.2}s; the minimum is {:.1}:1.",
                cue_note(w.cue),
                w.value,
                self.seconds(w.frame),
                MIN_CONTRAST
            );
            let next = vec![
                "Change the text fill or the backdrop color so that they differ more in lightness."
                    .to_string(),
                "Or give the text a `background` plate with a color that contrasts with the text."
                    .to_string(),
            ];
            let d = self.diag(
                "low_contrast",
                Category::Legibility,
                node,
                w.frame,
                msg,
                next,
                None,
            );
            self.push(d);
        } else if let Some(reason) = agg.skip {
            self.skip("low_contrast", &id, reason);
        }
        if let Some(w) = agg.safe {
            let zone = match self.options.safe_zone {
                Some(crate::lint::SafeZone::Shorts) => "Shorts",
                Some(crate::lint::SafeZone::Reels) => "Reels",
                Some(crate::lint::SafeZone::Tiktok) => "TikTok",
                None => "",
            };
            let msg = format!(
                "{label} \"{id}\"{} reaches into the {zone} safe-zone margin at {:.2}s (content x {:.0}..{:.0}, y {:.0}..{:.0} of {}x{}).",
                cue_note(w.cue),
                self.seconds(w.frame),
                w.value[0],
                w.value[2],
                w.value[1],
                w.value[3],
                cw,
                ch
            );
            let next = vec![
                "Move the text away from the edges that the platform interface covers.".to_string(),
                "Choose a different safe zone, or none, if the video is not meant for this platform.".to_string(),
            ];
            let d = self.diag(
                "outside_safe_zone",
                Category::SafeZone,
                node,
                w.frame,
                msg,
                next,
                None,
            );
            self.push(d);
        }
        if self.options.safe_zone.is_some() && self.zone.is_none() {
            self.skip(
                "outside_safe_zone",
                &id,
                "safe zones are defined for 9:16 only".to_string(),
            );
        }
    }

    fn check_reading_speed(&mut self, i: usize) {
        let node = self.infos[i].node;
        // Visible time is never counted as less than one frame.
        let floor = self.frame_seconds();
        let seconds =
            |ticks: i64| (ticks as f64 / fastframes_doc::TICKS_PER_SECOND as f64).max(floor);
        let mut worst: Option<Worst<f64>> = None;
        match &node.kind {
            SKind::Text(t) => {
                let rate = graphemes(&t.text) as f64 / seconds(node.end.0 - node.start.0);
                Worst::offer(&mut worst, rate, self.settled(node), None, rate);
            }
            SKind::Captions(c) => {
                for (k, cue) in c.cues.iter().enumerate() {
                    let rate = graphemes(&cue.text) as f64 / seconds(cue.end.0 - cue.start.0);
                    let frame = self.cue_frame(node, cue.start, cue.end);
                    Worst::offer(&mut worst, rate, frame, Some(k), rate);
                }
            }
            _ => {}
        }
        let Some(w) = worst else { return };
        if w.value <= MAX_GRAPHEMES_PER_SECOND {
            return;
        }
        let what = match w.cue {
            Some(k) => format!("cue {k} of captions \"{}\"", node.id),
            None => format!("text \"{}\"", node.id),
        };
        let msg = format!(
            "{what} shows {:.1} non-space characters per second; readers manage about {:.0}.",
            w.value, MAX_GRAPHEMES_PER_SECOND
        );
        let next = vec![
            "Show it for longer or shorten the text.".to_string(),
            "For captions, split the cue into shorter ones.".to_string(),
        ];
        let d = self.diag(
            "reading_speed",
            Category::Legibility,
            node,
            w.frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    // --- repeat_too_heavy -----------------------------------------------------------------

    /// The nodes inside repeat `i` that draw a layer of their own in every
    /// copy (effects) or blur what is under them (a backdrop).
    fn layered_inside(&self, i: usize) -> Vec<usize> {
        let rp = self.infos[i].node;
        (0..self.infos.len())
            .filter(|&j| {
                let n = self.infos[j].node;
                (!n.common.effects.is_empty() || n.common.backdrop.is_some())
                    && self.infos[j].ancestors.iter().any(|a| std::ptr::eq(*a, rp))
            })
            .collect()
    }

    /// `repeat_too_heavy`: the copies of a repeat draw so many pixels of
    /// effect layers and backdrops that one frame takes about a second or
    /// more. Each copy of a node with effects is a layer of its own, as
    /// large as the node plus the reach of its effects (up to 750 px past
    /// the canvas), and is recomputed every frame.
    fn check_repeat_cost(&mut self, i: usize, frame: u64, view: &FrameView) {
        let node = self.infos[i].node;
        let inside = self.layered_inside(i);
        let (w, h) = self.canvas();
        let bound = crate::effects::MAX_EFFECT_SPREAD;
        let (mut pixels, mut copies) = (0.0f64, 0usize);
        let mut heaviest: Option<(f64, &str)> = None;
        for &j in &inside {
            let id = self.infos[j].node.id.as_str();
            let mut own = 0.0f64;
            for &idx in view.boxes_of(id) {
                let b = &view.boxes[idx];
                if !b.visible {
                    continue;
                }
                let r = b.effects_reach;
                let x0 = (b.bounds[0] - r).max(-bound);
                let y0 = (b.bounds[1] - r).max(-bound);
                let x1 = (b.bounds[2] + r).min(w + bound);
                let y1 = (b.bounds[3] + r).min(h + bound);
                own += f64::from((x1 - x0).max(0.0)) * f64::from((y1 - y0).max(0.0));
                copies += 1;
            }
            pixels += own;
            if heaviest.is_none_or(|(p, _)| own > p) {
                heaviest = Some((own, id));
            }
        }
        if pixels.is_nan() || pixels <= HEAVY_LAYER_PIXELS {
            return;
        }
        let Some((_, worst)) = heaviest else {
            return;
        };
        let msg = format!(
            "Repeat \"{}\" draws {copies} copies of nodes with effects or a backdrop (\"{worst}\" the most): about {} million pixels of effect layers every frame, which takes about {} s per frame or more to render.",
            node.id,
            (pixels / 1e6).round(),
            ((pixels / HEAVY_LAYER_PIXELS).max(1.0)).round(),
        );
        let next = vec![
            "Use fewer copies, make the children with effects smaller, or put the effect on the repeat itself so that all copies share one layer.".to_string(),
        ];
        let d = self.diag(
            "repeat_too_heavy",
            Category::Layout,
            node,
            frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    // --- blend_in_transition --------------------------------------------------------------

    /// `blend_in_transition`: while a transition runs, every clip of its
    /// track is drawn into one layer first, so a `backdrop` or a `blend`
    /// mode on that track sees nothing below the track. Reported once per
    /// node, for the first transition it is on screen during.
    fn check_blend_in_transition(&mut self, i: usize) {
        let node = self.infos[i].node;
        let blend = node.common.blend != fastframes_doc::Blend::Normal;
        let backdrop = node.common.backdrop.is_some();
        if !blend && !backdrop {
            return;
        }
        let Some(&(from, to)) = self.infos[i]
            .windows
            .iter()
            .filter(|&&(a, b)| a < node.end.0 && b > node.start.0)
            .min()
        else {
            return;
        };
        // The clip whose incoming transition this window is.
        let clip = self.infos[i].ancestors.first().copied().unwrap_or(node);
        let incoming = self
            .scene
            .tracks
            .iter()
            .find(|tr| tr.nodes.iter().any(|n| std::ptr::eq(n, clip)))
            .and_then(|tr| {
                tr.nodes.iter().find(|n| {
                    n.start.0 == from
                        && n.transition
                            .as_ref()
                            .is_some_and(|t| n.start.0.saturating_add(t.dur.0) == to)
                })
            });
        let Some(incoming) = incoming else {
            return;
        };
        let what = match (blend, backdrop) {
            (true, true) => format!(
                "{} `{}` blend and a `backdrop`",
                article(blend_name(node.common.blend).as_str()),
                blend_name(node.common.blend)
            ),
            (true, false) => {
                let name = blend_name(node.common.blend);
                format!("{} `{name}` blend", article(&name))
            }
            _ => "a `backdrop`".to_string(),
        };
        let start = from.max(node.start.0);
        let frame = self.frame_ceil(start);
        let secs = |t: i64| t as f64 / fastframes_doc::TICKS_PER_SECOND as f64;
        let msg = format!(
            "{} \"{}\" has {what} on a track with a transition: while the transition into \"{}\" runs from {:.2} s to {:.2} s, every clip of the track is drawn into one layer first, so it sees nothing below the track.",
            kind_label(node),
            node.id,
            incoming.id,
            secs(from),
            secs(to),
        );
        let next = vec![
            "Move the node to another track, above or below the one with the transition."
                .to_string(),
        ];
        let d = self.diag(
            "blend_in_transition",
            Category::Animation,
            node,
            frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    // --- wiggle_aliases -------------------------------------------------------------------

    /// A wiggle faster than half the frame rate: its noise passes through the
    /// base value at every whole cycle, so the frames sample it too sparsely
    /// and it freezes or strobes instead of shaking.
    fn check_wiggle_aliases(&mut self, i: usize) {
        let node = self.infos[i].node;
        let fps = self.fps.num as f64 / self.fps.den as f64;
        let half = fps / 2.0;
        let Some((a, w)) = node
            .common
            .anims
            .iter()
            .filter_map(|a| Some((a, a.wiggle.as_ref()?)))
            .filter(|(_, w)| w.freq > half)
            .max_by(|(_, a), (_, b)| a.freq.total_cmp(&b.freq))
        else {
            return;
        };
        let num = |v: f64| format!("{}", (v * 1000.0).round() / 1000.0);
        let msg = format!(
            "{} \"{}\" wiggles `{}` {} times per second at {} fps; above {} the frames catch the shake too rarely, so it freezes or flickers instead.",
            kind_label(node),
            node.id,
            a.prop.name(),
            // In full, so that it never reads the same as the limit.
            w.freq,
            num(fps),
            num(half)
        );
        let next = vec![format!(
            "Use a freq of at most {} at {} fps.",
            num(half),
            num(fps)
        )];
        let frame = self.frame_ceil(node.start.0.saturating_add(w.start.0));
        let d = self.diag(
            "wiggle_aliases",
            Category::Animation,
            node,
            frame,
            msg,
            next,
            None,
        );
        self.push(d);
    }

    // --- text_overlap -------------------------------------------------------------------

    /// Finds the overlapping pairs of text at `frame` where at least one of
    /// the two is sampled here. Boxes are swept along x so that the cost
    /// follows the number of x-overlapping pairs rather than all pairs.
    fn overlaps_at(&mut self, frame: u64, view: &FrameView, sampled: &BTreeSet<usize>) {
        let mut live: Vec<(usize, [f32; 4], &str)> = view
            .boxes
            .iter()
            .filter(|b| b.visible)
            .filter_map(|b| {
                let tb = b.text.as_ref()?;
                Some((*self.by_id.get(base_id(&b.id))?, tb.content, b.id.as_str()))
            })
            .collect();
        live.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        let t = frame_time(self.fps, frame);
        for a in 0..live.len() {
            let (na, ca, ida) = live[a];
            for &(nb, cb, idb) in &live[a + 1..] {
                // Sorted by left edge: nothing further right can overlap.
                if cb[0] >= ca[2] - OVERLAP_PX {
                    break;
                }
                let ox = ca[2].min(cb[2]) - ca[0].max(cb[0]);
                let oy = ca[3].min(cb[3]) - ca[1].max(cb[1]);
                if !(ox > OVERLAP_PX && oy > OVERLAP_PX) {
                    continue;
                }
                if !(sampled.contains(&na) || sampled.contains(&nb)) {
                    continue;
                }
                let (x, y) = (self.infos[na].node, self.infos[nb].node);
                if self.in_transition(na, t) || self.in_transition(nb, t) || na == nb {
                    continue;
                }
                if self.other_copies(na, ida, nb, idb) {
                    continue;
                }
                let key = if x.id < y.id {
                    (x.id.clone(), y.id.clone())
                } else {
                    (y.id.clone(), x.id.clone())
                };
                self.overlaps.entry(key).or_insert(frame);
            }
        }
    }

    /// Whether boxes `ida` of node `na` and `idb` of node `nb` belong to
    /// different copies of a repeat both nodes are inside: copies are
    /// placed on purpose and may overlap.
    fn other_copies(&self, na: usize, ida: &str, nb: usize, idb: &str) -> bool {
        let repeats = |i: usize| {
            self.infos[i]
                .ancestors
                .iter()
                .filter(|g| matches!(g.kind, SKind::Repeat(_)))
                .map(|g| g.id.as_str())
                .collect::<Vec<_>>()
        };
        let (ra, rb) = (repeats(na), repeats(nb));
        // Repeats nest, so the ones both are inside are a common prefix, and
        // the copy suffixes list copies outermost first.
        let shared = ra.iter().zip(&rb).take_while(|(a, b)| a == b).count();
        copy_path(ida)
            .zip(copy_path(idb))
            .take(shared)
            .any(|(a, b)| a != b)
    }

    fn emit_overlaps(&mut self) {
        for ((first, second), frame) in std::mem::take(&mut self.overlaps) {
            let Some(&i) = self.by_id.get(first.as_str()) else {
                continue;
            };
            let node = self.infos[i].node;
            let msg = format!(
                "{} \"{first}\" overlaps text \"{second}\" at {:.2}s.",
                kind_label(node),
                self.seconds(frame)
            );
            let next = vec![
                format!("Move \"{first}\" or \"{second}\" so that their text no longer overlaps."),
                "If they should not be visible together, change their timing so that one ends before the other starts.".to_string(),
            ];
            let d = self.diag(
                "text_overlap",
                Category::Layout,
                node,
                frame,
                msg,
                next,
                None,
            );
            self.push(d);
        }
    }
}

// --- Helpers -----------------------------------------------------------------------------

/// The `next` line that goes with a fix, or explains why there is none.
fn fix_note(fix: &Fix) -> Option<String> {
    if fix.commands.is_some() {
        Some("Apply the suggested fix to move box.x and box.y inside.".to_string())
    } else if fix.too_large {
        Some(
            "The node is larger than the canvas on at least one axis, so no position fits it; reduce its box size or text size."
                .to_string(),
        )
    } else {
        None
    }
}

/// Whether any animation moves, scales or rotates the node.
fn moves(anims: &[SAnim]) -> bool {
    anims.iter().any(|a| {
        matches!(
            a.prop,
            Prop::BoxX
                | Prop::BoxY
                | Prop::BoxW
                | Prop::BoxH
                | Prop::TransformTranslateX
                | Prop::TransformTranslateY
                | Prop::TransformScale
                | Prop::TransformScaleX
                | Prop::TransformScaleY
                | Prop::TransformRotate
        )
    })
}

/// Graphemes that are not whitespace.
fn graphemes(text: &str) -> usize {
    text.graphemes(true)
        .filter(|g| !g.chars().all(char::is_whitespace))
        .count()
}

/// The main axis of a stack: 0 (width) in a row, 1 (height) in a column.
fn main_axis(st: &fastframes_doc::SStack) -> usize {
    match st.direction {
        StackDirection::Row => 0,
        StackDirection::Column => 1,
    }
}

/// Whether the node's own box gives it a size on `axis`, static or animated.
fn node_has_box(node: &fastframes_doc::SNode, axis: usize) -> bool {
    let (v, prop) = if axis == 0 {
        (node.common.boxx.w, Prop::BoxW)
    } else {
        (node.common.boxx.h, Prop::BoxH)
    };
    v.is_some()
        || node
            .common
            .anims
            .iter()
            .any(|a| a.prop == prop && a.animates())
}

/// Whether something other than its children decides the size of `node` on
/// `axis`: its own box, or a stack around it that stretches it along that
/// axis and whose own size there is decided the same way. A stack sized by
/// its content decides nothing.
fn definite(
    node: &fastframes_doc::SNode,
    ancestors: &[&fastframes_doc::SNode],
    axis: usize,
) -> bool {
    if node_has_box(node, axis) {
        return true;
    }
    let Some((parent, rest)) = ancestors.split_last() else {
        return false;
    };
    let SKind::Stack(ps) = &parent.kind else {
        return false;
    };
    let cross = 1 - main_axis(ps);
    ps.align == fastframes_doc::StackAlign::Stretch && cross == axis && definite(parent, rest, axis)
}

/// Scene seconds from the earliest start to the latest end of the size and
/// gap wiggles running at `t` in `stack` and what it lays out.
fn size_wiggles(stack: &fastframes_doc::SNode, t: fastframes_doc::Ticks) -> Option<(f64, f64)> {
    fn walk(n: &fastframes_doc::SNode, t: i64, out: &mut Vec<(i64, i64)>) {
        for a in &n.common.anims {
            if matches!(a.prop, Prop::BoxW | Prop::BoxH | Prop::Size | Prop::Gap) {
                if let Some(w) = &a.wiggle {
                    let from = n.start.0.saturating_add(w.start.0);
                    let to = from.saturating_add(w.dur.0);
                    if from <= t && t < to {
                        out.push((from, to));
                    }
                }
            }
        }
        if let SKind::Stack(st) = &n.kind {
            for c in &st.children {
                walk(c, t, out);
            }
        }
    }
    let mut spans = Vec::new();
    walk(stack, t.0, &mut spans);
    let secs = |v: i64| v as f64 / fastframes_doc::TICKS_PER_SECOND as f64;
    spans
        .into_iter()
        .map(|(a, z)| (secs(a), secs(z)))
        .reduce(|(a0, z0), (a1, z1)| (a0.min(a1), z0.max(z1)))
}

/// The size on `axis` the stacks `ancestors` give a node at `t` when each
/// one's own `box.w` or `box.h` wiggle is at the peak that makes it
/// smallest: the inner size (minus padding) of a parent that stretches it
/// along `axis`, whose own size there is its box or, in turn, given by its
/// parent. `None` when no such chain gives it a size (see [`definite`]).
fn worst_given(
    ancestors: &[&fastframes_doc::SNode],
    axis: usize,
    t: fastframes_doc::Ticks,
) -> Option<f32> {
    let (parent, rest) = ancestors.split_last()?;
    let SKind::Stack(ps) = &parent.kind else {
        return None;
    };
    if ps.align != fastframes_doc::StackAlign::Stretch || 1 - main_axis(ps) != axis {
        return None;
    }
    let size = if node_has_box(parent, axis) {
        crate::stack::box_size(parent, t, crate::stack::Sizes::Worst, [false; 2])[axis]?
    } else {
        worst_given(rest, axis, t)?
    };
    let [top, right, bottom, left] = ps.padding;
    let pad = if axis == 0 {
        left + right
    } else {
        top + bottom
    };
    Some((size - pad).max(0.0))
}

/// Scene seconds from the earliest start to the latest end of the `box.w`
/// and `box.h` wiggles of `ancestors` running at `t`.
fn chain_wiggles(
    ancestors: &[&fastframes_doc::SNode],
    t: fastframes_doc::Ticks,
) -> Option<(f64, f64)> {
    let secs = |v: i64| v as f64 / fastframes_doc::TICKS_PER_SECOND as f64;
    ancestors
        .iter()
        .flat_map(|n| {
            n.common
                .anims
                .iter()
                .filter(|a| matches!(a.prop, Prop::BoxW | Prop::BoxH))
                .filter_map(|a| a.wiggle.as_ref())
                .map(move |w| {
                    let from = n.start.0.saturating_add(w.start.0);
                    (from, from.saturating_add(w.dur.0))
                })
        })
        .filter(|&(a, z)| a <= t.0 && t.0 < z)
        .map(|(a, z)| (secs(a), secs(z)))
        .reduce(|(a0, z0), (a1, z1)| (a0.min(a1), z0.max(z1)))
}

/// Scene seconds from the earliest start to the latest end of the wiggles
/// running at `t` that can move `node`: its own, those of its `ancestors`,
/// and the size wiggles of everything a stack among them lays out.
fn moving_wiggles(
    node: &fastframes_doc::SNode,
    ancestors: &[&fastframes_doc::SNode],
    t: fastframes_doc::Ticks,
) -> Option<(f64, f64)> {
    fn spans(n: &fastframes_doc::SNode, sizes_only: bool, out: &mut Vec<(i64, i64)>) {
        for a in &n.common.anims {
            let size = matches!(a.prop, Prop::BoxW | Prop::BoxH | Prop::Size | Prop::Gap);
            if let Some(w) = &a.wiggle {
                if size || !sizes_only {
                    let from = n.start.0.saturating_add(w.start.0);
                    out.push((from, from.saturating_add(w.dur.0)));
                }
            }
        }
    }
    fn tree(n: &fastframes_doc::SNode, out: &mut Vec<(i64, i64)>) {
        spans(n, true, out);
        if let SKind::Stack(st) = &n.kind {
            for c in &st.children {
                tree(c, out);
            }
        }
    }
    let mut all = Vec::new();
    spans(node, false, &mut all);
    for a in ancestors {
        spans(a, false, &mut all);
        if let SKind::Stack(st) = &a.kind {
            for c in &st.children {
                tree(c, &mut all);
            }
        }
    }
    let secs = |v: i64| v as f64 / fastframes_doc::TICKS_PER_SECOND as f64;
    all.into_iter()
        .filter(|&(a, z)| a <= t.0 && t.0 < z)
        .map(|(a, z)| (secs(a), secs(z)))
        .reduce(|(a0, z0), (a1, z1)| (a0.min(a1), z0.max(z1)))
}

/// Frames sampled over an html node's life for `html_size_changes`.
const HTML_SIZE_SAMPLES: u64 = 16;

impl Cx<'_> {
    /// `html_size_changes`: an html node without a `viewport` is captured at
    /// its box size at its start; when the laid-out box (animated, or given
    /// by a stack) has another size later, the capture is stretched. Nodes
    /// inside a repeat are left out (their copies run at times of their own).
    pub(super) fn check_html_sizes(&mut self) {
        let mut plan: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for i in 0..self.infos.len() {
            let info = &self.infos[i];
            let SKind::Html(h) = &info.node.kind else {
                continue;
            };
            let in_repeat = info
                .ancestors
                .iter()
                .any(|a| matches!(a.kind, SKind::Repeat(_)));
            if h.viewport.is_some() || in_repeat {
                continue;
            }
            let (first, last) = (self.first_frame(info.node), self.last_frame(info.node));
            for k in 0..=HTML_SIZE_SAMPLES {
                let f = first + (last - first) * k / HTML_SIZE_SAMPLES;
                let list = plan.entry(f).or_default();
                if !list.contains(&i) {
                    list.push(i);
                }
            }
        }
        // Per node: the size at its first frame, and the most different one.
        type Seen = ([f32; 2], Option<([f32; 2], u64)>);
        let mut seen: BTreeMap<usize, Seen> = BTreeMap::new();
        for (frame, nodes) in plan {
            let (boxes, facts) = self.renderer.layout_facts_at(frame);
            for i in nodes {
                let id = &self.infos[i].node.id;
                let Some(size) = boxes
                    .iter()
                    .position(|b| &b.id == id)
                    .and_then(|b| facts.get(b))
                    .map(|f| f.size)
                else {
                    continue;
                };
                let entry = seen.entry(i).or_insert((size, None));
                let start = entry.0;
                let off = |s: [f32; 2]| (s[0] - start[0]).abs().max((s[1] - start[1]).abs());
                if off(size) > 0.5 && entry.1.is_none_or(|(s, _)| off(size) > off(s)) {
                    entry.1 = Some((size, frame));
                }
            }
        }
        for (i, (start, other)) in seen {
            let Some((size, frame)) = other else {
                continue;
            };
            let node = self.infos[i].node;
            let wh = |s: [f32; 2]| format!("{}x{}", s[0].round(), s[1].round());
            let d = self.diag(
                "html_size_changes",
                Category::Layout,
                node,
                frame,
                format!(
                    "The box of html node \"{}\" is {} at its start but {} at {:.2}s; the page is laid out once at its start size and its capture is stretched to the box.",
                    node.id,
                    wh(start),
                    wh(size),
                    self.seconds(frame)
                ),
                vec![
                    format!(
                        "Set `viewport` on \"{}\" to the size the page should be laid out at.",
                        node.id
                    ),
                    "Or keep its box the same size for its whole life.".to_string(),
                ],
                None,
            );
            self.push(d);
        }
    }
}

/// "an" before a word that starts with a vowel sound, else "a".
fn article(word: &str) -> &'static str {
    if word.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    }
}

/// The name of `blend` as written in a document.
fn blend_name(blend: fastframes_doc::Blend) -> String {
    serde_json::to_value(blend)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Pixels of effect layers that take about a second to draw on one core:
/// blurring a layer costs roughly 11 to 19 ns per pixel whatever the
/// radius (measured on full-canvas copies at radius 5 to 200).
const HEAVY_LAYER_PIXELS: f64 = 60_000_000.0;

/// How far a wiggle can carry `b` to the left, up, to the right and down:
/// its reach on each axis plus the one-sided shift from wrapping stacks.
fn wiggle_sides(b: &NodeBox) -> [f32; 4] {
    let [rx, ry] = b.wiggle_reach;
    let [l, u, r, d] = b.wiggle_shift;
    [rx + l, ry + u, rx + r, ry + d]
}
