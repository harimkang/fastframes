mod common;

use common::*;
use fastframes_doc::{AnimValue, BindInputs, SKind, Severity};
use serde_json::{json, Value};

fn component(name: &str, revision: u32, params: Value, nodes: Value) -> Value {
    json!({
        "format": "fastframes-component", "version": 1,
        "name": name, "revision": revision,
        "params": params, "size": {"w": 800, "h": 200}, "nodes": nodes
    })
}

fn label_card() -> Value {
    component(
        "card",
        1,
        json!({"label": {"type": "text"}, "tone": {"type": "color", "default": "#336699"}}),
        json!([
            {"type": "rect", "id": "bg", "at": 0, "end": "self.end", "fill": "$tone"},
            {"type": "text", "id": "label", "at": 0.5, "end": "bg.end", "text": "$label",
             "font": "main", "size": 40}
        ]),
    )
}

fn with_card(clip: Value) -> (Value, MemLoader) {
    let mut raw = doc(vec![clip]);
    raw["components"] = json!({"card": {"ref": "card@1"}});
    let loader = MemLoader::default().with_file("components/card@1.ffc.json", &label_card());
    (raw, loader)
}

fn instance(vars: Value) -> Value {
    json!({"type": "component", "id": "c1", "at": 1, "dur": 3, "use": "card", "vars": vars})
}

#[test]
fn instance_expands_to_a_group_with_prefixed_children() {
    let (raw, loader) = with_card(instance(json!({"label": "Hi", "tone": "#ff0000"})));
    let (scene, report) = build_with(&raw, &loader);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    let scene = scene.unwrap();
    let c1 = node(&scene, "c1");
    let SKind::Group {
        children,
        component,
    } = &c1.kind
    else {
        panic!("{:?}", c1.kind)
    };
    assert_eq!(component.as_deref(), Some("card@1"));
    assert_eq!(c1.start, secs(1.0));
    assert_eq!(c1.end, secs(4.0));
    // the component size is the group box when the instance gives none
    assert_eq!(c1.common.boxx.w, Some(800.0));
    assert_eq!(c1.common.boxx.h, Some(200.0));
    let ids: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["c1/bg", "c1/label"]);
    // child times are relative to the instance; `self` is the instance
    assert_eq!(children[0].start, secs(1.0));
    assert_eq!(children[0].end, secs(4.0));
    assert_eq!(children[1].start, secs(1.5));
    assert_eq!(children[1].end, secs(4.0));
    let SKind::Text(t) = &children[1].kind else {
        panic!()
    };
    assert_eq!(t.text, "Hi");
    let SKind::Rect { fill, .. } = &children[0].kind else {
        panic!()
    };
    assert_eq!(
        fill,
        &Some(fastframes_doc::SFill::Solid([0xff, 0, 0, 0xff]))
    );
    // params fall back to their default
    let (raw, loader) = with_card(instance(json!({"label": "Hi"})));
    let scene = build_with(&raw, &loader).0.unwrap();
    let SKind::Rect { fill, .. } = &node(&scene, "c1/bg").kind else {
        panic!()
    };
    assert_eq!(
        fill,
        &Some(fastframes_doc::SFill::Solid([0x33, 0x66, 0x99, 0xff]))
    );
}

#[test]
fn instance_box_transform_opacity_and_animation_apply_to_the_group() {
    let mut inst = instance(json!({"label": "Hi"}));
    inst["box"] = json!({"x": 10, "y": 20, "w": 400});
    inst["transform"] = json!({"scale": 2});
    inst["opacity"] = json!(0.5);
    inst["animate"] = json!([{"prop": "opacity", "to": 1, "dur": 1}]);
    let (raw, loader) = with_card(inst);
    let scene = build_with(&raw, &loader).0.expect("scene");
    let c1 = node(&scene, "c1");
    assert_eq!(c1.common.boxx.x, 10.0);
    assert_eq!(c1.common.boxx.w, Some(400.0));
    assert_eq!(c1.common.boxx.h, Some(200.0));
    assert_eq!(c1.common.transform.scale, [2.0, 2.0]);
    assert_eq!(c1.common.opacity, 0.5);
    assert_eq!(c1.common.anims[0].keys[0].value, AnimValue::Number(0.5));
}

