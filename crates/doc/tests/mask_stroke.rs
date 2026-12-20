//! Masks, stroke styling and motion paths in the document model.

mod common;

use common::*;
use fastframes_doc::{
    apply_edits, bind, find_node_pointer, BindInputs, Document, MaskKind, Override, Prop, SStroke,
    Severity, StrokeCap, StrokeJoin,
};
use serde_json::{json, Value};

fn ok(raw: &Value) -> fastframes_doc::Scene {
    let (scene, report) = build(raw);
    assert!(report.ok(), "{:#?}", report.diagnostics);
    scene.expect("scene")
}

fn fails(raw: &Value, code: &str) -> fastframes_doc::Diagnostic {
    let (scene, report) = build(raw);
    assert!(scene.is_none(), "a scene must not be built for {code}");
    let d = diag(&report, code).clone();
    assert_eq!(d.severity, Severity::Error);
    assert!(!d.next.is_empty(), "{code} has a next step");
    d
}

fn masked(mask: Value) -> Value {
    json!({"type": "rect", "id": "r", "dur": 2, "fill": "#f00", "mask": mask})
}

fn ellipse(id: &str) -> Value {
    json!({"type": "ellipse", "id": id, "dur": 2, "fill": "#fff"})
}

// --- masks ------------------------------------------------------------------------

#[test]
fn mask_round_trips_and_lowers() {
    let raw = doc(vec![masked(json!({
        "type": "luminance", "invert": true, "nodes": [ellipse("m1")]
    }))]);
    let parsed: Document = serde_json::from_value(raw.clone()).unwrap();
    let again: Document = serde_json::from_value(serde_json::to_value(&parsed).unwrap()).unwrap();
    assert_eq!(again, parsed);
    assert_eq!(
        serde_json::to_value(&parsed).unwrap()["tracks"][0]["clips"][0]["mask"]["type"],
        "luminance"
    );
    let scene = ok(&raw);
    let mask = node(&scene, "r").common.mask.as_ref().expect("mask");
    assert_eq!(mask.kind, MaskKind::Luminance);
    assert!(mask.invert);
    assert_eq!(mask.nodes.len(), 1);
    assert_eq!(mask.nodes[0].id, "m1");
    assert_eq!(mask.nodes[0].pointer, "/tracks/0/clips/0/mask/nodes/0");
    // Defaults.
    let scene = ok(&doc(vec![masked(json!({"type": "alpha", "nodes": []}))]));
    let mask = node(&scene, "r").common.mask.as_ref().unwrap();
    assert_eq!((mask.kind, mask.invert), (MaskKind::Alpha, false));
}

