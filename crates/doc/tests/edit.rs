mod common;

use common::{code_list, doc, doc1, rect, MemLoader};
use fastframes_doc::{apply_edits, edit_command_schema, BindInputs, Report};
use serde_json::{json, Value};

fn text(id: &str, at: f64, dur: f64) -> Value {
    json!({"type": "text", "id": id, "at": at, "dur": dur, "text": "Hi", "font": "main", "size": 40})
}

fn run(raw: &Value, commands: Vec<Value>) -> Result<fastframes_doc::EditOutcome, Report> {
    apply_edits(
        raw,
        &commands,
        &BindInputs::default(),
        &MemLoader::default(),
    )
}

fn codes(report: &Report) -> Vec<String> {
    code_list(report).into_iter().map(String::from).collect()
}

fn err_codes(result: Result<fastframes_doc::EditOutcome, Report>) -> Vec<String> {
    codes(&result.expect_err("expected Err"))
}

/// Two clips on separate tracks: `r1` (rect) on track-0, `t1` (text) on track-1.
fn base() -> Value {
    doc(vec![rect("r1", json!(0), 2.0), text("t1", 0.0, 2.0)])
}

#[test]
fn set_changes_only_the_target_pointer() {
    let raw = base();
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "t1", "path": "size", "value": 64})],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/1/clips/0/size"]);
    assert_eq!(
        out.document.pointer("/tracks/1/clips/0/size"),
        Some(&json!(64))
    );
    let mut restored = out.document.clone();
    *restored.pointer_mut("/tracks/1/clips/0/size").unwrap() = json!(40);
    assert_eq!(restored, raw);
    assert!(out.report.ok());
}

#[test]
fn set_creates_intermediate_objects_and_null_removes() {
    let raw = base();
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "r1", "path": "transform.rotate", "value": 15})],
    )
    .unwrap();
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/transform/rotate"),
        Some(&json!(15))
    );
    assert_eq!(out.changed, vec!["/tracks/0/clips/0/transform/rotate"]);

    let out2 = run(
        &out.document,
        vec![json!({"op": "set", "id": "r1", "path": "fill", "value": null})],
    )
    .unwrap();
    assert!(out2.document.pointer("/tracks/0/clips/0/fill").is_none());
    assert_eq!(out2.changed, vec!["/tracks/0/clips/0/fill"]);
}

#[test]
fn set_rejects_structural_and_unknown_targets() {
    let raw = base();
    for path in ["id", "type", "children"] {
        let c = err_codes(run(
            &raw,
            vec![json!({"op": "set", "id": "t1", "path": path, "value": "x"})],
        ));
        assert_eq!(c, vec!["edit_forbidden_path"], "path {path}");
    }
    let c = err_codes(run(
        &raw,
        vec![json!({"op": "set", "id": "nope", "path": "size", "value": 1})],
    ));
    assert_eq!(c, vec!["edit_unknown_id"]);
    let c = err_codes(run(
        &raw,
        vec![json!({"op": "set", "id": "inst/title", "path": "size", "value": 1})],
    ));
    assert_eq!(c, vec!["edit_component_internal"]);
}

#[test]
fn edit_diagnostics_carry_command_pointer_target_and_next() {
    let raw = base();
    let report = run(
        &raw,
        vec![
            json!({"op": "set", "id": "t1", "path": "size", "value": 50}),
            json!({"op": "set", "id": "nope", "path": "size", "value": 1}),
        ],
    )
    .unwrap_err();
    let d = common::diag(&report, "edit_unknown_id");
    assert_eq!(d.path, "/commands/1");
    assert_eq!(d.target.as_ref().unwrap().id, "nope");
    assert!(!d.next.is_empty());
}

#[test]
fn add_then_remove_restores_the_document_exactly() {
    let raw = base();
    let added = run(
        &raw,
        vec![json!({"op": "add_node", "track": "track-0", "node": rect("r2", json!(3), 1.0)})],
    )
    .unwrap();
    assert_eq!(added.changed, vec!["/tracks/0/clips/1"]);
    assert_eq!(
        added.document.pointer("/tracks/0/clips/1/id"),
        Some(&json!("r2"))
    );
    let removed = run(
        &added.document,
        vec![json!({"op": "remove_node", "id": "r2"})],
    )
    .unwrap();
    assert_eq!(removed.changed, vec!["/tracks/0/clips/1"]);
    assert_eq!(
        serde_json::to_string(&removed.document).unwrap(),
        serde_json::to_string(&raw).unwrap()
    );
}

