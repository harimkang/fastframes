//! Headless Chrome support for fastframes `html` layers.
//!
//! This crate is native-only and is used by the command-line tool, never by
//! the document, text or render crates. It contains:
//!
//! - [`find_chrome`]: locating a Chrome, Chromium or chrome-headless-shell;
//! - [`Browser`]: launching it with `--remote-debugging-pipe` and speaking the
//!   DevTools protocol over the pipe with a small std-only client;
//! - [`ProjectServer`]: a loopback HTTP server that serves one document
//!   directory and refuses anything outside it;
//! - [`Page`]: one tab with the seek shim installed, which waits for the page
//!   to become ready and captures PNG frames at exact local times;
//! - [`HtmlCache`]: the on-disk frame cache, keyed by every input that can
//!   change a captured frame.
//!
//! No network access happens unless the caller allows it: every request a
//! page makes is intercepted, and anything that is not served from the project
//! directory (or explicitly mapped to a local file) is refused and reported.
//! When the network is off, project files also carry a content security
//! policy that refuses connections, scripts and workers from anywhere else,
//! so the refusal holds in every worker as well.
//!
//! # Time in pages and workers
//!
//! A page's clock (`Date`, `performance.now` and `performance.timeOrigin`
//! (the fixed epoch 2000-01-01T00:00:00Z), the argument-less
//! `Intl.DateTimeFormat` methods, `Temporal.Now`, animation frame times) is
//! the seek time of the frame being captured, and `Math.random` is reseeded
//! from it on every seek. Dedicated workers are paused when they start until
//! they are instrumented: their clock is the page's seek time at the moment
//! the worker started, and it does not advance on later seeks (a worker that
//! needs the frame time should receive it from the page). In particular a
//! busy-wait on `Date.now()` or `performance.now()` inside a worker never
//! ends, because the worker's time does not move.
//!
//! # Unsupported APIs
//!
//! Shared workers and service workers outlive a frame and cannot be made
//! deterministic, so HTML layers refuse them, with or without network
//! access: `new SharedWorker()` throws and `navigator.serviceWorker.register()`
//! rejects, with a `NotSupportedError`, and a [`PageEvent::Unsupported`] is
//! recorded.
//!
//! # Known limitations
//!
//! - When the network is off, a page that navigates itself (or a frame) to a
//!   loopback address outside the project can make Chrome open a TCP
//!   connection to it ahead of the refused request (a preconnect). No request
//!   bytes are sent on it, and the navigation is refused and reported.
#![forbid(unsafe_code)]

pub mod b64;
mod cache;
pub mod cdp;
pub mod discover;
mod launch;
mod page;
pub mod scan;
mod server;
pub mod video;

use std::fmt;
use std::io;
use std::time::Duration;

pub use cache::{CacheKey, ChromeIdentity, Generation, HtmlCache, STALE_AFTER};
pub use discover::find_chrome;
pub use launch::{check_extra_args, extra_args_from_env, Browser, ChromeConfig};
pub use page::{NetworkPolicy, Page, PageEvent, PageProbe, PageSpec, SeekMode};
pub use server::{file_state, ProjectServer, ABSENT, UNREADABLE};
pub use video::{ClipInfo, VideoFrames, VideoMode};

/// The command that installs a Chrome fastframes can use.
pub const INSTALL_HINT: &str = "npx @puppeteer/browsers install chrome-headless-shell@stable";

/// Everything that can go wrong while driving Chrome.
#[derive(Debug)]
pub enum WebError {
    /// No usable browser; `tried` lists every location that was checked.
    ChromeNotFound {
        tried: Vec<std::path::PathBuf>,
    },
    /// The browser program could not be started.
    Launch(String),
    /// The browser exited or closed the DevTools pipe.
    BrowserExited(String),
    /// The page's renderer crashed or the tab went away.
    PageCrashed,
    /// An operation did not finish in time (`what` is `start`, `frame`, ...).
    Timeout {
        what: &'static str,
        after: Duration,
    },
    /// The page did not become ready within the load timeout.
    LoadTimeout,
    /// The page's seek function threw or rejected, or a seek step failed.
    SeekFailed(String),
    /// The page left itself after loading (URL of where it went).
    Navigated(String),
    /// The browser answered something unexpected or reported an error.
    Protocol(String),
    Io(io::Error),
    /// The platform cannot run html layers.
    Unsupported(String),
    /// The caller asked to stop (Ctrl-C).
    Cancelled,
}

