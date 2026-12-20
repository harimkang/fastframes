//! Time resolution.
//!
//! Every node contributes two values, its start and its end, and every marker
//! one. Each value is either a constant, an offset from its parent's start, or
//! an offset from another value (an anchor). The values form a dependency
//! graph that is evaluated with Kahn's algorithm, so a long chain of anchors
//! costs no stack and a cycle is found as the values that never become ready.

use std::collections::{BTreeMap, VecDeque};

use crate::diag::{Diagnostic, Target};
use crate::model::{Node, Time};
use crate::schema::{child_pointer, error};
use crate::time::{parse_time_expr, Anchor, Fps, Ticks, TimeExpr};

use super::flatten::Entry;
use super::Loader;

pub(crate) struct Times {
    /// Absolute, frame-snapped. `None` when the value could not be resolved
    /// (an error has been reported).
    pub start: Vec<Option<Ticks>>,
    pub end: Vec<Option<Ticks>>,
    /// Source length of video and audio nodes, when the loader knows it.
    pub source: Vec<Option<Ticks>>,
}

/// Trim and speed of a video or audio node, in seconds.
pub(crate) struct MediaSpec<'a> {
    pub src: &'a str,
    pub trim_in: f64,
    pub trim_out: Option<f64>,
    pub speed: f64,
    pub kind: super::MediaKind,
}

pub(crate) fn media_spec(node: &Node) -> Option<MediaSpec<'_>> {
    let (src, trim, speed, kind) = match node {
        Node::Video(v) => (&v.src, &v.trim, v.speed, super::MediaKind::Video),
        Node::Audio(a) => (&a.src, &a.trim, a.speed, super::MediaKind::Audio),
        _ => return None,
    };
    Some(MediaSpec {
        src,
        trim_in: trim.as_ref().and_then(|t| t.in_).unwrap_or(0.0),
        trim_out: trim.as_ref().and_then(|t| t.out),
        speed: speed.unwrap_or(1.0),
        kind,
    })
}

#[derive(Clone, Debug)]
enum Res {
    Start(usize),
    End(usize),
    At(usize, f64),
    Marker(usize),
    /// A captions node's start plus a word time relative to it.
    Word(usize, Ticks),
}

#[derive(Clone, Debug)]
enum Rule {
    /// A setup error has been reported.
    Failed,
    Const(Ticks),
    /// The parent's start plus a local offset.
    Parent {
        parent: usize,
        local: Ticks,
    },
    Anchor {
        res: Res,
        offset: Ticks,
    },
    /// The node's own start plus a length.
    Len {
        node: usize,
        len: Ticks,
    },
}

enum Spec {
    Local(f64),
    Anchored(Anchor, f64),
}

fn spec(t: &Time) -> Result<Spec, String> {
    let local = |s: f64| {
        if s.is_finite() && (0.0..=super::MAX_SECONDS).contains(&s) {
            Ok(Spec::Local(s))
        } else {
            // `{:e}` keeps huge values short (1e308, not 309 digits).
            let shown = if s.abs() >= 1.0e9 {
                format!("{s:e}")
            } else {
                format!("{s}")
            };
            Err(format!(
                "{shown} is not a valid time; times are between 0 and {} seconds",
                super::MAX_SECONDS
            ))
        }
    };
    match t {
        Time::Seconds(s) => local(*s),
        Time::Expr(e) => match parse_time_expr(e)? {
            TimeExpr::Seconds(n) => local(n),
            TimeExpr::Anchored { anchor, offset } => {
                if offset.abs() > super::MAX_SECONDS {
                    return Err(format!(
                        "the offset {offset} is beyond +/-{} seconds",
                        super::MAX_SECONDS
                    ));
                }
                Ok(Spec::Anchored(anchor, offset))
            }
        },
    }
}

struct Setup<'a> {
    entries: &'a [Entry],
    ids: BTreeMap<&'a str, usize>,
    markers: Vec<(&'a str, &'a Time)>,
    marker_index: BTreeMap<&'a str, usize>,
    fps: Fps,
    diags: &'a mut Vec<Diagnostic>,
}

