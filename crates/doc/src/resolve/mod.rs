//! Building the resolved [`Scene`] from a raw document.
//!
//! `build_scene` runs: bind (overrides, tokens, inputs, styles) -> structural
//! validation -> deserialization -> component expansion and cue loading
//! ([`flatten`]) -> time resolution ([`times`]) -> property lowering
//! ([`lower`], [`anim`]) -> whole-scene checks ([`checks`]).

mod anim;
mod checks;
mod flatten;
mod lower;
pub use flatten::MAX_GROUP_DEPTH;
pub use lower::media_runs_out;
mod lower_html;
pub use lower_html::html_entry;
mod lower_text;
mod times;

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::bind::{annotate_origins, bind, BindInputs};
use crate::component::{check_value, parse_component_ref};
use crate::diag::{Diagnostic, Report, Severity, Target};
use crate::model::{Document, FpsSpec, InputDecl, Time};
use crate::scene::{STrack, Scene, SceneCanvas};
use crate::schema::{child_pointer, error, target_for, validate_structure, SchemaKind};
use crate::syntax::parse_color;
use crate::time::{Fps, Ticks};

/// File access for the resolver. The CLI implements it with `std::fs`; tests
/// use memory. Keeping it a trait keeps this crate free of I/O.
pub trait Loader {
    /// Reads a file; `path` is relative to the document directory.
    fn read(&self, path: &str) -> Result<Vec<u8>, String>;
    /// The length in seconds of the `kind` stream of a media file (a file's
    /// video may end before its audio, or the other way round), `None` when
    /// unknown.
    fn media_duration(&self, path: &str, kind: MediaKind) -> Option<f64>;
}

/// Which stream of a media file a node uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
}

const MAX_CANVAS_SIDE: u32 = 16_384;

/// Times in a document may not exceed this many seconds (about 11.5 days),
/// which keeps tick arithmetic far from overflow.
pub(crate) const MAX_SECONDS: f64 = 1.0e6;

/// A number as messages print it: large and tiny magnitudes in exponent
/// form (`1e300`, `2e6`), so a message never spells out hundreds of digits.
pub(crate) fn compact(v: f64) -> String {
    if v.is_finite() && (v.abs() >= 1e6 || (v != 0.0 && v.abs() < 1e-4)) {
        format!("{v:e}")
    } else {
        format!("{v}")
    }
}

/// Seconds to ticks, saturating at [`MAX_SECONDS`] either way. Values beyond
/// it are rejected where they are read; this only keeps arithmetic safe.
pub(crate) fn ticks(seconds: f64) -> Ticks {
    Ticks::from_seconds(seconds.clamp(-MAX_SECONDS, MAX_SECONDS))
}

/// Resolves `raw` into a [`Scene`]. The scene is `None` when the report has
/// errors; warnings do not prevent it.
pub fn build_scene(
    raw: &Value,
    extra: &BindInputs,
    loader: &dyn Loader,
) -> (Option<Scene>, Report) {
    let built = build_staged(raw, extra, loader, false);
    (built.scene, built.report)
}

/// `[A-Za-z_][A-Za-z0-9_-]*`: the names bindings, markers and time
/// expressions can refer to.
pub(crate) fn is_valid_name(name: &str) -> bool {
    flatten::is_valid_id(name)
}

/// How far validation got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Stopped after binding and structural validation: semantic checks
    /// (times, anchors, layout values, ...) did not run.
    Structure,
    /// Every check ran.
    Full,
}

/// The result of [`build_staged`].
pub(crate) struct Built {
    pub scene: Option<Scene>,
    /// Every finding of the stages that ran.
    pub report: Report,
    pub stage: Stage,
    /// Only the findings of binding and structural validation.
    pub structural: Report,
    /// Set when `lenient` set unknown fields aside to run the semantic
    /// checks; `structural` is then what `check` reports.
    pub set_aside: bool,
}

