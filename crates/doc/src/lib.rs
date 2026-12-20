//! Document model, time arithmetic and diagnostics for fastframes.

pub mod bind;
pub mod component;
pub mod diag;
pub mod edit;
pub mod model;
pub mod prop;
pub mod resolve;
pub mod scene;
pub mod schema;
pub mod std_components;
pub mod syntax;
pub mod time;
pub mod tree;

pub use bind::{annotate_origins, bind, find_node_pointer, BindInputs, Bound};
pub use diag::{Category, Diagnostic, Report, Severity, Skipped, Target};
pub use edit::{apply_edits, edit_command_schema, EditCommand, EditOutcome};
pub use model::*;
pub use resolve::{build_scene, html_entry, media_runs_out, Loader, MediaKind};
pub use scene::*;
pub use schema::{authoring_schema, json_schema, validate_structure, SchemaKind};
pub use time::{
    parse_local_at, parse_time_expr, Anchor, Fps, LocalAt, Ticks, TimeExpr, TICKS_PER_SECOND,
};
