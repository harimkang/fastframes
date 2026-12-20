//! Binding: overrides, tokens, inputs and styles applied to a raw document.
//!
//! Everything here works on `serde_json::Value`, before typed deserialization,
//! because a binding such as `"$title"` may sit where a number is expected. A
//! wrongly typed bound value is caught afterwards by running
//! [`validate_structure`](crate::schema::validate_structure) on the result;
//! [`annotate_origins`] then names the binding the value came from.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::diag::{Diagnostic, Target};
use crate::model::Override;
use crate::schema::{child_pointer, error, validate_structure, SchemaKind};

/// Values supplied from outside the document, typically by a job file.
#[derive(Clone, Debug, Default)]
pub struct BindInputs {
    pub inputs: Map<String, Value>,
    pub tokens: Map<String, Value>,
    pub overrides: Vec<Override>,
}

/// A document with every binding applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Bound {
    pub value: Value,
    /// JSON pointer of a replaced value -> the binding it came from (`"$title"`,
    /// `"$tokens.accent"`).
    pub origins: BTreeMap<String, String>,
}

/// Applies overrides, merges tokens, replaces `$input` / `$tokens.name`
/// bindings and merges named styles into nodes, in that order.
///
/// Returns the bound document even when diagnostics were produced; values that
/// could not be bound are left as they were.
pub fn bind(raw: &Value, extra: &BindInputs) -> (Bound, Vec<Diagnostic>) {
    let mut value = raw.clone();
    let mut diags = Vec::new();
    let mut origins = BTreeMap::new();

    apply_overrides(&mut value, extra, &mut origins, &mut diags);
    let tokens = merge_tokens(&mut value, &extra.tokens);
    replace_bindings(&mut value, extra, &tokens, &mut origins, &mut diags);
    merge_styles(&mut value, &mut origins, &mut diags);

    let mut seen = std::collections::BTreeSet::new();
    diags.retain(|d| seen.insert((d.code.clone(), d.path.clone(), d.message.clone())));
    (Bound { value, origins }, diags)
}

