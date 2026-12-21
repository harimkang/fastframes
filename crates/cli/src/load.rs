//! Opening documents and jobs, the project-confined file loader, and the
//! stages every command shares: structure, asset existence, renderer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fastframes_doc::{
    bind, build_scene, validate_structure, BindInputs, Diagnostic, JobFile, Loader, MediaKind,
    Override, Report, SKind, SNode, Scene, SchemaKind, Severity, Skipped, Target,
};
use fastframes_media::{probe, MediaError, MediaInfo, Tools};
use fastframes_render::svg::is_gzip;
use fastframes_render::{
    inspect_svg, is_svg_src, lint, LintOptions, Renderer, SafeZone, SvgFindings, SvgImage,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::html::{check_html, skip_html, HtmlOptions};
use crate::output::{error_diag, Failure};

/// Reads files below one directory and nothing else.
///
/// Paths are relative to the root. Absolute paths and any path that leaves
/// the root, lexically (`..`) or through a symlink, are refused.
pub struct FsLoader {
    root: PathBuf,
    tools: Option<Tools>,
    /// ffprobe results by `src`, so every media file is probed once.
    probes: Mutex<BTreeMap<String, Result<MediaInfo, ProbeFailure>>>,
}

/// Why a media file could not be probed.
#[derive(Clone, Debug)]
pub struct ProbeFailure {
    /// The format is not one media inputs may use (see
    /// `fastframes_media::INPUT_FORMATS`), e.g. a playlist.
    pub unsupported_format: bool,
    pub message: String,
}

impl FsLoader {
    /// A loader rooted at `root`, which must exist.
    pub fn new(root: &Path, tools: Option<Tools>) -> std::io::Result<FsLoader> {
        Ok(FsLoader {
            root: std::fs::canonicalize(root)?,
            tools,
            probes: Mutex::new(BTreeMap::new()),
        })
    }

    /// Uses these FFmpeg programs from now on.
    pub fn set_tools(&mut self, tools: Tools) {
        self.tools = Some(tools);
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// What ffprobe knows about the media file `src` (probed once, then
    /// remembered). FFmpeg missing, a path outside the project and a file
    /// ffprobe cannot read are environment failures.
    pub fn probe(&self, src: &str) -> Result<MediaInfo, Failure> {
        self.probe_outcome(src)
            .map_err(|e| Failure::Environment(e.message))
    }

    /// [`FsLoader::probe`] with the reason for a failure kept apart.
    pub fn probe_outcome(&self, src: &str) -> Result<MediaInfo, ProbeFailure> {
        let Some(tools) = self.tools.as_ref() else {
            return Err(ProbeFailure {
                unsupported_format: false,
                message: tools_missing(),
            });
        };
        let mut probes = self.probes.lock().unwrap_or_else(|e| e.into_inner());
        probes
            .entry(src.to_string())
            .or_insert_with(|| {
                let path = self.resolve(src).map_err(|message| ProbeFailure {
                    unsupported_format: false,
                    message,
                })?;
                probe(tools, &path).map_err(|e| ProbeFailure {
                    unsupported_format: matches!(e, MediaError::UnsupportedFormat(_)),
                    message: format!("cannot read media \"{src}\": {e}"),
                })
            })
            .clone()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// FFmpeg, when it was found on this machine.
    pub fn tools(&self) -> Option<&Tools> {
        self.tools.as_ref()
    }

    /// The path of `rel` inside the root. The file need not exist, but when
    /// it does it must not resolve outside the root.
    pub fn resolve(&self, rel: &str) -> Result<PathBuf, String> {
        if !is_confined(rel) {
            return Err(format!("\"{rel}\" is outside the project directory"));
        }
        let full = self.root.join(rel);
        if let Ok(real) = std::fs::canonicalize(&full) {
            if !real.starts_with(&self.root) {
                return Err(format!(
                    "\"{rel}\" resolves outside the project directory (through a symbolic link)"
                ));
            }
            return Ok(real);
        }
        Ok(full)
    }
}

impl Loader for FsLoader {
    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        let full = self.resolve(path)?;
        std::fs::read(&full).map_err(|e| format!("cannot read \"{path}\": {e}"))
    }

    /// The length of the stream the node uses: a file's video can end
    /// before its audio and the other way round.
    fn media_duration(&self, path: &str, kind: MediaKind) -> Option<f64> {
        self.tools.as_ref()?;
        let info = self.probe(path).ok()?;
        Some(match kind {
            MediaKind::Video => info.video.map_or(info.duration, |v| v.duration),
            MediaKind::Audio => info.audio_duration.unwrap_or(info.duration),
        })
    }
}

/// Why FFmpeg is not available, with the install hint.
pub fn tools_missing() -> String {
    match Tools::locate(None, None) {
        Err(e) => e.to_string(),
        Ok(_) => "ffmpeg was not found".to_string(),
    }
}

/// Whether `rel` is a relative path that stays below its root once `.` and
/// `..` are folded. Purely lexical (backslashes count as separators, so a
/// Windows-style escape is refused on every platform); symlinks are checked
/// by [`FsLoader::resolve`].
pub fn is_confined(rel: &str) -> bool {
    let norm = rel.replace('\\', "/");
    let bytes = norm.as_bytes();
    if norm.is_empty()
        || norm.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return false;
    }
    let mut depth = 0usize;
    for part in norm.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    true
}

/// A document ready to be checked or rendered.
pub struct Loaded {
    /// The raw document (unbound).
    pub raw: Value,
    /// Inputs, tokens and overrides from the job file and the command line.
    pub extra: BindInputs,
    /// The document file itself (for a job, the file it refers to); edits
    /// are written back here.
    pub doc_path: PathBuf,
    /// Reads below the document's directory, the root for every asset path.
    pub loader: FsLoader,
    /// The job file the document was opened through, if any.
    pub job: Option<Job>,
}

/// A job file as read from disk, kept so its `document.sha256` pin can be
/// refreshed after the document is rewritten.
pub struct Job {
    pub path: PathBuf,
    pub value: Value,
}

/// Opens a `.ff.json` document or a `.job.json` job (detected by its
/// `format` field) and merges `--inputs`, `--overrides` and `--tokens` files
/// over the job's own values.
pub fn open(
    path: &Path,
    inputs: Option<&Path>,
    overrides: Option<&Path>,
    tokens: Option<&Path>,
) -> Result<Loaded, Failure> {
    let bytes = read_file(path, "document")?;
    let first = parse_json(&bytes, "")?;
    let mut extra = BindInputs::default();
    let (raw, doc_path, job) =
        if first.get("format").and_then(Value::as_str) == Some("fastframes-job") {
            let (raw, doc_path) = open_job(&first, path, &mut extra)?;
            let job = Job {
                path: path.to_path_buf(),
                value: first,
            };
            (raw, doc_path, Some(job))
        } else {
            (first, path.to_path_buf(), None)
        };

    if let Some(file) = inputs {
        for (k, v) in json_object(file, "--inputs")? {
            extra.inputs.insert(k, v);
        }
    }
    if let Some(file) = tokens {
        for (k, v) in json_object(file, "--tokens")? {
            extra.tokens.insert(k, v);
        }
    }
    if let Some(file) = overrides {
        let bytes = read_file(file, "--overrides")?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|e| Failure::Usage(format!("{} is not valid JSON: {e}", file.display())))?;
        let list: Vec<Override> = serde_json::from_value(value).map_err(|e| {
            Failure::Usage(format!(
                "{} must be an array of {{\"id\", \"set\"}} objects: {e}",
                file.display()
            ))
        })?;
        extra.overrides.extend(list);
    }

    let dir = match doc_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let tools = Tools::locate(None, None).ok();
    let loader = FsLoader::new(&dir, tools).map_err(|e| {
        Failure::Environment(format!("cannot open directory {}: {e}", dir.display()))
    })?;
    Ok(Loaded {
        raw,
        extra,
        doc_path,
        loader,
        job,
    })
}

