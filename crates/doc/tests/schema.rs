use std::fs;
use std::path::{Path, PathBuf};

use fastframes_doc::{
    json_schema, validate_structure, ComponentFile, Document, JobFile, SchemaKind,
};
use serde_json::{json, Value};

fn fixture(rel: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(rel);
    serde_json::from_str(&fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}")))
        .unwrap()
}

fn valid_fixtures() -> Vec<(PathBuf, SchemaKind)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/valid");
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let kind = if name.ends_with(".ff.json") {
            SchemaKind::Document
        } else if name.ends_with(".ffc.json") {
            SchemaKind::Component
        } else if name.ends_with(".job.json") {
            SchemaKind::Job
        } else {
            panic!("unexpected fixture {name}");
        };
        out.push((path, kind));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn summary(diags: &[fastframes_doc::Diagnostic]) -> Vec<(String, String)> {
    diags
        .iter()
        .map(|d| (d.code.clone(), d.path.clone()))
        .collect()
}

fn doc_with_clip(clip: Value) -> Value {
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 10, "height": 10, "fps": 30},
        "tracks": [{"id": "t", "clips": [clip]}]
    })
}

#[test]
fn three_independent_mistakes_yield_three_diagnostics() {
    let diags = validate_structure(
        SchemaKind::Document,
        &fixture("invalid/three_mistakes.ff.json"),
    );
    assert_eq!(
        summary(&diags),
        vec![
            (
                "unknown_field".to_string(),
                "/tracks/0/clips/0/colour".to_string()
            ),
            (
                "wrong_type".to_string(),
                "/tracks/0/clips/1/size".to_string()
            ),
            ("missing_field".to_string(), String::new()),
        ],
        "{diags:#?}"
    );
    assert!(diags[0].message.contains("allowed fields"));
    assert!(diags[0].fix.is_none());
    assert_eq!(diags[0].target.as_ref().unwrap().id, "r1");
    assert!(diags[2].message.contains("canvas"));
}

#[test]
fn missing_tracks_is_reported_at_the_root() {
    let diags = validate_structure(
        SchemaKind::Document,
        &fixture("invalid/missing_tracks.ff.json"),
    );
    assert_eq!(
        summary(&diags),
        vec![("missing_field".to_string(), String::new())]
    );
    assert!(diags[0].message.contains("tracks"));
}

#[test]
fn unknown_node_type_lists_valid_types() {
    let diags = validate_structure(SchemaKind::Document, &fixture("invalid/sparkle.ff.json"));
    assert_eq!(
        summary(&diags),
        vec![(
            "unknown_node_type".to_string(),
            "/tracks/0/clips/0/type".to_string()
        )]
    );
    for ty in [
        "rect",
        "ellipse",
        "path",
        "text",
        "captions",
        "image",
        "video",
        "audio",
        "group",
        "component",
        "external",
    ] {
        assert!(diags[0].message.contains(ty), "{}", diags[0].message);
    }
}

#[test]
fn unsupported_version_is_reported_alone() {
    let diags = validate_structure(SchemaKind::Document, &fixture("invalid/version2.ff.json"));
    assert_eq!(
        summary(&diags),
        vec![("unsupported_version".to_string(), "/version".to_string())]
    );
}

#[test]
fn format_must_match_the_file_kind() {
    let mut doc = fixture("valid/minimal.ff.json");
    doc["format"] = json!("fastframes-job");
    let diags = validate_structure(SchemaKind::Document, &doc);
    assert_eq!(
        summary(&diags),
        vec![("invalid_value".to_string(), "/format".to_string())]
    );

    let job = fixture("valid/render.job.json");
    assert!(validate_structure(SchemaKind::Job, &job).is_empty());
    assert!(validate_structure(SchemaKind::Component, &job)
        .iter()
        .any(|d| d.code == "invalid_value" && d.path == "/format"));
}

#[test]
fn schema_validates_every_valid_fixture_and_typed_parse_agrees() {
    let fixtures = valid_fixtures();
    assert!(fixtures.len() >= 4);
    for (path, kind) in fixtures {
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let diags = validate_structure(kind, &value);
        assert!(diags.is_empty(), "{path:?}: {diags:#?}");
        // After structural validation passes, typed deserialization must succeed.
        let typed = match kind {
            SchemaKind::Document => serde_json::from_value::<Document>(value).map(|_| ()),
            SchemaKind::Component => serde_json::from_value::<ComponentFile>(value).map(|_| ()),
            SchemaKind::Job => serde_json::from_value::<JobFile>(value).map(|_| ()),
        };
        typed.unwrap_or_else(|e| panic!("{path:?}: typed parse disagrees with schema: {e}"));
    }
}

#[test]
fn generated_schema_is_a_json_schema_with_pinned_format() {
    for kind in [SchemaKind::Document, SchemaKind::Component, SchemaKind::Job] {
        let schema = json_schema(kind);
        assert_eq!(schema["properties"]["format"]["const"], kind.format_name());
        assert_eq!(schema["properties"]["version"]["const"], 1);
        assert!(schema["$schema"].as_str().unwrap().contains("2020-12"));
    }
}

