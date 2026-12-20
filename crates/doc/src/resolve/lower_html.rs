//! Lowering of `html` nodes.

use serde_json::Value;

use crate::model::{Fit, HtmlNode};
use crate::scene::SHtml;

use super::flatten::Entry;
use super::lower::Lower;

/// The largest viewport side, in CSS pixels.
pub const MAX_VIEWPORT: u32 = 4096;

/// The entry file an `html` source names: a directory (`dir/`) means its
/// `index.html`. `None` when `src` is neither an `.html`/`.htm` file nor a
/// directory.
pub fn html_entry(src: &str) -> Option<String> {
    if src.ends_with('/') {
        return Some(format!("{src}index.html"));
    }
    let lower = src.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or("");
    let stem_ok = |ext: &str| name.len() > ext.len() && name.ends_with(ext);
    (stem_ok(".html") || stem_ok(".htm")).then(|| src.to_string())
}

impl Lower<'_> {
    pub(super) fn html(&mut self, e: &Entry, n: &HtmlNode) -> SHtml {
        let src = match html_entry(&n.src) {
            Some(entry) => entry,
            None => {
                self.err(
                    e,
                    "invalid_value",
                    "/src",
                    format!(
                        "`src` of html node \"{}\" is \"{}\": it must name an .html or .htm file, or a directory ending in `/`",
                        e.id, n.src
                    ),
                    "Point `src` at the page, e.g. \"page.html\", or at its directory, e.g. \"page/\" for page/index.html.",
                );
                n.src.clone()
            }
        };
        // The schema already limits the sides; out-of-range values only
        // reach here when structure checks failed, so clamp quietly.
        let viewport = n
            .viewport
            .map(|v| [v.w.clamp(1, MAX_VIEWPORT), v.h.clamp(1, MAX_VIEWPORT)]);
        let vars = match &n.vars {
            None => Value::Object(Default::default()),
            Some(v @ Value::Object(_)) => v.clone(),
            Some(_) => {
                self.err(
                    e,
                    "wrong_type",
                    "/vars",
                    format!("`vars` of html node \"{}\" must be an object", e.id),
                    "Give `vars` as an object, e.g. {\"title\": \"Hello\"}.",
                );
                Value::Object(Default::default())
            }
        };
        SHtml {
            src,
            vars,
            viewport,
            transparent: n.transparent.unwrap_or(true),
            seek: n.seek.unwrap_or_default(),
            fit: n.fit.unwrap_or(Fit::Fill),
        }
    }
}
