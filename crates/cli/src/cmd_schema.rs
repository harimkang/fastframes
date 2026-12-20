//! `fastframes schema`: the JSON Schemas of the file formats and edit commands.

use fastframes_doc::{authoring_schema, edit_command_schema, SchemaKind};
use serde_json::json;

use crate::args::{SchemaArg, SchemaArgs};
use crate::output::{pretty, Failure, Outcome};

pub fn run(args: &SchemaArgs) -> Result<Outcome, Failure> {
    let (name, schema) = match args.kind {
        // The schemas of files as written, with bindings and style-supplied
        // fields allowed; see `authoring_schema`.
        SchemaArg::Document => ("document", authoring_schema(SchemaKind::Document)),
        SchemaArg::Component => ("component", authoring_schema(SchemaKind::Component)),
        SchemaArg::Job => ("job", authoring_schema(SchemaKind::Job)),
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