fn open_job(
    job: &Value,
    job_path: &Path,
    extra: &mut BindInputs,
) -> Result<(Value, PathBuf), Failure> {
    let problems = validate_structure(SchemaKind::Job, job);
    if problems.iter().any(|d| d.severity == Severity::Error) {
        return Err(Failure::Document(Report {
            diagnostics: problems,
            skipped: Vec::new(),
        }));
    }
    let parsed: JobFile = serde_json::from_value(job.clone()).map_err(|e| {
        Failure::document_error(
            "invalid_job",
            "",
            format!("the job file could not be read: {e}"),
            &["Check the job against `fastframes schema job`."],
        )
    })?;
    let job_dir = job_path.parent().unwrap_or(Path::new(""));
    let doc_path = job_dir.join(&parsed.document.src);
    let bytes = read_file(&doc_path, "document")?;
    if let Some(expected) = &parsed.document.sha256 {
        let actual = sha256_hex(&bytes);
        if !expected.eq_ignore_ascii_case(&actual) {
            return Err(Failure::document_error(
                "document_hash_mismatch",
                "/document/sha256",
                format!(
                    "the job expects {} to have sha256 {expected}, but it is {actual}",
                    parsed.document.src
                ),
                &["Update the job's `document.sha256`, or restore the document it was made for."],
            ));
        }
    }
    let raw = parse_json(&bytes, &parsed.document.src)?;
    for (k, v) in parsed.inputs.into_iter().flatten() {
        extra.inputs.insert(k, v);
    }
    for (k, v) in parsed.tokens.into_iter().flatten() {
        extra.tokens.insert(k, v);
    }
    extra
        .overrides
        .extend(parsed.overrides.into_iter().flatten());
    Ok((raw, doc_path))
}