#[test]
fn add_node_errors() {
    let raw = base();
    let dup = json!({"op": "add_node", "track": "track-0", "node": rect("t1", json!(5), 1.0)});
    assert_eq!(err_codes(run(&raw, vec![dup])), vec!["edit_duplicate_id"]);
    let no_track = json!({"op": "add_node", "track": "zzz", "node": rect("r9", json!(5), 1.0)});
    assert_eq!(
        err_codes(run(&raw, vec![no_track])),
        vec!["edit_unknown_track"]
    );
    let far = json!({"op": "add_node", "track": "track-0", "index": 5, "node": rect("r9", json!(5), 1.0)});
    assert_eq!(
        err_codes(run(&raw, vec![far])),
        vec!["edit_index_out_of_range"]
    );
    let both = json!({"op": "add_node", "track": "track-0", "parent": "g", "node": rect("r9", json!(5), 1.0)});
    assert_eq!(
        err_codes(run(&raw, vec![both])),
        vec!["edit_invalid_command"]
    );
    let ghost = json!({"op": "add_node", "parent": "ghost", "node": rect("r9", json!(5), 1.0)});
    assert_eq!(err_codes(run(&raw, vec![ghost])), vec!["edit_unknown_id"]);
}

#[test]
fn add_node_into_a_group() {
    let raw = doc1(vec![json!({
        "type": "group", "id": "g", "at": 0, "dur": 4,
        "children": [rect("c1", json!(0), 1.0)]
    })]);
    let out = run(
        &raw,
        vec![
            json!({"op": "add_node", "parent": "g", "index": 0, "node": rect("c0", json!(1), 1.0)}),
        ],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/0/clips/0/children/0"]);
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/children/1/id"),
        Some(&json!("c1"))
    );
    let c = err_codes(run(
        &base(),
        vec![json!({"op": "add_node", "parent": "r1", "node": rect("c0", json!(1), 1.0)})],
    ));
    assert_eq!(c, vec!["edit_invalid_command"]);
}

