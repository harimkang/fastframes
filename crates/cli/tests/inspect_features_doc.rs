//! `docs/cli.md` lists every `features` name `inspect` can emit (besides the
//! node types), and nothing else: the table under `inspect` must equal the
//! names `cmd_inspect.rs` inserts, so the two cannot drift apart.

use std::collections::BTreeSet;
use std::path::Path;

fn repo_file(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap()
}

/// The string literals passed to `features.insert("...")` and
/// `add_feature(.., "...")` in the inspect command's source.
fn emitted() -> BTreeSet<String> {
    let src = repo_file("src/cmd_inspect.rs");
    let mut out = BTreeSet::new();
    for marker in ["features.insert(\"", "&mut human, \""] {
        let mut rest = src.as_str();
        while let Some(i) = rest.find(marker) {
            rest = &rest[i + marker.len()..];
            let end = rest.find('"').unwrap();
            out.insert(rest[..end].to_string());
        }
    }
    out
}

/// The first column of the feature table under `## inspect` in docs/cli.md.
fn documented() -> BTreeSet<String> {
    let doc = repo_file("../../docs/cli.md");
    let section = &doc[doc.find("\n## inspect").expect("an inspect section")..];
    let section = &section[..section[1..].find("\n## ").map_or(section.len(), |i| i + 1)];
    let table = &section[section
        .find("| Feature | When |")
        .expect("the feature table")..];
    table
        .lines()
        .skip(2)
        .take_while(|l| l.starts_with('|'))
        .map(|l| {
            let cell = l.split('|').nth(1).unwrap().trim();
            cell.trim_matches('`').to_string()
        })
        .collect()
}

#[test]
fn every_inspect_feature_is_documented_and_no_other() {
    let emitted = emitted();
    assert!(emitted.len() > 15, "found the inserts: {emitted:?}");
    assert_eq!(documented(), emitted);
}
