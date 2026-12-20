//! Flattening: expands component instances, loads caption cues and turns the
//! document's node trees into one arena in document order (parents before
//! children). Everything after this works on indices, not recursion.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::component::{
    instantiate, parse_component_ref, ComponentSource, InstanceSite, LoadError, MAX_COMPONENT_DEPTH,
};
use crate::diag::{Diagnostic, Target};
use crate::model::{Common, ComponentRef, Cue, Cues, Document, Node};
use crate::schema::error;

use super::Loader;

/// The deepest allowed group nesting (a component instance or a repeat
/// counts as a group).
pub(crate) const MAX_GROUP_DEPTH: usize = 32;

/// The most nodes a document may expand to, counting component contents
/// and every copy a repeat draws.
pub(crate) const MAX_NODES: usize = 100_000;

/// The deepest allowed nesting of masks inside mask nodes.
pub(crate) const MAX_MASK_DEPTH: usize = 4;

pub(crate) struct Entry {
    /// Full id: `<instance id>/<node id>` inside components.
    pub id: String,
    /// The node with its children moved out (see `children`).
    pub node: Node,
    /// Pointer for diagnostics: the node's own in the document, or the
    /// instance's for nodes that come from a component.
    pub ptr: String,
    /// True when `ptr` is the instance's, so field suffixes do not apply.
    pub from_component: bool,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The nodes of the node's `mask`, moved out like `children`. Their
    /// parent is this node: times and containment work as for children.
    pub mask_children: Vec<usize>,
    /// Prefix of the ids visible to this node's time expressions.
    pub scope_prefix: String,
    /// What `self` means in this node's time expressions.
    pub scope_owner: Option<usize>,
    /// `<name>@<revision>` for an expanded instance.
    pub component: Option<String>,
    /// The component's declared size, for an expanded instance.
    pub comp_size: Option<(f64, f64)>,
    /// Resolved cues of a captions node.
    pub cues: Vec<Cue>,
}

impl Entry {
    pub fn common(&self) -> &Common {
        self.node.common()
    }

    pub fn field_ptr(&self, field: &str) -> String {
        if self.from_component {
            self.ptr.clone()
        } else {
            format!("{}{}", self.ptr, field)
        }
    }

    pub fn target(&self) -> Target {
        Target {
            kind: "node".into(),
            id: self.id.clone(),
        }
    }

    /// An error about `field` (a pointer suffix such as `/fill`) of this node.
    pub fn error(
        &self,
        code: &str,
        field: &str,
        message: impl Into<String>,
        next: impl Into<String>,
    ) -> Diagnostic {
        let mut d = error(code, self.field_ptr(field), message, vec![next.into()]);
        d.target = Some(self.target());
        d
    }
}

pub(crate) struct TrackInfo {
    pub id: String,
    pub ptr: String,
    /// Arena indices of the track's clips.
    pub nodes: Vec<usize>,
}

pub(crate) struct Flat {
    pub entries: Vec<Entry>,
    pub tracks: Vec<TrackInfo>,
    /// Token names the expanded components refer to (`$tokens.<name>`).
    pub component_token_refs: std::collections::BTreeSet<String>,
}

struct Work {
    node: Node,
    parent: Option<usize>,
    track: usize,
    ptr: String,
    from_component: bool,
    /// Number of group levels above this node (mask levels count too).
    depth: usize,
    /// The node is one of its parent's mask nodes rather than a child.
    in_mask: bool,
    /// Number of masks this node is inside.
    mask_depth: usize,
    /// How many times the node is drawn: the product of the counts of the
    /// repeats it is inside.
    copies: usize,
    /// Components being expanded, outermost first.
    chain: Vec<String>,
    id_prefix: String,
    scope_prefix: String,
    scope_owner: Option<usize>,
}

fn common_mut(node: &mut Node) -> &mut Common {
    match node {
        Node::Rect(n) => &mut n.common,
        Node::Ellipse(n) => &mut n.common,
        Node::Path(n) => &mut n.common,
        Node::Text(n) => &mut n.common,
        Node::Captions(n) => &mut n.common,
        Node::Image(n) => &mut n.common,
        Node::Video(n) => &mut n.common,
        Node::Audio(n) => &mut n.common,
        Node::Html(n) => &mut n.common,
        Node::Group(n) => &mut n.common,
        Node::Repeat(n) => &mut n.common,
        Node::Stack(n) => &mut n.common,
        Node::Component(n) => &mut n.common,
        Node::External(n) => &mut n.common,
    }
}