/// [`build_scene`] that also says how far validation got. With `lenient`, a
/// document whose only structural errors are unknown fields has those fields
/// set aside (they carry no meaning) so the semantic checks still run; the
/// unknown-field errors stay in the report and no scene is returned.
pub(crate) fn build_staged(
    raw: &Value,
    extra: &BindInputs,
    loader: &dyn Loader,
    lenient: bool,
) -> Built {
    let mut diags: Vec<Diagnostic> = Vec::new();
    let (bound, bind_diags) = bind(raw, extra);
    diags.extend(bind_diags);
    check_inputs(&bound.value, extra, &mut diags);
    diags.extend(validate_structure(SchemaKind::Document, &bound.value));
    annotate_origins(&mut diags, &bound.origins);
    let structural = finish(None, diags.clone(), &bound.value, &bound.origins).1;
    let stop = |diags: Vec<Diagnostic>, structural: Report| {
        let (scene, report) = finish(None, diags, &bound.value, &bound.origins);
        Built {
            scene,
            report,
            stage: Stage::Structure,
            structural,
            set_aside: false,
        }
    };
    let mut set_aside = false;
    let mut readable = None;
    if has_errors(&diags) {
        match lenient
            .then(|| without_unknown_fields(&bound.value, &diags))
            .flatten()
        {
            Some(stripped) => {
                readable = Some(stripped);
                set_aside = true;
            }
            None => return stop(diags, structural),
        }
    }
    let readable = readable.unwrap_or_else(|| bound.value.clone());
    let mut doc: Document = match serde_json::from_value(readable) {
        Ok(d) => d,
        Err(e) => {
            diags.push(error(
                "invalid_document",
                "",
                format!("the document could not be read: {e}"),
                vec!["Check the document against the schema.".to_string()],
            ));
            let structural = finish(None, diags.clone(), &bound.value, &bound.origins).1;
            return stop(diags, structural);
        }
    };

    let (canvas, fps) = lower_canvas(&doc, &mut diags);
    let fonts: BTreeMap<String, String> = doc
        .assets
        .as_ref()
        .map(|a| {
            a.fonts
                .iter()
                .map(|(k, v)| (k.clone(), v.src.clone()))
                .collect()
        })
        .unwrap_or_default();
    let markers: BTreeMap<String, Time> = doc.markers.clone().unwrap_or_default();
    for name in markers.keys() {
        if !is_valid_name(name) {
            let mut d = error(
                "invalid_id",
                child_pointer("/markers", name),
                format!(
                    "marker name \"{name}\" can never be referenced: use letters, digits, `_` and `-`, starting with a letter or `_`"
                ),
                vec!["Rename the marker.".to_string()],
            );
            d.target = Some(Target {
                kind: "marker".into(),
                id: name.clone(),
            });
            diags.push(d);
        }
    }
    let inputs: BTreeMap<String, InputDecl> = doc.inputs.clone().unwrap_or_default();
    for (alias, r) in doc.components.iter().flatten() {
        if let Err(why) = parse_component_ref(&r.reference) {
            let mut d = error(
                "invalid_value",
                format!("{}/ref", child_pointer("/components", alias)),
                format!("component \"{alias}\": {why}"),
                vec![
                    "Write the reference as \"<name>@<revision>\", e.g. \"std/lower-third@1\"."
                        .to_string(),
                ],
            );
            d.target = Some(Target {
                kind: "component".into(),
                id: alias.clone(),
            });
            diags.push(d);
        }
    }
    let tokens: Map<String, Value> = bound
        .value
        .get("tokens")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let flat = flatten::flatten(&mut doc, &tokens, loader, &mut diags);
    check_job_tokens(raw, extra, &flat.component_token_refs, &mut diags);
    checks::check_ids(&flat.entries, &flat.tracks, &mut diags);
    let times = times::resolve_times(&flat.entries, &markers, fps, loader, &mut diags);
    let mut built = {
        let mut lower = lower::Lower {
            entries: &flat.entries,
            times: &times,
            fonts: &fonts,
            fps,
            diags: &mut diags,
        };
        lower::lower_all(&mut lower)
    };
    checks::check_timing(&flat.entries, &flat.tracks, &times, fps, &mut diags);

    let tracks: Vec<STrack> = flat
        .tracks
        .iter()
        .map(|t| STrack {
            id: t.id.clone(),
            nodes: t.nodes.iter().filter_map(|&i| built[i].take()).collect(),
        })
        .collect();
    let duration = tracks
        .iter()
        .flat_map(|t| t.nodes.iter().map(|n| n.end))
        .max()
        .unwrap_or(Ticks(0));
    if tracks.iter().all(|t| t.nodes.is_empty()) {
        let mut d = error(
            "empty_scene",
            "/tracks",
            "the document has no clips, so the video has no frames",
            vec!["Add a clip to a track.".to_string()],
        );
        d.severity = Severity::Warning;
        diags.push(d);
    }
    if !has_errors(&diags)
        && (times.start.iter().any(Option::is_none) || times.end.iter().any(Option::is_none))
    {
        diags.push(error(
            "internal_unresolved_time",
            "",
            "a node time was left unresolved without a diagnostic; this is a bug in the resolver",
            vec!["Report this document as a bug.".to_string()],
        ));
    }
    let scene = Scene {
        canvas,
        duration,
        frames: fps.frame_of(duration),
        fonts,
        tracks,
        inputs,
    };
    let (scene, report) = finish(Some(scene), diags, &bound.value, &bound.origins);
    Built {
        scene,
        report,
        stage: Stage::Full,
        structural,
        set_aside,
    }
}

