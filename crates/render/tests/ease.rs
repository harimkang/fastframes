mod common;

use fastframes_doc::{AnimValue, EaseDir, EaseFamily, Easing, Prop, SKind, Ticks};
use fastframes_render::{ease, value_at, wiggle_noise};

fn all_named() -> Vec<Easing> {
    let mut out = vec![
        Easing::Linear,
        Easing::Steps(1),
        Easing::Steps(4),
        Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        },
        Easing::Spring {
            stiffness: 170.0,
            damping: 26.0,
            mass: 1.0,
        },
        Easing::Spring {
            stiffness: 170.0,
            damping: 12.0,
            mass: 1.0,
        },
        Easing::Spring {
            stiffness: 100.0,
            damping: 20.0,
            mass: 1.0,
        },
        Easing::Spring {
            stiffness: 50.0,
            damping: 80.0,
            mass: 2.0,
        },
    ];
    for dir in [EaseDir::In, EaseDir::Out, EaseDir::InOut] {
        for fam in [
            EaseFamily::Quad,
            EaseFamily::Cubic,
            EaseFamily::Quart,
            EaseFamily::Quint,
            EaseFamily::Sine,
            EaseFamily::Expo,
            EaseFamily::Circ,
            EaseFamily::Back,
        ] {
            out.push(Easing::Ease(dir, fam));
        }
    }
    out
}

#[test]
fn every_ease_starts_at_zero_and_ends_at_one() {
    for e in all_named() {
        assert_eq!(ease(&e, 0.0), 0.0, "{e:?} at 0");
        assert_eq!(ease(&e, 1.0), 1.0, "{e:?} at 1");
        for i in 0..=100 {
            let v = ease(&e, i as f32 / 100.0);
            assert!(v.is_finite(), "{e:?} at {i}% is {v}");
        }
    }
}

#[test]
fn out_cubic_midpoint() {
    assert_eq!(
        ease(&Easing::Ease(EaseDir::Out, EaseFamily::Cubic), 0.5),
        0.875
    );
}

#[test]
fn cubic_bezier_midpoint() {
    let e = Easing::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    };
    let v = ease(&e, 0.5);
    assert!((v - 0.8024).abs() <= 0.001, "got {v}");
}

#[test]
fn steps_jump_at_the_end_of_each_step() {
    assert_eq!(ease(&Easing::Steps(4), 0.49), 0.25);
    assert_eq!(ease(&Easing::Steps(4), 0.5), 0.5);
    assert_eq!(ease(&Easing::Steps(4), 0.24), 0.0);
}

#[test]
fn underdamped_spring_overshoots_and_settles_on_one() {
    let e = Easing::Spring {
        stiffness: 170.0,
        damping: 12.0,
        mass: 1.0,
    };
    assert_eq!(ease(&e, 1.0), 1.0);
    let peak = (1..100)
        .map(|i| ease(&e, i as f32 / 100.0))
        .fold(f32::MIN, f32::max);
    assert!(peak > 1.0, "peak {peak} should overshoot");
    // Settled: close to 1 near the end.
    assert!((ease(&e, 0.99) - 1.0).abs() < 0.002);
}

#[test]
fn default_spring_does_not_overshoot_noticeably_and_is_monotone_enough() {
    let e = Easing::Spring {
        stiffness: 170.0,
        damping: 26.0,
        mass: 1.0,
    };
    for i in 1..100 {
        let v = ease(&e, i as f32 / 100.0);
        assert!((0.0..=1.01).contains(&v), "{v} at {i}%");
    }
}

#[test]
fn out_of_range_and_nan_inputs_are_clamped() {
    let e = Easing::Ease(EaseDir::In, EaseFamily::Quad);
    assert_eq!(ease(&e, -1.0), 0.0);
    assert_eq!(ease(&e, 2.0), 1.0);
    assert_eq!(ease(&e, f32::NAN), 0.0);
}

const ENTER_EXIT: &str = r##"{"type": "rect", "id": "r", "at": 0, "dur": 3, "fill": "#fff",
    "animate": [
        {"prop": "opacity", "from": 0, "to": 1, "dur": 0.4},
        {"prop": "opacity", "from": 1, "to": 0, "at": "end - 0.3", "dur": 0.3}
    ]}"##;

fn opacity_at(seconds: f64) -> f32 {
    let scene = common::scene(&common::doc(ENTER_EXIT));
    let node = &scene.tracks[0].nodes[0];
    assert!(matches!(node.kind, SKind::Rect { .. }));
    match value_at(
        &node.common.anims,
        Prop::Opacity,
        Ticks::from_seconds(seconds),
        AnimValue::Number(node.common.opacity),
    ) {
        AnimValue::Number(v) => v,
        other => panic!("opacity is {other:?}"),
    }
}