#[test]
fn unknown_field_is_reported_on_every_object() {
    // (description, document, expected pointer of the unknown field)
    let mut cases: Vec<(&str, Value, &str)> = Vec::new();

    let mut root = fixture("valid/minimal.ff.json");
    root["extra"] = json!(1);
    cases.push(("root", root, "/extra"));

    let mut canvas = fixture("valid/minimal.ff.json");
    canvas["canvas"]["extra"] = json!(1);
    cases.push(("canvas", canvas, "/canvas/extra"));

    let mut fps = fixture("valid/minimal.ff.json");
    fps["canvas"]["fps"] = json!({"num": 30, "den": 1, "extra": 1});
    cases.push(("rational fps", fps, "/canvas/fps/extra"));

    let mut track = fixture("valid/minimal.ff.json");
    track["tracks"] = json!([{"id": "t", "clips": [], "extra": 1}]);
    cases.push(("track", track, "/tracks/0/extra"));

    let clip_cases = [
        (
            "rect node",
            json!({"type": "rect", "id": "a", "dur": 1, "extra": 1}),
            "/tracks/0/clips/0/extra",
        ),
        (
            "box",
            json!({"type": "rect", "id": "a", "dur": 1, "box": {"x": 0, "extra": 1}}),
            "/tracks/0/clips/0/box/extra",
        ),
        (
            "transform",
            json!({"type": "rect", "id": "a", "dur": 1, "transform": {"extra": 1}}),
            "/tracks/0/clips/0/transform/extra",
        ),
        (
            "scale axes",
            json!({"type": "rect", "id": "a", "dur": 1, "transform": {"scale": {"x": 1, "y": 1, "z": 1}}}),
            "/tracks/0/clips/0/transform/scale/z",
        ),
        (
            "clip",
            json!({"type": "rect", "id": "a", "dur": 1, "clip": {"type": "rect", "extra": 1}}),
            "/tracks/0/clips/0/clip/extra",
        ),
        (
            "transition",
            json!({"type": "rect", "id": "a", "dur": 1, "transition": {"type": "slide", "dur": 1, "extra": 1}}),
            "/tracks/0/clips/0/transition/extra",
        ),
        (
            "stroke",
            json!({"type": "rect", "id": "a", "dur": 1, "stroke": {"color": "#fff", "width": 1, "extra": 1}}),
            "/tracks/0/clips/0/stroke/extra",
        ),
        (
            "shadow",
            json!({"type": "rect", "id": "a", "dur": 1, "shadow": {"dx": 0, "dy": 0, "blur": 1, "color": "#fff", "extra": 1}}),
            "/tracks/0/clips/0/shadow/extra",
        ),
        (
            "gradient",
            json!({"type": "rect", "id": "a", "dur": 1, "fill": {"type": "linear", "from": [0, 0], "to": [1, 1], "stops": [], "extra": 1}}),
            "/tracks/0/clips/0/fill/extra",
        ),
        (
            "gradient stop",
            json!({"type": "rect", "id": "a", "dur": 1, "fill": {"type": "radial", "center": [0, 0], "radius": 1, "stops": [{"offset": 0, "color": "#fff", "extra": 1}]}}),
            "/tracks/0/clips/0/fill/stops/0/extra",
        ),
        (
            "tween",
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [{"prop": "opacity", "to": 1, "dur": 1, "extra": 1}]}),
            "/tracks/0/clips/0/animate/0/extra",
        ),
        (
            "keyframe",
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [{"prop": "opacity", "keyframes": [{"t": 0, "value": 1, "extra": 1}]}]}),
            "/tracks/0/clips/0/animate/0/keyframes/0/extra",
        ),
        (
            "spring",
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [{"prop": "opacity", "to": 1, "dur": 1, "ease": {"type": "spring", "extra": 1}}]}),
            "/tracks/0/clips/0/animate/0/ease/extra",
        ),
        (
            "text node",
            json!({"type": "text", "id": "a", "dur": 1, "text": "x", "font": "f", "size": 1, "extra": 1}),
            "/tracks/0/clips/0/extra",
        ),
        (
            "text background",
            json!({"type": "text", "id": "a", "dur": 1, "text": "x", "font": "f", "size": 1, "background": {"fill": "#fff", "extra": 1}}),
            "/tracks/0/clips/0/background/extra",
        ),
        (
            "stagger",
            json!({"type": "text", "id": "a", "dur": 1, "text": "x", "font": "f", "size": 1, "stagger": {"unit": "char", "each": 1, "animate": [], "extra": 1}}),
            "/tracks/0/clips/0/stagger/extra",
        ),
        (
            "cue",
            json!({"type": "captions", "id": "a", "dur": 1, "font": "f", "size": 1, "cues": [{"text": "x", "start": 0, "end": 1, "extra": 1}]}),
            "/tracks/0/clips/0/cues/0/extra",
        ),
        (
            "cue word",
            json!({"type": "captions", "id": "a", "dur": 1, "font": "f", "size": 1, "cues": [{"text": "x", "start": 0, "end": 1, "words": [{"text": "x", "start": 0, "end": 1, "extra": 1}]}]}),
            "/tracks/0/clips/0/cues/0/words/0/extra",
        ),
        (
            "cues file",
            json!({"type": "captions", "id": "a", "dur": 1, "font": "f", "size": 1, "cues": {"src": "c.json", "extra": 1}}),
            "/tracks/0/clips/0/cues/extra",
        ),
        (
            "active style",
            json!({"type": "captions", "id": "a", "dur": 1, "font": "f", "size": 1, "cues": [], "active": {"extra": 1}}),
            "/tracks/0/clips/0/active/extra",
        ),
        (
            "trim",
            json!({"type": "video", "id": "a", "src": "a.mp4", "trim": {"extra": 1}}),
            "/tracks/0/clips/0/trim/extra",
        ),
        (
            "group child",
            json!({"type": "group", "id": "g", "dur": 1, "children": [{"type": "rect", "id": "a", "dur": 1, "extra": 1}]}),
            "/tracks/0/clips/0/children/0/extra",
        ),
        (
            "repeat node",
            json!({"type": "repeat", "id": "r", "dur": 1, "count": 2, "children": [], "extra": 1}),
            "/tracks/0/clips/0/extra",
        ),
        (
            "repeat offset",
            json!({"type": "repeat", "id": "r", "dur": 1, "count": 2, "children": [], "offset": {"x": 1, "extra": 1}}),
            "/tracks/0/clips/0/offset/extra",
        ),
        (
            "stack node",
            json!({"type": "stack", "id": "s", "dur": 1, "children": [], "extra": 1}),
            "/tracks/0/clips/0/extra",
        ),
        (
            "stack padding",
            json!({"type": "stack", "id": "s", "dur": 1, "children": [], "padding": {"top": 1, "extra": 1}}),
            "/tracks/0/clips/0/padding/extra",
        ),
        (
            "repeat child",
            json!({"type": "repeat", "id": "r", "dur": 1, "count": 2, "children": [{"type": "rect", "id": "a", "dur": 1, "extra": 1}]}),
            "/tracks/0/clips/0/children/0/extra",
        ),
        (
            "wiggle",
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [
                {"prop": "opacity", "wiggle": {"amp": 0.1, "freq": 2, "extra": 1}}]}),
            "/tracks/0/clips/0/animate/0/wiggle/extra",
        ),
    ];
    for (name, clip, ptr) in clip_cases {
        cases.push((name, doc_with_clip(clip), ptr));
    }

    let mut fonts = fixture("valid/minimal.ff.json");
    fonts["assets"] = json!({"fonts": {"main": {"src": "a.ttf", "extra": 1}}});
    cases.push(("font asset", fonts, "/assets/fonts/main/extra"));

    let mut input = fixture("valid/minimal.ff.json");
    input["inputs"] = json!({"a": {"type": "text", "extra": 1}});
    cases.push(("input decl", input, "/inputs/a/extra"));

    let mut comp = fixture("valid/minimal.ff.json");
    comp["components"] = json!({"a": {"ref": "x@1", "extra": 1}});
    cases.push(("component ref", comp, "/components/a/extra"));

    for (name, doc, ptr) in cases {
        let diags = validate_structure(SchemaKind::Document, &doc);
        assert!(
            diags
                .iter()
                .any(|d| d.code == "unknown_field" && d.path == ptr),
            "{name}: expected unknown_field at {ptr}, got {diags:#?}"
        );
    }

    // Component file and job file objects.
    let mut component = fixture("valid/lower.ffc.json");
    component["size"]["extra"] = json!(1);
    component["nodes"][0]["extra"] = json!(1);
    let paths = summary(&validate_structure(SchemaKind::Component, &component));
    assert!(
        paths.contains(&("unknown_field".into(), "/size/extra".into())),
        "{paths:?}"
    );
    assert!(
        paths.contains(&("unknown_field".into(), "/nodes/0/extra".into())),
        "{paths:?}"
    );

    let mut job = fixture("valid/render.job.json");
    job["document"]["extra"] = json!(1);
    job["overrides"][0]["extra"] = json!(1);
    let paths = summary(&validate_structure(SchemaKind::Job, &job));
    assert!(
        paths.contains(&("unknown_field".into(), "/document/extra".into())),
        "{paths:?}"
    );
    assert!(
        paths.contains(&("unknown_field".into(), "/overrides/0/extra".into())),
        "{paths:?}"
    );
}