impl fmt::Display for WebError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WebError::ChromeNotFound { tried } => {
                write!(f, "no Chrome found; tried:")?;
                for p in tried {
                    write!(f, "\n  {}", p.display())?;
                }
                write!(
                    f,
                    "\ninstall one with `{INSTALL_HINT}` or pass --chrome-path / set FASTFRAMES_CHROME"
                )
            }
            WebError::Launch(m) => write!(f, "could not start Chrome: {m}"),
            WebError::BrowserExited(m) => write!(f, "Chrome exited: {m}"),
            WebError::PageCrashed => write!(f, "the Chrome page crashed"),
            WebError::Timeout { what, after } => {
                write!(
                    f,
                    "Chrome {what} timed out after {:.1} s",
                    after.as_secs_f64()
                )
            }
            WebError::LoadTimeout => write!(f, "the page did not become ready in time"),
            WebError::SeekFailed(m) => write!(f, "seeking the page failed: {m}"),
            WebError::Navigated(u) => write!(f, "the page navigated away to {u}"),
            WebError::Protocol(m) => write!(f, "DevTools protocol error: {m}"),
            WebError::Io(e) => write!(f, "{e}"),
            WebError::Unsupported(m) => write!(f, "{m}"),
            WebError::Cancelled => write!(f, "interrupted"),
        }
    }
}

impl std::error::Error for WebError {}

impl From<io::Error> for WebError {
    fn from(e: io::Error) -> Self {
        WebError::Io(e)
    }
}

/// Time limits for browser operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Launch until the browser answers its first command.
    pub start: Duration,
    /// Navigation until the page is ready.
    pub load: Duration,
    /// Seek plus capture of one frame.
    pub frame: Duration,
    /// Graceful shutdown before the process group is killed.
    pub close: Duration,
}

impl Timeouts {
    /// The default limits multiplied by `scale` (which must be finite and > 0,
    /// else 1 is used).
    pub fn scaled(scale: f64) -> Timeouts {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale.min(1000.0)
        } else {
            1.0
        };
        let s = |secs: f64| Duration::from_secs_f64(secs * scale);
        Timeouts {
            start: s(20.0),
            load: s(30.0),
            frame: s(10.0),
            close: s(2.0),
        }
    }

    /// Limits scaled by a `FASTFRAMES_HTML_TIMEOUT_SCALE`-style string. The
    /// scale is meant for the page's limits (load and frame): it lengthens
    /// the browser's own limits (start and close) but never shortens them,
    /// so a short page limit cannot turn a slow Chrome start into a failure.
    pub fn from_scale_str(value: Option<&std::ffi::OsStr>) -> Timeouts {
        let scale = value
            .and_then(|v| v.to_str())
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(1.0);
        let page = Timeouts::scaled(scale);
        let browser = Timeouts::scaled(scale.max(1.0));
        Timeouts {
            start: browser.start,
            close: browser.close,
            ..page
        }
    }

    /// Limits scaled by env `FASTFRAMES_HTML_TIMEOUT_SCALE` (default 1).
    pub fn from_env() -> Timeouts {
        Timeouts::from_scale_str(std::env::var_os("FASTFRAMES_HTML_TIMEOUT_SCALE").as_deref())
    }
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts::scaled(1.0)
    }
}

/// Largest image `decode_png_premultiplied` accepts, in pixels per side.
const MAX_PNG_SIDE: u32 = 16384;

/// Decode a PNG into premultiplied RGBA8 rows (`width * height * 4` bytes).
pub fn decode_png_premultiplied(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), WebError> {
    let bad = |e: &dyn fmt::Display| WebError::Protocol(format!("invalid PNG: {e}"));
    let mut decoder =
        png::Decoder::new_with_limits(io::Cursor::new(png_bytes), png::Limits { bytes: 1 << 30 });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| bad(&e))?;
    let (w, h) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if w == 0 || h == 0 || w > MAX_PNG_SIDE || h > MAX_PNG_SIDE {
        return Err(WebError::Protocol(format!("invalid PNG size {w}x{h}")));
    }
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| WebError::Protocol("PNG too large".into()))?;
    let mut buf = vec![0u8; size];
    let frame = reader.next_frame(&mut buf).map_err(|e| bad(&e))?;
    let (color, _) = reader.output_color_type();
    let line = frame.line_size;
    let pixels = (w as usize) * (h as usize);
    let mut out = Vec::with_capacity(pixels * 4);
    for y in 0..h as usize {
        let row = &buf[y * line..y * line + line];
        for x in 0..w as usize {
            let (r, g, b, a) = match color {
                png::ColorType::Rgba => {
                    let p = &row[x * 4..x * 4 + 4];
                    (p[0], p[1], p[2], p[3])
                }
                png::ColorType::Rgb => {
                    let p = &row[x * 3..x * 3 + 3];
                    (p[0], p[1], p[2], 255)
                }
                png::ColorType::GrayscaleAlpha => {
                    let p = &row[x * 2..x * 2 + 2];
                    (p[0], p[0], p[0], p[1])
                }
                png::ColorType::Grayscale => (row[x], row[x], row[x], 255),
                png::ColorType::Indexed => {
                    return Err(WebError::Protocol("unexpanded indexed PNG".into()))
                }
            };
            let pm = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
            out.extend_from_slice(&[pm(r), pm(g), pm(b), a]);
        }
    }
    Ok((w, h, out))
}
