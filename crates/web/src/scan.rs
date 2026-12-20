//! A minimal HTML tag scanner, enough to read the timing attributes of an
//! HTML composition without running it.
//!
//! [`scan_elements`] walks the text once and returns every start tag with its
//! attributes. It skips comments, doctypes, processing instructions and end
//! tags; treats the contents of `<script>`, `<style>`, `<noscript>` and the
//! other raw-text elements as text (so `"<div"` inside a script is not an
//! element, including the `<!-- <script>` escapes of script text); and reads
//! double-quoted, single-quoted and unquoted attribute values (a `>` inside
//! quotes does not end the tag). Elements inside a `<template>` are marked
//! [`Element::inert`]: a browser does not render or load them.
//!
//! [`scan_composition`] reads a composition in the same single pass, keeping
//! only what it needs: the root (the first element with
//! `data-composition-id`), its size and duration, the timed `<audio>` and
//! `<video>` elements, nested compositions, and everything the page would
//! load from the network. It never fetches or executes anything. Time and
//! memory are linear in the input.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

/// One start tag.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// The tag name, in lowercase.
    pub tag: String,
    /// Attributes by lowercase name, values with character references
    /// decoded. When a name repeats, the first value wins (as in browsers).
    pub attrs: BTreeMap<String, String>,
    /// Byte offset of the `<` that starts the tag.
    pub offset: usize,
    /// Inside a `<template>`: not rendered, nothing loaded.
    pub inert: bool,
    /// For a raw-text element (`script`, `style`, ...), the byte range of its
    /// text.
    pub content: Option<Range<usize>>,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(String::as_str)
    }
}

/// Elements whose contents are text up to the matching end tag.
/// (`noscript` is, too, in a browser with scripting on.)
const RAW_TEXT: [&str; 9] = [
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
];

enum Token {
    Start(Element),
    End(String),
}

/// The tokens of a text, in order; one pass, no lookbehind.
struct Tokens<'a> {
    html: &'a str,
    pos: usize,
    /// Open `<template>` elements.
    templates: usize,
}

fn starts_ci(b: &[u8], at: usize, needle: &[u8]) -> bool {
    b.len() >= at + needle.len() && b[at..at + needle.len()].eq_ignore_ascii_case(needle)
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

/// Whether the byte at `at` ends a tag name (or the text ends there).
fn name_ends(b: &[u8], at: usize) -> bool {
    b.get(at)
        .is_none_or(|&c| is_space(c) || c == b'/' || c == b'>')
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        let html = self.html;
        let b = html.as_bytes();
        loop {
            let start = self.pos + html[self.pos..].find('<')?;
            if b[start..].starts_with(b"<!--") {
                self.pos = match html[start + 4..].find("-->") {
                    Some(e) => start + 4 + e + 3,
                    None => b.len(),
                };
                continue;
            }
            if b.get(start + 1) == Some(&b'/') {
                let name_start = start + 2;
                let mut i = name_start;
                while i < b.len() && !name_ends(b, i) {
                    i += 1;
                }
                self.pos = match html[start..].find('>') {
                    Some(e) => start + e + 1,
                    None => b.len(),
                };
                if i > name_start && b[name_start].is_ascii_alphabetic() {
                    let tag = html[name_start..i].to_ascii_lowercase();
                    if tag == "template" {
                        self.templates = self.templates.saturating_sub(1);
                    }
                    return Some(Token::End(tag));
                }
                continue;
            }
            if matches!(b.get(start + 1), Some(b'!') | Some(b'?')) {
                self.pos = match html[start..].find('>') {
                    Some(e) => start + e + 1,
                    None => b.len(),
                };
                continue;
            }
            if !b.get(start + 1).is_some_and(u8::is_ascii_alphabetic) {
                self.pos = start + 1;
                continue;
            }
            // An unterminated tag: nothing after it is markup.
            let Some((mut element, end)) = parse_tag(html, start) else {
                self.pos = b.len();
                return None;
            };
            element.inert = self.templates > 0;
            self.pos = end;
            if RAW_TEXT.contains(&element.tag.as_str()) {
                let text_end = if element.tag == "script" {
                    script_end(b, end)
                } else {
                    raw_text_end(b, end, element.tag.as_bytes())
                };
                element.content = Some(end..text_end);
                self.pos = text_end;
            }
            if element.tag == "template" {
                self.templates += 1;
            }
            return Some(Token::Start(element));
        }
    }
}

/// Where the text of a raw-text element `tag` that starts at `from` ends:
/// at its end tag `</tag` followed by whitespace, `/` or `>`, or at the end.
fn raw_text_end(b: &[u8], from: usize, tag: &[u8]) -> usize {
    let mut i = from;
    while i < b.len() {
        if b[i] == b'<'
            && b.get(i + 1) == Some(&b'/')
            && starts_ci(b, i + 2, tag)
            && name_ends(b, i + 2 + tag.len())
        {
            return i;
        }
        i += 1;
    }
    b.len()
}

