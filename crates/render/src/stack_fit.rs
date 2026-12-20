//! Fitting text that a stack stretches to its width.
//!
//! Text in a column with `align: "stretch"` and no `box.w` of its own gets
//! its width from the stack. While nodes are prepared that width is not
//! known yet, so such text is first laid out at its natural width (which is
//! also what the stack measures it by). Once every node is prepared the
//! stacks can be laid out: this pass finds the width each stretched text
//! gets at every time that width may change, and fits and checks the text
//! there exactly like text with that `box.w`, so `text_overflow` and
//! `text_shrunk` come out the same.

use std::collections::BTreeMap;

use fastframes_doc::{
    Diagnostic, Fps, Overflow, Prop, SKind, SNode, Scene, Severity, Skipped, Target as DiagTarget,
    Ticks,
};

use super::{
    check_bitmaps, checks_frames, dynamic_overflow, dynamic_samples, fit_text, node_runs, Diags,
    Fitted, Prepared, TextEngine, PER_SEGMENT,
};
use crate::layout::{frame_time, is_active};
use crate::stack::{arrange, fixed_size};

/// Animated values that change the size of something in a stack.
const LAYOUT_PROPS: [Prop; 4] = [Prop::BoxW, Prop::BoxH, Prop::Size, Prop::Gap];

/// Where the widths of the stretched text of one outermost stack are taken.
struct Times {
    /// Scene times, sorted.
    times: Vec<Ticks>,
    /// Something in the stack animates its size, so between two sampled
    /// times the widths may differ from both.
    animated: bool,
}

pub(super) fn fit_stretched(
    engine: &mut TextEngine,
    scene: &Scene,
    diags: &mut Vec<Diagnostic>,
    skipped: &mut Vec<Skipped>,
) {
    if engine.deferred.is_empty() {
        return;
    }
    let fps = scene.canvas.fps;
    let mut roots = Vec::new();
    for track in &scene.tracks {
        for n in &track.nodes {
            find_roots(n, false, &mut roots);
        }
    }
    // The width of each stretched text at each sampled scene time.
    let mut widths: BTreeMap<&str, Vec<(Ticks, f32)>> = BTreeMap::new();
    let mut nodes: Vec<(&SNode, bool)> = Vec::new();
    for root in roots {
        let mut tree = Vec::new();
        stack_tree(root, &mut tree);
        let stretched: Vec<&SNode> = tree
            .iter()
            .copied()
            .filter(|n| engine.deferred.contains(&n.id))
            .collect();
        if stretched.is_empty() {
            continue;
        }
        let times = sample_times(root, &tree, &stretched, fps);
        for &t in &times.times {
            collect(root, t, engine, fixed_size(root, t, None), &mut |id, w| {
                widths.entry(id).or_default().push((t, w))
            });
        }
        nodes.extend(stretched.into_iter().map(|n| (n, times.animated)));
    }
    engine.deferred.clear();
    for (node, animated) in nodes {
        if let Some(list) = widths.get(node.id.as_str()) {
            refit(engine, node, list, animated, fps, diags, skipped);
        }
    }
    // The memo of natural sizes was filled while measuring; the sizes are
    // still right, but frames start from an empty memo.
    engine
        .naturals
        .get_mut()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// Stacks that are not themselves laid out by a stack, inside `n` (or `n`).
fn find_roots<'a>(n: &'a SNode, in_stack: bool, roots: &mut Vec<&'a SNode>) {
    let children: &[SNode] = match &n.kind {
        SKind::Stack(st) => {
            if !in_stack {
                roots.push(n);
            }
            &st.children
        }
        SKind::Group { children, .. } => children,
        SKind::Repeat(r) => &r.children,
        _ => &[],
    };
    let lays_out = matches!(n.kind, SKind::Stack(_));
    for c in children {
        find_roots(c, lays_out, roots);
    }
    if let Some(mask) = &n.common.mask {
        for m in &mask.nodes {
            find_roots(m, false, roots);
        }
    }
}

