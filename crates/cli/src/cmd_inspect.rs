//! `fastframes inspect`: what a document contains.

use std::collections::{BTreeMap, BTreeSet};

use fastframes_doc::{Fps, SAnim, SFill, SKind, SNode, Scene};
use fastframes_render::{frame_time, kind_name, NodeBox};
use serde_json::{json, Value};

use crate::args::InspectArgs;
use crate::cmd_frame::{check_frame, frame_at};
use crate::load;
use crate::output::{px, round3, Failure, Outcome};

pub fn run(args: &InspectArgs) -> Result<Outcome, Failure> {
    let loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    let (mut value, mut human) = if args.layout {
        let renderer = load::prepare(&loaded)?;
        let scene = renderer.scene();
        let (mut value, mut human) = describe(scene);
        if renderer.uses_color_glyphs() {
            add_feature(&mut value, &mut human, "color_glyphs");
        }
        let frame = frame_at(&renderer, args.at.unwrap_or(0.0))?;
        check_frame(&renderer, frame)?;
        let at = round3(frame_time(scene.canvas.fps, frame).seconds());
        let boxes = renderer.layout_at(frame);
        human.push_str(&format!("layout at {at:.3}s (frame {frame}):\n"));
        for b in &boxes {
            human.push_str(&format!(
                "  {} {} [{:.0}, {:.0}, {:.0}, {:.0}]{}\n",
                b.id,
                b.kind,
                b.bounds[0],
                b.bounds[1],
                b.bounds[2],
                b.bounds[3],
                if b.visible { "" } else { " (invisible)" }
            ));
        }
        let object = value.as_object_mut().expect("an object");
        object.insert("layout_at".to_string(), json!(at));
        object.insert("layout_frame".to_string(), json!(frame));
        object.insert(
            "layout".to_string(),
            Value::Array(boxes.iter().map(box_json).collect()),
        );
        (value, human)
    } else {
        let scene = load::structure(&loaded)?;
        let (mut value, mut human) = describe(&scene);
        // Color glyphs show only once text is laid out; when the fonts cannot
        // be read or the text cannot be laid out, the feature is left out.
        let has_text = value["features"]
            .as_array()
            .is_some_and(|f| f.iter().any(|v| v == "text" || v == "captions"));
        if has_text {
            let laid = load::make_renderer(scene, &loaded.loader)
                .ok()
                .and_then(|(r, _)| r);
            if laid.is_some_and(|r| r.uses_color_glyphs()) {
                add_feature(&mut value, &mut human, "color_glyphs");
            }
        }
        (value, human)
    };
    value
        .as_object_mut()
        .expect("an object")
        .insert("ok".to_string(), json!(true));
    human.truncate(human.trim_end().len());
    human.push('\n');
    Ok(Outcome::ok(value, human))
}

/// Adds `name` to the sorted feature list of `value` and the human summary.
fn add_feature(value: &mut Value, human: &mut String, name: &str) {
    let Some(list) = value["features"].as_array_mut() else {
        return;
    };
    list.push(json!(name));
    list.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    list.dedup();
    let names: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    let line = format!("features: {}\n", names.join(", "));
    if let Some(start) = human.find("features: ") {
        let end = human[start..]
            .find('\n')
            .map_or(human.len(), |e| start + e + 1);
        human.replace_range(start..end, &line);
    }
}

fn fps_json(fps: Fps) -> Value {
    if fps.den == 1 {
        json!(fps.num)
    } else {
        json!({"num": fps.num, "den": fps.den})
    }
}

fn box_json(b: &NodeBox) -> Value {
    let mut v = json!({
        "id": b.id,
        "type": b.kind,
        "track": b.track,
        "visible": b.visible,
        "opacity": px(b.opacity),
        "bounds": b.bounds.iter().map(|x| px(*x)).collect::<Vec<_>>(),
    });
    if let Some(t) = &b.text {
        v["text"] = json!({
            "lines": t.lines,
            "size": px(t.size),
            "rendered_size": px(t.rendered_size),
            "content": t.content.iter().map(|x| px(*x)).collect::<Vec<_>>(),
            "overflow": t.overflow,
        });
    }
    v
}