/// Appends `(from $name)` to diagnostics whose pointer is a bound value or
/// lies below one (matched on a `/` boundary; the longest match wins).
pub fn annotate_origins(diags: &mut [Diagnostic], origins: &BTreeMap<String, String>) {
    for d in diags {
        let found = origins
            .iter()
            .filter(|(ptr, _)| {
                d.path == **ptr
                    || d.path
                        .strip_prefix(ptr.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|(ptr, _)| ptr.len());
        if let Some((_, origin)) = found {
            d.message = format!("{} (from {origin})", d.message);
        }
    }
}

/// The JSON pointer of the node with the given id, searching tracks, groups,
/// masks and a component file's `nodes`.
pub fn find_node_pointer(raw: &Value, id: &str) -> Option<String> {
    node_pointers(raw).into_iter().find(|ptr| {
        raw.pointer(ptr)
            .and_then(|n| n.get("id"))
            .and_then(Value::as_str)
            == Some(id)
    })
}

/// Pointers of every node, in document order.
fn node_pointers(raw: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(tracks) = raw.get("tracks").and_then(Value::as_array) {
        for (i, track) in tracks.iter().enumerate() {
            let base = format!("/tracks/{i}/clips");
            if let Some(clips) = track.get("clips").and_then(Value::as_array) {
                collect_nodes(clips, &base, &mut out);
            }
        }
    }
    if let Some(nodes) = raw.get("nodes").and_then(Value::as_array) {
        collect_nodes(nodes, "/nodes", &mut out);
    }
    out
}

fn collect_nodes(nodes: &[Value], base: &str, out: &mut Vec<String>) {
    for (i, node) in nodes.iter().enumerate() {
        let ptr = format!("{base}/{i}");
        out.push(ptr.clone());
        for (key, list) in crate::tree::child_lists(node) {
            collect_nodes(list, &format!("{ptr}/{key}"), out);
        }
    }
}

fn node_target(raw: &Value, ptr: &str) -> Option<Target> {
    let id = raw.pointer(ptr)?.get("id")?.as_str()?;
    Some(Target {
        kind: "node".into(),
        id: id.into(),
    })
}

// ---------------------------------------------------------------------------
// Overrides
// ---------------------------------------------------------------------------

/// Top-level keys an override may not set: they identify or structure a node.
/// Node fields an override may not set: identity, and the fields that hold
/// nodes (whose own fields stay reachable by id).
const OVERRIDE_FORBIDDEN: [&str; 5] = ["id", "type", "children", "mask", "style"];

fn apply_overrides(
    value: &mut Value,
    extra: &BindInputs,
    origins: &mut BTreeMap<String, String>,
    diags: &mut Vec<Diagnostic>,
) {
    // document pointer created by an override -> (override index, dotted path)
    let mut created: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let overrides: &[Override] = &extra.overrides;

    for (index, ov) in overrides.iter().enumerate() {
        let job_path = format!("/overrides/{index}");
        let Some(node_ptr) = find_node_pointer(value, &ov.id) else {
            let (code, message, next) = if ov.id.contains('/') {
                (
                    "override_component_internal",
                    format!(
                        "override targets \"{}\", which is inside an expanded component",
                        ov.id
                    ),
                    vec![
                        "Set the component's `vars` or a parameter instead of overriding its inner nodes."
                            .to_string(),
                    ],
                )
            } else {
                (
                    "override_unknown_id",
                    format!("override targets \"{}\", but no node has that id", ov.id),
                    vec!["Use the id of a node in the document.".to_string()],
                )
            };
            diags.push(error(code, format!("{job_path}/id"), message, next));
            continue;
        };
        let target = node_target(value, &node_ptr);
        for (dotted, new_value) in &ov.set {
            let set_path = child_pointer(&format!("{job_path}/set"), dotted);
            let first = dotted.split('.').next().unwrap_or("");
            if OVERRIDE_FORBIDDEN.contains(&first) {
                let mut d = error(
                    "override_forbidden_path",
                    set_path,
                    format!(
                        "override of \"{dotted}\" on node \"{}\" is not allowed: \"{first}\" is structural",
                        ov.id
                    ),
                    vec![format!("Remove \"{dotted}\" from the override.")],
                );
                d.target = target.clone();
                diags.push(d);
                continue;
            }
            if dotted.contains('.') {
                if let Err(reason) = seed_from_style(value, &node_ptr, first, extra) {
                    let mut d = error(
                        "override_invalid_path",
                        set_path,
                        format!(
                            "override of \"{dotted}\" on node \"{}\" cannot be applied: {reason}, so the value it would change is unknown",
                            ov.id
                        ),
                        vec!["Make the style's binding resolvable, or override the whole field.".to_string()],
                    );
                    d.target = target.clone();
                    diags.push(d);
                    continue;
                }
            }
            match set_dotted(value, &node_ptr, dotted, new_value.clone()) {
                Ok(pointers) => {
                    for (p, mark) in pointers {
                        if mark {
                            origins.insert(
                                p.clone(),
                                format!("override of \"{dotted}\" on \"{}\"", ov.id),
                            );
                        }
                        created.insert(p, (index, dotted.clone()));
                    }
                }
                Err(reason) => {
                    let mut d = error(
                        "override_invalid_path",
                        set_path,
                        format!(
                            "override of \"{dotted}\" on node \"{}\" is not possible: {reason}",
                            ov.id
                        ),
                        vec!["Use a field that exists on this node type.".to_string()],
                    );
                    d.target = target.clone();
                    diags.push(d);
                }
            }
        }
    }

    if created.is_empty() {
        return;
    }
    // Let structural validation decide whether the created paths exist in the
    // node's schema: an unknown field at a pointer an override created means
    // the override path is invalid.
    let kind = if value.get("format").and_then(Value::as_str) == Some("fastframes-component") {
        SchemaKind::Component
    } else {
        SchemaKind::Document
    };
    let mut found: Vec<(usize, &str, Diagnostic)> = Vec::new();
    for d in validate_structure(kind, value) {
        if d.code != "unknown_field" {
            continue;
        }
        if let Some((index, dotted)) = created.get(&d.path) {
            let ov = &overrides[*index];
            let mut diag = error(
                "override_invalid_path",
                child_pointer(&format!("/overrides/{index}/set"), dotted),
                format!(
                    "override of \"{dotted}\" on node \"{}\": {}",
                    ov.id, d.message
                ),
                vec!["Use a field that exists on this node type.".to_string()],
            );
            diag.target = d.target;
            found.push((*index, dotted.as_str(), diag));
        }
    }
    found.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    diags.extend(found.into_iter().map(|(_, _, d)| d));
}

/// Before a nested override (`box.x`) on a node that does not have the field
/// itself but takes it from its style, copies the style's value onto the node
/// so the override lands on top of it instead of replacing it. The copied
/// value is still raw: its bindings are replaced later like any other.
/// Precedence stays style < node < override.
/// Returns whether a value was copied.
/// A style named through a binding (`"$tokens.st"`, `"$variant"`) is
/// resolved first, with the job's tokens and inputs over the document's; a
/// name that cannot be resolved is an `Err` with the reason, since the
/// override would otherwise land on the wrong value.
/// Returns whether a value was copied.
pub(crate) fn seed_from_style(
    root: &mut Value,
    node_ptr: &str,
    key: &str,
    extra: &BindInputs,
) -> Result<bool, String> {
    let Some(node) = root.pointer(node_ptr).and_then(Value::as_object) else {
        return Ok(false);
    };
    if node.contains_key(key) {
        return Ok(false);
    }
    let Some(written) = node.get("style") else {
        return Ok(false);
    };
    let style_name = resolve_style_name(root, written, extra)?;
    let Some(style_value) = root
        .get("styles")
        .and_then(|s| s.get(&style_name))
        .and_then(|s| s.get(key))
        .cloned()
    else {
        return Ok(false);
    };
    Ok(
        match root.pointer_mut(node_ptr).and_then(Value::as_object_mut) {
            Some(node) => {
                node.insert(key.to_string(), style_value);
                true
            }
            None => false,
        },
    )
}

/// The style name a node's `style` value stands for: the string itself, or
/// the value of the token or input it binds to (job values first, then the
/// document's tokens and declaration defaults).
fn resolve_style_name(root: &Value, written: &Value, extra: &BindInputs) -> Result<String, String> {
    let Some(s) = written.as_str() else {
        return Err(format!("its style {written} is not a string"));
    };
    let value = match parse_binding(s) {
        None => return Ok(s.to_string()),
        Some(Binding::ReservedTokens) => None,
        Some(Binding::Token(name)) => extra
            .tokens
            .get(name)
            .or_else(|| root.get("tokens").and_then(|t| t.get(name)))
            .cloned(),
        Some(Binding::Input(name)) => {
            let decl = ["inputs", "params"]
                .iter()
                .find_map(|k| root.get(*k).and_then(|d| d.get(name)));
            decl.and_then(|d| extra.inputs.get(name).or_else(|| d.get("default")))
                .cloned()
        }
    };
    match value {
        Some(Value::String(name)) => Ok(name),
        Some(other) => Err(format!(
            "its style \"{s}\" stands for {other}, which is not a style name"
        )),
        None => Err(format!("its style \"{s}\" cannot be resolved")),
    }
}

/// Sets `dotted` below the node at `node_ptr`, creating objects on the way.
/// Returns the pointer of every segment along the path, each flagged when the
/// override created or replaced the value there.
fn set_dotted(
    root: &mut Value,
    node_ptr: &str,
    dotted: &str,
    new_value: Value,
) -> Result<Vec<(String, bool)>, String> {
    if dotted.is_empty() {
        return Err("the path is empty".into());
    }
    let segments: Vec<&str> = dotted.split('.').collect();
    if segments.iter().any(|s| s.is_empty()) {
        return Err("the path has an empty segment".into());
    }
    let mut pointers = Vec::new();
    let mut ptr = node_ptr.to_string();
    let mut cur = root
        .pointer_mut(node_ptr)
        .ok_or_else(|| "the node disappeared".to_string())?;
    for (i, seg) in segments.iter().enumerate() {
        ptr = child_pointer(&ptr, seg);
        pointers.push((ptr.clone(), false));
        let last = i + 1 == segments.len();
        match cur {
            Value::Object(map) => {
                if last {
                    map.insert((*seg).to_string(), new_value);
                    pointers[i].1 = true;
                    return Ok(pointers);
                }
                pointers[i].1 = map.get(*seg).is_none_or(Value::is_null);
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
                    .map_err(|_| format!("\"{seg}\" is not an array index"))?;
                let len = items.len();
                let slot = items
                    .get_mut(idx)
                    .ok_or_else(|| format!("index {idx} is out of range (length {len})"))?;
                if last {
                    *slot = new_value;
                    pointers[i].1 = true;
                    return Ok(pointers);
                }
                cur = slot;
            }
            other => {
                return Err(format!(
                    "\"{}\" is a {}, not an object",
                    segments[..i].join("."),
                    json_kind(other)
                ));
            }
        }
    }
    unreachable!("the loop returns on the last segment")
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

// ---------------------------------------------------------------------------
// Tokens and bindings
// ---------------------------------------------------------------------------

/// Merges job tokens over the document's `tokens` and stores the result back.
fn merge_tokens(value: &mut Value, job_tokens: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = value
        .get("tokens")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (k, v) in job_tokens {
        merged.insert(k.clone(), v.clone());
    }
    if !merged.is_empty() {
        if let Some(root) = value.as_object_mut() {
            root.insert("tokens".into(), Value::Object(merged.clone()));
        }
    }
    merged
}

/// What a `$...` string refers to.
enum Binding<'a> {
    Input(&'a str),
    Token(&'a str),
    /// `$tokens` on its own: the reserved name.
    ReservedTokens,
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A string that is exactly `$<input>` or `$tokens.<name>`.
fn parse_binding(s: &str) -> Option<Binding<'_>> {
    let rest = s.strip_prefix('$')?;
    if rest == "tokens" {
        return Some(Binding::ReservedTokens);
    }
    if let Some(name) = rest.strip_prefix("tokens.") {
        return is_name(name).then_some(Binding::Token(name));
    }
    is_name(rest).then_some(Binding::Input(rest))
}

/// Adds the name of every `$tokens.<name>` binding in `value` to `out`.
pub(crate) fn collect_token_refs(value: &Value, out: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::String(s) => {
            if let Some(Binding::Token(name)) = parse_binding(s) {
                out.insert(name.to_string());
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_token_refs(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_token_refs(v, out)),
        _ => {}
    }
}

fn replace_bindings(
    value: &mut Value,
    extra: &BindInputs,
    tokens: &Map<String, Value>,
    origins: &mut BTreeMap<String, String>,
    diags: &mut Vec<Diagnostic>,
) {
    // Declarations: a document's `inputs` or a component's `params`.
    let decls: Map<String, Value> = ["inputs", "params"]
        .iter()
        .filter_map(|k| value.get(*k).and_then(Value::as_object))
        .flat_map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())))
        .collect();
    let decl_section = if value.get("params").is_some()
        || value.get("format").and_then(Value::as_str) == Some("fastframes-component")
    {
        "params"
    } else {
        "inputs"
    };
    let ctx = BindCtx {
        extra,
        decls: &decls,
        tokens,
        decl_section,
    };
    let Some(root) = value.as_object_mut() else {
        return;
    };
    for (key, child) in root.iter_mut() {
        // Declaration sections hold literal data, not bindings.
        if matches!(key.as_str(), "inputs" | "params" | "tokens") {
            continue;
        }
        walk_bindings(child, &child_pointer("", key), &ctx, origins, diags);
    }
}

struct BindCtx<'a> {
    extra: &'a BindInputs,
    decls: &'a Map<String, Value>,
    tokens: &'a Map<String, Value>,
    /// Where a name is declared: `inputs` (documents) or `params` (components).
    decl_section: &'static str,
}

fn walk_bindings(
    value: &mut Value,
    ptr: &str,
    ctx: &BindCtx<'_>,
    origins: &mut BTreeMap<String, String>,
    diags: &mut Vec<Diagnostic>,
) {
    match value {
        Value::String(s) => {
            let Some(binding) = parse_binding(s) else {
                return;
            };
            let name = s.clone();
            match resolve_binding(&binding, &name, ptr, ctx) {
                Ok(v) => {
                    *value = v;
                    origins.insert(ptr.to_string(), name);
                }
                Err(d) => diags.push(*d),
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter_mut().enumerate() {
                walk_bindings(
                    item,
                    &child_pointer(ptr, &i.to_string()),
                    ctx,
                    origins,
                    diags,
                );
            }
        }
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                walk_bindings(v, &child_pointer(ptr, k), ctx, origins, diags);
            }
        }
        _ => {}
    }
}

