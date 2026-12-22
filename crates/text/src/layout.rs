use std::fmt;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::bidi;
use crate::color::{self, ColorKind, ColorProblem};
use crate::font::{FontDb, FontId};
use crate::linebreak;
use crate::script;
use crate::shape::{self, Pick, Shaped};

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

/// Paragraph direction for bidirectional text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// From the first strong character (UAX #9 P2-P3), left-to-right if none.
    Auto,
    Ltr,
    Rtl,
}

/// The style of one run of text.
#[derive(Clone, Debug, PartialEq)]
pub struct RunStyle {
    /// Primary font first, then fallbacks. Each grapheme cluster uses the first font that
    /// has drawable glyphs for all of its characters.
    pub fonts: Vec<FontId>,
    /// Font size in pixels.
    pub size: f32,
    /// Extra space in pixels added after each cluster of this run except the last one
    /// on a line.
    pub letter_spacing: f32,
    /// Whether ligatures may form: with `false`, `liga`, `clig`, `dlig` and `calt`
    /// are turned off (letter spacing alone turns off `liga` and `clig`).
    pub ligatures: bool,
}

/// A run of text in one style.
#[derive(Clone, Debug, PartialEq)]
pub struct Run<'a> {
    pub text: &'a str,
    pub style: RunStyle,
}

/// The style of the paragraph(s) made of all runs.
#[derive(Clone, Debug, PartialEq)]
pub struct ParaStyle {
    /// Line box height as a multiple of each run's size.
    pub line_height: f32,
    pub align: Align,
    pub break_mode: BreakMode,
    pub direction: Direction,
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
    /// Index of the run the glyph's cluster belongs to.
    pub run: u32,
    /// Font size of the run in pixels.
    pub size: f32,
    /// How the glyph is drawn, with bitmaps chosen for `size` pixels per em.
    pub color: ColorKind,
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
    /// Largest font ascender (hhea, in pixels) of the runs on the line.
    pub ascent: f32,
    /// Source bytes of the line, including trailing whitespace but not the newline.
    pub byte_range: Range<u32>,
    /// Indices into `TextLayout::glyphs`, in visual order (left to right).
    pub glyphs: Range<u32>,
    /// Whether the line's paragraph is right-to-left.
    pub rtl: bool,
}