impl Setup<'_> {
    fn lookup(&self, e: Option<&Entry>, name: &str) -> Option<usize> {
        let prefix = e.map_or("", |e| e.scope_prefix.as_str());
        self.ids
            .get(format!("{prefix}{name}").as_str())
            .copied()
            .or_else(|| {
                if name == "self" {
                    e.and_then(|e| e.scope_owner)
                } else {
                    None
                }
            })
    }

    /// Turns an anchor into a dependency. `report` receives the failure.
    fn anchor(&self, a: &Anchor, e: Option<&Entry>) -> Result<Res, (&'static str, String, String)> {
        let node = |name: &str| {
            self.lookup(e, name).ok_or_else(|| {
                (
                    "unresolved_anchor",
                    match e {
                        Some(e) if e.scope_owner.is_some() => {
                            format!("no node \"{name}\" in component scope of \"{}\"", e.id)
                        }
                        _ => format!("no node with id \"{name}\""),
                    },
                    format!("Use the id of an existing node in `{name}.start`, `{name}.end`, ..."),
                )
            })
        };
        match a {
            Anchor::NodeStart(n) => Ok(Res::Start(node(n)?)),
            Anchor::NodeEnd(n) => Ok(Res::End(node(n)?)),
            Anchor::NodeAt(n, p) => Ok(Res::At(node(n)?, *p)),
            Anchor::Marker(m) => self
                .marker_index
                .get(m.as_str())
                .map(|j| Res::Marker(*j))
                .ok_or((
                    "unknown_marker",
                    format!("marker \"{m}\" is not defined"),
                    format!("Define \"{m}\" in `markers`."),
                )),
            Anchor::Word {
                node: n,
                text,
                occurrence,
                end,
            } => {
                let i = node(n)?;
                let entry = &self.entries[i];
                if !matches!(entry.node, Node::Captions(_)) {
                    return Err((
                        "unresolved_anchor",
                        format!("\"{n}\" is not a captions node, so it has no words"),
                        "Anchor words on a captions node.".to_string(),
                    ));
                }
                let found: Vec<_> = entry
                    .cues
                    .iter()
                    .flat_map(|c| c.words.iter().flatten())
                    .filter(|w| &w.text == text)
                    .collect();
                let pick = match (found.len(), occurrence) {
                    (0, _) => None,
                    (1, None) => Some(0),
                    (count, None) => {
                        return Err((
                            "ambiguous_word",
                            format!("the word \"{text}\" occurs {count} times in \"{n}\""),
                            format!(
                                "Say which one: word(\"{text}\", 1) to word(\"{text}\", {count})."
                            ),
                        ))
                    }
                    (count, Some(k)) => {
                        let k = *k as usize;
                        (k <= count).then(|| k - 1)
                    }
                };
                let Some(pick) = pick else {
                    return Err((
                        "word_not_found",
                        match occurrence {
                            Some(k) if !found.is_empty() => format!(
                                "the word \"{text}\" occurs only {} times in \"{n}\", not {k}",
                                found.len()
                            ),
                            _ => format!("the word \"{text}\" is not in the cues of \"{n}\""),
                        },
                        "Check the spelling against the cue words (matching is exact).".to_string(),
                    ));
                };
                let w = found[pick];
                let t = if *end { w.end } else { w.start };
                Ok(Res::Word(i, super::ticks(t)))
            }
        }
    }

    fn entry_error(&mut self, i: usize, code: &str, field: &str, message: String, next: String) {
        let d = self.entries[i].error(code, field, message, next);
        self.diags.push(d);
    }

    /// A rule for a time that is local to the parent or anchored.
    fn time_rule(&mut self, i: usize, t: &Time, field: &str) -> Rule {
        let e = &self.entries[i];
        match spec(t) {
            Err(why) => {
                self.entry_error(
                    i,
                    "invalid_time",
                    field,
                    format!("`{}` of \"{}\": {why}", &field[1..], e.id),
                    "Use seconds, or an expression such as \"a.end - 0.5\" or \"@marker\".".into(),
                );
                Rule::Failed
            }
            Ok(Spec::Local(s)) => {
                let local = super::ticks(s);
                match e.parent {
                    Some(p) => Rule::Parent { parent: p, local },
                    None => Rule::Const(self.fps.snap(local)),
                }
            }
            Ok(Spec::Anchored(a, off)) => match self.anchor(&a, Some(e)) {
                Ok(res) => Rule::Anchor {
                    res,
                    offset: super::ticks(off),
                },
                Err((code, message, next)) => {
                    self.entry_error(i, code, field, message, next);
                    Rule::Failed
                }
            },
        }
    }

    fn start_rule(&mut self, i: usize) -> Rule {
        match self.entries[i].common().at.clone() {
            None => match self.entries[i].parent {
                Some(p) => Rule::Parent {
                    parent: p,
                    local: Ticks(0),
                },
                None => Rule::Const(Ticks(0)),
            },
            Some(t) => self.time_rule(i, &t, "/at"),
        }
    }

    fn end_rule(&mut self, i: usize, source: Option<Ticks>) -> Rule {
        let common = self.entries[i].common().clone();
        match (&common.dur, &common.end) {
            (Some(_), Some(_)) => {
                self.entry_error(
                    i,
                    "duration_conflict",
                    "/end",
                    format!("\"{}\" has both `dur` and `end`", self.entries[i].id),
                    "Keep exactly one of `dur` and `end`.".into(),
                );
                Rule::Failed
            }
            (Some(dur), None) => {
                let secs = match spec(dur) {
                    Ok(Spec::Local(s)) => s,
                    Ok(Spec::Anchored(..)) => {
                        self.entry_error(
                            i,
                            "invalid_time",
                            "/dur",
                            "`dur` is a length, not an anchored time".into(),
                            "Use `end` for an anchored time, or give `dur` in seconds.".into(),
                        );
                        return Rule::Failed;
                    }
                    Err(why) => {
                        let (code, message) = match dur {
                            Time::Seconds(s) if s.is_finite() && *s <= 0.0 => (
                                "non_positive_duration",
                                format!(
                                    "`dur` of \"{}\" is {s}; it must be above zero",
                                    self.entries[i].id
                                ),
                            ),
                            _ => (
                                "invalid_time",
                                format!("`dur` of \"{}\": {why}", self.entries[i].id),
                            ),
                        };
                        self.entry_error(
                            i,
                            code,
                            "/dur",
                            message,
                            "Give `dur` a positive number of seconds.".into(),
                        );
                        return Rule::Failed;
                    }
                };
                if secs <= 0.0 {
                    self.entry_error(
                        i,
                        "non_positive_duration",
                        "/dur",
                        format!(
                            "`dur` of \"{}\" is {secs}; it must be above zero",
                            self.entries[i].id
                        ),
                        "Give `dur` a positive number of seconds.".into(),
                    );
                    return Rule::Failed;
                }
                Rule::Len {
                    node: i,
                    len: super::ticks(secs),
                }
            }
            (None, Some(end)) => self.time_rule(i, &end.clone(), "/end"),
            (None, None) => {
                if let Some(m) = media_spec(&self.entries[i].node) {
                    if source == Some(Ticks(0)) {
                        // reported once, with the media itself
                        return Rule::Failed;
                    }
                    if m.trim_out.is_none() && source.is_none() {
                        self.entry_error(
                            i,
                            "missing_duration",
                            "",
                            format!(
                                "\"{}\" has no `dur`, `end` or `trim.out`, and the length of \"{}\" is unknown",
                                self.entries[i].id, m.src
                            ),
                            "Add `dur`, `end` or `trim.out`.".into(),
                        );
                        return Rule::Failed;
                    }
                    let out = m.trim_out.or(source.map(Ticks::seconds)).unwrap_or(0.0);
                    let len = (out - m.trim_in) / m.speed;
                    if !len.is_finite() {
                        self.entry_error(
                            i,
                            "invalid_value",
                            "/speed",
                            format!(
                                "speed {} makes \"{}\" last longer than any representable time",
                                m.speed, self.entries[i].id
                            ),
                            "Use a speed that gives a sensible clip length.".into(),
                        );
                        return Rule::Failed;
                    }
                    // Bad trims and speeds are reported with the node's properties.
                    if !(len.is_finite() && len > 0.0 && m.speed > 0.0) {
                        return Rule::Failed;
                    }
                    return Rule::Len {
                        node: i,
                        len: super::ticks(len),
                    };
                }
                self.entry_error(
                    i,
                    "missing_duration",
                    "",
                    format!("\"{}\" has neither `dur` nor `end`", self.entries[i].id),
                    "Add `dur` (seconds) or `end` (time).".into(),
                );
                Rule::Failed
            }
        }
    }

    fn marker_rule(&mut self, j: usize) -> Rule {
        let (name, time) = self.markers[j];
        let fail = |this: &mut Self, code: &str, message: String, next: String| {
            let mut d = error(code, child_pointer("/markers", name), message, vec![next]);
            d.target = Some(Target {
                kind: "marker".into(),
                id: name.to_string(),
            });
            this.diags.push(d);
            Rule::Failed
        };
        match spec(time) {
            Err(why) => fail(
                self,
                "invalid_time",
                format!("marker \"{name}\": {why}"),
                "Use seconds or an expression such as \"a.end\".".into(),
            ),
            Ok(Spec::Local(s)) => Rule::Const(self.fps.snap(super::ticks(s))),
            Ok(Spec::Anchored(a, off)) => match self.anchor(&a, None) {
                Ok(res) => Rule::Anchor {
                    res,
                    offset: super::ticks(off),
                },
                Err((code, message, next)) => {
                    fail(self, code, format!("marker \"{name}\": {message}"), next)
                }
            },
        }
    }
}

