use std::ops::Range;

use unicode_script::Script;
use unicode_segmentation::UnicodeSegmentation;

use crate::font::FontId;
use crate::layout::invisible;
use crate::script;

/// A shaped glyph, still in integer font units.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shaped {
    pub font: FontId,
    pub id: u16,
    /// Index of the grapheme cluster this glyph belongs to.
    pub grapheme: usize,
    pub advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
}

/// Which ligature features a run turns off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Joining {
    /// The font's defaults.
    All,
    /// `liga` and `clig` off (letter-spaced text).
    Spaced,
    /// `liga`, `clig`, `dlig` and `calt` off (`ligatures: false`). Required ligatures
    /// (`rlig`), joining forms and composition (`ccmp`) stay on.
    None,
}

/// One grapheme cluster as the shaper sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pick {
    /// Start of the cluster in the paragraph text.
    pub start: usize,
    pub font: FontId,
    /// Index of the run the cluster belongs to.
    pub run: usize,
    /// Bidi embedding level.
    pub level: u8,
    pub script: Script,
    /// The cluster is only invisible format characters (bidi controls, marks and
    /// zero-width spaces, not joiners): it continues whatever segment it falls in
    /// and is shaped with that segment's font.
    pub transparent: bool,
}

/// Clusters of context the shaper sees on each side of a segment (it keeps at most
/// five characters).
const CONTEXT_CHARS: usize = 5;

/// What of a grapheme cluster matters as shaping context: its first character and
/// any zero-width joiner or non-joiner. Clusters of invisible format characters are
/// left out of the context.
fn context_chars(cluster: &str) -> String {
    cluster
        .chars()
        .enumerate()
        .filter(|(i, c)| *i == 0 || matches!(c, '\u{200C}' | '\u{200D}'))
        .map(|(_, c)| c)
        .collect()
}

/// Shapes `text[range]` with explicit direction and script. Glyphs come in the shaper's
/// visual order (right to left for `rtl`); `grapheme` holds the source byte (in `text`)
/// of each glyph's cluster and `font` is left for the caller to set. The bases of up
/// to five clusters on each side are passed as context, so joining continues across
/// segments.
pub(crate) fn shape_run(
    face: &rustybuzz::Face,
    text: &str,
    range: Range<usize>,
    rtl: bool,
    script: Script,
    features: &[rustybuzz::Feature],
) -> Option<Vec<Shaped>> {
    let mut buf = rustybuzz::UnicodeBuffer::new();
    // The shaper lets isolate controls stop Arabic joining; inside one segment they
    // change no levels, so they are shaped as word joiners (as long in UTF-8, so
    // cluster offsets stay), which draw nothing and are transparent to joining.
    let seg: String = text[range.clone()]
        .chars()
        .map(|c| match c {
            '\u{2066}'..='\u{2069}' => '\u{2060}',
            c => c,
        })
        .collect();
    buf.push_str(&seg);
    // Context counts clusters, not characters: of each cluster only its base and
    // any joiners are passed, so marks never push a neighbouring letter out of
    // the shaper's few characters of context.
    let pre: Vec<String> = text[..range.start]
        .graphemes(true)
        .rev()
        .filter(|g| !g.chars().all(invisible))
        .take(CONTEXT_CHARS)
        .map(context_chars)
        .collect();
    buf.set_pre_context(&pre.into_iter().rev().collect::<String>());
    let post: String = text[range.end..]
        .graphemes(true)
        .filter(|g| !g.chars().all(invisible))
        .take(CONTEXT_CHARS)
        .map(context_chars)
        .collect();
    buf.set_post_context(&post);
    buf.set_direction(if rtl {
        rustybuzz::Direction::RightToLeft
    } else {
        rustybuzz::Direction::LeftToRight
    });
    if let Some(s) = script::buzz_script(script) {
        buf.set_script(s);
    }
    buf.guess_segment_properties();
    let glyphs = guarded(|| rustybuzz::shape(face, features, buf))?;
    Some(
        glyphs
            .glyph_infos()
            .iter()
            .zip(glyphs.glyph_positions())
            .map(|(info, pos)| Shaped {
                font: FontId(0),
                id: info.glyph_id as u16,
                grapheme: range.start + info.cluster as usize,
                advance: pos.x_advance,
                x_offset: pos.x_offset,
                y_offset: pos.y_offset,
            })
            .collect(),
    )
}

