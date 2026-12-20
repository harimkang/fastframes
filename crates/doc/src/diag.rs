//! Diagnostics and the check report.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Structure,
    Layout,
    Legibility,
    SafeZone,
    Animation,
}

/// The thing a diagnostic is about, e.g. `{kind: "node", id: "title"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub kind: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub category: Category,
    /// JSON-pointer-like location in the document.
    pub path: String,
    pub target: Option<Target>,
    pub message: String,
    /// Suggested next steps, in plain language.
    pub next: Vec<String>,
    /// Edit commands that would fix the problem, as raw JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<Vec<Value>>,
    /// Scene time in seconds, for diagnostics tied to a moment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
}

/// A check that did not run, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub check: String,
    pub target: Option<Target>,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub skipped: Vec<Skipped>,
}

impl Report {
    pub fn errors(&self) -> usize {
        self.count(Severity::Error)
    }

    pub fn warnings(&self) -> usize {
        self.count(Severity::Warning)
    }

    /// True when there are no errors; warnings do not fail a report.
    pub fn ok(&self) -> bool {
        self.errors() == 0
    }

    pub fn merge(&mut self, other: Report) {
        self.diagnostics.extend(other.diagnostics);
        self.skipped.extend(other.skipped);
    }

    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.ok(),
            "errors": self.errors(),
            "warnings": self.warnings(),
            "diagnostics": self.diagnostics,
            "skipped": self.skipped,
        })
    }

    fn count(&self, severity: Severity) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == severity)
            .count()
    }
}
