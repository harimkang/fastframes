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
use crate::resolve::{build_scene, Loader};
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
                None,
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
    };
    for (i, cmd) in parsed.iter().enumerate() {
        if let Err(d) = edit.apply(i, cmd) {
            return Err(report_of(vec![*d]));
        }
    }

    let (_, before) = build_scene(raw, extra, loader);
    let (_, after) = build_scene(&edit.doc, extra, loader);
    let before_keys = keys(&before, false);
    let added_error = keys(&after, true)
        .into_iter()
        .any(|k| !before_keys.contains(&k));
    if added_error {
        return Err(after);
    }
    let all_before = keys(&before, false);
    let all_after = keys(&after, false);
    let new_codes = distinct_codes(all_after.iter().filter(|k| !all_before.contains(k)));
    let resolved_codes = distinct_codes(all_before.iter().filter(|k| !all_after.contains(k)));
    let changed = edit.changed_pointers();
    Ok(EditOutcome {
        document: edit.doc,
        changed,
        report: after,
        new_codes,
        resolved_codes,
    })
}

fn report_of(diagnostics: Vec<Diagnostic>) -> Report {
    Report {
        diagnostics,
        skipped: Vec::new(),
    }
}

/// `(code, target id)` of every diagnostic, or only of errors.
fn keys(report: &Report, errors_only: bool) -> Vec<(String, String)> {
    report
        .diagnostics
        .iter()
        .filter(|d| !errors_only || d.severity == Severity::Error)
        .map(|d| {
            (
                d.code.clone(),
                d.target.as_ref().map(|t| t.id.clone()).unwrap_or_default(),
            )
        })
        .collect()
}

fn distinct_codes<'a>(keys: impl Iterator<Item = &'a (String, String)>) -> Vec<String> {
    let mut codes: Vec<String> = keys.map(|k| k.0.clone()).collect();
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
}

