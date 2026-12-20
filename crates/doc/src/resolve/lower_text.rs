//! Lowering of text and captions: shared text properties, stagger and cues.

use crate::diag::Severity;
use crate::model::{
    Align, Background, BackgroundMode, BreakMode, Cues, Overflow, Stagger, TextProps, VAlign,
};
use crate::scene::{SBackground, SCue, SStagger, STextProps, SWord};
use crate::time::Ticks;

use super::anim::{Lowering, Target};
use super::flatten::Entry;
use super::lower::Lower;

impl Lower<'_> {
    pub(super) fn text_props(&mut self, e: &Entry, p: &TextProps) -> STextProps {
        let declared = || {
            if self.fonts.is_empty() {
                "none declared".to_string()
            } else {
                self.fonts.keys().cloned().collect::<Vec<_>>().join(", ")
            }
        };
        if !self.fonts.contains_key(&p.font) {
            let msg = format!(
                "font \"{}\" is not declared in assets.fonts ({})",
                p.font,
                declared()
            );
            self.err(
                e,
                "unknown_font",
                "/font",
                msg,
                "Declare the font in `assets.fonts` or use a declared name.",
            );
        }
        let fallback = p.fallback.clone().unwrap_or_default();
        for (k, name) in fallback.iter().enumerate() {
            if !self.fonts.contains_key(name) {
                let msg = format!(
                    "fallback font \"{name}\" is not declared in assets.fonts ({})",
                    declared()
                );
                self.err(
                    e,
                    "unknown_font",
                    &format!("/fallback/{k}"),
                    msg,
                    "Declare the font in `assets.fonts` or remove it.",
                );
            }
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
            font: p.font.clone(),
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
            letter_spacing: p.letter_spacing.unwrap_or(0.0) as f32,
            break_mode: p.break_.unwrap_or(BreakMode::Word),
            overflow: p.overflow.unwrap_or(Overflow::Error),
            min_size,
            stroke: self.opt_text_stroke(e, &p.stroke),
            shadow: self.opt_shadow(e, &p.shadow),
            background: p.background.as_ref().map(|b| self.background(e, b)),
        }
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

    pub(super) fn cues(&mut self, e: &Entry, source: &Cues, duration: Option<Ticks>) -> Vec<SCue> {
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
            out.push(SCue {
                text: c.text.clone(),
                start: super::ticks(c.start),
                end: super::ticks(c.end),
                words,
            });
        }
        out
    }
}