#[test]
fn value_at_picks_the_last_started_animation() {
    assert_eq!(opacity_at(0.0), 0.0);
    assert_eq!(opacity_at(1.0), 1.0);
    assert!(
        (opacity_at(2.85) - 0.5).abs() < 1e-6,
        "{}",
        opacity_at(2.85)
    );
    assert_eq!(opacity_at(3.0), 0.0);
}

#[test]
fn value_at_without_animations_is_the_static_value() {
    assert_eq!(
        value_at(&[], Prop::Opacity, Ticks(0), AnimValue::Number(0.25)),
        AnimValue::Number(0.25)
    );
}

#[test]
fn colors_interpolate_per_channel_with_rounding() {
    let rect = r##"{"type": "rect", "id": "r", "at": 0, "dur": 1, "fill": "#000000",
        "animate": [{"prop": "fill", "from": "#00000000", "to": "#ff8001ff", "dur": 1}]}"##;
    let scene = common::scene(&common::doc(rect));
    let node = &scene.tracks[0].nodes[0];
    let v = value_at(
        &node.common.anims,
        Prop::Fill,
        Ticks::from_seconds(0.5),
        AnimValue::Color([0, 0, 0, 255]),
    );
    // 127.5 -> 128, 64 -> 64, 0.5 -> 1 (half away from zero)
    assert_eq!(v, AnimValue::Color([128, 64, 1, 128]));
}

#[test]
fn in_out_back_uses_the_standard_overshoot() {
    // c2 = 1.70158 * 1.525: f(x) = (2x)^2 ((c2 + 1) 2x - c2) / 2 below 0.5.
    let e = Easing::Ease(EaseDir::InOut, EaseFamily::Back);
    let c2 = 1.70158f64 * 1.525;
    let want = |x: f64| {
        if x < 0.5 {
            (2.0 * x).powi(2) * ((c2 + 1.0) * 2.0 * x - c2) / 2.0
        } else {
            ((2.0 * x - 2.0).powi(2) * ((c2 + 1.0) * (2.0 * x - 2.0) + c2) + 2.0) / 2.0
        }
    };
    for x in [0.1, 0.25, 0.4, 0.5, 0.6, 0.75, 0.9] {
        let got = ease(&e, x as f32) as f64;
        assert!((got - want(x)).abs() < 1e-5, "{x}: {got} vs {}", want(x));
    }
    assert!(ease(&e, 0.25) < -0.09);
}

// --- wiggle --------------------------------------------------------------------

#[test]
fn wiggle_noise_is_zero_at_whole_numbers() {
    for seed in [0, 1, 7, 0xdead_beef, u32::MAX] {
        for k in -20..=20 {
            assert_eq!(wiggle_noise(seed, f64::from(k)), 0.0, "seed {seed}, x {k}");
        }
        for i in 0..1000 {
            let n = wiggle_noise(seed, f64::from(i) * 0.037 - 5.0);
            assert!((-1.0..=1.0).contains(&n), "{n}");
        }
    }
    assert_eq!(wiggle_noise(3, f64::NAN), 0.0);
    assert_eq!(wiggle_noise(3, f64::INFINITY), 0.0);
}

#[test]
fn wiggle_ease_wobbles_around_the_middle() {
    let e = Easing::Wiggle {
        cycles: 4.0,
        seed: 1,
    };
    assert_eq!(ease(&e, 0.0), 0.5);
    assert_eq!(ease(&e, 0.25), 0.5);
    assert_eq!(ease(&e, 1.0), 0.5);
    assert_eq!(ease(&e, f32::NAN), 0.5);
    let mut moved = false;
    for i in 0..=1000 {
        let v = ease(&e, i as f32 / 1000.0);
        assert!((0.0..=1.0).contains(&v), "{v}");
        moved |= (v - 0.5).abs() > 0.05;
    }
    assert!(moved, "the wiggle moves");
    let other = Easing::Wiggle {
        cycles: 4.0,
        seed: 2,
    };
    assert_ne!(ease(&e, 0.125), ease(&other, 0.125));
    // The same input always gives the same output.
    let first: Vec<u32> = (0..100)
        .map(|i| ease(&e, i as f32 / 99.0).to_bits())
        .collect();
    let again: Vec<u32> = (0..100)
        .map(|i| ease(&e, i as f32 / 99.0).to_bits())
        .collect();
    assert_eq!(first, again);
}

