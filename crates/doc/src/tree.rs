//! Where child nodes live in a raw document node.
//!
//! A node holds other nodes in two places: a group's `children` and the
//! `nodes` of its `mask`. Every walk over raw JSON nodes (bindings, styles,
//! edits, source scans) goes through here so none of them misses one.

use serde_json::Value;

/// The node lists inside `node`, each with its JSON pointer suffix relative
/// to the node (`"children"` or `"mask/nodes"`), in that order. Lists that
/// are missing or not arrays are left out.
pub fn child_lists(node: &Value) -> Vec<(&'static str, &Vec<Value>)> {
    let mut out = Vec::new();
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        out.push(("children", children));
    }
    if let Some(nodes) = node
        .get("mask")
        .and_then(|m| m.get("nodes"))
        .and_then(Value::as_array)
    {
        out.push(("mask/nodes", nodes));
    }
    out
}

/// [`child_lists`], mutable.
pub fn child_lists_mut(node: &mut Value) -> Vec<(&'static str, &mut Vec<Value>)> {
    let Some(map) = node.as_object_mut() else {
        return Vec::new();
    };
    let mut children = None;
    let mut mask = None;
    for (key, value) in map.iter_mut() {
        match key.as_str() {
            "children" => children = value.as_array_mut(),
            "mask" => mask = value.get_mut("nodes").and_then(Value::as_array_mut),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(c) = children {
        out.push(("children", c));
    }
    if let Some(m) = mask {
        out.push(("mask/nodes", m));
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn lists_children_then_mask_nodes() {
        let mut node = json!({
            "type": "group", "id": "g",
            "mask": {"type": "alpha", "nodes": [{"id": "m"}]},
            "children": [{"id": "a"}, {"id": "b"}]
        });
        let lists: Vec<(&str, usize)> = child_lists(&node)
            .into_iter()
            .map(|(k, v)| (k, v.len()))
            .collect();
        assert_eq!(lists, vec![("children", 2), ("mask/nodes", 1)]);
        for (_, list) in child_lists_mut(&mut node) {
            list.clear();
        }
        assert!(child_lists(&node).iter().all(|(_, v)| v.is_empty()));
        assert!(child_lists(&json!({"mask": {"nodes": 3}})).is_empty());
        assert!(child_lists(&json!(7)).is_empty());
    }
}
