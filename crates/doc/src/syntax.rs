//! Syntax checks for values the document keeps as strings: colors, SVG path
//! data and easing names.

use crate::model::Ease;
use crate::scene::{EaseDir, EaseFamily, Easing, Rgba};

/// Parses `#rgb`, `#rrggbb` or `#rrggbbaa` to non-premultiplied RGBA.
pub fn parse_color(s: &str) -> Result<Rgba, String> {
    let bad = || format!("{s:?} is not a color; write #rgb, #rrggbb or #rrggbbaa");
    let hex = s.strip_prefix('#').ok_or_else(bad)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    };
    let b = hex.as_bytes();
    let pair = |i: usize| nib(b[i]) * 16 + nib(b[i + 1]);
    match b.len() {
        3 => Ok([nib(b[0]) * 17, nib(b[1]) * 17, nib(b[2]) * 17, 255]),
        6 => Ok([pair(0), pair(2), pair(4), 255]),
        8 => Ok([pair(0), pair(2), pair(4), pair(6)]),
        _ => Err(bad()),
    }
}

// ---------------------------------------------------------------------------
// SVG path data
// ---------------------------------------------------------------------------

/// The most segments (commands and their implicit repetitions) one path
/// may have, so measuring and drawing it stays bounded.
pub const MAX_PATH_SEGMENTS: usize = 10_000;

/// Checks SVG path-data syntax: known commands, the right number of numeric
/// arguments (with implicit repetition), arc flags, and a leading moveto,
/// and that there are at most [`MAX_PATH_SEGMENTS`] segments.
pub fn validate_path_data(d: &str) -> Result<(), String> {
    let b = d.as_bytes();
    let mut i = 0;
    let mut first = true;
    let mut segments = 0usize;
    let mut count = || {
        segments += 1;
        if segments > MAX_PATH_SEGMENTS {
            Err(format!(
                "path data has more than {MAX_PATH_SEGMENTS} segments; simplify the path"
            ))
        } else {
            Ok(())
        }
    };
    loop {
        skip_ws(b, &mut i);
        if i >= b.len() {
            break;
        }
        let c = b[i];
        if !c.is_ascii_alphabetic() {
            return Err(format!(
                "unexpected {:?} at position {i}; a command letter was expected",
                char_at(d, i)
            ));
        }
        let arity = match c.to_ascii_uppercase() {
            b'M' | b'L' | b'T' => 2,
            b'H' | b'V' => 1,
            b'C' => 6,
            b'S' | b'Q' => 4,
            b'A' => 7,
            b'Z' => 0,
            _ => {
                return Err(format!(
                    "unknown path command {:?} at position {i}",
                    c as char
                ))
            }
        };
        if first && !matches!(c, b'M' | b'm') {
            return Err("path data must start with a moveto (`M` or `m`)".into());
        }
        first = false;
        i += 1;
        if arity == 0 {
            count()?;
            skip_ws(b, &mut i);
            if i < b.len() && starts_number(b[i]) {
                return Err(format!("numbers after `{}` at position {i}", c as char));
            }
            continue;
        }
        let is_arc = c.eq_ignore_ascii_case(&b'A');
        loop {
            count()?;
            for arg in 0..arity {
                skip_ws(b, &mut i);
                if arg > 0 {
                    // an optional comma between arguments
                    if i < b.len() && b[i] == b',' {
                        i += 1;
                        skip_ws(b, &mut i);
                    }
                }
                let is_flag = is_arc && (arg == 3 || arg == 4);
                let ok = if is_flag {
                    flag(b, &mut i)
                } else {
                    number(b, &mut i)
                };
                if !ok {
                    return Err(format!(
                        "`{}` expects {arity} numbers per segment; argument {} is missing or invalid at position {i}",
                        c as char,
                        arg + 1
                    ));
                }
            }
            // another implicit segment?
            let save = i;
            skip_ws(b, &mut i);
            let mut comma = false;
            if i < b.len() && b[i] == b',' {
                comma = true;
                i += 1;
                skip_ws(b, &mut i);
            }
            if i < b.len() && starts_number(b[i]) {
                continue;
            }
            if comma {
                return Err(format!("dangling comma at position {save}"));
            }
            break;
        }
    }
    if first {
        return Err("path data is empty".into());
    }
    Ok(())
}

fn char_at(s: &str, i: usize) -> char {
    s[i..].chars().next().unwrap_or('?')
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r' | 0x0c) {
        *i += 1;
    }
}

fn starts_number(c: u8) -> bool {
    c.is_ascii_digit() || matches!(c, b'.' | b'+' | b'-')
}

fn flag(b: &[u8], i: &mut usize) -> bool {
    if *i < b.len() && (b[*i] == b'0' || b[*i] == b'1') {
        *i += 1;
        true
    } else {
        false
    }
}

/// `[+-]? (digits [. digits?] | . digits) ([eE] [+-]? digits)?`
fn number(b: &[u8], i: &mut usize) -> bool {
    let mut p = *i;
    if p < b.len() && (b[p] == b'+' || b[p] == b'-') {
        p += 1;
    }
    let digits = |p: &mut usize| {
        let from = *p;
        while *p < b.len() && b[*p].is_ascii_digit() {
            *p += 1;
        }
        *p > from
    };
    let int = digits(&mut p);
    let mut frac = false;
    if p < b.len() && b[p] == b'.' {
        p += 1;
        frac = digits(&mut p);
    }
    if !int && !frac {
        return false;
    }
    if p < b.len() && (b[p] == b'e' || b[p] == b'E') {
        let mut q = p + 1;
        if q < b.len() && (b[q] == b'+' || b[q] == b'-') {
            q += 1;
        }
        if digits(&mut q) {
            p = q;
        }
    }
    *i = p;
    true
}

