#![recursion_limit = "512"]

use fastframes_doc::{
    Anim, ComponentFile, Document, Ease, Fill, FpsSpec, JobFile, Node, Prop, Time,
};
use serde_json::{json, Value};

fn minimal() -> Value {
    json!({
        "format": "fastframes",
        "version": 1,
        "canvas": {"width": 1080, "height": 1920, "fps": 30},
        "tracks": [{
            "id": "main",
            "clips": [
                {"id": "bg", "type": "rect", "dur": 3, "fill": "#112233"},
                {"id": "title", "type": "text", "at": "bg.start + 0.5", "end": 3,
                 "text": "Hello", "font": "brand", "size": 64}
            ]
        }]
    })
}

#[test]
fn minimal_document_parses() {
    let doc: Document = serde_json::from_value(minimal()).unwrap();
    assert_eq!(doc.canvas.width, 1080);
    assert_eq!(doc.canvas.fps, FpsSpec::Number(30.0));
    let clips = &doc.tracks[0].clips;
    assert!(matches!(clips[0], Node::Rect(_)));
    match &clips[1] {
        Node::Text(t) => {
            assert_eq!(t.common.at, Some(Time::Expr("bg.start + 0.5".into())));
            assert_eq!(t.common.end, Some(Time::Seconds(3.0)));
            assert_eq!(t.props.size, 64.0);
        }
        other => panic!("expected text, got {other:?}"),
    }
}

#[test]
fn unknown_fields_are_rejected_everywhere() {
    let mut v = minimal();
    v["tracks"][0]["clips"][0]["bogus"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());

    let mut v = minimal();
    v["tracks"][0]["clips"][1]["bogus"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());

    let mut v = minimal();
    v["bogus"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());

    let mut v = minimal();
    v["canvas"]["bogus"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());

    // A field that belongs to another node type is unknown here.
    let mut v = minimal();
    v["tracks"][0]["clips"][0]["text"] = json!("nope");
    assert!(serde_json::from_value::<Document>(v).is_err());

    let mut v = minimal();
    v["tracks"][0]["clips"][0]["type"] = json!("hologram");
    assert!(serde_json::from_value::<Document>(v).is_err());
}

#[test]
fn round_trips_to_an_equal_document() {
    let doc: Document = serde_json::from_value(minimal()).unwrap();
    let text = serde_json::to_string(&doc).unwrap();
    let again: Document = serde_json::from_str(&text).unwrap();
    assert_eq!(doc, again);
    // Absent optional fields stay absent.
    let value = serde_json::to_value(&doc).unwrap();
    assert!(value["tracks"][0]["clips"][0].get("fill").is_some());
    assert!(value["tracks"][0]["clips"][0].get("opacity").is_none());
    assert!(value.get("assets").is_none());
}

/// Integers and floats compare unequal as `Value`s; normalize all numbers to f64.
fn norm(v: Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(a) => Value::Array(a.into_iter().map(norm).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, norm(v))).collect()),
        other => other,
    }
}

