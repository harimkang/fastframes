//! Typed edit commands applied to a raw document, with a plan diff.
//!
//! Commands work on the raw (unbound) JSON so `$input` bindings, tokens and
//! the key order of untouched parts survive. A batch applies atomically: it is
//! either returned whole as a new document or rejected with a report, and the
//! input is never modified.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bind::{find_node_pointer, BindInputs};
use crate::diag::{Diagnostic, Report, Severity, Target};
use crate::model::{Anim, Prop, Time};
use crate::resolve::{build_staged, Built, Loader, Stage};
use crate::schema::{child_pointer, error};

/// One edit to a document. Every command names its target by id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum EditCommand {
    /// Sets a field of a node by dotted path (`"size"`, `"box.x"`,
    /// `"transform.translate.x"`, `"vars.title"`). A `null` value removes the
    /// field. Missing intermediate objects are created.
    Set {
        id: String,
        path: String,
        value: Value,
    },
    /// Inserts a node into a track or a group (`parent`), at `index` or at
    /// the end.
    AddNode {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        node: Value,
    },
    /// Removes a node, with everything inside it.
    RemoveNode { id: String },
    /// Moves a node into a track or a group (`parent`), or, with neither,
    /// to another `index` in its current container.
    MoveNode {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Sets `at`, `dur` and `end`. Giving `dur` removes `end` and vice versa.
    SetTiming {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<Time>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dur: Option<Time>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<Time>,
    },
    /// Replaces every animation of `prop` on a node with `animate`; `null`
    /// (or omitted) removes them.
    SetKeyframes {
        id: String,
        prop: Prop,
        #[serde(default)]
        animate: Option<Vec<Anim>>,
    },
    /// Adds an empty track.
    AddTrack {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Removes a track, with its clips.
    RemoveTrack { id: String },
    /// Creates or moves a marker. With `ripple`, every marker with a later
    /// numeric time moves by the same amount.
    SetMarker {
        name: String,
        time: Time,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ripple: Option<bool>,
    },
}

/// The JSON Schema of [`EditCommand`].
pub fn edit_command_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(EditCommand)).unwrap_or(Value::Null)
}

/// The result of an accepted edit batch.
#[derive(Clone, Debug, PartialEq)]
pub struct EditOutcome {
    /// The edited raw document.
    pub document: Value,
    /// JSON pointers, in the edited document, of the smallest values the
    /// batch changed; sorted and without duplicates. A removed value is named
    /// by the pointer it had before.
    pub changed: Vec<String>,
    /// The report of the edited document.
    pub report: Report,
    /// Diagnostic codes the edit introduced (matched by code and target).
    pub new_codes: Vec<String>,
    /// Diagnostic codes the edit resolved.
    pub resolved_codes: Vec<String>,
    /// Diagnostic codes of checks that could not run before the edit, because
    /// the document stopped at its structural errors, and that run now. They
    /// were not introduced by the edit and do not cause a rejection.
    pub revealed_codes: Vec<String>,
    /// False when structural errors (other than unknown fields, which are set
    /// aside for the comparison) stop validation after the edit, so semantic
    /// checks (times, anchors, values) could not verify it.
    pub semantic_checked: bool,
}