/// Lowercase hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn read_file(path: &Path, what: &str) -> Result<Vec<u8>, Failure> {
    std::fs::read(path).map_err(|e| {
        let why = if e.kind() == std::io::ErrorKind::NotFound {
            "no such file".to_string()
        } else {
            e.to_string()
        };
        Failure::Environment(format!("cannot read {what} {}: {why}", path.display()))
    })
}

fn parse_json(bytes: &[u8], name: &str) -> Result<Value, Failure> {
    serde_json::from_slice(bytes).map_err(|e| {
        let which = if name.is_empty() {
            "the file".to_string()
        } else {
            name.to_string()
        };
        // JSON nested past what the parser reads (128 levels) can only be
        // nodes nested far deeper than groups may be.
        if e.to_string().starts_with("recursion limit exceeded") {
            return Failure::document_error(
                "nesting_too_deep",
                "",
                format!(
                    "{which} nests more than 128 levels of JSON at line {}; groups may be nested at most {} levels",
                    e.line(),
                    fastframes_doc::MAX_GROUP_DEPTH
                ),
                &["Reduce how deeply the document's objects and arrays nest."],
            );
        }
        Failure::document_error(
            "invalid_json",
            "",
            format!("{which} is not valid JSON: {e}"),
            &["Fix the JSON syntax at the reported line and column."],
        )
    })
}

fn json_object(path: &Path, flag: &str) -> Result<Map<String, Value>, Failure> {
    let bytes = read_file(path, flag)?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| Failure::Usage(format!("{} is not valid JSON: {e}", path.display())))?;
    match value {
        Value::Object(m) => Ok(m),
        _ => Err(Failure::Usage(format!(
            "{} must contain a JSON object",
            path.display()
        ))),
    }
}

/// `value` as pretty JSON (two-space indentation, key order kept) with a
/// trailing newline, written atomically to `path`. Returns the SHA-256 of the
/// bytes written.
pub fn write_json_file(path: &Path, value: &Value) -> Result<String, Failure> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|e| Failure::Internal(format!("cannot serialize the document: {e}")))?;
    text.push('\n');
    write_atomic(path, text.as_bytes())?;
    Ok(sha256_hex(text.as_bytes()))
}

/// Writes `bytes` next to `path` under a unique temporary name and renames it
/// over `path`, so a failure cannot leave half a file behind. A symbolic link
/// is followed (the target is replaced, the link stays) and an existing
/// file's permissions are kept.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let fail =
        |e: std::io::Error| Failure::Environment(format!("cannot write {}: {e}", path.display()));
    let target = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path).map_err(fail)?,
        _ => path.to_path_buf(),
    };
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = target.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()));
    let result = (|| {
        std::fs::write(&tmp, bytes)?;
        if let Ok(meta) = std::fs::metadata(&target) {
            std::fs::set_permissions(&tmp, meta.permissions())?;
        }
        std::fs::rename(&tmp, &target)
    })();
    result.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        fail(e)
    })
}