#[test]
fn add_node_into_a_repeat() {
    let raw = doc1(vec![json!({
        "type": "repeat", "id": "rep", "at": 0, "dur": 4, "count": 3,
        "children": [rect("c1", json!(0), 1.0)]
    })]);
    let out = run(
        &raw,
        vec![json!({"op": "add_node", "parent": "rep", "node": rect("c2", json!(1), 1.0)})],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/0/clips/0/children/1"]);
}

#[test]
fn add_node_into_a_stack() {
    let sized = |id: &str, at: f64| {
        let mut r = rect(id, json!(at), 1.0);
        r["box"] = json!({"w": 10, "h": 10});
        r
    };
    let raw = doc1(vec![json!({
        "type": "stack", "id": "st", "at": 0, "dur": 4,
        "children": [sized("c1", 0.0)]
    })]);
    let out = run(
        &raw,
        vec![json!({"op": "add_node", "parent": "st", "node": sized("c2", 1.0)})],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/0/clips/0/children/1"]);
}

#[test]
fn move_node_to_another_track_at_index_zero() {
    let raw = base();
    let out = run(
        &raw,
        vec![json!({"op": "move_node", "id": "t1", "track": "track-0", "index": 0})],
    )
    .unwrap_err();
    // r1 and t1 both run 0..2 s, so the move collides.
    assert!(codes(&out).contains(&"clip_overlap".to_string()));

    let raw = doc(vec![rect("r1", json!(0), 1.0), rect("r2", json!(2), 1.0)]);
    let out = run(
        &raw,
        vec![json!({"op": "move_node", "id": "r2", "track": "track-0", "index": 0})],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/0/clips/0"]);
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/id"),
        Some(&json!("r2"))
    );
    assert_eq!(
        out.document.pointer("/tracks/0/clips/1/id"),
        Some(&json!("r1"))
    );
    assert_eq!(out.document.pointer("/tracks/1/clips"), Some(&json!([])));
}

#[test]
fn move_node_cannot_enter_itself() {
    let raw = doc1(vec![json!({
        "type": "group", "id": "g", "at": 0, "dur": 4,
        "children": [{"type": "group", "id": "h", "at": 0, "dur": 2, "children": []}]
    })]);
    let c = err_codes(run(
        &raw,
        vec![json!({"op": "move_node", "id": "g", "parent": "h"})],
    ));
    assert_eq!(c, vec!["edit_invalid_command"]);
}

#[test]
fn set_timing_creating_an_overlap_is_an_error() {
    let raw = doc1(vec![rect("a", json!(0), 2.0), rect("b", json!(3), 1.0)]);
    let report = run(&raw, vec![json!({"op": "set_timing", "id": "b", "at": 1})]).unwrap_err();
    assert!(codes(&report).contains(&"clip_overlap".to_string()));
}

#[test]
fn set_timing_dur_and_end_are_exclusive() {
    let raw = doc1(vec![
        json!({"type": "rect", "id": "a", "at": 0, "end": 2, "fill": "#fff"}),
    ]);
    let out = run(&raw, vec![json!({"op": "set_timing", "id": "a", "dur": 3})]).unwrap();
    let node = out.document.pointer("/tracks/0/clips/0").unwrap();
    assert_eq!(node.get("dur"), Some(&json!(3)));
    assert!(node.get("end").is_none());
    assert_eq!(
        out.changed,
        vec!["/tracks/0/clips/0/dur", "/tracks/0/clips/0/end"]
    );

    let out = run(
        &out.document,
        vec![json!({"op": "set_timing", "id": "a", "end": 5})],
    )
    .unwrap();
    let node = out.document.pointer("/tracks/0/clips/0").unwrap();
    assert!(node.get("dur").is_none());
    assert_eq!(node.get("end"), Some(&json!(5)));

    let c = err_codes(run(
        &raw,
        vec![json!({"op": "set_timing", "id": "a", "dur": 1, "end": 2})],
    ));
    assert_eq!(c, vec!["edit_invalid_command"]);
    let c = err_codes(run(&raw, vec![json!({"op": "set_timing", "id": "a"})]));
    assert_eq!(c, vec!["edit_invalid_command"]);
}

#[test]
fn set_marker_creates_and_ripples() {
    let mut raw = doc1(vec![rect("a", json!(0), 1.0)]);
    raw["markers"] =
        json!({"early": 1.0, "intro": 2.0, "mid": 4.0, "late": 6.0, "expr": "@intro + 1"});
    let out = run(
        &raw,
        vec![json!({"op": "set_marker", "name": "intro", "time": 2.5, "ripple": true})],
    )
    .unwrap();
    let m = &out.document["markers"];
    assert_eq!(m["early"].as_f64(), Some(1.0));
    assert_eq!(m["intro"].as_f64(), Some(2.5));
    assert_eq!(m["mid"].as_f64(), Some(4.5));
    assert_eq!(m["late"].as_f64(), Some(6.5));
    assert_eq!(m["expr"], json!("@intro + 1"));
    assert_eq!(
        out.changed,
        vec!["/markers/intro", "/markers/late", "/markers/mid"]
    );

    let out = run(
        &raw,
        vec![json!({"op": "set_marker", "name": "intro", "time": 3.0})],
    )
    .unwrap();
    assert_eq!(out.document["markers"]["mid"].as_f64(), Some(4.0));

    let out = run(
        &doc1(vec![rect("a", json!(0), 1.0)]),
        vec![json!({"op": "set_marker", "name": "fresh", "time": 0.5})],
    )
    .unwrap();
    assert_eq!(out.document["markers"]["fresh"].as_f64(), Some(0.5));
    assert_eq!(out.changed, vec!["/markers/fresh"]);
}

#[test]
fn set_keyframes_replaces_one_property() {
    let raw = doc1(vec![json!({
        "type": "rect", "id": "a", "at": 0, "dur": 2, "fill": "#fff",
        "animate": [
            {"prop": "opacity", "from": 0, "to": 1, "dur": 1},
            {"prop": "box.x", "from": 0, "to": 10, "dur": 1}
        ]
    })]);
    let out = run(
        &raw,
        vec![json!({"op": "set_keyframes", "id": "a", "prop": "opacity",
            "animate": [{"prop": "opacity", "from": 1, "to": 0.5, "dur": 0.5}]})],
    )
    .unwrap();
    let anims = out.document.pointer("/tracks/0/clips/0/animate").unwrap();
    assert_eq!(anims[0]["prop"], json!("opacity"));
    assert_eq!(anims[0]["to"], json!(0.5));
    assert_eq!(anims[1]["prop"], json!("box.x"));
    assert_eq!(out.changed, vec!["/tracks/0/clips/0/animate"]);

    let out = run(
        &raw,
        vec![
            json!({"op": "set_keyframes", "id": "a", "prop": "opacity", "animate": null}),
            json!({"op": "set_keyframes", "id": "a", "prop": "box.x", "animate": null}),
        ],
    )
    .unwrap();
    assert!(out.document.pointer("/tracks/0/clips/0/animate").is_none());

    // The new animations must animate the named property.
    let c = err_codes(run(
        &raw,
        vec![json!({"op": "set_keyframes", "id": "a", "prop": "opacity",
            "animate": [{"prop": "box.y", "from": 0, "to": 1, "dur": 1}]})],
    ));
    assert_eq!(c, vec!["edit_invalid_command"]);
}

#[test]
fn tracks_can_be_added_and_removed() {
    let raw = base();
    let out = run(
        &raw,
        vec![json!({"op": "add_track", "id": "extra", "index": 1})],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/1"]);
    assert_eq!(out.document.pointer("/tracks/1/id"), Some(&json!("extra")));
    assert_eq!(out.document.pointer("/tracks/1/clips"), Some(&json!([])));
    let back = run(
        &out.document,
        vec![json!({"op": "remove_track", "id": "extra"})],
    )
    .unwrap();
    assert_eq!(back.changed, vec!["/tracks/1"]);
    assert_eq!(back.document, raw);

    assert_eq!(
        err_codes(run(&raw, vec![json!({"op": "add_track", "id": "track-0"})])),
        vec!["edit_duplicate_id"]
    );
    assert_eq!(
        err_codes(run(
            &raw,
            vec![json!({"op": "add_track", "id": "x", "index": 9})]
        )),
        vec!["edit_index_out_of_range"]
    );
    assert_eq!(
        err_codes(run(
            &raw,
            vec![json!({"op": "remove_track", "id": "ghost"})]
        )),
        vec!["edit_unknown_track"]
    );
}

#[test]
fn malformed_commands_are_edit_invalid_command() {
    let raw = base();
    for bad in [
        json!({"op": "explode", "id": "t1"}),
        json!({"op": "set", "id": "t1", "path": "size"}),
        json!({"op": "set", "id": "t1", "path": "size", "value": 1, "extra": true}),
        json!({"id": "t1"}),
        json!("set"),
    ] {
        let report = run(&raw, vec![bad.clone()]).unwrap_err();
        assert_eq!(codes(&report), vec!["edit_invalid_command"], "{bad}");
        assert_eq!(report.diagnostics[0].path, "/commands/0");
    }
}

#[test]
fn commands_apply_atomically_and_leave_the_input_untouched() {
    let raw = base();
    let before = raw.clone();
    let result = run(
        &raw,
        vec![
            json!({"op": "set", "id": "t1", "path": "size", "value": 64}),
            json!({"op": "remove_node", "id": "ghost"}),
        ],
    );
    assert_eq!(codes(&result.unwrap_err()), vec!["edit_unknown_id"]);
    assert_eq!(raw, before);
}

#[test]
fn key_order_of_untouched_parts_survives() {
    let text = r##"{"tracks":[{"clips":[{"fill":"#fff","dur":2,"at":0,"type":"rect","id":"a"}],"id":"main"}],
        "canvas":{"fps":30,"height":1920,"width":1080},"version":1,"format":"fastframes"}"##;
    let raw: Value = serde_json::from_str(text).unwrap();
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "a", "path": "opacity", "value": 0.5})],
    )
    .unwrap();
    let s = serde_json::to_string(&out.document).unwrap();
    assert!(s.starts_with(r#"{"tracks":[{"clips":[{"fill":"#), "{s}");
    assert!(
        s.contains(r##""fill":"#fff","dur":2,"at":0,"type":"rect","id":"a","opacity":0.5"##),
        "{s}"
    );
    assert!(
        s.contains(r#""canvas":{"fps":30,"height":1920,"width":1080}"#),
        "{s}"
    );
}

#[test]
fn new_and_resolved_codes_compare_before_and_after() {
    // `a` is too long for nothing; instead break and then repair a reference.
    let raw = doc1(vec![
        rect("a", json!(0), 1.0),
        json!({"type": "rect", "id": "b", "at": "a.end", "dur": 1, "fill": "#fff"}),
    ]);
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "b", "path": "opacity", "value": 0.5})],
    )
    .unwrap();
    assert!(out.new_codes.is_empty() && out.resolved_codes.is_empty());

    // An already broken document accepts an edit that adds no new errors,
    // and reports what the edit fixed.
    let broken = doc1(vec![
        json!({"type": "rect", "id": "b", "at": "ghost.end", "dur": 1, "fill": "#fff"}),
    ]);
    let before_codes = codes(&common::build(&broken).1);
    assert!(!before_codes.is_empty());
    let out = run(
        &broken,
        vec![json!({"op": "set", "id": "b", "path": "opacity", "value": 0.5})],
    )
    .unwrap();
    assert!(!out.report.ok());
    assert!(out.new_codes.is_empty());
    let fixed = run(
        &broken,
        vec![json!({"op": "set_timing", "id": "b", "at": 0})],
    )
    .unwrap();
    assert!(fixed.report.ok());
    assert!(!fixed.resolved_codes.is_empty());
    assert!(fixed.new_codes.is_empty());

    // An edit that introduces an error is rejected with the full report.
    let report = run(
        &raw,
        vec![json!({"op": "set_timing", "id": "b", "at": "ghost.end"})],
    )
    .unwrap_err();
    assert!(!report.ok());
}

