//! Lowering of text and captions: shared text properties, stagger and cues.

use crate::diag::Severity;
use crate::model::{
    Align, Background, BackgroundMode, BreakMode, Cues, FontSpec, Overflow, Span, SpanSize,
    Stagger, TextDirection, TextNode, TextProps, TextTransform, VAlign,
};
use crate::scene::{SBackground, SCue, SSpan, SStagger, SText, STextProps, SWord};
use crate::time::Ticks;

use super::anim::{Lowering, Target};
use super::flatten::Entry;
use super::lower::Lower;

impl Lower<'_> {
    pub(super) fn text_props(&mut self, e: &Entry, p: &TextProps) -> STextProps {
        let (font, mut fallback, list) = match &p.font {
            FontSpec::One(name) => (name.clone(), Vec::new(), false),
            FontSpec::List(names) => match names.split_first() {
                Some((first, rest)) => (first.clone(), rest.to_vec(), true),
                None => {
                    self.err(
                        e,
                        "invalid_value",
                        "/font",
                        format!("`font` of \"{}\" is an empty list", e.id),
                        "Name at least one font declared in `assets.fonts`.",
                    );
                    (String::new(), Vec::new(), true)
                }
            },
        };
        if list && p.fallback.is_some() {
            self.err(
                e,
                "font_fallback_conflict",
                "/fallback",
                format!(
                    "\"{}\" gives fallbacks twice: `font` is a list and `fallback` is set",
                    e.id
                ),
                "Move the `fallback` fonts to the end of the `font` list and remove `fallback`.",
            );
        }
        if !list {
            fallback = p.fallback.clone().unwrap_or_default();
        }
        if !font.is_empty() {
            let field = if list { "/font/0" } else { "/font" };
            self.check_font(e, field, &font, "font");
        }
        for (k, name) in fallback.iter().enumerate() {
            let (field, what) = if list {
                (format!("/font/{}", k + 1), "font")
            } else {
                (format!("/fallback/{k}"), "fallback font")
            };
            self.check_font(e, &field, name, what);
        }
        let size = self.positive(e, "/size", p.size, "size");
        let min_size = p.min_size.map(|m| {
            let m = self.positive(e, "/min_size", m, "min_size");
            if f64::from(m) > p.size {
                self.err(
                    e,
                    "invalid_value",
                    "/min_size",
                    format!(
                        "`min_size` ({m}) of \"{}\" is larger than `size` ({})",
                        e.id, p.size
                    ),
                    "Use a `min_size` that is at most `size`.",
                );
            }
            m
        });
        STextProps {
            font,
            fallback,
            size,
            fill: match &p.fill {
                Some(c) => self.color(e, "/fill", c),
                None => [255, 255, 255, 255],
            },
            align: p.align.unwrap_or(Align::Left),
            valign: p.valign.unwrap_or(VAlign::Top),
            line_height: p
                .line_height
                .map_or(1.2, |v| self.positive(e, "/line_height", v, "line_height")),
            letter_spacing: p.letter_spacing.map_or(0.0, |v| {
                self.spacing(e, "/letter_spacing", v, size, "letter_spacing")
            }),
            ligatures: p.ligatures.unwrap_or(true),
            break_mode: p.break_.unwrap_or(BreakMode::Word),
            overflow: p.overflow.unwrap_or(Overflow::Error),
            min_size,
            stroke: self.opt_text_stroke(e, &p.stroke),
            shadow: self.opt_shadow(e, &p.shadow),
            background: p.background.as_ref().map(|b| self.background(e, b)),
            underline: p.underline.unwrap_or(false),
            strike: p.strike.unwrap_or(false),
            highlight: p.highlight.as_ref().map(|c| self.color(e, "/highlight", c)),
            text_transform: p.text_transform.unwrap_or(TextTransform::None),
            direction: p.direction.unwrap_or(TextDirection::Auto),
        }
    }

    /// Reports `name` at `field` when it is not a declared font.
    fn check_font(&mut self, e: &Entry, field: &str, name: &str, what: &str) {
        if self.fonts.contains_key(name) {
            return;
        }
        let declared = if self.fonts.is_empty() {
            "none declared".to_string()
        } else {
            self.fonts.keys().cloned().collect::<Vec<_>>().join(", ")
        };
        let next = if what == "font" {
            "Declare the font in `assets.fonts` or use a declared name."
        } else {
            "Declare the font in `assets.fonts` or remove it."
        };
        self.err(
            e,
            "unknown_font",
            field,
            format!("{what} \"{name}\" is not declared in assets.fonts ({declared})"),
            next,
        );
    }

    /// Lowers a `text` node: its spans (one for `text`) resolved against the node,
    /// with the text transform applied.
    pub(super) fn text_node(&mut self, e: &Entry, n: &TextNode, duration: Option<Ticks>) -> SText {
        let props = self.text_props(e, &n.props);
        let mut spans = Vec::new();
        match (&n.text, &n.spans) {
            (Some(_), Some(_)) => self.err(
                e,
                "text_and_spans",
                "/spans",
                format!("text \"{}\" has both `text` and `spans`", e.id),
                "Keep one of them: `text` for plain text, `spans` for styled pieces.",
            ),
            (None, None) => self.err(
                e,
                "missing_field",
                "",
                "missing required field \"text\" (or \"spans\")".to_string(),
                "Add \"text\", or \"spans\" for styled pieces of text.",
            ),
            _ => {}
        }
        let mut prev: Option<char> = None;
        if let Some(text) = &n.text {
            let text = transform_text(text, props.text_transform, &mut prev);
            spans.push(SSpan {
                text,
                fill: props.fill,
                inherits_fill: true,
                fonts: std::iter::once(props.font.clone())
                    .chain(props.fallback.iter().cloned())
                    .collect(),
                size: props.size,
                underline: props.underline,
                strike: props.strike,
                highlight: props.highlight,
                letter_spacing: props.letter_spacing,
                ligatures: props.ligatures,
            });
        } else {
            for (k, span) in n.spans.iter().flatten().enumerate() {
                let s = self.span(e, k, span, &props, &mut prev);
                spans.push(s);
            }
        }
        SText {
            text: spans.iter().map(|s| s.text.as_str()).collect(),
            spans,
            has_spans: n.text.is_none(),
            props,
            stagger: n.stagger.as_ref().map(|s| self.stagger(e, s, duration)),
        }
    }

    fn span(
        &mut self,
        e: &Entry,
        k: usize,
        span: &Span,
        props: &STextProps,
        prev: &mut Option<char>,
    ) -> SSpan {
        let at = format!("/spans/{k}");
        let fonts = match &span.font {
            None => std::iter::once(props.font.clone())
                .chain(props.fallback.iter().cloned())
                .collect(),
            // A single name keeps the node's fallbacks.
            Some(FontSpec::One(name)) => {
                self.check_font(e, &format!("{at}/font"), name, "font");
                std::iter::once(name.clone())
                    .chain(props.fallback.iter().cloned())
                    .collect()
            }
            Some(FontSpec::List(names)) => {
                if names.is_empty() {
                    self.err(
                        e,
                        "invalid_value",
                        &format!("{at}/font"),
                        format!("`font` of span {k} of \"{}\" is an empty list", e.id),
                        "Name at least one font declared in `assets.fonts`, or remove `font` to use the node's.",
                    );
                }
                for (j, name) in names.iter().enumerate() {
                    self.check_font(e, &format!("{at}/font/{j}"), name, "font");
                }
                names.clone()
            }
        };
        let size = match &span.size {
            None => props.size,
            Some(SpanSize::Px(v)) => self.positive(e, &format!("{at}/size"), *v, "span size"),
            Some(SpanSize::Scale(s)) => match parse_scale(s) {
                Some(k) if k > 0.0 => (k * f64::from(props.size)) as f32,
                _ => {
                    self.err(
                        e,
                        "invalid_value",
                        &format!("{at}/size"),
                        format!(
                            "`size` of span {k} of \"{}\" must be pixels or a positive multiple of the node size like \"1.5x\", got \"{s}\"",
                            e.id
                        ),
                        "Write a number of pixels, or a multiplier such as \"0.5x\" or \"2x\".",
                    );
                    props.size
                }
            },
        };
        SSpan {
            text: transform_text(&span.text, props.text_transform, prev),
            fill: match &span.fill {
                Some(c) => self.color(e, &format!("{at}/fill"), c),
                None => props.fill,
            },
            inherits_fill: span.fill.is_none(),
            fonts,
            size,
            underline: span.underline.unwrap_or(props.underline),
            strike: span.strike.unwrap_or(props.strike),
            highlight: match &span.highlight {
                Some(c) => Some(self.color(e, &format!("{at}/highlight"), c)),
                None => props.highlight,
            },
            letter_spacing: match span.letter_spacing {
                Some(v) => self.spacing(
                    e,
                    &format!("{at}/letter_spacing"),
                    v,
                    size,
                    "span letter_spacing",
                ),
                None => {
                    // The node's value, against the span's own size (once
                    // the node's value is in range for the node).
                    let v = f64::from(props.letter_spacing);
                    if in_range(v, props.size) && !in_range(v, size) {
                        self.spacing(
                            e,
                            &format!("{at}/size"),
                            v,
                            size,
                            &format!("letter_spacing (the node's) of span {k}"),
                        );
                    }
                    props.letter_spacing
                }
            },
            ligatures: span.ligatures.unwrap_or(props.ligatures),
        }
    }

    /// A `letter_spacing` of text at `size` px: from minus half the size
    /// (characters overlap by half an em at most) to 10 times the size.
    fn spacing(&mut self, e: &Entry, field: &str, v: f64, size: f32, what: &str) -> f32 {
        let (lo, hi) = spacing_range(size);
        if !in_range(v, size) {
            self.err(
                e,
                "invalid_value",
                field,
                format!(
                    "{what} of \"{}\" must be from {} to {} px (minus half to 10 times the size of {} px), got {}",
                    e.id,
                    super::compact(lo),
                    super::compact(hi),
                    super::compact(f64::from(size)),
                    super::compact(v)
                ),
                &format!(
                    "Use a value from {} to {}.",
                    super::compact(lo),
                    super::compact(hi)
                ),
            );
        }
        v as f32
    }

    fn background(&mut self, e: &Entry, b: &Background) -> SBackground {
        SBackground {
            fill: self.fill(e, "/background/fill", &b.fill),
            padding: b.padding.map_or(0.0, |v| {
                self.non_negative(e, "/background/padding", v, "padding")
            }),
            radius: b.radius.map_or(0.0, |v| {
                self.non_negative(e, "/background/radius", v, "radius")
            }),
            mode: b.mode.unwrap_or(BackgroundMode::Block),
        }
    }

    pub(super) fn stagger(&mut self, e: &Entry, s: &Stagger, duration: Option<Ticks>) -> SStagger {
        let each = if s.each.is_finite() && s.each >= 0.0 {
            super::ticks(s.each)
        } else {
            self.err(
                e,
                "invalid_value",
                "/stagger/each",
                format!(
                    "`stagger.each` of \"{}\" must not be negative, got {}",
                    e.id, s.each
                ),
                "Use zero or a positive number of seconds.",
            );
            Ticks(0)
        };
        let anims = match duration {
            Some(duration) => Lowering {
                entry: e,
                base: "/stagger/animate".to_string(),
                duration,
                fps: self.fps,
                target: Target::Stagger,
            }
            .lower(&s.animate, self.diags),
            None => Vec::new(),
        };
        SStagger {
            unit: s.unit,
            each,
            anims,
        }
    }

    pub(super) fn cues(
        &mut self,
        e: &Entry,
        source: &Cues,
        duration: Option<Ticks>,
        tt: TextTransform,
    ) -> Vec<SCue> {
        let from_file = matches!(source, Cues::File(_));
        let eps = 1e-9;
        let mut out = Vec::with_capacity(e.cues.len());
        let mut prev_end = 0.0f64;
        let mut warned = false;
        for (k, c) in e.cues.iter().enumerate() {
            let at = if from_file {
                "/cues/src".to_string()
            } else {
                format!("/cues/{k}")
            };
            let bad = |this: &mut Self, field: &str, message: String, next: &str| {
                this.err(e, "invalid_cues", &format!("{at}{field}"), message, next);
            };
            if !(c.start.is_finite() && c.end.is_finite() && c.start >= 0.0 && c.end > c.start) {
                bad(
                    self,
                    "",
                    format!(
                        "cue {k} (\"{}\") must have 0 <= start < end, got {}..{}",
                        c.text, c.start, c.end
                    ),
                    "Fix the cue times.",
                );
                continue;
            }
            if c.start + eps < prev_end {
                bad(
                    self,
                    "",
                    format!(
                        "cue {k} (\"{}\") starts at {} s, before the previous cue ends at {prev_end} s",
                        c.text, c.start
                    ),
                    "Sort cues by time and keep them from overlapping.",
                );
            }
            prev_end = prev_end.max(c.end);
            let mut words = Vec::new();
            let mut word_end = c.start;
            for (j, w) in c.words.iter().flatten().enumerate() {
                let inside = w.start.is_finite()
                    && w.end.is_finite()
                    && w.end > w.start
                    && w.start + eps >= c.start
                    && w.end <= c.end + eps;
                if !inside {
                    bad(
                        self,
                        "",
                        format!(
                            "word {j} (\"{}\") of cue {k} runs {}..{} s, outside its cue ({}..{} s)",
                            w.text, w.start, w.end, c.start, c.end
                        ),
                        "Keep each word inside its cue with start < end.",
                    );
                } else if w.start + eps < word_end {
                    bad(
                        self,
                        "",
                        format!(
                            "word {j} (\"{}\") of cue {k} overlaps the previous word",
                            w.text
                        ),
                        "Sort words by time and keep them from overlapping.",
                    );
                }
                word_end = word_end.max(w.end);
                words.push(SWord {
                    text: w.text.clone(),
                    start: super::ticks(w.start),
                    end: super::ticks(w.end),
                });
            }
            // The renderer matches words to the whitespace-separated words of
            // the cue text by index, so the two lists must agree.
            if !words.is_empty() {
                let tokens: Vec<&str> = c.text.split_whitespace().collect();
                let same = tokens.len() == words.len()
                    && tokens.iter().zip(&words).all(|(t, w)| *t == w.text);
                if !same {
                    self.err(
                        e,
                        "caption_words_mismatch",
                        &at,
                        format!(
                            "the words of cue {k} ({}) do not match its text \"{}\" split at whitespace",
                            words
                                .iter()
                                .map(|w| format!("\"{}\"", w.text))
                                .collect::<Vec<_>>()
                                .join(", "),
                            c.text
                        ),
                        "Make `words` list the whitespace-separated words of `text`, in order, with the same spelling.",
                    );
                }
            }
            if !warned && duration.is_some_and(|d| super::ticks(c.end) > d) {
                warned = true;
                let mut d = e.error(
                    "cue_outside_node",
                    &at,
                    format!(
                        "cue {k} of \"{}\" ends at {} s, after the node ({:.3} s); the rest will not show",
                        e.id,
                        c.end,
                        duration.map_or(0.0, Ticks::seconds)
                    ),
                    "Lengthen the captions node or trim the cues.",
                );
                d.severity = Severity::Warning;
                self.diags.push(d);
            }
            // Word by word, so the words still match the cue's words by index.
            let text = transform_words(&c.text, tt);
            for w in &mut words {
                w.text = transform_text(&w.text, tt, &mut None);
            }
            out.push(SCue {
                text,
                start: super::ticks(c.start),
                end: super::ticks(c.end),
                words,
            });
        }
        out
    }
}

