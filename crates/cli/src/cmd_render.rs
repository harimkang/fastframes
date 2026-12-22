//! `fastframes render`: the whole document (or a frame range) to an MP4.
//!
//! Order of work: locate FFmpeg, load, run the full check (errors stop here
//! and nothing is written; warnings are printed), probe every media source
//! once, refuse an existing output unless `--force`, then encode into a
//! temporary sibling file that is renamed onto the output only once FFmpeg
//! has finished successfully. Any failure, and Ctrl-C, removes the temporary
//! file and leaves the output path untouched.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use fastframes_doc::{media_runs_out, Report, SKind, SNode, Scene, Severity, Target};
use fastframes_media::{AudioClip, EncodeConfig, Encoder, MediaError, Tools};
use fastframes_render::frame_time;
use serde_json::json;

use crate::args::RenderArgs;
use crate::cmd_frame::ensure_frames;
use crate::cmd_hash::parse_range;
use crate::html::HtmlOptions;
use crate::load::{self, FsLoader};
use crate::output::{error_diag, format_report, panicked, round3, write_stderr, Failure, Outcome};
use crate::pipeline::Pipeline;

/// Progress lines are at least this far apart.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);

pub fn run(args: &RenderArgs) -> Result<Outcome, Failure> {
    let tools = Tools::locate(args.ffmpeg_path.as_deref(), args.ffprobe_path.as_deref())
        .map_err(|e| Failure::Environment(e.to_string()))?;
    let mut loaded = load::open(
        &args.doc,
        args.bind.inputs.as_deref(),
        args.bind.overrides.as_deref(),
        args.bind.tokens.as_deref(),
    )?;
    loaded.loader.set_tools(tools.clone());

    let (report, renderer) = load::check_all(&loaded, None, load::HtmlCheck::Off)?;
    let Some(renderer) = renderer else {
        return Err(Failure::Document(report));
    };
    let mut warnings = Report {
        diagnostics: report
            .diagnostics
            .into_iter()
            .filter(|d| d.severity == Severity::Warning)
            .collect(),
        skipped: Vec::new(),
    };
    if !warnings.diagnostics.is_empty() {
        write_stderr(&format_report(&warnings, false));
    }

    let scene = renderer.scene();
    let total = ensure_frames(&renderer)?;
    let (from, to) = match &args.range {
        Some(spec) => parse_range("--range", spec, total)?,
        None => (0, total),
    };
    let canvas = &scene.canvas;
    if let Some(d) = crate::load::canvas_not_encodable(scene) {
        return Err(Failure::Document(Report {
            diagnostics: vec![d],
            skipped: Vec::new(),
        }));
    }
    let audio = plan_media(scene, &loaded.loader, from, to)?;

    check_output_path(&args.output)?;
    if std::fs::symlink_metadata(&args.output).is_ok() && !args.force {
        return Err(Failure::Environment(format!(
            "{} already exists; pass --force to replace it",
            args.output.display()
        )));
    }

    let workers = match args.workers {
        Some(n) => n as usize,
        None => default_workers(std::thread::available_parallelism().map_or(1, |n| n.get())),
    };
    let frames: Vec<u64> = (from..to).collect();
    let pages = args
        .html_pages
        .map_or(default_render_pages(workers), |n| n as usize);
    let mut html = HtmlOptions::from_args(&args.html, pages, !args.no_cache)?;
    html.browsers = args.html_browsers.unwrap_or(1) as usize;
    let mut pipeline = Pipeline::new(&renderer, &loaded.loader, workers, !args.no_cache, html)?;

    let partial = partial_path(&args.output);
    if std::fs::symlink_metadata(&partial).is_ok() {
        return Err(Failure::Environment(format!(
            "{} already exists; remove it (it would be overwritten by this render's temporary file)",
            partial.display()
        )));
    }
    let mut cfg = EncodeConfig::new(
        canvas.width,
        canvas.height,
        canvas.fps,
        partial.clone(),
        frames.len() as u64,
    );
    cfg.crf = args.crf;
    cfg.preset = args.preset.clone();
    cfg.audio = audio;
    let audio_clips = cfg.audio.len();

    // Until here a signal simply ends the process (exit 130); from now on
    // the encoder is stopped, Chrome closed and the partial file removed
    // first.
    crate::interrupt::graceful(true);
    let started = Instant::now();
    let mut encoder = Encoder::start(&tools, &cfg).map_err(|e| encode_failure(&e))?;

    let n = frames.len();
    let mut last_progress = Instant::now();
    let json_mode = args.json;
    let result = pipeline.run(
        &frames,
        Some(crate::interrupt::flag()),
        |_, image| {
            encoder
                .write_frame(&image.rgba)
                .map_err(|e| encode_failure(&e))
        },
        |done| {
            if !json_mode && done < n && last_progress.elapsed() >= PROGRESS_EVERY {
                last_progress = Instant::now();
                let secs = started.elapsed().as_secs_f64();
                write_stderr(&format!(
                    "frame {done}/{n} ({}%) {:.1} fps\n",
                    done * 100 / n,
                    done as f64 / secs.max(1e-9)
                ));
            }
        },
    );
    // Ctrl-C (or a crashed helper thread) after the last batch still
    // discards the file.
    let result = result.and_then(|()| {
        if crate::interrupt::flag().load(Ordering::SeqCst) {
            Err(Failure::Interrupted)
        } else if panicked() {
            Err(Failure::Internal("a background thread panicked".into()))
        } else {
            Ok(())
        }
    });
    // Page warnings are reported whether or not the render succeeded.
    let page_warnings = Report {
        diagnostics: pipeline.take_html_warnings(),
        skipped: Vec::new(),
    };
    if !json_mode && !page_warnings.diagnostics.is_empty() {
        write_stderr(&format_report(&page_warnings, false));
    }
    warnings.diagnostics.extend(page_warnings.diagnostics);
    if let Err(e) = result {
        encoder.abort();
        return Err(interrupted_or(e));
    }
    let finishing = Instant::now();
    if let Err(e) = encoder.finish() {
        return Err(interrupted_or(encode_failure(&e)));
    }
    let mut stats = pipeline.stats;
    stats.consume += finishing.elapsed();
    let elapsed = started.elapsed().as_secs_f64();
    move_into_place(&partial, &args.output, args.force)?;

    let fps = canvas.fps.num as f64 / canvas.fps.den as f64;
    let seconds = n as f64 * canvas.fps.den as f64 / canvas.fps.num as f64;
    let render_fps = n as f64 / elapsed.max(1e-9);
    let output = args.output.display().to_string();
    let mut summary = json!({
        "ok": true,
        "output": output,
        "frames": n,
        "width": canvas.width,
        "height": canvas.height,
        "fps": round3(fps),
        "seconds": round3(seconds),
        "render_fps": round3(render_fps),
        "workers": workers,
        "audio_clips": audio_clips,
    });
    if let Some(path) = &args.stats_json {
        let mut full = summary.clone();
        if let Some(obj) = full.as_object_mut() {
            obj.insert("elapsed_seconds".into(), json!(round3(elapsed)));
            obj.insert(
                "render_seconds".into(),
                json!(round3(stats.render.as_secs_f64())),
            );
            obj.insert(
                "decode_seconds".into(),
                json!(round3(stats.decode.as_secs_f64())),
            );
            obj.insert(
                "encode_wait_seconds".into(),
                json!(round3(stats.consume.as_secs_f64())),
            );
            obj.insert("peak_batch_frames".into(), json!(stats.peak_rendered));
            obj.insert("peak_decoded_frames".into(), json!(stats.peak_decoded));
            obj.insert("decoder_opens".into(), json!(stats.decoder_opens));
            obj.insert("html_browsers".into(), json!(pipeline.html_launches()));
            obj.insert("html_page_loads".into(), json!(pipeline.html_page_loads()));
            let video = pipeline.html_video_stats();
            obj.insert("html_video_decoder_opens".into(), json!(video.opens));
            obj.insert("html_video_peak_bytes".into(), json!(video.peak_bytes));
        }
        // The video is done; a stats file that cannot be written is only
        // worth a warning.
        if let Err(e) = load::write_json_file(path, &full) {
            let why = match e {
                Failure::Environment(m) | Failure::Usage(m) | Failure::Internal(m) => m,
                other => format!("{other:?}"),
            };
            write_stderr(&format!("warning: --stats-json not written: {why}\n"));
        }
    }
    if let Some(obj) = summary.as_object_mut() {
        let list = warnings.to_json()["diagnostics"].clone();
        obj.insert("warnings".into(), list);
    }

    let plural = |k: usize, one: &str| format!("{k} {one}{}", if k == 1 { "" } else { "s" });
    let human = format!(
        "rendered {} ({seconds:.3} s, {}x{} at {} fps) to {output} in {elapsed:.2} s ({render_fps:.1} fps, {}, {})\n",
        plural(n, "frame"),
        canvas.width,
        canvas.height,
        round3(fps),
        plural(workers, "worker"),
        plural(audio_clips, "audio clip"),
    );
    Ok(Outcome::ok(summary, human))
}