#[test]
fn collects_wrong_types_ranges_and_enums() {
    let doc = doc_with_clip(json!({
        "type": "rect", "id": "a", "dur": [1], "opacity": "high",
        "fill": 5,
        "clip": {"type": "blob"},
        "transition": {"type": "slide", "dur": 1, "direction": "sideways"}
    }));
    let mut doc = doc;
    doc["canvas"]["width"] = json!(-4);
    doc["canvas"]["height"] = json!(1.5);
    doc["canvas"]["fps"] = json!("fast");
    let diags = validate_structure(SchemaKind::Document, &doc);
    let got = summary(&diags);
    for expected in [
        ("invalid_value", "/canvas/width"),
        ("wrong_type", "/canvas/height"),
        ("wrong_type", "/canvas/fps"),
        ("wrong_type", "/tracks/0/clips/0/dur"),
        ("wrong_type", "/tracks/0/clips/0/opacity"),
        ("wrong_type", "/tracks/0/clips/0/fill"),
        ("invalid_value", "/tracks/0/clips/0/clip/type"),
        ("invalid_value", "/tracks/0/clips/0/transition/direction"),
    ] {
        assert!(
            got.contains(&(expected.0.to_string(), expected.1.to_string())),
            "missing {expected:?} in {got:#?}"
        );
    }
}