fn full() -> Value {
    json!({
        "format": "fastframes",
        "version": 1,
        "canvas": {"width": 1080, "height": 1920, "fps": {"num": 30000, "den": 1001}, "background": "#000"},
        "assets": {"fonts": {"brand": {"src": "fonts/brand.ttf"}}},
        "inputs": {
            "headline": {"type": "text", "default": "Hi", "label": "Headline", "brand": true},
            "tone": {"type": "enum", "options": ["warm", "cold"], "default": "warm"},
            "size": {"type": "number", "min": 10, "max": 200, "default": 64}
        },
        "tokens": {"accent": "#ff0066"},
        "styles": {"h1": {"font": "brand", "size": 80}},
        "markers": {"cta": 4.5, "end": "@cta + 1"},
        "components": {"lower": {"ref": "std/lower-third@1"}},
        "tracks": [
            {"id": "t1", "clips": [
                {"id": "g", "type": "group", "dur": 5, "children": [
                    {"id": "r", "type": "rect", "dur": 5,
                     "box": {"x": 10, "y": 20, "w": 300, "h": 100},
                     "transform": {"translate": {"x": 1, "y": 2}, "scale": {"x": 1, "y": 2},
                                   "rotate": 15, "origin": {"x": 0, "y": 0}},
                     "opacity": 0.5,
                     "clip": {"type": "rect", "x": 0, "y": 0, "w": 100, "h": 100, "radius": 8},
                     "style": "h1",
                     "radius": 12,
                     "stroke": {"color": "#fff", "width": 2},
                     "shadow": {"dx": 0, "dy": 4, "blur": 8, "color": "#00000080"},
                     "fill": {"type": "linear", "from": [0, 0], "to": [1, 1],
                              "stops": [{"offset": 0, "color": "#f00"}, {"offset": 1, "color": "#00f"}]},
                     "animate": [
                        {"prop": "opacity", "from": 0, "to": 1, "at": "start + 0.1", "dur": 0.5, "ease": "out-cubic"},
                        {"prop": "transform.scale", "to": 1.2, "dur": 1, "ease": {"type": "spring", "stiffness": 200}},
                        {"prop": "box.x", "keyframes": [
                            {"t": 0, "value": 0}, {"t": 1, "value": 100, "ease": "cubic-bezier(0.1,0.2,0.3,0.4)"}]}
                     ],
                     "transition": {"type": "slide", "dur": 0.4, "direction": "left"}}
                ]},
                {"id": "e", "type": "ellipse", "dur": 1, "fill": {"type": "radial", "center": [0.5, 0.5], "radius": 0.5,
                     "stops": [{"offset": 0, "color": "#fff"}, {"offset": 1, "color": "#000"}]}},
                {"id": "p", "type": "path", "dur": 1, "d": "M0 0 L10 10 Z", "fill": "#abc"},
                {"id": "txt", "type": "text", "dur": 2, "text": "$headline", "font": "brand", "fallback": ["cjk"],
                 "size": 48, "fill": "#fff", "align": "center", "valign": "middle", "line_height": 1.3,
                 "letter_spacing": 1, "break": "char", "overflow": "shrink", "min_size": 20,
                 "stroke": {"color": "#000", "width": 3},
                 "background": {"fill": "#00000080", "padding": 8, "radius": 4, "mode": "line"},
                 "stagger": {"unit": "word", "each": 0.05,
                             "animate": [{"prop": "opacity", "from": 0, "to": 1, "dur": 0.2}]}},
                {"id": "cap", "type": "captions", "dur": 4, "font": "brand", "size": 40,
                 "cues": [{"text": "hello world", "start": 0, "end": 1,
                           "words": [{"text": "hello", "start": 0, "end": 0.5}, {"text": "world", "start": 0.5, "end": 1}]}],
                 "active": {"fill": "#ff0", "scale": 1.1}},
                {"id": "cap2", "type": "captions", "dur": 4, "font": "brand", "size": 40, "cues": {"src": "cues.json"}},
                {"id": "img", "type": "image", "dur": 1, "src": "a.png", "fit": "contain", "radius": 6},
                {"id": "vid", "type": "video", "at": 1, "src": "a.mp4", "fit": "cover",
                 "trim": {"in": 1, "out": 3}, "speed": 1.5, "volume": 0.8, "muted": false},
                {"id": "aud", "type": "audio", "src": "a.wav", "trim": {"in": 0}, "speed": 1, "volume": 1,
                 "fade_in": 0.2, "fade_out": 0.3},
                {"id": "c", "type": "component", "dur": 3, "use": "lower", "vars": {"name": "x"}},
                {"id": "x", "type": "external", "dur": 3, "provider": "chart", "params": {"k": 1}},
                {"id": "rich", "type": "text", "dur": 2, "font": ["brand", "cjk"], "size": 48,
                 "underline": true, "strike": false, "highlight": "#ff0", "text_transform": "uppercase",
                 "direction": "ltr", "ligatures": false,
                 "spans": [{"text": "a->b ", "fill": "#f00", "font": "brand", "size": "1.5x",
                            "underline": false, "strike": true, "highlight": "#00f",
                            "letter_spacing": 2, "ligatures": true},
                           {"text": "rest", "font": ["cjk", "brand"], "size": 30}]}
            ]},
            {"id": "t2", "clips": []}
        ]
    })
}

