//! The published (authoring) schema, checked with an independent draft 2020-12
//! validator: it must accept every document that passes the structural stage
//! of `check`, and still reject what is structurally wrong in any case.

use std::path::{Path, PathBuf};

use fastframes_doc::{
    authoring_schema, bind, json_schema, validate_structure, BindInputs, SchemaKind, Severity,
};
use serde_json::{json, Value};

struct Validator {
    schemas: boon::Schemas,
    index: boon::SchemaIndex,
}

impl Validator {
    fn new(schema: Value) -> Self {
        let mut schemas = boon::Schemas::new();
        let mut compiler = boon::Compiler::new();
        compiler.set_default_draft(boon::Draft::V2020_12);
        compiler
            .add_resource("mem:///schema.json", schema)
            .expect("schema resource");
        let index = compiler
            .compile("mem:///schema.json", &mut schemas)
            .unwrap_or_else(|e| panic!("the schema does not compile: {e:#}"));
        Validator { schemas, index }
    }

    fn errors(&self, instance: &Value) -> Option<String> {
        self.schemas
            .validate(instance, self.index)
            .err()
            .map(|e| format!("{e:#}"))
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn json_files(dir: &Path, suffix: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            json_files(&path, suffix, out);
        } else if path.to_string_lossy().ends_with(suffix) {
            out.push(path);
        }
    }
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// What `check` decides at the structural stage, without a job.
fn structurally_valid(raw: &Value) -> bool {
    let (bound, diags) = bind(raw, &BindInputs::default());
    diags
        .iter()
        .chain(validate_structure(SchemaKind::Document, &bound.value).iter())
        .all(|d| d.severity != Severity::Error)
}

#[test]
fn every_repository_document_validates_against_the_published_schema() {
    let root = repo_root();
    let mut docs = Vec::new();
    for dir in ["examples", "docs/examples", "bench/scenes"] {
        json_files(&root.join(dir), ".ff.json", &mut docs);
    }
    docs.sort();
    assert!(docs.len() >= 7, "found only {docs:?}");
    let validator = Validator::new(authoring_schema(SchemaKind::Document));
    let bound_only = Validator::new(json_schema(SchemaKind::Document));
    let mut rejected_by_bound_schema = 0;
    for path in &docs {
        let raw = read(path);
        assert!(
            structurally_valid(&raw),
            "{} does not pass the structural stage",
            path.display()
        );
        if let Some(e) = validator.errors(&raw) {
            panic!("{} is rejected by the schema:\n{e}", path.display());
        }
        if bound_only.errors(&raw).is_some() {
            rejected_by_bound_schema += 1;
        }
    }
    // The example takes text fields from a style: the bound-document schema
    // rejects it, which is the gap the authoring schema closes.
    assert!(rejected_by_bound_schema > 0);

    let mut components = Vec::new();
    json_files(&root.join("examples"), ".ffc.json", &mut components);
    json_files(&root.join("crates/doc/std"), ".ffc.json", &mut components);
    assert!(components.len() >= 2, "found only {components:?}");
    let validator = Validator::new(authoring_schema(SchemaKind::Component));
    for path in &components {
        if let Some(e) = validator.errors(&read(path)) {
            panic!("{} is rejected by the schema:\n{e}", path.display());
        }
    }

    let mut jobs = Vec::new();
    json_files(&root.join("examples"), ".job.json", &mut jobs);
    let validator = Validator::new(authoring_schema(SchemaKind::Job));
    for path in &jobs {
        if let Some(e) = validator.errors(&read(path)) {
            panic!("{} is rejected by the schema:\n{e}", path.display());
        }
    }
}

fn doc_with(clips: Value) -> Value {
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 320, "height": 240, "fps": "$fps"},
        "assets": {"fonts": {"main": {"src": "m.ttf"}}},
        "inputs": {
            "size": {"type": "number", "default": 40},
            "fps": {"type": "number", "default": 30},
            "align": {"type": "enum", "options": ["left", "center"], "default": "center"},
            "muted": {"type": "bool", "default": true},
            "kind": {"type": "text", "default": "rect"},
            "box": {"type": "number", "default": 0}
        },
        "tokens": {"accent": "#ff0000", "card": {"x": 1, "y": 2, "w": 30, "h": 40}},
        "styles": {"caption": {"font": "main", "size": 48, "text": "Hello"}},
        "tracks": [{"id": "a", "clips": clips}]
    })
}

#[test]
fn bindings_and_style_supplied_fields_are_accepted() {
    let raw = doc_with(json!([
        {"type": "text", "id": "t1", "dur": 1, "font": "main", "size": "$size",
         "text": "Hi", "align": "$align", "fill": "$tokens.accent"},
        {"type": "text", "id": "t2", "dur": 1, "style": "caption"},
        {"type": "rect", "id": "r1", "dur": 1, "box": "$tokens.card",
         "transform": {"translate": {"x": "$box", "y": 0}}},
        {"type": "$kind", "id": "r2", "dur": 1}
    ]));
    assert!(structurally_valid(&raw));
    let validator = Validator::new(authoring_schema(SchemaKind::Document));
    if let Some(e) = validator.errors(&raw) {
        panic!("rejected:\n{e}");
    }
}

#[test]
fn structural_errors_are_still_rejected() {
    let validator = Validator::new(authoring_schema(SchemaKind::Document));
    let cases = [
        // Unknown field.
        json!([{"type": "rect", "id": "r", "dur": 1, "colour": "#fff"}]),
        // Unknown node type.
        json!([{"type": "blob", "id": "r", "dur": 1}]),
        // Required field missing and no style to supply it. (`text` is not
        // required by the schema since `spans` may replace it.)
        json!([{"type": "text", "id": "t", "dur": 1, "font": "main", "text": "Hi"}]),
        // A literal string where a number goes.
        json!([{"type": "rect", "id": "r", "dur": 1, "opacity": "half"}]),
        // A node without an id, even with a style.
        json!([{"type": "text", "style": "caption", "dur": 1}]),
    ];
    for clips in cases {
        let raw = doc_with(clips.clone());
        assert!(!structurally_valid(&raw), "{clips}");
        assert!(validator.errors(&raw).is_some(), "accepted: {clips}");
    }
}

#[test]
fn nine_effects_are_rejected_by_the_published_schema() {
    let validator = Validator::new(authoring_schema(SchemaKind::Document));
    let one = json!({"type": "invert", "amount": 1});
    let raw =
        doc_with(json!([{"type": "rect", "id": "r", "dur": 1, "effects": vec![one.clone(); 9]}]));
    assert!(validator.errors(&raw).is_some(), "9 effects accepted");
    let raw = doc_with(json!([{"type": "rect", "id": "r", "dur": 1, "effects": vec![one; 8]}]));
    if let Some(e) = validator.errors(&raw) {
        panic!("8 effects rejected:\n{e}");
    }
    let text = authoring_schema(SchemaKind::Document).to_string();
    assert!(text.contains("\"maxItems\":8"), "maxItems 8 in the schema");
}
