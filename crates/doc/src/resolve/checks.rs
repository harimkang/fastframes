//! Whole-scene semantic checks: unique ids, children inside parents, clips
//! on a track and their transitions; and which common fields a node type may
//! carry.

use std::collections::BTreeMap;

use serde_json::json;

use crate::diag::{Diagnostic, Target};
use crate::model::Node;
use crate::schema::error;
use crate::time::{Fps, Ticks};

use super::flatten::{Entry, TrackInfo};
use super::times::Times;

pub(crate) fn check_ids(entries: &[Entry], tracks: &[TrackInfo], diags: &mut Vec<Diagnostic>) {
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for t in tracks {
        if t.id.is_empty() {
            let mut d = error(
                "invalid_id",
                format!("{}/id", t.ptr),
                "a track id may not be empty",
                vec!["Give the track a name.".to_string()],
            );
            d.target = Some(Target {
                kind: "track".into(),
                id: String::new(),
            });
            diags.push(d);
        }
        if let Some(first) = seen.insert(t.id.as_str(), t.ptr.as_str()) {
            let mut d = error(
                "duplicate_id",
                format!("{}/id", t.ptr),
                format!(
                    "track id \"{}\" is already used by the track at {first}",
                    t.id
                ),
                vec!["Give every track a unique id.".to_string()],
            );
            d.target = Some(Target {
                kind: "track".into(),
                id: t.id.clone(),
            });
            diags.push(d);
        }
    }
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for e in entries {
        if let Some(first) = seen.insert(e.id.as_str(), e.ptr.as_str()) {
            diags.push(e.error(
                "duplicate_id",
                "/id",
                format!("node id \"{}\" is already used by the node at {first}", e.id),
                "Give every node a unique id; ids are unique across the whole scene, including groups.",
            ));
        }
    }
}

/// Children must lie inside their parent; transitions only sit on track clips;
/// clips on one track overlap only through a matching transition.
pub(crate) fn check_timing(
    entries: &[Entry],
    tracks: &[TrackInfo],
    times: &Times,
    fps: Fps,
    diags: &mut Vec<Diagnostic>,
) {
    for (i, e) in entries.iter().enumerate() {
        let (Some(s), Some(en)) = (times.start[i], times.end[i]) else {
            continue;
        };
        if let Some(p) = e.parent {
            if let (Some(ps), Some(pe)) = (times.start[p], times.end[p]) {
                if s < ps || en > pe {
                    diags.push(e.error(
                        "child_outside_parent",
                        "",
                        format!(
                            "\"{}\" runs {:.3}..{:.3} s but its parent \"{}\" runs {:.3}..{:.3} s; children may not extend past their parent",
                            e.id,
                            s.seconds(),
                            en.seconds(),
                            entries[p].id,
                            ps.seconds(),
                            pe.seconds()
                        ),
                        "Shorten or move the child, or lengthen the parent.",
                    ));
                }
            }
            if e.common().transition.is_some() {
                diags.push(e.error(
                    "transition_not_top_level",
                    "/transition",
                    format!("\"{}\" is inside a group; transitions only apply to clips directly on a track", e.id),
                    "Remove the transition or move the node onto a track.",
                ));
            }
        }
    }

    for track in tracks {
        let mut clips: Vec<usize> = track
            .nodes
            .iter()
            .copied()
            .filter(|&i| times.start[i].is_some() && times.end[i].is_some())
            .collect();
        clips.sort_by_key(|&i| times.start[i]);
        let mut latest: Option<(Ticks, usize)> = None;
        // The end of the latest transition window and the clip it leads into.
        let mut window: Option<(Ticks, usize)> = None;
        let mut overlapped = vec![false; entries.len()];
        for &i in &clips {
            let (Some(s), Some(en)) = (times.start[i], times.end[i]) else {
                continue;
            };
            let e = &entries[i];
            if let Some((prev_end, j)) = latest.filter(|(pe, _)| s < *pe) {
                overlapped[i] = true;
                let overlap = prev_end.min(en) - s;
                if e.common().transition.is_some() {
                    if let Some((window_end, k)) = window.filter(|(we, _)| s < *we) {
                        diags.push(e.error(
                            "overlapping_transitions",
                            "/transition",
                            format!(
                                "the transition into \"{}\" starts at {:.3} s while the transition into \"{}\" runs until {:.3} s on track \"{}\"; a clip's incoming and outgoing transitions may not overlap",
                                e.id,
                                s.seconds(),
                                entries[k].id,
                                window_end.seconds(),
                                track.id
                            ),
                            format!(
                                "Start \"{}\" at {:.3} s or later, lengthen \"{}\", or shorten one of the transitions.",
                                e.id,
                                window_end.seconds(),
                                entries[k].id
                            ),
                        ));
                    }
                    window = Some((s + overlap, i));
                }
                match &e.common().transition {
                    None => diags.push(e.error(
                        "clip_overlap",
                        "",
                        format!(
                            "\"{}\" starts at {:.3} s while \"{}\" runs until {:.3} s on track \"{}\"",
                            e.id,
                            s.seconds(),
                            entries[j].id,
                            prev_end.seconds(),
                            track.id
                        ),
                        "Move one clip, or add a `transition` whose `dur` equals the overlap.",
                    )),
                    Some(t) => {
                        let declared = fps.snap(super::ticks(t.dur));
                        if t.dur.is_finite() && t.dur > 0.0 && declared != overlap {
                            diags.push(e.error(
                                "transition_overlap_mismatch",
                                "/transition",
                                format!(
                                    "\"{}\" overlaps \"{}\" by {:.3} s but its transition lasts {:.3} s",
                                    e.id,
                                    entries[j].id,
                                    overlap.seconds(),
                                    declared.seconds()
                                ),
                                format!(
                                    "Set `transition.dur` to {:.3} or change the overlap.",
                                    overlap.seconds()
                                ),
                            ));
                        }
                    }
                }
            }
            if latest.is_none_or(|(pe, _)| en > pe) {
                latest = Some((en, i));
            }
        }
        for &i in &clips {
            let e = &entries[i];
            if !overlapped[i] && e.common().transition.is_some() {
                diags.push(e.error(
                    "transition_overlap_mismatch",
                    "/transition",
                    format!(
                        "\"{}\" has a transition but overlaps no earlier clip on track \"{}\"",
                        e.id, track.id
                    ),
                    "Start the clip before the previous one ends, by exactly `transition.dur`, or remove the transition.",
                ));
            }
        }
    }
}

