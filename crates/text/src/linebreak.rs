use unicode_linebreak::{linebreaks, BreakOpportunity};

use crate::layout::BreakMode;

/// Byte offsets (strictly inside `text`) where a line may end, per the break mode.
///
/// `Char` accepts every UAX #14 opportunity. `Word` additionally requires that the character
/// before the break is whitespace or a hyphen, so runs of Hangul, Kana or Han stay together.
pub(crate) fn opportunities(text: &str, mode: BreakMode) -> Vec<usize> {
    let mut out = Vec::new();
    for (idx, kind) in linebreaks(text) {
        if idx == 0 || idx >= text.len() || kind != BreakOpportunity::Allowed {
            continue;
        }
        if mode == BreakMode::Word {
            let prev = text[..idx].chars().next_back();
            let ok = matches!(prev, Some(c) if c.is_whitespace() || c == '-' || c == '\u{2010}');
            if !ok {
                continue;
            }
        }
        out.push(idx);
    }
    out
}
