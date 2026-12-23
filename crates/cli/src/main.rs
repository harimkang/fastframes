//! The `fastframes` command-line tool.
//!
//! Exit codes: 0 success, 1 internal error (including panics), 2 document or
//! usage error, 3 environment error (FFmpeg missing, file not found or
//! unwritable), 130 interrupted by Ctrl-C, SIGTERM or SIGHUP (any command).

#![forbid(unsafe_code)]

mod args;
mod assets;
mod cmd_browser;
mod cmd_check;
mod cmd_edit;
mod cmd_frame;
mod cmd_hash;
mod cmd_import_html;
mod cmd_inspect;
mod cmd_measure;
mod cmd_render;
mod cmd_schema;
mod cmd_sheet;
mod html;
mod html_video;
mod interrupt;
mod load;
mod output;
mod pipeline;

use clap::Parser;

use args::{Cli, Command};
use output::{emit, Failure, Outcome};

/// Whether `--json` was given, for the panic hook.
static JSON_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn main() -> std::process::ExitCode {
    // First, so a signal at any moment ends the process with 130 (until a
    // command takes signals over to clean up first; see `interrupt`).
    interrupt::install();
    install_panic_hook();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => return usage_error(e),
    };
    let json = cli.command.json();
    JSON_MODE.store(json, std::sync::atomic::Ordering::Relaxed);
    // A panic on this thread (or a render worker, which rayon re-raises
    // here) unwinds to here after the hook has reported it, so the
    // destructors on the way run: FFmpeg children are killed and reaped and
    // a partial output file is removed. A panic on any other thread only
    // sets the flag; the render loop stops on it, and the result is not
    // printed since the hook already reported the failure.
    let code = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(cli.command))) {
        Ok(_) if output::panicked() => output::ExitCode::Internal as u8,
        Ok(result) => emit(result, json) as u8,
        Err(_) => output::ExitCode::Internal as u8,
    };
    std::process::ExitCode::from(code)
}

/// A command line clap refused. Under `--json` the error is the usual JSON
/// failure document (kind `usage`, exit 2) instead of clap's text; `--help`
/// and `--version` print as always.
fn usage_error(e: clap::Error) -> std::process::ExitCode {
    use clap::error::ErrorKind;
    let wants_json = std::env::args_os().skip(1).any(|a| a == "--json");
    let informational = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
    if !wants_json || informational {
        e.exit();
    }
    let text = e.render().to_string();
    let message = text
        .split("\n\n")
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches("error: ")
        .to_string();
    emit(Err(Failure::Usage(message)), true);
    std::process::ExitCode::from(output::ExitCode::Document as u8)
}

fn run(command: Command) -> Result<Outcome, Failure> {
    match command {
        Command::Check(a) => cmd_check::run(&a),
        Command::Frame(a) => cmd_frame::run(&a),
        Command::Sheet(a) => cmd_sheet::run(&a),
        Command::Measure(a) => cmd_measure::run(&a),
        Command::Inspect(a) => cmd_inspect::run(&a),
        Command::Edit(a) => cmd_edit::run(&a),
        Command::Schema(a) => cmd_schema::run(&a),
        Command::Hash(a) => cmd_hash::run(&a),
        Command::Render(a) => cmd_render::run(&a),
        Command::ImportHtml(a) => cmd_import_html::run(&a),
        Command::Browser(a) => cmd_browser::run(&a),
    }
}

/// A panic is a bug: say so on one line; `main` then exits 1.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        // A font whose tables make the shaper panic is reported as an
        // invalid font by the text crate, which catches the panic.
        if fastframes_text::shaping_panic_is_handled() {
            return;
        }
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        let place = info
            .location()
            .map(|l| format!(" ({}:{})", l.file(), l.line()))
            .unwrap_or_default();
        let line = format!("internal error: {message}{place}").replace('\n', " ");
        // Only the first panic is reported (several render workers can
        // panic at once), so `--json` never prints two documents.
        if output::PANICKED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        eprintln!("{line}");
        if JSON_MODE.load(std::sync::atomic::Ordering::Relaxed) {
            let v =
                serde_json::json!({"ok": false, "error": {"kind": "internal", "message": line}});
            println!("{v}");
        }
    }));
}
