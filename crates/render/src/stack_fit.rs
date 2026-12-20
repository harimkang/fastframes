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
    Ticks, TICKS_PER_SECOND,
};

use super::{
    check_colors, checks_frames, dynamic_overflow, dynamic_samples, fit_text, node_runs, Diags,
    Fitted, Prepared, Sample, TextEngine, PER_SEGMENT,
};
use crate::layout::{frame_time, is_active};
use crate::stack::{arrange_with, box_size, fixed_size, Sizes};

/// Animated values that change the size of something in a stack.
const LAYOUT_PROPS: [Prop; 4] = [Prop::BoxW, Prop::BoxH, Prop::Size, Prop::Gap];

/// Most times one outermost stack is laid out at to find the widths of the
/// text it stretches. A stack with many children that come and go, or
/// that animates for long, has more; they are thinned evenly, and the text
/// it checks gets a `skipped` note saying how many frames were checked.
const MAX_STACK_SAMPLES: usize = 10 * PER_SEGMENT as usize;

/// Most widths the stretched text of one outermost stack is checked at, all
/// texts together. Each checked text gets an even share (but at least
/// [`MIN_TEXT_CHECKS`]), spread evenly over its sampled times.
const MAX_STACK_CHECKS: usize = 8192;

/// Fewest widths a checked stretched text is checked at when its stack has
/// more than [`MAX_STACK_CHECKS`] to check.
const MIN_TEXT_CHECKS: usize = 16;

/// Where the widths of the stretched text of one outermost stack are taken.
struct Times {
    /// Scene times, sorted.
    times: Vec<Ticks>,
    /// Between two sampled times the widths may differ from both: sizes
    /// animate, or times were thinned to [`MAX_STACK_SAMPLES`].
    partial: bool,
}

