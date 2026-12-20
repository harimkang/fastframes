use fastframes_doc::{
    parse_local_at, parse_time_expr, Anchor, Fps, LocalAt, Ticks, TimeExpr, TICKS_PER_SECOND,
};

#[test]
fn seconds_to_ticks_round_trip() {
    assert_eq!(TICKS_PER_SECOND, 705_600_000);
    assert_eq!(Ticks::from_seconds(1.0).0, 705_600_000);
    assert_eq!(Ticks::from_seconds(0.5).seconds(), 0.5);
    // Round half away from zero, in both directions.
    // 2^-10 s is exactly 689_062.5 ticks.
    assert_eq!(Ticks::from_seconds(1.0 / 1024.0), Ticks(689_063));
    assert_eq!(Ticks::from_seconds(-1.0 / 1024.0), Ticks(-689_063));
}

#[test]
fn ticks_arithmetic_and_order() {
    assert_eq!(Ticks(5) + Ticks(7), Ticks(12));
    assert_eq!(Ticks(5) - Ticks(7), Ticks(-2));
    assert!(Ticks(1) < Ticks(2));
}

#[test]
fn frame_ticks_exact_or_none() {
    assert_eq!(
        Fps {
            num: 30000,
            den: 1001
        }
        .frame_ticks(),
        Some(23_543_520)
    );
    assert_eq!(Fps { num: 30, den: 1 }.frame_ticks(), Some(23_520_000));
    assert_eq!(Fps { num: 11, den: 1 }.frame_ticks(), None);
    assert_eq!(Fps { num: 0, den: 1 }.frame_ticks(), None);
    assert_eq!(Fps { num: 30, den: 0 }.frame_ticks(), None);
}

#[test]
fn snap_to_nearest_frame_ties_up() {
    let fps = Fps { num: 30, den: 1 };
    assert_eq!(fps.snap(Ticks::from_seconds(0.049)), Ticks(23_520_000));
    assert_eq!(fps.snap(Ticks::from_seconds(0.0)), Ticks(0));
    // Exactly half a frame rounds up.
    assert_eq!(fps.snap(Ticks(23_520_000 / 2)), Ticks(23_520_000));
    assert_eq!(fps.snap(Ticks(23_520_000 / 2 - 1)), Ticks(0));
    // Non-exact frame rate (11 fps): boundaries are rounded to whole ticks.
    let odd = Fps { num: 11, den: 1 };
    assert_eq!(odd.snap(Ticks(TICKS_PER_SECOND)), Ticks(TICKS_PER_SECOND));
    assert_eq!(odd.snap(Ticks(64_145_455)), Ticks(64_145_455)); // 705_600_000 / 11 = 64_145_454.5..
                                                                // Degenerate rates leave the time untouched instead of dividing by zero.
    assert_eq!(Fps { num: 0, den: 1 }.snap(Ticks(123)), Ticks(123));
}

#[test]
fn frame_of_is_the_containing_frame() {
    let fps = Fps { num: 30, den: 1 };
    assert_eq!(fps.frame_of(Ticks(0)), 0);
    assert_eq!(fps.frame_of(Ticks(23_519_999)), 0);
    assert_eq!(fps.frame_of(Ticks(23_520_000)), 1);
    assert_eq!(fps.frame_of(Ticks(-5)), 0);
    assert_eq!(Fps { num: 0, den: 1 }.frame_of(Ticks(99)), 0);
}

#[test]
fn parses_anchored_expressions() {
    assert_eq!(
        parse_time_expr("v1.end - 0.5").unwrap(),
        TimeExpr::Anchored {
            anchor: Anchor::NodeEnd("v1".into()),
            offset: -0.5
        }
    );
    assert_eq!(
        parse_time_expr("@cta + 0.2").unwrap(),
        TimeExpr::Anchored {
            anchor: Anchor::Marker("cta".into()),
            offset: 0.2
        }
    );
    assert_eq!(
        parse_time_expr("v1.at(75%)").unwrap(),
        TimeExpr::Anchored {
            anchor: Anchor::NodeAt("v1".into(), 75.0),
            offset: 0.0
        }
    );
    assert_eq!(
        parse_time_expr("title-a.start").unwrap(),
        TimeExpr::Anchored {
            anchor: Anchor::NodeStart("title-a".into()),
            offset: 0.0
        }
    );
    assert_eq!(
        parse_time_expr("cap.word(\"출시\", 2).start").unwrap(),
        TimeExpr::Anchored {
            anchor: Anchor::Word {
                node: "cap".into(),
                text: "출시".into(),
                occurrence: Some(2),
                end: false
            },
            offset: 0.0
        }
    );
    assert_eq!(
        parse_time_expr("cap.word(\"a \\\"+\\\" b\").end + 1").unwrap(),
        TimeExpr::Anchored {
            anchor: Anchor::Word {
                node: "cap".into(),
                text: "a \"+\" b".into(),
                occurrence: None,
                end: true
            },
            offset: 1.0
        }
    );
}

#[test]
fn parses_plain_seconds() {
    assert_eq!(parse_time_expr("1.5").unwrap(), TimeExpr::Seconds(1.5));
    assert_eq!(parse_time_expr("  2 ").unwrap(), TimeExpr::Seconds(2.0));
}

#[test]
fn rejects_malformed_expressions() {
    for bad in [
        "",
        "   ",
        "v1.middle",
        "v1.end * 2",
        "v1.end -",
        "v1.end + x",
        "v1.end + -1",
        "v1.at(120%)",
        "v1.at(50)",
        "v1",
        "@",
        "1v.start",
        "cap.word(\"x\")",
        "cap.word(\"x\", 0).start",
        "cap.word(x).start",
        "cap.word(\"x\".start",
        "v1.start v2.start",
        "inf",
        "NaN",
        "-1",
    ] {
        assert!(parse_time_expr(bad).is_err(), "{bad:?} should not parse");
    }
}

#[test]
fn parses_local_at() {
    assert_eq!(parse_local_at("end - 0.3").unwrap(), LocalAt::FromEnd(0.3));
    assert_eq!(
        parse_local_at("start + 1").unwrap(),
        LocalAt::FromStart(1.0)
    );
    assert_eq!(parse_local_at("start").unwrap(), LocalAt::FromStart(0.0));
    assert_eq!(parse_local_at("end").unwrap(), LocalAt::FromEnd(0.0));
    assert_eq!(parse_local_at("0.25").unwrap(), LocalAt::Seconds(0.25));
    for bad in [
        "end + 1",
        "end + 0",
        "start - 1",
        "start - 0",
        "middle",
        "",
        "end - ",
        "start + x",
    ] {
        assert!(parse_local_at(bad).is_err(), "{bad:?} should not parse");
    }
}