/// `n` and everything a stack lays out under it: its children, and those
/// of the stacks among them.
fn stack_tree<'a>(n: &'a SNode, out: &mut Vec<&'a SNode>) {
    out.push(n);
    if let SKind::Stack(st) = &n.kind {
        for c in &st.children {
            stack_tree(c, out);
        }
    }
}

/// Scene times at which the layout of `root` can change: every start and
/// end of a node it lays out and every keyframe of a size, and between two
/// of those the first frame, or up to [`PER_SEGMENT`] frames when sizes
/// animate. The times at which a stretched text with an animated `size` or
/// `box.h` is checked anyway are added.
fn sample_times(root: &SNode, tree: &[&SNode], stretched: &[&SNode], fps: Fps) -> Times {
    let (lo, hi) = (root.start.0, root.end.0);
    let mut breaks = vec![lo, hi];
    let mut animated = false;
    for n in tree {
        breaks.push(n.start.0);
        breaks.push(n.end.0);
        for a in &n.common.anims {
            if LAYOUT_PROPS.contains(&a.prop) && a.animates() {
                animated = true;
                breaks.extend(a.keys.iter().map(|k| n.start.0.saturating_add(k.t.0)));
                if let Some(w) = &a.wiggle {
                    let from = n.start.0.saturating_add(w.start.0);
                    breaks.extend([from, from.saturating_add(w.dur.0)]);
                }
            }
        }
    }
    breaks.retain(|t| (lo..=hi).contains(t));
    breaks.sort_unstable();
    breaks.dedup();
    let mut times: Vec<Ticks> = breaks
        .iter()
        .filter(|&&t| t < hi)
        .map(|&t| Ticks(t))
        .collect();
    times.extend(frames_between(
        &breaks,
        fps,
        if animated { PER_SEGMENT } else { 1 },
    ));
    for n in stretched {
        let own = n
            .common
            .anims
            .iter()
            .any(|a| matches!(a.prop, Prop::Size | Prop::BoxH) && a.animates());
        if own {
            let local = dynamic_samples(n, fps).times;
            times.extend(local.iter().map(|t| Ticks(n.start.0.saturating_add(t.0))));
        }
    }
    times.sort_unstable();
    times.dedup();
    Times { times, animated }
}

/// Between two neighbouring `breaks`, the first `per` frames shown, evenly
/// spaced (the first and last included) when there are more.
fn frames_between(breaks: &[i64], fps: Fps, per: u64) -> Vec<Ticks> {
    let mut times = Vec::new();
    if fps.num == 0 {
        return times;
    }
    let ft = |f: u64| frame_time(fps, f).0;
    // The first frame shown at or after scene time `t`.
    let first_at = |t: i64| {
        let mut f = fps.frame_of(Ticks(t.max(0)));
        while ft(f) < t {
            f += 1;
        }
        f
    };
    for pair in breaks.windows(2) {
        let (f0, f1) = (first_at(pair[0]), first_at(pair[1]));
        if f1 <= f0 {
            continue;
        }
        let n = f1 - f0;
        let picks = n.min(per.max(1));
        for j in 0..picks {
            let f = if picks == n {
                f0 + j
            } else {
                f0 + j * (n - 1) / (picks - 1).max(1)
            };
            times.push(Ticks(ft(f)));
        }
    }
    times
}

/// Calls `out` with the width of every deferred text `stack` stretches at
/// scene time `t`, in nested stacks too.
fn collect<'a>(
    stack: &'a SNode,
    t: Ticks,
    engine: &TextEngine,
    fixed: [Option<f32>; 2],
    out: &mut dyn FnMut(&'a str, f32),
) {
    let SKind::Stack(st) = &stack.kind else {
        return;
    };
    if !is_active(stack, t) {
        return;
    }
    let a = arrange(stack, t, engine, fixed);
    for (child, b) in st.children.iter().zip(&a.children) {
        let Some(b) = b else { continue };
        if let Some(w) = b.text_width {
            if engine.deferred.contains(&child.id) {
                out(&child.id, w);
            }
        }
        if matches!(child.kind, SKind::Stack(_)) {
            collect(child, t, engine, fixed_size(child, t, Some(b)), out);
        }
    }
}

