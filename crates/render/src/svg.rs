//! SVG images: parsing with usvg, a content scan for what is not drawn, and
//! rasterization with resvg.
//!
//! An SVG is parsed once into a tree and drawn again at every frame under the
//! node's full transform, so it stays crisp at any scale. Parsing reads
//! nothing but the given bytes: no fonts (text is not drawn), no files and no
//! network (raster images and external references are not loaded).

use std::fmt;

use resvg::usvg::{ImageHrefResolver, Options, Resolvers, Tree};

/// Most XML nodes an SVG may have, both for parsing and for the scan.
const NODES_LIMIT: u32 = 1_000_000;

/// Deepest element nesting usvg follows.
const MAX_DEPTH: u32 = 256;

/// Why gzip-compressed input is refused.
const GZIP_UNSUPPORTED: &str = "gzip-compressed SVG (.svgz) is not supported";

/// Whether `bytes` start with the gzip magic number.
pub fn is_gzip(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
}

/// A parsed SVG document, ready to draw.
pub struct SvgImage {
    tree: Tree,
    size: [f32; 2],
}

// `Assets` must be `Sync`, so whatever it hands out must be shareable
// across render workers.
const _: fn() = || {
    fn shareable<T: Send + Sync>() {}
    shareable::<SvgImage>();
};

impl fmt::Debug for SvgImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SvgImage")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl SvgImage {
    /// Parses SVG bytes. Text, raster images and anything outside the bytes
    /// are left out; a document usvg cannot read (bad XML, no usable size)
    /// is an error.
    pub fn parse(bytes: &[u8]) -> Result<SvgImage, String> {
        if is_gzip(bytes) {
            return Err(GZIP_UNSUPPORTED.to_string());
        }
        let options = Options {
            resources_dir: None,
            max_depth: MAX_DEPTH,
            ..Options::default()
        };
        let resolvers = Resolvers {
            image_href: ImageHrefResolver {
                resolve_data: Box::new(|_, _, _, _| None),
                resolve_string: Box::new(|_, _, _| None),
            },
        };
        let tree = Tree::from_data(bytes, &options, &resolvers).map_err(|e| e.to_string())?;
        let size = tree.size();
        let size = [size.width(), size.height()];
        if !size.iter().all(|v| v.is_finite() && *v > 0.0) {
            return Err("the SVG has no usable size".to_string());
        }
        Ok(SvgImage { tree, size })
    }

    /// The intrinsic size: `width` and `height`, else the viewBox size.
    pub fn size(&self) -> [f32; 2] {
        self.size
    }

    pub(crate) fn tree(&self) -> &Tree {
        &self.tree
    }
}

/// What an SVG contains that is not drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SvgFindings {
    /// `<script>` elements and `on*` event attributes.
    pub scripts: u32,
    /// `<animate>`, `<animateMotion>`, `<animateTransform>`,
    /// `<animateColor>` and `<set>` elements.
    pub animations: u32,
    /// References that point outside the document, in document order:
    /// `href` values that are not `#…` or `data:`, `url(…)` values in
    /// attributes and `<style>` text that are not `#…`, and `@import`
    /// targets.
    pub external_refs: Vec<String>,
    /// `<image>` elements.
    pub images: u32,
    /// `<text>` elements.
    pub text: u32,
}

/// Scans SVG bytes for content that is ignored when drawing. Fails when the
/// bytes are not well-formed XML.
pub fn inspect_svg(bytes: &[u8]) -> Result<SvgFindings, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "the SVG is not UTF-8".to_string())?;
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: NODES_LIMIT,
        ..roxmltree::ParsingOptions::default()
    };
    let doc = roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())?;
    let mut f = SvgFindings::default();
    let bump = |n: &mut u32| *n = n.saturating_add(1);
    for node in doc.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "script" => bump(&mut f.scripts),
            "animate" | "animateMotion" | "animateTransform" | "animateColor" | "set" => {
                bump(&mut f.animations)
            }
            "image" => bump(&mut f.images),
            "text" => bump(&mut f.text),
            "style" => {
                for t in node.children().filter_map(|c| c.text()) {
                    css_refs(t, &mut f.external_refs);
                }
            }
            _ => {}
        }
        for a in node.attributes() {
            let name = a.name();
            if name.len() > 2 && name[..2].eq_ignore_ascii_case("on") {
                bump(&mut f.scripts);
            }
            if name == "href" {
                let v = a.value().trim();
                if !v.starts_with('#')
                    && !v.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                {
                    f.external_refs.push(v.to_string());
                }
            } else {
                css_refs(a.value(), &mut f.external_refs);
            }
        }
    }
    Ok(f)
}

/// Appends the targets of `url(…)` (unless same-document `#…`) and of
/// `@import "…"` found in CSS text, in order.
fn css_refs(css: &str, out: &mut Vec<String>) {
    let lower = css.to_ascii_lowercase();
    let mut i = 0;
    while i < css.len() {
        let url = lower[i..].find("url(").map(|p| i + p);
        let import = lower[i..].find("@import").map(|p| i + p);
        let (at, is_url) = match (url, import) {
            (Some(u), Some(m)) if m < u => (m, false),
            (Some(u), _) => (u, true),
            (None, Some(m)) => (m, false),
            (None, None) => break,
        };
        if is_url {
            let start = at + 4;
            let end = css[start..].find(')').map_or(css.len(), |p| start + p);
            let target = unquote(&css[start..end]);
            if !target.starts_with('#') {
                out.push(target.to_string());
            }
            i = (end + 1).min(css.len());
        } else {
            let rest = css[at + 7..].trim_start();
            if rest.starts_with(['"', '\'']) {
                let q = &rest[..1];
                let body = &rest[1..];
                let end = body.find(q).unwrap_or(body.len());
                out.push(body[..end].to_string());
            }
            // `@import url(…)` is picked up by the `url(` branch next.
            i = at + 7;
        }
    }
}

/// `s` trimmed and without one pair of surrounding quotes.
fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if let Some(inner) = s.strip_prefix(q).and_then(|r| r.strip_suffix(q)) {
            return inner.trim();
        }
    }
    s
}

/// Whether an image `src` names an SVG: it ends in `.svg`, in any case.
pub fn is_svg_src(src: &str) -> bool {
    let b = src.as_bytes();
    b.len() >= 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".svg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_sources_by_extension() {
        assert!(is_svg_src("logo.svg"));
        assert!(is_svg_src("img/LOGO.SVG"));
        assert!(!is_svg_src("logo.svgz"));
        assert!(!is_svg_src("svg"));
        assert!(!is_svg_src("logo.png"));
    }

    #[test]
    fn event_attributes_count_as_scripts() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
            <rect width="10" height="10" onclick="x()" ONLOAD="y()"/>
            <use href="#a"/><use href="data:image/png;base64,AA=="/></svg>"##;
        let f = inspect_svg(svg).unwrap();
        assert_eq!(f.scripts, 2);
        assert!(f.external_refs.is_empty());
    }

    #[test]
    fn parse_reads_the_intrinsic_size() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20"/>"#;
        assert_eq!(SvgImage::parse(svg).unwrap().size(), [40.0, 20.0]);
        assert!(SvgImage::parse(b"<svg").is_err());
        assert!(SvgImage::parse(b"\x1f\x8b\x08\x00").is_err());
    }
}