/// Render workers when `--workers` is not given, for `cpus` CPUs: half of
/// them, at least one and at most eight. The encoder (and any video decoder)
/// runs next to the renderer and keeps the other half busy; on a 10-CPU
/// machine more render workers only added memory (two batches of frames
/// each) without making renders faster.
pub fn default_workers(cpus: usize) -> usize {
    (cpus / 2).clamp(1, 8)
}

/// Chrome tabs for html layers when `--html-pages` is not given: two per
/// render worker, at most 8 (with the default workers, about one per CPU).
/// Tabs capture frames ahead of the workers, so more tabs than workers keep
/// the workers fed; on a 10-CPU machine 8 tabs rendered the html benchmark
/// scenes up to a fifth faster than 4 and no scene slower, while 10 were
/// slower than 8.
pub fn default_render_pages(workers: usize) -> usize {
    (workers * 2).clamp(1, 8)
}

/// Ctrl-C makes FFmpeg (in the same process group) fail too; report the
/// interruption rather than the error it caused.
fn interrupted_or(e: Failure) -> Failure {
    if crate::interrupt::flag().load(Ordering::SeqCst) {
        Failure::Interrupted
    } else {
        e
    }
}

fn encode_failure(e: &MediaError) -> Failure {
    Failure::Environment(format!("encoding failed: {e}"))
}