#[test]
fn a_hand_built_fix_array_in_edit_command_shape_applies() {
    let fix = vec![json!({"op": "set_timing", "id": "b", "at": 3})];
    for entry in &fix {
        assert!(serde_json::from_value::<fastframes_doc::EditCommand>(entry.clone()).is_ok());
    }
    let overlapping = doc1(vec![rect("a", json!(0), 2.0), rect("b", json!(1), 1.0)]);
    let out = run(&overlapping, fix).unwrap();
    assert!(out.report.ok());
    assert_eq!(out.resolved_codes, vec!["clip_overlap"]);
}

#[test]
fn bindings_survive_edits() {
    let mut raw = doc1(vec![json!({"type": "text", "id": "t", "at": 0, "dur": 2,
        "text": "$title", "font": "main", "size": 40})]);
    raw["inputs"] = json!({"title": {"type": "text", "default": "Hello"}});
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "t", "path": "size", "value": 50})],
    )
    .unwrap();
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/text"),
        Some(&json!("$title"))
    );
}

#[test]
fn the_command_schema_describes_every_op() {
    let schema = edit_command_schema();
    let text = schema.to_string();
    for op in [
        "set",
        "add_node",
        "remove_node",
        "move_node",
        "set_timing",
        "set_keyframes",
        "add_track",
        "remove_track",
        "set_marker",
    ] {
        assert!(text.contains(&format!("\"{op}\"")), "missing {op}");
    }
}