/// Applies `commands` to `raw` and compares the document's report before and
/// after.
///
/// Returns `Err` with the `edit_*` diagnostics when a command is malformed or
/// inapplicable, and with the edited document's full report when the edit adds
/// an error the original did not have. A document that already had errors
/// accepts an edit that adds none, so fixes can be applied to it.
pub fn apply_edits(
    raw: &Value,
    commands: &[Value],
    extra: &BindInputs,
    loader: &dyn Loader,
) -> Result<EditOutcome, Report> {
    let mut parsed = Vec::with_capacity(commands.len());
    let mut diags = Vec::new();
    for (i, c) in commands.iter().enumerate() {
        match serde_json::from_value::<EditCommand>(c.clone()) {
            Ok(cmd) => parsed.push(cmd),
            Err(e) => diags.push(ed(
                i,
                "edit_invalid_command",
                raw_target(c).as_ref().map(|(k, id)| (*k, id.as_str())),
                format!("command {i} is not a valid edit command: {e}"),
                vec![
                    "Use an `op` of set, add_node, remove_node, move_node, set_timing, \
                     set_keyframes, add_track, remove_track or set_marker, with exactly its fields."
                        .into(),
                ],
            )),
        }
    }
    if !diags.is_empty() {
        return Err(report_of(diags));
    }

    let mut edit = Editing {
        doc: raw.clone(),
        changes: Vec::new(),
        extra: extra.clone(),
        removed: Default::default(),
    };
    for (i, cmd) in parsed.iter().enumerate() {
        if let Err(d) = edit.apply(i, cmd, commands.get(i).unwrap_or(&Value::Null)) {
            return Err(report_of(vec![*d]));
        }
    }

    let before = build_staged(raw, extra, loader, true);
    let after = build_staged(&edit.doc, extra, loader, true);
    // Compare like with like: when only one side got past the structural
    // stage, compare the structural findings of both, and report what the
    // later stage found as revealed rather than introduced.
    let (cmp_before, cmp_after) = match (before.stage, after.stage) {
        (Stage::Structure, Stage::Full) => (&before.report, &after.structural),
        (Stage::Full, Stage::Structure) => (&before.structural, &after.report),
        _ => (&before.report, &after.report),
    };
    let before_errors = counts(cmp_before, true);
    let added_error = counts(cmp_after, true)
        .iter()
        .any(|(k, n)| *n > before_errors.get(k).copied().unwrap_or(0));
    if added_error {
        return Err(after.report);
    }
    let all_before = counts(cmp_before, false);
    let all_after = counts(cmp_after, false);
    let new_codes = changed_codes(&all_after, &all_before);
    let resolved_codes = changed_codes(&all_before, &all_after);
    let changed = edit.changed_pointers();
    let semantic_checked = after.stage == Stage::Full;
    // What `check` shows: with unknown fields set aside only the structural
    // findings are reported.
    let shown = |b: Built| if b.set_aside { b.structural } else { b.report };
    let shown_before = shown(before);
    let report = shown(after);
    // Codes the user sees now and did not see before the edit, which no
    // edit introduced: the errors an earlier one hid.
    let mut new_codes = new_codes;
    let mut revealed_codes: Vec<String> =
        changed_codes(&counts(&report, false), &counts(&shown_before, false))
            .into_iter()
            .filter(|c| !new_codes.contains(c))
            .collect();
    // But a finding at a value the edit wrote, on a node it added, or about a
    // node it removed is the edit's own doing, whatever stage it shows up in.
    let written = edit.written_pointers();
    let caused: Vec<&Diagnostic> = report
        .diagnostics
        .iter()
        .filter(|d| revealed_codes.contains(&d.code))
        .filter(|d| {
            let node_ptr = d
                .target
                .as_ref()
                .filter(|t| t.kind == "node")
                .and_then(|t| find_node_pointer(&edit.doc, &t.id));
            written
                .iter()
                .any(|c| under(&d.path, c) || node_ptr.as_deref().is_some_and(|n| under(n, c)))
                || d.target
                    .as_ref()
                    .is_some_and(|t| edit.removed.contains(&t.id))
                || edit
                    .doc
                    .pointer(&d.path)
                    .is_some_and(|v| edit.removed.iter().any(|id| mentions_id(v, id)))
        })
        .collect();
    if caused.iter().any(|d| d.severity == Severity::Error) {
        return Err(report);
    }
    for d in caused {
        revealed_codes.retain(|c| *c != d.code);
        if !new_codes.contains(&d.code) {
            new_codes.push(d.code.clone());
        }
    }
    new_codes.sort();
    Ok(EditOutcome {
        document: edit.doc,
        changed,
        report,
        new_codes,
        resolved_codes,
        revealed_codes,
        semantic_checked,
    })
}

/// The target a raw command names by a string `id`, if it has one.
fn raw_target(c: &Value) -> Option<(&'static str, String)> {
    let id = c.get("id")?.as_str()?;
    let kind = match c.get("op").and_then(Value::as_str) {
        Some("add_track" | "remove_track") => "track",
        _ => "node",
    };
    Some((kind, id.to_string()))
}

fn report_of(diagnostics: Vec<Diagnostic>) -> Report {
    Report {
        diagnostics,
        skipped: Vec::new(),
    }
}

type Counts = std::collections::BTreeMap<(String, String), usize>;

/// How many diagnostics each `(code, target id)` has, or only errors. Counting
/// instead of keying by path keeps an unrelated, already existing error from
/// looking new when an insertion shifts array indices.
fn counts(report: &Report, errors_only: bool) -> Counts {
    let mut out = Counts::new();
    for d in report
        .diagnostics
        .iter()
        .filter(|d| !errors_only || d.severity == Severity::Error)
    {
        let key = (
            d.code.clone(),
            d.target.as_ref().map(|t| t.id.clone()).unwrap_or_default(),
        );
        *out.entry(key).or_default() += 1;
    }
    out
}