/// Refuses an output that cannot be written before any frame is rendered:
/// one whose directory does not exist, and one that is a directory.
fn check_output_path(out: &Path) -> Result<(), Failure> {
    if out.is_dir() {
        return Err(Failure::Environment(format!(
            "{} is a directory; give a file name with -o",
            out.display()
        )));
    }
    let parent = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if !parent.is_dir() {
        return Err(Failure::Environment(format!(
            "cannot write {}: the directory {} does not exist",
            out.display(),
            parent.display()
        )));
    }
    Ok(())
}

/// `out.mp4` -> `out.partial-<pid>.mp4` (the extension is kept for
/// readability; the container is always MP4; the process id keeps two
/// renders to the same output apart).
fn partial_path(out: &Path) -> PathBuf {
    let stem = out
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match out.extension() {
        Some(ext) => format!(
            "{stem}.partial-{}.{}",
            std::process::id(),
            ext.to_string_lossy()
        ),
        None => format!("{stem}.partial-{}", std::process::id()),
    };
    out.with_file_name(name)
}

/// Renames the finished file onto the output path; on failure the finished
/// file is removed and the output path is left as it was.
fn move_into_place(partial: &Path, output: &Path, force: bool) -> Result<(), Failure> {
    let fail = |e: std::io::Error| {
        let _ = std::fs::remove_file(partial);
        Failure::Environment(format!("cannot write {}: {e}", output.display()))
    };
    let Err(first) = std::fs::rename(partial, output) else {
        return Ok(());
    };
    if !(force && output.is_file()) {
        return Err(fail(first));
    }
    // Platforms where rename does not replace an existing file: move the
    // old output aside, put the new one in place, then delete the old one
    // (or put it back if that failed).
    let name = output
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let backup = output.with_file_name(format!(".{name}.backup-{}", std::process::id()));
    std::fs::rename(output, &backup).map_err(fail)?;
    match std::fs::rename(partial, output) {
        Ok(()) => {
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::rename(&backup, output);
            Err(fail(e))
        }
    }
}

// --- media pre-flight ------------------------------------------------------------

