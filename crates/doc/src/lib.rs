//! Document model, time arithmetic and diagnostics for fastframes.

pub mod bind;
pub mod diag;
pub mod model;
pub mod schema;
pub mod time;

pub use bind::{annotate_origins, bind, find_node_pointer, BindInputs, Bound};
pub use diag::{Category, Diagnostic, Report, Severity, Skipped, Target};
pub use model::*;
pub use schema::{json_schema, validate_structure, SchemaKind};
pub use time::{
    parse_local_at, parse_time_expr, Anchor, Fps, LocalAt, Ticks, TimeExpr, TICKS_PER_SECOND,
};