#[test]
fn wiggle_noise_matches_its_definition() {
    // SplitMix32 of `seed ^ i * 0x9E3779B9`, mapped to -1..1, as lattice
    // gradients of quintic-faded gradient noise.
    fn splitmix32(x: u32) -> u32 {
        let mut z = x.wrapping_add(0x9E37_79B9);
        z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
        z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
        z ^ (z >> 16)
    }
    let g = |seed: u32, i: u32| {
        (splitmix32(seed ^ i.wrapping_mul(0x9E37_79B9)) as f64 / 4_294_967_296.0) * 2.0 - 1.0
    };
    for (seed, x) in [(1u32, 0.3f64), (1, 2.75), (42, 7.5), (9, 0.01)] {
        let i = x.floor();
        let u = x - i;
        let fade = 6.0 * u.powi(5) - 15.0 * u.powi(4) + 10.0 * u.powi(3);
        let (g0, g1) = (g(seed, i as u32), g(seed, i as u32 + 1));
        let (a, b) = (g0 * u, g1 * (u - 1.0));
        let want = (2.0 * (a + (b - a) * fade)).clamp(-1.0, 1.0);
        let got = f64::from(wiggle_noise(seed, x));
        assert!(
            (got - want).abs() < 1e-5,
            "seed {seed} x {x}: {got} vs {want}"
        );
    }
}

#[test]
fn wiggle_phase_keeps_its_precision_over_many_cycles() {
    // 60 wiggles a second over 10 000 s: in f32 the phase would be off by
    // up to a tenth of a cycle.
    let (cycles, seed) = (600_000.0f32, 9);
    let e = Easing::Wiggle { cycles, seed };
    for t in [0.123_456_79f32, 0.5, 0.999_999, 1.0 / 3.0] {
        let want = 0.5 + 0.5 * wiggle_noise(seed, f64::from(t) * f64::from(cycles));
        assert_eq!(ease(&e, t), want, "t {t}");
    }
}

#[test]
fn wiggle_cycles_follow_the_segment_length() {
    let scene = common::scene(&common::doc(
        r##"{"type": "rect", "id": "r", "dur": 3, "fill": "#ffffff", "animate": [
            {"prop": "box.x", "from": 0, "to": 100, "dur": 2, "ease": {"type": "wiggle", "freq": 4, "seed": 9}},
            {"prop": "box.y", "keyframes": [{"t": 0, "value": 0},
                {"t": 0.5, "value": 10, "ease": {"type": "wiggle", "freq": 6, "seed": 1}}]}]}"##,
    ));
    let anims = &scene.tracks[0].nodes[0].common.anims;
    assert_eq!(
        anims[0].keys[1].ease,
        Easing::Wiggle {
            cycles: 8.0,
            seed: 9
        }
    );
    assert_eq!(
        anims[1].keys[1].ease,
        Easing::Wiggle {
            cycles: 3.0,
            seed: 1
        }
    );
    // Starting at the middle of from and to, and back there after 1/8 s.
    let x = |s: f64| match value_at(
        anims,
        Prop::BoxX,
        Ticks::from_seconds(s),
        AnimValue::Number(0.0),
    ) {
        AnimValue::Number(n) => n,
        AnimValue::Color(_) => unreachable!(),
    };
    assert_eq!(x(0.0), 50.0);
    assert_eq!(x(0.25), 50.0);
}

#[test]
fn wiggle_frequency_must_be_in_range() {
    for freq in ["0", "61", "-1"] {
        let raw: serde_json::Value = serde_json::from_str(&common::doc(&format!(
            r##"{{"type": "rect", "id": "r", "dur": 1, "fill": "#ffffff", "animate": [
                {{"prop": "box.x", "from": 0, "to": 1, "dur": 1,
                  "ease": {{"type": "wiggle", "freq": {freq}, "seed": 3}}}}]}}"##
        )))
        .unwrap();
        let (scene, report) = fastframes_doc::build_scene(
            &raw,
            &fastframes_doc::BindInputs::default(),
            &common::MemLoader::default(),
        );
        assert!(scene.is_none());
        let d = report
            .diagnostics
            .iter()
            .find(|d| d.code == "invalid_value")
            .unwrap_or_else(|| panic!("{freq}: {:#?}", report.diagnostics));
        assert_eq!(d.path, "/tracks/0/clips/0/animate/0/ease/freq");
        assert!(!d.next.is_empty());
    }
    // A seed must be a 32-bit unsigned integer.
    let raw: serde_json::Value = serde_json::from_str(&common::doc(
        r##"{"type": "rect", "id": "r", "dur": 1, "fill": "#ffffff", "animate": [
            {"prop": "box.x", "from": 0, "to": 1, "dur": 1,
             "ease": {"type": "wiggle", "freq": 2, "seed": 4294967296}}]}"##,
    ))
    .unwrap();
    let (scene, _) = fastframes_doc::build_scene(
        &raw,
        &fastframes_doc::BindInputs::default(),
        &common::MemLoader::default(),
    );
    assert!(scene.is_none());
}
