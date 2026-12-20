//! `fastframes import-html`: a document that plays an HTML composition.
//!
//! The composition (a HyperFrames project: a root element with
//! `data-composition-id`, `data-width`, `data-height` and `data-duration`) is
//! read statically, never executed, and only below its directory. The
//! document written has one `html` node showing the page for the whole
//! duration and one `audio` node per timed `<audio>` (and per unmuted
//! `<video>` whose file has sound), since html layers capture pictures only.
//! What cannot be carried over is reported as a note or a diagnostic, never
//! dropped silently. The result is then checked like `fastframes check`.

use std::path::{Component, Path, PathBuf};

use fastframes_doc::{Category, Diagnostic, Report, Severity, Target};
use fastframes_media::Tools;
use fastframes_web::scan::{
    network_url, printable, scan_composition, Composition, CompositionError, NetworkRef,
    MAX_NESTED, MAX_NETWORK, MAX_NOTES,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

use crate::args::ImportHtmlArgs;
use crate::html::HtmlOptions;
use crate::load::{self, is_confined, FsLoader, HtmlCheck};
use crate::output::{error_diag, format_report, ExitCode, Failure, Outcome};

/// The id of the generated html node.
const HTML_NODE: &str = "composition";

/// The largest HTML file read: the scan keeps memory linear, but a page
/// this large is not a composition anyone wrote by hand.
pub const MAX_HTML_BYTES: u64 = 32 << 20;

/// The canvas limits of a document (see `docs/format.md`).
const MAX_CANVAS: u32 = 16384;
const MAX_FPS: f64 = 1000.0;

/// The most audio nodes one import writes.
const MAX_AUDIO_NODES: usize = 1000;

pub fn run(args: &ImportHtmlArgs) -> Result<Outcome, Failure> {
    if !(args.fps.is_finite() && args.fps > 0.0 && args.fps <= MAX_FPS) {
        return Err(Failure::Usage(format!(
            "--fps must be above 0 and at most {MAX_FPS}, got {}",
            args.fps
        )));
    }
    if let Some(d) = args.duration {
        if !(d.is_finite() && d > 0.0) {
            return Err(Failure::Usage(format!(
                "--duration must be a positive number of seconds, got {d}"
            )));
        }
    }
    // Parsed first, so a wrong flag fails before anything is written.
    let html_opts = HtmlOptions::from_args(&args.html, 1, false)?;

    let (comp_dir, entry_name) = entry_of(&args.path)?;
    let entry = comp_dir.join(&entry_name);
    let html = read_html(&entry)?;
    let comp = composition(&html, &entry)?;
    let duration = match args.duration.or(comp.duration) {
        Some(d) => d,
        None => {
            return Err(Failure::Document(Report {
                diagnostics: vec![error_diag(
                    "import_no_duration",
                    "",
                    format!(
                        "the composition root \"{}\" in {} has no data-duration, and no --duration was given",
                        comp.id,
                        entry.display()
                    ),
                    &[
                        "Pass the length in seconds with --duration, or add data-duration to the root element.",
                    ],
                    None,
                )],
                skipped: Vec::new(),
            }))
        }
    };

    let out = args
        .output
        .clone()
        .unwrap_or_else(|| comp_dir.join("composition.ff.json"));
    let out_dir = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let out_dir_real = std::fs::canonicalize(&out_dir).map_err(|e| {
        Failure::Environment(format!(
            "cannot use the output directory {}: {e}",
            out_dir.display()
        ))
    })?;
    let comp_real = std::fs::canonicalize(&comp_dir)
        .map_err(|e| Failure::Environment(format!("cannot read {}: {e}", comp_dir.display())))?;
    let Ok(comp_rel) = comp_real.strip_prefix(&out_dir_real) else {
        return Err(Failure::Usage(format!(
            "the output {} must be in the composition's directory ({}) or a directory above it, so the page is inside the document's project",
            out.display(),
            comp_dir.display()
        )));
    };
    let comp_rel = slash_path(comp_rel)?;
    let out_file = out_dir_real.join(out.file_name().ok_or_else(|| {
        Failure::Usage(format!("the output {} is not a file name", out.display()))
    })?);
    if std::fs::canonicalize(&out_file).ok() == std::fs::canonicalize(&entry).ok() {
        return Err(Failure::Usage(format!(
            "the output {} is the composition's own HTML file",
            out.display()
        )));
    }
    if std::fs::symlink_metadata(&out).is_ok() && !args.force {
        return Err(Failure::Environment(format!(
            "{} already exists; pass --force to replace it",
            out.display()
        )));
    }

    let src = join_rel(&comp_rel, &entry_name);
    let mut notes = Notes {
        list: comp.notes.clone(),
        more: comp.notes_more,
    };
    let audio = audio_clips(&comp, &comp_rel, &out_dir_real, &mut notes);
    // A URL counts as mapped only when a --map-url names it exactly, as the
    // page's request filter matches.
    let unmapped: Vec<&NetworkRef> = comp
        .network
        .iter()
        .filter(|n| !html_opts.map_url.contains_key(&n.url))
        .collect();
    if html.contains("requestAnimationFrame") {
        notes.push(
            "the page calls requestAnimationFrame: animation driven only by it (or by timers) does not follow the frame time; `check` with Chrome reports such pages as html_no_seek_target".to_string(),
        );
    }
    let map_url = map_url_lines(&unmapped, &out_dir);
    if !map_url.is_empty() {
        notes.push(format!(
            "the page loads {} file(s) from the network, which html layers refuse by default: save each one at the path shown and pass its --map-url line to check, frame, sheet, hash and render (or allow the network with --allow-network)",
            map_url.len()
        ));
    }
    if comp.network_more > 0 {
        notes.push(format!(
            "the page loads {} more network file(s) than are listed here ({MAX_NETWORK}); `check` with Chrome reports each one it requests as html_network_blocked",
            comp.network_more
        ));
    }
    let notes = notes.finish();

    let doc = document(args.fps, duration, &comp, &src, audio);
    load::write_json_file(&out, &doc)?;

    let mut report = Report::default();
    for nested in &comp.nested {
        report.diagnostics.push(nested_diag(nested));
    }
    if comp.nested_more > 0 {
        let mut d = nested_diag("");
        d.message = format!(
            "the page has {} more nested compositions than are listed here ({MAX_NESTED}); none of them will play as in HyperFrames",
            comp.nested_more
        );
        report.diagnostics.push(d);
    }
    let loaded = load::open(&out, None, None, None)?;
    let stage = if args.skip_html {
        HtmlCheck::Skip("--skip-html")
    } else {
        HtmlCheck::Run(&html_opts, Some(crate::interrupt::flag()))
    };
    let (checked, _) = load::check_all(&loaded, None, stage)?;
    report.merge(checked);

    let mut value = report.to_json();
    if let Some(obj) = value.as_object_mut() {
        obj.insert("output".to_string(), json!(out.display().to_string()));
        obj.insert("notes".to_string(), json!(notes));
        obj.insert(
            "map_url".to_string(),
            Value::Array(
                map_url
                    .iter()
                    .map(|m| json!({"url": m.url, "what": m.what, "file": m.file, "arg": m.arg}))
                    .collect(),
            ),
        );
    }
    let mut human = format!("wrote {}\n", out.display());
    for n in &notes {
        human.push_str(&format!("note: {n}\n"));
    }
    for m in &map_url {
        human.push_str(&format!(
            "  {} loads {}:\n    {}\n",
            m.what,
            printable(&m.url),
            m.arg
        ));
    }
    human.push_str(&format_report(&report, false));
    let exit = if report.ok() {
        ExitCode::Ok
    } else {
        ExitCode::Document
    };
    Ok(Outcome {
        json: value,
        human,
        exit,
    })
}

/// The composition's directory and the name of its HTML file.
fn entry_of(path: &Path) -> Result<(PathBuf, String), Failure> {
    let meta = std::fs::metadata(path)
        .map_err(|e| Failure::Environment(format!("cannot read {}: {e}", path.display())))?;
    if meta.is_dir() {
        return Ok((path.to_path_buf(), "index.html".to_string()));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Failure::Usage(format!("{} is not a usable file name", path.display())))?;
    let lower = name.to_ascii_lowercase();
    if !(lower.ends_with(".html") || lower.ends_with(".htm")) {
        return Err(Failure::Usage(format!(
            "{} is not an HTML file: give a directory with an index.html, or a file ending in .html or .htm",
            path.display()
        )));
    }
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    Ok((dir, name.to_string()))
}

/// Notes for the user: the first [`MAX_NOTES`], then a count of the rest.
struct Notes {
    list: Vec<String>,
    more: usize,
}

impl Notes {
    fn push(&mut self, n: String) {
        if self.list.len() < MAX_NOTES {
            self.list.push(n);
        } else {
            self.more += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.more > 0 {
            self.list.push(format!("... and {} more notes", self.more));
        }
        self.list
    }
}

/// The text of the HTML file: UTF-8 (a byte order mark is dropped), or
/// UTF-16 with a byte order mark; at most [`MAX_HTML_BYTES`].
fn read_html(entry: &Path) -> Result<String, Failure> {
    use std::io::Read;
    let cannot =
        |e: std::io::Error| Failure::Environment(format!("cannot read {}: {e}", entry.display()));
    let file = std::fs::File::open(entry).map_err(cannot)?;
    let mut bytes = Vec::new();
    file.take(MAX_HTML_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    if bytes.len() as u64 > MAX_HTML_BYTES {
        return Err(Failure::Usage(format!(
            "{} is larger than {} MiB, the most import-html reads",
            entry.display(),
            MAX_HTML_BYTES >> 20
        )));
    }
    decode_html(&bytes).map_err(|why| {
        Failure::Usage(format!(
            "{} {why}; save it as UTF-8 (or UTF-16 with a byte order mark)",
            entry.display()
        ))
    })
}

fn decode_html(bytes: &[u8]) -> Result<String, String> {
    let utf16 = |rest: &[u8], le: bool| -> Result<String, String> {
        if !rest.len().is_multiple_of(2) {
            return Err("is UTF-16 with an odd number of bytes".to_string());
        }
        let units = rest.chunks_exact(2).map(|c| {
            if le {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        });
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .map_err(|_| "is not valid UTF-16".to_string())
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => {
            String::from_utf8(rest.to_vec()).map_err(|_| "is not valid UTF-8".to_string())
        }
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        _ => String::from_utf8(bytes.to_vec()).map_err(|e| {
            format!(
                "is not UTF-8 (an invalid byte at offset {})",
                e.utf8_error().valid_up_to()
            )
        }),
    }
}

/// The composition of `html`, or the document error that stops the import.
fn composition(html: &str, entry: &Path) -> Result<Composition, Failure> {
    let comp = scan_composition(html).map_err(|e| match e {
        CompositionError::NoRoot => Failure::document_error(
            "import_no_composition",
            "",
            format!(
                "{} has no composition root: no element has a data-composition-id attribute",
                entry.display()
            ),
            &["Import the HTML file of a composition whose root element has data-composition-id, data-width, data-height and data-duration."],
        ),
        CompositionError::RootInTemplate => Failure::document_error(
            "import_no_composition",
            "",
            format!("{}: {e}", entry.display()),
            &["Import the page whose element names this file in data-composition-src (usually index.html)."],
        ),
        CompositionError::Invalid(message) => Failure::document_error(
            "invalid_value",
            "",
            format!("{}: {message}", entry.display()),
            &["Give the root element whole-number data-width and data-height and a positive data-duration in seconds."],
        ),
    })?;
    for (name, v) in [("data-width", comp.width), ("data-height", comp.height)] {
        if v > MAX_CANVAS {
            return Err(Failure::document_error(
                "invalid_value",
                "",
                format!(
                    "{}: the composition root has {name}=\"{v}\", above the canvas limit of {MAX_CANVAS} pixels",
                    entry.display()
                ),
                &["Give the root a data-width and data-height of at most 16384."],
            ));
        }
    }
    Ok(comp)
}

/// A relative path written with `/`, refusing names that are not UTF-8.
fn slash_path(rel: &Path) -> Result<String, Failure> {
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => {
                parts.push(s.to_str().ok_or_else(|| {
                    Failure::Usage(format!("{} is not a UTF-8 path", rel.display()))
                })?)
            }
            Component::CurDir => {}
            _ => {
                return Err(Failure::Usage(format!(
                    "{} is not a plain relative path",
                    rel.display()
                )))
            }
        }
    }
    Ok(parts.join("/"))
}

fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// A number as JSON, whole numbers without a fraction (`5`, not `5.0`).
fn num(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// Whether `id` is a valid node id (`[A-Za-z_][A-Za-z0-9_-]*`).
fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The project path of a media `src` written in the page, relative to the
/// document directory: query and fragment removed, percent-escapes decoded,
/// and the path kept inside the project. `Err` says why it cannot be used.
fn media_path(src: &str, comp_rel: &str) -> Result<String, String> {
    if network_url(src).is_some() {
        return Err("is loaded from the network".to_string());
    }
    // Browsers read `\` as `/` in http URLs.
    let src = src.replace('\\', "/");
    let path = src.split(['?', '#']).next().unwrap_or("");
    if path.contains(':') {
        return Err("is not a file of the project".to_string());
    }
    if path.starts_with('/') {
        return Err(
            "is an absolute path; html layers serve the page's directory, so write it relative to the page"
                .to_string(),
        );
    }
    let decoded = percent_decode(path).ok_or("has an invalid percent-escape")?;
    let full = join_rel(comp_rel, &decoded);
    if !is_confined(&full) {
        return Err("is outside the document's project directory".to_string());
    }
    // Fold `.` and `..` so the document holds a plain path.
    let mut parts: Vec<&str> = Vec::new();
    for p in full.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(p),
        }
    }
    if parts.is_empty() {
        return Err("names no file".to_string());
    }
    Ok(parts.join("/"))
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// One `audio` node per timed `<audio>` and per unmuted `<video>` with an
/// audio stream (when ffprobe is missing, every unmuted `<video>`, with a
/// note). Ids come from the element's `id` when it is a valid, unused node
/// id, otherwise `<tag>-<n>`; both depend only on the page.
fn audio_clips(
    comp: &Composition,
    comp_rel: &str,
    out_dir: &Path,
    notes: &mut Notes,
) -> Vec<Value> {
    let mut used = Vec::new();
    let clips = audio_nodes(comp, comp_rel, out_dir, notes, &mut used);
    pack_tracks(clips, &mut used)
}

/// The audio nodes with their start and (when known) end, in page order.
fn audio_nodes(
    comp: &Composition,
    comp_rel: &str,
    out_dir: &Path,
    notes: &mut Notes,
    ids: &mut Vec<String>,
) -> Vec<(Value, f64, Option<f64>)> {
    let tools = Tools::locate(None, None).ok();
    let have_probe = tools.is_some();
    let loader = FsLoader::new(out_dir, tools).ok();
    let mut used: Vec<String> = vec![
        HTML_NODE.to_string(),
        "html".to_string(),
        "audio".to_string(),
    ];
    let mut clips = Vec::new();
    let mut ffprobe_noted = false;
    for (n, m) in comp.media.iter().enumerate() {
        let what = match &m.id {
            Some(id) if !id.is_empty() => format!("<{} id=\"{}\">", m.tag, printable(id)),
            _ => format!("<{} src=\"{}\">", m.tag, printable(&m.src)),
        };
        let src = printable(&m.src);
        if m.muted {
            if m.tag == "audio" {
                notes.push(format!("{what} is muted; it was not imported"));
            }
            continue;
        }
        let path = match media_path(&m.src, comp_rel) {
            Ok(p) => p,
            Err(why) => {
                notes.push(format!(
                    "{what}: src \"{src}\" {why}; its sound was not imported"
                ));
                continue;
            }
        };
        if let Some(frag) = m.src.split_once('#').map(|(_, f)| f) {
            if frag.starts_with("t=") {
                notes.push(format!(
                    "{what}: the media fragment \"#{}\" of its src is ignored; use data-media-start and data-duration to trim",
                    printable(frag)
                ));
            }
        }
        // The file must exist, be a file, and stay in the project (also
        // through symbolic links).
        let usable = match loader.as_ref().map(|l| l.resolve(&path)) {
            Some(Ok(full)) => match std::fs::metadata(&full) {
                Ok(meta) if meta.is_file() => Ok(()),
                Ok(_) => Err("is not a file"),
                Err(_) => Err("was not found"),
            },
            Some(Err(_)) => Err("leaves the project folder (through a symbolic link)"),
            None => Err("cannot be looked up"),
        };
        if let Err(why) = usable {
            notes.push(format!(
                "{what}: \"{path}\" {why}; its sound was not imported"
            ));
            continue;
        }
        if clips.len() == MAX_AUDIO_NODES {
            notes.push(format!(
                "the page has more than {MAX_AUDIO_NODES} timed media elements with sound; only the first {MAX_AUDIO_NODES} were imported"
            ));
            break;
        }
        if m.tag == "video" {
            match (have_probe, loader.as_ref()) {
                (true, Some(loader)) => match loader.probe_outcome(&path) {
                    Ok(info) if !info.has_audio => continue,
                    Ok(_) => {}
                    Err(e) => notes.push(format!(
                        "{what}: ffprobe could not read \"{path}\" ({}); its sound was imported, and check reports the file",
                        printable(&e.message)
                    )),
                },
                _ => {
                    if !ffprobe_noted {
                        ffprobe_noted = true;
                        notes.push(
                            "ffprobe was not found, so unmuted <video> elements were imported as audio without checking that their files have sound".to_string(),
                        );
                    }
                }
            }
        }
        let mut id = match &m.id {
            Some(id) if valid_id(id) && !used.contains(id) => id.clone(),
            _ => format!("{}-{}", m.tag, n + 1),
        };
        while used.contains(&id) {
            id.push('_');
        }
        used.push(id.clone());
        let mut clip = Map::new();
        clip.insert("id".to_string(), json!(id));
        clip.insert("type".to_string(), json!("audio"));
        clip.insert("src".to_string(), json!(path));
        clip.insert("at".to_string(), num(m.start));
        if let Some(d) = m.duration {
            clip.insert("dur".to_string(), num(d));
        }
        if m.media_start > 0.0 {
            clip.insert("trim".to_string(), json!({"in": num(m.media_start)}));
        }
        clip.insert("volume".to_string(), num(m.volume));
        // Fades that together exceed a known length are scaled to meet
        // inside it, as HyperFrames plays them.
        let (mut fade_in, mut fade_out) = (m.fade_in, m.fade_out);
        if let Some(d) = m.duration {
            let total = fade_in + fade_out;
            if total > d && total > 0.0 {
                fade_in *= d / total;
                fade_out = d - fade_in;
            }
        }
        if fade_in > 0.0 {
            clip.insert("fade_in".to_string(), num(fade_in));
        }
        if fade_out > 0.0 {
            clip.insert("fade_out".to_string(), num(fade_out));
        }
        clips.push((
            Value::Object(clip),
            m.start,
            m.duration.map(|d| m.start + d),
        ));
    }
    *ids = used;
    clips
}

/// Audio tracks for `clips`: clips on one track may not overlap, so each
/// clip goes on the first track whose last clip ends (at a known time) no
/// later than it starts, else on a new track. Tracks are `audio`, then
/// `audio_2`, `audio_3`, ... (skipping ids nodes already use).
fn pack_tracks(clips: Vec<(Value, f64, Option<f64>)>, used: &mut Vec<String>) -> Vec<Value> {
    let mut tracks: Vec<(Vec<Value>, Option<f64>)> = Vec::new();
    for (clip, start, end) in clips {
        match tracks
            .iter_mut()
            .find(|(_, last)| last.is_some_and(|e| e <= start))
        {
            Some(track) => {
                track.0.push(clip);
                track.1 = end;
            }
            None => tracks.push((vec![clip], end)),
        }
    }
    tracks
        .into_iter()
        .enumerate()
        .map(|(i, (clips, _))| {
            let mut id = if i == 0 {
                "audio".to_string()
            } else {
                format!("audio_{}", i + 1)
            };
            while i > 0 && used.contains(&id) {
                id.push('_');
            }
            used.push(id.clone());
            json!({"id": id, "clips": clips})
        })
        .collect()
}

/// A ready-to-paste `--map-url` for a file the page loads from the network.
struct MapUrl {
    url: String,
    what: String,
    file: String,
    arg: String,
}

/// One `--map-url` per network URL, naming a file under `vendor/` next to
/// the document (the path as seen from the current directory).
fn map_url_lines(refs: &[&NetworkRef], out_dir: &Path) -> Vec<MapUrl> {
    let mut names: HashSet<String> = HashSet::new();
    refs.iter()
        .enumerate()
        .map(|(i, r)| {
            let url = &r.url;
            let path = url.split(['?', '#']).next().unwrap_or("");
            let last = path.rsplit('/').next().unwrap_or("");
            let clean: String = last
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .take(80)
                .collect();
            let mut name = if clean.is_empty() || clean.starts_with('.') {
                format!("file-{}", i + 1)
            } else {
                clean
            };
            let base = name.clone();
            let mut n = i + 1;
            while names.contains(&name) {
                name = format!("{n}-{base}");
                n += refs.len();
            }
            names.insert(name.clone());
            let file = if out_dir == Path::new(".") {
                format!("vendor/{name}")
            } else {
                format!("{}/vendor/{name}", out_dir.display())
            };
            let arg = format!("--map-url {}", shell_quote(&format!("{url}={file}")));
            MapUrl {
                url: url.clone(),
                what: r.what.clone(),
                file,
                arg,
            }
        })
        .collect()
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn document(
    fps: f64,
    duration: f64,
    comp: &Composition,
    src: &str,
    audio_tracks: Vec<Value>,
) -> Value {
    let mut tracks = vec![json!({
        "id": "html",
        "clips": [{
            "id": HTML_NODE,
            "type": "html",
            "src": src,
            "dur": num(duration),
            "seek": "auto"
        }]
    })];
    tracks.extend(audio_tracks);
    json!({
        "format": "fastframes",
        "version": 1,
        "canvas": {"width": comp.width, "height": comp.height, "fps": num(fps)},
        "tracks": tracks
    })
}

fn nested_diag(nested: &str) -> Diagnostic {
    let what = match nested.strip_prefix('#') {
        Some(id) => format!("an inline nested composition \"{}\"", printable(id)),
        None => format!("a nested composition from \"{}\"", printable(nested)),
    };
    Diagnostic {
        code: "html_nested_composition_unsupported".to_string(),
        severity: Severity::Warning,
        category: Category::Structure,
        path: "/tracks/0/clips/0".to_string(),
        target: Some(Target {
            kind: "node".to_string(),
            id: HTML_NODE.to_string(),
        }),
        message: format!(
            "the page has {what}; html layers do not mount nested compositions or offset their timelines to the host's data-start, so it will not play as in HyperFrames"
        ),
        next: vec![
            "Inline the nested composition's elements and animations into the root composition, or render it on its own and place it with another html node.".to_string(),
        ],
        fix: None,
        at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_paths() {
        assert_eq!(media_path("./a/b.wav", "").unwrap(), "a/b.wav");
        assert_eq!(media_path("a%20b.wav?x=1#t=2", "c").unwrap(), "c/a b.wav");
        assert_eq!(media_path("../x.wav", "c").unwrap(), "x.wav");
        assert!(media_path("../x.wav", "").is_err());
        assert!(media_path("/abs.wav", "").is_err());
        assert!(media_path("https://h/x.wav", "").is_err());
        assert!(media_path("data:audio/wav;base64,AA", "").is_err());
        assert!(media_path("a%zz.wav", "").is_err());
        assert!(media_path("%", "").is_err());
        assert!(media_path(".", "").is_err());
    }

    #[test]
    fn html_encodings() {
        assert_eq!(decode_html(b"\xEF\xBB\xBF<p>").unwrap(), "<p>");
        assert_eq!(decode_html(b"\xFF\xFE<\0p\0>\0").unwrap(), "<p>");
        assert_eq!(decode_html(b"\xFE\xFF\0<\0p\0>").unwrap(), "<p>");
        assert!(decode_html(b"\xFF\xFE<").unwrap_err().contains("UTF-16"));
        let e = decode_html(b"<p>\xE9t\xE9</p>").unwrap_err();
        assert!(e.contains("not UTF-8") && e.contains("offset 3"), "{e}");
    }

    #[test]
    fn backslashes_are_slashes() {
        assert_eq!(media_path("assets\\a.wav", "c").unwrap(), "c/assets/a.wav");
        assert!(media_path("..\\..\\x.wav", "c").is_err());
    }

    #[test]
    fn numbers_and_ids() {
        assert_eq!(num(5.0), json!(5));
        assert_eq!(num(0.5), json!(0.5));
        assert!(valid_id("music_1-a"));
        assert!(!valid_id("1x"));
        assert!(!valid_id(""));
        assert!(!valid_id("a.b"));
    }

    #[test]
    fn map_url_names() {
        let refs: Vec<NetworkRef> = [
            "https://cdn.example.com/npm/gsap@3/dist/gsap.min.js",
            "https://other.example.com/x/gsap.min.js?v=1",
            "https://h.example.com/",
        ]
        .iter()
        .map(|u| NetworkRef {
            url: u.to_string(),
            what: "<script src>".to_string(),
        })
        .collect();
        let m = map_url_lines(&refs.iter().collect::<Vec<_>>(), Path::new("proj"));
        assert_eq!(m[0].file, "proj/vendor/gsap.min.js");
        assert_eq!(m[1].file, "proj/vendor/2-gsap.min.js");
        assert_eq!(m[2].file, "proj/vendor/file-3");
        assert_eq!(
            m[0].arg,
            "--map-url 'https://cdn.example.com/npm/gsap@3/dist/gsap.min.js=proj/vendor/gsap.min.js'"
        );
        assert_eq!(shell_quote("a'b"), r"'a'\''b'");
    }
}
