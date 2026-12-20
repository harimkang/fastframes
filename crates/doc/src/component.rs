//! Component loading, parameter checking and binding.
//!
//! A component file is read through the [`Loader`] (`components/<name>@<rev>.ffc.json`
//! next to the document) and falls back to the embedded `std/` set. An
//! instance's `vars` are checked against the component's `params`, bound into
//! the component body with the same `$name` rule as document inputs, and the
//! result is validated and deserialized like any other component file.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::bind::{bind, BindInputs};
use crate::diag::{Diagnostic, Target};
use crate::model::{ComponentFile, InputDecl, InputType};
use crate::resolve::Loader;
use crate::schema::{child_pointer, error, validate_structure, SchemaKind};
use crate::std_components;
use crate::syntax::parse_color;

/// Components may nest at most this deep (the instance being expanded counts);
/// a chain reaching it is reported as a cycle.
pub const MAX_COMPONENT_DEPTH: usize = 16;

/// Parses `<name>@<revision>`. The name is one or more `/`-separated segments
/// of `[A-Za-z0-9_-]`; the revision is a non-negative integer.
pub fn parse_component_ref(s: &str) -> Result<(String, u32), String> {
    let (name, rev) = s
        .rsplit_once('@')
        .ok_or_else(|| format!("{s:?} has no revision; write \"<name>@<revision>\""))?;
    let revision: u32 = rev
        .parse()
        .map_err(|_| format!("the revision in {s:?} must be a whole number"))?;
    let segment_ok = |seg: &str| {
        !seg.is_empty()
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    if name.is_empty() || !name.split('/').all(segment_ok) {
        return Err(format!(
            "the component name in {s:?} must be segments of letters, digits, `_` and `-` separated by `/`"
        ));
    }
    Ok((name.to_string(), revision))
}

/// Why a component file could not be loaded.
#[derive(Clone, Debug)]
pub(crate) enum LoadError {
    NotFound(String),
    Invalid(String),
}

/// Reads component files once per reference.
pub(crate) struct ComponentSource<'a> {
    loader: &'a dyn Loader,
    cache: BTreeMap<String, Result<Value, LoadError>>,
}

impl<'a> ComponentSource<'a> {
    pub fn new(loader: &'a dyn Loader) -> Self {
        ComponentSource {
            loader,
            cache: BTreeMap::new(),
        }
    }

    /// Every component file that was read successfully.
    pub fn loaded(&self) -> impl Iterator<Item = &Value> {
        self.cache.values().filter_map(|r| r.as_ref().ok())
    }

    pub fn raw(&mut self, name: &str, revision: u32) -> Result<Value, LoadError> {
        let key = format!("{name}@{revision}");
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let loaded = self.load(name, revision, &key);
        self.cache.insert(key, loaded.clone());
        loaded
    }

    fn load(&self, name: &str, revision: u32, key: &str) -> Result<Value, LoadError> {
        let path = format!("components/{key}.ffc.json");
        let text = match self.loader.read(&path) {
            Ok(bytes) => String::from_utf8(bytes)
                .map_err(|_| LoadError::Invalid(format!("{path} is not valid UTF-8")))?,
            Err(reason) => match std_components::embedded(name, revision) {
                Some(text) => text.to_string(),
                None => {
                    let hint = if name.starts_with("std/") {
                        format!("there is no embedded component {key}")
                    } else {
                        format!("could not read {path}: {reason}")
                    };
                    return Err(LoadError::NotFound(hint));
                }
            },
        };
        serde_json::from_str(&text)
            .map_err(|e| LoadError::Invalid(format!("{key} is not valid JSON: {e}")))
    }
}

/// Problems of an input declaration (a document input or a component param)
/// that make it unusable or carry fields that would be ignored, as
/// `(field, message)`; the field is empty when the name itself is wrong.
pub(crate) fn decl_problems(name: &str, decl: &InputDecl) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if name == "tokens" {
        out.push((
            "",
            "the name \"tokens\" is reserved for `$tokens.<name>`".to_string(),
        ));
    } else if !crate::resolve::is_valid_name(name) {
        out.push((
            "",
            format!(
                "the name \"{name}\" can never be referenced: use letters, digits, `_` and `-`, starting with a letter or `_`"
            ),
        ));
    }
    let numeric = matches!(decl.kind, InputType::Number | InputType::Duration);
    if decl.options.is_some() && decl.kind != InputType::Enum {
        out.push((
            "options",
            "`options` applies only to enum inputs".to_string(),
        ));
    }
    if decl.kind == InputType::Enum && decl.options.as_ref().is_none_or(Vec::is_empty) {
        out.push((
            "options",
            "an enum input needs a non-empty `options` list".to_string(),
        ));
    }
    for (field, v) in [("min", decl.min), ("max", decl.max)] {
        if v.is_some() && !numeric {
            out.push((
                field,
                format!("`{field}` applies only to number and duration inputs"),
            ));
        }
    }
    if let (Some(min), Some(max)) = (decl.min, decl.max) {
        if min > max {
            out.push(("min", format!("`min` {min} is above `max` {max}")));
        }
    }
    out
}

