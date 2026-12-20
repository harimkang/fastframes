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
use fastframes_web::scan::{network_url, read_composition, scan_elements, Composition};
use serde_json::{json, Map, Value};

use crate::args::ImportHtmlArgs;
use crate::html::HtmlOptions;
use crate::load::{self, is_confined, FsLoader, HtmlCheck};
use crate::output::{error_diag, format_report, ExitCode, Failure, Outcome};

/// The id of the generated html node.
const HTML_NODE: &str = "composition";

pub fn run(args: &ImportHtmlArgs) -> Result<Outcome, Failure> {
    if !(args.fps.is_finite() && args.fps > 0.0) {
        return Err(Failure::Usage(format!(
            "--fps must be a positive number, got {}",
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
    let bytes = std::fs::read(&entry)
        .map_err(|e| Failure::Environment(format!("cannot read {}: {e}", entry.display())))?;
    let html = String::from_utf8_lossy(&bytes);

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
    let mut notes = comp.notes.clone();
    let audio = audio_clips(&comp, &comp_rel, &out_dir_real, &mut notes);
    if html.contains("requestAnimationFrame") {
        notes.push(
            "the page calls requestAnimationFrame: animation driven only by it (or by timers) does not follow the frame time; `check` with Chrome reports such pages as html_no_seek_target".to_string(),
        );
    }
    let map_url = map_url_lines(&comp.network_scripts, &out_dir);
    if !map_url.is_empty() {
        notes.push(format!(
            "the page loads {} script(s) from the network, which html layers refuse by default: save each file in the project and pass the --map-url lines below to check, frame, sheet, hash and render (or allow the network with --allow-network)",
            map_url.len()
        ));
    }

    let doc = document(args.fps, duration, &comp, &src, audio);
    load::write_json_file(&out, &doc)?;

    let mut report = Report::default();
    for nested in &comp.nested {
        report.diagnostics.push(nested_diag(nested));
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
                    .map(|m| json!({"url": m.url, "file": m.file, "arg": m.arg}))
                    .collect(),
            ),
        );
    }
    let mut human = format!("wrote {}\n", out.display());
    for n in &notes {
        human.push_str(&format!("note: {n}\n"));
    }
    for m in &map_url {
        human.push_str(&format!("  {}\n", m.arg));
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

/// The composition of `html`, or the document error that stops the import.
fn composition(html: &str, entry: &Path) -> Result<Composition, Failure> {
    if !scan_elements(html)
        .iter()
        .any(|e| e.attrs.contains_key("data-composition-id"))
    {
        return Err(Failure::document_error(
            "import_no_composition",
            "",
            format!(
                "{} has no composition root: no element has a data-composition-id attribute",
                entry.display()
            ),
            &["Import the HTML file of a composition whose root element has data-composition-id, data-width, data-height and data-duration."],
        ));
    }
    read_composition(html).map_err(|message| {
        Failure::document_error(
            "invalid_value",
            "",
            format!("{}: {message}", entry.display()),
            &["Give the root element whole-number data-width and data-height and a positive data-duration in seconds."],
        )
    })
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
    notes: &mut Vec<String>,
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
    notes: &mut Vec<String>,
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
            Some(id) if !id.is_empty() => format!("<{} id=\"{id}\">", m.tag),
            _ => format!("<{} src=\"{}\">", m.tag, m.src),
        };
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
                    "{what}: src \"{}\" {why}; its sound was not imported",
                    m.src
                ));
                continue;
            }
        };
        if m.tag == "video" {
            match (have_probe, loader.as_ref()) {
                (true, Some(loader)) => match loader.probe_outcome(&path) {
                    Ok(info) if !info.has_audio => continue,
                    Ok(_) => {}
                    Err(e) => notes.push(format!(
                        "{what}: could not probe \"{path}\" ({}); its sound was imported anyway",
                        e.message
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

/// A ready-to-paste `--map-url` for a script the page loads from the network.
struct MapUrl {
    url: String,
    file: String,
    arg: String,
}

/// One `--map-url` per network script, naming a file under `vendor/` next
/// to the document (the path as seen from the current directory).
fn map_url_lines(urls: &[String], out_dir: &Path) -> Vec<MapUrl> {
    let mut names: Vec<String> = Vec::new();
    urls.iter()
        .enumerate()
        .map(|(i, url)| {
            let path = url.split(['?', '#']).next().unwrap_or("");
            let last = path.rsplit('/').next().unwrap_or("");
            let clean: String = last
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            let mut name = if clean.is_empty() || clean.starts_with('.') {
                format!("script-{}.js", i + 1)
            } else {
                clean
            };
            if names.contains(&name) {
                name = format!("{}-{name}", i + 1);
            }
            names.push(name.clone());
            let file = if out_dir == Path::new(".") {
                format!("vendor/{name}")
            } else {
                format!("{}/vendor/{name}", out_dir.display())
            };
            let arg = format!("--map-url {}", shell_quote(&format!("{url}={file}")));
            MapUrl {
                url: url.clone(),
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
        Some(id) => format!("an inline nested composition \"{id}\""),
        None => format!("a nested composition from \"{nested}\""),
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
        let urls = vec![
            "https://cdn.example.com/npm/gsap@3/dist/gsap.min.js".to_string(),
            "https://other.example.com/x/gsap.min.js?v=1".to_string(),
            "https://h.example.com/".to_string(),
        ];
        let m = map_url_lines(&urls, Path::new("proj"));
        assert_eq!(m[0].file, "proj/vendor/gsap.min.js");
        assert_eq!(m[1].file, "proj/vendor/2-gsap.min.js");
        assert_eq!(m[2].file, "proj/vendor/script-3.js");
        assert_eq!(
            m[0].arg,
            "--map-url 'https://cdn.example.com/npm/gsap@3/dist/gsap.min.js=proj/vendor/gsap.min.js'"
        );
        assert_eq!(shell_quote("a'b"), r"'a'\''b'");
    }
}
