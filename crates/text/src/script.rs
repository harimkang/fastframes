use rustybuzz::ttf_parser::{self, Tag};
use unicode_script::{Script, UnicodeScript};

/// Scripts this engine cannot lay out (vertical scripts). Text containing them is
/// rejected instead of being rendered incorrectly.
fn is_unsupported(s: Script) -> bool {
    matches!(s, Script::Mongolian | Script::Phags_Pa)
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

/// Whether characters of `s` take their script from their neighbours.
pub(crate) fn is_neutral(s: Script) -> bool {
    matches!(s, Script::Common | Script::Inherited | Script::Unknown)
}

/// The script of each item of `items` (each given by the script of its characters,
/// first non-neutral wins): neutral items take the script of the item before them, and
/// leading neutral items the script of the first item that has one.
pub(crate) fn itemize(items: impl Iterator<Item = Script>) -> Vec<Script> {
    let mut out: Vec<Script> = items.collect();
    let first = out.iter().copied().find(|s| !is_neutral(*s));
    let mut current = first.unwrap_or(Script::Common);
    for s in &mut out {
        if is_neutral(*s) {
            *s = current;
        } else {
            current = *s;
        }
    }
    out
}

/// The script of a grapheme cluster: that of its first character with a script of
/// its own, else `Common`.
pub(crate) fn cluster_script(cluster: &str) -> Script {
    cluster
        .chars()
        .map(|c| c.script())
        .find(|s| !is_neutral(*s))
        .unwrap_or(Script::Common)
}

/// Scripts whose letters join within a word, so letter spacing would break them.
pub(crate) fn is_cursive(script: Script) -> bool {
    matches!(
        script,
        Script::Arabic
            | Script::Syriac
            | Script::Nko
            | Script::Mandaic
            | Script::Adlam
            | Script::Hanifi_Rohingya
            | Script::Manichaean
            | Script::Psalter_Pahlavi
            | Script::Sogdian
            | Script::Old_Uyghur
            | Script::Mongolian
            | Script::Phags_Pa
    )
}

/// The OpenType script tags a font may use for `script`, for the scripts that cannot be
/// shown correctly without the font's own shaping rules; `None` for any other script.
fn complex_tags(script: Script) -> Option<&'static [&'static [u8; 4]]> {
    Some(match script {
        Script::Arabic => &[b"arab"],
        Script::Syriac => &[b"syrc"],
        Script::Nko => &[b"nko "],
        Script::Devanagari => &[b"dev2", b"deva"],
        Script::Bengali => &[b"bng2", b"beng"],
        Script::Gurmukhi => &[b"gur2", b"guru"],
        Script::Gujarati => &[b"gjr2", b"gujr"],
        Script::Oriya => &[b"ory2", b"orya"],
        Script::Tamil => &[b"tml2", b"taml"],
        Script::Telugu => &[b"tel2", b"telu"],
        Script::Kannada => &[b"knd2", b"knda"],
        Script::Malayalam => &[b"mlm2", b"mlym"],
        Script::Sinhala => &[b"sinh"],
        Script::Myanmar => &[b"mym2", b"mymr"],
        Script::Khmer => &[b"khmr"],
        Script::Tibetan => &[b"tibt"],
        _ => return None,
    })
}

/// Whether `script` needs the font's shaping rules and the font's `GSUB` table has no
/// script record for it, so its text would be shown without joining or reordering.
pub(crate) fn lacks_script(face: &ttf_parser::Face, script: Script) -> bool {
    let Some(tags) = complex_tags(script) else {
        return false;
    };
    let Some(gsub) = face.tables().gsub else {
        return true;
    };
    !tags
        .iter()
        .any(|t| gsub.scripts.find(Tag::from_bytes(t)).is_some())
}

/// The shaper's script for `script`, from its ISO 15924 code.
pub(crate) fn buzz_script(script: Script) -> Option<rustybuzz::Script> {
    if is_neutral(script) {
        return None;
    }
    let code = script.short_name().as_bytes();
    let tag: [u8; 4] = code.try_into().ok()?;
    rustybuzz::Script::from_iso15924_tag(Tag::from_bytes(&tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_items_join_the_item_before() {
        use Script::*;
        let s = itemize([Common, Latin, Common, Hebrew, Inherited, Common].into_iter());
        assert_eq!(s, vec![Latin, Latin, Latin, Hebrew, Hebrew, Hebrew]);
        assert_eq!(itemize([Common].into_iter()), vec![Common]);
    }

    #[test]
    fn shaper_scripts_come_from_iso_codes() {
        assert_eq!(buzz_script(Script::Arabic), Some(rustybuzz::script::ARABIC));
        assert_eq!(buzz_script(Script::Common), None);
    }

    #[test]
    fn only_vertical_scripts_are_unsupported() {
        assert!(find_unsupported("مرحبا สวัสดี क्षि").is_none());
        assert_eq!(find_unsupported("ᠮᠣᠩ").unwrap().0, "Mongolian");
    }
}