#[test]
fn every_node_and_field_in_the_pinned_format_parses_and_round_trips() {
    let doc: Document = serde_json::from_value(full()).unwrap();
    assert_eq!(
        doc.canvas.fps,
        FpsSpec::Rational {
            num: 30000,
            den: 1001
        }
    );
    assert_eq!(doc.markers.as_ref().unwrap()["cta"], Time::Seconds(4.5));
    assert_eq!(doc.tracks[1].clips.len(), 0);

    let Node::Group(g) = &doc.tracks[0].clips[0] else {
        panic!("group")
    };
    let Node::Rect(r) = &g.children[0] else {
        panic!("rect")
    };
    assert!(matches!(r.fill, Some(Fill::Gradient(_))));
    let anims = r.common.animate.as_ref().unwrap();
    assert_eq!(anims.len(), 3);
    match &anims[1] {
        Anim::Tween(t) => {
            assert_eq!(t.prop, Prop::TransformScale);
            assert!(matches!(t.ease, Some(Ease::Spring(_))));
        }
        other => panic!("tween expected, got {other:?}"),
    }
    assert!(
        matches!(&anims[2], Anim::Keyframes(k) if k.prop == Prop::BoxX && k.keyframes.len() == 2)
    );

    let value = serde_json::to_value(&doc).unwrap();
    assert_eq!(
        norm(value.clone()),
        norm(full()),
        "serialization reproduces the input"
    );
    let again: Document = serde_json::from_value(value).unwrap();
    assert_eq!(doc, again);
}

#[test]
fn fill_is_a_color_or_a_gradient() {
    let c: Fill = serde_json::from_value(json!("#fff")).unwrap();
    assert!(matches!(c, Fill::Color(_)));
    assert!(serde_json::from_value::<Fill>(json!({"type": "conic"})).is_err());
    assert!(serde_json::from_value::<Fill>(json!({"type": "linear", "from": [0, 0]})).is_err());
}

#[test]
fn animation_props_are_a_closed_list() {
    let bad = json!({"prop": "volume", "to": 1, "dur": 1});
    assert!(serde_json::from_value::<Anim>(bad).is_err());
    let mixed = json!({"prop": "opacity", "to": 1, "dur": 1, "keyframes": []});
    assert!(serde_json::from_value::<Anim>(mixed).is_err());
    let missing_to = json!({"prop": "opacity", "dur": 1});
    assert!(serde_json::from_value::<Anim>(missing_to).is_err());
}

#[test]
fn required_fields_are_enforced() {
    // Node without an id.
    let mut v = minimal();
    v["tracks"][0]["clips"][0]
        .as_object_mut()
        .unwrap()
        .remove("id");
    assert!(serde_json::from_value::<Document>(v).is_err());
    // Text without a font.
    let mut v = minimal();
    v["tracks"][0]["clips"][1]
        .as_object_mut()
        .unwrap()
        .remove("font");
    assert!(serde_json::from_value::<Document>(v).is_err());
}

#[test]
fn component_file_parses() {
    let v = json!({
        "format": "fastframes-component", "version": 1, "name": "lower-third", "revision": 2,
        "params": {"title": {"type": "text", "default": "Name"}},
        "size": {"w": 800, "h": 200},
        "nodes": [{"id": "bar", "type": "rect", "dur": 3, "fill": "#000"}]
    });
    let c: ComponentFile = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(c.revision, 2);
    assert_eq!(c.size.w, 800.0);
    assert_eq!(norm(serde_json::to_value(&c).unwrap()), norm(v.clone()));

    let mut bad = v;
    bad["extra"] = json!(true);
    assert!(serde_json::from_value::<ComponentFile>(bad).is_err());
}