#[test]
fn unknown_and_missing_and_mistyped_params_are_reported() {
    let (raw, loader) = with_card(instance(json!({"label": "Hi", "nope": 1})));
    let (scene, report) = build_with(&raw, &loader);
    assert!(scene.is_none());
    let d = diag(&report, "unknown_param");
    assert_eq!(d.path, "/tracks/0/clips/0/vars/nope");
    assert_eq!(d.target.as_ref().unwrap().kind, "input");
    assert_eq!(d.target.as_ref().unwrap().id, "nope");

    let (raw, loader) = with_card(instance(json!({"tone": "#fff"})));
    let (_, report) = build_with(&raw, &loader);
    let d = diag(&report, "missing_param");
    assert!(d.message.contains("label"));
    assert_eq!(d.path, "/tracks/0/clips/0/vars");

    for bad in [
        json!({"label": 5}),
        json!({"label": "x", "tone": "red"}),
        json!({"label": "x", "tone": 3}),
    ] {
        let (raw, loader) = with_card(instance(bad.clone()));
        let (_, report) = build_with(&raw, &loader);
        assert_eq!(code_list(&report), ["invalid_param"], "{bad}");
    }
    // no vars at all: every required param is missing
    let (raw, loader) =
        with_card(json!({"type": "component", "id": "c1", "dur": 3, "use": "card"}));
    let (_, report) = build_with(&raw, &loader);
    assert_eq!(code_list(&report), ["missing_param"]);
}

#[test]
fn param_types_and_ranges_are_enforced() {
    let comp = component(
        "p",
        1,
        json!({
            "n": {"type": "number", "min": 1, "max": 5, "default": 2},
            "e": {"type": "enum", "options": ["a", "b"], "default": "a"},
            "b": {"type": "bool", "default": true},
            "d": {"type": "duration", "default": 1},
            "i": {"type": "image", "default": "a.png"}
        }),
        json!([{"type": "image", "id": "img", "end": "self.end", "src": "$i", "radius": "$n"}]),
    );
    let loader = MemLoader::default().with_file("components/p@1.ffc.json", &comp);
    let build_vars = |vars: Value| {
        let mut raw = doc(vec![
            json!({"type": "component", "id": "c", "dur": 3, "use": "p", "vars": vars}),
        ]);
        raw["components"] = json!({"p": {"ref": "p@1"}});
        build_with(&raw, &loader)
    };
    assert!(build_vars(json!({})).1.ok());
    assert!(
        build_vars(json!({"n": 5, "e": "b", "b": false, "d": 0, "i": "b.png"}))
            .1
            .ok()
    );
    for bad in [
        json!({"n": 6}),
        json!({"n": 0}),
        json!({"n": "3"}),
        json!({"e": "c"}),
        json!({"b": "yes"}),
        json!({"d": -1}),
        json!({"i": 3}),
    ] {
        let (scene, report) = build_vars(bad.clone());
        assert!(scene.is_none(), "{bad}");
        assert_eq!(code_list(&report), ["invalid_param"], "{bad}");
    }
}

#[test]
fn missing_and_unknown_components_are_reported() {
    let mut raw = doc(vec![instance(json!({"label": "x"}))]);
    raw["components"] = json!({"card": {"ref": "card@1"}});
    let (scene, report) = build(&raw);
    assert!(scene.is_none());
    let d = diag(&report, "component_not_found");
    assert_eq!(d.target.as_ref().unwrap().kind, "component");
    assert_eq!(d.target.as_ref().unwrap().id, "card@1");
    assert!(d.message.contains("card@1.ffc.json") || d.message.contains("components/"));

    let raw = doc(vec![instance(json!({"label": "x"}))]);
    let (_, report) = build(&raw);
    let d = diag(&report, "unknown_component");
    assert_eq!(d.path, "/tracks/0/clips/0/use");

    // a std component that does not exist
    let mut raw = doc(vec![instance(json!({}))]);
    raw["components"] = json!({"card": {"ref": "std/nothing@1"}});
    diag(&build(&raw).1, "component_not_found");
    raw["components"] = json!({"card": {"ref": "std/lower-third@99"}});
    diag(&build(&raw).1, "component_not_found");
}