/// Codes whose count is higher in `more` than in `less`, sorted.
fn changed_codes(more: &Counts, less: &Counts) -> Vec<String> {
    let mut codes: Vec<String> = more
        .iter()
        .filter(|(k, n)| **n > less.get(*k).copied().unwrap_or(0))
        .map(|(k, _)| k.0.clone())
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

/// Builds an `edit_*` diagnostic located at `/commands/<index>`.
fn ed(
    index: usize,
    code: &str,
    target: Option<(&str, &str)>,
    message: String,
    next: Vec<String>,
) -> Diagnostic {
    let mut d = error(code, format!("/commands/{index}"), message, next);
    d.target = target.map(|(kind, id)| Target {
        kind: kind.into(),
        id: id.into(),
    });
    d
}

type Fail = Box<Diagnostic>;

/// A changed location, resolved against the final document at the end so that
/// later commands cannot leave an earlier pointer stale.
enum Change {
    Pointer(String),
    /// Where a removed node or track was; another may sit there afterwards.
    Removed(String),
    /// A path below the node with this id; `fallback` is used if the node is
    /// gone by the end of the batch.
    Node {
        id: String,
        suffix: Vec<String>,
        fallback: String,
    },
    Track {
        id: String,
        fallback: String,
    },
}

struct Editing {
    doc: Value,
    changes: Vec<Change>,
    /// Job values, for resolving a bound style name.
    extra: BindInputs,
    /// Ids of every node the batch removed (with their descendants).
    removed: std::collections::BTreeSet<String>,
}

/// Adds the id of `node` and of every node below it to `out`.
fn collect_removed_ids(node: &Value, out: &mut std::collections::BTreeSet<String>) {
    if let Some(id) = node.get("id").and_then(Value::as_str) {
        out.insert(id.to_string());
    }
    if let Some(items) = node.get("clips").and_then(Value::as_array) {
        items.iter().for_each(|n| collect_removed_ids(n, out));
    }
    for (_, items) in crate::tree::child_lists(node) {
        items.iter().for_each(|n| collect_removed_ids(n, out));
    }
}

/// Whether `value` (any string inside it) names `id` as a whole word, as an
/// anchor such as `"r3.end"` does.
fn mentions_id(value: &Value, id: &str) -> bool {
    match value {
        Value::String(s) => s
            .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/')))
            .any(|w| w == id),
        Value::Array(items) => items.iter().any(|v| mentions_id(v, id)),
        Value::Object(map) => map.values().any(|v| mentions_id(v, id)),
        _ => false,
    }
}

/// Whether `path` is `base` or lies below it.
fn under(path: &str, base: &str) -> bool {
    path.strip_prefix(base)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Editing {
    fn changed_pointers(&self) -> Vec<String> {
        self.pointers(true)
    }

    /// Pointers of the values the batch wrote, without removals.
    fn written_pointers(&self) -> Vec<String> {
        self.pointers(false)
    }

    fn pointers(&self, with_removals: bool) -> Vec<String> {
        let mut out: Vec<String> = self
            .changes
            .iter()
            .filter(|c| with_removals || !matches!(c, Change::Removed(_)))
            .map(|c| match c {
                Change::Pointer(p) | Change::Removed(p) => p.clone(),
                Change::Node {
                    id,
                    suffix,
                    fallback,
                } => {
                    let base = find_node_pointer(&self.doc, id).unwrap_or_else(|| fallback.clone());
                    suffix.iter().fold(base, |p, s| child_pointer(&p, s))
                }
                Change::Track { id, fallback } => {
                    track_pointer(&self.doc, id).unwrap_or_else(|| fallback.clone())
                }
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn apply(&mut self, i: usize, cmd: &EditCommand, raw: &Value) -> Result<(), Fail> {
        match cmd {
            EditCommand::Set { id, path, value } => self.set(i, id, path, value),
            EditCommand::AddNode {
                track,
                parent,
                index,
                node,
            } => self.add_node(i, track.as_deref(), parent.as_deref(), *index, node),
            EditCommand::RemoveNode { id } => self.remove_node(i, id),
            EditCommand::MoveNode {
                id,
                track,
                parent,
                index,
            } => self.move_node(i, id, track.as_deref(), parent.as_deref(), *index),
            EditCommand::SetTiming { id, at, dur, end } => {
                self.set_timing(i, id, [at.is_some(), dur.is_some(), end.is_some()], raw)
            }
            EditCommand::SetKeyframes { id, prop, animate } => {
                self.set_keyframes(i, id, prop, animate.as_deref(), raw.get("animate"))
            }
            EditCommand::AddTrack { id, index } => self.add_track(i, id, *index),
            EditCommand::RemoveTrack { id } => self.remove_track(i, id),
            EditCommand::SetMarker { name, ripple, .. } => {
                self.set_marker(i, name, raw.get("time"), ripple.unwrap_or(false))
            }
        }
    }

    // -- lookups ------------------------------------------------------------

    fn node_ptr(&self, i: usize, id: &str) -> Result<String, Fail> {
        if let Some(ptr) = find_node_pointer(&self.doc, id) {
            return Ok(ptr);
        }
        Err(Box::new(if id.contains('/') {
            ed(
                i,
                "edit_component_internal",
                Some(("node", id)),
                format!("\"{id}\" is inside an expanded component and is not part of the document"),
                vec![
                    "Edit the component instance's `vars` instead, e.g. set path `vars.title`."
                        .into(),
                ],
            )
        } else {
            ed(
                i,
                "edit_unknown_id",
                Some(("node", id)),
                format!("no node has the id \"{id}\""),
                vec!["Use the id of a node in the document.".into()],
            )
        }))
    }

    fn unknown_track(&self, i: usize, id: &str) -> Fail {
        Box::new(ed(
            i,
            "edit_unknown_track",
            Some(("track", id)),
            format!("no track has the id \"{id}\""),
            vec!["Use the id of a track in the document, or add it with `add_track`.".into()],
        ))
    }

    /// The pointer of the array a node can be inserted into: a track's
    /// `clips` or a group's `children`. `who` is the node being placed, named
    /// when exactly one of `track` and `parent` is not given.
    fn container_ptr(
        &self,
        i: usize,
        track: Option<&str>,
        parent: Option<&str>,
        who: Option<&str>,
    ) -> Result<String, Fail> {
        match (track, parent) {
            (Some(t), None) => {
                let ptr = track_pointer(&self.doc, t).ok_or_else(|| self.unknown_track(i, t))?;
                let clips = format!("{ptr}/clips");
                if self.doc.pointer(&clips).is_some_and(Value::is_array) {
                    Ok(clips)
                } else {
                    Err(Box::new(ed(
                        i,
                        "edit_invalid_command",
                        Some(("track", t)),
                        format!("track \"{t}\" has no `clips` array"),
                        vec!["Fix the track's JSON first: `clips` must be an array.".into()],
                    )))
                }
            }
            (None, Some(p)) => {
                let ptr = self.node_ptr(i, p)?;
                let node = self.doc.pointer(&ptr);
                let is_group = matches!(
                    node.and_then(|n| n.get("type")).and_then(Value::as_str),
                    Some("group" | "repeat" | "stack")
                );
                let children = format!("{ptr}/children");
                if is_group && self.doc.pointer(&children).is_some_and(Value::is_array) {
                    Ok(children)
                } else {
                    Err(Box::new(ed(
                        i,
                        "edit_invalid_command",
                        Some(("node", p)),
                        format!("\"{p}\" is not a group, repeat or stack, so it cannot hold nodes"),
                        vec![
                            "Name a group, repeat or stack as `parent`, or a track as `track`."
                                .into(),
                        ],
                    )))
                }
            }
            _ => Err(Box::new(ed(
                i,
                "edit_invalid_command",
                who.map(|w| ("node", w)),
                "give exactly one of `track` and `parent`".into(),
                vec!["Name the track or the group the node goes into.".into()],
            ))),
        }
    }

    fn array_mut(&mut self, i: usize, ptr: &str) -> Result<&mut Vec<Value>, Fail> {
        self.doc
            .pointer_mut(ptr)
            .and_then(Value::as_array_mut)
            .ok_or_else(|| {
                Box::new(ed(
                    i,
                    "edit_invalid_command",
                    None,
                    format!("{ptr} is not an array"),
                    vec!["Fix the document's JSON first.".into()],
                ))
            })
    }

    fn insert_at(
        &mut self,
        i: usize,
        container: &str,
        index: Option<usize>,
        value: Value,
        target: Option<(&str, &str)>,
    ) -> Result<usize, Fail> {
        let items = self.array_mut(i, container)?;
        let at = index.unwrap_or(items.len());
        if at > items.len() {
            return Err(Box::new(ed(
                i,
                "edit_index_out_of_range",
                target,
                format!("index {at} is beyond the end ({} items)", items.len()),
                vec![format!("Use an index from 0 to {}.", items.len())],
            )));
        }
        items.insert(at, value);
        Ok(at)
    }

    // -- commands -----------------------------------------------------------

    fn set(&mut self, i: usize, id: &str, path: &str, value: &Value) -> Result<(), Fail> {
        let node_ptr = self.node_ptr(i, id)?;
        let target = Some(("node", id));
        let segments: Vec<&str> = path.split('.').collect();
        if path.is_empty() || segments.iter().any(|s| s.is_empty()) {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                format!("the path \"{path}\" is empty or has an empty segment"),
                vec!["Write a dotted path such as `box.x`.".into()],
            )));
        }
        let first_segment = segments.first().copied().unwrap_or("");
        if ["id", "type", "children"].contains(&first_segment) {
            return Err(Box::new(ed(
                i,
                "edit_forbidden_path",
                target,
                format!("\"{first_segment}\" is structural and cannot be set on \"{id}\""),
                vec!["Use add_node, remove_node or move_node to change the structure.".into()],
            )));
        }
        let removing = value.is_null();
        // A nested path into a field the node takes from its style lands on a
        // copy of the style's value (style < node < edit), not on an empty
        // object that would hide the rest of it.
        let before_seed = self.doc.pointer(&node_ptr).cloned();
        let seeded = if !removing && segments.len() > 1 {
            crate::bind::seed_from_style(&mut self.doc, &node_ptr, first_segment, &self.extra)
                .map_err(|why| {
                    Box::new(ed(
                        i,
                        "edit_invalid_command",
                        target,
                        format!(
                            "cannot set \"{path}\" on \"{id}\": {why}, so the value it would change is unknown"
                        ),
                        vec!["Make the style's binding resolvable, or set the whole field.".into()],
                    ))
                })?
        } else {
            false
        };
        let bad = |why: String| {
            Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                format!("cannot set \"{path}\" on \"{id}\": {why}"),
                vec!["Use a path that exists on this node type.".into()],
            ))
        };
        let Some(mut cur) = self.doc.pointer_mut(&node_ptr) else {
            return Err(bad("the node disappeared".into()));
        };
        let last = segments.len().saturating_sub(1);
        let mut changed = false;
        for (n, seg) in segments.iter().enumerate() {
            match cur {
                Value::Object(map) if n == last => {
                    if removing {
                        changed = map.shift_remove(*seg).is_some();
                    } else {
                        changed = map.get(*seg) != Some(value);
                        map.insert((*seg).to_string(), value.clone());
                    }
                    break;
                }
                Value::Object(map) => {
                    if removing && map.get(*seg).is_none_or(Value::is_null) {
                        break;
                    }
                    let entry = map
                        .entry((*seg).to_string())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if entry.is_null() {
                        *entry = Value::Object(Map::new());
                    }
                    cur = entry;
                }
                Value::Array(items) => {
                    let idx: usize = seg
                        .parse()
                        .map_err(|_| bad(format!("\"{seg}\" is not an array index")))?;
                    let len = items.len();
                    if n == last && removing && idx < len {
                        items.remove(idx);
                        changed = true;
                        break;
                    }
                    let Some(slot) = items.get_mut(idx) else {
                        return Err(Box::new(ed(
                            i,
                            "edit_index_out_of_range",
                            target,
                            format!(
                                "cannot set \"{path}\" on \"{id}\": index {idx} is out of range (length {len})"
                            ),
                            vec![format!("Use an index below {len}.")],
                        )));
                    };
                    if n == last {
                        changed = *slot != *value;
                        *slot = value.clone();
                        break;
                    }
                    cur = slot;
                }
                other => {
                    let kind = match other {
                        Value::Null => "null",
                        Value::Bool(_) => "a boolean",
                        Value::Number(_) => "a number",
                        _ => "a string",
                    };
                    return Err(bad(format!(
                        "\"{seg}\" would be inside {kind}, not an object"
                    )));
                }
            }
        }
        if seeded && !changed {
            // The style already had this value: leave the node as it was.
            if let (Some(node), Some(orig)) = (self.doc.pointer_mut(&node_ptr), before_seed) {
                *node = orig;
            }
            return Ok(());
        }
        if changed || seeded {
            let suffix = if seeded {
                vec![first_segment.to_string()]
            } else {
                segments.iter().map(|s| (*s).to_string()).collect()
            };
            self.changes.push(Change::Node {
                id: id.to_string(),
                suffix,
                fallback: node_ptr,
            });
        }
        Ok(())
    }

    fn add_node(
        &mut self,
        i: usize,
        track: Option<&str>,
        parent: Option<&str>,
        index: Option<usize>,
        node: &Value,
    ) -> Result<(), Fail> {
        let who = node.get("id").and_then(Value::as_str);
        let container = self.container_ptr(i, track, parent, who)?;
        let mut ids = Vec::new();
        collect_ids(node, &mut ids);
        let Some(first) = node.get("id").and_then(Value::as_str) else {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                None,
                "the node to add has no string `id`".into(),
                vec!["Give the node a unique `id`.".into()],
            )));
        };
        for (n, id) in ids.iter().enumerate() {
            if find_node_pointer(&self.doc, id).is_some() || ids.iter().take(n).any(|o| o == id) {
                return Err(Box::new(ed(
                    i,
                    "edit_duplicate_id",
                    Some(("node", id)),
                    format!("a node with the id \"{id}\" already exists"),
                    vec!["Choose an id that no other node uses.".into()],
                )));
            }
        }
        let first = first.to_string();
        let at = self.insert_at(
            i,
            &container,
            index,
            node.clone(),
            container_target(track, parent),
        )?;
        self.changes.push(Change::Node {
            id: first,
            suffix: Vec::new(),
            fallback: format!("{container}/{at}"),
        });
        Ok(())
    }

    fn remove_node(&mut self, i: usize, id: &str) -> Result<(), Fail> {
        let ptr = self.node_ptr(i, id)?;
        let (container, idx) = split_last(i, &ptr)?;
        let items = self.array_mut(i, &container)?;
        if idx < items.len() {
            let gone = items.remove(idx);
            collect_removed_ids(&gone, &mut self.removed);
        }
        self.changes.push(Change::Removed(ptr));
        Ok(())
    }

    fn move_node(
        &mut self,
        i: usize,
        id: &str,
        track: Option<&str>,
        parent: Option<&str>,
        index: Option<usize>,
    ) -> Result<(), Fail> {
        // The document is restored on failure so a rejected move never leaves
        // the node half-removed.
        let saved = self.doc.clone();
        let result = self.move_node_inner(i, id, track, parent, index);
        if result.is_err() {
            self.doc = saved;
        }
        result
    }

    fn move_node_inner(
        &mut self,
        i: usize,
        id: &str,
        track: Option<&str>,
        parent: Option<&str>,
        index: Option<usize>,
    ) -> Result<(), Fail> {
        let ptr = self.node_ptr(i, id)?;
        let (old_container, old_idx) = split_last(i, &ptr)?;
        let same_container = track.is_none() && parent.is_none();
        if same_container && index.is_none() {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                Some(("node", id)),
                "move_node needs a `track`, a `parent` or an `index`".into(),
                vec!["Name where the node goes.".into()],
            )));
        }
        if let Some(p) = parent {
            let parent_ptr = self.node_ptr(i, p)?;
            if parent_ptr == ptr || parent_ptr.starts_with(&format!("{ptr}/")) {
                return Err(Box::new(ed(
                    i,
                    "edit_invalid_command",
                    Some(("node", id)),
                    format!("\"{id}\" cannot move into itself or its own descendant \"{p}\""),
                    vec!["Choose a parent outside the node.".into()],
                )));
            }
        }
        if !same_container {
            // Validate the destination before touching anything.
            self.container_ptr(i, track, parent, Some(id))?;
        }
        let items = self.array_mut(i, &old_container)?;
        if old_idx >= items.len() {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                Some(("node", id)),
                format!("\"{id}\" could not be located"),
                vec!["Fix the document's JSON first.".into()],
            )));
        }
        let node = items.remove(old_idx);
        let container = if same_container {
            old_container
        } else {
            self.container_ptr(i, track, parent, Some(id))?
        };
        let target = if same_container {
            None
        } else {
            container_target(track, parent)
        };
        let at = self.insert_at(i, &container, index, node, target)?;
        self.changes.push(Change::Node {
            id: id.to_string(),
            suffix: Vec::new(),
            fallback: format!("{container}/{at}"),
        });
        Ok(())
    }

    fn set_timing(
        &mut self,
        i: usize,
        id: &str,
        given: [bool; 3],
        raw: &Value,
    ) -> Result<(), Fail> {
        let ptr = self.node_ptr(i, id)?;
        let target = Some(("node", id));
        let [has_at, has_dur, has_end] = given;
        if !has_at && !has_dur && !has_end {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                "set_timing needs at least one of `at`, `dur` and `end`".into(),
                vec!["Give the timing fields to change.".into()],
            )));
        }
        if has_dur && has_end {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                "a node has either `dur` or `end`, not both".into(),
                vec!["Give only one of `dur` and `end`.".into()],
            )));
        }
        // The caller's own JSON values are stored, so `3` stays `3`.
        let mut writes = Vec::new();
        for (key, present) in [("at", has_at), ("dur", has_dur), ("end", has_end)] {
            if let (true, Some(v)) = (present, raw.get(key)) {
                writes.push((key, v.clone()));
            }
        }
        let Some(map) = self.doc.pointer_mut(&ptr).and_then(Value::as_object_mut) else {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                format!("\"{id}\" is not an object"),
                vec!["Fix the node's JSON first.".into()],
            )));
        };
        let mut touched: Vec<&str> = Vec::new();
        for (key, v) in writes {
            if map.get(key) != Some(&v) {
                touched.push(key);
            }
            map.insert(key.to_string(), v);
            let other = match key {
                "dur" => Some("end"),
                "end" => Some("dur"),
                _ => None,
            };
            if let Some(other) = other {
                if map.shift_remove(other).is_some() {
                    touched.push(other);
                }
            }
        }
        for key in touched {
            self.changes.push(Change::Node {
                id: id.to_string(),
                suffix: vec![key.to_string()],
                fallback: ptr.clone(),
            });
        }
        Ok(())
    }

    fn set_keyframes(
        &mut self,
        i: usize,
        id: &str,
        prop: &Prop,
        animate: Option<&[Anim]>,
        raw_animate: Option<&Value>,
    ) -> Result<(), Fail> {
        let ptr = self.node_ptr(i, id)?;
        let target = Some(("node", id));
        let prop_name = serde_json::to_value(prop)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let mut fresh = Vec::new();
        for (n, a) in animate.unwrap_or_default().iter().enumerate() {
            let typed = serde_json::to_value(a).unwrap_or(Value::Null);
            if typed.get("prop").and_then(Value::as_str) != Some(prop_name.as_str()) {
                return Err(Box::new(ed(
                    i,
                    "edit_invalid_command",
                    target,
                    format!("every animation in `animate` must animate \"{prop_name}\""),
                    vec!["Fix the `prop` of the animations or the command's `prop`.".into()],
                )));
            }
            // Write the caller's JSON as given (it parsed as this animation),
            // so `1` stays `1` instead of becoming `1.0`.
            let v = raw_animate.and_then(|r| r.get(n)).cloned().unwrap_or(typed);
            fresh.push(v);
        }
        let Some(map) = self.doc.pointer_mut(&ptr).and_then(Value::as_object_mut) else {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                format!("\"{id}\" is not an object"),
                vec!["Fix the node's JSON first.".into()],
            )));
        };
        let existing = map
            .get("animate")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let at = existing
            .iter()
            .position(|a| a.get("prop").and_then(Value::as_str) == Some(prop_name.as_str()))
            .unwrap_or(existing.len());
        let mut merged: Vec<Value> = Vec::new();
        for (n, a) in existing.iter().enumerate() {
            if n == at {
                merged.append(&mut fresh);
            }
            if a.get("prop").and_then(Value::as_str) != Some(prop_name.as_str()) {
                merged.push(a.clone());
            }
        }
        if at == existing.len() {
            merged.append(&mut fresh);
        }
        if merged == existing {
            return Ok(());
        }
        if merged.is_empty() {
            map.shift_remove("animate");
        } else {
            map.insert("animate".into(), Value::Array(merged));
        }
        self.changes.push(Change::Node {
            id: id.to_string(),
            suffix: vec!["animate".into()],
            fallback: ptr,
        });
        Ok(())
    }

    fn tracks_mut(&mut self, i: usize) -> Result<&mut Vec<Value>, Fail> {
        self.doc
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| {
                Box::new(ed(
                    i,
                    "edit_invalid_command",
                    None,
                    "the document has no `tracks` array".into(),
                    vec!["Fix the document's JSON first.".into()],
                ))
            })
    }

    fn add_track(&mut self, i: usize, id: &str, index: Option<usize>) -> Result<(), Fail> {
        if track_pointer(&self.doc, id).is_some() {
            return Err(Box::new(ed(
                i,
                "edit_duplicate_id",
                Some(("track", id)),
                format!("a track with the id \"{id}\" already exists"),
                vec!["Choose an id that no other track uses.".into()],
            )));
        }
        let tracks = self.tracks_mut(i)?;
        let at = index.unwrap_or(tracks.len());
        if at > tracks.len() {
            return Err(Box::new(ed(
                i,
                "edit_index_out_of_range",
                Some(("track", id)),
                format!("index {at} is beyond the end ({} tracks)", tracks.len()),
                vec![format!("Use an index from 0 to {}.", tracks.len())],
            )));
        }
        let mut track = Map::new();
        track.insert("id".into(), Value::String(id.into()));
        track.insert("clips".into(), Value::Array(Vec::new()));
        tracks.insert(at, Value::Object(track));
        self.changes.push(Change::Track {
            id: id.to_string(),
            fallback: format!("/tracks/{at}"),
        });
        Ok(())
    }

    fn remove_track(&mut self, i: usize, id: &str) -> Result<(), Fail> {
        let Some(ptr) = track_pointer(&self.doc, id) else {
            return Err(self.unknown_track(i, id));
        };
        let (_, idx) = split_last(i, &ptr)?;
        let tracks = self.tracks_mut(i)?;
        if idx < tracks.len() {
            let gone = tracks.remove(idx);
            if let Some(clips) = gone.get("clips").and_then(Value::as_array) {
                let mut ids = std::collections::BTreeSet::new();
                clips.iter().for_each(|n| collect_removed_ids(n, &mut ids));
                self.removed.extend(ids);
            }
        }
        self.changes.push(Change::Removed(ptr));
        Ok(())
    }

    fn set_marker(
        &mut self,
        i: usize,
        name: &str,
        time: Option<&Value>,
        ripple: bool,
    ) -> Result<(), Fail> {
        let target = Some(("marker", name));
        let fail = |why: String, next: &str| {
            Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                why,
                vec![next.to_string()],
            ))
        };
        let Some(new_value) = time.cloned() else {
            return Err(fail(
                "the command has no `time`".into(),
                "Give the marker's time.",
            ));
        };
        let Some(root) = self.doc.as_object_mut() else {
            return Err(fail(
                "the document is not an object".into(),
                "Fix the document's JSON first.",
            ));
        };
        let slot = root
            .entry("markers".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if slot.is_null() {
            *slot = Value::Object(Map::new());
        }
        let Some(markers) = slot.as_object_mut() else {
            return Err(fail(
                "`markers` is not an object".into(),
                "Fix the document's JSON first.",
            ));
        };
        let old = markers.get(name).cloned();
        let mut shifted: Vec<String> = Vec::new();
        if let (true, Some(old)) = (ripple, &old) {
            let (Some(old_s), Some(new_s)) = (old.as_f64(), new_value.as_f64()) else {
                return Err(fail(
                    format!(
                        "ripple needs numeric times, but marker \"{name}\" or its new time is an expression"
                    ),
                    "Give plain seconds, or set `ripple` to false.",
                ));
            };
            let delta = new_s - old_s;
            if delta != 0.0 {
                for (key, v) in markers.iter_mut() {
                    if key == name {
                        continue;
                    }
                    let Some(s) = v.as_f64().filter(|s| *s > old_s) else {
                        continue;
                    };
                    let moved = ((s + delta) * 1e9).round() / 1e9;
                    let number = if v.is_i64() && moved.fract() == 0.0 && moved.abs() < 1e15 {
                        Some(serde_json::Number::from(moved as i64))
                    } else {
                        serde_json::Number::from_f64(moved)
                    };
                    if let Some(n) = number {
                        *v = Value::Number(n);
                        shifted.push(key.clone());
                    }
                }
            }
        }
        if old.as_ref() != Some(&new_value) {
            markers.insert(name.to_string(), new_value);
            shifted.push(name.to_string());
        }
        for key in shifted {
            self.changes
                .push(Change::Pointer(child_pointer("/markers", &key)));
        }
        Ok(())
    }
}