/// Whether the node type can carry a `backdrop`: it needs an outline.
pub(crate) fn has_outline(node: &Node) -> bool {
    matches!(
        node,
        Node::Rect(_) | Node::Ellipse(_) | Node::Path(_) | Node::Stack(_)
    )
}

/// Common fields that only mean something on some node types: `effects`,
/// `blend`, `backdrop`, `mask` and `motion` mean nothing on `audio`
/// (`field_not_applicable`),
/// and `backdrop` needs a shape (`backdrop_needs_shape`). Returns whether the
/// node's effect fields may be lowered.
pub(crate) fn check_visual_fields(e: &Entry, diags: &mut Vec<Diagnostic>) -> bool {
    let c = e.common();
    if matches!(e.node, Node::Audio(_)) {
        let present = [
            ("effects", c.effects.is_some()),
            ("blend", c.blend.is_some()),
            ("backdrop", c.backdrop.is_some()),
            ("mask", c.mask.is_some()),
            ("motion", c.motion.is_some()),
        ];
        for (field, _) in present.iter().filter(|(_, p)| *p) {
            let mut d = e.error(
                "field_not_applicable",
                &format!("/{field}"),
                format!(
                    "`{field}` has no effect on audio node \"{}\", which draws nothing",
                    e.id
                ),
                format!("Remove `{field}` from \"{}\".", e.id),
            );
            if !e.from_component {
                d.fix = Some(vec![
                    json!({"op": "set", "id": e.id, "path": field, "value": null}),
                ]);
            }
            diags.push(d);
        }
        return false;
    }
    if c.backdrop.is_some() && !has_outline(&e.node) {
        diags.push(e.error(
            "backdrop_needs_shape",
            "/backdrop",
            format!(
                "`backdrop` on \"{}\" needs an outline to blur under, but it is a {}; only rect, ellipse, path and stack nodes take a backdrop",
                e.id,
                node_type(&e.node)
            ),
            "Put the backdrop on a rect, ellipse, path or stack drawn behind this node, or remove it.",
        ));
    }
    true
}

pub(crate) fn node_type(node: &Node) -> &'static str {
    match node {
        Node::Rect(_) => "rect",
        Node::Ellipse(_) => "ellipse",
        Node::Path(_) => "path",
        Node::Text(_) => "text",
        Node::Captions(_) => "captions",
        Node::Image(_) => "image",
        Node::Video(_) => "video",
        Node::Audio(_) => "audio",
        Node::Html(_) => "html",
        Node::Group(_) => "group",
        Node::Repeat(_) => "repeat",
        Node::Stack(_) => "stack",
        Node::Component(_) => "component",
        Node::External(_) => "external",
    }
}