/// `"1.5x"` -> 1.5: digits, an optional fraction, then `x`.
fn parse_scale(s: &str) -> Option<f64> {
    let num = s.strip_suffix('x')?;
    let (int, frac) = match num.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (num, None),
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || !frac.is_none_or(digits) {
        return None;
    }
    num.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Applies `t` to `s`. `prev` is the character before `s` (`None` at the start of
/// the text) and is updated to the last character of `s`.
pub(crate) fn transform_text(s: &str, t: TextTransform, prev: &mut Option<char>) -> String {
    let out = match t {
        TextTransform::None => s.to_string(),
        TextTransform::Uppercase => s.to_uppercase(),
        TextTransform::Lowercase => s.to_lowercase(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(s.len());
            let mut p = *prev;
            for c in s.chars() {
                if invisible(c) {
                    out.push(c);
                    continue;
                }
                if p.is_none_or(char::is_whitespace) {
                    out.extend(c.to_uppercase());
                } else {
                    out.push(c);
                }
                p = Some(c);
            }
            out
        }
    };
    if let Some(c) = s.chars().rev().find(|c| !invisible(*c)) {
        *prev = Some(c);
    }
    out
}

/// Format characters that draw nothing (bidi controls and marks, the zero-width
/// space, the word joiner, the byte order mark): they neither start nor end a word.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Applies `t` to every whitespace-separated word of `s` on its own, keeping the
/// whitespace as it is.
fn transform_words(s: &str, t: TextTransform) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word = String::new();
    for c in s.chars() {
        if c.is_whitespace() {
            out.push_str(&transform_text(&word, t, &mut None));
            word.clear();
            out.push(c);
        } else {
            word.push(c);
        }
    }
    out.push_str(&transform_text(&word, t, &mut None));
    out
}

/// The `letter_spacing` allowed for text at `size` px: minus half the size
/// to 10 times the size.
fn spacing_range(size: f32) -> (f64, f64) {
    (-0.5 * f64::from(size), 10.0 * f64::from(size))
}

fn in_range(v: f64, size: f32) -> bool {
    let (lo, hi) = spacing_range(size);
    v.is_finite() && (lo..=hi).contains(&v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitalize_sees_words_through_invisible_controls() {
        let mut prev = None;
        let out = transform_text(
            "\u{2066}hello \u{2067}world\u{2069} foo",
            TextTransform::Capitalize,
            &mut prev,
        );
        assert_eq!(out, "\u{2066}Hello \u{2067}World\u{2069} Foo");
        // The control at the end is not the character before the next span.
        assert_eq!(prev, Some('o'));
        let mut prev = None;
        let out = transform_text(
            "one\u{200E}two \u{200F}three",
            TextTransform::Capitalize,
            &mut prev,
        );
        assert_eq!(out, "One\u{200E}two \u{200F}Three");
    }
}
