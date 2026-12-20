//! A minimal HTML start-tag scanner, enough to read the timing attributes of
//! an HTML composition without running it.
//!
//! [`scan_elements`] walks the text once and returns every start tag with its
//! attributes. It skips comments, doctypes, processing instructions and end
//! tags, treats the contents of `<script>`, `<style>` and the other raw-text
//! elements as text (so `"<div"` inside a script is not an element), and
//! reads double-quoted, single-quoted and unquoted attribute values (a `>`
//! inside quotes does not end the tag). It builds no tree: an element's
//! position in the text is all it records.
//!
//! [`read_composition`] reads a composition from that list: the root
//! (the first element with `data-composition-id`), its size and duration, the
//! timed `<audio>` and `<video>` elements, nested compositions, and scripts
//! loaded from the network. It never fetches or executes anything.

use std::collections::BTreeMap;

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
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(String::as_str)
    }
}

/// Elements whose contents are text up to the matching end tag.
const RAW_TEXT: [&str; 8] = [
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes",
];

/// Every start tag of `html`, in document order.
pub fn scan_elements(html: &str) -> Vec<Element> {
    let bytes = html.as_bytes();
    // ASCII lowercasing keeps byte offsets, for case-insensitive searches.
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(rel) = html[i..].find('<') {
        let start = i + rel;
        let rest = &lower[start..];
        if rest.starts_with("<!--") {
            i = match lower[start + 4..].find("-->") {
                Some(e) => start + 4 + e + 3,
                None => bytes.len(),
            };
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") || rest.starts_with("</") {
            i = match html[start..].find('>') {
                Some(e) => start + e + 1,
                None => bytes.len(),
            };
            continue;
        }
        if !bytes.get(start + 1).is_some_and(u8::is_ascii_alphabetic) {
            i = start + 1;
            continue;
        }
        let Some((element, end)) = parse_tag(html, start) else {
            // An unterminated tag: nothing after it is markup.
            break;
        };
        i = end;
        if RAW_TEXT.contains(&element.tag.as_str()) {
            i = raw_text_end(&lower, end, &element.tag);
        }
        out.push(element);
    }
    out
}

/// Where the text of a raw-text element that starts at `from` ends: at its
/// end tag `</tag` followed by whitespace, `/` or `>`, or at the end.
fn raw_text_end(lower: &str, from: usize, tag: &str) -> usize {
    let needle = format!("</{tag}");
    let mut at = from;
    while let Some(rel) = lower[at..].find(&needle) {
        let pos = at + rel;
        match lower.as_bytes().get(pos + needle.len()) {
            None => return pos,
            Some(b) if b.is_ascii_whitespace() || *b == b'/' || *b == b'>' => return pos,
            _ => at = pos + needle.len(),
        }
    }
    lower.len()
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

/// Parses the start tag at `start` (a `<` followed by a letter). Returns the
/// element and the offset just after its `>`, or `None` when the text ends
/// inside the tag.
fn parse_tag(html: &str, start: usize) -> Option<(Element, usize)> {
    let b = html.as_bytes();
    let mut i = start + 1;
    while i < b.len() && !is_space(b[i]) && b[i] != b'/' && b[i] != b'>' {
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
        },
        i + 1,
    ))
}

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
        let decoded = tail.find(';').filter(|&e| e <= 12).and_then(|e| {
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
    /// Nested compositions after the root: the `data-composition-src` of an
    /// external one, `#<id>` for one written inline.
    pub nested: Vec<String>,
    /// `src` of every `<script>` loaded from the network (`http:`,
    /// `https:`, or `//host/...`, which is read as `https:`).
    pub network_scripts: Vec<String>,
    /// What was found but cannot be used, one sentence each.
    pub notes: Vec<String>,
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

/// A finite number written in decimal (no `0x`, `inf`, `NaN`), trimmed.
fn number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty()
        || !t
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+' | b'e' | b'E'))
    {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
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
        Some(id) if !id.is_empty() => format!("<{} id=\"{id}\">", e.tag),
        _ => format!("<{}>", e.tag),
    }
}

/// Whether a URL is fetched from the network (absolute `http(s):` or
/// scheme-relative `//`), and its absolute form.
pub fn network_url(src: &str) -> Option<String> {
    let t = src.trim();
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(t.to_string())
    } else if t.starts_with("//") {
        Some(format!("https:{t}"))
    } else {
        None
    }
}