fn deps(rule: &Rule, n: usize) -> Vec<usize> {
    match rule {
        Rule::Failed | Rule::Const(_) => Vec::new(),
        Rule::Parent { parent, .. } => vec![2 * parent],
        Rule::Len { node, .. } => vec![2 * node],
        Rule::Anchor { res, .. } => match res {
            Res::Start(i) | Res::Word(i, _) => vec![2 * i],
            Res::End(i) => vec![2 * i + 1],
            Res::At(i, _) => vec![2 * i, 2 * i + 1],
            Res::Marker(j) => vec![2 * n + j],
        },
    }
}

/// Beyond this many ticks (about 1.6e10 s) saturating keeps snapping exact.
const LIMIT: i64 = 1 << 60;

fn add(a: Ticks, b: Ticks) -> Ticks {
    Ticks(a.0.saturating_add(b.0).clamp(-LIMIT, LIMIT))
}

fn eval(rule: &Rule, vals: &[Option<Ticks>], n: usize, fps: Fps) -> Option<Ticks> {
    match rule {
        Rule::Failed => None,
        Rule::Const(t) => Some(*t),
        Rule::Parent { parent, local } => vals[2 * parent].map(|p| fps.snap(add(p, *local))),
        Rule::Len { node, len } => vals[2 * node].map(|s| fps.snap(add(s, *len))),
        Rule::Anchor { res, offset } => {
            let base = match res {
                Res::Start(i) => vals[2 * i]?,
                Res::End(i) => vals[2 * i + 1]?,
                Res::At(i, p) => {
                    let (s, e) = (vals[2 * i]?, vals[2 * i + 1]?);
                    add(s, Ticks(((e.0 - s.0) as f64 * p / 100.0).round() as i64))
                }
                Res::Marker(j) => vals[2 * n + j]?,
                Res::Word(i, off) => add(vals[2 * i]?, *off),
            };
            Some(fps.snap(add(base, *offset)))
        }
    }
}

