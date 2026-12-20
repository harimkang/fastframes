//! Whole-scene semantic checks: unique ids, children inside parents, clips
//! on a track and their transitions.

use std::collections::BTreeMap;

use crate::diag::{Diagnostic, Target};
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
