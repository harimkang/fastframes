//! Helpers shared by the integration tests that use them (`mod support;`).
#![allow(dead_code)]

use std::path::PathBuf;

/// The Chrome to test with, or `None` after printing a skip note. Panics when
/// `FASTFRAMES_REQUIRE_CHROME=1` and no Chrome is found.
pub fn chrome_or_skip(test: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        println!("skipping {test}: Chrome not available (html layers are unsupported on Windows)");
        return None;
    }
    let env = std::env::var_os("FASTFRAMES_CHROME");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path_var = std::env::var_os("PATH");
    match fastframes_web::find_chrome(None, env.as_deref(), home.as_deref(), path_var.as_deref()) {
        Ok(p) => Some(p),
        Err(e) => {
            if std::env::var_os("FASTFRAMES_REQUIRE_CHROME").is_some_and(|v| v == "1") {
                panic!("{test}: FASTFRAMES_REQUIRE_CHROME=1 but no Chrome was found: {e}");
            }
            println!(
                "skipping {test}: Chrome not available (install one or set FASTFRAMES_CHROME; \
                 npx @puppeteer/browsers install chrome-headless-shell@stable)"
            );
            None
        }
    }
}

/// The page time-limit scale the Chrome tests run fastframes with, unless
/// `FASTFRAMES_HTML_TIMEOUT_SCALE` is set for the test run: these tests are
/// about what the pages draw and report, not about speed, and must pass on
/// a busy machine (several builds at once). Tests of the limits themselves
/// set their own scale.
pub const PATIENT_SCALE: &str = "4";

/// Sets the patient page limits (see [`PATIENT_SCALE`]) on `c`.
pub fn patient(c: &mut std::process::Command) -> &mut std::process::Command {
    if std::env::var_os("FASTFRAMES_HTML_TIMEOUT_SCALE").is_none() {
        c.env("FASTFRAMES_HTML_TIMEOUT_SCALE", PATIENT_SCALE);
    }
    c
}