/// `value` with every field an `unknown_field` error points at removed, when
/// those are the only errors and the result is structurally valid.
fn without_unknown_fields(value: &Value, diags: &[Diagnostic]) -> Option<Value> {
    let errors: Vec<&Diagnostic> = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    if errors.iter().any(|d| d.code != "unknown_field") {
        return None;
    }
    let mut out = value.clone();
    for d in errors {
        let (parent, key) = d.path.rsplit_once('/')?;
        let key = key.replace("~1", "/").replace("~0", "~");
        out.pointer_mut(parent)?
            .as_object_mut()?
            .shift_remove(&key)?;
    }
    validate_structure(SchemaKind::Document, &out)
        .iter()
        .all(|d| d.severity != Severity::Error)
        .then_some(out)
}

fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn finish(
    scene: Option<Scene>,
    mut diags: Vec<Diagnostic>,
    root: &Value,
    origins: &BTreeMap<String, String>,
) -> (Option<Scene>, Report) {
    for d in &mut diags {
        if !d.message.contains(" (from ") {
            annotate_origins(std::slice::from_mut(d), origins);
        }
    }
    ensure_targets(&mut diags, root);
    let mut seen = std::collections::BTreeSet::new();
    diags.retain(|d| seen.insert((d.code.clone(), d.path.clone(), d.message.clone())));
    let report = Report {
        diagnostics: diags,
        skipped: Vec::new(),
    };
    let scene = if report.ok() { scene } else { None };
    (scene, report)
}

/// Gives every diagnostic a target, derived from its pointer when it has none.
fn ensure_targets(diags: &mut [Diagnostic], root: &Value) {
    for d in diags {
        if d.target.is_some() {
            continue;
        }
        let segments: Vec<&str> = d.path.split('/').skip(1).collect();
        let unescape = |s: &str| s.replace("~1", "/").replace("~0", "~");
        d.target = Some(match segments.as_slice() {
            ["markers", name, ..] => Target {
                kind: "marker".into(),
                id: unescape(name),
            },
            ["inputs", name, ..] => Target {
                kind: "input".into(),
                id: unescape(name),
            },
            ["components", alias, ..] => Target {
                kind: "component".into(),
                id: unescape(alias),
            },
            _ => target_for(root, &d.path).unwrap_or(Target {
                kind: "document".into(),
                id: segments.first().map(|s| unescape(s)).unwrap_or_default(),
            }),
        });
    }
}

/// Checks supplied and default values against the document's input declarations.
fn check_inputs(root: &Value, extra: &BindInputs, diags: &mut Vec<Diagnostic>) {
    let Some(decls) = root.get("inputs").and_then(Value::as_object) else {
        for name in extra.inputs.keys() {
            diags.push(unknown_input(name));
        }
        return;
    };
    for (name, decl_value) in decls {
        let Ok(decl) = serde_json::from_value::<InputDecl>(decl_value.clone()) else {
            continue;
        };
        for (field, why) in crate::component::decl_problems(name, &decl) {
            let base = child_pointer("/inputs", name);
            let path = if field.is_empty() {
                base
            } else {
                child_pointer(&base, field)
            };
            let mut d = error(
                "invalid_value",
                path,
                format!("input \"{name}\": {why}"),
                vec![format!("Fix the declaration of \"{name}\".")],
            );
            d.target = Some(Target {
                kind: "input".into(),
                id: name.clone(),
            });
            diags.push(d);
        }
        let (value, path) = match extra.inputs.get(name) {
            Some(v) => (Some(v), child_pointer("/inputs", name)),
            None => (
                decl.default.as_ref(),
                format!("{}/default", child_pointer("/inputs", name)),
            ),
        };
        if let Some(v) = value {
            if let Err(why) = check_value(&decl, v) {
                let mut d = error(
                    "invalid_input",
                    path,
                    format!("input \"{name}\": {why}"),
                    vec![format!(
                        "Give \"{name}\" a value that matches its declaration."
                    )],
                );
                d.target = Some(Target {
                    kind: "input".into(),
                    id: name.clone(),
                });
                diags.push(d);
            }
        }
    }
    for name in extra.inputs.keys() {
        if !decls.contains_key(name) {
            diags.push(unknown_input(name));
        }
    }
}