#[test]
fn invalid_component_files_are_reported() {
    let mut raw = doc(vec![instance(json!({"label": "x"}))]);
    raw["components"] = json!({"card": {"ref": "card@1"}});
    let mut broken = label_card();
    broken["nodes"][0]["sparkle"] = json!(true);
    let loader = MemLoader::default().with_file("components/card@1.ffc.json", &broken);
    let (scene, report) = build_with(&raw, &loader);
    assert!(scene.is_none());
    let d = diag(&report, "unknown_field");
    assert_eq!(d.path, "/tracks/0/clips/0");
    assert!(d.message.contains("card@1"), "{}", d.message);
    let mut wrong_name = label_card();
    wrong_name["revision"] = json!(2);
    let loader = MemLoader::default().with_file("components/card@1.ffc.json", &wrong_name);
    diag(&build_with(&raw, &loader).1, "invalid_component");
    let mut loader = MemLoader::default();
    loader
        .files
        .insert("components/card@1.ffc.json".into(), b"nope".to_vec());
    diag(&build_with(&raw, &loader).1, "invalid_component");
}

#[test]
fn component_refs_need_name_and_revision() {
    for bad in [
        "std/lower-third",
        "card@",
        "card@x",
        "@1",
        "../card@1",
        "/card@1",
        "a//b@1",
    ] {
        let mut raw = doc(vec![rect("a", json!(0), 1.0)]);
        raw["components"] = json!({"card": {"ref": bad}});
        let (scene, report) = build(&raw);
        assert!(scene.is_none(), "{bad}");
        let d = diag(&report, "invalid_value");
        assert_eq!(d.path, "/components/card/ref", "{bad}");
    }
}

#[test]
fn a_component_that_uses_itself_is_a_cycle() {
    let selfish = component(
        "loop",
        1,
        json!({}),
        json!([{"type": "component", "id": "again", "end": "self.end", "use": "me"}]),
    );
    let mut raw = doc(vec![
        json!({"type": "component", "id": "c", "dur": 2, "use": "me"}),
    ]);
    raw["components"] = json!({"me": {"ref": "loop@1"}});
    let loader = MemLoader::default().with_file("components/loop@1.ffc.json", &selfish);
    let (scene, report) = build_with(&raw, &loader);
    assert!(scene.is_none());
    let d = diag(&report, "component_cycle");
    assert!(d.message.contains("loop@1"), "{}", d.message);
    assert_eq!(d.target.as_ref().unwrap().kind, "component");
}

#[test]
fn mutually_recursive_components_are_a_cycle() {
    let a = component(
        "a",
        1,
        json!({}),
        json!([
        {"type": "component", "id": "x", "end": "self.end", "use": "b"}]),
    );
    let b = component(
        "b",
        1,
        json!({}),
        json!([
        {"type": "component", "id": "y", "end": "self.end", "use": "a"}]),
    );
    let mut raw = doc(vec![
        json!({"type": "component", "id": "c", "dur": 2, "use": "a"}),
    ]);
    raw["components"] = json!({"a": {"ref": "a@1"}, "b": {"ref": "b@1"}});
    let loader = MemLoader::default()
        .with_file("components/a@1.ffc.json", &a)
        .with_file("components/b@1.ffc.json", &b);
    diag(&build_with(&raw, &loader).1, "component_cycle");
}

#[test]
fn a_chain_of_sixteen_components_errors_without_overflowing() {
    // c0 -> c1 -> ... -> c15 (-> a rect)
    let chain = |len: usize| {
        let mut loader = MemLoader::default();
        let mut aliases = serde_json::Map::new();
        for i in 0..len {
            let inner = if i + 1 < len {
                json!({"type": "component", "id": "n", "end": "self.end", "use": format!("c{}", i + 1)})
            } else {
                json!({"type": "rect", "id": "leaf", "end": "self.end", "fill": "#fff"})
            };
            loader = loader.with_file(
                &format!("components/c{i}@1.ffc.json"),
                &component(&format!("c{i}"), 1, json!({}), json!([inner])),
            );
            aliases.insert(format!("c{i}"), json!({"ref": format!("c{i}@1")}));
        }
        let mut raw = doc(vec![
            json!({"type": "component", "id": "top", "dur": 2, "use": "c0"}),
        ]);
        raw["components"] = Value::Object(aliases);
        (raw, loader)
    };
    let (raw, loader) = chain(15);
    let (scene, report) = build_with(&raw, &loader);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    assert!(scene.is_some());
    let (raw, loader) = chain(16);
    let (scene, report) = build_with(&raw, &loader);
    assert!(scene.is_none());
    diag(&report, "component_cycle");
    let (raw, loader) = chain(40);
    diag(&build_with(&raw, &loader).1, "component_cycle");
}