/// Reads the composition of an HTML file. Fails when no element has a
/// `data-composition-id`, or when the root's `data-width`, `data-height` or
/// `data-duration` is not a positive number (size: a whole number).
pub fn read_composition(html: &str) -> Result<Composition, String> {
    let elements = scan_elements(html);
    let root_index = elements
        .iter()
        .position(|e| e.attrs.contains_key("data-composition-id"))
        .ok_or_else(|| "no element has a data-composition-id attribute".to_string())?;
    let root = &elements[root_index];
    let id = root.attr("data-composition-id").unwrap_or("").to_string();
    let size = |name: &str| -> Result<u32, String> {
        let raw = root
            .attr(name)
            .ok_or_else(|| format!("the composition root \"{id}\" has no {name} attribute"))?;
        number(raw)
            .filter(|v| *v >= 1.0 && v.fract() == 0.0 && *v <= u32::MAX as f64)
            .map(|v| v as u32)
            .ok_or_else(|| {
                format!(
                    "the composition root \"{id}\" has {name}=\"{raw}\", which is not a positive whole number"
                )
            })
    };
    let width = size("data-width")?;
    let height = size("data-height")?;
    let duration = match root.attr("data-duration") {
        None => None,
        Some(raw) => Some(number(raw).filter(|v| *v > 0.0).ok_or_else(|| {
            format!(
                "the composition root \"{id}\" has data-duration=\"{raw}\", which is not a positive number of seconds"
            )
        })?),
    };

    let mut media = Vec::new();
    let mut nested = Vec::new();
    let mut network_scripts = Vec::new();
    let mut notes = Vec::new();
    for (i, e) in elements.iter().enumerate() {
        if e.tag == "script" {
            if let Some(url) = e.attr("src").and_then(network_url) {
                if !network_scripts.contains(&url) {
                    network_scripts.push(url);
                }
            }
        }
        if i > root_index {
            if let Some(src) = e.attr("data-composition-src") {
                nested.push(src.to_string());
            } else if let Some(cid) = e.attr("data-composition-id") {
                nested.push(format!("#{cid}"));
            }
        }
        if e.tag == "audio" || e.tag == "video" {
            if let Some(m) = media_element(e, &mut notes) {
                media.push(m);
            }
        }
    }
    Ok(Composition {
        id,
        width,
        height,
        duration,
        media,
        nested,
        network_scripts,
        notes,
    })
}

fn media_element(e: &Element, notes: &mut Vec<String>) -> Option<MediaElement> {
    let what = describe(e);
    let Some(raw_start) = e.attr("data-start") else {
        notes.push(format!(
            "{what} has no data-start, so it is not on the timeline; it was not imported"
        ));
        return None;
    };
    let Some(start) = number(raw_start).filter(|v| *v >= 0.0) else {
        notes.push(format!(
            "{what} has data-start=\"{raw_start}\"; only a number of seconds is supported (a start relative to another clip is not), so it was not imported"
        ));
        return None;
    };
    let src = match e.attr("src").map(str::trim) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => {
            notes.push(format!(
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
                notes.push(format!(
                    "{what} has data-duration=\"{raw}\", which is not a positive number; the clip plays to the end of its source"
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
                notes.push(format!(
                    "{what} has data-media-start=\"{raw}\", which is not a number of seconds; 0 is used"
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
                    notes.push(format!(
                        "{what} has data-volume=\"{raw}\", which is not a plain number; {v} is used"
                    ));
                    v
                }
            };
            let clamped = v.clamp(0.0, MAX_VOLUME);
            if clamped != v {
                notes.push(format!(
                    "{what} has data-volume=\"{raw}\", outside 0 to {MAX_VOLUME}; {clamped} is used"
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
                notes.push(format!(
                    "{what} has {name}=\"{raw}\", which is not a number of seconds; no fade is used"
                ));
                0.0
            }
        },
    };
    let fade_in = fade("data-fade-in");
    let fade_out = fade("data-fade-out");
    if let Some(raw) = e.attr("data-playback-rate") {
        if number(raw) != Some(1.0) {
            notes.push(format!(
                "{what} has data-playback-rate=\"{raw}\", which is not supported: it plays at normal speed"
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
        ] {
            let _ = scan_elements(html);
            let _ = read_composition(html);
            let _ = decode_entities(html);
        }
        assert!(scan_elements("<a b='x").is_empty());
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
  <div data-composition-id="inline"></div>
</div></body></html>"#;
        let c = read_composition(html).unwrap();
        assert_eq!(c.id, "main");
        assert_eq!((c.width, c.height, c.duration), (1080, 1920, Some(5.5)));
        assert_eq!(
            c.network_scripts,
            [
                "https://cdn.example.com/lib.min.js",
                "https://cdn.example.com/other.js"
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
        assert_eq!(c.notes.len(), 4, "{:?}", c.notes);
        assert!(c.notes[3].contains("data-playback-rate"), "{:?}", c.notes);
        assert!(c.notes[0].contains("intro + 0.5"));
        assert!(c.notes[1].contains("no data-start"));
    }

    #[test]
    fn composition_errors() {
        assert!(read_composition("<div data-width=1></div>")
            .unwrap_err()
            .contains("data-composition-id"));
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
    fn volume_reads_like_parse_float() {
        assert_eq!(leading_number("0.5x"), Some(0.5));
        assert_eq!(leading_number("loud"), None);
        assert_eq!(leading_number("1e"), Some(1.0));
        assert_eq!(number(" 2 "), Some(2.0));
        assert_eq!(number("inf"), None);
        assert_eq!(number("0x10"), None);
    }
}