/// A job token must be declared in the document's `tokens` or read by a
/// `$tokens.<name>` binding somewhere (the document, an override value or an
/// expanded component); otherwise a misspelled name would be ignored.
fn check_job_tokens(
    raw: &Value,
    extra: &BindInputs,
    component_refs: &std::collections::BTreeSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    if extra.tokens.is_empty() {
        return;
    }
    let declared = raw.get("tokens").and_then(Value::as_object);
    let mut refs = component_refs.clone();
    crate::bind::collect_token_refs(raw, &mut refs);
    for ov in &extra.overrides {
        for v in ov.set.values() {
            crate::bind::collect_token_refs(v, &mut refs);
        }
    }
    for name in extra.tokens.keys() {
        if declared.is_some_and(|d| d.contains_key(name)) || refs.contains(name) {
            continue;
        }
        let mut d = error(
            "unknown_token",
            child_pointer("/tokens", name),
            format!(
                "a value was supplied for token \"{name}\", which the document neither defines nor uses"
            ),
            vec![format!(
                "Define \"{name}\" in the document's `tokens`, fix the name, or remove it from the job."
            )],
        );
        d.target = Some(Target {
            kind: "token".into(),
            id: name.clone(),
        });
        // A warning: one brand token file is often shared by several
        // templates, each using only some of the tokens.
        d.severity = crate::diag::Severity::Warning;
        diags.push(d);
    }
}

fn unknown_input(name: &str) -> Diagnostic {
    let mut d = error(
        "unknown_input",
        child_pointer("/inputs", name),
        format!("a value was supplied for input \"{name}\", which the document does not declare"),
        vec![format!(
            "Declare \"{name}\" in the document's `inputs`, or remove it from the job."
        )],
    );
    d.target = Some(Target {
        kind: "input".into(),
        id: name.to_string(),
    });
    d
}

fn lower_canvas(doc: &Document, diags: &mut Vec<Diagnostic>) -> (SceneCanvas, Fps) {
    let c = &doc.canvas;
    for (name, v) in [("width", c.width), ("height", c.height)] {
        if v == 0 || v > MAX_CANVAS_SIDE {
            diags.push(error(
                "invalid_value",
                format!("/canvas/{name}"),
                format!("canvas {name} must be within 1..={MAX_CANVAS_SIDE}, got {v}"),
                vec![format!("Use a {name} from 1 to {MAX_CANVAS_SIDE}.")],
            ));
        }
    }
    let fps = match &c.fps {
        FpsSpec::Rational { num, den } => Fps {
            num: *num,
            den: *den,
        },
        FpsSpec::Number(f) => fps_from_number(*f),
    };
    let written = match &c.fps {
        FpsSpec::Rational { num, den } => format!("{num}/{den}"),
        FpsSpec::Number(f) => format!("{f}"),
    };
    let in_range = fps.num > 0 && fps.den > 0 && u64::from(fps.num) <= 1000 * u64::from(fps.den);
    if !in_range {
        diags.push(error(
            "fps_not_supported",
            "/canvas/fps",
            format!("the frame rate must be above 0 and at most 1000 fps, got {written}"),
            vec![
                "Use a common rate such as 24, 25, 30, 50, 60, or {\"num\": 30000, \"den\": 1001}."
                    .to_string(),
            ],
        ));
    } else if fps.frame_ticks().is_none() {
        // Any rate whose frame is a whole number of ticks is accepted.
        diags.push(error(
            "fps_not_supported",
            "/canvas/fps",
            format!(
                "{}/{} fps is not supported: a frame must be a whole number of the {} ticks per second",
                fps.num,
                fps.den,
                crate::time::TICKS_PER_SECOND
            ),
            vec!["Use a common rate such as 24, 25, 30, 50, 60, or {\"num\": 30000, \"den\": 1001}.".to_string()],
        ));
    }
    let background = match &c.background {
        Some(s) => parse_color(s).unwrap_or_else(|why| {
            diags.push(error(
                "invalid_color",
                "/canvas/background",
                why,
                vec!["Write the color as #rgb, #rrggbb or #rrggbbaa.".to_string()],
            ));
            [0, 0, 0, 255]
        }),
        None => [0, 0, 0, 255],
    };
    (
        SceneCanvas {
            width: c.width,
            height: c.height,
            fps,
            background,
        },
        fps,
    )
}

/// A frame rate written as a number: whole rates, the NTSC rates by their
/// usual decimals, and other values with up to three decimals.
fn fps_from_number(f: f64) -> Fps {
    let degenerate = Fps { num: 0, den: 1 };
    if !(f.is_finite() && f > 0.0 && f <= 1000.0) {
        return degenerate;
    }
    for (approx, num) in [(23.976, 24000), (29.97, 30000), (59.94, 60000)] {
        if (f - approx).abs() < 0.0005 {
            return Fps { num, den: 1001 };
        }
    }
    let milli = (f * 1000.0).round() as u64;
    if (f * 1000.0 - milli as f64).abs() > 1e-6 {
        return degenerate;
    }
    let g = gcd(milli, 1000);
    Fps {
        num: (milli / g) as u32,
        den: (1000 / g) as u32,
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}