#[test]
fn nested_components_get_nested_ids() {
    let outer = component(
        "outer",
        1,
        json!({"t": {"type": "text", "default": "deep"}}),
        json!([{"type": "component", "id": "inner", "end": "self.end", "use": "card",
                "vars": {"label": "$t"}}]),
    );
    let mut raw = doc(vec![
        json!({"type": "component", "id": "o", "dur": 2, "use": "outer"}),
    ]);
    raw["components"] = json!({"outer": {"ref": "outer@1"}, "card": {"ref": "card@1"}});
    let loader = MemLoader::default()
        .with_file("components/outer@1.ffc.json", &outer)
        .with_file("components/card@1.ffc.json", &label_card());
    let (scene, report) = build_with(&raw, &loader);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    let scene = scene.unwrap();
    let SKind::Text(t) = &node(&scene, "o/inner/label").kind else {
        panic!()
    };
    assert_eq!(t.text, "deep");
    assert_eq!(node(&scene, "o/inner/label").end, secs(2.0));
}

#[test]
fn tokens_are_available_inside_components() {
    let comp = component(
        "tok",
        1,
        json!({}),
        json!([{"type": "rect", "id": "r", "end": "self.end", "fill": "$tokens.brand"}]),
    );
    let mut raw = doc(vec![
        json!({"type": "component", "id": "c", "dur": 2, "use": "tok"}),
    ]);
    raw["components"] = json!({"tok": {"ref": "tok@1"}});
    raw["tokens"] = json!({"brand": "#102030"});
    let loader = MemLoader::default().with_file("components/tok@1.ffc.json", &comp);
    let scene = build_with(&raw, &loader).0.expect("scene");
    let SKind::Rect { fill, .. } = &node(&scene, "c/r").kind else {
        panic!()
    };
    assert_eq!(
        fill,
        &Some(fastframes_doc::SFill::Solid([0x10, 0x20, 0x30, 0xff]))
    );
}

#[test]
fn component_content_cannot_reach_document_ids_and_may_not_exceed_the_instance() {
    let comp = component(
        "peek",
        1,
        json!({}),
        json!([{"type": "rect", "id": "r", "at": "outside.end", "end": "self.end", "fill": "#fff"}]),
    );
    let mut raw = doc(vec![
        rect("outside", json!(0), 1.0),
        json!({"type": "component", "id": "c", "at": 1, "dur": 2, "use": "peek"}),
    ]);
    raw["components"] = json!({"peek": {"ref": "peek@1"}});
    let loader = MemLoader::default().with_file("components/peek@1.ffc.json", &comp);
    diag(&build_with(&raw, &loader).1, "unresolved_anchor");

    let long = component(
        "long",
        1,
        json!({}),
        json!([{"type": "rect", "id": "r", "dur": 9, "fill": "#fff"}]),
    );
    let mut raw = doc(vec![
        json!({"type": "component", "id": "c", "dur": 2, "use": "long"}),
    ]);
    raw["components"] = json!({"long": {"ref": "long@1"}});
    let loader = MemLoader::default().with_file("components/long@1.ffc.json", &long);
    let built = build_with(&raw, &loader);
    let d = diag(&built.1, "child_outside_parent");
    assert_eq!(d.target.as_ref().unwrap().id, "c/r");
    assert_eq!(d.path, "/tracks/0/clips/0");
}

#[test]
fn ids_inside_components_must_not_collide() {
    let (mut raw, loader) = with_card(instance(json!({"label": "Hi"})));
    raw["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "second", "clips": [
        rect("c1/bg", json!(0), 1.0)]}));
    // `c1/bg` is not even a valid hand-written id
    let (_, report) = build_with(&raw, &loader);
    diag(&report, "invalid_id");
}

// --- the embedded std set -------------------------------------------------------

fn lower_third(vars: Value) -> Value {
    let mut raw = doc(vec![
        json!({"type": "component", "id": "lt", "at": 1, "dur": 4, "use": "lower",
               "box": {"x": 60, "y": 1400}, "vars": vars}),
    ]);
    raw["components"] = json!({"lower": {"ref": "std/lower-third@1"}});
    raw
}