#[test]
fn a_track_without_usable_clips_is_an_error_not_a_panic() {
    for broken in [json!({"id": "bad"}), json!({"id": "bad", "clips": "no"})] {
        let mut raw = base();
        raw["tracks"].as_array_mut().unwrap().push(broken);
        let add = json!({"op": "add_node", "track": "bad", "node": rect("n", json!(0), 1.0)});
        let report = run(&raw, vec![add]).unwrap_err();
        assert_eq!(codes(&report), vec!["edit_invalid_command"]);
        assert_eq!(report.diagnostics[0].target.as_ref().unwrap().id, "bad");

        let mv = json!({"op": "move_node", "id": "r1", "track": "bad"});
        let report = run(&raw, vec![mv]).unwrap_err();
        assert_eq!(codes(&report), vec!["edit_invalid_command"]);
    }
}

#[test]
fn removing_an_anchored_node_is_an_error() {
    let raw = doc1(vec![
        rect("a", json!(0), 1.0),
        json!({"type": "rect", "id": "b", "at": "a.end", "dur": 1, "fill": "#fff"}),
    ]);
    let report = run(&raw, vec![json!({"op": "remove_node", "id": "a"})]).unwrap_err();
    assert!(!report.ok());
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.target.as_ref().is_some_and(|t| t.id == "b")));
}

#[test]
fn move_node_into_itself_names_the_node() {
    let raw = doc1(vec![
        json!({"type": "group", "id": "g", "at": 0, "dur": 4, "children": []}),
    ]);
    let report = run(
        &raw,
        vec![json!({"op": "move_node", "id": "g", "parent": "g"})],
    )
    .unwrap_err();
    let d = common::diag(&report, "edit_invalid_command");
    assert_eq!(d.target.as_ref().unwrap().id, "g");
}

