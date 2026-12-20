use std::collections::BTreeMap;

use fastframes_doc::{
    annotate_origins, bind, find_node_pointer, validate_structure, BindInputs, Override, SchemaKind,
};
use serde_json::{json, Map, Value};

fn base_doc() -> Value {
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 100, "height": 100, "fps": 30},
        "assets": {"fonts": {"main": {"src": "m.ttf"}}},
        "inputs": {
            "title": {"type": "text", "default": "Default title"},
            "needed": {"type": "text"},
            "pt": {"type": "number", "default": 64}
        },
        "tokens": {"accent": "#ff0000", "gap": 8},
        "styles": {"big": {"size": 120, "fill": "#eeeeee"}, "var": {"fill": "$tokens.accent"}},
        "tracks": [{"id": "t", "clips": [
            {"type": "text", "id": "t1", "dur": 1, "font": "main", "size": 90, "text": "$title", "fill": "$tokens.accent"},
            {"type": "group", "id": "g", "dur": 1, "children": [
                {"type": "rect", "id": "r1", "dur": 1, "fill": "#000"}
            ]}
        ]}]
    })
}

fn inputs(pairs: &[(&str, Value)]) -> BindInputs {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), v.clone());
    }
    BindInputs {
        inputs: m,
        ..BindInputs::default()
    }
}

fn clip(bound: &Value, i: usize) -> &Value {
    &bound["tracks"][0]["clips"][i]
}

fn codes(diags: &[fastframes_doc::Diagnostic]) -> Vec<&str> {
    diags.iter().map(|d| d.code.as_str()).collect()
}

#[test]
fn input_is_replaced_by_supplied_value() {
    let (bound, diags) = bind(&base_doc(), &inputs(&[("title", json!("Hello"))]));
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(clip(&bound.value, 0)["text"], "Hello");
    assert_eq!(bound.origins["/tracks/0/clips/0/text"], "$title");
}

#[test]
fn input_falls_back_to_default() {
    let (bound, _) = bind(&base_doc(), &BindInputs::default());
    assert_eq!(clip(&bound.value, 0)["text"], "Default title");
}

#[test]
fn input_without_value_or_default_is_missing_input() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["text"] = json!("$needed");
    let (bound, diags) = bind(&doc, &BindInputs::default());
    assert_eq!(codes(&diags), vec!["missing_input"]);
    assert_eq!(diags[0].path, "/tracks/0/clips/0/text");
    // The unbound string is left in place.
    assert_eq!(clip(&bound.value, 0)["text"], "$needed");
}

#[test]
fn tokens_resolve_and_job_tokens_override_document_tokens() {
    let (bound, _) = bind(&base_doc(), &BindInputs::default());
    assert_eq!(clip(&bound.value, 0)["fill"], "#ff0000");
    assert_eq!(bound.origins["/tracks/0/clips/0/fill"], "$tokens.accent");

    let mut extra = BindInputs::default();
    extra.tokens.insert("accent".into(), json!("#00ff00"));
    extra.tokens.insert("new".into(), json!(1));
    let (bound, _) = bind(&base_doc(), &extra);
    assert_eq!(clip(&bound.value, 0)["fill"], "#00ff00");
    assert_eq!(bound.value["tokens"]["gap"], 8);
    assert_eq!(bound.value["tokens"]["new"], 1);
}

#[test]
fn interpolation_inside_strings_is_not_performed() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["text"] = json!("Hello $title");
    let (bound, diags) = bind(&doc, &BindInputs::default());
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(clip(&bound.value, 0)["text"], "Hello $title");
    assert!(!bound.origins.contains_key("/tracks/0/clips/0/text"));
}

#[test]
fn non_binding_dollar_strings_are_literal() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["text"] = json!("$5");
    let (bound, diags) = bind(&doc, &BindInputs::default());
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(clip(&bound.value, 0)["text"], "$5");
}

