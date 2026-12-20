//! Tick arithmetic, frame rates and the time-expression grammar.
//!
//! Time is an integer number of ticks internally; seconds only appear at the
//! JSON boundary. Everything here is exact integer math except the
//! seconds/ticks conversions.

use std::ops::{Add, Sub};

/// Ticks per second. Divisible by every common frame rate (24, 25, 30, 50, 60,
/// 24000/1001, 30000/1001, 60000/1001).
pub const TICKS_PER_SECOND: i64 = 705_600_000;

/// A point or span of time in ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticks(pub i64);

impl Ticks {
    /// Converts seconds to ticks, rounding half away from zero.
    pub fn from_seconds(s: f64) -> Ticks {
        Ticks((s * TICKS_PER_SECOND as f64).round() as i64)
    }

    pub fn seconds(self) -> f64 {
        self.0 as f64 / TICKS_PER_SECOND as f64
    }
}

impl Add for Ticks {
    type Output = Ticks;
    fn add(self, rhs: Ticks) -> Ticks {
        Ticks(self.0 + rhs.0)
    }
}

impl Sub for Ticks {
    type Output = Ticks;
    fn sub(self, rhs: Ticks) -> Ticks {
        Ticks(self.0 - rhs.0)
    }
}

/// A frame rate as a rational number of frames per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fps {
    pub num: u32,
    pub den: u32,
}

impl Fps {
    fn is_valid(self) -> bool {
        self.num > 0 && self.den > 0
    }

    /// Ticks per frame, or `None` when the rate is degenerate or a frame is not
    /// a whole number of ticks.
    pub fn frame_ticks(self) -> Option<i64> {
        if !self.is_valid() {
            return None;
        }
        let total = TICKS_PER_SECOND as i128 * self.den as i128;
        let num = self.num as i128;
        (total % num == 0).then(|| (total / num) as i64)
    }

    /// Snaps `t` to the nearest frame boundary; exact halves round up.
    ///
    /// For a degenerate rate (zero numerator or denominator) `t` is returned
    /// unchanged.
    pub fn snap(self, t: Ticks) -> Ticks {
        if !self.is_valid() {
            return t;
        }
        let (num, den) = (self.num as i128, self.den as i128);
        let tps = TICKS_PER_SECOND as i128;
        // frame = floor(t * num / (den * tps) + 1/2)
        let frame = (2 * t.0 as i128 * num + den * tps).div_euclid(2 * den * tps);
        // boundary = round_half_up(frame * den * tps / num)
        let boundary = (2 * frame * den * tps + num).div_euclid(2 * num);
        Ticks(boundary as i64)
    }

    /// Index of the frame that contains `t` (the greatest frame whose start is
    /// at or before `t`). Times before zero and degenerate rates give 0.
    pub fn frame_of(self, t: Ticks) -> u64 {
        if !self.is_valid() || t.0 <= 0 {
            return 0;
        }
        let frame = t.0 as i128 * self.num as i128 / (self.den as i128 * TICKS_PER_SECOND as i128);
        frame as u64
    }
}

/// What a time expression is measured from.
#[derive(Clone, Debug, PartialEq)]
pub enum Anchor {
    /// `<id>.start`
    NodeStart(String),
    /// `<id>.end`
    NodeEnd(String),
    /// `<id>.at(<p>%)`, with `p` as written (0..=100).
    NodeAt(String, f64),
    /// `@<marker>`
    Marker(String),
    /// `<captions id>.word("<text>"[, <k>]).start|end`; `occurrence` is 1-based.
    Word {
        node: String,
        text: String,
        occurrence: Option<u32>,
        end: bool,
    },
}

/// A parsed time expression.
#[derive(Clone, Debug, PartialEq)]
pub enum TimeExpr {
    /// A plain number of seconds written as a string.
    Seconds(f64),
    /// An anchor plus a signed offset in seconds.
    Anchored { anchor: Anchor, offset: f64 },
}

/// A parsed `at` of an animation, relative to the owning node.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalAt {
    Seconds(f64),
    /// `start + n`
    FromStart(f64),
    /// `end - n`: `n` seconds before the end
    FromEnd(f64),
}

struct Cursor<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Cursor { s, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.s[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn eat_str(&mut self, lit: &str) -> bool {
        if self.rest().starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) -> bool {
        let before = self.pos;
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
        self.pos > before
    }

    fn at_end(&self) -> bool {
        self.pos == self.s.len()
    }

    /// `[A-Za-z_][A-Za-z0-9_-]*`
    fn ident(&mut self) -> Option<String> {
        let start = self.pos;
        match self.peek() {
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                self.bump();
            }
            _ => return None,
        }
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            self.bump();
        }
        Some(self.s[start..self.pos].to_string())
    }

    /// Unsigned decimal: `digits[.digits]`.
    fn number(&mut self) -> Option<f64> {
        let start = self.pos;
        let digits = |c: &mut Cursor| {
            let from = c.pos;
            while c.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                c.bump();
            }
            c.pos > from
        };
        if !digits(self) {
            return None;
        }
        if self.peek() == Some('.') {
            let save = self.pos;
            self.bump();
            if !digits(self) {
                self.pos = save;
            }
        }
        self.s[start..self.pos]
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
    }

    /// `"..."` with `\"` and `\\` escapes.
    fn string(&mut self) -> Result<String, String> {
        if !self.eat('"') {
            return Err("expected a quoted string".into());
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err("unterminated string".into()),
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some(c @ ('"' | '\\')) => out.push(c),
                    _ => return Err("only \\\" and \\\\ are valid escapes".into()),
                },
                Some(c) => out.push(c),
            }
        }
    }

    /// Optional ` + n` / ` - n` after at least one whitespace; must reach the end.
    fn offset_and_end(&mut self) -> Result<Option<f64>, String> {
        if self.at_end() {
            return Ok(None);
        }
        if !self.skip_ws() {
            return Err(format!("unexpected text {:?}", self.rest()));
        }
        if self.at_end() {
            return Ok(None);
        }
        let sign = match self.bump() {
            Some('+') => 1.0,
            Some('-') => -1.0,
            _ => return Err(format!("expected `+` or `-` before {:?}", self.rest())),
        };
        self.skip_ws();
        let n = self
            .number()
            .ok_or_else(|| "expected a non-negative number after the sign".to_string())?;
        self.skip_ws();
        if !self.at_end() {
            return Err(format!("unexpected text {:?}", self.rest()));
        }
        Ok(Some(sign * n))
    }
}

