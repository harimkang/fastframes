use fastframes_doc::{Category, Diagnostic, Report, Severity, Skipped, Target};
use serde_json::json;

fn diag(code: &str, severity: Severity) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity,
        category: Category::Structure,
        path: "/tracks/0/clips/1".into(),
        target: Some(Target {
            kind: "node".into(),
            id: "title".into(),
        }),
        message: "something".into(),
        next: vec!["do this".into()],
        fix: None,
        at: None,
    }
}

#[test]
fn empty_report_is_ok() {
    let r = Report::default();
    assert!(r.ok());
    assert_eq!((r.errors(), r.warnings()), (0, 0));
    assert_eq!(
        r.to_json(),
        json!({"ok": true, "errors": 0, "warnings": 0, "diagnostics": [], "skipped": []})
    );
}

#[test]
fn warnings_do_not_fail_but_errors_do() {
    let mut r = Report::default();
    r.diagnostics.push(diag("low_contrast", Severity::Warning));
    assert!(r.ok());
    r.diagnostics.push(diag("missing_glyph", Severity::Error));
    assert!(!r.ok());
    assert_eq!((r.errors(), r.warnings()), (1, 1));
}

#[test]
fn json_shape_matches_the_pinned_format() {
    let mut d = diag("safe_zone_overlap", Severity::Warning);
    d.category = Category::SafeZone;
    d.at = Some(1.5);
    d.fix = Some(vec![
        json!({"op": "set", "id": "title", "path": "box.y", "value": 100}),
    ]);
    let mut r = Report::default();
    r.diagnostics.push(d);
    r.skipped.push(Skipped {
        check: "legibility".into(),
        target: None,
        reason: "no pixels available".into(),
    });
    let j = r.to_json();
    assert_eq!(j["ok"], json!(true));
    assert_eq!(j["warnings"], json!(1));
    let d = &j["diagnostics"][0];
    assert_eq!(d["severity"], json!("warning"));
    assert_eq!(d["category"], json!("safe_zone"));
    assert_eq!(d["target"], json!({"kind": "node", "id": "title"}));
    assert_eq!(d["at"], json!(1.5));
    assert_eq!(d["fix"][0]["op"], json!("set"));
    assert_eq!(d["next"], json!(["do this"]));
    assert_eq!(j["skipped"][0]["check"], json!("legibility"));

    // Optional members are omitted, not null.
    let mut bare = Report::default();
    bare.diagnostics.push(diag("x", Severity::Error));
    let d = &bare.to_json()["diagnostics"][0];
    assert!(d.get("fix").is_none() && d.get("at").is_none());
}

#[test]
fn merge_appends_both_lists_in_order() {
    let mut a = Report::default();
    a.diagnostics.push(diag("a", Severity::Error));
    let mut b = Report::default();
    b.diagnostics.push(diag("b", Severity::Warning));
    b.skipped.push(Skipped {
        check: "c".into(),
        target: None,
        reason: "r".into(),
    });
    a.merge(b);
    let codes: Vec<_> = a.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["a", "b"]);
    assert_eq!(a.skipped.len(), 1);
}