#[test]
fn move_node_index_out_of_range_has_a_target_and_changes_nothing() {
    let raw = doc(vec![rect("r1", json!(0), 1.0), rect("r2", json!(2), 1.0)]);
    let report = run(
        &raw,
        vec![json!({"op": "move_node", "id": "r2", "track": "track-0", "index": 7})],
    )
    .unwrap_err();
    let d = common::diag(&report, "edit_index_out_of_range");
    assert_eq!(d.target.as_ref().unwrap().id, "track-0");
    assert_eq!(d.path, "/commands/0");
}

#[test]
fn marker_names_are_escaped_in_pointers() {
    let raw = doc1(vec![rect("a", json!(0), 1.0)]);
    let out = run(
        &raw,
        vec![json!({"op": "set_marker", "name": "drop-1", "time": 1.5})],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/markers/drop-1"]);
    // A name `@` cannot refer to is refused; its pointer is escaped.
    let report = run(
        &raw,
        vec![json!({"op": "set_marker", "name": "a/b~c", "time": 1.5})],
    )
    .unwrap_err();
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "invalid_id")
        .expect("invalid_id");
    assert_eq!(d.path, "/markers/a~1b~0c");
}

#[test]
fn add_node_with_a_duplicate_nested_id_is_rejected() {
    let raw = base();
    let group = json!({"type": "group", "id": "g", "at": 3, "dur": 1,
        "children": [rect("r1", json!(0), 1.0)]});
    let report = run(
        &raw,
        vec![json!({"op": "add_node", "track": "track-0", "node": group})],
    )
    .unwrap_err();
    let d = common::diag(&report, "edit_duplicate_id");
    assert_eq!(d.target.as_ref().unwrap().id, "r1");
}

#[test]
fn ripple_by_zero_changes_nothing_and_integers_stay_integers() {
    let mut raw = doc1(vec![rect("a", json!(0), 1.0)]);
    raw["markers"] = json!({"x": 2, "y": 5});
    let out = run(
        &raw,
        vec![json!({"op": "set_marker", "name": "x", "time": 2, "ripple": true})],
    )
    .unwrap();
    assert!(out.changed.is_empty());

    let out = run(
        &raw,
        vec![json!({"op": "set_marker", "name": "x", "time": 3, "ripple": true})],
    )
    .unwrap();
    assert_eq!(out.document["markers"]["x"], json!(3));
    assert_eq!(out.document["markers"]["y"], json!(6));

    let out = run(
        &doc1(vec![rect("a", json!(0), 1.0)]),
        vec![json!({"op": "set_timing", "id": "a", "dur": 3})],
    )
    .unwrap();
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/dur"),
        Some(&json!(3))
    );
}

#[test]
fn parse_errors_name_the_target_when_the_command_has_an_id() {
    let raw = base();
    let report = run(&raw, vec![json!({"op": "set", "id": "t1", "path": "size"})]).unwrap_err();
    assert_eq!(report.diagnostics[0].target.as_ref().unwrap().id, "t1");
}

#[test]
fn a_new_error_in_an_already_broken_document_is_rejected() {
    let broken = doc1(vec![
        json!({"type": "rect", "id": "b", "at": "ghost.end", "dur": 1, "fill": "#fff"}),
    ]);
    let report = run(
        &broken,
        vec![json!({"op": "set", "id": "b", "path": "opacity", "value": 7})],
    );
    assert!(report.is_err());
}

#[test]
fn nested_set_on_a_styled_field_keeps_the_rest_of_the_style_value() {
    let mut raw = doc1(vec![
        json!({"type": "rect", "id": "r", "dur": 1, "style": "card"}),
    ]);
    raw["styles"] = json!({"card": {"fill": "#fff", "box": {"x": 10, "y": 10, "w": 100, "h": 50}}});
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "r", "path": "box.x", "value": 40})],
    )
    .unwrap();
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/box"),
        Some(&json!({"x": 40, "y": 10, "w": 100, "h": 50}))
    );
}