#[test]
fn union_errors_name_every_accepted_type() {
    let mut doc = fixture("valid/minimal.ff.json");
    doc["canvas"]["fps"] = json!("fast");
    let diags = validate_structure(SchemaKind::Document, &doc);
    assert_eq!(diags.len(), 1);
    assert!(
        diags[0].message.contains("number") && diags[0].message.contains("object"),
        "{}",
        diags[0].message
    );
}

#[test]
fn tween_union_reports_against_the_closest_branch() {
    let doc = doc_with_clip(json!({
        "type": "rect", "id": "a", "dur": 1,
        "animate": [{"prop": "opacity", "to": 1, "dur": "long"}]
    }));
    let diags = validate_structure(SchemaKind::Document, &doc);
    assert_eq!(
        summary(&diags),
        vec![(
            "wrong_type".to_string(),
            "/tracks/0/clips/0/animate/0/dur".to_string()
        )],
        "{diags:#?}"
    );
}

#[test]
fn unknown_field_suggests_close_names() {
    let diags = validate_structure(
        SchemaKind::Document,
        &doc_with_clip(json!({"type": "rect", "id": "a", "dur": 1, "opacty": 1})),
    );
    assert!(
        diags[0].next.iter().any(|n| n.contains("opacity")),
        "{:?}",
        diags[0].next
    );
}

#[test]
fn pointers_escape_special_characters() {
    let mut doc = fixture("valid/minimal.ff.json");
    doc["markers"] = json!({"a/b": true});
    let diags = validate_structure(SchemaKind::Document, &doc);
    assert_eq!(diags[0].path, "/markers/a~1b");
}

fn leaf_pointers(value: &Value, ptr: String, out: &mut Vec<String>) {
    out.push(ptr.clone());
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                leaf_pointers(
                    v,
                    format!("{ptr}/{}", k.replace('~', "~0").replace('/', "~1")),
                    out,
                );
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                leaf_pointers(v, format!("{ptr}/{i}"), out);
            }
        }
        _ => {}
    }
}

/// Whenever the structural validator accepts a value, typed deserialization
/// must accept it too. Mutates every position of every valid fixture.
#[test]
fn validator_never_accepts_what_typed_parsing_rejects() {
    let replacements = [
        Value::Null,
        json!(true),
        json!(-1),
        json!(1.5),
        json!(5_000_000_000u64),
        json!("x"),
        json!([]),
        json!([1, 2, 3]),
        json!({}),
        json!({"type": "rect"}),
        json!({"type": "linear"}),
    ];
    for (path, kind) in valid_fixtures() {
        let base: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let mut pointers = Vec::new();
        leaf_pointers(&base, String::new(), &mut pointers);
        for ptr in pointers.iter().filter(|p| !p.is_empty()) {
            for replacement in &replacements {
                let mut doc = base.clone();
                *doc.pointer_mut(ptr).unwrap() = replacement.clone();
                if !validate_structure(kind, &doc).is_empty() {
                    continue;
                }
                let typed = match kind {
                    SchemaKind::Document => {
                        serde_json::from_value::<Document>(doc.clone()).map(|_| ())
                    }
                    SchemaKind::Component => {
                        serde_json::from_value::<ComponentFile>(doc.clone()).map(|_| ())
                    }
                    SchemaKind::Job => serde_json::from_value::<JobFile>(doc.clone()).map(|_| ()),
                };
                if let Err(e) = typed {
                    panic!("{path:?}: replacing {ptr} with {replacement} passes validation but fails typed parse: {e}");
                }
            }
        }
    }
}