#[test]
fn std_lower_third_loads_without_any_file() {
    let raw = lower_third(json!({"title": "Ada Lovelace", "subtitle": "Analyst", "font": "main"}));
    let (scene, report) = build(&raw);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    let scene = scene.unwrap();
    let lt = node(&scene, "lt");
    let SKind::Group {
        children,
        component,
    } = &lt.kind
    else {
        panic!()
    };
    assert_eq!(component.as_deref(), Some("std/lower-third@1"));
    assert_eq!(lt.start, secs(1.0));
    assert_eq!(lt.end, secs(5.0));
    assert_eq!(lt.common.boxx.x, 60.0);
    assert!(lt.common.boxx.w.is_some() && lt.common.boxx.h.is_some());
    let ids: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        ["lt/plate", "lt/accent-bar", "lt/title", "lt/subtitle"]
    );
    for c in children {
        assert!(c.start >= lt.start && c.end <= lt.end, "{}", c.id);
        assert_eq!(c.end, lt.end);
    }
    let SKind::Text(title) = &node(&scene, "lt/title").kind else {
        panic!()
    };
    assert_eq!(title.text, "Ada Lovelace");
    assert_eq!(title.props.font, "main");
    assert!(!node(&scene, "lt/title").common.anims.is_empty());
    let SKind::Rect { fill, .. } = &node(&scene, "lt/accent-bar").kind else {
        panic!()
    };
    assert_eq!(
        fill,
        &Some(fastframes_doc::SFill::Solid([0xff, 0xcc, 0x00, 0xff]))
    );
}

#[test]
fn std_lower_third_params_default_and_validate() {
    // subtitle defaults to the empty string, which is allowed
    let (scene, report) = build(&lower_third(json!({"title": "Hi", "font": "main"})));
    assert!(report.ok(), "{:#?}", report.diagnostics);
    let scene = scene.unwrap();
    let SKind::Text(sub) = &node(&scene, "lt/subtitle").kind else {
        panic!()
    };
    assert_eq!(sub.text, "");
    let (scene, report) = build(&lower_third(
        json!({"title": "Hi", "font": "main", "accent": "#00ff00"}),
    ));
    assert!(report.ok());
    let scene = scene.unwrap();
    let SKind::Rect { fill, .. } = &node(&scene, "lt/accent-bar").kind else {
        panic!()
    };
    assert_eq!(fill, &Some(fastframes_doc::SFill::Solid([0, 255, 0, 255])));
    let (_, report) = build(&lower_third(json!({"font": "main"})));
    assert_eq!(diag(&report, "missing_param").severity, Severity::Error);
    let (_, report) = build(&lower_third(json!({"title": "Hi"})));
    assert!(code_list(&report).contains(&"missing_param"));
    let (_, report) = build(&lower_third(json!({"title": "Hi", "font": "nope"})));
    diag(&report, "unknown_font");
    let (_, report) = build(&lower_third(
        json!({"title": "Hi", "font": "main", "accent": "gold"}),
    ));
    diag(&report, "invalid_param");
}

#[test]
fn std_lower_third_can_be_overridden_by_a_document_directory_file() {
    let mut custom = component(
        "std/lower-third",
        1,
        json!({}),
        json!([
        {"type": "rect", "id": "only", "end": "self.end", "fill": "#fff"}]),
    );
    custom["size"] = json!({"w": 10, "h": 10});
    let loader = MemLoader::default().with_file("components/std/lower-third@1.ffc.json", &custom);
    let (scene, report) = build_with(&lower_third(json!({})), &loader);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    node(&scene.unwrap(), "lt/only");
}

#[test]
fn job_inputs_flow_into_component_vars() {
    let mut raw = lower_third(json!({"title": "$name", "font": "main"}));
    raw["inputs"] = json!({"name": {"type": "text", "default": "Anon"}});
    let mut extra = BindInputs::default();
    extra.inputs.insert("name".into(), json!("Grace"));
    let (scene, report) = fastframes_doc::build_scene(&raw, &extra, &MemLoader::default());
    assert!(report.ok(), "{:#?}", report.diagnostics);
    let scene = scene.unwrap();
    let SKind::Text(t) = &node(&scene, "lt/title").kind else {
        panic!()
    };
    assert_eq!(t.text, "Grace");
}

