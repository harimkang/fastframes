//! `fastframes check`: structure, assets, text layout and design lint.

use fastframes_doc::{apply_edits, Report};
use fastframes_render::{lint, LintOptions, SafeZone};
use serde_json::{json, Value};

use crate::args::{CheckArgs, SafeZoneArg};
use crate::load::{self, Loaded};
use crate::output::{format_report, ExitCode, Failure, Outcome};

pub fn run(args: &CheckArgs) -> Result<Outcome, Failure> {
    let mut loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    let zone = args.safe_zone.map(|z| match z {
        SafeZoneArg::Shorts => SafeZone::Shorts,
        SafeZoneArg::Reels => SafeZone::Reels,
        SafeZoneArg::Tiktok => SafeZone::Tiktok,
    });
    let mut report = check(&loaded, zone)?;

    let mut fixed: Option<Value> = None;
    let mut preface = String::new();
    let mut job_updated = false;
    if args.fix {
        let commands = fixes_of(&report);
        if commands.is_empty() {
            preface.push_str("nothing to fix: no diagnostic offers a fix\n");
            fixed = Some(json!({"applied": 0, "changed": [], "resolved_codes": []}));
        } else {
            let outcome = apply_edits(&loaded.raw, &commands, &loaded.extra, &loaded.loader)
                .map_err(Failure::Document)?;
            let hash = load::write_json_file(&loaded.doc_path, &outcome.document)?;
            job_updated = load::update_job_pin(&loaded, &hash)?;
            preface.push_str(&format!(
                "fixed: applied {} edit{} to {}\n",
                commands.len(),
                if commands.len() == 1 { "" } else { "s" },
                loaded.doc_path.display()
            ));
            for c in &outcome.changed {
                preface.push_str(&format!("  changed {c}\n"));
            }
            if job_updated {
                preface.push_str("updated the job's document sha256\n");
            }
            fixed = Some(json!({
                "applied": commands.len(),
                "changed": outcome.changed,
                "resolved_codes": outcome.resolved_codes,
            }));
            loaded.raw = outcome.document;
            report = check(&loaded, zone)?;
        }
    }

    let mut value = report.to_json();
    if let (Some(fixed), Some(obj)) = (fixed, value.as_object_mut()) {
        obj.insert("fixed".to_string(), fixed);
        obj.insert("job_sha256_updated".to_string(), json!(job_updated));
    }
    let human = format!("{preface}{}", format_report(&report, !args.fix));
    let exit = if report.ok() {
        ExitCode::Ok
    } else {
        ExitCode::Document
    };
    Ok(Outcome {
        json: value,
        human,
        exit,
    })
}

/// Runs the stages in order; a stage with errors skips the ones after it.
fn check(loaded: &Loaded, zone: Option<SafeZone>) -> Result<Report, Failure> {
    let blocked = "document has errors";
    let (scene, mut report) = load::build(loaded);
    let Some(scene) = scene else {
        for check in ["assets", "layout", "lint"] {
            report.skipped.push(load::skipped(check, blocked));
        }
        return Ok(report);
    };

    report.merge(load::check_assets(&scene, &loaded.loader));
    if !report.ok() {
        for check in ["layout", "lint"] {
            report.skipped.push(load::skipped(check, blocked));
        }
        return Ok(report);
    }

    let (renderer, layout) = load::make_renderer(scene, &loaded.loader)?;
    report.merge(layout);
    match renderer {
        Some(renderer) if report.ok() => {
            report.merge(lint(&renderer, &LintOptions { safe_zone: zone }));
        }
        _ => report.skipped.push(load::skipped("lint", blocked)),
    }
    Ok(report)
}

/// Every distinct edit command the diagnostics offer, in report order.
fn fixes_of(report: &Report) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for d in &report.diagnostics {
        for cmd in d.fix.iter().flatten() {
            if !out.contains(cmd) {
                out.push(cmd.clone());
            }
        }
    }
    out
}