/// The pointer of the track with this id.
fn track_pointer(doc: &Value, id: &str) -> Option<String> {
    doc.get("tracks")?
        .as_array()?
        .iter()
        .position(|t| t.get("id").and_then(Value::as_str) == Some(id))
        .map(|n| format!("/tracks/{n}"))
}

/// Splits `/a/b/3` into (`/a/b`, 3).
fn split_last(i: usize, ptr: &str) -> Result<(String, usize), Fail> {
    ptr.rsplit_once('/')
        .and_then(|(head, last)| Some((head.to_string(), last.parse().ok()?)))
        .ok_or_else(|| {
            Box::new(ed(
                i,
                "edit_invalid_command",
                None,
                format!("{ptr} is not an array position"),
                vec!["Fix the document's JSON first.".into()],
            ))
        })
}

/// The track or group a node is placed in, as a diagnostic target.
fn container_target<'a>(
    track: Option<&'a str>,
    parent: Option<&'a str>,
) -> Option<(&'static str, &'a str)> {
    track.map(|t| ("track", t)).or(parent.map(|p| ("node", p)))
}

/// The ids of a node and of everything below it.
fn collect_ids(node: &Value, out: &mut Vec<String>) {
    if let Some(id) = node.get("id").and_then(Value::as_str) {
        out.push(id.to_string());
    }
    for (_, list) in crate::tree::child_lists(node) {
        for c in list {
            collect_ids(c, out);
        }
    }
}
