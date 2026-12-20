//! Document model, time arithmetic and diagnostics for fastframes.

pub mod diag;
pub mod model;
pub mod time;

pub use diag::{Category, Diagnostic, Report, Severity, Skipped, Target};
pub use model::*;
pub use time::{
    parse_local_at, parse_time_expr, Anchor, Fps, LocalAt, Ticks, TimeExpr, TICKS_PER_SECOND,
};
