//! `fastframes measure`: text size with the document's fonts.

use fastframes_doc::{Align, BreakMode, SKind, SNode, STextProps, Scene};
use fastframes_text::{self as text, FontDb, TextStyle};
use serde_json::json;

use crate::args::{BreakArg, MeasureArgs};
use crate::load;
use crate::output::{px, Failure, Outcome};

pub fn run(args: &MeasureArgs) -> Result<Outcome, Failure> {
    let loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    for (name, value) in [
        ("--size", args.size),
        ("--width", args.width),
        ("--line-height", Some(args.line_height)),
    ] {
        if let Some(v) = value {
            if !(v.is_finite() && v > 0.0) {
                return Err(Failure::Usage(format!(
                    "{name} must be a finite number above zero, got {v}"
                )));
            }
        }
    }
    if !args.letter_spacing.is_finite() {
        return Err(Failure::Usage(
            "--letter-spacing must be a finite number".to_string(),
        ));
    }
    let scene = load::structure(&loaded)?;

    let mut db = FontDb::new();
    for (name, bytes) in load::read_fonts(&scene, &loaded.loader)? {
        db.add(&name, bytes).map_err(|e| {
            Failure::document_error(
                "invalid_font",
                &format!("/assets/fonts/{name}"),
                format!("font \"{name}\" cannot be used: {e}"),
                &["Use a TrueType or OpenType font file."],
            )
        })?;
    }

    let (content, style, width) = match (&args.node, &args.text) {
        (Some(id), _) => {
            let node = find_node(&scene, id)
                .ok_or_else(|| Failure::Usage(format!("the document has no node \"{id}\"")))?;
            let SKind::Text(t) = &node.kind else {
                return Err(Failure::Usage(format!(
                    "node \"{id}\" is not a text node; measure supports `text` nodes"
                )));
            };
            let style = style_of(&db, &t.props)?;
            (t.text.clone(), style, node.common.boxx.w)
        }
        (None, Some(content)) => {
            let font = args.font.as_deref().unwrap_or_default();
            let size = args.size.unwrap_or_default();
            let Some(id) = db.id(font) else {
                let declared: Vec<&str> = scene.fonts.keys().map(String::as_str).collect();
                return Err(Failure::Usage(format!(
                    "the document declares no font \"{font}\" (declared: {})",
                    if declared.is_empty() {
                        "none".to_string()
                    } else {
                        declared.join(", ")
                    }
                )));
            };
            let style = TextStyle {
                fonts: vec![id],
                size,
                line_height: args.line_height,
                letter_spacing: args.letter_spacing,
                align: text::Align::Left,
                break_mode: match args.break_mode {
                    Some(BreakArg::Char) => text::BreakMode::Char,
                    _ => text::BreakMode::Word,
                },
            };
            (content.clone(), style, args.width)
        }
        (None, None) => return Err(Failure::Usage("give --node or --text".to_string())),
    };
    // An explicit --width wins over the node's own box.
    let width = args.width.or(width);

    let laid = text::layout(&db, &content, &style, width).map_err(|e| {
        Failure::document_error(
            "text_not_measurable",
            "",
            format!("the text cannot be laid out: {e}"),
            &["Use characters the declared fonts have."],
        )
    })?;
    let lines: Vec<_> = laid
        .lines
        .iter()
        .map(|l| {
            let range = l.byte_range.start as usize..l.byte_range.end as usize;
            let line = content.get(range).unwrap_or("").trim_end();
            (line.to_string(), px(l.width))
        })
        .collect();
    let mut human = format!("{} x {}\n", px(laid.width), px(laid.height));
    for (i, (line, w)) in lines.iter().enumerate() {
        human.push_str(&format!("line {i}: {w} \"{line}\"\n"));
    }
    Ok(Outcome::ok(
        json!({
            "ok": true,
            "width": px(laid.width),
            "height": px(laid.height),
            "lines": lines.iter().map(|(t, w)| json!({"text": t, "width": w})).collect::<Vec<_>>(),
        }),
        human,
    ))
}

fn style_of(db: &FontDb, props: &STextProps) -> Result<TextStyle, Failure> {
    let mut fonts = Vec::new();
    for name in std::iter::once(&props.font).chain(&props.fallback) {
        let id = db.id(name).ok_or_else(|| {
            Failure::Usage(format!(
                "the node uses font \"{name}\", which is not declared"
            ))
        })?;
        fonts.push(id);
    }
    Ok(TextStyle {
        fonts,
        size: props.size,
        line_height: props.line_height,
        letter_spacing: props.letter_spacing,
        align: match props.align {
            Align::Left => text::Align::Left,
            Align::Center => text::Align::Center,
            Align::Right => text::Align::Right,
        },
        break_mode: match props.break_mode {
            BreakMode::Word => text::BreakMode::Word,
            BreakMode::Char => text::BreakMode::Char,
        },
    })
}

fn find_node<'a>(scene: &'a Scene, id: &str) -> Option<&'a SNode> {
    fn walk<'a>(nodes: &'a [SNode], id: &str) -> Option<&'a SNode> {
        for n in nodes {
            if n.id == id {
                return Some(n);
            }
            if let SKind::Group { children, .. } = &n.kind {
                if let Some(found) = walk(children, id) {
                    return Some(found);
                }
            }
        }
        None
    }
    scene.tracks.iter().find_map(|t| walk(&t.nodes, id))
}
