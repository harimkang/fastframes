//! Font loading, shaping, line breaking and layout.
//!
//! The crate is pure computation (no filesystem, threads or clocks) and builds for
//! `wasm32-unknown-unknown`. Fonts are supplied as byte buffers; there is no system font
//! lookup and no implicit fallback.

#![forbid(unsafe_code)]

mod bidi;
mod color;
mod font;
mod layout;
mod linebreak;
mod script;
mod shape;

pub use bidi::needs_bidi;
pub use color::{
    BitmapGlyph, BitmapHeader, ColorKind, ColorProblem, ColrComposite, ColrPaint, ColrSink,
    Complexity, Decorations, Extend, Stop, COLR_MAX_OPERATIONS, COLR_MAX_STOPS, MAX_BITMAP_SIDE,
};
pub use font::{FontDb, FontId, FontMetrics, OutlineSink};
pub use layout::{
    layout, layout_runs, layout_runs_with, Align, BreakMode, Direction, Glyph, Line, ParaStyle,
    Refuse, Run, RunStyle, TextError, TextLayout, TextStyle, TextWarning,
};
pub use shape::shaping_panic_is_handled;