/// The width a stretched text gets at one sampled time.
#[derive(Clone, Copy, Debug)]
struct Width {
    t: Ticks,
    /// As drawn.
    exact: f32,
    /// Without the wiggles of the stack and what it lays out.
    base: f32,
    /// With those wiggles at their full amplitude, the narrowest it can be.
    worst: f32,
    /// Scene seconds from the earliest start to the latest end of the size
    /// wiggles running in the stack then.
    window: Option<(f64, f64)>,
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
    let mut widths: BTreeMap<&str, Vec<Width>> = BTreeMap::new();
    // Each stretched text, whether its widths may be missing some frames,
    // and how many widths it is checked at, at most.
    let mut nodes: Vec<(&SNode, bool, usize)> = Vec::new();
    for root in roots {
        let mut tree = Vec::new();
        stack_tree(root, root.start.0, &mut tree);
        let stretched: Vec<(&SNode, i64)> = tree
            .iter()
            .copied()
            .filter(|(n, _)| engine.deferred.contains(&n.id))
            .collect();
        if stretched.is_empty() {
            continue;
        }
        let tree: Vec<&SNode> = tree.iter().map(|(n, _)| *n).collect();
        // Text that is checked needs every sampled width; the rest only the
        // width it first appears with.
        let checked: Vec<&SNode> = stretched
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| matches!(&n.kind, SKind::Text(t) if t.props.overflow != Overflow::Visible))
            .collect();
        let mut times = if checked.is_empty() {
            Times {
                times: Vec::new(),
                partial: false,
            }
        } else {
            sample_times(root, &tree, &checked, fps)
        };
        times
            .times
            .extend(stretched.iter().map(|(_, first)| Ticks(*first)));
        times.times.sort_unstable();
        times.times.dedup();
        let wiggles: Vec<&SNode> = tree
            .iter()
            .copied()
            .filter(|n| {
                n.common
                    .anims
                    .iter()
                    .any(|a| LAYOUT_PROPS.contains(&a.prop) && a.wiggle.is_some())
            })
            .collect();
        for &t in &times.times {
            let mut at: BTreeMap<&str, [f32; 3]> = BTreeMap::new();
            let modes: &[Sizes] = if wiggles.is_empty() {
                &[Sizes::Exact]
            } else {
                &[Sizes::Exact, Sizes::Base, Sizes::Worst]
            };
            for (k, &how) in modes.iter().enumerate() {
                let fixed = match how {
                    Sizes::Exact => fixed_size(root, t, None),
                    _ => box_size(root, t, how, [false; 2]),
                };
                collect(root, t, engine, fixed, how, &mut |id, w| {
                    let e = at.entry(id).or_insert([w; 3]);
                    for v in &mut e[k..] {
                        *v = w;
                    }
                });
            }
            let window = wiggle_window(&wiggles, t);
            for (id, [exact, base, worst]) in at {
                widths.entry(id).or_default().push(Width {
                    t,
                    exact,
                    base,
                    worst,
                    window,
                });
            }
        }
        let share = (MAX_STACK_CHECKS / checked.len().max(1)).max(MIN_TEXT_CHECKS);
        nodes.extend(stretched.iter().map(|(n, _)| (*n, times.partial, share)));
    }
    engine.deferred.clear();
    for (node, partial, share) in nodes {
        if let Some(list) = widths.get(node.id.as_str()) {
            let list = thin(list, share);
            let partial = partial || list.len() < widths[node.id.as_str()].len();
            refit(engine, node, &list, partial, fps, diags, skipped);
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

/// At most `n` of `list`, spread evenly, the first and last kept.
fn thin(list: &[Width], n: usize) -> Vec<Width> {
    let len = list.len();
    if len <= n || n < 2 {
        return list.to_vec();
    }
    (0..n).map(|i| list[i * (len - 1) / (n - 1)]).collect()
}

/// The scene seconds from the earliest start to the latest end of the
/// size wiggles of `nodes` running at `t`.
fn wiggle_window(nodes: &[&SNode], t: Ticks) -> Option<(f64, f64)> {
    let secs = |v: i64| v as f64 / TICKS_PER_SECOND as f64;
    nodes
        .iter()
        .flat_map(|n| {
            n.common
                .anims
                .iter()
                .filter(|a| LAYOUT_PROPS.contains(&a.prop))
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

/// `n` and everything a stack lays out under it (its children, and those
/// of the stacks among them), each with the first time it can be on screen:
/// its start, but not before the stacks around it start (`from`).
fn stack_tree<'a>(n: &'a SNode, from: i64, out: &mut Vec<(&'a SNode, i64)>) {
    let first = from.max(n.start.0);
    out.push((n, first));
    if let SKind::Stack(st) = &n.kind {
        for c in &st.children {
            stack_tree(c, first, out);
        }
    }
}

/// Scene times at which the layout of `root` can change: every start and
/// end of a node it lays out and every keyframe and wiggle of a size, and
/// between two of those the first frame, or up to [`PER_SEGMENT`] frames
/// when sizes animate. The times at which a stretched text with an animated
/// `size` or `box.h` is checked anyway are added. At most
/// [`MAX_STACK_SAMPLES`], thinned evenly.
fn sample_times(root: &SNode, tree: &[&SNode], checked: &[&SNode], fps: Fps) -> Times {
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
    for n in checked {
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
    let thinned = times.len() > MAX_STACK_SAMPLES;
    if thinned {
        let n = times.len();
        times = (0..MAX_STACK_SAMPLES)
            .map(|i| times[i * (n - 1) / (MAX_STACK_SAMPLES - 1)])
            .collect();
    }
    Times {
        times,
        partial: animated || thinned,
    }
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
/// scene time `t`, in nested stacks too, with sizes taken as `how` says.
fn collect<'a>(
    stack: &'a SNode,
    t: Ticks,
    engine: &TextEngine,
    fixed: [Option<f32>; 2],
    how: Sizes,
    out: &mut dyn FnMut(&'a str, f32),
) {
    let SKind::Stack(st) = &stack.kind else {
        return;
    };
    if !is_active(stack, t) {
        return;
    }
    let a = arrange_with(stack, t, engine, fixed, how);
    for (child, b) in st.children.iter().zip(&a.children) {
        let Some(b) = b else { continue };
        if let Some(w) = b.text_width {
            if engine.deferred.contains(&child.id) {
                out(&child.id, w);
            }
        }
        if matches!(child.kind, SKind::Stack(_)) {
            collect(child, t, engine, fixed_size(child, t, Some(b)), how, out);
        }
    }
}

/// Fits `node` at the first width it gets and checks it at every sampled
/// width (`widths`, by scene time), replacing its natural-width layout.
fn refit(
    engine: &mut TextEngine,
    node: &SNode,
    widths: &[Width],
    partial: bool,
    fps: Fps,
    diags: &mut Vec<Diagnostic>,
    skipped: &mut Vec<Skipped>,
) {
    let SKind::Text(text) = &node.kind else {
        return;
    };
    let props = &text.props;
    let Some(w0) = widths.first().map(|w| w.exact) else {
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
    let reach = engine.reach(&node.id);
    let d = Diags {
        node,
        reach: reach.clone(),
    };
    let h = node.common.boxx.h;
    let mut failed = false;
    let mut shrunk = None;
    let block = match fit_text(engine, runs, props, props.size, Some(w0), h, &reach) {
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
    let mut color_cost = 0.0;
    if !failed {
        // Images were decoded to find damaged ones when the node was first
        // prepared; the refit uses the same glyphs at the same sizes.
        let mut images = Vec::new();
        match check_colors(
            engine,
            &d,
            node,
            props,
            &texts,
            &blocks,
            dynamic,
            Some(w0),
            h,
            fps,
            diags,
            &mut images,
        ) {
            Some(c) => color_cost = c,
            None => failed = true,
        }
    }
    let animated_h = node
        .common
        .anims
        .iter()
        .any(|a| a.prop == Prop::BoxH && a.animates());
    let varies = widths
        .iter()
        .any(|w| w.exact.to_bits() != w0.to_bits() || w.worst.to_bits() != w0.to_bits());
    if !failed && checks_frames(props, dynamic || varies, animated_h) {
        let samples: Vec<Sample> = widths
            .iter()
            .map(|w| Sample {
                local: Ticks(w.t.0 - node.start.0),
                width: Some((w.worst, w.base)),
                window: w.window,
            })
            .collect();
        if let Some(diag) = dynamic_overflow(engine, node, props, &texts, h, &samples, &d) {
            diags.push(diag);
        } else if partial {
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
                        "checked at {checked} of {frames} frames while its stack changes size (every keyframe and up to {PER_SEGMENT} frames between two keyframes, at most {MAX_STACK_SAMPLES} times per stack and {MAX_STACK_CHECKS} checks of its text, spread evenly); an overflow between them may be missed"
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
            color_cost,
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