#[test]
fn job_file_parses() {
    let v = json!({
        "format": "fastframes-job", "version": 1,
        "document": {"src": "a.ff.json", "sha256": "ab12"},
        "inputs": {"headline": "Yo"},
        "tokens": {"accent": "#fff"},
        "overrides": [{"id": "title", "set": {"size": 70, "box.x": 5}}]
    });
    let j: JobFile = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(j.overrides.as_ref().unwrap()[0].set.len(), 2);
    assert_eq!(norm(serde_json::to_value(&j).unwrap()), norm(v.clone()));

    let mut bad = v;
    bad["overrides"][0]["bogus"] = json!(1);
    assert!(serde_json::from_value::<JobFile>(bad).is_err());
}

#[test]
fn json_schema_can_be_generated_for_all_roots() {
    for schema in [
        serde_json::to_value(schemars::schema_for!(Document)).unwrap(),
        serde_json::to_value(schemars::schema_for!(ComponentFile)).unwrap(),
        serde_json::to_value(schemars::schema_for!(JobFile)).unwrap(),
    ] {
        assert!(schema.is_object());
    }
    let doc = serde_json::to_value(schemars::schema_for!(Document)).unwrap();
    assert!(doc["properties"]["canvas"].is_object());
    assert_eq!(doc["additionalProperties"], json!(false));
}

#[test]
fn unknown_fields_are_rejected_in_nested_objects() {
    let rejects = |path: &[&str], extra: (&str, Value)| {
        let mut v = full();
        let mut node = &mut v["tracks"][0]["clips"][0]["children"][0];
        for p in path {
            node = match p.parse::<usize>() {
                Ok(i) => &mut node[i],
                Err(_) => &mut node[*p],
            };
        }
        node[extra.0] = extra.1;
        assert!(
            serde_json::from_value::<Document>(v).is_err(),
            "unknown key under {path:?} was accepted"
        );
    };
    rejects(&["box"], ("bogus", json!(1)));
    rejects(&["transform"], ("bogus", json!(1)));
    rejects(&["transform", "translate"], ("z", json!(1)));
    rejects(&["clip"], ("bogus", json!(1)));
    rejects(&["stroke"], ("bogus", json!(1)));
    rejects(&["shadow"], ("bogus", json!(1)));
    rejects(&["transition"], ("bogus", json!(1)));
    rejects(&["animate", "0"], ("bogus", json!(1)));
}

#[test]
fn unknown_fields_are_rejected_on_captions_and_rational_fps() {
    // clips[4] is the inline captions node in `full()`.
    let mut v = full();
    assert_eq!(v["tracks"][0]["clips"][4]["type"], json!("captions"));
    v["tracks"][0]["clips"][4]["bogus"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());

    let mut v = full();
    v["tracks"][0]["clips"][4]["active"]["bogus"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());

    let mut v = full();
    v["tracks"][0]["clips"][4]["cues"][0]["bogus"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());

    let mut v = full();
    v["canvas"]["fps"]["x"] = json!(1);
    assert!(serde_json::from_value::<Document>(v).is_err());
}

// --- effects, blend and backdrop ------------------------------------------------

fn effects_rect() -> Value {
    json!({
        "id": "r", "type": "rect", "dur": 1, "fill": "#ffffff",
        "effects": [
            {"type": "blur", "radius": 8},
            {"type": "drop_shadow", "dx": 0, "dy": 8, "blur": 24, "color": "#00000080"}
        ],
        "blend": "color-dodge",
        "backdrop": {"blur": 20}
    })
}