#[test]
fn fan_out_of_nested_components_is_capped() {
    // each level holds 10 instances of the next: 10^6 leaves without the cap
    let mut loader = MemLoader::default();
    let mut aliases = serde_json::Map::new();
    for i in 0..6 {
        let nodes: Vec<Value> = (0..10)
            .map(|k| {
                if i < 5 {
                    json!({"type": "component", "id": format!("n{k}"), "end": "self.end", "use": format!("c{}", i + 1)})
                } else {
                    json!({"type": "rect", "id": format!("n{k}"), "end": "self.end", "fill": "#fff"})
                }
            })
            .collect();
        loader = loader.with_file(
            &format!("components/c{i}@1.ffc.json"),
            &component(&format!("c{i}"), 1, json!({}), json!(nodes)),
        );
        aliases.insert(format!("c{i}"), json!({"ref": format!("c{i}@1")}));
    }
    let mut raw = doc(vec![
        json!({"type": "component", "id": "top", "dur": 2, "use": "c0"}),
    ]);
    raw["components"] = Value::Object(aliases);
    let (scene, report) = build_with(&raw, &loader);
    assert!(scene.is_none());
    diag(&report, "scene_too_large");
}

fn with_job_tokens(raw: &Value, loader: &MemLoader, tokens: Value) -> fastframes_doc::Report {
    let extra = BindInputs {
        tokens: serde_json::from_value(tokens).unwrap(),
        ..BindInputs::default()
    };
    fastframes_doc::build_scene(raw, &extra, loader).1
}

#[test]
fn a_job_token_nothing_declares_or_uses_is_unknown_token() {
    let (mut raw, loader) = with_card(instance(json!({"label": "Hi"})));
    raw["tokens"] = json!({"accent": "#ff0000"});
    let report = with_job_tokens(&raw, &loader, json!({"acent": "#00ff00"}));
    assert_eq!(code_list(&report), vec!["unknown_token"]);
    // A warning: the scene still builds.
    assert!(report.ok(), "{report:?}");
    let d = diag(&report, "unknown_token");
    assert_eq!(d.severity, fastframes_doc::Severity::Warning);
    assert_eq!(d.path, "/tokens/acent");
    assert_eq!(d.target.as_ref().unwrap().kind, "token");
    assert!(d.message.contains("acent"), "{}", d.message);
}

#[test]
fn job_tokens_that_are_declared_or_used_anywhere_are_accepted() {
    // Declared by the document.
    let (mut raw, loader) = with_card(instance(json!({"label": "Hi"})));
    raw["tokens"] = json!({"accent": "#ff0000"});
    assert!(with_job_tokens(&raw, &loader, json!({"accent": "#00ff00"})).ok());

    // Not declared, but read by a component the document uses.
    let card = component(
        "card",
        1,
        json!({"label": {"type": "text"}}),
        json!([{"type": "rect", "id": "bg", "at": 0, "end": "self.end", "fill": "$tokens.brand"}]),
    );
    let mut raw = doc(vec![instance(json!({"label": "Hi"}))]);
    raw["components"] = json!({"card": {"ref": "card@1"}});
    let loader = MemLoader::default().with_file("components/card@1.ffc.json", &card);
    let report = with_job_tokens(&raw, &loader, json!({"brand": "#123456"}));
    assert!(report.ok(), "{report:?}");
}

#[test]
fn a_component_file_may_not_have_a_tokens_section() {
    let mut card = label_card();
    card["tokens"] = json!({"x": 1});
    let mut raw = doc(vec![instance(json!({"label": "Hi"}))]);
    raw["components"] = json!({"card": {"ref": "card@1"}});
    let loader = MemLoader::default().with_file("components/card@1.ffc.json", &card);
    let (_, report) = build_with(&raw, &loader);
    assert!(code_list(&report).contains(&"unknown_field"), "{report:?}");
}

#[test]
fn an_unknown_binding_in_a_component_points_at_params() {
    let card = component(
        "card",
        1,
        json!({}),
        json!([{"type": "rect", "id": "bg", "at": 0, "end": "self.end", "fill": "$nope"}]),
    );
    let mut raw = doc(vec![instance(json!({}))]);
    raw["components"] = json!({"card": {"ref": "card@1"}});
    let loader = MemLoader::default().with_file("components/card@1.ffc.json", &card);
    let (_, report) = build_with(&raw, &loader);
    let d = diag(&report, "unknown_binding");
    assert!(d.next[0].contains("`params`"), "{:?}", d.next);
}