// ---------------------------------------------------------------------------
// Easing
// ---------------------------------------------------------------------------

const DEFAULT_STIFFNESS: f64 = 170.0;
const DEFAULT_DAMPING: f64 = 26.0;
const DEFAULT_MASS: f64 = 1.0;
const MAX_STEPS: u32 = 10_000;
/// The highest wiggle frequency, in wiggles per second.
pub const MAX_WIGGLE_FREQ: f64 = 60.0;

/// Whether `freq` is a valid wiggle frequency: above 0 and at most
/// [`MAX_WIGGLE_FREQ`].
pub fn is_wiggle_freq(freq: f64) -> bool {
    freq.is_finite() && freq > 0.0 && freq <= MAX_WIGGLE_FREQ
}

/// Parses an easing name, spring or wiggle object. A wiggle comes back with
/// `cycles` set to its frequency; the caller multiplies it by the length of
/// the segment in seconds.
pub fn parse_easing(e: &Ease) -> Result<Easing, String> {
    match e {
        Ease::Name(name) => parse_ease_name(name),
        Ease::Spring(s) => spring(s.stiffness, s.damping, s.mass),
        Ease::Wiggle(w) => {
            if is_wiggle_freq(w.freq) {
                Ok(Easing::Wiggle {
                    cycles: w.freq as f32,
                    seed: w.seed,
                })
            } else {
                Err(format!(
                    "wiggle `freq` must be above 0 and at most {MAX_WIGGLE_FREQ}, got {}",
                    w.freq
                ))
            }
        }
    }
}

fn spring(
    stiffness: Option<f64>,
    damping: Option<f64>,
    mass: Option<f64>,
) -> Result<Easing, String> {
    let get = |v: Option<f64>, default: f64, name: &str| -> Result<f32, String> {
        let v = v.unwrap_or(default);
        if v.is_finite() && v > 0.0 {
            Ok(v as f32)
        } else {
            Err(format!("spring {name} must be a positive number, got {v}"))
        }
    };
    Ok(Easing::Spring {
        stiffness: get(stiffness, DEFAULT_STIFFNESS, "stiffness")?,
        damping: get(damping, DEFAULT_DAMPING, "damping")?,
        mass: get(mass, DEFAULT_MASS, "mass")?,
    })
}

fn parse_ease_name(name: &str) -> Result<Easing, String> {
    let unknown = || {
        format!(
            "unknown easing {name:?}; use linear, spring, {{in,out,in-out}}-{{quad,cubic,quart,quint,sine,expo,circ,back}}, cubic-bezier(a,b,c,d) or steps(n)"
        )
    };
    let n = name.trim();
    if n == "linear" {
        return Ok(Easing::Linear);
    }
    if n == "spring" {
        return spring(None, None, None);
    }
    if let Some(args) = call_args(n, "cubic-bezier") {
        let nums: Result<Vec<f64>, _> = args.split(',').map(|p| p.trim().parse::<f64>()).collect();
        let nums =
            nums.map_err(|_| format!("cubic-bezier arguments must be numbers in {name:?}"))?;
        let &[x1, y1, x2, y2] = &nums[..] else {
            return Err(format!(
                "cubic-bezier takes four numbers, got {}",
                nums.len()
            ));
        };
        if ![x1, y1, x2, y2].iter().all(|v| v.is_finite()) {
            return Err("cubic-bezier arguments must be finite".into());
        }
        if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
            return Err("cubic-bezier x values must be within 0..=1".into());
        }
        return Ok(Easing::CubicBezier {
            x1: x1 as f32,
            y1: y1 as f32,
            x2: x2 as f32,
            y2: y2 as f32,
        });
    }
    if let Some(args) = call_args(n, "steps") {
        let count: u32 = args
            .trim()
            .parse()
            .map_err(|_| format!("steps takes a whole number, got {:?}", args.trim()))?;
        if count == 0 || count > MAX_STEPS {
            return Err(format!("steps(n) needs 1 <= n <= {MAX_STEPS}"));
        }
        return Ok(Easing::Steps(count));
    }
    let (dir, rest) = if let Some(r) = n.strip_prefix("in-out-") {
        (EaseDir::InOut, r)
    } else if let Some(r) = n.strip_prefix("in-") {
        (EaseDir::In, r)
    } else if let Some(r) = n.strip_prefix("out-") {
        (EaseDir::Out, r)
    } else {
        return Err(unknown());
    };
    let family = match rest {
        "quad" => EaseFamily::Quad,
        "cubic" => EaseFamily::Cubic,
        "quart" => EaseFamily::Quart,
        "quint" => EaseFamily::Quint,
        "sine" => EaseFamily::Sine,
        "expo" => EaseFamily::Expo,
        "circ" => EaseFamily::Circ,
        "back" => EaseFamily::Back,
        _ => return Err(unknown()),
    };
    Ok(Easing::Ease(dir, family))
}

/// The inside of `name(...)`.
fn call_args<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    s.strip_prefix(name)?.strip_prefix('(')?.strip_suffix(')')
}