/// Checks `value` against an input declaration.
pub fn check_value(decl: &InputDecl, value: &Value) -> Result<(), String> {
    let wrong = |expected: &str| format!("expected {expected}, got {value}");
    match decl.kind {
        InputType::Text | InputType::Image | InputType::Video | InputType::Audio => value
            .is_string()
            .then_some(())
            .ok_or_else(|| wrong("a string")),
        InputType::Number | InputType::Duration => {
            let n = value.as_f64().ok_or_else(|| wrong("a number"))?;
            if decl.kind == InputType::Duration && n < 0.0 {
                return Err(format!("a duration cannot be negative, got {n}"));
            }
            if let Some(min) = decl.min {
                if n < min {
                    return Err(format!("{n} is below the minimum {min}"));
                }
            }
            if let Some(max) = decl.max {
                if n > max {
                    return Err(format!("{n} is above the maximum {max}"));
                }
            }
            Ok(())
        }
        InputType::Color => {
            let s = value.as_str().ok_or_else(|| wrong("a color string"))?;
            parse_color(s).map(|_| ())
        }
        InputType::Bool => value
            .is_boolean()
            .then_some(())
            .ok_or_else(|| wrong("true or false")),
        InputType::Enum => {
            let s = value.as_str().ok_or_else(|| wrong("a string"))?;
            let options = decl.options.as_deref().unwrap_or(&[]);
            if options.iter().any(|o| o == s) {
                Ok(())
            } else {
                Err(format!("{s:?} is not one of: {}", options.join(", ")))
            }
        }
        InputType::Cues => {
            let ok = value.is_array()
                || value
                    .as_object()
                    .is_some_and(|o| o.len() == 1 && o.get("src").is_some_and(Value::is_string));
            ok.then_some(())
                .ok_or_else(|| wrong("an array of cues or {\"src\": path}"))
        }
    }
}

fn input_error(code: &str, path: String, name: &str, message: String, next: String) -> Diagnostic {
    let mut d = error(code, path, message, vec![next]);
    d.target = Some(Target {
        kind: "input".into(),
        id: name.into(),
    });
    d
}

/// Where an instance sits, for diagnostics.
#[derive(Clone, Copy)]
pub(crate) struct InstanceSite<'a> {
    /// The component reference, `<name>@<revision>`.
    pub label: &'a str,
    pub name: &'a str,
    pub revision: u32,
    /// JSON pointer of the instance node.
    pub pointer: &'a str,
}