#[test]
fn every_missing_field_is_its_own_diagnostic() {
    let doc = json!({"format": "fastframes", "version": 1});
    let diags = validate_structure(SchemaKind::Document, &doc);
    assert_eq!(diags.len(), 2, "{diags:#?}");
    assert!(diags
        .iter()
        .all(|d| d.code == "missing_field" && d.path.is_empty()));
    for field in ["canvas", "tracks"] {
        assert!(diags.iter().any(|d| d.message.contains(field)), "{field}");
    }

    let doc = doc_with_clip(json!({"type": "text", "id": "t", "dur": 1, "text": "x"}));
    let diags = validate_structure(SchemaKind::Document, &doc);
    assert_eq!(diags.len(), 2, "{diags:#?}");
    assert!(diags
        .iter()
        .all(|d| d.code == "missing_field" && d.path == "/tracks/0/clips/0"));
    for field in ["font", "size"] {
        assert!(diags.iter().any(|d| d.message.contains(field)), "{field}");
    }
}

/// Fails when the generated schema uses a keyword the validator ignores, so a
/// model change that introduces one fails loudly instead of being unchecked.
#[test]
fn generated_schemas_use_only_implemented_keywords() {
    const IMPLEMENTED: [&str; 18] = [
        "type",
        "properties",
        "required",
        "additionalProperties",
        "unevaluatedProperties",
        "enum",
        "const",
        "items",
        "minItems",
        "maxItems",
        "minimum",
        "maximum",
        "format",
        "$ref",
        "$defs",
        "allOf",
        "oneOf",
        "anyOf",
    ];
    const ANNOTATIONS: [&str; 5] = ["$schema", "title", "description", "default", "examples"];
    const FORMATS: [&str; 2] = ["double", "uint32"];

    fn walk(schema: &Value, at: &str, bad: &mut Vec<String>) {
        let Some(obj) = schema.as_object() else {
            return;
        };
        for (key, value) in obj {
            let here = format!("{at}/{key}");
            if !IMPLEMENTED.contains(&key.as_str()) && !ANNOTATIONS.contains(&key.as_str()) {
                bad.push(format!("{here}: unimplemented keyword"));
                continue;
            }
            match key.as_str() {
                "format" => {
                    if !FORMATS.contains(&value.as_str().unwrap_or("")) {
                        bad.push(format!("{here}: unhandled format {value}"));
                    }
                }
                "properties" | "$defs" => {
                    for (name, sub) in value.as_object().into_iter().flatten() {
                        walk(sub, &format!("{here}/{name}"), bad);
                    }
                }
                "items" | "additionalProperties" | "unevaluatedProperties" => {
                    walk(value, &here, bad)
                }
                "allOf" | "oneOf" | "anyOf" => {
                    for (i, sub) in value.as_array().into_iter().flatten().enumerate() {
                        walk(sub, &format!("{here}/{i}"), bad);
                    }
                }
                _ => {}
            }
        }
    }

    for kind in [SchemaKind::Document, SchemaKind::Component, SchemaKind::Job] {
        let mut bad = Vec::new();
        walk(&json_schema(kind), "", &mut bad);
        assert!(bad.is_empty(), "{kind:?}: {bad:#?}");
    }
}

// --- effects, blend and backdrop ------------------------------------------------

fn fx_rect(extra: Value) -> Value {
    let mut r = json!({"type": "rect", "id": "r", "dur": 1, "fill": "#fff"});
    for (k, v) in extra.as_object().unwrap() {
        r[k] = v.clone();
    }
    doc_with_clip(r)
}