#[test]
fn nested_set_on_a_bound_style_name_keeps_the_rest_of_the_style_value() {
    let mut raw = doc1(vec![
        json!({"type": "rect", "id": "r", "dur": 1, "style": "$tokens.st"}),
        json!({"type": "rect", "id": "q", "dur": 1, "style": "$variant"}),
    ]);
    raw["tokens"] = json!({"st": "card"});
    raw["inputs"] = json!({"variant": {"type": "text", "default": "card"}});
    raw["styles"] = json!({"card": {"fill": "#fff", "box": {"x": 10, "y": 10, "w": 100, "h": 50}}});
    let out = run(
        &raw,
        vec![
            json!({"op": "set", "id": "r", "path": "box.x", "value": 40}),
            json!({"op": "set", "id": "q", "path": "box.x", "value": 30}),
        ],
    )
    .unwrap();
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/box"),
        Some(&json!({"x": 40, "y": 10, "w": 100, "h": 50}))
    );
    assert_eq!(
        out.document.pointer("/tracks/0/clips/1/box"),
        Some(&json!({"x": 30, "y": 10, "w": 100, "h": 50}))
    );
}

#[test]
fn nested_set_on_an_unresolvable_bound_style_is_refused() {
    let mut raw = doc1(vec![
        json!({"type": "rect", "id": "r", "dur": 1, "fill": "#fff", "style": "$nope"}),
    ]);
    raw["styles"] = json!({"card": {"box": {"x": 10, "y": 10, "w": 100, "h": 50}}});
    let codes = err_codes(run(
        &raw,
        vec![json!({"op": "set", "id": "r", "path": "box.x", "value": 40})],
    ));
    assert!(
        codes.contains(&"edit_invalid_command".to_string()),
        "{codes:?}"
    );
}

#[test]
fn a_nested_set_to_the_styled_value_changes_nothing() {
    let mut raw = doc1(vec![
        json!({"type": "rect", "id": "r", "dur": 1, "style": "card"}),
    ]);
    raw["styles"] = json!({"card": {"fill": "#fff", "box": {"x": 10, "y": 10, "w": 100, "h": 50}}});
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "r", "path": "box.x", "value": 10})],
    )
    .unwrap();
    assert_eq!(out.document, raw);
    assert!(out.changed.is_empty(), "{:?}", out.changed);
}

/// `r1` carries an unknown field (a structural error); `r2` has a semantic
/// error that the structural error hides.
fn structurally_broken() -> Value {
    doc1(vec![
        json!({"type": "rect", "id": "r1", "dur": 1, "fill": "#fff", "colour": "#000"}),
        json!({"type": "rect", "id": "r2", "at": 1, "fill": "#fff"}),
    ])
}

#[test]
fn a_structural_fix_that_reveals_a_hidden_error_is_accepted() {
    let raw = structurally_broken();
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "r1", "path": "colour", "value": null})],
    )
    .expect("fixing the typo must be accepted");
    assert!(out.resolved_codes.contains(&"unknown_field".to_string()));
    // `check` showed only the unknown field before the edit, so the error it
    // hid is reported as revealed, not as introduced.
    assert_eq!(
        out.revealed_codes,
        vec!["missing_duration".to_string()],
        "{:?}",
        out.report
    );
    assert!(out.new_codes.is_empty(), "{:?}", out.new_codes);
    assert!(out.semantic_checked);
    assert!(codes(&out.report).contains(&"missing_duration".to_string()));
}

#[test]
fn a_breaking_edit_behind_a_structural_error_is_rejected() {
    let raw = doc1(vec![
        json!({"type": "rect", "id": "r1", "dur": 1, "fill": "#fff", "colour": "#000"}),
        json!({"type": "rect", "id": "r3", "at": 1, "dur": 1, "fill": "#fff"}),
        json!({"type": "rect", "id": "r2", "at": "r3.end", "dur": 1, "fill": "#fff"}),
    ]);
    let codes = err_codes(run(&raw, vec![json!({"op": "remove_node", "id": "r3"})]));
    assert!(
        codes.contains(&"unresolved_anchor".to_string()),
        "{codes:?}"
    );
}

#[test]
fn an_edit_on_a_document_stuck_at_the_structural_stage_says_so() {
    // A wrongly typed value cannot be set aside, so semantic checks cannot
    // run before or after; the edit is accepted but flagged.
    let raw = doc1(vec![
        json!({"type": "rect", "id": "r1", "dur": 1, "fill": "#fff", "opacity": "x"}),
        json!({"type": "rect", "id": "r2", "at": 1, "dur": 1, "fill": "#fff"}),
    ]);
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "r2", "path": "opacity", "value": 0.5})],
    )
    .unwrap();
    assert!(!out.semantic_checked);
}

