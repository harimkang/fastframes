//! `fastframes edit`: apply edit commands to a document.

use fastframes_doc::apply_edits;
use serde_json::{json, Value};

use crate::args::EditArgs;
use crate::load;
use crate::output::{Failure, Outcome};

pub fn run(args: &EditArgs) -> Result<Outcome, Failure> {
    let loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    let commands = read_commands(args)?;
    let outcome = apply_edits(&loaded.raw, &commands, &loaded.extra, &loaded.loader)
        .map_err(Failure::Document)?;
    let mut job_updated = false;
    if !args.plan {
        let hash = load::write_json_file(&loaded.doc_path, &outcome.document)?;
        job_updated = load::update_job_pin(&loaded, &hash)?;
    }

    let mut human = String::new();
    human.push_str(&format!(
        "{} {} change{}\n",
        if args.plan { "plan:" } else { "applied:" },
        outcome.changed.len(),
        if outcome.changed.len() == 1 { "" } else { "s" }
    ));
    for c in &outcome.changed {
        human.push_str(&format!("  changed {c}\n"));
    }
    for c in &outcome.new_codes {
        human.push_str(&format!("  new diagnostic: {c}\n"));
    }
    for c in &outcome.resolved_codes {
        human.push_str(&format!("  resolved: {c}\n"));
    }
    for c in &outcome.revealed_codes {
        human.push_str(&format!(
            "  revealed: {c} (a check that structural errors had kept from running)\n"
        ));
    }
    if !outcome.semantic_checked {
        human.push_str(
            "  note: structural errors remain, so timing, anchor and value checks did not run \
             and could not verify this edit\n",
        );
    }
    if job_updated {
        human.push_str("updated the job's document sha256\n");
    }
    human.push_str(&if args.plan {
        "the file was not written (--plan)\n".to_string()
    } else {
        format!("wrote {}\n", loaded.doc_path.display())
    });
    Ok(Outcome::ok(
        json!({
            "ok": true,
            "plan": args.plan,
            "job_sha256_updated": job_updated,
            "changed": outcome.changed,
            "new_codes": outcome.new_codes,
            "resolved_codes": outcome.resolved_codes,
            "revealed_codes": outcome.revealed_codes,
            "semantic_checked": outcome.semantic_checked,
            "report": outcome.report.to_json(),
        }),
        human,
    ))
}

/// The commands from `--cmd` or `--cmds`: one object or an array of them.
fn read_commands(args: &EditArgs) -> Result<Vec<Value>, Failure> {
    let (text, origin) = match (&args.cmd, &args.cmds) {
        (Some(c), _) => (c.clone(), "--cmd".to_string()),
        (None, Some(path)) => {
            let text = std::fs::read_to_string(path).map_err(|e| {
                Failure::Environment(format!("cannot read {}: {e}", path.display()))
            })?;
            (text, path.display().to_string())
        }
        (None, None) => return Err(Failure::Usage("give --cmd or --cmds".to_string())),
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| Failure::Usage(format!("{origin} is not valid JSON: {e}")))?;
    Ok(match value {
        Value::Array(list) => list,
        other => vec![other],
    })
}