#[test]
fn effects_blend_and_backdrop_are_valid_structure() {
    let diags = validate_structure(
        SchemaKind::Document,
        &fx_rect(json!({
            "effects": [{"type": "blur", "radius": 8},
                        {"type": "drop_shadow", "dx": 0, "dy": 8, "blur": 24, "color": "#00000080"}],
            "blend": "color-dodge",
            "backdrop": {"blur": 20, "brightness": 1.1, "saturate": 1.4}
        })),
    );
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn unknown_effect_type_names_the_nine_types() {
    let diags = validate_structure(
        SchemaKind::Document,
        &fx_rect(json!({"effects": [{"type": "glow"}]})),
    );
    assert_eq!(diags.len(), 1, "{diags:#?}");
    let d = &diags[0];
    assert_eq!(d.code, "invalid_value");
    assert_eq!(d.path, "/tracks/0/clips/0/effects/0/type");
    for t in [
        "blur",
        "brightness",
        "contrast",
        "saturate",
        "grayscale",
        "invert",
        "sepia",
        "hue_rotate",
        "drop_shadow",
    ] {
        assert!(d.message.contains(t), "{t} in {}", d.message);
    }
}

#[test]
fn nine_effects_are_too_many() {
    let one = json!({"type": "invert", "amount": 1});
    let diags = validate_structure(
        SchemaKind::Document,
        &fx_rect(json!({"effects": vec![one; 9]})),
    );
    assert_eq!(
        summary(&diags),
        vec![(
            "invalid_value".to_string(),
            "/tracks/0/clips/0/effects".to_string()
        )],
        "{diags:#?}"
    );
    assert!(
        diags[0].message.contains("at most 8"),
        "{}",
        diags[0].message
    );
}

#[test]
fn blend_names_are_kebab_case() {
    let diags = validate_structure(
        SchemaKind::Document,
        &fx_rect(json!({"blend": "color_dodge"})),
    );
    assert_eq!(
        summary(&diags),
        vec![(
            "invalid_value".to_string(),
            "/tracks/0/clips/0/blend".to_string()
        )]
    );
    assert!(
        diags[0].message.contains("\"color-dodge\""),
        "{}",
        diags[0].message
    );
}

#[test]
fn effect_prop_beyond_the_eighth_is_not_in_the_schema() {
    let diags = validate_structure(
        SchemaKind::Document,
        &fx_rect(json!({
            "effects": [{"type": "blur", "radius": 1}],
            "animate": [{"prop": "effects.8.radius", "from": 0, "to": 1, "dur": 1}]
        })),
    );
    assert_eq!(
        summary(&diags),
        vec![(
            "invalid_value".to_string(),
            "/tracks/0/clips/0/animate/0/prop".to_string()
        )],
        "{diags:#?}"
    );
    let ok = validate_structure(
        SchemaKind::Document,
        &fx_rect(json!({
            "effects": [{"type": "blur", "radius": 1}],
            "animate": [{"prop": "effects.7.radius", "from": 0, "to": 1, "dur": 1}]
        })),
    );
    assert!(ok.is_empty(), "{ok:#?}");
}

#[test]
fn prop_schema_lists_every_name() {
    let schema = json_schema(SchemaKind::Document);
    let names = schema
        .pointer("/$defs/Prop/enum")
        .and_then(Value::as_array)
        .expect("Prop enum");
    assert_eq!(names.len(), 95);
    assert!(names.contains(&json!("gap")));
    assert!(names.contains(&json!("offset.opacity")));
    assert!(names.contains(&json!("effects.7.color")));
    assert!(names.contains(&json!("stroke.trim.offset")));
    assert!(names.contains(&json!("motion.progress")));
    assert!(names.contains(&json!("backdrop.saturate")));
}

#[test]
fn schema_has_masks_stroke_styling_and_motion() {
    let doc = json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 100, "height": 100, "fps": 30},
        "tracks": [{"id": "t", "clips": [
            {"type": "path", "id": "p", "dur": 1, "d": "M0 0 L10 0",
             "stroke": {"color": "#fff", "width": 2, "cap": "round", "join": "bevel",
                        "dash": [4, 2], "dash_offset": 1, "trim": {"start": 0, "end": 0.5, "offset": 0.1}},
             "motion": {"path": "M0 0 L10 10", "rotate": true, "progress": 0.5},
             "mask": {"type": "luminance", "invert": true, "nodes": [
                 {"type": "rect", "id": "m", "dur": 1, "fill": "#fff"}]}}
        ]}]
    });
    assert!(validate_structure(SchemaKind::Document, &doc).is_empty());
    let authoring = fastframes_doc::authoring_schema(SchemaKind::Document);
    assert!(authoring.pointer("/$defs/MaskSpec").is_some());
    assert!(authoring.pointer("/$defs/Motion").is_some());
    for (ptr, bad) in [
        ("/tracks/0/clips/0/stroke/cap", json!("arrow")),
        ("/tracks/0/clips/0/mask/type", json!("stencil")),
        ("/tracks/0/clips/0/motion/speed", json!(1)),
    ] {
        let mut d = doc.clone();
        let (parent, key) = ptr.rsplit_once('/').unwrap();
        d.pointer_mut(parent).unwrap()[key] = bad;
        assert!(
            !validate_structure(SchemaKind::Document, &d).is_empty(),
            "{ptr} is rejected"
        );
    }
}