/// Parses a time expression string such as `v1.end - 0.5`, `@cta + 0.2`,
/// `v1.at(75%)` or `cap.word("hello", 2).start`. A bare non-negative number
/// parses as [`TimeExpr::Seconds`].
pub fn parse_time_expr(s: &str) -> Result<TimeExpr, String> {
    let mut c = Cursor::new(s.trim());
    if c.at_end() {
        return Err("empty time expression".into());
    }
    if c.peek().is_some_and(|ch| ch.is_ascii_digit()) {
        let n = c.number().ok_or("invalid number")?;
        c.skip_ws();
        return if c.at_end() {
            Ok(TimeExpr::Seconds(n))
        } else {
            Err(format!("unexpected text {:?} after number", c.rest()))
        };
    }
    let anchor = if c.eat('@') {
        let name = c.ident().ok_or("expected a marker name after `@`")?;
        Anchor::Marker(name)
    } else {
        let node = c
            .ident()
            .ok_or_else(|| format!("expected a node id or `@marker` in {s:?}"))?;
        if !c.eat('.') {
            return Err(format!(
                "expected `.start`, `.end`, `.at(p%)` or `.word(..)` after `{node}`"
            ));
        }
        if c.eat_str("start") {
            Anchor::NodeStart(node)
        } else if c.eat_str("end") {
            Anchor::NodeEnd(node)
        } else if c.eat_str("at(") {
            c.skip_ws();
            let p = c.number().ok_or("expected a percentage inside `at(..)`")?;
            c.skip_ws();
            if !c.eat('%') {
                return Err("expected `%` inside `at(..)`".into());
            }
            c.skip_ws();
            if !c.eat(')') {
                return Err("expected `)` to close `at(..)`".into());
            }
            if p > 100.0 {
                return Err(format!("`at({p}%)` is out of range 0..=100"));
            }
            Anchor::NodeAt(node, p)
        } else if c.eat_str("word(") {
            c.skip_ws();
            let text = c.string()?;
            c.skip_ws();
            let occurrence = if c.eat(',') {
                c.skip_ws();
                let k = c.number().ok_or("expected an occurrence number")?;
                if k.fract() != 0.0 || k < 1.0 || k > u32::MAX as f64 {
                    return Err("the word occurrence must be an integer >= 1".into());
                }
                c.skip_ws();
                Some(k as u32)
            } else {
                None
            };
            if !c.eat(')') {
                return Err("expected `)` to close `word(..)`".into());
            }
            let end = if c.eat_str(".start") {
                false
            } else if c.eat_str(".end") {
                true
            } else {
                return Err("expected `.start` or `.end` after `word(..)`".into());
            };
            Anchor::Word {
                node,
                text,
                occurrence,
                end,
            }
        } else {
            return Err(format!(
                "unknown anchor after `{node}.`; expected start, end, at(p%) or word(..)"
            ));
        }
    };
    let offset = c.offset_and_end()?.unwrap_or(0.0);
    Ok(TimeExpr::Anchored { anchor, offset })
}

/// Parses an animation `at` string: `start`, `start + n`, `end`, `end - n`, or
/// a bare non-negative number of seconds.
pub fn parse_local_at(s: &str) -> Result<LocalAt, String> {
    let mut c = Cursor::new(s.trim());
    if c.peek().is_some_and(|ch| ch.is_ascii_digit()) {
        let n = c.number().ok_or("invalid number")?;
        c.skip_ws();
        return if c.at_end() {
            Ok(LocalAt::Seconds(n))
        } else {
            Err(format!("unexpected text {:?} after number", c.rest()))
        };
    }
    let from_start = if c.eat_str("start") {
        true
    } else if c.eat_str("end") {
        false
    } else {
        return Err(format!(
            "expected a number, `start + n` or `end - n`, got {s:?}"
        ));
    };
    // The sign is read from the sign bit so that `end + 0` and `start - 0` are
    // rejected like any other wrong-direction offset.
    match (from_start, c.offset_and_end()?) {
        (true, None) => Ok(LocalAt::FromStart(0.0)),
        (false, None) => Ok(LocalAt::FromEnd(0.0)),
        (true, Some(o)) if o.is_sign_positive() => Ok(LocalAt::FromStart(o)),
        (false, Some(o)) if o.is_sign_negative() => Ok(LocalAt::FromEnd(-o)),
        (true, Some(_)) => Err("`start` can only be followed by `+ n`".into()),
        (false, Some(_)) => Err("`end` can only be followed by `- n`".into()),
    }
}