/// Probes every video and audio source once (through the loader's cache),
/// checks that every video clip has the source frames it shows, and builds
/// the audio clips of the frame range `from..to`.
///
/// Audio comes from every `audio` node and from every `video` node that is
/// not muted, has a volume above zero and whose file has an audio stream.
/// Clip times are moved so the range starts at zero: clips entirely outside
/// the range are dropped, and a clip that starts before the range is shaped
/// whole and has the part before the range cut off (`skip`), so its fades
/// sound as in the full render.
fn plan_media(
    scene: &Scene,
    loader: &FsLoader,
    from: u64,
    to: u64,
) -> Result<Vec<AudioClip>, Failure> {
    let range_start = frame_time(scene.canvas.fps, from).seconds();
    let range_end = frame_time(scene.canvas.fps, to).seconds();
    let canvas_frame = frame_time(scene.canvas.fps, 1).seconds();
    let mut clips = Vec::new();
    let mut stack: Vec<&SNode> = scene.tracks.iter().flat_map(|t| &t.nodes).collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        let (src, sound) = match &node.kind {
            // Sound plays once: copies of a repeat are only drawn again.
            SKind::Group { children, .. }
            | SKind::Repeat(fastframes_doc::SRepeat { children, .. })
            | SKind::Stack(fastframes_doc::SStack { children, .. }) => {
                stack.extend(children.iter().rev());
                continue;
            }
            SKind::Video(v) => {
                let info = loader.probe(&v.src)?;
                let video = info.video.ok_or_else(|| {
                    Failure::Environment(format!("\"{}\" has no video stream", v.src))
                })?;
                // The same rule as `check` (`media_runs_out`), against the
                // video stream's own length.
                let last = node.end.seconds() - node.start.seconds() - canvas_frame;
                if media_runs_out(v.trim_in.seconds(), last, v.speed, video.duration) {
                    let needed = v.trim_in.seconds() + last.max(0.0) * v.speed;
                    return Err(video_too_short(node, &v.src, needed, video.duration));
                }
                let sound = (!v.muted && v.volume > 0.0 && info.has_audio)
                    .then_some((v.trim_in, v.speed, v.volume, 0.0, 0.0));
                (&v.src, sound)
            }
            SKind::Audio(a) => {
                let info = loader.probe(&a.src)?;
                if !info.has_audio {
                    return Err(Failure::Environment(format!(
                        "\"{}\" (node \"{}\") has no audio stream",
                        a.src, node.id
                    )));
                }
                let sound = Some((
                    a.trim_in,
                    a.speed,
                    a.volume,
                    a.fade_in.seconds(),
                    a.fade_out.seconds(),
                ));
                (&a.src, sound)
            }
            _ => continue,
        };
        let Some((trim_in, speed, volume, fade_in, fade_out)) = sound else {
            continue;
        };
        let (start, end) = (node.start.seconds(), node.end.seconds());
        if end <= range_start || start >= range_end {
            continue;
        }
        // A clip the range starts inside is shaped whole (its fades keep
        // their place) and its first `cut` seconds are then dropped, so the
        // range sounds exactly like that span of the full render.
        let cut = (range_start - start).max(0.0);
        clips.push(AudioClip {
            path: loader.resolve(src).map_err(Failure::Environment)?,
            start: (start - range_start).max(0.0),
            duration: end - start,
            trim_in: trim_in.seconds(),
            speed,
            volume,
            fade_in,
            fade_out,
            skip: cut,
        });
    }
    Ok(clips)
}

fn video_too_short(node: &SNode, src: &str, needed: f64, available: f64) -> Failure {
    Failure::Document(Report {
        diagnostics: vec![error_diag(
            "video_too_short",
            &node.pointer,
            format!(
                "\"{}\" shows \"{src}\" at {needed:.3} s, but its video stream is only {available:.3} s long",
                node.id
            ),
            &["Shorten the clip, lower `speed`, or trim less from the start."],
            Some(Target {
                kind: "node".to_string(),
                id: node.id.clone(),
            }),
        )],
        skipped: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::{default_render_pages, default_workers};

    #[test]
    fn render_pages_default_to_two_per_worker_up_to_eight() {
        assert_eq!(default_render_pages(1), 2);
        assert_eq!(default_render_pages(2), 4);
        assert_eq!(default_render_pages(4), 8);
        assert_eq!(default_render_pages(5), 8);
        assert_eq!(default_render_pages(8), 8);
    }

    #[test]
    fn default_workers_are_half_the_cpus_from_one_to_eight() {
        assert_eq!(default_workers(1), 1);
        assert_eq!(default_workers(2), 1);
        assert_eq!(default_workers(10), 5);
        assert_eq!(default_workers(16), 8);
        assert_eq!(default_workers(64), 8);
    }
}