#[test]
fn repeats_and_loops_validate_structurally() {
    let ok = doc_with_clip(json!({
        "type": "repeat", "id": "r", "dur": 2, "count": 3, "delay": 0.1,
        "offset": {"x": 10, "y": 0, "rotate": 30, "scale": 0.9, "opacity": 0.8},
        "children": [{"type": "rect", "id": "a", "dur": 2, "animate": [
            {"prop": "opacity", "from": 0, "to": 1, "dur": 1, "repeat": "forever", "yoyo": true},
            {"prop": "box.x", "repeat": 2, "keyframes": [{"t": 0, "value": 0},
                {"t": 1, "value": 5, "ease": "out-cubic"}]},
            {"prop": "box.y", "wiggle": {"amp": 4, "freq": 4, "seed": 4294967295u32},
                "at": "start + 0.5", "dur": 1, "fade": 0.25},
            {"prop": "transform.rotate", "wiggle": {"amp": 3, "freq": 4}}]}],
        "animate": [{"prop": "offset.rotate", "from": 0, "to": 90, "dur": 2}]
    }));
    let diags = validate_structure(SchemaKind::Document, &ok);
    assert!(diags.is_empty(), "{diags:#?}");
    for (clip, ptr) in [
        (
            json!({"type": "repeat", "id": "r", "dur": 1, "children": []}),
            "/tracks/0/clips/0",
        ),
        (
            json!({"type": "repeat", "id": "r", "dur": 1, "count": 1.5, "children": []}),
            "/tracks/0/clips/0/count",
        ),
        (
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [
                {"prop": "opacity", "to": 1, "dur": 1, "repeat": "always"}]}),
            "/tracks/0/clips/0/animate/0/repeat",
        ),
        (
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [
                {"prop": "opacity", "to": 1, "dur": 1, "yoyo": 1}]}),
            "/tracks/0/clips/0/animate/0/yoyo",
        ),
        (
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [
                {"prop": "opacity", "to": 1, "dur": 1, "ease": {"type": "wiggle", "freq": 2, "seed": 1}}]}),
            "/tracks/0/clips/0/animate/0/ease",
        ),
    ] {
        let diags = validate_structure(SchemaKind::Document, &doc_with_clip(clip));
        assert!(
            diags.iter().any(|d| d.path.starts_with(ptr)),
            "expected a problem at {ptr}: {diags:#?}"
        );
    }
}

#[test]
fn stacks_validate_structurally() {
    let ok = doc_with_clip(json!({
        "type": "stack", "id": "s", "dur": 2, "direction": "row", "gap": 8,
        "padding": {"top": 4, "left": 6}, "align": "stretch", "justify": "space-between",
        "wrap": true, "fill": "#ffffff", "radius": 12,
        "stroke": {"color": "#000000", "width": 2, "dash": [4, 2]},
        "shadow": {"dx": 0, "dy": 4, "blur": 8, "color": "#00000080"},
        "backdrop": {"blur": 10},
        "animate": [{"prop": "gap", "from": 8, "to": 16, "dur": 1}],
        "children": [{"type": "text", "id": "t", "dur": 2, "text": "hi", "font": "f", "size": 20}]
    }));
    let diags = validate_structure(SchemaKind::Document, &ok);
    assert!(diags.is_empty(), "{diags:#?}");
    let ok =
        doc_with_clip(json!({"type": "stack", "id": "s", "dur": 2, "padding": 3, "children": []}));
    assert!(validate_structure(SchemaKind::Document, &ok).is_empty());
    for (clip, ptr) in [
        (
            json!({"type": "stack", "id": "s", "dur": 1}),
            "/tracks/0/clips/0",
        ),
        (
            json!({"type": "stack", "id": "s", "dur": 1, "children": [], "direction": "diagonal"}),
            "/tracks/0/clips/0/direction",
        ),
        (
            json!({"type": "stack", "id": "s", "dur": 1, "children": [], "align": "baseline"}),
            "/tracks/0/clips/0/align",
        ),
        (
            json!({"type": "stack", "id": "s", "dur": 1, "children": [], "justify": "space_between"}),
            "/tracks/0/clips/0/justify",
        ),
        (
            json!({"type": "stack", "id": "s", "dur": 1, "children": [], "padding": "4px"}),
            "/tracks/0/clips/0/padding",
        ),
        (
            json!({"type": "stack", "id": "s", "dur": 1, "children": [], "wrap": "yes"}),
            "/tracks/0/clips/0/wrap",
        ),
    ] {
        let diags = validate_structure(SchemaKind::Document, &doc_with_clip(clip));
        assert!(
            diags.iter().any(|d| d.path.starts_with(ptr)),
            "expected a problem at {ptr}: {diags:#?}"
        );
    }
}