#[test]
fn unknown_bindings_are_reported() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["text"] = json!("$nope");
    doc["tracks"][0]["clips"][0]["fill"] = json!("$tokens.nope");
    doc["tracks"][0]["clips"][1]["opacity"] = json!("$tokens");
    let (_, diags) = bind(&doc, &BindInputs::default());
    assert_eq!(codes(&diags), vec!["unknown_binding"; 3], "{diags:?}");
}

#[test]
fn undeclared_input_value_does_not_make_a_binding_valid() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["text"] = json!("$undeclared");
    let (_, diags) = bind(&doc, &inputs(&[("undeclared", json!("x"))]));
    assert_eq!(codes(&diags), vec!["unknown_binding"]);
}

#[test]
fn declaration_sections_are_not_bound() {
    let mut doc = base_doc();
    doc["inputs"]["title"]["default"] = json!("$pt");
    doc["tokens"]["literal"] = json!("$pt");
    let (bound, diags) = bind(&doc, &BindInputs::default());
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(bound.value["inputs"]["title"]["default"], "$pt");
}

#[test]
fn binding_may_sit_where_a_number_is_expected() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["size"] = json!("$pt");
    let (bound, diags) = bind(&doc, &inputs(&[("pt", json!("huge"))]));
    assert!(diags.is_empty(), "{diags:?}");
    // The wrong type is found by structural validation of the bound value.
    let mut found = validate_structure(SchemaKind::Document, &bound.value);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, "wrong_type");
    assert!(!found[0].message.contains("from $pt"));
    annotate_origins(&mut found, &bound.origins);
    assert!(
        found[0].message.ends_with("(from $pt)"),
        "{}",
        found[0].message
    );

    let (bound, _) = bind(&doc, &BindInputs::default());
    assert_eq!(clip(&bound.value, 0)["size"], 64);
    assert!(validate_structure(SchemaKind::Document, &bound.value).is_empty());
}

#[test]
fn annotate_origins_only_touches_bound_pointers() {
    let mut diags = validate_structure(SchemaKind::Document, &json!({}));
    let before = diags.clone();
    annotate_origins(
        &mut diags,
        &BTreeMap::from([("/other".into(), "$x".into())]),
    );
    assert_eq!(diags, before);
}

#[test]
fn style_fills_in_but_never_overrides_node_fields() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["style"] = json!("big");
    let (bound, diags) = bind(&doc, &BindInputs::default());
    assert!(diags.is_empty(), "{diags:?}");
    let node = clip(&bound.value, 0);
    assert_eq!(node["size"], 90, "node's own size wins over the style");
    assert_eq!(
        node["fill"], "#ff0000",
        "node's own fill wins over the style"
    );
    assert_eq!(node["style"], "big");

    // A field only the style has is merged in.
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][1]["children"][0]["style"] = json!("var");
    doc["tracks"][0]["clips"][1]["children"][0]
        .as_object_mut()
        .unwrap()
        .remove("fill");
    let (bound, diags) = bind(&doc, &BindInputs::default());
    assert!(diags.is_empty(), "{diags:?}");
    let child = &clip(&bound.value, 1)["children"][0];
    assert_eq!(child["fill"], "#ff0000", "style values are bound too");
    assert_eq!(
        bound.origins["/tracks/0/clips/1/children/0/fill"],
        "$tokens.accent"
    );
}

#[test]
fn unknown_style_is_reported() {
    let mut doc = base_doc();
    doc["tracks"][0]["clips"][0]["style"] = json!("nope");
    let (_, diags) = bind(&doc, &BindInputs::default());
    assert_eq!(codes(&diags), vec!["unknown_style"]);
    assert_eq!(diags[0].path, "/tracks/0/clips/0/style");
    assert_eq!(diags[0].target.as_ref().unwrap().id, "t1");
}