#[test]
fn effects_blend_and_backdrop_round_trip() {
    use fastframes_doc::{Backdrop, Blend, Effect};
    let mut v = minimal();
    v["tracks"][0]["clips"][0] = effects_rect();
    let doc: Document = serde_json::from_value(v.clone()).unwrap();
    let Node::Rect(r) = &doc.tracks[0].clips[0] else {
        panic!("rect")
    };
    assert_eq!(
        r.common.effects.as_deref(),
        Some(
            &[
                Effect::Blur { radius: 8.0 },
                Effect::DropShadow {
                    dx: 0.0,
                    dy: 8.0,
                    blur: 24.0,
                    color: "#00000080".into()
                }
            ][..]
        )
    );
    assert_eq!(r.common.blend, Some(Blend::ColorDodge));
    assert_eq!(
        r.common.backdrop,
        Some(Backdrop {
            blur: 20.0,
            brightness: None,
            saturate: None
        })
    );
    let back = serde_json::to_value(&doc).unwrap();
    assert_eq!(back["tracks"][0]["clips"][0]["blend"], json!("color-dodge"));
    assert_eq!(
        back["tracks"][0]["clips"][0]["effects"][1]["type"],
        json!("drop_shadow")
    );
    let again: Document = serde_json::from_value(back).unwrap();
    assert_eq!(again, doc);
}

#[test]
fn unknown_effect_fields_are_rejected() {
    let mut v = minimal();
    let mut r = effects_rect();
    r["effects"][0]["amount"] = json!(1);
    v["tracks"][0]["clips"][0] = r;
    assert!(serde_json::from_value::<Document>(v).is_err());
}

#[test]
fn prop_names_parse_and_round_trip() {
    use fastframes_doc::EffectField;
    assert_eq!(
        Prop::parse("effects.3.deg"),
        Some(Prop::Effect(3, EffectField::Deg))
    );
    assert_eq!(Prop::parse("backdrop.blur"), Some(Prop::BackdropBlur));
    for bad in [
        "effects.8.radius",
        "effects.03.radius",
        "effects.-1.radius",
        "effects.0.glow",
        "effects.0",
        "effects..radius",
        "bogus",
    ] {
        assert_eq!(Prop::parse(bad), None, "{bad}");
    }
    let names = Prop::all_names();
    // 26 named before stroke and motion, 7 for them, 5 repeat offsets, the
    // stack gap, 56 effect fields.
    assert_eq!(names.len(), 95);
    assert_eq!(
        names.iter().filter(|n| n.starts_with("effects.")).count(),
        56
    );
    assert_eq!(
        names.iter().filter(|n| n.starts_with("backdrop.")).count(),
        3
    );
    for n in &names {
        let p = Prop::parse(n).unwrap_or_else(|| panic!("{n} parses"));
        assert_eq!(&p.name(), n);
        // serde uses the same string form
        assert_eq!(serde_json::to_value(p).unwrap(), json!(n));
        assert_eq!(serde_json::from_value::<Prop>(json!(n)).unwrap(), p);
    }
    assert!(serde_json::from_value::<Prop>(json!("effects.8.radius")).is_err());
}

// --- html layers -------------------------------------------------------------------

#[test]
fn html_node_round_trips() {
    use fastframes_doc::{Fit, HtmlNode, HtmlSeek, Viewport};
    let mut v = minimal();
    v["tracks"][0]["clips"][0] = json!({
        "id": "page", "type": "html", "dur": 2, "src": "pages/intro.html",
        "vars": {"title": "Hi", "n": 3}, "viewport": {"w": 540, "h": 960},
        "transparent": false, "seek": "timelines", "fit": "contain"
    });
    let doc: Document = serde_json::from_value(v.clone()).unwrap();
    let Node::Html(h) = &doc.tracks[0].clips[0] else {
        panic!("html")
    };
    assert_eq!(
        h,
        &HtmlNode {
            common: h.common.clone(),
            src: "pages/intro.html".into(),
            vars: Some(json!({"title": "Hi", "n": 3})),
            viewport: Some(Viewport { w: 540, h: 960 }),
            transparent: Some(false),
            seek: Some(HtmlSeek::Timelines),
            fit: Some(Fit::Contain),
        }
    );
    let back = serde_json::to_value(&doc).unwrap();
    assert_eq!(back["tracks"][0]["clips"][0]["seek"], json!("timelines"));
    let again: Document = serde_json::from_value(back).unwrap();
    assert_eq!(again, doc);
    // Unknown fields are refused, like on every node.
    v["tracks"][0]["clips"][0]["zoom"] = json!(2);
    assert!(serde_json::from_value::<Document>(v).is_err());
}