struct Walk {
    nodes: Vec<Value>,
    media: BTreeMap<(String, &'static str), Vec<String>>,
    features: BTreeSet<&'static str>,
    lines: Vec<String>,
}

fn describe(scene: &Scene) -> (Value, String) {
    let mut walk = Walk {
        nodes: Vec::new(),
        media: BTreeMap::new(),
        features: BTreeSet::new(),
        lines: Vec::new(),
    };
    for track in &scene.tracks {
        for node in &track.nodes {
            walk.node(node, &track.id, None, 0);
        }
    }
    let c = &scene.canvas;
    let duration = round3(scene.duration.seconds());
    let media: Vec<Value> = walk
        .media
        .iter()
        .map(|((src, kind), ids)| json!({"src": src, "type": kind, "nodes": ids}))
        .collect();
    let value = json!({
        "duration": duration,
        "frames": scene.frames,
        "canvas": {
            "width": c.width,
            "height": c.height,
            "fps": fps_json(c.fps),
        },
        "inputs": scene.inputs,
        "nodes": walk.nodes,
        "fonts": scene.fonts,
        "media": media,
        "features": walk.features,
    });

    let mut human = format!(
        "{}x{} at {}{} fps, {duration:.2}s, {} frames\n",
        c.width,
        c.height,
        c.fps.num,
        if c.fps.den == 1 {
            String::new()
        } else {
            format!("/{}", c.fps.den)
        },
        scene.frames
    );
    if !scene.fonts.is_empty() {
        human.push_str("fonts:\n");
        for (name, src) in &scene.fonts {
            human.push_str(&format!("  {name}: {src}\n"));
        }
    }
    if !scene.inputs.is_empty() {
        human.push_str("inputs:\n");
        for (name, decl) in &scene.inputs {
            let ty = serde_json::to_value(decl)
                .ok()
                .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            human.push_str(&format!("  {name}: {ty}\n"));
        }
    }
    human.push_str("nodes:\n");
    for l in &walk.lines {
        human.push_str(l);
        human.push('\n');
    }
    if !walk.media.is_empty() {
        human.push_str("media:\n");
        for (src, kind) in walk.media.keys() {
            human.push_str(&format!("  {kind} {src}\n"));
        }
    }
    let features: Vec<&str> = walk.features.iter().copied().collect();
    human.push_str(&format!("features: {}\n", features.join(", ")));
    (value, human)
}

impl Walk {
    fn node(&mut self, n: &SNode, track: &str, parent: Option<&str>, depth: usize) {
        let kind = kind_name(&n.kind);
        let (start, end) = (round3(n.start.seconds()), round3(n.end.seconds()));
        let mut v = json!({
            "id": n.id,
            "type": kind,
            "track": track,
            "start": start,
            "end": end,
        });
        if let Some(p) = parent {
            v["parent"] = json!(p);
        }
        self.nodes.push(v);
        self.lines.push(format!(
            "  {}{} {kind} {start:.2}s..{end:.2}s (track {track})",
            "  ".repeat(depth),
            n.id
        ));

        self.features.insert(kind);
        if !n.common.anims.is_empty() {
            self.features.insert("animation");
        }
        self.anim_features(&n.common.anims);
        if let SKind::Text(t) = &n.kind {
            if let Some(st) = &t.stagger {
                self.anim_features(&st.anims);
            }
        }
        if n.transition.is_some() {
            self.features.insert("transition");
        }
        if n.common.clip.is_some() {
            self.features.insert("clip");
        }
        if !n.common.effects.is_empty() {
            self.features.insert("effects");
        }
        if n.common.blend != fastframes_doc::Blend::Normal {
            self.features.insert("blend");
        }
        if n.common.backdrop.is_some() {
            self.features.insert("backdrop");
        }
        if n.common.motion.is_some() {
            self.features.insert("motion");
        }
        match &n.kind {
            SKind::Rect {
                fill,
                shadow,
                stroke,
                radius: _,
            }
            | SKind::Ellipse {
                fill,
                shadow,
                stroke,
            }
            | SKind::Path {
                fill,
                shadow,
                stroke,
                ..
            } => {
                self.paint(fill.as_ref(), shadow.is_some());
                if let Some(st) = stroke {
                    self.stroke(n, st);
                }
            }
            SKind::Text(t) => {
                if t.props.direction == fastframes_doc::TextDirection::Rtl
                    || t.spans.iter().any(|s| fastframes_text::needs_bidi(&s.text))
                {
                    self.features.insert("bidi");
                }
                if t.spans.len() > 1 {
                    self.features.insert("spans");
                }
                if t.spans
                    .iter()
                    .any(|s| s.underline || s.strike || s.highlight.is_some())
                {
                    self.features.insert("text_decoration");
                }
                if t.stagger.is_some() {
                    self.features.insert("stagger");
                }
                if t.props.shadow.is_some() {
                    self.features.insert("shadow");
                }
            }
            SKind::Captions(c) => {
                if c.props.direction == fastframes_doc::TextDirection::Rtl
                    || c.cues.iter().any(|q| fastframes_text::needs_bidi(&q.text))
                {
                    self.features.insert("bidi");
                }
                if c.props.underline || c.props.strike || c.props.highlight.is_some() {
                    self.features.insert("text_decoration");
                }
                if c.props.shadow.is_some() {
                    self.features.insert("shadow");
                }
            }
            SKind::Image { src, .. } => {
                if fastframes_render::is_svg_src(src) {
                    self.features.insert("svg");
                }
                self.source(src, "image", &n.id)
            }
            SKind::Video(v) => self.source(&v.src, "video", &n.id),
            SKind::Audio(a) => self.source(&a.src, "audio", &n.id),
            SKind::Html(h) => self.source(&h.src, "html", &n.id),
            SKind::Group {
                children,
                component,
            } => {
                if component.is_some() {
                    self.features.insert("component");
                }
                for child in children {
                    self.node(child, track, Some(&n.id), depth + 1);
                }
            }
            SKind::Repeat(r) => {
                for child in &r.children {
                    self.node(child, track, Some(&n.id), depth + 1);
                }
            }
            SKind::Stack(st) => {
                self.paint(st.fill.as_ref(), st.shadow.is_some());
                if let Some(stroke) = &st.stroke {
                    self.stroke(n, stroke);
                }
                for child in &st.children {
                    self.node(child, track, Some(&n.id), depth + 1);
                }
            }
            SKind::External { .. } => {}
        }
        if let Some(mask) = &n.common.mask {
            self.features.insert("mask");
            for m in &mask.nodes {
                self.node(m, track, Some(&n.id), depth + 1);
            }
        }
    }

