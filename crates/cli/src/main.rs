//! The `fastframes` command-line tool.
//!
//! Exit codes: 0 success, 1 internal error (including panics), 2 document or
//! usage error, 3 environment error (FFmpeg missing, file not found or
//! unwritable).

mod args;
mod assets;
mod cmd_check;
mod cmd_edit;
mod cmd_frame;
mod cmd_hash;
mod cmd_inspect;
mod cmd_measure;
mod cmd_schema;
mod cmd_sheet;
mod load;
mod output;

use clap::Parser;

use args::{Cli, Command};
use output::{emit, Failure, Outcome};

/// Whether `--json` was given, for the panic hook.
static JSON_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn main() -> std::process::ExitCode {
    install_panic_hook();
    let cli = Cli::parse();
    let json = cli.command.json();
    JSON_MODE.store(json, std::sync::atomic::Ordering::Relaxed);
    let code = emit(run(cli.command), json);
    std::process::ExitCode::from(code as u8)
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
    }
}

/// A panic is a bug: say so on one line and exit 1.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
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
        eprintln!("{line}");
        if JSON_MODE.load(std::sync::atomic::Ordering::Relaxed) {
            let v =
                serde_json::json!({"ok": false, "error": {"kind": "internal", "message": line}});
            println!("{v}");
        }
        std::process::exit(1);
    }));
}