/// After the document was rewritten: when the job pins the document with a
/// `sha256`, writes the new hash into the job file. Returns whether the job
/// was updated.
pub fn update_job_pin(loaded: &Loaded, new_hash: &str) -> Result<bool, Failure> {
    let Some(job) = &loaded.job else {
        return Ok(false);
    };
    let mut value = job.value.clone();
    let Some(pin) = value.pointer_mut("/document/sha256") else {
        return Ok(false);
    };
    *pin = Value::String(new_hash.to_string());
    write_json_file(&job.path, &value)?;
    Ok(true)
}

// --- Stages --------------------------------------------------------------------

/// Structure and semantics: binding, `build_scene`, and the path-confinement
/// scan of the document's `src` values.
pub fn build(loaded: &Loaded) -> (Option<Scene>, Report) {
    let (bound, _) = bind(&loaded.raw, &loaded.extra);
    let mut diagnostics = scan_sources(&bound.value);
    let (scene, report) = build_scene(&loaded.raw, &loaded.extra, &loaded.loader);
    let mut build_diags = report.diagnostics;
    if loaded.loader.tools().is_none() {
        for d in build_diags
            .iter_mut()
            .filter(|d| d.code == "missing_duration")
        {
            d.next.push(
                "ffprobe was not found, so the length of the media file could not be read; \
                 install FFmpeg or give the clip a `dur`."
                    .to_string(),
            );
        }
    }
    diagnostics.extend(build_diags);
    let report = Report {
        diagnostics,
        skipped: report.skipped,
    };
    let scene = if report.ok() { scene } else { None };
    (scene, report)
}

/// `path_outside_project` for every `src` of the bound document (fonts,
/// images, video, audio, html pages, cue files) that is absolute or escapes
/// the project.
pub fn scan_sources(bound: &Value) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if let Some(fonts) = bound.pointer("/assets/fonts").and_then(Value::as_object) {
        for (name, font) in fonts {
            if let Some(src) = font.get("src").and_then(Value::as_str) {
                let ptr = format!("/assets/fonts/{}/src", escape(name));
                check_src(src, &ptr, "font", name, &mut out);
            }
        }
    }
    if let Some(tracks) = bound.get("tracks").and_then(Value::as_array) {
        for (i, track) in tracks.iter().enumerate() {
            if let Some(clips) = track.get("clips").and_then(Value::as_array) {
                scan_nodes(clips, &format!("/tracks/{i}/clips"), &mut out);
            }
        }
    }
    out
}

fn scan_nodes(nodes: &[Value], base: &str, out: &mut Vec<Diagnostic>) {
    for (i, node) in nodes.iter().enumerate() {
        let ptr = format!("{base}/{i}");
        let id = node.get("id").and_then(Value::as_str).unwrap_or("");
        match node.get("type").and_then(Value::as_str) {
            Some("image" | "video" | "audio" | "html") => {
                if let Some(src) = node.get("src").and_then(Value::as_str) {
                    check_src(src, &format!("{ptr}/src"), "node", id, out);
                }
            }
            Some("captions") => {
                if let Some(src) = node.pointer("/cues/src").and_then(Value::as_str) {
                    check_src(src, &format!("{ptr}/cues/src"), "node", id, out);
                }
            }
            _ => {}
        }
        for (key, list) in fastframes_doc::tree::child_lists(node) {
            scan_nodes(list, &format!("{ptr}/{key}"), out);
        }
    }
}

fn check_src(src: &str, ptr: &str, kind: &str, id: &str, out: &mut Vec<Diagnostic>) {
    if !is_confined(src) {
        out.push(outside_project(src, ptr, kind, id));
    }
}

fn outside_project(src: &str, ptr: &str, kind: &str, id: &str) -> Diagnostic {
    error_diag(
        "path_outside_project",
        ptr,
        format!("\"{src}\" is not inside the document's directory"),
        &["Put the file below the document's directory and use a relative path without `..`."],
        Some(Target {
            kind: kind.to_string(),
            id: id.to_string(),
        }),
    )
}

fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

