//! Font loading, shaping, line breaking and layout.
//!
//! The crate is pure computation (no filesystem, threads or clocks) and builds for
//! `wasm32-unknown-unknown`. Fonts are supplied as byte buffers; there is no system font
//! lookup and no implicit fallback.

mod font;
mod layout;
mod linebreak;
mod script;
mod shape;

pub use font::{FontDb, FontId, FontMetrics, OutlineSink};
pub use layout::{layout, Align, BreakMode, Glyph, Line, TextError, TextLayout, TextStyle};