#[test]
fn style_may_not_set_identity_fields() {
    let mut doc = base_doc();
    doc["styles"]["bad"] = json!({"id": "other"});
    doc["tracks"][0]["clips"][1]["children"][0]["style"] = json!("bad");
    let (bound, diags) = bind(&doc, &BindInputs::default());
    assert_eq!(codes(&diags), vec!["invalid_value"]);
    assert_eq!(clip(&bound.value, 1)["children"][0]["id"], "r1");
}

fn with_overrides(overrides: Vec<Override>) -> BindInputs {
    BindInputs {
        overrides,
        ..BindInputs::default()
    }
}

fn ov(id: &str, set: Value) -> Override {
    Override {
        id: id.into(),
        set: serde_json::from_value(set).unwrap(),
    }
}

#[test]
fn override_changes_the_value() {
    let (bound, diags) = bind(
        &base_doc(),
        &with_overrides(vec![ov("t1", json!({"size": 110}))]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(clip(&bound.value, 0)["size"], 110);
}

#[test]
fn override_reaches_nested_nodes_and_dotted_paths() {
    let (bound, diags) = bind(
        &base_doc(),
        &with_overrides(vec![
            ov("r1", json!({"box.x": 5, "box.w": 20})),
            ov(
                "t1",
                json!({"transform.translate.x": 3, "transform.translate.y": 4}),
            ),
        ]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(
        clip(&bound.value, 1)["children"][0]["box"],
        json!({"x": 5, "w": 20})
    );
    assert_eq!(clip(&bound.value, 0)["transform"]["translate"]["x"], 3);
    assert!(validate_structure(SchemaKind::Document, &bound.value).is_empty());
}

#[test]
fn override_value_may_itself_be_a_binding() {
    let (bound, diags) = bind(
        &base_doc(),
        &with_overrides(vec![ov("t1", json!({"size": "$pt"}))]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(clip(&bound.value, 0)["size"], 64);
}

#[test]
fn override_unknown_id() {
    let (_, diags) = bind(
        &base_doc(),
        &with_overrides(vec![ov("nope", json!({"size": 1}))]),
    );
    assert_eq!(codes(&diags), vec!["override_unknown_id"]);
    assert!(diags[0].message.contains("nope"));
}

#[test]
fn override_on_component_internal_node() {
    let (_, diags) = bind(
        &base_doc(),
        &with_overrides(vec![ov("inst/child", json!({"size": 1}))]),
    );
    assert_eq!(codes(&diags), vec!["override_component_internal"]);
}

#[test]
fn override_path_missing_from_the_node_schema() {
    let (_, diags) = bind(
        &base_doc(),
        &with_overrides(vec![
            ov("t1", json!({"colour": "#fff"})),
            ov("t1", json!({"box.depth": 3})),
            ov("r1", json!({"size": 3})),
        ]),
    );
    assert_eq!(codes(&diags), vec!["override_invalid_path"; 3], "{diags:?}");
    assert!(diags[0].message.contains("colour") && diags[0].message.contains("t1"));
    assert_eq!(diags[0].path, "/overrides/0/set/colour");
    assert_eq!(diags[1].path, "/overrides/1/set/box.depth");
}

#[test]
fn override_through_a_scalar_is_an_invalid_path() {
    let (_, diags) = bind(
        &base_doc(),
        &with_overrides(vec![ov("t1", json!({"size.x": 1, "": 2, "a..b": 3}))]),
    );
    assert_eq!(codes(&diags), vec!["override_invalid_path"; 3], "{diags:?}");
}

#[test]
fn find_node_pointer_searches_tracks_and_groups() {
    let doc = base_doc();
    assert_eq!(
        find_node_pointer(&doc, "t1").as_deref(),
        Some("/tracks/0/clips/0")
    );
    assert_eq!(
        find_node_pointer(&doc, "r1").as_deref(),
        Some("/tracks/0/clips/1/children/0")
    );
    assert_eq!(find_node_pointer(&doc, "nope"), None);
    let component = json!({"nodes": [{"id": "a", "type": "rect"}]});
    assert_eq!(
        find_node_pointer(&component, "a").as_deref(),
        Some("/nodes/0")
    );
}

#[test]
fn component_params_act_as_input_declarations() {
    let component = json!({
        "format": "fastframes-component", "version": 1, "name": "c", "revision": 1,
        "params": {"label": {"type": "text", "default": "Name"}},
        "size": {"w": 10, "h": 10},
        "nodes": [{"type": "text", "id": "n", "dur": 1, "font": "f", "size": 1, "text": "$label"}]
    });
    let (bound, diags) = bind(&component, &inputs(&[("label", json!("Ada"))]));
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(bound.value["nodes"][0]["text"], "Ada");
    let (bound, _) = bind(&component, &BindInputs::default());
    assert_eq!(bound.value["nodes"][0]["text"], "Name");
    assert_eq!(bound.value["params"]["label"]["default"], "Name");
}

#[test]
fn override_may_not_set_structural_fields() {
    let (bound, diags) = bind(
        &base_doc(),
        &with_overrides(vec![ov(
            "g",
            json!({"id": "x", "type": "rect", "children": [], "style": "big", "children.0": 1}),
        )]),
    );
    assert_eq!(
        codes(&diags),
        vec!["override_forbidden_path"; 5],
        "{diags:?}"
    );
    assert!(diags[0].message.contains("\"g\""));
    assert_eq!(clip(&bound.value, 1)["id"], "g");
    assert_eq!(
        clip(&bound.value, 1)["children"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn override_induced_type_errors_mention_the_override() {
    let (bound, diags) = bind(
        &base_doc(),
        &with_overrides(vec![ov(
            "t1",
            json!({"size": "huge", "transform.translate.x": 3}),
        )]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    let mut found = validate_structure(SchemaKind::Document, &bound.value);
    annotate_origins(&mut found, &bound.origins);
    let size = found.iter().find(|d| d.code == "wrong_type").unwrap();
    assert!(
        size.message
            .contains("(from override of \"size\" on \"t1\")"),
        "{}",
        size.message
    );
    // translate.y is missing because the override created `translate`.
    let missing = found.iter().find(|d| d.code == "missing_field").unwrap();
    assert!(
        missing
            .message
            .contains("override of \"transform.translate.x\""),
        "{}",
        missing.message
    );
}

#[test]
fn annotate_origins_covers_pointers_below_a_bound_value() {
    let origins = BTreeMap::from([("/a/b".to_string(), "$x".to_string())]);
    let mk = |path: &str| {
        let mut d = validate_structure(SchemaKind::Document, &json!({}))[0].clone();
        d.path = path.into();
        d.message = "m".into();
        d
    };
    let mut diags = vec![mk("/a/b"), mk("/a/b/c"), mk("/a/bc"), mk("/a")];
    annotate_origins(&mut diags, &origins);
    let msgs: Vec<&str> = diags.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(msgs, vec!["m (from $x)", "m (from $x)", "m", "m"]);
}

fn styled_card_doc() -> Value {
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 320, "height": 240, "fps": 30},
        "tokens": {"shade": "#00000080"},
        "styles": {"card": {
            "fill": "#ff0000",
            "shadow": {"dx": 0, "dy": 4, "blur": 12, "color": "$tokens.shade"},
            "box": {"x": 10, "y": 10, "w": 100, "h": 50}
        }},
        "tracks": [{"id": "a", "clips": [
            {"id": "r1", "type": "rect", "style": "card", "dur": 2},
            {"id": "r2", "type": "rect", "style": "card", "dur": 2, "box": {"x": 1, "y": 2}}
        ]}]
    })
}

#[test]
fn nested_override_on_a_styled_object_keeps_the_rest_of_the_style_value() {
    let (bound, diags) = bind(
        &styled_card_doc(),
        &with_overrides(vec![ov("r1", json!({"box.x": 50, "shadow.blur": 3}))]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    let node = clip(&bound.value, 0);
    assert_eq!(node["box"], json!({"x": 50, "y": 10, "w": 100, "h": 50}));
    assert_eq!(
        node["shadow"],
        json!({"dx": 0, "dy": 4, "blur": 3, "color": "#00000080"}),
        "the style's bindings inside the copied value are bound too"
    );
    assert!(validate_structure(SchemaKind::Document, &bound.value).is_empty());
}

#[test]
fn nested_override_on_the_nodes_own_object_ignores_the_style_value() {
    // The node's own `box` replaces the style's whole `box` (shallow merge),
    // and the override lands on the node's value.
    let (bound, diags) = bind(
        &styled_card_doc(),
        &with_overrides(vec![ov("r2", json!({"box.x": 50}))]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(clip(&bound.value, 1)["box"], json!({"x": 50, "y": 2}));
}

/// `styled_card_doc` with r1's style named through a token and r2's through
/// an input.
fn bound_style_doc() -> Value {
    let mut d = styled_card_doc();
    d["tokens"]["st"] = json!("card");
    d["inputs"] = json!({"variant": {"type": "text", "default": "card"}});
    d["styles"]["wide"] = json!({"fill": "#00ff00", "box": {"x": 0, "y": 0, "w": 300, "h": 20}});
    d["tracks"][0]["clips"][0]["style"] = json!("$tokens.st");
    d["tracks"][0]["clips"][1] = json!({"id": "r2", "type": "rect", "style": "$variant", "dur": 2});
    d
}

#[test]
fn nested_override_on_a_bound_style_name_keeps_the_rest_of_the_style_value() {
    let (bound, diags) = bind(
        &bound_style_doc(),
        &with_overrides(vec![
            ov("r1", json!({"box.x": 50})),
            ov("r2", json!({"box.x": 60})),
        ]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(
        clip(&bound.value, 0)["box"],
        json!({"x": 50, "y": 10, "w": 100, "h": 50})
    );
    assert_eq!(
        clip(&bound.value, 1)["box"],
        json!({"x": 60, "y": 10, "w": 100, "h": 50})
    );

    // Job tokens and job inputs pick the style the override lands on.
    let mut extra = with_overrides(vec![
        ov("r1", json!({"box.x": 50})),
        ov("r2", json!({"box.x": 60})),
    ]);
    extra.tokens.insert("st".into(), json!("wide"));
    extra.inputs.insert("variant".into(), json!("wide"));
    let (bound, diags) = bind(&bound_style_doc(), &extra);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(
        clip(&bound.value, 0)["box"],
        json!({"x": 50, "y": 0, "w": 300, "h": 20})
    );
    assert_eq!(
        clip(&bound.value, 1)["box"],
        json!({"x": 60, "y": 0, "w": 300, "h": 20})
    );
}

#[test]
fn nested_override_on_an_unresolvable_style_name_is_an_error() {
    let mut d = bound_style_doc();
    d["tracks"][0]["clips"][0]["style"] = json!("$tokens.nope");
    let (_, diags) = bind(&d, &with_overrides(vec![ov("r1", json!({"box.x": 50}))]));
    let d = diags
        .iter()
        .find(|d| d.code == "override_invalid_path")
        .unwrap_or_else(|| panic!("{diags:?}"));
    assert_eq!(d.path, "/overrides/0/set/box.x");
    assert!(d.message.contains("$tokens.nope"), "{}", d.message);
}

#[test]
fn whole_field_override_replaces_the_style_value() {
    let (bound, diags) = bind(
        &styled_card_doc(),
        &with_overrides(vec![ov("r1", json!({"box": {"x": 5, "y": 6}}))]),
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(clip(&bound.value, 0)["box"], json!({"x": 5, "y": 6}));
}
