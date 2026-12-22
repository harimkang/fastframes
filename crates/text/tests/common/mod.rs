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
            if std::env::var_os("FASTFRAMES_REQUIRE_ALL").is_some_and(|v| v == "1") {
                panic!(
                    "{} is missing, and FASTFRAMES_REQUIRE_ALL=1 requires it",
                    path.display()
                );
            }
            println!(
                "skipping {}: {} not available (run crates/text/tests/fonts/make_color_fonts.py)",
                std::thread::current().name().unwrap_or("test"),
                path.display()
            );
            None
        }
    }
}

/// The Noto Sans subset `NotoSans<script>-subset.ttf` (Arabic, Hebrew, Devanagari or
/// Thai), or `None` with a printed note when the file is missing.
pub fn script_font(script: &str) -> Option<Arc<Vec<u8>>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fonts")
        .join(format!("NotoSans{script}-subset.ttf"));
    match std::fs::read(&path) {
        Ok(b) => Some(Arc::new(b)),
        Err(_) => {
            if std::env::var_os("FASTFRAMES_REQUIRE_ALL").is_some_and(|v| v == "1") {
                panic!(
                    "{} is missing, and FASTFRAMES_REQUIRE_ALL=1 requires it",
                    path.display()
                );
            }
            println!(
                "skipping {}: {} not available (see crates/text/tests/fonts/README.md)",
                std::thread::current().name().unwrap_or("test"),
                path.display()
            );
            None
        }
    }
}

/// `data` with its `GSUB` table renamed (keeping the table directory sorted), so the
/// font has no substitution rules at all.
pub fn without_gsub(data: &[u8]) -> Arc<Vec<u8>> {
    let mut out = data.to_vec();
    let tables = u16::from_be_bytes([out[4], out[5]]) as usize;
    for i in 0..tables {
        let at = 12 + 16 * i;
        if &out[at..at + 4] == b"GSUB" {
            out[at..at + 4].copy_from_slice(b"GSUA");
        }
    }
    Arc::new(out)
}