    /// `anim_repeat` and `wiggle` for animations that repeat or wiggle.
    fn anim_features(&mut self, anims: &[SAnim]) {
        for a in anims {
            if a.repeat.is_some() {
                self.features.insert("anim_repeat");
            }
            if a.wiggle.is_some() {
                self.features.insert("wiggle");
            }
        }
    }

    /// `stroke_dash` and `stroke_trim` for a dashed or trimmed stroke.
    fn stroke(&mut self, n: &SNode, st: &fastframes_doc::SStroke) {
        if !st.dash.is_empty() {
            self.features.insert("stroke_dash");
        }
        let trim_anim = n.common.anims.iter().any(|a| {
            matches!(
                a.prop,
                fastframes_doc::Prop::StrokeTrimStart
                    | fastframes_doc::Prop::StrokeTrimEnd
                    | fastframes_doc::Prop::StrokeTrimOffset
            )
        });
        if st.trim != [0.0, 1.0, 0.0] || trim_anim {
            self.features.insert("stroke_trim");
        }
    }

    fn paint(&mut self, fill: Option<&SFill>, shadow: bool) {
        if matches!(fill, Some(SFill::Linear { .. } | SFill::Radial { .. })) {
            self.features.insert("gradient");
        }
        if shadow {
            self.features.insert("shadow");
        }
    }

    fn source(&mut self, src: &str, kind: &'static str, id: &str) {
        self.media
            .entry((src.to_string(), kind))
            .or_default()
            .push(id.to_string());
    }
}