pub(crate) fn resolve_times(
    entries: &[Entry],
    markers: &BTreeMap<String, Time>,
    fps: Fps,
    loader: &dyn Loader,
    diags: &mut Vec<Diagnostic>,
) -> Times {
    let n = entries.len();
    let mut ids = BTreeMap::new();
    for (i, e) in entries.iter().enumerate() {
        ids.entry(e.id.as_str()).or_insert(i);
    }
    let marker_list: Vec<(&str, &Time)> = markers.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let marker_index = marker_list
        .iter()
        .enumerate()
        .map(|(j, (k, _))| (*k, j))
        .collect();
    let source: Vec<Option<Ticks>> = entries
        .iter()
        .map(|e| {
            media_spec(&e.node)
                .and_then(|m| loader.media_duration(m.src, m.kind))
                .filter(|s| s.is_finite() && *s >= 0.0)
                .map(super::ticks)
        })
        .collect();

    for (i, e) in entries.iter().enumerate() {
        if source[i] == Some(Ticks(0)) {
            diags.push(e.error(
                "invalid_value",
                "/src",
                format!("the media file of \"{}\" has zero length", e.id),
                "Use a media file that has content.",
            ));
        }
    }
    let mut setup = Setup {
        entries,
        ids,
        markers: marker_list,
        marker_index,
        fps,
        diags,
    };
    let total = 2 * n + setup.markers.len();
    let mut rules = vec![Rule::Failed; total];
    for i in 0..n {
        rules[2 * i] = setup.start_rule(i);
        rules[2 * i + 1] = setup.end_rule(i, source[i]);
    }
    for j in 0..setup.markers.len() {
        rules[2 * n + j] = setup.marker_rule(j);
    }

    // Kahn's algorithm over the dependency graph.
    let dep_lists: Vec<Vec<usize>> = rules.iter().map(|r| deps(r, n)).collect();
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); total];
    let mut waiting: Vec<usize> = vec![0; total];
    for (item, list) in dep_lists.iter().enumerate() {
        waiting[item] = list.len();
        for &d in list {
            dependents[d].push(item);
        }
    }
    let mut vals: Vec<Option<Ticks>> = vec![None; total];
    let mut done = vec![false; total];
    let mut queue: VecDeque<usize> = (0..total).filter(|&i| waiting[i] == 0).collect();
    while let Some(item) = queue.pop_front() {
        vals[item] = eval(&rules[item], &vals, n, fps);
        done[item] = true;
        for &dep in &dependents[item] {
            waiting[dep] -= 1;
            if waiting[dep] == 0 {
                queue.push_back(dep);
            }
        }
    }
    let diags = setup.diags;
    report_cycles(entries, &setup.markers, &dep_lists, &done, n, diags);

    let start: Vec<Option<Ticks>> = (0..n).map(|i| vals[2 * i]).collect();
    let end: Vec<Option<Ticks>> = (0..n).map(|i| vals[2 * i + 1]).collect();

    for (i, e) in entries.iter().enumerate() {
        let (Some(s), Some(en)) = (start[i], end[i]) else {
            continue;
        };
        if e.parent.is_none() && s.0 < 0 {
            diags.push(e.error(
                "invalid_time",
                "/at",
                format!("\"{}\" starts before the scene, at {} s", e.id, s.seconds()),
                "Start the clip at 0 or later.",
            ));
        }
        if en <= s {
            diags.push(e.error(
                "non_positive_duration",
                "",
                format!(
                    "\"{}\" ends at {} s but starts at {} s; after snapping to the frame grid its length must be at least one frame",
                    e.id,
                    en.seconds(),
                    s.seconds()
                ),
                "Make `dur` at least one frame, or move `end` after `at`.",
            ));
        }
    }
    Times { start, end, source }
}