fn resolve_binding(
    binding: &Binding<'_>,
    written: &str,
    ptr: &str,
    ctx: &BindCtx<'_>,
) -> Result<Value, Box<Diagnostic>> {
    match binding {
        Binding::ReservedTokens => Err(Box::new(error(
            "unknown_binding",
            ptr,
            "\"$tokens\" is reserved; write \"$tokens.<name>\" to use a token",
            vec!["Use \"$tokens.<name>\".".to_string()],
        ))),
        Binding::Token(name) => ctx.tokens.get(*name).cloned().ok_or_else(|| {
            Box::new(error(
                "unknown_binding",
                ptr,
                format!("\"{written}\" refers to a token that is not defined"),
                vec![format!("Define the token \"{name}\" in `tokens`.")],
            ))
        }),
        Binding::Input(name) => {
            let Some(decl) = ctx.decls.get(*name) else {
                return Err(Box::new(error(
                    "unknown_binding",
                    ptr,
                    format!("\"{written}\" refers to an input that is not declared"),
                    vec![format!("Declare \"{name}\" in `{}`.", ctx.decl_section)],
                )));
            };
            if let Some(v) = ctx.extra.inputs.get(*name) {
                return Ok(v.clone());
            }
            match decl.get("default") {
                Some(v) => Ok(v.clone()),
                None => Err(Box::new(error(
                    "missing_input",
                    ptr,
                    format!("input \"{name}\" has no value and no default"),
                    vec![format!(
                        "Supply a value for \"{name}\" or give it a default."
                    )],
                ))),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

/// Keys a style may not set: they identify or structure a node.
/// Node fields a style may not supply; the same rule as for overrides.
const STYLE_FORBIDDEN: [&str; 5] = ["id", "type", "style", "children", "mask"];

fn merge_styles(
    value: &mut Value,
    origins: &mut BTreeMap<String, String>,
    diags: &mut Vec<Diagnostic>,
) {
    let styles: Map<String, Value> = value
        .get("styles")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for ptr in node_pointers(value) {
        let Some(style_name) = value
            .pointer(&ptr)
            .and_then(|n| n.get("style"))
            .and_then(Value::as_str)
            .map(String::from)
        else {
            continue;
        };
        let style_ptr = child_pointer(&ptr, "style");
        let target = node_target(value, &ptr);
        let mut fail = |code: &str, message: String, next: String| {
            let mut d = error(code, style_ptr.clone(), message, vec![next]);
            d.target = target.clone();
            diags.push(d);
        };
        let Some(style) = styles.get(&style_name) else {
            fail(
                "unknown_style",
                format!("style \"{style_name}\" is not defined"),
                format!("Define \"{style_name}\" in `styles`."),
            );
            continue;
        };
        let Some(style) = style.as_object() else {
            fail(
                "invalid_value",
                format!("style \"{style_name}\" must be an object"),
                "Make the style an object of node fields.".to_string(),
            );
            continue;
        };
        let styles_base = child_pointer("/styles", &style_name);
        let Some(node) = value.pointer_mut(&ptr).and_then(Value::as_object_mut) else {
            continue;
        };
        for (key, v) in style {
            if STYLE_FORBIDDEN.contains(&key.as_str()) {
                let mut d = error(
                    "invalid_value",
                    child_pointer(&styles_base, key),
                    format!("style \"{style_name}\" may not set \"{key}\""),
                    vec![format!("Remove \"{key}\" from the style.")],
                );
                d.target = target.clone();
                diags.push(d);
                continue;
            }
            if node.contains_key(key) {
                continue;
            }
            node.insert(key.clone(), v.clone());
            // Carry binding origins from the style to the merged location.
            let from = child_pointer(&styles_base, key);
            let to = child_pointer(&ptr, key);
            let moved: Vec<(String, String)> = origins
                .iter()
                .filter_map(|(p, o)| {
                    let rest = p.strip_prefix(&from)?;
                    (rest.is_empty() || rest.starts_with('/'))
                        .then(|| (format!("{to}{rest}"), o.clone()))
                })
                .collect();
            origins.extend(moved);
        }
    }
}