std::thread_local! {
    /// Set while this thread shapes under [`guarded`].
    static SHAPING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this thread is shaping text with a guard against a font whose
/// layout tables make the shaper panic: such a panic is reported as an
/// invalid font, not as a crash, so a panic hook can stay quiet about it.
pub fn shaping_panic_is_handled() -> bool {
    SHAPING.with(|s| s.get())
}

/// Runs the shaper, or `None` if it panics. The shaper keeps no state
/// between calls (its plan and buffers are built and dropped inside `f`), so
/// nothing is left half updated. Where panics abort (WebAssembly) this is a
/// plain call.
fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    let was = SHAPING.with(|s| s.replace(true));
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok();
    SHAPING.with(|s| s.set(was));
    out
}

/// Shapes a paragraph. `picks` holds one entry per grapheme cluster, in logical order.
/// `style(run)` gives what of a run matters to shaping: its size (as bits) and which
/// ligatures it may form. Consecutive clusters with the same font, shaping style, bidi
/// level and script are shaped together, so kerning and ligatures continue across runs
/// that differ only in paint (fill, decorations); a glyph belongs to the cluster of its
/// first character. A cluster that starts with a regional indicator starts a new
/// segment.
///
/// The result is in logical order: glyphs of cluster `i` come before those of cluster
/// `i + 1`. Inside a right-to-left cluster the glyphs are in reverse visual order, so
/// they are placed by walking them backwards.
///
/// `Err` holds a font whose tables made the shaper fail.
pub(crate) fn shape(
    faces: &[Option<rustybuzz::Face>],
    text: &str,
    picks: &[Pick],
    style: impl Fn(usize) -> (u32, Joining),
) -> Result<Vec<Shaped>, FontId> {
    let off = |tags: &[&str]| -> Vec<rustybuzz::Feature> {
        tags.iter()
            .map(|t| {
                rustybuzz::Feature::new(
                    rustybuzz::ttf_parser::Tag::from_bytes_lossy(t.as_bytes()),
                    0,
                    ..,
                )
            })
            .collect()
    };
    let spaced = off(&["liga", "clig"]);
    let none = off(&["liga", "clig", "dlig", "calt"]);
    // Regional indicators pair up from the start of a run of them, and each
    // pair is a cluster; shaping stops before every such cluster so a font's
    // flag ligature cannot join the second letter of one pair with the first
    // of the next.
    let flag_start = |k: usize| {
        text.get(picks[k].start..)
            .and_then(|t| t.chars().next())
            .is_some_and(|c| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c))
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < picks.len() {
        // The segment takes its font, level, script and style from its first
        // visible cluster; invisible format characters never cut it.
        let p = picks[i..]
            .iter()
            .find(|q| !q.transparent)
            .copied()
            .unwrap_or(picks[i]);
        let key = style(p.run);
        let mut j = i;
        while j < picks.len()
            && (picks[j].transparent
                || (picks[j].font == p.font
                    && picks[j].level == p.level
                    && picks[j].script == p.script
                    && style(picks[j].run) == key
                    && (j == i || !flag_start(j))))
        {
            j += 1;
        }
        let features: &[rustybuzz::Feature] = match key.1 {
            Joining::All => &[],
            Joining::Spaced => &spaced,
            Joining::None => &none,
        };
        let end = if j < picks.len() {
            picks[j].start
        } else {
            text.len()
        };
        let rtl = p.level % 2 == 1;
        if let Some(face) = faces[p.font.0 as usize].as_ref() {
            let start = picks[i].start;
            let mut glyphs =
                shape_run(face, text, start..end, rtl, p.script, features).ok_or(p.font)?;
            if rtl {
                glyphs.reverse();
            }
            let from = out.len();
            for mut g in glyphs {
                let byte = g.grapheme;
                g.grapheme = picks[i..j].partition_point(|c| c.start <= byte) + i - 1;
                g.font = p.font;
                out.push(g);
            }
            // Keep the glyphs of each cluster together even if a font's rules
            // produce clusters out of order (stable: the order inside a cluster stays).
            out[from..].sort_by_key(|g| g.grapheme);
        }
        i = j;
    }
    Ok(out)
}