/// Validates `vars` against the component's `params`, binds them into the
/// body and returns the typed component file.
pub(crate) fn instantiate(
    raw: &Value,
    vars: Option<&Value>,
    tokens: &Map<String, Value>,
    site: &InstanceSite<'_>,
) -> Result<ComponentFile, Vec<Diagnostic>> {
    let InstanceSite {
        label,
        name,
        revision,
        pointer,
    } = *site;
    let component_error = |code: &str, message: String, next: &str| {
        let mut d = error(code, pointer, message, vec![next.to_string()]);
        d.target = Some(Target {
            kind: "component".into(),
            id: label.into(),
        });
        d
    };

    let params: BTreeMap<String, InputDecl> = match raw
        .get("params")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
    {
        Ok(Some(p)) => p,
        Ok(None) => BTreeMap::new(),
        Err(e) => {
            return Err(vec![component_error(
                "invalid_component",
                format!("component \"{label}\" has invalid params: {e}"),
                "Fix the `params` of the component file.",
            )])
        }
    };

    let mut diags = Vec::new();
    for (key, decl) in &params {
        for (_, why) in decl_problems(key, decl) {
            diags.push(component_error(
                "invalid_component",
                format!("component \"{label}\" param \"{key}\": {why}"),
                "Fix the `params` of the component file.",
            ));
        }
    }
    if !diags.is_empty() {
        return Err(diags);
    }
    let empty = Map::new();
    let vars_obj = match vars {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(o)) => o,
        Some(other) => {
            return Err(vec![input_error(
                "invalid_param",
                child_pointer(pointer, "vars"),
                "vars",
                format!("`vars` must be an object, got {other}"),
                "Write `vars` as {\"<param>\": value}.".into(),
            )])
        }
    };
    let vars_ptr = child_pointer(pointer, "vars");
    let known: Vec<&str> = params.keys().map(String::as_str).collect();
    for (key, value) in vars_obj {
        match params.get(key) {
            None => diags.push(input_error(
                "unknown_param",
                child_pointer(&vars_ptr, key),
                key,
                format!("component \"{label}\" has no param \"{key}\""),
                format!(
                    "Use one of its params: {}.",
                    if known.is_empty() {
                        "(none)".to_string()
                    } else {
                        known.join(", ")
                    }
                ),
            )),
            Some(decl) => {
                if let Err(reason) = check_value(decl, value) {
                    diags.push(input_error(
                        "invalid_param",
                        child_pointer(&vars_ptr, key),
                        key,
                        format!("param \"{key}\" of component \"{label}\": {reason}"),
                        format!(
                            "Give \"{key}\" a value of type {}.",
                            format!("{:?}", decl.kind).to_lowercase()
                        ),
                    ));
                }
            }
        }
    }
    for (key, decl) in &params {
        if vars_obj.contains_key(key) {
            continue;
        }
        match &decl.default {
            Some(default) => {
                if let Err(reason) = check_value(decl, default) {
                    diags.push(input_error(
                        "invalid_param",
                        vars_ptr.clone(),
                        key,
                        format!(
                            "the default of param \"{key}\" in component \"{label}\" is invalid: {reason}"
                        ),
                        "Fix the default in the component file or pass the param in `vars`.".into(),
                    ));
                }
            }
            None => diags.push(input_error(
                "missing_param",
                vars_ptr.clone(),
                key,
                format!("param \"{key}\" of component \"{label}\" has no value and no default"),
                format!("Add \"{key}\" to the instance's `vars`."),
            )),
        }
    }
    if !diags.is_empty() {
        return Err(diags);
    }

    // Bind: `vars` supply values, defaults cover the rest.
    let extra = BindInputs {
        inputs: vars_obj
            .iter()
            .filter(|(k, _)| params.contains_key(*k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        tokens: tokens.clone(),
        overrides: Vec::new(),
    };
    let (mut bound, bind_diags) = bind(raw, &extra);
    // The tokens section `bind` adds is the document's; it is not part of
    // the component file format. One the file itself has is left in place,
    // so structural validation reports it as an unknown field.
    if raw.get("tokens").is_none() {
        if let Some(root) = bound.value.as_object_mut() {
            root.remove("tokens");
        }
    }
    let mut found: Vec<Diagnostic> = bind_diags
        .into_iter()
        .filter(|d| d.code != "missing_input")
        .collect();
    found.extend(validate_structure(SchemaKind::Component, &bound.value));
    if !found.is_empty() {
        crate::bind::annotate_origins(&mut found, &bound.origins);
        return Err(found.into_iter().map(|d| relocate(d, site)).collect());
    }
    let file: ComponentFile = match serde_json::from_value(bound.value) {
        Ok(f) => f,
        Err(e) => {
            return Err(vec![component_error(
                "invalid_component",
                format!("component \"{label}\" could not be read: {e}"),
                "Check the component file against the component schema.",
            )])
        }
    };
    if file.name != name || file.revision != revision {
        return Err(vec![component_error(
            "invalid_component",
            format!(
                "the file for \"{label}\" declares itself as \"{}@{}\"",
                file.name, file.revision
            ),
            "Make `name` and `revision` in the file match the reference.",
        )]);
    }
    let size_ok = |v: f64| v.is_finite() && v > 0.0;
    if !size_ok(file.size.w) || !size_ok(file.size.h) {
        return Err(vec![component_error(
            "invalid_component",
            format!("component \"{label}\" must have a positive size"),
            "Set `size.w` and `size.h` above zero.",
        )]);
    }
    Ok(file)
}

/// A diagnostic about a component file, moved to the instance that used it.
fn relocate(mut d: Diagnostic, site: &InstanceSite<'_>) -> Diagnostic {
    d.message = format!(
        "component \"{}\" at {}: {}",
        site.label,
        if d.path.is_empty() { "/" } else { &d.path },
        d.message
    );
    d.path = site.pointer.to_string();
    d.target = Some(Target {
        kind: "component".into(),
        id: site.label.to_string(),
    });
    if d.next.is_empty() {
        d.next.push("Fix the component file.".into());
    }
    d
}