/// An entry with a `wiggle` is checked as a wiggle only: its problems are
/// reported exactly where they are, not as a tween or keyframes that lack
/// their fields.
#[test]
fn wiggle_entries_are_validated_as_wiggles() {
    let at = "/tracks/0/clips/0/animate/0";
    for (entry, want) in [
        (
            json!({"prop": "opacity", "wiggle": {}}),
            vec![
                ("missing_field", format!("{at}/wiggle"), "Add \"amp\"."),
                ("missing_field", format!("{at}/wiggle"), "Add \"freq\"."),
            ],
        ),
        (
            json!({"prop": "opacity", "wiggle": {"amp": 1}}),
            vec![("missing_field", format!("{at}/wiggle"), "Add \"freq\".")],
        ),
        (
            json!({"prop": "opacity", "wiggle": {"amp": 1, "freq": 2},
                   "keyframes": [{"t": 0, "value": 1}]}),
            vec![(
                "unknown_field",
                format!("{at}/keyframes"),
                "Remove \"keyframes\"; it belongs to a keyframe animation, not a wiggle animation.",
            )],
        ),
        (
            json!({"prop": "opacity", "wiggle": {"amp": 1, "freq": 2}, "to": 1}),
            vec![(
                "unknown_field",
                format!("{at}/to"),
                "Remove \"to\"; it belongs to a tween, not a wiggle animation.",
            )],
        ),
        (
            json!({"prop": "opacity", "wiggle": {"amp": 1, "freq": 2}, "ease": "linear"}),
            vec![(
                "unknown_field",
                format!("{at}/ease"),
                "Remove \"ease\"; it belongs to a tween, not a wiggle animation.",
            )],
        ),
        // A broken wiggle next to a tween's field is still a wiggle.
        (
            json!({"prop": "opacity", "wiggle": {"amp": "big", "freq": 2}, "to": 1}),
            vec![
                ("wrong_type", format!("{at}/wiggle/amp"), ""),
                (
                    "unknown_field",
                    format!("{at}/to"),
                    "Remove \"to\"; it belongs to a tween, not a wiggle animation.",
                ),
            ],
        ),
    ] {
        let clip = json!({"type": "rect", "id": "a", "dur": 1, "animate": [entry]});
        let diags = validate_structure(SchemaKind::Document, &doc_with_clip(clip));
        let got: Vec<_> = diags
            .iter()
            .map(|d| {
                // The way out of a type error is not pinned here.
                let next = if d.code == "wrong_type" {
                    ""
                } else {
                    d.next.last().unwrap().as_str()
                };
                (d.code.as_str(), d.path.clone(), next)
            })
            .collect();
        // No spelling hint toward a field of the wiggle itself.
        assert!(
            !diags
                .iter()
                .any(|d| d.next.iter().any(|n| n.starts_with("Did you mean"))),
            "{diags:#?}"
        );
        let want: Vec<_> = want.iter().map(|(c, p, n)| (*c, p.clone(), *n)).collect();
        assert_eq!(got, want, "{entry}: {diags:#?}");
    }
}

#[test]
fn repeat_counts_carry_their_bounds_in_the_schema() {
    let schema = json_schema(SchemaKind::Document);
    let defs = &schema["$defs"];
    // The integer schema itself, or its branch of a union.
    let integer = |v: &Value| {
        if v["type"] == "integer" {
            return v.clone();
        }
        v["anyOf"]
            .as_array()
            .and_then(|a| a.iter().find(|b| b["type"] == "integer"))
            .cloned()
            .unwrap_or_else(|| panic!("{v:#}"))
    };
    let repeat = defs["Node"]["oneOf"]
        .as_array()
        .and_then(|a| a.iter().find(|n| n["properties"]["count"].is_object()))
        .expect("the repeat node");
    let count = integer(&repeat["properties"]["count"]);
    assert_eq!(
        (&count["minimum"], &count["maximum"]),
        (&json!(1), &json!(1000)),
        "{count:#}"
    );
    // A wiggle seed is read as a 32-bit unsigned number.
    let seed = &defs["Wiggle"]["properties"]["seed"];
    assert_eq!(
        (&seed["minimum"], &seed["maximum"]),
        (&json!(0), &json!(u32::MAX)),
        "{seed:#}"
    );
    let times = integer(&defs["AnimRepeat"]);
    assert_eq!(
        (&times["minimum"], &times["maximum"]),
        (&json!(0), &json!(10000)),
        "{times:#}"
    );
    // Out of range values are reported once, where they are, naming the
    // field and the value, with a way out.
    for (clip, ptr, message, next) in [
        (
            json!({"type": "repeat", "id": "r", "dur": 1, "count": 0, "children": []}),
            "/tracks/0/clips/0/count",
            "`count` must be at least 1, got 0",
            "Use a count from 1 to 1000.",
        ),
        (
            json!({"type": "repeat", "id": "r", "dur": 1, "count": 1001, "children": []}),
            "/tracks/0/clips/0/count",
            "`count` must be at most 1000, got 1001",
            "Use a count from 1 to 1000.",
        ),
        (
            json!({"type": "repeat", "id": "r", "dur": 1, "count": 99_999_999_999u64, "children": []}),
            "/tracks/0/clips/0/count",
            "`count` must be at most 1000, got 99999999999",
            "Use a count from 1 to 1000.",
        ),
        (
            json!({"type": "rect", "id": "a", "dur": 1, "animate": [
                {"prop": "opacity", "to": 1, "dur": 1, "repeat": 10001}]}),
            "/tracks/0/clips/0/animate/0/repeat",
            "`repeat` must be at most 10000, got 10001",
            "Use a repeat from 0 to 10000.",
        ),
    ] {
        let diags = validate_structure(SchemaKind::Document, &doc_with_clip(clip));
        let at: Vec<_> = diags.iter().filter(|d| d.path == ptr).collect();
        assert_eq!(at.len(), 1, "one problem at {ptr}: {diags:#?}");
        let d = at[0];
        assert_eq!(d.code, "invalid_value", "{d:#?}");
        assert_eq!(d.message, message);
        assert_eq!(d.next, [next]);
    }
}
