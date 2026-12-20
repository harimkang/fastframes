//! Components embedded in the library. Names start with `std/`.

const LOWER_THIRD_1: &str = include_str!("../std/lower-third@1.ffc.json");

/// The source of an embedded component, if there is one.
pub fn embedded(name: &str, revision: u32) -> Option<&'static str> {
    match (name, revision) {
        ("std/lower-third", 1) => Some(LOWER_THIRD_1),
        _ => None,
    }
}

/// Every embedded component as `(name, revision)`.
pub fn list() -> &'static [(&'static str, u32)] {
    &[("std/lower-third", 1)]
}
