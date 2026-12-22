use fastframes_doc::syntax::{parse_color, parse_easing, validate_path_data};
use fastframes_doc::{std_components, validate_structure, EaseDir, EaseFamily, Easing, SchemaKind};
use serde_json::{json, Value};

#[test]
fn colors_parse_to_rgba() {
    assert_eq!(parse_color("#fff"), Ok([255, 255, 255, 255]));
    assert_eq!(parse_color("#1a2B3c"), Ok([0x1a, 0x2b, 0x3c, 255]));
    assert_eq!(parse_color("#11223344"), Ok([0x11, 0x22, 0x33, 0x44]));
    assert_eq!(parse_color("#abc"), Ok([0xaa, 0xbb, 0xcc, 255]));
    for bad in [
        "",
        "#",
        "fff",
        "#ff",
        "#ffff",
        "#fffff",
        "#fffffffff",
        "#ggg",
        "red",
        "#ff ",
        "# fff",
        "#ééé",
    ] {
        assert!(parse_color(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn easings_parse() {
    let name = |s: &str| parse_easing(&serde_json::from_value(json!(s)).unwrap());
    assert_eq!(name("linear"), Ok(Easing::Linear));
    assert_eq!(
        name("in-out-back"),
        Ok(Easing::Ease(EaseDir::InOut, EaseFamily::Back))
    );
    assert_eq!(
        name("out-expo"),
        Ok(Easing::Ease(EaseDir::Out, EaseFamily::Expo))
    );
    assert_eq!(
        name("cubic-bezier(0.25, 0.1, 0.25, 1)"),
        Ok(Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0
        })
    );
    assert_eq!(name("steps(4)"), Ok(Easing::Steps(4)));
    assert_eq!(
        name("spring"),
        Ok(Easing::Spring {
            stiffness: 170.0,
            damping: 26.0,
            mass: 1.0
        })
    );
    let spring = serde_json::from_value(json!({"type": "spring", "stiffness": 300})).unwrap();
    assert_eq!(
        parse_easing(&spring),
        Ok(Easing::Spring {
            stiffness: 300.0,
            damping: 26.0,
            mass: 1.0
        })
    );
    for bad in [
        "",
        "ease",
        "in-",
        "in-quadratic",
        "out_cubic",
        "cubic-bezier(1,2,3)",
        "cubic-bezier(a,b,c,d)",
        "cubic-bezier(-1,0,0,1)",
        "steps(0)",
        "steps(-1)",
        "steps(1.5)",
        "steps()",
        "IN-QUAD",
    ] {
        assert!(name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn path_data_accepts_the_svg_grammar_and_nothing_else() {
    for good in [
        "M0 0",
        "M 0 0 L 10 10 L 10 0 Z",
        "M0,0L1,1",
        "m1 1 2 2 3 3",
        "M0 0 H10 V10 h-5 v-5",
        "M0 0 C1 1 2 2 3 3 S4 4 5 5 Q6 6 7 7 T8 8",
        "M0 0 A10 10 0 0 1 20 20",
        "M0 0 a10 10 0 0120 20",
        "M-1.5e-2 +3.E1",
        "M0 0 Z M5 5 L6 6 z",
        "  M0 0\n L1 1\t",
    ] {
        assert_eq!(validate_path_data(good), Ok(()), "{good:?}");
    }
    for bad in [
        "",
        "  ",
        "Z",
        "L1 1",
        "M",
        "M1",
        "M1 2 3",
        "M0 0 L",
        "M0 0 Q1 1 2",
        "M0 0 A1 1 0 0 1 2",
        "M0 0 A1 1 0 2 1 2 2",
        "M0 0 B1 1",
        "M0 0 L1 1 ,",
        "M0 0 L 1,,1",
        "M0 0 Z1",
        "M0 0 L1 1 #",
        "M. 0",
        "M-- 1",
        "M0 0 L1e 1",
    ] {
        assert!(validate_path_data(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn path_data_has_a_segment_cap() {
    use fastframes_doc::syntax::MAX_PATH_SEGMENTS;
    // A moveto and implicit linetos: exactly the cap is fine, one more is not.
    let at_cap = format!("M0 0{}", " 1 1".repeat(MAX_PATH_SEGMENTS - 1));
    assert_eq!(validate_path_data(&at_cap), Ok(()));
    let over = format!("{at_cap} 2 2");
    let err = validate_path_data(&over).unwrap_err();
    assert!(err.contains("10000 segments"), "{err}");
    let closes = format!("M0 0{}", " Z".repeat(MAX_PATH_SEGMENTS));
    assert!(validate_path_data(&closes).is_err());
}

#[test]
fn every_embedded_component_is_a_valid_component_file() {
    for (name, revision) in std_components::list() {
        let text = std_components::embedded(name, *revision).expect("listed");
        let value: Value = serde_json::from_str(text).unwrap();
        let diags = validate_structure(SchemaKind::Component, &value);
        assert!(diags.is_empty(), "{name}@{revision}: {diags:#?}");
        assert_eq!(value["name"], json!(name));
        assert_eq!(value["revision"], json!(revision));
        assert!(name.starts_with("std/"));
    }
    assert!(std_components::embedded("std/nothing", 1).is_none());
}
