//! Exit codes, failures and how results are printed.
//!
//! Every command returns `Result<Outcome, Failure>`. [`emit`] prints it:
//! with `--json` exactly one JSON document goes to stdout (always with a
//! top-level `ok`); without it, humans get plain text, results on stdout and
//! failures on stderr.

use std::io::Write;

use fastframes_doc::{Category, Diagnostic, Report, Severity, Target};
use serde_json::{json, Value};

/// Set by the panic hook when any thread panicked.
pub static PANICKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether any thread has panicked; the process then exits 1.
pub fn panicked() -> bool {
    PANICKED.load(std::sync::atomic::Ordering::SeqCst)
}

/// Process exit codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitCode {
    /// Success.
    Ok = 0,
    /// A bug: a panic or an unexpected internal state.
    Internal = 1,
    /// The document (or the command line) is wrong.
    Document = 2,
    /// The environment is wrong: FFmpeg missing, a file not found or
    /// unreadable, an output that cannot be written.
    Environment = 3,
    /// Stopped by Ctrl-C (128 + SIGINT).
    Interrupted = 130,
}

/// Why a command could not produce its result.
#[derive(Debug)]
pub enum Failure {
    /// The command line is wrong in a way clap cannot see (exit 2).
    Usage(String),
    /// The document has errors (exit 2).
    Document(Report),
    /// A file, program or output location is not usable (exit 3).
    Environment(String),
    /// A bug (exit 1).
    Internal(String),
    /// Stopped by Ctrl-C, SIGTERM or SIGHUP (exit 130).
    Interrupted,
}

impl Failure {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            Failure::Usage(_) | Failure::Document(_) => ExitCode::Document,
            Failure::Environment(_) => ExitCode::Environment,
            Failure::Internal(_) => ExitCode::Internal,
            Failure::Interrupted => ExitCode::Interrupted,
        }
    }

    /// A document failure with one error diagnostic.
    pub fn document_error(
        code: &str,
        path: &str,
        message: impl Into<String>,
        next: &[&str],
    ) -> Failure {
        Failure::Document(Report {
            diagnostics: vec![error_diag(code, path, message, next, None)],
            skipped: Vec::new(),
        })
    }
}

/// A successful command: its JSON result, its human rendering and its exit
/// code (`check` succeeds as a command with exit 2 when the document has
/// errors).
pub struct Outcome {
    pub json: Value,
    pub human: String,
    pub exit: ExitCode,
}

impl Outcome {
    pub fn ok(json: Value, human: String) -> Outcome {
        Outcome {
            json,
            human,
            exit: ExitCode::Ok,
        }
    }
}

/// An error diagnostic in the `structure` category.
pub fn error_diag(
    code: &str,
    path: &str,
    message: impl Into<String>,
    next: &[&str],
    target: Option<Target>,
) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: Severity::Error,
        category: Category::Structure,
        path: path.to_string(),
        target: Some(target.unwrap_or(Target {
            kind: "document".to_string(),
            id: String::new(),
        })),
        message: message.into(),
        next: next.iter().map(|s| s.to_string()).collect(),
        fix: None,
        at: None,
    }
}

/// Prints a result and returns the exit code.
pub fn emit(result: Result<Outcome, Failure>, json: bool) -> ExitCode {
    match result {
        Ok(outcome) => {
            if json {
                write_stdout(&pretty(&outcome.json));
            } else {
                write_stdout(&outcome.human);
            }
            outcome.exit
        }
        Err(failure) => {
            let code = failure.exit_code();
            if json {
                write_stdout(&pretty(&failure_json(&failure)));
            } else {
                write_stderr(&failure_text(&failure));
            }
            code
        }
    }
}

/// `value` as pretty JSON followed by a newline.
pub fn pretty(value: &Value) -> String {
    let mut s = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_string());
    s.push('\n');
    s
}

fn failure_json(failure: &Failure) -> Value {
    let simple = |kind: &str, message: &str| json!({"ok": false, "error": {"kind": kind, "message": message}});
    match failure {
        Failure::Usage(m) => simple("usage", m),
        Failure::Environment(m) => simple("environment", m),
        Failure::Internal(m) => simple("internal", m),
        Failure::Interrupted => simple("interrupted", "interrupted"),
        Failure::Document(report) => report.to_json(),
    }
}

fn failure_text(failure: &Failure) -> String {
    match failure {
        Failure::Usage(m) | Failure::Environment(m) => format!("error: {m}\n"),
        Failure::Internal(m) => format!("internal error: {m}\n"),
        Failure::Interrupted => "interrupted\n".to_string(),
        Failure::Document(report) => format_report(report, false),
    }
}

fn write_stdout(s: &str) {
    // A closed pipe must not turn into a panic.
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

pub fn write_stderr(s: &str) {
    let _ = std::io::stderr().write_all(s.as_bytes());
}

/// Diagnostics as `error[code] path: message` with indented `next:` lines,
/// skipped checks, and a one-line summary. `hint_fixes` adds a line to
/// diagnostics that carry a fix.
pub fn format_report(report: &Report, hint_fixes: bool) -> String {
    let mut out = String::new();
    for d in &report.diagnostics {
        let level = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let path = if d.path.is_empty() { "/" } else { &d.path };
        out.push_str(&format!("{level}[{}] {path}: {}\n", d.code, d.message));
        for n in &d.next {
            out.push_str(&format!("  next: {n}\n"));
        }
        if hint_fixes && d.fix.is_some() {
            out.push_str("  fixable: run with --fix to apply\n");
        }
    }
    for s in &report.skipped {
        match &s.target {
            Some(t) => out.push_str(&format!("skipped[{}] {}: {}\n", s.check, t.id, s.reason)),
            None => out.push_str(&format!("skipped[{}]: {}\n", s.check, s.reason)),
        }
    }
    out.push_str(&summary(report));
    out.push('\n');
    out
}

/// `2 errors, 1 warning, 3 skipped`.
pub fn summary(report: &Report) -> String {
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    format!(
        "{}, {}, {} skipped",
        plural(report.errors(), "error", "errors"),
        plural(report.warnings(), "warning", "warnings"),
        report.skipped.len()
    )
}

/// Seconds rounded to three decimals, for stable readable JSON.
pub fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Same, from an `f32` pixel value.
pub fn px(x: f32) -> f64 {
    round3(x as f64)
}