/// `asset_not_found` (and `path_outside_project` for what the lexical scan
/// cannot see: symbolic links, component files) for every file the scene
/// names, so a missing file is a document error found before rendering.
pub fn check_assets(scene: &Scene, loader: &FsLoader) -> Report {
    let mut diagnostics = Vec::new();
    let mut skipped_checks = Vec::new();
    let mut decoded_images = std::collections::BTreeMap::new();
    check_fonts(scene, loader, &mut diagnostics);
    let mut stack: Vec<&SNode> = scene.tracks.iter().flat_map(|t| &t.nodes).collect();
    stack.reverse();
    while let Some(n) = stack.pop() {
        let src = match &n.kind {
            SKind::External { provider, .. } => {
                let ptr = n.pointer.clone();
                diagnostics.push(error_diag(
                    "unsupported_node",
                    &ptr,
                    format!(
                        "external layers are not supported by this version (node \"{}\", provider \"{provider}\")",
                        n.id
                    ),
                    &["Remove the node or replace it with a supported one."],
                    Some(Target {
                        kind: "node".to_string(),
                        id: n.id.clone(),
                    }),
                ));
                None
            }
            SKind::Image { src, .. } => Some(src),
            SKind::Video(v) => Some(&v.src),
            SKind::Audio(a) => Some(&a.src),
            // The entry page; what it loads is checked when it is opened.
            SKind::Html(h) => Some(&h.src),
            _ => None,
        };
        let subs: Vec<&SNode> = n.sub_nodes().collect();
        stack.extend(subs.into_iter().rev());
        if let Some(src) = src {
            // Nodes of an expanded component carry the instance's pointer.
            let ptr = if n.id.contains('/') {
                n.pointer.clone()
            } else {
                format!("{}/src", n.pointer)
            };
            let before = diagnostics.len();
            check_file(src, &ptr, "node", &n.id, loader, &mut diagnostics);
            let is_video = matches!(n.kind, SKind::Video(_));
            if diagnostics.len() == before && (is_video || matches!(n.kind, SKind::Audio(_))) {
                check_media(
                    src,
                    &ptr,
                    n,
                    is_video,
                    loader,
                    &mut diagnostics,
                    &mut skipped_checks,
                );
            }
            if diagnostics.len() == before && matches!(n.kind, SKind::Image { .. }) {
                check_image(
                    src,
                    &ptr,
                    &n.id,
                    loader,
                    &mut decoded_images,
                    &mut diagnostics,
                );
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    diagnostics.retain(|d| seen.insert((d.code.clone(), d.path.clone(), d.message.clone())));
    Report {
        diagnostics,
        skipped: skipped_checks,
    }
}

/// One finding about an image file, kept per `src` so a file used by many
/// nodes is read once: `(code, is error, message, next)`.
type ImageFinding = (&'static str, bool, String, &'static str);

/// Decodes an `image` node's file once per `src` (as `render` will), so a
/// file that is not a readable PNG, JPEG or WebP is `invalid_media` here
/// rather than a failure halfway through a render. An SVG is parsed instead
/// (`svg_invalid` when it cannot be) and scanned for content that is not
/// drawn, each kind a warning.
fn check_image(
    src: &str,
    ptr: &str,
    id: &str,
    loader: &FsLoader,
    decoded: &mut BTreeMap<String, Vec<ImageFinding>>,
    out: &mut Vec<Diagnostic>,
) {
    let findings = decoded
        .entry(src.to_string())
        .or_insert_with(|| image_findings(src, loader));
    for (code, error, message, next) in findings.iter() {
        let mut d = error_diag(
            code,
            ptr,
            message.clone(),
            &[next],
            Some(Target {
                kind: "node".to_string(),
                id: id.to_string(),
            }),
        );
        if !error {
            d.severity = Severity::Warning;
        }
        out.push(d);
    }
}

fn image_findings(src: &str, loader: &FsLoader) -> Vec<ImageFinding> {
    let path = match loader.resolve(src) {
        Ok(p) => p,
        Err(e) => return vec![invalid_image(src, e)],
    };
    if !is_svg_src(src) {
        return match crate::assets::decode_image(&path) {
            Ok(_) => Vec::new(),
            Err(e) => vec![invalid_image(src, e)],
        };
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => return vec![invalid_image(src, e.to_string())],
    };
    if is_gzip(&bytes) {
        return vec![(
            "svg_invalid",
            true,
            format!(
                "\"{src}\" cannot be read as an SVG: gzip-compressed SVG (.svgz) is not supported"
            ),
            "Export the artwork as plain SVG (uncompressed XML) and point `src` at that file.",
        )];
    }
    if let Err(e) = SvgImage::parse(&bytes) {
        return vec![(
            "svg_invalid",
            true,
            format!("\"{src}\" cannot be read as an SVG: {e}"),
            "Fix the SVG so it is well-formed XML with an `<svg>` root and a positive `width` and `height` (or a `viewBox`), or export the artwork as PNG.",
        )];
    }
    svg_scan_findings(src, inspect_svg(&bytes))
}

/// The findings of an SVG content scan. A file that parses but cannot be
/// scanned is refused rather than reported clean, since what it contains
/// that would not be drawn is unknown.
fn svg_scan_findings(src: &str, scan: Result<SvgFindings, String>) -> Vec<ImageFinding> {
    let f = match scan {
        Ok(f) => f,
        Err(e) => {
            return vec![(
            "svg_invalid",
            true,
            format!("\"{src}\" could not be scanned for content that is not drawn: {e}"),
            "Re-export the SVG as plain UTF-8 XML from your editor, or export the artwork as PNG.",
        )]
        }
    };
    let mut out = Vec::new();
    if f.scripts > 0 {
        out.push((
            "svg_script_ignored",
            false,
            format!(
                "\"{src}\" has {} script(s) or event handler attribute(s); SVG scripts never run",
                f.scripts
            ),
            "Remove the `<script>` elements and `on*` attributes, or animate the image node with `animate` instead.",
        ));
    }
    if f.animations > 0 {
        out.push((
            "svg_animation_ignored",
            false,
            format!(
                "\"{src}\" has {} SVG animation element(s) (`<animate>`, `<set>`, ...); the SVG is drawn as its static state",
                f.animations
            ),
            "Animate the image node with `animate` instead, or split the artwork into separate nodes.",
        ));
    }
    if !f.external_refs.is_empty() {
        out.push((
            "svg_external_reference_ignored",
            false,
            format!(
                "\"{src}\" refers to content outside the file, which is not loaded: {}",
                f.external_refs.join(", ")
            ),
            "Inline the referenced content into the SVG, or place it as its own `image` node.",
        ));
    }
    if f.images > 0 {
        out.push((
            "svg_image_ignored",
            false,
            format!(
                "\"{src}\" has {} `<image>` element(s); raster images inside SVGs are not drawn",
                f.images
            ),
            "Place the raster picture as its own `image` node.",
        ));
    }
    if f.text > 0 {
        out.push((
            "svg_text_unsupported",
            false,
            format!(
                "\"{src}\" has {} `<text>` element(s); text inside SVGs is not drawn",
                f.text
            ),
            "Convert the text to outlines (paths) in your editor, or use a `text` node.",
        ));
    }
    out
}

fn invalid_image(src: &str, e: String) -> ImageFinding {
    (
        "invalid_media",
        true,
        format!("\"{src}\" cannot be decoded as an image: {e}"),
        "Use a PNG, JPEG or WebP file.",
    )
}

/// Probes the media file of a `video` or `audio` node: a file ffprobe cannot
/// read is `invalid_media`, a `video` node's file without a video stream
/// `no_video_stream`. Without ffprobe nothing can be known, which the report
/// says under `skipped` (the stream lengths the resolver checks were not
/// checked either).
fn check_media(
    src: &str,
    ptr: &str,
    n: &SNode,
    is_video: bool,
    loader: &FsLoader,
    out: &mut Vec<Diagnostic>,
    skipped_out: &mut Vec<Skipped>,
) {
    let target = || Target {
        kind: "node".to_string(),
        id: n.id.clone(),
    };
    if loader.tools().is_none() {
        skipped_out.push(Skipped {
            check: "media".to_string(),
            target: Some(target()),
            reason: format!(
                "ffprobe was not found, so \"{src}\" was not probed: its length and streams were not checked"
            ),
        });
        return;
    }
    match loader.probe_outcome(src) {
        Err(e) if e.unsupported_format => out.push(error_diag(
            "unsupported_media_format",
            ptr,
            format!(
                "\"{src}\" is not a single media file: playlists (HLS, DASH), concat scripts, image sequences and other formats that refer to further files are refused"
            ),
            &["Point `src` at a video or audio file such as MP4, MOV, MKV, WebM, MPEG-TS, M4A, MP3 or WAV."],
            Some(target()),
        )),
        Err(e) => out.push(error_diag(
            "invalid_media",
            ptr,
            e.message,
            &["Use a video or audio file FFmpeg can read (for example MP4, MOV, WebM, MKV, M4A, WAV)."],
            Some(target()),
        )),
        Ok(info) if is_video && info.video.is_none() => out.push(error_diag(
            "no_video_stream",
            ptr,
            format!(
                "\"{src}\" has no video stream, so video node \"{}\" has nothing to show",
                n.id
            ),
            &["Use an `audio` node for a sound-only file, or point `src` at a video."],
            Some(target()),
        )),
        Ok(_) => {}
    }
}

fn check_fonts(scene: &Scene, loader: &FsLoader, out: &mut Vec<Diagnostic>) {
    for (name, src) in &scene.fonts {
        let ptr = format!("/assets/fonts/{}/src", escape(name));
        check_file(src, &ptr, "font", name, loader, out);
    }
}

fn check_file(
    src: &str,
    ptr: &str,
    kind: &str,
    id: &str,
    loader: &FsLoader,
    out: &mut Vec<Diagnostic>,
) {
    match loader.resolve(src) {
        Err(_) => out.push(outside_project(src, ptr, kind, id)),
        Ok(path) if !path.is_file() => out.push(error_diag(
            "asset_not_found",
            ptr,
            format!("\"{src}\" does not exist next to the document"),
            &[&format!(
                "Create {src} below {}, or fix `src`.",
                loader.root().display()
            )],
            Some(Target {
                kind: kind.to_string(),
                id: id.to_string(),
            }),
        )),
        Ok(_) => {}
    }
}

/// A declared font's name and the bytes of its file.
pub type FontFile = (String, Arc<Vec<u8>>);

/// The bytes of every font the scene declares.
pub fn read_fonts(scene: &Scene, loader: &FsLoader) -> Result<Vec<FontFile>, Failure> {
    scene
        .fonts
        .iter()
        .map(|(name, src)| {
            loader
                .read(src)
                .map(|b| (name.clone(), Arc::new(b)))
                .map_err(|e| Failure::Environment(format!("font \"{name}\": {e}")))
        })
        .collect()
}

/// Lays out all text (`Renderer::new`). The renderer is `None` when layout
/// reported errors; the report then holds them.
pub fn make_renderer(
    scene: Scene,
    loader: &FsLoader,
) -> Result<(Option<Renderer>, Report), Failure> {
    let fonts = read_fonts(&scene, loader)?;
    Ok(match Renderer::new(scene, fonts) {
        Ok((renderer, report)) => (Some(renderer), report),
        Err(report) => (None, report),
    })
}

/// A report entry for a check that did not run.
pub fn skipped(check: &str, reason: &str) -> Skipped {
    Skipped {
        check: check.to_string(),
        target: None,
        reason: reason.to_string(),
    }
}

/// What the `html` stage of [`check_all`] does.
#[derive(Clone, Copy, Debug)]
pub enum HtmlCheck<'a> {
    /// Open every html node's page in Chrome (see `html::check_html`),
    /// stopping when the flag is set.
    Run(
        &'a HtmlOptions,
        Option<&'static Arc<std::sync::atomic::AtomicBool>>,
    ),
    /// List every html node as skipped, for this reason.
    Skip(&'a str),
    /// No html stage (`render` captures the pages itself).
    Off,
}

/// The full check, as `fastframes check` runs it: structure, assets, text
/// layout, the design lint and the html pages, in order; a stage with
/// errors skips the ones after it (and says so in `skipped`). The renderer
/// comes back when the document has no errors.
pub fn check_all(
    loaded: &Loaded,
    zone: Option<SafeZone>,
    html: HtmlCheck<'_>,
) -> Result<(Report, Option<Renderer>), Failure> {
    let blocked = "document has errors";
    // The html stage is listed with the others when it would have run.
    let html_stage = !matches!(html, HtmlCheck::Off) && has_html_nodes(&loaded.raw);
    let later = |checks: &[&'static str]| -> Vec<&'static str> {
        let mut v = checks.to_vec();
        if html_stage {
            v.push("html");
        }
        v
    };
    let (scene, mut report) = build(loaded);
    let Some(scene) = scene else {
        for check in later(&["assets", "layout", "lint"]) {
            report.skipped.push(skipped(check, blocked));
        }
        return Ok((report, None));
    };

    report.merge(check_assets(&scene, &loaded.loader));
    if let Some(d) = canvas_not_encodable(&scene) {
        let mut d = d;
        d.severity = Severity::Warning;
        d.next.push(
            "`frame`, `sheet` and `hash` work, but `render` refuses this canvas.".to_string(),
        );
        report.diagnostics.push(d);
    }
    if !report.ok() {
        for check in later(&["layout", "lint"]) {
            report.skipped.push(skipped(check, blocked));
        }
        return Ok((report, None));
    }

    let (renderer, layout) = make_renderer(scene, &loaded.loader)?;
    report.merge(layout);
    match renderer {
        Some(renderer) if report.ok() => {
            report.merge(lint(&renderer, &LintOptions { safe_zone: zone }));
            match html {
                HtmlCheck::Run(opts, cancel) => {
                    report.merge(check_html(&renderer, loaded, opts, cancel)?)
                }
                HtmlCheck::Skip(reason) => report.merge(skip_html(&renderer, reason)),
                HtmlCheck::Off => {}
            }
            let renderer = report.ok().then_some(renderer);
            Ok((report, renderer))
        }
        _ => {
            for check in later(&["lint"]) {
                report.skipped.push(skipped(check, blocked));
            }
            Ok((report, None))
        }
    }
}

/// True when the raw document (components included) has an `html` node.
fn has_html_nodes(v: &Value) -> bool {
    match v {
        Value::Object(m) => {
            m.get("type").and_then(Value::as_str) == Some("html") || m.values().any(has_html_nodes)
        }
        Value::Array(a) => a.iter().any(has_html_nodes),
        _ => false,
    }
}

/// `canvas_not_encodable` (an error) when H.264 output cannot hold the
/// canvas: yuv420p needs an even width and height. `render` stops on it;
/// `check` reports it as a warning.
pub fn canvas_not_encodable(scene: &Scene) -> Option<Diagnostic> {
    let canvas = &scene.canvas;
    (!canvas.width.is_multiple_of(2) || !canvas.height.is_multiple_of(2)).then(|| {
        error_diag(
            "canvas_not_encodable",
            "/canvas",
            format!(
                "the canvas is {}x{}, but H.264 video (yuv420p) needs an even width and height",
                canvas.width, canvas.height
            ),
            &["Make `canvas.width` and `canvas.height` even."],
            None,
        )
    })
}

/// Runs structure, asset and layout stages; any error becomes
/// [`Failure::Document`]. Used by every command except `check`.
pub fn prepare(loaded: &Loaded) -> Result<Renderer, Failure> {
    let (scene, mut report) = build(loaded);
    let Some(scene) = scene else {
        return Err(Failure::Document(report));
    };
    report.merge(check_assets(&scene, &loaded.loader));
    if !report.ok() {
        return Err(Failure::Document(report));
    }
    let (renderer, layout) = make_renderer(scene, &loaded.loader)?;
    report.merge(layout);
    match renderer {
        Some(renderer) if report.ok() => Ok(renderer),
        _ => Err(Failure::Document(report)),
    }
}

/// The scene alone, for commands that only need the document's structure.
pub fn structure(loaded: &Loaded) -> Result<Scene, Failure> {
    let (scene, mut report) = build(loaded);
    let Some(scene) = scene else {
        return Err(Failure::Document(report));
    };
    check_fonts(&scene, &loaded.loader, &mut report.diagnostics);
    if report.ok() {
        Ok(scene)
    } else {
        Err(Failure::Document(report))
    }
}

#[cfg(test)]
mod svg_tests {
    use super::*;

    #[test]
    fn an_svg_that_cannot_be_scanned_is_not_silently_clean() {
        let f = svg_scan_findings("a.svg", Err("too many nodes".to_string()));
        assert_eq!(f.len(), 1);
        let (code, error, message, next) = &f[0];
        assert_eq!(*code, "svg_invalid");
        assert!(*error);
        assert!(message.contains("too many nodes"), "{message}");
        assert!(!next.is_empty());
    }
}
