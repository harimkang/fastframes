use std::fmt;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::font::{FontDb, FontId};
use crate::linebreak;
use crate::script;
use crate::shape::{self, Shaped};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreakMode {
    /// Break only after whitespace or hyphens (UAX #14 opportunities).
    Word,
    /// Break at every UAX #14 opportunity.
    Char,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// Primary font first, then fallbacks. Each grapheme cluster uses the first font that
    /// has glyphs for all of its characters.
    pub fonts: Vec<FontId>,
    /// Font size in pixels.
    pub size: f32,
    /// Line box height as a multiple of `size`.
    pub line_height: f32,
    /// Extra space in pixels added after each cluster except the last one on a line.
    pub letter_spacing: f32,
    pub align: Align,
    pub break_mode: BreakMode,
}

/// A positioned glyph. `x` includes the line offset, so it is relative to the layout origin.
#[derive(Clone, Debug, PartialEq)]
pub struct Glyph {
    pub font: FontId,
    pub id: u16,
    /// Baseline origin in layout space (y grows downwards).
    pub x: f32,
    pub y: f32,
    /// Natural advance in pixels (without letter spacing).
    pub advance: f32,
    /// Start of the glyph's cluster in the source text.
    pub byte: u32,
    /// Index of the grapheme cluster among non-whitespace clusters. Whitespace carries the
    /// index of the next non-whitespace cluster.
    pub char_index: u32,
    /// Index of the whitespace-separated word. Whitespace carries the index of the word it
    /// follows (0 before the first word).
    pub word_index: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Horizontal offset of the line start after alignment.
    pub x: f32,
    pub top: f32,
    pub baseline: f32,
    /// Width excluding trailing whitespace.
    pub width: f32,
    pub height: f32,
    /// Source bytes of the line, including trailing whitespace but not the newline.
    pub byte_range: Range<u32>,
    /// Indices into `TextLayout::glyphs`.
    pub glyphs: Range<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextLayout {
    /// Width of the widest line.
    pub width: f32,
    /// `lines * size * line_height`.
    pub height: f32,
    pub lines: Vec<Line>,
    pub glyphs: Vec<Glyph>,
    pub words: u32,
    pub chars: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextError {
    InvalidFont(String),
    /// A numeric style or width argument is out of range, or a font id is unknown.
    InvalidStyle(String),
    MissingGlyph {
        chars: Vec<char>,
    },
    UnsupportedScript {
        script: String,
        chars: Vec<char>,
    },
    /// Control characters other than line feed, carriage return and tab,
    /// which no font draws; each listed once, in order of appearance.
    ControlCharacter {
        chars: Vec<char>,
    },
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TextError::InvalidFont(m) => write!(f, "invalid font: {m}"),
            TextError::InvalidStyle(m) => write!(f, "invalid text style: {m}"),
            TextError::MissingGlyph { chars } => {
                write!(f, "no declared font has glyphs for:")?;
                for c in chars {
                    write!(f, " U+{:04X}", *c as u32)?;
                }
                Ok(())
            }
            TextError::UnsupportedScript { script, chars } => {
                write!(f, "unsupported script {script} (")?;
                for (i, c) in chars.iter().enumerate() {
                    if i > 0 {
                        write!(f, " ")?;
                    }
                    write!(f, "U+{:04X}", *c as u32)?;
                }
                write!(f, ")")
            }
            TextError::ControlCharacter { chars } => {
                write!(f, "control characters cannot be drawn:")?;
                for c in chars {
                    write!(f, " U+{:04X}", *c as u32)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for TextError {}

/// Per-grapheme data of one paragraph.
struct Cluster {
    start: usize,
    end: usize,
    whitespace: bool,
    char_index: u32,
    word_index: u32,
    /// Glyphs of this cluster inside `Para::glyphs`.
    glyphs: Range<usize>,
    /// Natural advance in pixels.
    advance: f32,
}

struct Para {
    offset: usize,
    clusters: Vec<Cluster>,
    glyphs: Vec<Shaped>,
}

/// A line before alignment: cluster range within a paragraph.
struct RawLine {
    para: usize,
    from: usize,
    to: usize,
    width: f32,
}

fn ignorable(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}')
        || c.is_control()
}

/// Lays out `text`.
///
/// Vertical model: every line box is `size * line_height` tall. The primary font's
/// ascent+descent box (hhea, scaled to `size`) is centered vertically in the line box and the
/// baseline sits at its ascent, so extra leading is split evenly above and below.
///
/// Horizontal model: advances are integer font units converted once per glyph
/// (`units * size / units_per_em`) and summed in text order. Lines are aligned inside
/// `max_width`, or inside the widest line when `max_width` is `None`.
pub fn layout(
    db: &FontDb,
    text: &str,
    style: &TextStyle,
    max_width: Option<f32>,
) -> Result<TextLayout, TextError> {
    let invalid = |m: &str| Err(TextError::InvalidStyle(m.to_string()));
    let Some(&primary) = style.fonts.first() else {
        return invalid("no fonts supplied");
    };
    if style.fonts.iter().any(|f| !db.contains(*f)) {
        return invalid("font id is not registered in this database");
    }
    if !style.size.is_finite() || style.size < 0.0 {
        return invalid("size must be finite and non-negative");
    }
    if !style.line_height.is_finite() || style.line_height < 0.0 {
        return invalid("line_height must be finite and non-negative");
    }
    if !style.letter_spacing.is_finite() {
        return invalid("letter_spacing must be finite");
    }
    if let Some(w) = max_width {
        if !w.is_finite() || w < 0.0 {
            return invalid("max_width must be finite and non-negative");
        }
    }
    if let Some((script, chars)) = script::find_unsupported(text) {
        return Err(TextError::UnsupportedScript { script, chars });
    }
    // Line feed, carriage return and tab are the only control characters
    // with a meaning here; any other would be shaped to a missing-glyph box.
    let mut controls: Vec<char> = Vec::new();
    for c in text.chars() {
        if c.is_control() && !matches!(c, '\n' | '\r' | '\t') && !controls.contains(&c) {
            controls.push(c);
        }
    }
    if !controls.is_empty() {
        return Err(TextError::ControlCharacter { chars: controls });
    }
    // A tab is a space and a lone carriage return a line feed; all are one
    // byte, so byte offsets are unchanged. (`\r\n` is handled per line.)
    let mut normalized = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        normalized.push(match c {
            '\t' => ' ',
            '\r' if chars.peek() != Some(&'\n') => '\n',
            c => c,
        });
    }
    let text = normalized.as_str();

    // Parse each used face once per call.
    let mut ttf_faces: Vec<Option<rustybuzz::ttf_parser::Face>> =
        (0..db.len()).map(|_| None).collect();
    let mut buzz_faces: Vec<Option<rustybuzz::Face>> = (0..db.len()).map(|_| None).collect();
    for f in &style.fonts {
        let i = f.0 as usize;
        if ttf_faces[i].is_none() {
            ttf_faces[i] = db.ttf_face(*f);
            buzz_faces[i] = db.buzz_face(*f);
        }
    }
    let has_char = |f: FontId, c: char| {
        ttf_faces[f.0 as usize]
            .as_ref()
            .is_some_and(|face| face.glyph_index(c).is_some())
    };

    let mut paras: Vec<Para> = Vec::new();
    let mut missing: Vec<char> = Vec::new();
    let (mut words, mut chars_n) = (0u32, 0u32);
    let mut offset = 0usize;
    for raw in text.split('\n') {
        let para_text = raw.strip_suffix('\r').unwrap_or(raw);
        let mut in_word = false;
        let mut clusters = Vec::new();
        let mut picks: Vec<(usize, FontId)> = Vec::new();
        for (start, g) in para_text.grapheme_indices(true) {
            let required: Vec<char> = g.chars().filter(|c| !ignorable(*c)).collect();
            let font = style
                .fonts
                .iter()
                .copied()
                .find(|f| required.iter().all(|c| has_char(*f, *c)));
            let Some(font) = font else {
                let mut any = false;
                for c in &required {
                    if !style.fonts.iter().any(|f| has_char(*f, *c)) {
                        any = true;
                        if !missing.contains(c) {
                            missing.push(*c);
                        }
                    }
                }
                if !any {
                    for c in &required {
                        if !missing.contains(c) {
                            missing.push(*c);
                        }
                    }
                }
                continue;
            };
            let whitespace = g.chars().all(char::is_whitespace);
            if whitespace {
                in_word = false;
            } else if !in_word {
                in_word = true;
                words += 1;
            }
            let char_index = chars_n;
            if !whitespace {
                chars_n += 1;
            }
            picks.push((start, font));
            clusters.push(Cluster {
                start,
                end: start + g.len(),
                whitespace,
                char_index,
                word_index: words.saturating_sub(1),
                glyphs: 0..0,
                advance: 0.0,
            });
        }
        let glyphs = if missing.is_empty() {
            shape::shape(&buzz_faces, para_text, &picks, style.letter_spacing == 0.0)
        } else {
            Vec::new()
        };
        paras.push(Para {
            offset,
            clusters,
            glyphs,
        });
        offset += raw.len() + 1;
    }
    if !missing.is_empty() {
        return Err(TextError::MissingGlyph { chars: missing });
    }

    // Per-cluster glyph ranges and advances (one conversion per glyph).
    for p in &mut paras {
        let mut i = 0;
        for (ci, c) in p.clusters.iter_mut().enumerate() {
            let from = i;
            while i < p.glyphs.len() && p.glyphs[i].grapheme == ci {
                c.advance += scale(p.glyphs[i].advance, style.size, db, p.glyphs[i].font);
                i += 1;
            }
            c.glyphs = from..i;
        }
    }

    // Break into lines.
    let mut raw_lines: Vec<RawLine> = Vec::new();
    if !text.is_empty() {
        for (pi, p) in paras.iter().enumerate() {
            break_paragraph(text, pi, p, style, max_width, &mut raw_lines);
        }
    }

    let max_line = raw_lines.iter().fold(0.0f32, |m, l| m.max(l.width));
    let box_w = max_width.unwrap_or(max_line);
    let line_h = style.size * style.line_height;
    let m = db.metrics(primary);
    let asc = scale_units(m.ascender as i32, style.size, m.units_per_em);
    let desc = scale_units(-(m.descender as i32), style.size, m.units_per_em);
    let baseline_in_line = (line_h - (asc + desc)) / 2.0 + asc;

    let mut out = TextLayout {
        width: max_line,
        height: raw_lines.len() as f32 * line_h,
        lines: Vec::with_capacity(raw_lines.len()),
        glyphs: Vec::new(),
        words,
        chars: chars_n,
    };
    for (li, rl) in raw_lines.iter().enumerate() {
        let p = &paras[rl.para];
        let x = match style.align {
            Align::Left => 0.0,
            Align::Center => (box_w - rl.width) / 2.0,
            Align::Right => box_w - rl.width,
        };
        let top = li as f32 * line_h;
        let baseline = top + baseline_in_line;
        let first_glyph = out.glyphs.len() as u32;
        let content_end = trimmed_end(p, rl.from, rl.to);
        let mut pen = 0.0f32;
        for ci in rl.from..rl.to {
            let c = &p.clusters[ci];
            for g in &p.glyphs[c.glyphs.clone()] {
                let adv = scale(g.advance, style.size, db, g.font);
                out.glyphs.push(Glyph {
                    font: g.font,
                    id: g.id,
                    x: x + pen + scale(g.x_offset, style.size, db, g.font),
                    y: baseline - scale(g.y_offset, style.size, db, g.font),
                    advance: adv,
                    byte: (p.offset + c.start) as u32,
                    char_index: c.char_index,
                    word_index: c.word_index,
                });
                pen += adv;
            }
            if ci + 1 < content_end {
                pen += style.letter_spacing;
            }
        }
        let (bs, be) = if rl.from < rl.to {
            (
                p.offset + p.clusters[rl.from].start,
                p.offset + p.clusters[rl.to - 1].end,
            )
        } else {
            (p.offset, p.offset)
        };
        out.lines.push(Line {
            x,
            top,
            baseline,
            width: rl.width,
            height: line_h,
            byte_range: bs as u32..be as u32,
            glyphs: first_glyph..out.glyphs.len() as u32,
        });
    }
    Ok(out)
}

fn scale(units: i32, size: f32, db: &FontDb, font: FontId) -> f32 {
    scale_units(units, size, db.units_per_em(font))
}

fn scale_units(units: i32, size: f32, upem: u16) -> f32 {
    (units as f32 * size) / upem as f32
}

/// End (exclusive) of the content of `[from, to)` with trailing whitespace clusters removed.
fn trimmed_end(p: &Para, from: usize, to: usize) -> usize {
    let mut e = to;
    while e > from && p.clusters[e - 1].whitespace {
        e -= 1;
    }
    e
}

fn line_width(p: &Para, from: usize, to: usize, letter_spacing: f32) -> f32 {
    let e = trimmed_end(p, from, to);
    if e == from {
        return 0.0;
    }
    let mut w = 0.0f32;
    for c in &p.clusters[from..e] {
        w += c.advance;
    }
    w + letter_spacing * (e - from - 1) as f32
}

fn break_paragraph(
    text: &str,
    pi: usize,
    p: &Para,
    style: &TextStyle,
    max_width: Option<f32>,
    out: &mut Vec<RawLine>,
) {
    let first_line = out.len();
    let n = p.clusters.len();
    let ls = style.letter_spacing;
    let push = |out: &mut Vec<RawLine>, from: usize, to: usize| {
        out.push(RawLine {
            para: pi,
            from,
            to,
            width: line_width(p, from, to, ls),
        });
    };
    let Some(max) = max_width else {
        push(out, 0, n);
        return;
    };
    if n == 0 {
        push(out, 0, 0);
        return;
    }

    // Candidate cluster boundaries, ascending, ending with `n`.
    let para_text = &text[p.offset..p.offset + p.clusters[n - 1].end];
    let mut cands: Vec<usize> = linebreak::opportunities(para_text, style.break_mode)
        .into_iter()
        .filter_map(|b| {
            let idx = p.clusters.partition_point(|c| c.start < b);
            let ok = idx > 0
                && idx < n
                && p.clusters[idx].start == b
                && !p.clusters[idx].glyphs.is_empty();
            ok.then_some(idx)
        })
        .collect();
    cands.push(n);

    let mut line_start = 0usize;
    let mut last_ok = 0usize;
    let mut run = Running::new(0);
    for &c in &cands {
        loop {
            run.extend(p, c);
            if run.width(ls) <= max {
                last_ok = c;
                break;
            }
            if last_ok > line_start {
                push(out, line_start, last_ok);
                line_start = last_ok;
                run = Running::new(line_start);
                continue;
            }
            // The unbreakable segment alone is too wide: split at cluster boundaries.
            // Every pass emits at least one cluster, so `g` strictly advances.
            let mut g = line_start;
            loop {
                let mut r = Running::new(g);
                r.extend(p, g + 1);
                let mut k = g + 1;
                while k < c {
                    let mut t = r.clone();
                    t.extend(p, k + 1);
                    if t.width(ls) <= max {
                        r = t;
                        k += 1;
                    } else {
                        break;
                    }
                }
                if k == c && r.width(ls) <= max {
                    line_start = g;
                    run = r;
                    last_ok = c;
                    break;
                }
                while k > g + 1 && k < n && p.clusters[k].glyphs.is_empty() {
                    k -= 1;
                }
                push(out, g, k);
                g = k;
                if g == c {
                    line_start = c;
                    run = Running::new(c);
                    last_ok = c;
                    break;
                }
            }
            break;
        }
    }
    if line_start < n || out.len() == first_line {
        push(out, line_start, n);
    }
}

/// Incrementally measured line content starting at `start`.
#[derive(Clone)]
struct Running {
    start: usize,
    /// Next cluster to add.
    pos: usize,
    sum_all: f32,
    sum_trim: f32,
    /// End (exclusive) of the content without trailing whitespace.
    trim_end: usize,
}

impl Running {
    fn new(start: usize) -> Self {
        Running {
            start,
            pos: start,
            sum_all: 0.0,
            sum_trim: 0.0,
            trim_end: start,
        }
    }

    fn extend(&mut self, p: &Para, to: usize) {
        while self.pos < to {
            let c = &p.clusters[self.pos];
            self.sum_all += c.advance;
            self.pos += 1;
            if !c.whitespace {
                self.sum_trim = self.sum_all;
                self.trim_end = self.pos;
            }
        }
    }

    /// Same value as `line_width(p, start, pos, ..)`.
    fn width(&self, letter_spacing: f32) -> f32 {
        if self.trim_end == self.start {
            return 0.0;
        }
        self.sum_trim + letter_spacing * (self.trim_end - self.start - 1) as f32
    }
}