/// Where script text that starts at `from` ends, following the script data
/// states of the HTML tokenizer: after `<!--` the text is "escaped", and
/// inside an escaped `<script>` ("double escaped") a `</script>` does not end
/// the script; `-->` returns to plain script data.
fn script_end(b: &[u8], from: usize) -> usize {
    #[derive(PartialEq)]
    enum State {
        Data,
        Escaped,
        Double,
    }
    let mut state = State::Data;
    let mut i = from;
    while i < b.len() {
        match b[i] {
            b'<' => {
                if state == State::Data && b[i..].starts_with(b"<!--") {
                    state = State::Escaped;
                    i += 4;
                    continue;
                }
                if b.get(i + 1) == Some(&b'/')
                    && starts_ci(b, i + 2, b"script")
                    && name_ends(b, i + 8)
                {
                    if state == State::Double {
                        state = State::Escaped;
                        i += 8;
                        continue;
                    }
                    return i;
                }
                if state == State::Escaped && starts_ci(b, i + 1, b"script") && name_ends(b, i + 7)
                {
                    state = State::Double;
                    i += 7;
                    continue;
                }
            }
            b'-' if state != State::Data && b[i..].starts_with(b"-->") => {
                state = State::Data;
                i += 3;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Every start tag of `html`, in document order.
pub fn scan_elements(html: &str) -> Vec<Element> {
    tokens(html)
        .filter_map(|t| match t {
            Token::Start(e) => Some(e),
            Token::End(_) => None,
        })
        .collect()
}

fn tokens(html: &str) -> Tokens<'_> {
    Tokens {
        html,
        pos: 0,
        templates: 0,
    }
}

/// Parses the start tag at `start` (a `<` followed by a letter). Returns the
/// element and the offset just after its `>`, or `None` when the text ends
/// inside the tag.
fn parse_tag(html: &str, start: usize) -> Option<(Element, usize)> {
    let b = html.as_bytes();
    let mut i = start + 1;
    while i < b.len() && !name_ends(b, i) {
        i += 1;
    }
    let tag = html[start + 1..i].to_ascii_lowercase();
    let mut attrs = BTreeMap::new();
    loop {
        while i < b.len() && (is_space(b[i]) || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        if b[i] == b'>' {
            break;
        }
        // The name: a leading `=` belongs to it, as in the HTML tokenizer.
        let name_start = i;
        i += 1;
        while i < b.len() && !is_space(b[i]) && !matches!(b[i], b'/' | b'>' | b'=') {
            i += 1;
        }
        let name = html[name_start..i].to_ascii_lowercase();
        let mut j = i;
        while j < b.len() && is_space(b[j]) {
            j += 1;
        }
        let mut value = String::new();
        if j < b.len() && b[j] == b'=' {
            j += 1;
            while j < b.len() && is_space(b[j]) {
                j += 1;
            }
            if j >= b.len() {
                return None;
            }
            if b[j] == b'"' || b[j] == b'\'' {
                let quote = b[j] as char;
                let close = html[j + 1..].find(quote)?;
                value = decode_entities(&html[j + 1..j + 1 + close]);
                i = j + 1 + close + 1;
            } else {
                let v_start = j;
                while j < b.len() && !is_space(b[j]) && b[j] != b'>' {
                    j += 1;
                }
                value = decode_entities(&html[v_start..j]);
                i = j;
            }
        }
        attrs.entry(name).or_insert(value);
    }
    Some((
        Element {
            tag,
            attrs,
            offset: start,
            inert: false,
            content: None,
        },
        i + 1,
    ))
}

/// The longest character reference this decoder reads, `&` to `;`
/// (`&#x10FFFF;` is 10 bytes); the `;` is looked for only this far, so
/// decoding is linear in the input.
const MAX_REFERENCE: usize = 14;

/// Decodes `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;` and numeric
/// character references; anything else is kept as written.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        let window = &tail.as_bytes()[..tail.len().min(MAX_REFERENCE)];
        let decoded = window.iter().position(|&c| c == b';').and_then(|e| {
            let name = &tail[1..e];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => {
                    let num = name.strip_prefix('#')?;
                    let code = match num.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => num.parse::<u32>().ok()?,
                    };
                    char::from_u32(code)
                }
            }?;
            Some((c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &tail[len..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `s` for a message: control characters replaced by `?`, and at most 120
/// characters (then `...`).
pub fn printable(s: &str) -> String {
    let mut out: String = s
        .chars()
        .take(120)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if s.chars().nth(120).is_some() {
        out.push_str("...");
    }
    out
}

/// An HTML composition as far as a static reading can tell.
#[derive(Clone, Debug, PartialEq)]
pub struct Composition {
    /// The root's `data-composition-id`.
    pub id: String,
    /// The root's `data-width` and `data-height`.
    pub width: u32,
    pub height: u32,
    /// The root's `data-duration`, when present.
    pub duration: Option<f64>,
    /// Timed `<audio>` and `<video>` elements (with a numeric `data-start`
    /// and a `src`), in document order.
    pub media: Vec<MediaElement>,
    /// Nested compositions inside the root: the `data-composition-src` of an
    /// external one, `#<id>` for one written inline.
    pub nested: Vec<String>,
    /// `src` of every `<script>` loaded from the network, as the request
    /// Chrome makes for it (see [`network_url`]).
    pub network_scripts: Vec<String>,
    /// Everything the page loads from the network (scripts included), with
    /// what asks for it, without repeats.
    pub network: Vec<NetworkRef>,
    /// What was found but cannot be used, one sentence each (at most
    /// [`MAX_NOTES`], then one that counts the rest).
    pub notes: Vec<String>,
}

/// A network address the page loads.
#[derive(Clone, Debug, PartialEq)]
pub struct NetworkRef {
    /// The URL as requested (see [`network_url`]).
    pub url: String,
    /// What loads it, e.g. `<script>` or `<style> url()`.
    pub what: String,
}

/// A timed `<audio>` or `<video>` element.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaElement {
    /// `audio` or `video`.
    pub tag: String,
    /// The `id` attribute, if any.
    pub id: Option<String>,
    /// The `src` attribute as written.
    pub src: String,
    /// `data-start`, seconds.
    pub start: f64,
    /// `data-duration`, when present.
    pub duration: Option<f64>,
    /// `data-media-start`: the offset into the source, default 0.
    pub media_start: f64,
    /// `data-volume`, default 1, kept within 0..=3.98 (+12 dB).
    pub volume: f64,
    /// `data-fade-in` and `data-fade-out`, seconds, default 0.
    pub fade_in: f64,
    pub fade_out: f64,
    /// Whether the element has the `muted` attribute.
    pub muted: bool,
}

/// The largest `data-volume` (+12 dB); larger values are clamped to it.
pub const MAX_VOLUME: f64 = 3.98;

/// The most notes kept; the rest are counted in one more note.
pub const MAX_NOTES: usize = 100;

/// Why a composition cannot be read.
#[derive(Clone, Debug, PartialEq)]
pub enum CompositionError {
    /// No element has `data-composition-id`.
    NoRoot,
    /// The only roots are inside a `<template>`: a sub-composition file.
    RootInTemplate,
    /// The root's size or duration is unusable (the message says which).
    Invalid(String),
}

impl fmt::Display for CompositionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompositionError::NoRoot => {
                write!(f, "no element has a data-composition-id attribute")
            }
            CompositionError::RootInTemplate => write!(
                f,
                "the composition root is inside a <template>, so this is a sub-composition file loaded by another page (data-composition-src); import the page that uses it"
            ),
            CompositionError::Invalid(m) => f.write_str(m),
        }
    }
}

/// A plain decimal number (what a number of seconds may be written as):
/// optional sign, digits with an optional fraction, optional exponent;
/// surrounding whitespace allowed. `2s`, `0x10`, `inf` and `NaN` are not.
/// The seek shim reads `data-start` and `data-duration` by the same rule.
pub fn number(s: &str) -> Option<f64> {
    let t = s.trim().as_bytes();
    let mut i = 0;
    if matches!(t.first(), Some(b'+') | Some(b'-')) {
        i += 1;
    }
    let digits = |i: &mut usize| {
        let s = *i;
        while t.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - s
    };
    let mut n = digits(&mut i);
    if t.get(i) == Some(&b'.') {
        i += 1;
        n += digits(&mut i);
    }
    if n == 0 {
        return None;
    }
    if matches!(t.get(i), Some(b'e') | Some(b'E')) {
        i += 1;
        if matches!(t.get(i), Some(b'+') | Some(b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return None;
        }
    }
    if i != t.len() {
        return None;
    }
    std::str::from_utf8(t)
        .ok()?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

/// The leading number of `s` (`0.5x` reads as 0.5), as a browser's
/// `parseFloat` would.
fn leading_number(s: &str) -> Option<f64> {
    let t = s.trim_start();
    let mut end = 0;
    for (i, c) in t.char_indices() {
        let ok = c.is_ascii_digit()
            || c == '.'
            || ((c == '-' || c == '+') && i == 0)
            || ((c == 'e' || c == 'E') && i > 0);
        if !ok {
            break;
        }
        end = i + c.len_utf8();
    }
    (1..=end)
        .rev()
        .find_map(|n| t[..n].parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

fn describe(e: &Element) -> String {
    match e.attr("id") {
        Some(id) if !id.is_empty() => format!("<{} id=\"{}\">", e.tag, printable(id)),
        _ => format!("<{}>", e.tag),
    }
}

/// The URL Chrome requests for `src` when it names another host: absolute
/// `http(s):` or scheme-relative `//host/...` (read against the page's own
/// scheme, which is `http:` for html layers). Tabs and line breaks are
/// removed, the fragment dropped, the scheme and host lowercased, a default
/// port (`:80`, `:443`) removed, an empty path written `/`, and spaces and
/// control characters percent-encoded, as a browser does. `None` for
/// anything else.
pub fn network_url(src: &str) -> Option<String> {
    let cleaned: String = src
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let lower = cleaned.to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("http://") {
        ("http", &cleaned[7..])
    } else if lower.starts_with("https://") {
        ("https", &cleaned[8..])
    } else if let Some(rest) = cleaned.strip_prefix("//") {
        ("http", rest)
    } else {
        return None;
    };
    let rest = rest.split('#').next().unwrap_or("");
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let mut host = rest[..split].to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let default_port = if scheme == "http" { ":80" } else { ":443" };
    if let Some(h) = host.strip_suffix(default_port) {
        host = h.to_string();
    }
    let mut path = rest[split..].to_string();
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    let mut encoded = String::with_capacity(path.len());
    for c in path.chars() {
        if c == ' ' || c.is_control() {
            let mut buf = [0u8; 4];
            for byte in c.encode_utf8(&mut buf).bytes() {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        } else {
            encoded.push(c);
        }
    }
    Some(format!("{scheme}://{host}{encoded}"))
}

/// The network URLs in CSS text: `url(...)` values and `@import "..."`.
fn css_urls(css: &str) -> Vec<(String, &'static str)> {
    let b = css.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let (what, value_start) = if starts_ci(b, i, b"url(") {
            ("url()", i + 4)
        } else if starts_ci(b, i, b"@import") {
            ("@import", i + 7)
        } else {
            i += 1;
            continue;
        };
        let mut j = value_start;
        while j < b.len() && is_space(b[j]) {
            j += 1;
        }
        let value = match b.get(j) {
            Some(&q) if q == b'"' || q == b'\'' => {
                let end = css[j + 1..].find(q as char).map_or(b.len(), |e| j + 1 + e);
                let v = &css[j + 1..end];
                i = end;
                v
            }
            _ if what == "url()" => {
                let end = css[j..].find(')').map_or(b.len(), |e| j + e);
                let v = &css[j..end];
                i = end;
                v.trim()
            }
            _ => {
                i = j;
                continue;
            }
        };
        if let Some(url) = network_url(value) {
            out.push((url, what));
        }
    }
    out
}

/// Reads a composition. Fails when no element outside a `<template>` has a
/// `data-composition-id`, or when the root's `data-width`, `data-height` or
/// `data-duration` is not a positive number (size: a whole number).
pub fn read_composition(html: &str) -> Result<Composition, String> {
    scan_composition(html).map_err(|e| e.to_string())
}

/// What [`scan_composition`] collects while it walks the tokens.
struct Reader {
    root: Option<Element>,
    /// Open elements with the root's tag inside the root (the root
    /// included); 0 once the root is closed.
    root_depth: usize,
    root_closed: bool,
    template_root: bool,
    media: Vec<MediaElement>,
    nested: Vec<String>,
    network_scripts: Vec<String>,
    network: Vec<NetworkRef>,
    notes: Vec<String>,
    dropped_notes: usize,
}

impl Reader {
    fn note(&mut self, n: String) {
        if self.notes.len() < MAX_NOTES {
            self.notes.push(n);
        } else {
            self.dropped_notes += 1;
        }
    }

    fn network(&mut self, url: String, what: String) {
        if !self.network.iter().any(|n| n.url == url) {
            self.network.push(NetworkRef { url, what });
        }
    }

    fn inside_root(&self) -> bool {
        self.root.is_some() && !self.root_closed
    }

    fn start(&mut self, html: &str, e: Element) {
        if e.inert {
            if e.attrs.contains_key("data-composition-id") {
                self.template_root = true;
            }
            return;
        }
        let tag = e.tag.as_str();
        if let Some(src) = e.attr("src") {
            if let Some(url) = network_url(src) {
                if tag == "script" && !self.network_scripts.contains(&url) {
                    self.network_scripts.push(url.clone());
                }
                if matches!(
                    tag,
                    "script" | "img" | "source" | "video" | "audio" | "iframe" | "embed" | "track"
                ) {
                    self.network(url, format!("<{tag} src>"));
                }
            }
        }
        if tag == "link" {
            let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
            // These only open connections; they request no URL.
            let connects_only = rel
                .split_ascii_whitespace()
                .all(|r| r == "preconnect" || r == "dns-prefetch");
            if let Some(url) = e.attr("href").and_then(network_url) {
                if !connects_only || rel.is_empty() {
                    self.network(url, "<link href>".to_string());
                }
            }
        }
        if tag == "style" {
            if let Some(r) = e.content.clone() {
                for (url, what) in css_urls(&html[r]) {
                    self.network(url, format!("<style> {what}"));
                }
            }
        }
        if let Some(style) = e.attr("style") {
            for (url, what) in css_urls(style) {
                self.network(url, format!("style attribute {what}"));
            }
        }

        let is_media = tag == "audio" || tag == "video";
        if self.root.is_none() {
            if e.attrs.contains_key("data-composition-id") {
                self.root_depth = 1;
                self.root = Some(Element {
                    content: None,
                    ..e.clone()
                });
            }
        } else if self.inside_root() {
            if self.root.as_ref().is_some_and(|r| r.tag == e.tag) {
                self.root_depth += 1;
            }
            if let Some(src) = e.attr("data-composition-src") {
                self.nested.push(src.to_string());
            } else if let Some(cid) = e.attr("data-composition-id") {
                self.nested.push(format!("#{cid}"));
            }
            if !is_media {
                self.clip_timing(&e);
            }
        } else if let Some(cid) = e.attr("data-composition-id") {
            let first = self
                .root
                .as_ref()
                .and_then(|r| r.attr("data-composition-id"))
                .unwrap_or("")
                .to_string();
            self.note(format!(
                "{} is a second root composition \"{}\" after \"{}\" (ignored: only the first root is imported)",
                describe(&e),
                printable(cid),
                printable(&first)
            ));
        }
        if is_media {
            if let Some(m) = media_element(&e, self) {
                self.media.push(m);
            }
        }
    }

    /// Notes for timing a clip has that neither the importer nor the seek
    /// shim can read.
    fn clip_timing(&mut self, e: &Element) {
        if let Some(raw) = e.attr("data-start") {
            if number(raw).is_none() {
                self.note(format!(
                    "{} has data-start=\"{}\"; only a number of seconds is supported (a start relative to another clip is not), so it is always shown",
                    describe(e),
                    printable(raw)
                ));
                return;
            }
            if let Some(raw) = e.attr("data-duration") {
                if !number(raw).is_some_and(|v| v > 0.0) {
                    self.note(format!(
                        "{} has data-duration=\"{}\", which is not a positive number of seconds; it stays visible from its start to the end",
                        describe(e),
                        printable(raw)
                    ));
                }
            }
        }
    }

    fn end(&mut self, tag: &str) {
        if self.inside_root() && self.root.as_ref().is_some_and(|r| r.tag == tag) {
            self.root_depth -= 1;
            if self.root_depth == 0 {
                self.root_closed = true;
            }
        }
    }
}

/// Reads a composition in one pass over `html`.
pub fn scan_composition(html: &str) -> Result<Composition, CompositionError> {
    let mut r = Reader {
        root: None,
        root_depth: 0,
        root_closed: false,
        template_root: false,
        media: Vec::new(),
        nested: Vec::new(),
        network_scripts: Vec::new(),
        network: Vec::new(),
        notes: Vec::new(),
        dropped_notes: 0,
    };
    for t in tokens(html) {
        match t {
            Token::Start(e) => r.start(html, e),
            Token::End(tag) => r.end(&tag),
        }
    }
    let Some(root) = r.root.take() else {
        return Err(if r.template_root {
            CompositionError::RootInTemplate
        } else {
            CompositionError::NoRoot
        });
    };
    let id = root.attr("data-composition-id").unwrap_or("").to_string();
    let shown = printable(&id);
    let size = |name: &str| -> Result<u32, CompositionError> {
        let raw = root.attr(name).ok_or_else(|| {
            CompositionError::Invalid(format!(
                "the composition root \"{shown}\" has no {name} attribute"
            ))
        })?;
        number(raw)
            .filter(|v| *v >= 1.0 && v.fract() == 0.0 && *v <= u32::MAX as f64)
            .map(|v| v as u32)
            .ok_or_else(|| {
                CompositionError::Invalid(format!(
                    "the composition root \"{shown}\" has {name}=\"{}\", which is not a positive whole number",
                    printable(raw)
                ))
            })
    };
    let width = size("data-width")?;
    let height = size("data-height")?;
    let duration = match root.attr("data-duration") {
        None => None,
        Some(raw) => Some(number(raw).filter(|v| *v > 0.0).ok_or_else(|| {
            CompositionError::Invalid(format!(
                "the composition root \"{shown}\" has data-duration=\"{}\", which is not a positive number of seconds",
                printable(raw)
            ))
        })?),
    };
    if r.dropped_notes > 0 {
        r.notes
            .push(format!("... and {} more like these", r.dropped_notes));
    }
    Ok(Composition {
        id,
        width,
        height,
        duration,
        media: r.media,
        nested: r.nested,
        network_scripts: r.network_scripts,
        network: r.network,
        notes: r.notes,
    })
}

fn media_element(e: &Element, r: &mut Reader) -> Option<MediaElement> {
    let what = describe(e);
    let Some(raw_start) = e.attr("data-start") else {
        r.note(format!(
            "{what} has no data-start, so it is not on the timeline; it was not imported"
        ));
        return None;
    };
    let Some(start) = number(raw_start).filter(|v| *v >= 0.0) else {
        r.note(format!(
            "{what} has data-start=\"{}\"; only a number of seconds is supported (a start relative to another clip is not), so it was not imported",
            printable(raw_start)
        ));
        return None;
    };
    let src = match e.attr("src").map(str::trim) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => {
            r.note(format!(
                "{what} has no src attribute (a <source> child is not read); it was not imported"
            ));
            return None;
        }
    };
    let duration = match e.attr("data-duration") {
        None => None,
        Some(raw) => match number(raw).filter(|v| *v > 0.0) {
            Some(v) => Some(v),
            None => {
                r.note(format!(
                    "{what} has data-duration=\"{}\", which is not a positive number; the clip plays to the end of its source",
                    printable(raw)
                ));
                None
            }
        },
    };
    let media_start = match e.attr("data-media-start") {
        None => 0.0,
        Some(raw) => match number(raw).filter(|v| *v >= 0.0) {
            Some(v) => v,
            None => {
                r.note(format!(
                    "{what} has data-media-start=\"{}\", which is not a number of seconds; 0 is used",
                    printable(raw)
                ));
                0.0
            }
        },
    };
    let volume = match e.attr("data-volume") {
        None => 1.0,
        Some(raw) => {
            let v = match number(raw) {
                Some(v) => v,
                None => {
                    let v = leading_number(raw).unwrap_or(1.0);
                    r.note(format!(
                        "{what} has data-volume=\"{}\", which is not a plain number; {v} is used",
                        printable(raw)
                    ));
                    v
                }
            };
            let clamped = v.clamp(0.0, MAX_VOLUME);
            if clamped != v {
                r.note(format!(
                    "{what} has data-volume=\"{}\", outside 0 to {MAX_VOLUME}; {clamped} is used",
                    printable(raw)
                ));
            }
            clamped
        }
    };
    let mut fade = |name: &str| match e.attr(name) {
        None => 0.0,
        Some(raw) => match number(raw).filter(|v| *v >= 0.0) {
            Some(v) => v,
            None => {
                r.note(format!(
                    "{what} has {name}=\"{}\", which is not a number of seconds; no fade is used",
                    printable(raw)
                ));
                0.0
            }
        },
    };
    let fade_in = fade("data-fade-in");
    let fade_out = fade("data-fade-out");
    if let Some(raw) = e.attr("data-playback-rate") {
        if number(raw) != Some(1.0) {
            r.note(format!(
                "{what} has data-playback-rate=\"{}\", which is not supported: it plays at normal speed",
                printable(raw)
            ));
        }
    }
    Some(MediaElement {
        tag: e.tag.clone(),
        id: e.attr("id").map(str::to_string),
        src,
        start,
        duration,
        media_start,
        volume,
        fade_in,
        fade_out,
        muted: e.attrs.contains_key("muted"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(html: &str) -> Vec<String> {
        scan_elements(html).into_iter().map(|e| e.tag).collect()
    }

    #[test]
    fn quoted_gt_does_not_end_a_tag() {
        let els = scan_elements(r#"<div title="a > b" data-x='c>d' id=z>text</div><p>"#);
        assert_eq!(els.len(), 2);
        assert_eq!(els[0].attr("title"), Some("a > b"));
        assert_eq!(els[0].attr("data-x"), Some("c>d"));
        assert_eq!(els[0].attr("id"), Some("z"));
        assert_eq!(els[1].tag, "p");
        assert_eq!(
            els[1].offset,
            r#"<div title="a > b" data-x='c>d' id=z>text</div>"#.len()
        );
    }

    #[test]
    fn comments_and_raw_text_hide_markup() {
        let html = concat!(
            "<!doctype html><!-- <div data-composition-id=\"fake\"> -->",
            "<script>const s = \"<div data-composition-id='no'>\"; if (a<b) {}</script>",
            "<style>a::after{content:\"<video>\"}</STYLE >",
            "<div data-composition-id=\"real\" data-width=\"8\" data-height=\"4\"></div>",
            "<script type=module>`</scripts>` + '<audio>'</script><span>"
        );
        assert_eq!(tags(html), ["script", "style", "div", "script", "span"]);
        let els = scan_elements(html);
        assert_eq!(els[2].attr("data-composition-id"), Some("real"));
        let c = read_composition(html).unwrap();
        assert_eq!((c.id.as_str(), c.width, c.height), ("real", 8, 4));
        assert!(c.media.is_empty());
    }

    #[test]
    fn escaped_script_text_is_not_markup() {
        // After `<!--`, a `<script>` in script text is "double escaped": its
        // `</script>` does not end the outer script; `-->` does return.
        let html = concat!(
            "<script><!-- <script> \"<div data-composition-id=x>\" </script> ",
            "<video data-start=0 src=a.mp4> --></script><p>",
            "<script><!-- </script><b>"
        );
        assert_eq!(tags(html), ["script", "p", "script", "b"]);
    }

    #[test]
    fn template_and_noscript_contents_are_inert() {
        let html = concat!(
            "<div data-composition-id=m data-width=4 data-height=4 data-duration=1>",
            "<template><audio src=t.wav data-start=0></audio><script src=\"https://x.test/a.js\"></script></template>",
            "<noscript><audio src=n.wav data-start=0></audio></noscript>",
            "<audio src=real.wav data-start=0></audio></div>"
        );
        let els = scan_elements(html);
        let inert: Vec<&str> = els
            .iter()
            .filter(|e| e.inert)
            .map(|e| e.tag.as_str())
            .collect();
        assert_eq!(inert, ["audio", "script"]);
        let c = read_composition(html).unwrap();
        assert_eq!(c.media.len(), 1);
        assert_eq!(c.media[0].src, "real.wav");
        assert!(c.network.is_empty());
        // A sub-composition file: its root only exists inside a template.
        let sub = "<template id=t><div data-composition-id=intro data-width=4 data-height=4></div></template>";
        assert_eq!(scan_composition(sub), Err(CompositionError::RootInTemplate));
        assert!(read_composition(sub).unwrap_err().contains("<template>"));
    }

    #[test]
    fn attribute_forms() {
        let els = scan_elements(
            "<VIDEO Muted SRC=a.mp4 data-start = \"1\" src=\"second\" data-t='x &amp; y &#x41;&#66; &bogus;'/>",
        );
        let e = &els[0];
        assert_eq!(e.tag, "video");
        assert_eq!(e.attr("muted"), Some(""));
        assert_eq!(e.attr("src"), Some("a.mp4"));
        assert_eq!(e.attr("data-start"), Some("1"));
        assert_eq!(e.attr("data-t"), Some("x & y AB &bogus;"));
    }

    #[test]
    fn truncated_input_does_not_panic() {
        for html in [
            "<",
            "<a",
            "<a b",
            "<a b=",
            "<a b=\"",
            "<!--",
            "<script>",
            "<a b='x",
            "</",
            "<!",
            "<a\u{e9}=\u{e9}>",
            "<\u{e9}>",
            "&#xFFFFFFFF;",
            "</\u{e9}",
            "<script><!--",
            "<script><!-- <script",
            "<style>url(",
            "<style>@import '",
            "&\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9};",
        ] {
            let _ = scan_elements(html);
            let _ = read_composition(html);
            let _ = decode_entities(html);
            let _ = css_urls(html);
        }
        assert!(scan_elements("<a b='x").is_empty());
    }

    #[test]
    fn entity_decoding_is_linear() {
        // A semicolon is looked for only a few bytes ahead: a megabyte of
        // `&` without one decodes at once (it took tens of seconds when every
        // `&` searched to the end).
        let s = "&".repeat(1 << 20);
        let t = std::time::Instant::now();
        assert_eq!(decode_entities(&s), s);
        let html = format!("<a title=\"{s}\">");
        assert_eq!(
            scan_elements(&html)[0].attr("title").map(str::len),
            Some(1 << 20)
        );
        assert!(
            t.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            t.elapsed()
        );
        // References right at the window's end still decode.
        assert_eq!(
            decode_entities("&#x10FFFF;&#1114111;"),
            "\u{10FFFF}\u{10FFFF}"
        );
    }

    #[test]
    fn network_urls_are_what_chrome_requests() {
        assert_eq!(
            network_url("//cdn.example.com/lib.js").as_deref(),
            Some("http://cdn.example.com/lib.js")
        );
        assert_eq!(
            network_url(" HTTPS://CDN.Example.COM:443/A/b.js?x=1#frag").as_deref(),
            Some("https://cdn.example.com/A/b.js?x=1")
        );
        assert_eq!(
            network_url("http://h.example:80").as_deref(),
            Some("http://h.example/")
        );
        assert_eq!(
            network_url("http://h.example:8080/a b\t.js").as_deref(),
            Some("http://h.example:8080/a%20b.js")
        );
        assert_eq!(network_url("lib.js"), None);
        assert_eq!(network_url("data:text/plain,x"), None);
        assert_eq!(network_url("https://"), None);
    }

    #[test]
    fn every_network_load_is_found() {
        let html = r#"<head>
<script src="https://cdn.example.com/a.js"></script>
<link rel="stylesheet" href="https://fonts.example.com/css?family=X">
<link rel="preconnect" href="https://fonts.example.com">
<style>@import "https://s.example.com/i.css"; .x { background: url( 'http://s.example.com/bg.png' ) }
 .y { background: url(local.png) }</style></head><body>
<div data-composition-id=m data-width=4 data-height=4 data-duration=1 style="background:url(//s.example.com/inline.png)">
<img src="https://img.example.com/p.png"><video src="https://v.example.com/v.mp4" data-start=0 muted></video>
<script src="https://cdn.example.com/a.js"></script></div>"#;
        let c = read_composition(html).unwrap();
        let got: Vec<(&str, &str)> = c
            .network
            .iter()
            .map(|n| (n.url.as_str(), n.what.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("https://cdn.example.com/a.js", "<script src>"),
                ("https://fonts.example.com/css?family=X", "<link href>"),
                ("https://s.example.com/i.css", "<style> @import"),
                ("http://s.example.com/bg.png", "<style> url()"),
                ("http://s.example.com/inline.png", "style attribute url()"),
                ("https://img.example.com/p.png", "<img src>"),
                ("https://v.example.com/v.mp4", "<video src>"),
            ]
        );
        assert_eq!(c.network_scripts, ["https://cdn.example.com/a.js"]);
    }

    #[test]
    fn composition_fields() {
        let html = r#"<!doctype html><html><head>
<script src="https://cdn.example.com/lib.min.js"></script>
<script src="//cdn.example.com/other.js"></script>
<script src="local.js"></script></head><body>
<div id="root" data-composition-id="main" data-start="0" data-duration="5.5" data-width="1080" data-height="1920">
  <audio id="music" src="assets/a.wav" data-start="1" data-duration="2" data-media-start="0.5" data-volume="0.8" data-fade-in="0.25"></audio>
  <video src="v.mp4" muted data-start="0"></video>
  <audio src="b.wav" data-start="intro + 0.5"></audio>
  <audio src="c.wav"></audio>
  <audio src="d.wav" data-start="2" data-volume="9" data-playback-rate="2"></audio>
  <div data-composition-id="intro" data-composition-src="compositions/intro.html" data-start="0" data-duration="2"></div>
  <div><div data-composition-id="inline"></div></div>
  <p data-start="intro">x</p><p data-start="1" data-duration="2s">y</p>
</div>
<div data-composition-id="other" data-width="2" data-height="2"></div>
</body></html>"#;
        let c = read_composition(html).unwrap();
        assert_eq!(c.id, "main");
        assert_eq!((c.width, c.height, c.duration), (1080, 1920, Some(5.5)));
        assert_eq!(
            c.network_scripts,
            [
                "https://cdn.example.com/lib.min.js",
                "http://cdn.example.com/other.js"
            ]
        );
        assert_eq!(c.nested, ["compositions/intro.html", "#inline"]);
        assert_eq!(c.media.len(), 3);
        assert_eq!(
            c.media[0],
            MediaElement {
                tag: "audio".into(),
                id: Some("music".into()),
                src: "assets/a.wav".into(),
                start: 1.0,
                duration: Some(2.0),
                media_start: 0.5,
                volume: 0.8,
                fade_in: 0.25,
                fade_out: 0.0,
                muted: false,
            }
        );
        assert!(c.media[1].muted);
        assert_eq!(c.media[2].volume, MAX_VOLUME);
        let n = &c.notes;
        assert_eq!(n.len(), 7, "{n:#?}");
        assert!(n[0].contains("intro + 0.5"));
        assert!(n[1].contains("no data-start"));
        assert!(n[3].contains("data-playback-rate"), "{n:#?}");
        assert!(n[4].contains("data-start=\"intro\"") && n[4].contains("always shown"));
        assert!(n[5].contains("data-duration=\"2s\""));
        assert!(n[6].contains("second root composition \"other\""), "{n:#?}");
    }

    #[test]
    fn echoed_values_are_printable_and_notes_bounded() {
        let html = format!(
            "<div data-composition-id=m data-width=4 data-height=4>{}</div>",
            "<p data-start=\"x\u{1b}[31m\nred\">".repeat(500)
        );
        let c = read_composition(&html).unwrap();
        assert_eq!(c.notes.len(), MAX_NOTES + 1);
        assert!(c.notes[0].contains("x?[31m?red"), "{}", c.notes[0]);
        assert!(!c.notes.iter().any(|n| n.chars().any(char::is_control)));
        assert_eq!(c.notes[MAX_NOTES], "... and 400 more like these");
        assert_eq!(printable(&"a".repeat(200)).len(), 123);
    }

    #[test]
    fn composition_errors() {
        assert_eq!(
            scan_composition("<div data-width=1></div>"),
            Err(CompositionError::NoRoot)
        );
        let e = read_composition("<div data-composition-id=m data-width=10.5 data-height=4>")
            .unwrap_err();
        assert!(e.contains("data-width"), "{e}");
        let e = read_composition("<div data-composition-id=m data-width=4>").unwrap_err();
        assert!(e.contains("data-height"), "{e}");
        let e = read_composition(
            "<div data-composition-id=m data-width=4 data-height=4 data-duration=NaN>",
        )
        .unwrap_err();
        assert!(e.contains("data-duration"), "{e}");
        let c = read_composition("<div data-composition-id=m data-width=4 data-height=4>").unwrap();
        assert_eq!(c.duration, None);
    }

    #[test]
    fn numbers_are_plain_decimals() {
        for (s, v) in [
            (" 2 ", 2.0),
            ("+1.5", 1.5),
            (".5", 0.5),
            ("5.", 5.0),
            ("1e2", 100.0),
        ] {
            assert_eq!(number(s), Some(v), "{s}");
        }
        for s in [
            "", "inf", "NaN", "0x10", "2s", "1e", "--1", ".", "1.2.3", "e5",
        ] {
            assert_eq!(number(s), None, "{s}");
        }
        assert_eq!(leading_number("0.5x"), Some(0.5));
        assert_eq!(leading_number("loud"), None);
        assert_eq!(leading_number("1e"), Some(1.0));
    }
}