#[test]
fn a_fix_that_moves_past_the_structural_stage_reports_revealed_errors() {
    let raw = doc1(vec![
        json!({"type": "rect", "id": "r1", "dur": 1, "fill": "#fff", "opacity": "x"}),
        json!({"type": "rect", "id": "r2", "at": 1, "fill": "#fff"}),
    ]);
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "r1", "path": "opacity", "value": 1})],
    )
    .expect("the fix must be accepted although it reveals an error");
    assert_eq!(out.revealed_codes, vec!["missing_duration".to_string()]);
    assert!(out.new_codes.is_empty(), "{:?}", out.new_codes);
    assert!(out.semantic_checked);
}

#[test]
fn an_error_the_edit_itself_causes_is_new_even_when_the_stage_changes() {
    // Stuck at the structural stage before the edit (a wrongly typed value
    // cannot be set aside), so the semantic checks first run afterwards.
    let stuck = |extra: Vec<Value>| {
        let mut clips = vec![
            json!({"type": "rect", "id": "r1", "dur": 1, "fill": "#fff", "opacity": "x"}),
            json!({"type": "rect", "id": "r3", "at": 1, "dur": 1, "fill": "#fff"}),
            json!({"type": "rect", "id": "r2", "at": "r3.end", "dur": 1, "fill": "#fff"}),
        ];
        clips.extend(extra);
        doc1(clips)
    };
    // Fixing the type while removing the anchor r2 needs is refused.
    let codes = err_codes(run(
        &stuck(vec![]),
        vec![
            json!({"op": "set", "id": "r1", "path": "opacity", "value": 1}),
            json!({"op": "remove_node", "id": "r3"}),
        ],
    ));
    assert!(
        codes.contains(&"unresolved_anchor".to_string()),
        "{codes:?}"
    );
    // Setting an out-of-range value is the edit's own error, not a revealed one.
    let codes = err_codes(run(
        &stuck(vec![]),
        vec![json!({"op": "set", "id": "r1", "path": "opacity", "value": 7})],
    ));
    assert!(codes.contains(&"invalid_value".to_string()), "{codes:?}");
    // A hidden problem elsewhere is still revealed, and the fix accepted.
    let out = run(
        &stuck(vec![
            json!({"type": "rect", "id": "r4", "at": 5, "fill": "#fff"}),
        ]),
        vec![json!({"op": "set", "id": "r1", "path": "opacity", "value": 1})],
    )
    .unwrap();
    assert_eq!(out.revealed_codes, vec!["missing_duration".to_string()]);
}

#[test]
fn set_keyframes_writes_the_callers_json() {
    let raw = base();
    let out = run(
        &raw,
        vec![json!({"op": "set_keyframes", "id": "r1", "prop": "opacity",
                    "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 1}]})],
    )
    .unwrap();
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/animate/0"),
        Some(&json!({"prop": "opacity", "from": 0, "to": 1, "dur": 1}))
    );
}

#[test]
fn set_reaches_into_effects() {
    let mut r = rect("r1", json!(0), 2.0);
    r["effects"] = json!([{"type": "blur", "radius": 8}]);
    let raw = doc(vec![r]);
    let out = run(
        &raw,
        vec![json!({"op": "set", "id": "r1", "path": "effects.0.radius", "value": 4})],
    )
    .unwrap();
    assert_eq!(out.changed, vec!["/tracks/0/clips/0/effects/0/radius"]);
    assert_eq!(
        out.document.pointer("/tracks/0/clips/0/effects/0/radius"),
        Some(&json!(4))
    );
    assert!(out.report.ok(), "{:#?}", out.report.diagnostics);
}

#[test]
fn field_not_applicable_fix_removes_the_field() {
    let loader = MemLoader::default().with_media("a.wav", 5.0);
    let raw = doc(vec![json!({
        "type": "audio", "id": "a", "src": "a.wav", "dur": 1,
        "effects": [{"type": "blur", "radius": 1}]
    })]);
    let (_, report) = fastframes_doc::build_scene(&raw, &BindInputs::default(), &loader);
    let d = report
        .diagnostics
        .iter()
        .find(|d| d.code == "field_not_applicable")
        .expect("field_not_applicable");
    let fix = d.fix.clone().expect("a fix");
    let out = apply_edits(&raw, &fix, &BindInputs::default(), &loader).unwrap();
    assert!(out.document.pointer("/tracks/0/clips/0/effects").is_none());
    assert!(out.report.ok(), "{:#?}", out.report.diagnostics);
}
