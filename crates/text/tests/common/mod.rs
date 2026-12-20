//! Font helpers shared by the text tests.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

/// The bytes of a font under `examples/short-9x16/fonts`.
pub fn example_font(file: &str) -> Arc<Vec<u8>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/short-9x16/fonts")
        .join(file);
    Arc::new(std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
}

/// The Latin test font.
pub fn latin() -> Arc<Vec<u8>> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fonts/FFTestLatin-Regular.otf");
    Arc::new(std::fs::read(path).expect("latin test font"))
}

/// The generated color font `FFTestEmoji-<name>.ttf`, or `None` with a printed note when
/// the file is missing.
pub fn emoji_font(name: &str) -> Option<Arc<Vec<u8>>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fonts")
        .join(format!("FFTestEmoji-{name}.ttf"));
    match std::fs::read(&path) {
        Ok(b) => Some(Arc::new(b)),
        Err(_) => {
            println!(
                "skipping {}: {} not available (run crates/text/tests/fonts/make_color_fonts.py)",
                std::thread::current().name().unwrap_or("test"),
                path.display()
            );
            None
        }
    }
}
