//! Paragraph embedding levels and visual reordering (Unicode Bidirectional Algorithm,
//! UAX #9), on top of `unicode-bidi`.

use std::ops::Range;

use unicode_bidi::{BidiClass, Level, ParagraphBidiInfo};

use crate::layout::Direction;

/// The embedding level of a paragraph: 0 left-to-right, 1 right-to-left. `Auto` takes
/// the direction of the first strong character (UAX #9 P2-P3), left-to-right if none.
pub(crate) fn paragraph_level(text: &str, dir: Direction) -> u8 {
    match dir {
        Direction::Ltr => 0,
        Direction::Rtl => 1,
        Direction::Auto => {
            if !needs_bidi(text) {
                return 0;
            }
            ParagraphBidiInfo::new(text, None).paragraph_level.number()
        }
    }
}

/// The resolved embedding level of every byte of the paragraph `text` (rules X1-I2),
/// with `base` as the paragraph level.
pub(crate) fn levels(text: &str, base: u8) -> Vec<u8> {
    if base == 0 && !needs_bidi(text) {
        return vec![0; text.len()];
    }
    let level = Level::new(base.min(1)).unwrap_or_else(|_| Level::ltr());
    ParagraphBidiInfo::new(text, Some(level))
        .levels
        .iter()
        .map(|l| l.number())
        .collect()
}

/// The runs of equal level of `levels[line]`, in visual order, after reversing every
/// sequence at or above each odd level (UAX #9 L2). The caller has already reset the
/// levels that L1 resets.
pub(crate) fn visual_runs(levels: &[u8], line: Range<usize>) -> Vec<(Range<usize>, u8)> {
    let mut runs: Vec<(Range<usize>, u8)> = Vec::new();
    for i in line {
        let level = levels[i];
        match runs.last_mut() {
            Some((r, l)) if *l == level && r.end == i => r.end = i + 1,
            _ => runs.push((i..i + 1, level)),
        }
    }
    let Some(max) = runs.iter().map(|r| r.1).max() else {
        return runs;
    };
    let min_odd = runs.iter().map(|r| r.1).min().unwrap_or(0) | 1;
    let mut level = max;
    while level >= min_odd {
        let mut i = 0;
        while i < runs.len() {
            if runs[i].1 < level {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < runs.len() && runs[j].1 >= level {
                j += 1;
            }
            runs[i..j].reverse();
            i = j;
        }
        level -= 1;
    }
    runs
}

/// Whether `text` has a character that can make any of it right-to-left: a strong
/// right-to-left letter, an Arabic number or an explicit embedding, override or isolate.
pub fn needs_bidi(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            unicode_bidi::bidi_class(c),
            BidiClass::R
                | BidiClass::AL
                | BidiClass::AN
                | BidiClass::RLE
                | BidiClass::RLO
                | BidiClass::RLI
                | BidiClass::FSI
                | BidiClass::LRE
                | BidiClass::LRO
                | BidiClass::LRI
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_takes_the_first_strong_character() {
        assert_eq!(paragraph_level("123 abc", Direction::Auto), 0);
        assert_eq!(paragraph_level("123 אבג abc", Direction::Auto), 1);
        assert_eq!(paragraph_level("123", Direction::Auto), 0);
        assert_eq!(paragraph_level("abc", Direction::Rtl), 1);
        assert_eq!(paragraph_level("אבג", Direction::Ltr), 0);
    }

    #[test]
    fn levels_are_per_byte() {
        let text = "ab אב";
        let l = levels(text, 0);
        assert_eq!(l.len(), text.len());
        assert_eq!(&l[..3], &[0, 0, 0]);
        assert!(l[3..].iter().all(|v| *v == 1));
        // Numbers inside right-to-left text are one level up.
        let l = levels("א 12", 1);
        assert_eq!(l, vec![1, 1, 1, 2, 2]);
    }

    #[test]
    fn visual_runs_reverse_odd_levels() {
        // L R R L in an LTR paragraph: the R run stays in place, reversed inside.
        let v = visual_runs(&[0, 1, 1, 0], 0..4);
        assert_eq!(v, vec![(0..1, 0), (1..3, 1), (3..4, 0)]);
        // R L L R in an RTL paragraph (levels 1 2 2 1): runs come right to left.
        let v = visual_runs(&[1, 2, 2, 1], 0..4);
        assert_eq!(v, vec![(3..4, 1), (1..3, 2), (0..1, 1)]);
        // A sub-range.
        let v = visual_runs(&[1, 1, 0, 1], 1..4);
        assert_eq!(v, vec![(1..2, 1), (2..3, 0), (3..4, 1)]);
        assert!(visual_runs(&[0], 0..0).is_empty());
    }
}