/// Something about a layout that is drawn, but maybe not as intended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextWarning {
    /// Text of a script that needs the font's shaping rules (joining, reordering) was
    /// shaped with a font whose `GSUB` table has no record for that script.
    FontLacksScript {
        font: FontId,
        /// The script's Unicode name, such as `Arabic`.
        script: String,
        /// The first run with such text.
        run: u32,
    },
    /// Letter spacing was not added between letters that the script joins (Arabic,
    /// Syriac, N'Ko and other cursive scripts), so joined words stay joined.
    SpacingInCursiveScript {
        /// The script's Unicode name.
        script: String,
        /// The first run where spacing was left out.
        run: u32,
    },
    /// The color glyph a font has for `ch` was refused (`problem`, as the
    /// caller's refusal gave it), and the character was drawn with a later
    /// font of its run.
    ColorFallback {
        ch: char,
        refused: FontId,
        used: FontId,
        problem: ColorProblem,
        run: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextLayout {
    /// Width of the widest line.
    pub width: f32,
    /// Sum of the line heights (`lines * size * line_height` for a single run).
    pub height: f32,
    pub lines: Vec<Line>,
    pub glyphs: Vec<Glyph>,
    pub words: u32,
    pub chars: u32,
    /// Each warning once, in order of appearance.
    pub warnings: Vec<TextWarning>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextError {
    InvalidFont(String),
    /// A numeric style or width argument is out of range, or a font id is unknown.
    InvalidStyle(String),
    MissingGlyph {
        chars: Vec<char>,
        /// Missing characters a font has color data for that cannot be drawn,
        /// with the reason (the first font's, in the font list order).
        unusable: Vec<(char, ColorProblem)>,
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
            TextError::MissingGlyph { chars, .. } => {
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
    /// Index of the run the cluster belongs to.
    run: usize,
    /// Bidi embedding level.
    level: u8,
    /// The script of the cluster's own characters.
    script: unicode_script::Script,
    /// The cluster is a tab (a segment separator for the bidi algorithm).
    tab: bool,
    /// The cluster holds only bidi formatting characters.
    control: bool,
    /// The cluster holds only invisible format characters (see `invisible`): it
    /// takes no letter spacing and does not separate joined letters.
    transparent: bool,
    /// Letter spacing of the cluster's run.
    spacing: f32,
    /// Glyphs of this cluster inside `Para::glyphs`.
    glyphs: Range<usize>,
    /// Natural advance in pixels.
    advance: f32,
}

struct Para {
    offset: usize,
    /// Paragraph embedding level (odd: right-to-left).
    level: u8,
    clusters: Vec<Cluster>,
    glyphs: Vec<Shaped>,
    /// How each glyph of `glyphs` is drawn.
    kinds: Vec<ColorKind>,
    /// The letter spacing every cluster shares, if they all share one.
    uniform: Option<f32>,
    /// `prefix[i]`: the letter spacing of clusters `0..i` summed (when not uniform).
    prefix: Vec<f64>,
}

impl Para {
    /// The letter spacing after the clusters `from..end - 1`: the spacing that sits
    /// between the clusters of `from..end`.
    fn spacing(&self, from: usize, end: usize) -> f32 {
        if end <= from + 1 {
            return 0.0;
        }
        match self.uniform {
            Some(ls) => ls * (end - from - 1) as f32,
            None => (self.prefix[end - 1] - self.prefix[from]) as f32,
        }
    }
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
        || bidi_control(c)
        || c.is_control()
}

/// Explicit bidi formatting characters: the Arabic letter mark, embeddings,
/// overrides and isolates. They draw nothing and need no font, but the bidi
/// algorithm sees them.
fn bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Format characters that draw nothing and take no part in shaping: bidi controls,
/// the left-to-right and right-to-left marks, the zero-width space, the word joiner
/// and the byte order mark. The joiners (U+200C, U+200D) are not among them: they
/// change how their neighbours join.
pub(crate) fn invisible(c: char) -> bool {
    bidi_control(c)
        || matches!(
            c,
            '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2060}' | '\u{FEFF}'
        )
}

/// Default-ignorable code points (Unicode `Default_Ignorable_Code_Point`): they draw
/// nothing, so a font may map them to an empty glyph.
fn default_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// Lays out `text` in one style. The same as [`layout_runs`] with a single run.
pub fn layout(
    db: &FontDb,
    text: &str,
    style: &TextStyle,
    max_width: Option<f32>,
) -> Result<TextLayout, TextError> {
    let run = Run {
        text,
        style: RunStyle {
            fonts: style.fonts.clone(),
            size: style.size,
            letter_spacing: style.letter_spacing,
            ligatures: true,
        },
    };
    let para = ParaStyle {
        line_height: style.line_height,
        align: style.align,
        break_mode: style.break_mode,
        direction: Direction::Auto,
    };
    layout_runs(db, std::slice::from_ref(&run), &para, max_width)
}

fn regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

/// Grapheme clusters `(start, end, run)` of the paragraph `text[from..to]`,
/// relative to `from`. A cluster never crosses a run boundary (the text on
/// each side is segmented on its own), except a pair of regional indicators:
/// they pair up over the whole paragraph, and a pair split by a boundary
/// belongs to the run of its first letter.
fn segment(
    text: &str,
    from: usize,
    to: usize,
    run_at: &dyn Fn(usize) -> usize,
    run_end: &dyn Fn(usize) -> usize,
) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    for (i, g) in text[from..to].grapheme_indices(true) {
        let (a, b) = (from + i, from + i + g.len());
        let r = run_at(a);
        if b <= run_end(r) || g.chars().all(regional_indicator) {
            out.push((a - from, b - from, r));
            continue;
        }
        let (mut p, mut rr) = (a, r);
        while p < b {
            while run_end(rr) <= p {
                rr += 1;
            }
            let e = run_end(rr).min(b);
            for (j, h) in text[p..e].grapheme_indices(true) {
                out.push((p - from + j, p - from + j + h.len(), rr));
            }
            p = e;
        }
    }
    out
}

/// Vertical metrics of one run, in pixels.
struct RunMetrics {
    line_h: f32,
    /// Baseline below the top of the run's own line box.
    baseline: f32,
    ascent: f32,
}

fn run_metrics(db: &FontDb, run: &Run<'_>, line_height: f32) -> RunMetrics {
    let size = run.style.size;
    let line_h = size * line_height;
    let m = db.metrics(run.style.fonts[0]);
    let asc = scale_units(m.ascender as i32, size, m.units_per_em);
    let desc = scale_units(-(m.descender as i32), size, m.units_per_em);
    RunMetrics {
        line_h,
        baseline: (line_h - (asc + desc)) / 2.0 + asc,
        ascent: asc,
    }
}

/// Lays out styled runs as one text: the runs are concatenated, broken into
/// paragraphs at line feeds and into lines at break opportunities.
///
/// Vertical model: each run's line box is `size * line_height` tall, with its primary
/// font's ascent+descent box (hhea, scaled to the run's size) centered in it. A line is
/// as tall as the tallest line box of the runs on it, and its baseline is the lowest of
/// their baselines, so runs of different sizes share one baseline.
///
/// Horizontal model: advances are integer font units converted once per glyph
/// (`units * size / units_per_em`, with the glyph's run size) and summed in text order.
/// Lines are aligned inside `max_width`, or inside the widest line when `max_width` is
/// `None`.
///
/// Bidirectional text: each paragraph's direction comes from `para.direction`. Lines
/// are broken in logical order (widths do not depend on direction) and each line is
/// then reordered for display on its own (UAX #9 L1-L2); `Line::glyphs` and the
/// glyphs in it are in visual order, while `byte`, `char_index` and `word_index` stay
/// logical. Runs are shaped per font, bidi level and script, with explicit direction
/// and script. Alignment is physical.
pub fn layout_runs(
    db: &FontDb,
    runs: &[Run<'_>],
    para: &ParaStyle,
    max_width: Option<f32>,
) -> Result<TextLayout, TextError> {
    layout_runs_with(db, runs, para, max_width, &|_, _, _, _| None)
}

/// What a caller says about drawing a color glyph: `refuse(font, glyph, kind,
/// size)` gives the reason a glyph shaped from `font` at `size` pixels cannot
/// be drawn, or `None` when it can.
pub type Refuse<'a> = &'a dyn Fn(FontId, u16, ColorKind, f32) -> Option<ColorProblem>;

/// [`layout_runs`], where `refuse` may turn down color glyphs the layout would
/// use. A refused glyph is treated like one whose color data cannot be drawn:
/// its grapheme cluster takes the next font of its run that can draw it, and
/// when none can, its characters are missing with the first reason given.
pub fn layout_runs_with(
    db: &FontDb,
    runs: &[Run<'_>],
    para: &ParaStyle,
    max_width: Option<f32>,
    refuse: Refuse<'_>,
) -> Result<TextLayout, TextError> {
    let invalid = |m: &str| Err(TextError::InvalidStyle(m.to_string()));
    for run in runs {
        let style = &run.style;
        if style.fonts.is_empty() {
            return invalid("no fonts supplied");
        }
        if style.fonts.iter().any(|f| !db.contains(*f)) {
            return invalid("font id is not registered in this database");
        }
        if !style.size.is_finite() || style.size < 0.0 {
            return invalid("size must be finite and non-negative");
        }
        if !style.letter_spacing.is_finite() {
            return invalid("letter_spacing must be finite");
        }
    }
    if !para.line_height.is_finite() || para.line_height < 0.0 {
        return invalid("line_height must be finite and non-negative");
    }
    if let Some(w) = max_width {
        if !w.is_finite() || w < 0.0 {
            return invalid("max_width must be finite and non-negative");
        }
    }
    // The text of all runs and where each run starts in it.
    let mut text = String::new();
    let mut starts = Vec::with_capacity(runs.len());
    for run in runs {
        starts.push(text.len());
        text.push_str(run.text);
    }
    if runs.is_empty() {
        return Ok(TextLayout {
            width: 0.0,
            height: 0.0,
            lines: Vec::new(),
            glyphs: Vec::new(),
            words: 0,
            chars: 0,
            warnings: Vec::new(),
        });
    }
    if let Some((script, chars)) = script::find_unsupported(&text) {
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
    // The text as given, for the bidi algorithm (a tab separates segments).
    let source: &str = &text;
    let text = normalized.as_str();
    // The run holding byte `b`: the last run starting at or before it, so empty runs
    // are skipped.
    let run_at = |b: usize| starts.partition_point(|s| *s <= b).saturating_sub(1);
    let run_end = |r: usize| starts.get(r + 1).copied().unwrap_or(text.len());

    // Parse each used face once per call.
    let mut ttf_faces: Vec<Option<rustybuzz::ttf_parser::Face>> =
        (0..db.len()).map(|_| None).collect();
    let mut buzz_faces: Vec<Option<rustybuzz::Face>> = (0..db.len()).map(|_| None).collect();
    for f in runs.iter().flat_map(|r| r.style.fonts.iter()) {
        let i = f.0 as usize;
        if ttf_faces[i].is_none() {
            ttf_faces[i] = db.ttf_face(*f);
            buzz_faces[i] = db.buzz_face(*f);
        }
    }
    // A font covers a character when its cmap maps it to a glyph that draws
    // something (outline, COLR or bitmap); whitespace and default-ignorable
    // characters only need the mapping.
    let mut covers: std::collections::BTreeMap<(u32, char, u16), bool> = Default::default();
    let mut has_char = |f: FontId, c: char, ppem: u16| -> bool {
        *covers.entry((f.0, c, ppem)).or_insert_with(|| {
            let Some(face) = ttf_faces[f.0 as usize].as_ref() else {
                return false;
            };
            match face.glyph_index(c) {
                Some(g) => {
                    c.is_whitespace() || default_ignorable(c) || color::drawable(face, g.0, ppem)
                }
                None => false,
            }
        })
    };
    // How each shaped glyph is drawn, per strike size.
    let mut states: std::collections::BTreeMap<(u32, u16, u16), Result<ColorKind, ColorProblem>> =
        Default::default();
    // Why the first of `fonts` that maps `c` cannot draw it from color data, if so.
    let problem_of = |fonts: &[FontId], c: char, ppem: u16| -> Option<ColorProblem> {
        fonts.iter().find_map(|f| {
            let face = ttf_faces[f.0 as usize].as_ref()?;
            let g = face.glyph_index(c)?;
            color::glyph_state(face, g.0, ppem).err()
        })
    };
    let mut unusable: Vec<(char, ColorProblem)> = Vec::new();
    let mut warnings: Vec<TextWarning> = Vec::new();

    let mut paras: Vec<Para> = Vec::new();
    let mut missing: Vec<char> = Vec::new();
    let (mut words, mut chars_n) = (0u32, 0u32);
    let mut offset = 0usize;
    for raw in text.split('\n') {
        let para_text = raw.strip_suffix('\r').unwrap_or(raw);
        let para_end = offset + para_text.len();
        let segments = segment(text, offset, para_end, &run_at, &run_end);
        let source_para = &source[offset..para_end];
        let base = bidi::paragraph_level(source_para, para.direction);
        let levels = bidi::levels(source_para, base);
        // Fonts a cluster may not use (by cluster start) because the glyph
        // they shape it to cannot be drawn, and the first such reason.
        let mut banned: Vec<(usize, u32)> = Vec::new();
        let mut refused: std::collections::BTreeMap<usize, ColorProblem> = Default::default();
        let (words0, chars0, warnings0) = (words, chars_n, warnings.len());
        let (clusters, glyphs, kinds) = loop {
            (words, chars_n) = (words0, chars0);
            warnings.truncate(warnings0);
            let mut in_word = false;
            let mut clusters = Vec::new();
            let mut picks: Vec<Pick> = Vec::new();
            // The script of each picked cluster's own characters.
            let mut own_scripts = Vec::new();
            let mut lost = false;
            for &(start, end, r) in &segments {
                let fonts = &runs[r].style.fonts;
                let ppem = color::ppem_of(runs[r].style.size);
                let g = &para_text[start..end];
                let required: Vec<char> = g.chars().filter(|c| !ignorable(*c)).collect();
                let font = fonts.iter().copied().find(|f| {
                    !banned.contains(&(start, f.0))
                        && required.iter().all(|c| has_char(*f, *c, ppem))
                });
                let Some(font) = font else {
                    lost = true;
                    let mut found: Vec<char> = Vec::new();
                    let why = refused.get(&start).copied();
                    if why.is_none() {
                        for c in &required {
                            if !fonts.iter().any(|f| has_char(*f, *c, ppem)) {
                                found.push(*c);
                            }
                        }
                    }
                    if found.is_empty() {
                        found = required;
                    }
                    for c in found {
                        if !missing.contains(&c) {
                            missing.push(c);
                            if let Some(p) = why.or_else(|| problem_of(fonts, c, ppem)) {
                                unusable.push((c, p));
                            }
                        } else if let Some(ColorProblem::TooMuchWork { px }) = why {
                            // The same character larger elsewhere: name the
                            // largest size it is refused at.
                            for u in unusable.iter_mut().filter(|u| u.0 == c) {
                                if matches!(u.1, ColorProblem::TooMuchWork { px: was } if was < px)
                                {
                                    u.1 = ColorProblem::TooMuchWork { px };
                                }
                            }
                        }
                    }
                    continue;
                };
                let whitespace = g.chars().all(char::is_whitespace);
                // Bidi controls are invisible: neither characters nor word breaks.
                let control = g.chars().all(bidi_control);
                if whitespace {
                    in_word = false;
                } else if !in_word && !control {
                    in_word = true;
                    words += 1;
                }
                let char_index = chars_n;
                if !whitespace && !control {
                    chars_n += 1;
                }
                let level = levels.get(start).copied().unwrap_or(base);
                let own = script::cluster_script(g);
                let transparent = g.chars().all(invisible);
                own_scripts.push(own);
                picks.push(Pick {
                    start,
                    font,
                    run: r,
                    level,
                    script: own,
                    transparent,
                });
                clusters.push(Cluster {
                    start,
                    end,
                    whitespace,
                    char_index,
                    word_index: words.saturating_sub(1),
                    run: r,
                    level,
                    script: own,
                    tab: source.as_bytes()[offset + start] == b'\t',
                    control,
                    transparent,
                    spacing: if transparent {
                        0.0
                    } else {
                        runs[r].style.letter_spacing
                    },
                    glyphs: 0..0,
                    advance: 0.0,
                });
            }
            for (p, s) in picks
                .iter_mut()
                .zip(script::itemize(own_scripts.iter().copied()))
            {
                p.script = s;
            }
            for ((p, own), c) in picks.iter().zip(&own_scripts).zip(&clusters) {
                // Only letters and marks need the font's rules; digits and
                // punctuation of the script do not.
                let letters = para_text[c.start..c.end].chars().any(char::is_alphabetic);
                let lacks = letters
                    && ttf_faces[p.font.0 as usize]
                        .as_ref()
                        .is_some_and(|face| script::lacks_script(face, *own));
                if lacks {
                    let script = own.full_name().to_string();
                    let known = warnings.iter().any(|w| {
                        matches!(w, TextWarning::FontLacksScript { font, script: s, .. }
                            if *font == p.font && *s == script)
                    });
                    if !known {
                        warnings.push(TextWarning::FontLacksScript {
                            font: p.font,
                            script,
                            run: p.run as u32,
                        });
                    }
                }
            }
            // No letter spacing between two letters of a cursive script in one word
            // (nor next to a tatweel): spacing would pull the joined letters apart.
            // Invisible format characters between them do not separate them.
            let mut prev: Option<usize> = None;
            for i in 0..clusters.len() {
                if clusters[i].transparent {
                    continue;
                }
                let Some(h) = prev.replace(i) else { continue };
                let (a, b) = (&clusters[h], &clusters[i]);
                let tatweel = |c: &Cluster| para_text[c.start..c.end].contains('\u{0640}');
                let joins =
                    |c: &Cluster| !c.whitespace && (script::is_cursive(c.script) || tatweel(c));
                let joined =
                    joins(a) && joins(b) && (a.script == b.script || tatweel(a) || tatweel(b));
                if joined && a.spacing != 0.0 {
                    let script = if tatweel(a) { b.script } else { a.script };
                    let script = script.full_name().to_string();
                    let known = warnings.iter().any(|w| {
                        matches!(w, TextWarning::SpacingInCursiveScript { script: s, .. } if *s == script)
                    });
                    if !known {
                        warnings.push(TextWarning::SpacingInCursiveScript {
                            script,
                            run: a.run as u32,
                        });
                    }
                    clusters[h].spacing = 0.0;
                }
            }
            if lost || !missing.is_empty() {
                break (clusters, Vec::new(), Vec::new());
            }
            let glyphs = shape::shape(&buzz_faces, para_text, &picks, |r| {
                let s = &runs[r].style;
                let joining = if !s.ligatures {
                    shape::Joining::None
                } else if s.letter_spacing != 0.0 {
                    shape::Joining::Spaced
                } else {
                    shape::Joining::All
                };
                (s.size.to_bits(), joining)
            })
            .map_err(|f| {
                TextError::InvalidFont(format!(
                    "font \"{}\" cannot shape this text: its layout tables are damaged",
                    db.name(f)
                ))
            })?;
            // How each glyph is drawn. A glyph with color data that cannot be
            // drawn sends its cluster to the next font of its run.
            let mut kinds = Vec::with_capacity(glyphs.len());
            let mut bans = Vec::new();
            for g in &glyphs {
                let c = &clusters[g.grapheme];
                let size = runs[c.run].style.size;
                let ppem = color::ppem_of(size);
                let state = *states.entry((g.font.0, g.id, ppem)).or_insert_with(|| {
                    ttf_faces[g.font.0 as usize]
                        .as_ref()
                        .map_or(Ok(ColorKind::Outline), |face| {
                            color::glyph_state(face, g.id, ppem)
                        })
                });
                let state = match state {
                    Ok(k) if k != ColorKind::Outline => match refuse(g.font, g.id, k, size) {
                        Some(p) => Err(p),
                        None => Ok(k),
                    },
                    s => s,
                };
                match state {
                    Ok(k) => kinds.push(k),
                    Err(p) => {
                        kinds.push(ColorKind::Outline);
                        refused.entry(c.start).or_insert(p);
                        if !bans.contains(&(c.start, g.font.0)) {
                            bans.push((c.start, g.font.0));
                        }
                    }
                }
            }
            if bans.is_empty() {
                break (clusters, glyphs, kinds);
            }
            banned.extend(bans);
        };
        // Clusters drawn with a later font because a color glyph was refused.
        for (start, problem) in &refused {
            let Some(i) = clusters.iter().position(|c| c.start == *start) else {
                continue;
            };
            let Some(used) = glyphs.iter().find(|g| g.grapheme == i).map(|g| g.font) else {
                continue;
            };
            let Some(refused_font) = banned.iter().find(|b| b.0 == *start).map(|b| FontId(b.1))
            else {
                continue;
            };
            let c = &clusters[i];
            let Some(ch) = para_text[c.start..c.end].chars().find(|c| !ignorable(*c)) else {
                continue;
            };
            let w = TextWarning::ColorFallback {
                ch,
                refused: refused_font,
                used,
                problem: *problem,
                run: c.run as u32,
            };
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
        let first = clusters.first().map_or(0.0, |c: &Cluster| c.spacing);
        let uniform = clusters
            .iter()
            .all(|c| c.spacing.to_bits() == first.to_bits())
            .then_some(first);
        let prefix = if uniform.is_some() {
            Vec::new()
        } else {
            let mut acc = 0.0f64;
            let mut v = Vec::with_capacity(clusters.len() + 1);
            v.push(0.0);
            for c in &clusters {
                acc += c.spacing as f64;
                v.push(acc);
            }
            v
        };
        paras.push(Para {
            offset,
            level: base,
            clusters,
            glyphs,
            kinds,
            uniform,
            prefix,
        });
        offset += raw.len() + 1;
    }
    if !missing.is_empty() {
        return Err(TextError::MissingGlyph {
            chars: missing,
            unusable,
        });
    }

    // Per-cluster glyph ranges and advances (one conversion per glyph).
    for p in &mut paras {
        let mut i = 0;
        for (ci, c) in p.clusters.iter_mut().enumerate() {
            let from = i;
            let size = runs[c.run].style.size;
            while i < p.glyphs.len() && p.glyphs[i].grapheme == ci {
                c.advance += scale(p.glyphs[i].advance, size, db, p.glyphs[i].font);
                i += 1;
            }
            c.glyphs = from..i;
        }
    }

    // Break into lines.
    let mut raw_lines: Vec<RawLine> = Vec::new();
    if !text.is_empty() {
        for (pi, p) in paras.iter().enumerate() {
            break_paragraph(text, pi, p, para.break_mode, max_width, &mut raw_lines);
        }
    }

    // Line boxes: the tallest run line box and the lowest run baseline per line.
    let metrics: Vec<RunMetrics> = runs
        .iter()
        .map(|r| run_metrics(db, r, para.line_height))
        .collect();
    let mut boxes: Vec<(f32, f32, f32)> = Vec::with_capacity(raw_lines.len());
    let mut seen: Vec<usize> = Vec::new();
    for rl in &raw_lines {
        let p = &paras[rl.para];
        seen.clear();
        for c in &p.clusters[rl.from..rl.to] {
            if !seen.contains(&c.run) {
                seen.push(c.run);
            }
        }
        if seen.is_empty() {
            seen.push(run_at(p.offset));
        }
        let (mut h, mut bl, mut asc) = (f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &r in &seen {
            let m = &metrics[r];
            h = h.max(m.line_h);
            bl = bl.max(m.baseline);
            asc = asc.max(m.ascent);
        }
        boxes.push((h, bl, asc));
    }
    // With equal line heights (always for one run) the tops are multiples of it.
    let uniform_h = boxes
        .first()
        .filter(|f| boxes.iter().all(|b| b.0.to_bits() == f.0.to_bits()))
        .map(|f| f.0);
    let height = match uniform_h {
        Some(h) => raw_lines.len() as f32 * h,
        None => boxes.iter().map(|b| b.0).sum(),
    };

    let max_line = raw_lines.iter().fold(0.0f32, |m, l| m.max(l.width));
    let box_w = max_width.unwrap_or(max_line);
    let mut out = TextLayout {
        width: max_line,
        height,
        lines: Vec::with_capacity(raw_lines.len()),
        glyphs: Vec::new(),
        words,
        chars: chars_n,
        warnings,
    };
    let mut next_top = 0.0f32;
    for (li, rl) in raw_lines.iter().enumerate() {
        let p = &paras[rl.para];
        let (line_h, baseline_in_line, ascent) = boxes[li];
        let x = match para.align {
            Align::Left => 0.0,
            Align::Center => (box_w - rl.width) / 2.0,
            Align::Right => box_w - rl.width,
        };
        let top = match uniform_h {
            Some(h) => li as f32 * h,
            None => next_top,
        };
        next_top = top + line_h;
        let baseline = top + baseline_in_line;
        let first_glyph = out.glyphs.len() as u32;
        let content_end = trimmed_end(p, rl.from, rl.to);
        let rtl = p.level % 2 == 1;
        let place = |out: &mut Vec<Glyph>, ci: usize, pen: f32| -> f32 {
            let c = &p.clusters[ci];
            let size = runs[c.run].style.size;
            let mut pen = pen;
            // Glyphs of a right-to-left cluster are stored in reverse visual order.
            let mut put = |gi: usize| {
                let g = &p.glyphs[gi];
                let adv = scale(g.advance, size, db, g.font);
                out.push(Glyph {
                    font: g.font,
                    id: g.id,
                    x: x + pen + scale(g.x_offset, size, db, g.font),
                    y: baseline - scale(g.y_offset, size, db, g.font),
                    advance: adv,
                    byte: (p.offset + c.start) as u32,
                    char_index: c.char_index,
                    word_index: c.word_index,
                    run: c.run as u32,
                    size,
                    color: p.kinds[gi],
                });
                pen += adv;
            };
            if c.level % 2 == 1 {
                c.glyphs.clone().rev().for_each(&mut put);
            } else {
                c.glyphs.clone().for_each(&mut put);
            }
            pen
        };
        // Trailing whitespace takes the paragraph direction (UAX #9 L1) and sits
        // outside the line's width: after the content, or before it when
        // right-to-left.
        if rtl && content_end < rl.to {
            let ws: f32 = p.clusters[content_end..rl.to]
                .iter()
                .map(|c| c.advance)
                .sum();
            let mut pen = -ws;
            for ci in (content_end..rl.to).rev() {
                pen = place(&mut out.glyphs, ci, pen);
            }
        }
        // The content in visual order (UAX #9 L2). Rule L1 first: a tab, and the
        // whitespace and bidi controls before it, take the paragraph level.
        let mut levels: Vec<u8> = p.clusters[rl.from..content_end]
            .iter()
            .map(|c| c.level)
            .collect();
        for k in 0..levels.len() {
            if p.clusters[rl.from + k].tab {
                levels[k] = p.level;
                let mut j = k;
                while j > 0 {
                    let c = &p.clusters[rl.from + j - 1];
                    if !(c.whitespace || c.control) {
                        break;
                    }
                    levels[j - 1] = p.level;
                    j -= 1;
                }
            }
        }
        // Letter spacing: every visible content cluster but the logically last
        // one adds its spacing to exactly one gap between visible clusters, so
        // the drawn width is the measured width. Invisible clusters (see
        // `invisible`) are placed but neither own a gap nor split one. Inside a
        // level run a gap takes the spacing of the logically earlier of its two
        // clusters (the one on its left in a left-to-right run, on its right in
        // a right-to-left one). Each run's logically last visible cluster gives
        // its spacing to the gap at the edge of its run that faces the run
        // holding the line's logically last visible cluster.
        let vruns = bidi::visual_runs(&levels, 0..levels.len());
        let visible = |ci: usize| !p.clusters[ci].transparent;
        // Per run: its clusters in visual order and its logically last visible one.
        let runs_v: Vec<(Vec<usize>, Option<usize>)> = vruns
            .iter()
            .map(|(r, level)| {
                let ids: Vec<usize> = if level % 2 == 1 {
                    r.clone().rev().map(|k| rl.from + k).collect()
                } else {
                    r.clone().map(|k| rl.from + k).collect()
                };
                let last = r.clone().rev().map(|k| rl.from + k).find(|&ci| visible(ci));
                (ids, last)
            })
            .collect();
        let last_visible = (rl.from..content_end).rev().find(|&ci| visible(ci));
        let home = runs_v
            .iter()
            .position(|(ids, _)| last_visible.is_some_and(|l| ids.contains(&l)))
            .unwrap_or(0);
        // Visible clusters in visual order, with the index of their run.
        let seq: Vec<(usize, usize)> = runs_v
            .iter()
            .enumerate()
            .flat_map(|(j, (ids, _))| {
                ids.iter()
                    .filter(|&&ci| visible(ci))
                    .map(move |&ci| (ci, j))
            })
            .collect();
        let mut pen = 0.0f32;
        let mut s = 0;
        for (ids, _) in &runs_v {
            for &ci in ids {
                pen = place(&mut out.glyphs, ci, pen);
                if !visible(ci) {
                    continue;
                }
                let (_, j) = seq[s];
                s += 1;
                let Some(&(next, nj)) = seq.get(s) else {
                    continue;
                };
                let owner = if nj == j {
                    ci.min(next)
                } else if j < home {
                    runs_v[j].1.unwrap_or(ci)
                } else {
                    runs_v[nj].1.unwrap_or(next)
                };
                pen += p.clusters[owner].spacing;
            }
        }
        if !rtl {
            for ci in content_end..rl.to {
                pen = place(&mut out.glyphs, ci, pen);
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
            ascent,
            byte_range: bs as u32..be as u32,
            glyphs: first_glyph..out.glyphs.len() as u32,
            rtl,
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

/// End (exclusive) of the clusters of `[from, end)` that take letter spacing: up
/// to the last visible one, as invisible clusters at the end add none.
fn spaced_end(p: &Para, from: usize, end: usize) -> usize {
    let mut e = end;
    while e > from && p.clusters[e - 1].transparent {
        e -= 1;
    }
    e
}

fn line_width(p: &Para, from: usize, to: usize) -> f32 {
    let e = trimmed_end(p, from, to);
    if e == from {
        return 0.0;
    }
    let mut w = 0.0f32;
    for c in &p.clusters[from..e] {
        w += c.advance;
    }
    w + p.spacing(from, spaced_end(p, from, e))
}

fn break_paragraph(
    text: &str,
    pi: usize,
    p: &Para,
    break_mode: BreakMode,
    max_width: Option<f32>,
    out: &mut Vec<RawLine>,
) {
    let first_line = out.len();
    let n = p.clusters.len();
    let push = |out: &mut Vec<RawLine>, from: usize, to: usize| {
        out.push(RawLine {
            para: pi,
            from,
            to,
            width: line_width(p, from, to),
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
    let mut cands: Vec<usize> = linebreak::opportunities(para_text, break_mode)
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
            if run.width(p) <= max {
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
                    if t.width(p) <= max {
                        r = t;
                        k += 1;
                    } else {
                        break;
                    }
                }
                if k == c && r.width(p) <= max {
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
    /// End (exclusive) of the content without trailing whitespace and invisible
    /// clusters (see `spaced_end`).
    spaced_end: usize,
}

impl Running {
    fn new(start: usize) -> Self {
        Running {
            start,
            pos: start,
            sum_all: 0.0,
            sum_trim: 0.0,
            trim_end: start,
            spaced_end: start,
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
                if !c.transparent {
                    self.spaced_end = self.pos;
                }
            }
        }
    }

    /// Same value as `line_width(p, start, pos)`.
    fn width(&self, p: &Para) -> f32 {
        if self.trim_end == self.start {
            return 0.0;
        }
        self.sum_trim + p.spacing(self.start, self.spaced_end)
    }
}
