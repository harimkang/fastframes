use unicode_script::{Script, UnicodeScript};

/// Scripts that need right-to-left handling or complex shaping, which this engine does not
/// implement. Text containing them is rejected instead of being rendered incorrectly.
fn is_unsupported(s: Script) -> bool {
    matches!(
        s,
        Script::Arabic
            | Script::Hebrew
            | Script::Syriac
            | Script::Thaana
            | Script::Nko
            | Script::Devanagari
            | Script::Bengali
            | Script::Gurmukhi
            | Script::Gujarati
            | Script::Oriya
            | Script::Tamil
            | Script::Telugu
            | Script::Kannada
            | Script::Malayalam
            | Script::Sinhala
            | Script::Thai
            | Script::Lao
            | Script::Tibetan
            | Script::Myanmar
            | Script::Khmer
            | Script::Mongolian
    )
}

/// Returns the first unsupported script in `text` and every char of that script
/// (deduplicated, in order of appearance).
pub(crate) fn find_unsupported(text: &str) -> Option<(String, Vec<char>)> {
    let first = text
        .chars()
        .map(|c| c.script())
        .find(|s| is_unsupported(*s))?;
    let mut chars = Vec::new();
    for c in text.chars() {
        if c.script() == first && !chars.contains(&c) {
            chars.push(c);
        }
    }
    Some((first.full_name().to_string(), chars))
}