fn report_cycles(
    entries: &[Entry],
    markers: &[(&str, &Time)],
    dep_lists: &[Vec<usize>],
    done: &[bool],
    n: usize,
    diags: &mut Vec<Diagnostic>,
) {
    let total = done.len();
    let mut alive: Vec<bool> = done.iter().map(|d| !d).collect();
    if !alive.iter().any(|a| *a) {
        return;
    }
    // Prune items nothing alive waits on: they are downstream of a cycle, not in it.
    let mut dependents_alive = vec![0usize; total];
    for (item, list) in dep_lists.iter().enumerate() {
        if alive[item] {
            for &d in list {
                if alive[d] {
                    dependents_alive[d] += 1;
                }
            }
        }
    }
    let mut queue: VecDeque<usize> = (0..total)
        .filter(|&i| alive[i] && dependents_alive[i] == 0)
        .collect();
    while let Some(item) = queue.pop_front() {
        alive[item] = false;
        for &d in &dep_lists[item] {
            if alive[d] {
                dependents_alive[d] -= 1;
                if dependents_alive[d] == 0 {
                    queue.push_back(d);
                }
            }
        }
    }
    // Group what is left into connected cycles.
    let mut uf: Vec<usize> = (0..total).collect();
    fn find(uf: &mut [usize], mut x: usize) -> usize {
        while uf[x] != x {
            uf[x] = uf[uf[x]];
            x = uf[x];
        }
        x
    }
    for item in 0..total {
        if !alive[item] {
            continue;
        }
        for &d in &dep_lists[item] {
            if alive[d] {
                let (a, b) = (find(&mut uf, item), find(&mut uf, d));
                uf[a] = b;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for item in (0..total).filter(|&i| alive[i]) {
        let root = find(&mut uf, item);
        groups.entry(root).or_default().push(item);
    }
    let mut groups: Vec<Vec<usize>> = groups.into_values().collect();
    groups.sort_by_key(|g| g[0]);
    for group in groups {
        let mut names: Vec<String> = Vec::new();
        for &item in &group {
            let name = if item >= 2 * n {
                format!("@{}", markers[item - 2 * n].0)
            } else {
                entries[item / 2].id.clone()
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let list = names
            .iter()
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let message = format!("time anchors form a cycle between {list}: each waits on another");
        let next =
            "Break the loop: anchor one of them on a fixed time or on a node outside the cycle.";
        let first = group[0];
        if first >= 2 * n {
            let (name, _) = markers[first - 2 * n];
            let mut d = error(
                "anchor_cycle",
                child_pointer("/markers", name),
                message,
                vec![next.to_string()],
            );
            d.target = Some(Target {
                kind: "marker".into(),
                id: name.to_string(),
            });
            diags.push(d);
        } else {
            let field = if first % 2 == 0 { "/at" } else { "/end" };
            diags.push(entries[first / 2].error("anchor_cycle", field, message, next));
        }
    }
}