impl Editing {
    fn changed_pointers(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .changes
            .iter()
            .map(|c| match c {
                Change::Pointer(p) => p.clone(),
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

    fn apply(&mut self, i: usize, cmd: &EditCommand) -> Result<(), Fail> {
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
                self.set_timing(i, id, at.as_ref(), dur.as_ref(), end.as_ref())
            }
            EditCommand::SetKeyframes { id, prop, animate } => {
                self.set_keyframes(i, id, prop, animate.as_deref())
            }
            EditCommand::AddTrack { id, index } => self.add_track(i, id, *index),
            EditCommand::RemoveTrack { id } => self.remove_track(i, id),
            EditCommand::SetMarker { name, time, ripple } => {
                self.set_marker(i, name, time, ripple.unwrap_or(false))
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
    /// `clips` or a group's `children`.
    fn container_ptr(
        &self,
        i: usize,
        track: Option<&str>,
        parent: Option<&str>,
    ) -> Result<String, Fail> {
        match (track, parent) {
            (Some(t), None) => track_pointer(&self.doc, t)
                .map(|p| format!("{p}/clips"))
                .ok_or_else(|| self.unknown_track(i, t)),
            (None, Some(p)) => {
                let ptr = self.node_ptr(i, p)?;
                let node = self.doc.pointer(&ptr);
                let is_group =
                    node.and_then(|n| n.get("type")).and_then(Value::as_str) == Some("group");
                let children = format!("{ptr}/children");
                if is_group && self.doc.pointer(&children).is_some_and(Value::is_array) {
                    Ok(children)
                } else {
                    Err(Box::new(ed(
                        i,
                        "edit_invalid_command",
                        Some(("node", p)),
                        format!("\"{p}\" is not a group, so it cannot hold nodes"),
                        vec!["Name a group as `parent`, or a track as `track`.".into()],
                    )))
                }
            }
            _ => Err(Box::new(ed(
                i,
                "edit_invalid_command",
                None,
                "give exactly one of `track` and `parent`".into(),
                vec!["Name the track or the group the node goes into.".into()],
            ))),
        }
    }

    fn array_mut(&mut self, ptr: &str) -> &mut Vec<Value> {
        self.doc
            .pointer_mut(ptr)
            .and_then(Value::as_array_mut)
            .expect("container pointers are checked before use")
    }

    fn insert_at(
        &mut self,
        i: usize,
        container: &str,
        index: Option<usize>,
        value: Value,
    ) -> Result<usize, Fail> {
        let items = self.array_mut(container);
        let at = index.unwrap_or(items.len());
        if at > items.len() {
            return Err(Box::new(ed(
                i,
                "edit_index_out_of_range",
                None,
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
        if ["id", "type", "children"].contains(&segments[0]) {
            return Err(Box::new(ed(
                i,
                "edit_forbidden_path",
                target,
                format!(
                    "\"{}\" is structural and cannot be set on \"{id}\"",
                    segments[0]
                ),
                vec!["Use add_node, remove_node or move_node to change the structure.".into()],
            )));
        }
        let removing = value.is_null();
        let bad = |why: String| {
            Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                format!("cannot set \"{path}\" on \"{id}\": {why}"),
                vec!["Use a path that exists on this node type.".into()],
            ))
        };
        let mut cur = self
            .doc
            .pointer_mut(&node_ptr)
            .expect("the node pointer was just found");
        let last = segments.len() - 1;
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
                    if idx >= items.len() {
                        return Err(Box::new(ed(
                            i,
                            "edit_index_out_of_range",
                            target,
                            format!(
                                "cannot set \"{path}\" on \"{id}\": index {idx} is out of range (length {})",
                                items.len()
                            ),
                            vec![format!("Use an index below {}.", items.len())],
                        )));
                    }
                    if n == last {
                        if removing {
                            items.remove(idx);
                        } else {
                            changed = items[idx] != *value;
                            items[idx] = value.clone();
                        }
                        changed |= removing;
                        break;
                    }
                    cur = &mut items[idx];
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
        if changed {
            self.changes.push(Change::Node {
                id: id.to_string(),
                suffix: segments.iter().map(|s| (*s).to_string()).collect(),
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
        let container = self.container_ptr(i, track, parent)?;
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
            if find_node_pointer(&self.doc, id).is_some() || ids[..n].contains(id) {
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
        let at = self.insert_at(i, &container, index, node.clone())?;
        self.changes.push(Change::Node {
            id: first,
            suffix: Vec::new(),
            fallback: format!("{container}/{at}"),
        });
        Ok(())
    }

    fn remove_node(&mut self, i: usize, id: &str) -> Result<(), Fail> {
        let ptr = self.node_ptr(i, id)?;
        let (container, idx) = split_last(&ptr);
        self.array_mut(&container).remove(idx);
        self.changes.push(Change::Pointer(ptr));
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
        let ptr = self.node_ptr(i, id)?;
        let (old_container, old_idx) = split_last(&ptr);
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
        let node = self.array_mut(&old_container).remove(old_idx);
        let container = if same_container {
            old_container
        } else {
            self.container_ptr(i, track, parent)?
        };
        let at = self.insert_at(i, &container, index, node)?;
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
        at: Option<&Time>,
        dur: Option<&Time>,
        end: Option<&Time>,
    ) -> Result<(), Fail> {
        let ptr = self.node_ptr(i, id)?;
        let target = Some(("node", id));
        if at.is_none() && dur.is_none() && end.is_none() {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                "set_timing needs at least one of `at`, `dur` and `end`".into(),
                vec!["Give the timing fields to change.".into()],
            )));
        }
        if dur.is_some() && end.is_some() {
            return Err(Box::new(ed(
                i,
                "edit_invalid_command",
                target,
                "a node has either `dur` or `end`, not both".into(),
                vec!["Give only one of `dur` and `end`.".into()],
            )));
        }
        let mut writes = Vec::new();
        for (key, t) in [("at", at), ("dur", dur), ("end", end)] {
            if let Some(t) = t {
                let v = time_value(t).map_err(|why| {
                    Box::new(ed(
                        i,
                        "edit_invalid_command",
                        target,
                        format!("`{key}`: {why}"),
                        vec!["Use a finite number of seconds or a time expression.".into()],
                    ))
                })?;
                writes.push((key, v));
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
            map.insert(key.to_string(), v);
            touched.push(key);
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
    ) -> Result<(), Fail> {
        let ptr = self.node_ptr(i, id)?;
        let target = Some(("node", id));
        let prop_name = serde_json::to_value(prop)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let mut fresh = Vec::new();
        for a in animate.unwrap_or_default() {
            let v = serde_json::to_value(a).unwrap_or(Value::Null);
            if v.get("prop").and_then(Value::as_str) != Some(prop_name.as_str()) {
                return Err(Box::new(ed(
                    i,
                    "edit_invalid_command",
                    target,
                    format!("every animation in `animate` must animate \"{prop_name}\""),
                    vec!["Fix the `prop` of the animations or the command's `prop`.".into()],
                )));
            }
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
        let (_, idx) = split_last(&ptr);
        self.tracks_mut(i)?.remove(idx);
        self.changes.push(Change::Pointer(ptr));
        Ok(())
    }

    fn set_marker(&mut self, i: usize, name: &str, time: &Time, ripple: bool) -> Result<(), Fail> {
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
        let new_value = time_value(time).map_err(|why| {
            fail(
                format!("`time`: {why}"),
                "Use a finite number of seconds or a time expression.",
            )
        })?;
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
        if ripple {
            if let Some(old) = &old {
                let (Some(old_s), Some(new_s)) = (old.as_f64(), new_value.as_f64()) else {
                    return Err(fail(
                        format!("ripple needs numeric times, but marker \"{name}\" or its new time is an expression"),
                        "Give plain seconds, or set `ripple` to false.",
                    ));
                };
                let delta = new_s - old_s;
                for (key, v) in markers.iter_mut() {
                    if key == name {
                        continue;
                    }
                    let Some(s) = v.as_f64().filter(|s| *s > old_s) else {
                        continue;
                    };
                    let moved = ((s + delta) * 1e9).round() / 1e9;
                    if let Some(n) = serde_json::Number::from_f64(moved) {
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
fn split_last(ptr: &str) -> (String, usize) {
    let (head, last) = ptr.rsplit_once('/').unwrap_or(("", ptr));
    (head.to_string(), last.parse().unwrap_or(0))
}

/// The ids of a node and of everything below it.
fn collect_ids(node: &Value, out: &mut Vec<String>) {
    if let Some(id) = node.get("id").and_then(Value::as_str) {
        out.push(id.to_string());
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for c in children {
            collect_ids(c, out);
        }
    }
}

fn time_value(t: &Time) -> Result<Value, String> {
    match t {
        Time::Seconds(s) => serde_json::Number::from_f64(*s)
            .map(Value::Number)
            .ok_or_else(|| "the time is not a finite number".to_string()),
        Time::Expr(e) => Ok(Value::String(e.clone())),
    }
}
