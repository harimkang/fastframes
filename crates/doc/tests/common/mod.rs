#![allow(dead_code)]

use std::collections::BTreeMap;

use fastframes_doc::{
    build_scene, BindInputs, Diagnostic, Loader, MediaKind, Report, SNode, Scene,
};
use serde_json::{json, Value};

/// An in-memory loader: files by relative path, media durations by path.
#[derive(Default)]
pub struct MemLoader {
    pub files: BTreeMap<String, Vec<u8>>,
    pub media: BTreeMap<String, f64>,
}

impl MemLoader {
    pub fn with_file(mut self, path: &str, content: &Value) -> Self {
        self.files
            .insert(path.to_string(), serde_json::to_vec(content).unwrap());
        self
    }

    pub fn with_media(mut self, path: &str, seconds: f64) -> Self {
        self.media.insert(path.to_string(), seconds);
        self
    }
}

impl Loader for MemLoader {
    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| format!("no such file: {path}"))
    }

    fn media_duration(&self, path: &str, _kind: MediaKind) -> Option<f64> {
        self.media.get(path).copied()
    }
}

/// A document with a 30 fps canvas and one font; every clip gets its own track
/// (`track-0`, `track-1`, ...) so that clips never collide.
pub fn doc(clips: Vec<Value>) -> Value {
    let tracks: Vec<Value> = clips
        .into_iter()
        .enumerate()
        .map(|(i, c)| json!({"id": format!("track-{i}"), "clips": [c]}))
        .collect();
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 1080, "height": 1920, "fps": 30},
        "assets": {"fonts": {"main": {"src": "fonts/main.ttf"}}},
        "tracks": tracks
    })
}

/// Like [`doc`] but with every clip on the single track `main`.
pub fn doc1(clips: Vec<Value>) -> Value {
    json!({
        "format": "fastframes", "version": 1,
        "canvas": {"width": 1080, "height": 1920, "fps": 30},
        "assets": {"fonts": {"main": {"src": "fonts/main.ttf"}}},
        "tracks": [{"id": "main", "clips": clips}]
    })
}

pub fn rect(id: &str, at: Value, dur: f64) -> Value {
    json!({"type": "rect", "id": id, "at": at, "dur": dur, "fill": "#fff"})
}

pub fn build(raw: &Value) -> (Option<Scene>, Report) {
    build_with(raw, &MemLoader::default())
}

pub fn build_with(raw: &Value, loader: &MemLoader) -> (Option<Scene>, Report) {
    build_scene(raw, &BindInputs::default(), loader)
}

pub fn code_list(report: &Report) -> Vec<&str> {
    report.diagnostics.iter().map(|d| d.code.as_str()).collect()
}

pub fn find<'a>(nodes: &'a [SNode], id: &str) -> Option<&'a SNode> {
    for n in nodes {
        if n.id == id {
            return Some(n);
        }
        if let fastframes_doc::SKind::Group { children, .. } = &n.kind {
            if let Some(found) = find(children, id) {
                return Some(found);
            }
        }
    }
    None
}

pub fn node<'a>(scene: &'a Scene, id: &str) -> &'a SNode {
    scene
        .tracks
        .iter()
        .find_map(|t| find(&t.nodes, id))
        .unwrap_or_else(|| panic!("no node {id}"))
}

pub fn diag<'a>(report: &'a Report, code: &str) -> &'a Diagnostic {
    report
        .diagnostics
        .iter()
        .find(|d| d.code == code)
        .unwrap_or_else(|| panic!("no {code} in {:#?}", report.diagnostics))
}

pub fn secs(s: f64) -> fastframes_doc::Ticks {
    fastframes_doc::Ticks::from_seconds(s)
}