/// Fits `node` at the first width it gets and checks it at every sampled
/// width (`widths`, by scene time), replacing its natural-width layout.
fn refit(
    engine: &mut TextEngine,
    node: &SNode,
    widths: &[(Ticks, f32)],
    animated: bool,
    fps: Fps,
    diags: &mut Vec<Diagnostic>,
    skipped: &mut Vec<Skipped>,
) {
    let SKind::Text(text) = &node.kind else {
        return;
    };
    let props = &text.props;
    let Some(&(_, w0)) = widths.first() else {
        return;
    };
    let Some(prep) = engine.nodes.get(&node.id) else {
        return;
    };
    let fonts = prep.fonts.clone();
    let natural = prep.natural.clone();
    let dynamic = prep.dynamic;
    let texts = node_runs(node, &fonts);
    let Some((field, runs)) = texts.first() else {
        return;
    };
    let d = Diags { node };
    let h = node.common.boxx.h;
    let mut failed = false;
    let mut shrunk = None;
    let block = match fit_text(engine, runs, props, props.size, Some(w0), h) {
        Fitted::Fits(b) => b,
        Fitted::Shrunk(b) => {
            shrunk = Some(b.size);
            b
        }
        Fitted::Overflows(b) => {
            if props.overflow != Overflow::Visible {
                failed = true;
                diags.push(d.overflow(props, &b, Some(w0), h, None));
            }
            b
        }
        Fitted::Failed(e) => {
            diags.push(d.text_error(&e, field));
            return;
        }
    };
    let blocks = vec![block];
    if !failed {
        if let Some(diag) = check_bitmaps(engine, node, &texts, &blocks) {
            failed = true;
            diags.push(diag);
        }
    }
    let animated_h = node
        .common
        .anims
        .iter()
        .any(|a| a.prop == Prop::BoxH && a.animates());
    let varies = widths.iter().any(|(_, w)| w.to_bits() != w0.to_bits());
    if !failed && checks_frames(props, dynamic || varies, animated_h) {
        let samples: Vec<(Ticks, Option<(f32, f32)>)> = widths
            .iter()
            .map(|&(t, w)| (Ticks(t.0 - node.start.0), Some((w, w))))
            .collect();
        if let Some(diag) = dynamic_overflow(engine, node, props, &texts, h, &samples, &d) {
            diags.push(diag);
        } else if animated {
            let frames = frames_on_screen(node, fps);
            let checked = (samples.len() as u64).min(frames);
            if checked < frames {
                skipped.push(Skipped {
                    check: "text_overflow".into(),
                    target: Some(DiagTarget {
                        kind: "node".into(),
                        id: node.id.clone(),
                    }),
                    reason: format!(
                        "checked at {checked} of {frames} frames while its stack changes size (every keyframe and up to {PER_SEGMENT} frames between two keyframes); an overflow between them may be missed"
                    ),
                });
            }
        }
    }
    if let Some(size) = shrunk {
        diags.push(d.make(
            "text_shrunk",
            Severity::Warning,
            "/size",
            format!(
                "text of \"{}\" was shrunk from {} px to {} px to fit its box",
                node.id, props.size, size
            ),
            vec!["Shorten the text or enlarge the box to keep the full size.".into()],
        ));
    }
    drop(texts);
    // Kept even when it does not fit: the document then has an error and is
    // not rendered, but `measure` still reports the width.
    engine.nodes.insert(
        node.id.clone(),
        Prepared {
            fonts,
            blocks,
            dynamic,
            width: Some(w0),
            natural,
        },
    );
}

/// Frames at which `node` is on screen.
fn frames_on_screen(node: &SNode, fps: Fps) -> u64 {
    if fps.num == 0 {
        return 0;
    }
    let ft = |f: u64| frame_time(fps, f).0;
    let first_at = |t: i64| {
        let mut f = fps.frame_of(Ticks(t.max(0)));
        while ft(f) < t {
            f += 1;
        }
        f
    };
    first_at(node.end.0).saturating_sub(first_at(node.start.0))
}
