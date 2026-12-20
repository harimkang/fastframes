//! Ctrl-C, SIGTERM and SIGHUP.
//!
//! [`install`] sets one handler for the process. While [`graceful`] is off
//! (the default) a signal ends the process at once with exit code 130, as if
//! there were no handler. While it is on, the signal only sets
//! [`flag`]: the command notices it, cleans up (stops FFmpeg, closes
//! Chrome and removes its profile, deletes partial files) and exits with 130.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// The flag the handler sets while [`graceful`] is on.
pub fn flag() -> &'static Arc<AtomicBool> {
    static FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    FLAG.get_or_init(|| Arc::new(AtomicBool::new(false)))
}

static GRACEFUL: AtomicBool = AtomicBool::new(false);

/// Installs the handler (once per process; later calls do nothing).
pub fn install() {
    // The `ctrlc` `termination` feature routes SIGTERM and SIGHUP here too.
    let _ = ctrlc::set_handler(|| {
        if GRACEFUL.load(Ordering::SeqCst) {
            flag().store(true, Ordering::SeqCst);
        } else {
            std::process::exit(130);
        }
    });
}

/// Whether a signal is left to the command (`true`) or ends the process.
pub fn graceful(on: bool) {
    GRACEFUL.store(on, Ordering::SeqCst);
}