/// `[A-Za-z_][A-Za-z0-9_-]*`: what the time-expression grammar can name.
pub(crate) fn is_valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub(crate) fn flatten(
    doc: &mut Document,
    tokens: &Map<String, Value>,
    loader: &dyn Loader,
    diags: &mut Vec<Diagnostic>,
) -> Flat {
    let aliases: BTreeMap<String, ComponentRef> = doc.components.clone().unwrap_or_default();
    let mut source = ComponentSource::new(loader);
    let mut entries: Vec<Entry> = Vec::new();
    let mut tracks: Vec<TrackInfo> = Vec::new();
    let mut stack: Vec<Work> = Vec::new();

    let mut initial = Vec::new();
    for (ti, track) in std::mem::take(&mut doc.tracks).into_iter().enumerate() {
        let track_ptr = format!("/tracks/{ti}");
        tracks.push(TrackInfo {
            id: track.id,
            ptr: track_ptr.clone(),
            nodes: Vec::new(),
        });
        for (ci, node) in track.clips.into_iter().enumerate() {
            initial.push(Work {
                node,
                parent: None,
                track: ti,
                ptr: format!("{track_ptr}/clips/{ci}"),
                from_component: false,
                depth: 0,
                in_mask: false,
                mask_depth: 0,
                copies: 1,
                chain: Vec::new(),
                id_prefix: String::new(),
                scope_prefix: String::new(),
                scope_owner: None,
            });
        }
    }
    stack.extend(initial.into_iter().rev());
    // Nodes drawn, counting each copy of a repeat.
    let mut drawn: usize = 0;

    while let Some(mut w) = stack.pop() {
        drawn = drawn.saturating_add(w.copies);
        if entries.len() >= MAX_NODES || drawn > MAX_NODES {
            diags.push(error(
                "scene_too_large",
                w.ptr.clone(),
                format!("the document expands to more than {MAX_NODES} nodes, counting every copy a repeat draws"),
                vec!["Reduce nesting of components, repeat counts or the number of clips.".to_string()],
            ));
            break;
        }
        let idx = entries.len();
        let local_id = w.node.id().to_string();
        let id = format!("{}{}", w.id_prefix, local_id);
        common_mut(&mut w.node).id = id.clone();
        match w.parent {
            Some(p) if w.in_mask => entries[p].mask_children.push(idx),
            Some(p) => entries[p].children.push(idx),
            None => tracks[w.track].nodes.push(idx),
        }

        let mut entry = Entry {
            id,
            node: w.node,
            ptr: w.ptr.clone(),
            from_component: w.from_component,
            parent: w.parent,
            children: Vec::new(),
            mask_children: Vec::new(),
            scope_prefix: w.scope_prefix.clone(),
            scope_owner: w.scope_owner,
            component: None,
            comp_size: None,
            cues: Vec::new(),
        };

        // Child work items, in document order.
        let mut kids: Vec<Node> = Vec::new();
        let mut kid_prefix = (w.id_prefix.clone(), w.scope_prefix.clone(), w.scope_owner);
        let mut kid_chain = w.chain.clone();
        let mut kid_from_component = w.from_component;

        // Mask nodes belong to the node as written, so they keep its id
        // scope even when the node is a component instance.
        let mut mask_kids: Vec<Node> = common_mut(&mut entry.node)
            .mask
            .as_mut()
            .map(|m| std::mem::take(&mut m.nodes))
            .unwrap_or_default();
        if w.mask_depth > 0 && matches!(entry.node, Node::Audio(_)) {
            let mut d = entry.error(
                "invalid_mask_node",
                "",
                format!(
                    "audio node \"{}\" is inside a mask; mask nodes only give coverage and cannot play sound",
                    entry.id
                ),
                "Move the audio node onto a track or into a group.",
            );
            if !entry.from_component {
                d.fix = Some(vec![
                    serde_json::json!({"op": "remove_node", "id": entry.id}),
                ]);
            }
            diags.push(d);
        }
        if !mask_kids.is_empty() && w.mask_depth >= MAX_MASK_DEPTH {
            diags.push(entry.error(
                "mask_depth",
                "/mask",
                format!(
                    "masks are nested more than {MAX_MASK_DEPTH} deep at \"{}\"",
                    entry.id
                ),
                "Flatten the masks: a mask node may hold a mask only up to 4 levels deep.",
            ));
            mask_kids.clear();
        }

        let mut instance: Option<(String, Option<Value>)> = None;
        let mut captions: Option<Cues> = None;
        let mut kid_copies = w.copies;
        match &mut entry.node {
            Node::Group(g) => kids = std::mem::take(&mut g.children),
            Node::Stack(g) => kids = std::mem::take(&mut g.children),
            Node::Repeat(r) => {
                kids = std::mem::take(&mut r.children);
                // An out-of-range count is reported when the node is
                // lowered; here it only must not overflow.
                kid_copies = w
                    .copies
                    .saturating_mul(r.count.clamp(1, super::lower::MAX_REPEAT_COUNT) as usize);
            }
            Node::Component(c) => instance = Some((c.use_.clone(), c.vars.clone())),
            Node::Captions(c) => captions = Some(c.cues.clone()),
            _ => {}
        }
        if let Some((alias, vars)) = instance {
            if let Some((file, label)) = expand_instance(
                &entry,
                &alias,
                vars.as_ref(),
                &aliases,
                &w.chain,
                &mut source,
                tokens,
                diags,
            ) {
                entry.component = Some(label.clone());
                entry.comp_size = Some((file.size.w, file.size.h));
                kids = file.nodes;
                let prefix = format!("{}/", entry.id);
                kid_prefix = (prefix.clone(), prefix, Some(idx));
                kid_chain.push(label);
                kid_from_component = true;
            }
        }
        if let Some(cues) = captions {
            entry.cues = load_cues(&entry, &cues, loader, diags);
        }

        if !is_valid_id(&local_id) {
            diags.push(entry.error(
                "invalid_id",
                "/id",
                format!(
                    "node id \"{local_id}\" is not valid: use letters, digits, `_` and `-`, starting with a letter or `_`"
                ),
                "Rename the node; time expressions can only name ids of that shape.",
            ));
        } else if local_id == "self" {
            diags.push(entry.error(
                "invalid_id",
                "/id",
                "node id \"self\" is reserved: `self.start` and `self.end` name the enclosing component instance".to_string(),
                "Rename the node.",
            ));
        }

        let is_group = matches!(
            entry.node,
            Node::Group(_) | Node::Repeat(_) | Node::Stack(_) | Node::Component(_)
        );
        if is_group && w.depth + 1 > MAX_GROUP_DEPTH {
            diags.push(entry.error(
                "nesting_too_deep",
                "",
                format!(
                    "groups are nested deeper than {MAX_GROUP_DEPTH} levels at \"{}\"",
                    entry.id
                ),
                "Flatten the group structure.",
            ));
            kids.clear();
            mask_kids.clear();
        }

        let ptr_of = |i: usize| {
            if kid_from_component {
                entry.ptr.clone()
            } else {
                format!("{}/children/{i}", entry.ptr)
            }
        };
        let child_depth = w.depth + 1;
        let mut works: Vec<Work> = kids
            .into_iter()
            .enumerate()
            .map(|(i, node)| Work {
                node,
                parent: Some(idx),
                track: w.track,
                ptr: ptr_of(i),
                from_component: kid_from_component,
                depth: child_depth,
                in_mask: false,
                mask_depth: w.mask_depth,
                copies: kid_copies,
                chain: kid_chain.clone(),
                id_prefix: kid_prefix.0.clone(),
                scope_prefix: kid_prefix.1.clone(),
                scope_owner: kid_prefix.2,
            })
            .collect();
        works.extend(mask_kids.into_iter().enumerate().map(|(i, node)| Work {
            node,
            parent: Some(idx),
            track: w.track,
            ptr: if w.from_component {
                entry.ptr.clone()
            } else {
                format!("{}/mask/nodes/{i}", entry.ptr)
            },
            from_component: w.from_component,
            depth: child_depth,
            in_mask: true,
            mask_depth: w.mask_depth + 1,
            copies: w.copies,
            chain: w.chain.clone(),
            id_prefix: w.id_prefix.clone(),
            scope_prefix: w.scope_prefix.clone(),
            scope_owner: w.scope_owner,
        }));
        entries.push(entry);
        stack.extend(works.into_iter().rev());
    }
    let mut component_token_refs = std::collections::BTreeSet::new();
    for raw in source.loaded() {
        crate::bind::collect_token_refs(raw, &mut component_token_refs);
    }
    Flat {
        entries,
        tracks,
        component_token_refs,
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_instance(
    entry: &Entry,
    alias: &str,
    vars: Option<&Value>,
    aliases: &BTreeMap<String, ComponentRef>,
    chain: &[String],
    source: &mut ComponentSource<'_>,
    tokens: &Map<String, Value>,
    diags: &mut Vec<Diagnostic>,
) -> Option<(crate::model::ComponentFile, String)> {
    let Some(reference) = aliases.get(alias) else {
        diags.push(entry.error(
            "unknown_component",
            "/use",
            format!("component alias \"{alias}\" is not declared"),
            format!("Declare \"{alias}\" in the document's `components`."),
        ));
        return None;
    };
    // Malformed references are reported once, up front.
    let (name, revision) = parse_component_ref(&reference.reference).ok()?;
    let label = format!("{name}@{revision}");
    let component_error = |code: &str, message: String, next: String| {
        let mut d = error(code, entry.field_ptr("/use"), message, vec![next]);
        d.target = Some(Target {
            kind: "component".into(),
            id: label.clone(),
        });
        d
    };
    if chain.contains(&label) {
        let mut path = chain.to_vec();
        path.push(label.clone());
        diags.push(component_error(
            "component_cycle",
            format!(
                "component \"{label}\" contains itself: {}",
                path.join(" -> ")
            ),
            "Remove the instance that closes the loop.".into(),
        ));
        return None;
    }
    if chain.len() + 1 >= MAX_COMPONENT_DEPTH {
        diags.push(component_error(
            "component_cycle",
            format!(
                "components are nested {} levels deep at \"{label}\" (the limit is {})",
                chain.len() + 1,
                MAX_COMPONENT_DEPTH - 1
            ),
            "Flatten the component chain or check it for a loop.".into(),
        ));
        return None;
    }
    let raw = match source.raw(&name, revision) {
        Ok(raw) => raw,
        Err(LoadError::NotFound(why)) => {
            diags.push(component_error(
                "component_not_found",
                format!("component \"{label}\" was not found: {why}"),
                format!("Add components/{label}.ffc.json next to the document, or reference an embedded std/ component."),
            ));
            return None;
        }
        Err(LoadError::Invalid(why)) => {
            diags.push(component_error(
                "invalid_component",
                format!("component \"{label}\" could not be read: {why}"),
                "Fix the component file.".into(),
            ));
            return None;
        }
    };
    let site = InstanceSite {
        label: &label,
        name: &name,
        revision,
        pointer: &entry.ptr,
    };
    match instantiate(&raw, vars, tokens, &site) {
        Ok(file) => Some((file, label)),
        Err(mut found) => {
            // Param problems point into the instance's `vars`; keep their
            // pointers, but node-relative suffixes need the instance pointer.
            if entry.from_component {
                for d in &mut found {
                    d.path = entry.ptr.clone();
                }
            }
            diags.extend(found);
            None
        }
    }
}

fn load_cues(
    entry: &Entry,
    cues: &Cues,
    loader: &dyn Loader,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Cue> {
    match cues {
        Cues::Inline(list) => list.clone(),
        Cues::File(f) => {
            let bytes = match loader.read(&f.src) {
                Ok(b) => b,
                Err(reason) => {
                    diags.push(entry.error(
                        "cues_not_found",
                        "/cues/src",
                        format!("cues file \"{}\" could not be read: {reason}", f.src),
                        format!("Create {} or fix `cues.src`.", f.src),
                    ));
                    return Vec::new();
                }
            };
            match serde_json::from_slice::<Vec<Cue>>(&bytes) {
                Ok(list) => list,
                Err(e) => {
                    diags.push(entry.error(
                        "invalid_cues",
                        "/cues/src",
                        format!("cues file \"{}\" is not a valid cue list: {e}", f.src),
                        "Write the file as a JSON array of {text, start, end, words?} objects.",
                    ));
                    Vec::new()
                }
            }
        }
    }
}