#[test]
fn audio_in_a_mask_is_invalid() {
    let d = fails(
        &doc(vec![masked(json!({"type": "alpha", "nodes": [
            {"type": "audio", "id": "a", "src": "a.wav", "dur": 1}
        ]}))]),
        "invalid_mask_node",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/mask/nodes/0");
    assert!(d.fix.is_some());
}

fn nested_masks(levels: usize) -> Value {
    let mut node = ellipse("leaf");
    for k in (0..levels).rev() {
        node = json!({"type": "rect", "id": format!("m{k}"), "dur": 2, "fill": "#fff",
                      "mask": {"type": "alpha", "nodes": [node]}});
    }
    doc(vec![node])
}

#[test]
fn masks_nest_at_most_four_deep() {
    ok(&nested_masks(4));
    let d = fails(&nested_masks(5), "mask_depth");
    assert!(d.path.ends_with("/mask"), "{}", d.path);
}

#[test]
fn mask_node_ids_are_unique_scene_wide() {
    let raw = doc(vec![
        masked(json!({"type": "alpha", "nodes": [ellipse("other")]})),
        json!({"type": "rect", "id": "other", "dur": 1, "fill": "#fff"}),
    ]);
    fails(&raw, "duplicate_id");
}

#[test]
fn mask_node_times_are_relative_to_the_masked_node() {
    let raw = doc(vec![
        json!({"type": "rect", "id": "a", "dur": 1.5, "fill": "#fff"}),
        json!({"type": "rect", "id": "r", "at": 1, "dur": 2, "fill": "#f00",
        "mask": {"type": "alpha", "nodes": [
            {"type": "ellipse", "id": "m1", "at": 0.5, "dur": 1, "fill": "#fff"},
            {"type": "ellipse", "id": "m2", "at": "a.end", "dur": 1, "fill": "#fff"}
        ]}}),
    ]);
    let scene = ok(&raw);
    let mask = node(&scene, "r").common.mask.as_ref().unwrap();
    assert_eq!(mask.nodes[0].start, secs(1.5));
    assert_eq!(mask.nodes[0].end, secs(2.5));
    // An anchor names an absolute time, as for group children.
    assert_eq!(mask.nodes[1].start, secs(1.5));
    // Mask nodes may not outlast the masked node.
    let mut late = raw.clone();
    late["tracks"][1]["clips"][0]["mask"]["nodes"][0]["dur"] = json!(5);
    let d = fails(&late, "child_outside_parent");
    assert!(d.path.ends_with("/mask/nodes/0"), "{}", d.path);
}

#[test]
fn mask_and_motion_on_audio_are_not_applicable() {
    for (field, value) in [
        ("mask", json!({"type": "alpha", "nodes": []})),
        ("motion", json!({"path": "M0 0 L10 0"})),
    ] {
        let mut a = json!({"type": "audio", "id": "a", "src": "a.wav", "dur": 1});
        a[field] = value;
        let d = fails(&doc(vec![a]), "field_not_applicable");
        assert_eq!(d.path, format!("/tracks/0/clips/0/{field}"));
    }
}

#[test]
fn overrides_and_edits_reach_mask_nodes() {
    let raw = doc(vec![masked(
        json!({"type": "alpha", "nodes": [ellipse("m1")]}),
    )]);
    assert_eq!(
        find_node_pointer(&raw, "m1").as_deref(),
        Some("/tracks/0/clips/0/mask/nodes/0")
    );
    let extra = BindInputs {
        overrides: vec![Override {
            id: "m1".into(),
            set: serde_json::from_value(json!({"fill": "#000"})).unwrap(),
        }],
        ..BindInputs::default()
    };
    let (bound, diags) = bind(&raw, &extra);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(
        bound.value.pointer("/tracks/0/clips/0/mask/nodes/0/fill"),
        Some(&json!("#000"))
    );
    let out = apply_edits(
        &raw,
        &[json!({"op": "set", "id": "m1", "path": "box.w", "value": 40})],
        &BindInputs::default(),
        &MemLoader::default(),
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/0/clips/0/mask/nodes/0/box/w"]);
    assert!(out.report.ok(), "{:#?}", out.report.diagnostics);
    // Removing a mask node removes it from the mask.
    let out = apply_edits(
        &raw,
        &[json!({"op": "remove_node", "id": "m1"})],
        &BindInputs::default(),
        &MemLoader::default(),
    )
    .unwrap();
    assert_eq!(find_node_pointer(&out.document, "m1"), None);
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/mask/nodes"),
        Some(&json!([]))
    );
    // Removing the masked node removes what its mask holds too.
    let out = apply_edits(
        &raw,
        &[json!({"op": "remove_node", "id": "r"})],
        &BindInputs::default(),
        &MemLoader::default(),
    )
    .unwrap();
    assert_eq!(find_node_pointer(&out.document, "r"), None);
    assert_eq!(find_node_pointer(&out.document, "m1"), None);
}

#[test]
fn overrides_and_styles_may_not_replace_a_mask() {
    let raw = doc(vec![masked(
        json!({"type": "alpha", "nodes": [ellipse("m1")]}),
    )]);
    let extra = BindInputs {
        overrides: vec![Override {
            id: "r".into(),
            set: serde_json::from_value(json!({"mask": {"type": "alpha", "nodes": []}})).unwrap(),
        }],
        ..BindInputs::default()
    };
    let (_, diags) = bind(&raw, &extra);
    assert!(
        diags.iter().any(|d| d.code == "override_forbidden_path"),
        "{diags:?}"
    );
    let mut styled = raw.clone();
    styled["styles"] = json!({"masked": {"mask": {"type": "alpha", "nodes": []}}});
    styled["tracks"][0]["clips"][0]["style"] = json!("masked");
    let (_, diags) = bind(&styled, &BindInputs::default());
    assert!(
        diags
            .iter()
            .any(|d| d.code == "invalid_value" && d.message.contains("\"mask\"")),
        "{diags:?}"
    );
}

#[test]
fn styles_apply_to_mask_nodes() {
    let mut raw = doc(vec![masked(json!({"type": "alpha", "nodes": [
        {"type": "ellipse", "id": "m1", "dur": 2, "style": "soft"}
    ]}))]);
    raw["styles"] = json!({"soft": {"fill": "#ffffff80"}});
    let scene = ok(&raw);
    let m = &node(&scene, "r").common.mask.as_ref().unwrap().nodes[0];
    assert!(matches!(
        &m.kind,
        fastframes_doc::SKind::Ellipse {
            fill: Some(fastframes_doc::SFill::Solid([255, 255, 255, 128])),
            ..
        }
    ));
}

// --- stroke styling ----------------------------------------------------------------

fn stroked(stroke: Value) -> Value {
    doc(vec![
        json!({"type": "path", "id": "p", "dur": 1, "d": "M0 0 L100 0", "stroke": stroke}),
    ])
}

fn stroke_of(scene: &fastframes_doc::Scene) -> SStroke {
    match &node(scene, "p").kind {
        fastframes_doc::SKind::Path { stroke, .. } => stroke.clone().unwrap(),
        _ => unreachable!(),
    }
}

#[test]
fn stroke_styling_lowers_with_defaults() {
    let s = stroke_of(&ok(&stroked(json!({"color": "#fff", "width": 4}))));
    assert_eq!(
        s,
        SStroke {
            color: [255, 255, 255, 255],
            width: 4.0,
            cap: StrokeCap::Butt,
            join: StrokeJoin::Miter,
            dash: vec![],
            dash_offset: 0.0,
            trim: [0.0, 1.0, 0.0],
            measured: Default::default(),
        }
    );
    let s = stroke_of(&ok(&stroked(json!({
        "color": "#fff", "width": 4, "cap": "round", "join": "bevel",
        "dash": [10, 5, 2], "dash_offset": -3, "trim": {"start": 0.25, "offset": 0.5}
    }))));
    assert_eq!((s.cap, s.join), (StrokeCap::Round, StrokeJoin::Bevel));
    assert_eq!(s.dash, vec![10.0, 5.0, 2.0]);
    assert_eq!(s.dash_offset, -3.0);
    assert_eq!(s.trim, [0.25, 1.0, 0.5]);
}

#[test]
fn bad_dashes_are_invalid_dash() {
    for dash in [json!([]), json!([-1]), json!([0, 0]), json!(vec![1; 17])] {
        let d = fails(
            &stroked(json!({"color": "#fff", "width": 2, "dash": dash})),
            "invalid_dash",
        );
        assert_eq!(d.path, "/tracks/0/clips/0/stroke/dash");
    }
}

#[test]
fn trim_values_must_be_fractions() {
    let d = fails(
        &stroked(json!({"color": "#fff", "width": 2, "trim": {"start": 1.5}})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/stroke/trim/start");
}

fn text(stroke: Value) -> Value {
    doc(vec![
        json!({"type": "text", "id": "t", "dur": 1, "text": "Hi", "font": "main",
                    "size": 40, "box": {"w": 200}, "stroke": stroke}),
    ])
}

#[test]
fn text_strokes_take_no_dash_or_trim() {
    for (field, value) in [
        ("dash", json!([4, 4])),
        ("dash_offset", json!(2)),
        ("trim", json!({"end": 0.5})),
    ] {
        let mut stroke = json!({"color": "#000", "width": 2});
        stroke[field] = value;
        let d = fails(&text(stroke), "unsupported_text_stroke");
        assert_eq!(d.path, format!("/tracks/0/clips/0/stroke/{field}"));
        assert!(d.fix.is_some());
    }
    // Text strokes stay round unless told otherwise.
    let scene = ok(&text(json!({"color": "#000", "width": 2})));
    let fastframes_doc::SKind::Text(t) = &node(&scene, "t").kind else {
        unreachable!()
    };
    let st = t.props.stroke.as_ref().unwrap();
    assert_eq!((st.cap, st.join), (StrokeCap::Round, StrokeJoin::Round));
}

#[test]
fn stroke_props_animate_on_shapes_only_where_noted() {
    let anim = |prop: &str, to: Value| json!([{"prop": prop, "from": 0, "to": to, "dur": 1}]);
    let mut p = json!({"type": "path", "id": "p", "dur": 1, "d": "M0 0 L100 0",
                       "stroke": {"color": "#fff", "width": 2}});
    for prop in [
        "stroke.width",
        "stroke.dash_offset",
        "stroke.trim.start",
        "stroke.trim.end",
        "stroke.trim.offset",
    ] {
        p["animate"] = anim(prop, json!(1));
        ok(&doc(vec![p.clone()]));
    }
    p["animate"] = json!([{"prop": "stroke.color", "to": "#f00", "dur": 1}]);
    let scene = ok(&doc(vec![p.clone()]));
    assert_eq!(node(&scene, "p").common.anims[0].prop, Prop::StrokeColor);
    // Out of range keyframes.
    p["animate"] = anim("stroke.trim.end", json!(1.5));
    fails(&doc(vec![p.clone()]), "invalid_value");
    // Trim on text, and a stroke property without a stroke.
    let mut t = json!({"type": "text", "id": "t", "dur": 1, "text": "Hi", "font": "main",
                       "size": 40, "box": {"w": 200}, "stroke": {"color": "#000", "width": 2},
                       "animate": anim("stroke.trim.end", json!(1))});
    fails(&doc(vec![t.clone()]), "invalid_anim_prop");
    t["animate"] = anim("stroke.width", json!(4));
    ok(&doc(vec![t]));
    let r = json!({"type": "rect", "id": "r", "dur": 1, "fill": "#fff",
                   "animate": anim("stroke.width", json!(4))});
    fails(&doc(vec![r]), "invalid_anim_prop");
}

// --- motion -------------------------------------------------------------------------

#[test]
fn motion_lowers_and_checks_its_path() {
    let r = |motion: Value| {
        doc(vec![
            json!({"type": "rect", "id": "r", "dur": 1, "fill": "#fff",
                        "box": {"w": 10, "h": 10}, "motion": motion}),
        ])
    };
    let scene = ok(&r(
        json!({"path": "M0 0 L100 0", "rotate": true, "progress": 0.25}),
    ));
    let m = node(&scene, "r").common.motion.as_ref().unwrap();
    assert_eq!(
        (m.path.as_str(), m.rotate, m.progress),
        ("M0 0 L100 0", true, 0.25)
    );
    let d = fails(&r(json!({"path": "M0 0 Q"})), "invalid_path_data");
    assert_eq!(d.path, "/tracks/0/clips/0/motion/path");
    let d = fails(
        &r(json!({"path": "M0 0 L1 1", "progress": 2})),
        "invalid_value",
    );
    assert_eq!(d.path, "/tracks/0/clips/0/motion/progress");
    // `motion.progress` animates, only with a motion.
    let mut a = r(json!({"path": "M0 0 L100 0"}));
    a["tracks"][0]["clips"][0]["animate"] =
        json!([{"prop": "motion.progress", "to": 1, "dur": 1, "ease": "out-back"}]);
    ok(&a);
    a["tracks"][0]["clips"][0]
        .as_object_mut()
        .unwrap()
        .remove("motion");
    fails(&a, "invalid_anim_prop");
}
