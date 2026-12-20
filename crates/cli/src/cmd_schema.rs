//! `fastframes schema`: the JSON Schemas of the file formats and edit commands.

use fastframes_doc::{edit_command_schema, json_schema, SchemaKind};
use serde_json::json;

use crate::args::{SchemaArg, SchemaArgs};
use crate::output::{pretty, Failure, Outcome};

pub fn run(args: &SchemaArgs) -> Result<Outcome, Failure> {
    let (name, schema) = match args.kind {
        SchemaArg::Document => ("document", json_schema(SchemaKind::Document)),
        SchemaArg::Component => ("component", json_schema(SchemaKind::Component)),
        SchemaArg::Job => ("job", json_schema(SchemaKind::Job)),
        SchemaArg::Edit => ("edit", edit_command_schema()),
    };
    // The schema is printed as is; `--json` wraps it so that it carries `ok`
    // like every other command's JSON.
    let human = pretty(&schema);
    Ok(Outcome::ok(
        json!({"ok": true, "kind": name, "schema": schema}),
        human,
    ))
}
