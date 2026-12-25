# Command-line reference

`fastframes` checks, inspects and edits scene documents and renders them,
frame by frame or to an MP4 file, without a browser (except for the pages of
`html` nodes), imports HTML compositions (`import-html`) and installs the
browser those pages are drawn with (`browser install`).

```
fastframes <command> [arguments] [--json]
```

## Conventions

**Documents and jobs.** Every command that takes `<doc>` accepts a document
(`*.ff.json`) or a job file (`*.job.json`). A job is recognized by its
`format` field (`"fastframes-job"`), not by its file name. The job's
`document.src` is relative to the job file; if `document.sha256` is present it
must equal the lowercase hex SHA-256 of the document file's bytes, otherwise
the command fails with `document_hash_mismatch`. The job's `document.src` is
not confined: a job may live apart from the document it refers to. Only asset
paths inside the document are confined to the document's directory.

When `edit` or `check --fix` rewrites the document through a job that pins it,
the job's `document.sha256` is rewritten to the new hash (the job file is
written pretty-printed with its key order kept) so the job stays valid; the
output reports `job_sha256_updated: true` and a human line. A job without a
pin is never touched. Files are written atomically (temporary file, then
rename); a symbolic link is followed and the file's permissions are kept.

**Project root.** The directory of the document is the project root. Every
path in a document (fonts, images, video, audio, cue files, components) is
relative to it and confined to it: absolute paths and paths that leave the
root, with `..` or through a symbolic link, are the document error
`path_outside_project`. A file that does not exist is `asset_not_found`.
Because some media formats name further files themselves, FFmpeg may only
open video and audio sources as single-file containers or raw streams
(MP4/MOV/M4A, MKV/WebM, AVI, MPEG-TS, MPEG-PS, FLV, Ogg, ASF, MXF, GIF, IVF,
raw H.264/HEVC, WAV, W64, AIFF, CAF, MP3, AAC, FLAC, AC-3 and E-AC-3).
Playlists (HLS `.m3u8`, DASH), concat scripts, image sequences and similar
formats are refused before anything they name is read:
`unsupported_media_format`.

**Binding flags.** These flags are accepted by every command that opens a
document and are merged over the job's own values:

| Flag | Meaning |
| --- | --- |
| `--inputs <file>` | JSON object of input values, merged key by key |
| `--overrides <file>` | JSON array of `{"id", "set"}` overrides, appended after the job's |
| `--tokens <file>` | JSON object of tokens, merged key by key |

**HTML flags.** `check`, `frame`, `sheet`, `hash` and `render` take these
flags for documents with [`html` nodes](format.md#html-layers); documents
without them ignore the flags and never look for Chrome.

| Flag | Meaning |
| --- | --- |
| `--chrome-path <file>` | The Chrome, Chromium or chrome-headless-shell program to capture pages with. |
| `--allow-network` | Let pages load from the network. Without it, every request that leaves the document's directory is refused (`html_network_blocked`). |
| `--map-url <URL>=<FILE>` | Answer requests for exactly `URL` (`http://` or `https://`) with the local `FILE`, which must exist (exit 3 otherwise). Repeatable. The split is at the last `=`, so URLs with a query work, but a file path that contains `=` cannot be given (rename or link the file). |

Without `--chrome-path`, the program is searched for in this order: the
environment variable `FASTFRAMES_CHROME`; then a chrome-headless-shell,
`chrome-headless-shell` on `PATH`, then the one [`fastframes browser
install`](#browser) put in `~/.cache/fastframes/chrome-headless-shell` and
then the Puppeteer cache (`~/.cache/puppeteer/chrome-headless-shell`), each
newest version first; then a
full Chrome: on macOS `Google Chrome.app` and `Chromium.app` in
`/Applications` and `~/Applications`, `PATH` (`google-chrome-stable`,
`google-chrome`, `chromium`, `chromium-browser`), and the Puppeteer cache's
`chrome`. The headless shell comes first because it starts faster (about
1.5 s less per browser start on a laptop) and is made for this kind of
use; a full Chrome draws html layers the same way, but a different Chrome
build may draw text slightly differently, so the html frame cache keeps the
frames of each browser apart. A path given with
`--chrome-path` or `FASTFRAMES_CHROME` that does not exist is used as is
(no search), so it fails. When none is found, the rendering commands exit
with code 3 and list every place they looked, with the install command
`fastframes browser install`.
Chrome is only started when a frame is not in the html frame cache.

**Output.** Without `--json` the output is for people. Diagnostics read

```
error[unknown_field] /tracks/0/clips/0/colour: unknown field "colour"; allowed fields: ...
  next: Remove "colour".
warning[off_canvas] /tracks/1/clips/1: Text "second" extends outside the canvas ...
  next: Move the node inside the canvas or give it a narrower box.
skipped[lint]: document has errors
1 error, 1 warning, 1 skipped
```

With `--json` exactly one JSON document is printed on stdout and nothing else
(notes go to stderr). Every command's JSON has a top-level `ok` boolean.
When a command fails before it has a result, the JSON is

```json
{"ok": false, "error": {"kind": "environment", "message": "cannot read document a.ff.json: no such file"}}
```

with `kind` one of `usage`, `environment`, `internal` or `interrupted`; a failing document
prints its report (see `check`). This holds for a command line that cannot be
parsed too (an unknown flag, a missing argument): with `--json` anywhere on it
the error is printed as `{"ok": false, "error": {"kind": "usage", ...}}` with
exit 2; without it the usage text goes to stderr. `--help` and `--version`
print their text as usual.

**Exit codes.**

| Code | Meaning |
| --- | --- |
| 0 | Success. |
| 1 | Internal error, including a panic (one line `internal error: ...` on stderr). |
| 2 | Document error (any error diagnostic) or a usage error (unknown flag, missing argument, frame out of range). An asset the document names that is missing or cannot be decoded (an image, video or audio file) is a document error: `asset_not_found`, `invalid_media`, `no_video_stream` or `unsupported_media_format`. So is a page of an html layer that does not load or seek in time, fails, leaves itself, reads outside the project or changes during the run (`html_load_timeout`, `html_frame_timeout`, `html_seek_failed`, `html_page_navigated`, `html_path_outside_project`, `html_files_changed_during_render`). |
| 3 | Environment error: FFmpeg missing when the scene needs video frames (always for `render`), Chrome missing, failing to start, crashing or not answering when the scene has html nodes (not for `check`, which skips them), the document or job file not found, an output that cannot be written or already exists (`render` without `--force`), FFmpeg failing while decoding or encoding, an html frame cache directory that cannot be created (a cache that exists but cannot be written is a warning, see [format.md](format.md#frame-cache)). |
| 130 | Interrupted with Ctrl-C, SIGTERM or SIGHUP (any command, at any moment; `render` first stops the encoder, closes Chrome and removes the partial file). |

**Pixels.** Frames are rendered as premultiplied RGBA8; PNG files are written
with straight alpha. `hash` hashes the premultiplied buffer.

## check

```
fastframes check <doc> [--inputs f] [--overrides f] [--tokens f]
                 [--safe-zone shorts|reels|tiktok] [--fix] [--skip-html]
                 [html flags] [--json]
```

Runs, in order: load and bind, structure and semantics (`build_scene`), asset
existence and media probing, text layout (`Renderer::new`), the design lint (see
[checks.md](checks.md); `--safe-zone` adds the platform margin check on 9:16
canvases), and the html stage. When a stage reports errors, the later stages do not run and are
listed under `skipped` with the reason `document has errors`.

The html stage opens the page of every `html` node once in Chrome, waits
until it is ready, captures it at 60 % of the node's duration and reports
what went wrong (`html_load_timeout`, `html_frame_timeout`,
`html_seek_failed`, `html_page_navigated`, `html_path_outside_project`, `html_network_blocked`,
`html_file_missing`, `html_script_error`, `html_no_seek_target`, `html_unregistered_tweens`,
`html_video_sought`; see [format.md](format.md#html-layers)). Videos in the
page are shown as a render shows them (decoded by FFmpeg when it is
installed), so a video a render would leave to Chrome is named. Without a usable Chrome, or with
`--skip-html`, each html node is listed under `skipped` instead, as
`{"check": "html", "target": {"kind": "node", "id": ...}, "reason": ...}`,
and the exit code is not affected. When an earlier stage has errors and the
document has html nodes, the html stage is listed under `skipped` with the
reason `document has errors`.

`--fix` collects the `fix` edit commands of all diagnostics, applies them with
the edit engine, writes the document back (two-space indentation, key order
kept, trailing newline) and checks again; the printed report is the second
one. With a job file the referenced document is rewritten. If no diagnostic
offers a fix, nothing is changed and the output says so. If the fixes would
introduce an error they are not applied (exit 2).

```
$ fastframes check doc.ff.json --safe-zone shorts --json
{
  "ok": true,
  "errors": 0,
  "warnings": 1,
  "diagnostics": [
    {"code": "off_canvas", "severity": "warning", "category": "layout",
     "path": "/tracks/1/clips/1", "target": {"kind": "node", "id": "second"},
     "message": "...", "next": ["..."],
     "fix": [{"op": "set", "id": "second", "path": "box.x", "value": 680}], "at": 2.0}
  ],
  "skipped": [{"check": "low_contrast", "target": {"kind": "node", "id": "title"},
               "reason": "backdrop is a gradient"}],
  "fixed": {"applied": 1, "changed": ["/tracks/1/clips/1/box/x"], "resolved_codes": ["off_canvas"]}
}
```

Every `image` file is decoded, and every `video` and `audio` file is probed
with ffprobe: a file that cannot be read is `invalid_media`, and a `video`
node whose file has no video stream is `no_video_stream`. The same asset
checks run before `frame`, `sheet`, `hash` and `render` draw anything, so
these are document errors (exit 2) there too. When ffprobe is not found (it is looked up on `PATH`), the
media files cannot be probed, so neither these checks nor the length checks
(`video_too_short`, `trim_out_of_range`) run; each such node is then listed
under `skipped` with `"check": "media"` and a reason naming ffprobe, and
`check` still exits 0 if nothing else is wrong.

A canvas with an odd width or height is the warning `canvas_not_encodable`:
`frame`, `sheet` and `hash` work, but `render` refuses it with the same code
as an error.

`fixed` and `job_sha256_updated` are only present with `--fix`. A document with
an `external` node is an error (`unsupported_node`): external layers are not
supported by this version, so a clean `check` with nothing skipped means the
document renders. Color glyphs are checked at the largest size they are
drawn at, transforms included, and the color glyphs on screen together are
bounded per frame (`color_glyphs_too_heavy`); drawing still checks each
frame and stops with `missing_glyph` should a glyph be over the limits all
the same (see the color glyph limits in [format.md](format.md)). Exit 0 when
there are no errors
(warnings do not fail), 2 otherwise.

## frame

```
fastframes frame <doc> (--at <seconds> | --frame <n>) -o out.png [--no-cache] [--html-pages N]
    [--html-browsers N] [html flags] [--json]
```

Renders one frame to a PNG of the canvas size. `--at` selects the frame shown
at that time. Prints the frame, its time and the ids of the nodes that put
pixels on the canvas at that frame. A frame outside `0..frames` is a usage
error. The document must have no errors. An existing file at `-o` is
replaced (unlike `render`, which needs `--force`); the file is written only
once the frame is complete, so a run that fails (for example with
`html_files_changed_during_render`) leaves no file. `--no-cache` captures
html layers without the html frame cache, and `--html-pages` (1 to 16,
default 1) is the number of Chrome tabs and `--html-browsers` (default 1)
the number of Chrome processes, as for `render`.

```
$ fastframes frame doc.ff.json --at 1.5 -o f.png --json
{"ok": true, "frame": 45, "time": 1.5, "visible": ["back", "title", "pill"], "output": "f.png", "warnings": []}
```

## sheet

```
fastframes sheet <doc> -o out.png [--count N=8] [--at t1,t2,...] [--columns C=4] [--no-cache]
    [--html-pages N] [--html-browsers N] [html flags] [--json]
```

Renders a contact sheet. Without `--at`, the times are the settled sample of
each top-level clip (halfway between the end of the clip's own animations and
the end of the clip; a repeating animation ends with its last play, and one
that repeats forever runs to the end of the clip), deduplicated by frame, in time order, and evenly thinned
to `--count`. Cells are scaled to 360 px wide (box filter) and placed on a
`#111111` background with an 8 px gutter around and between them, so the sheet
is `columns * 360 + (columns + 1) * 8` pixels wide. No labels are drawn; the
printed list maps cells to times. A sheet larger than 32768 pixels on a side
or 100 million pixels in all (a very tall canvas, or many cells in few
columns) is a usage error. An existing file at `-o` is replaced. `--no-cache`
`--html-pages` (default 1) and `--html-browsers` work as for `render`.

```
$ fastframes sheet doc.ff.json -o s.png --json
{"ok": true, "output": "s.png", "width": 1480, "height": 656, "columns": 4,
 "cells": [{"cell": 0, "time": 1.8, "frame": 54, "visible": ["back", "title", "pill"]}, ...]}
```

## measure

```
fastframes measure <doc> (--node <id> | --text <s> --font <name> --size <n>)
                   [--width <w>] [--break word|char] [--line-height 1.2]
                   [--letter-spacing 0] [--no-ligatures] [--json]
```

Lays out text with the document's fonts and prints its size. `--node` uses a
`text` node's text, font, size, line height, letter spacing, break mode and
`box.w` (before any animation); for a child of a `stack` it uses the width
the laid-out stack gives the text when it first appears (the stack's inner
width for stretched text, none for text as wide as its text); `--text` measures a string with the font named
by `--font`, which must be declared in the document's `assets.fonts`.
`--width` wraps at that width and overrides the node's box width.
`--no-ligatures` (with `--text`) keeps every character a glyph of its own, as
`ligatures: false` does on a span; `--node` follows each span's own setting.

```
$ fastframes measure doc.ff.json --text "Hello world" --font bold --size 72 --width 300 --json
{"ok": true, "width": 191.074, "height": 172.8,
 "lines": [{"text": "Hello", "width": 172.617}, {"text": "world", "width": 191.074}]}
```

## inspect

```
fastframes inspect <doc> [--layout [--at <seconds>]] [--json]
```

Describes the resolved document.

```json
{
  "ok": true,
  "duration": 6.0, "frames": 180,
  "canvas": {"width": 1080, "height": 1920, "fps": 30},
  "inputs": {"headline": {"type": "text", "default": "Hi"}},
  "nodes": [{"id": "title", "type": "text", "track": "text", "start": 0.0, "end": 3.0}],
  "fonts": {"bold": "fonts/Pretendard-Bold.otf"},
  "media": [{"src": "clip.mp4", "type": "video", "nodes": ["vid"]}],
  "features": ["animation", "gradient", "rect", "text"]
}
```

`canvas.fps` is a number, or `{"num", "den"}` for fractional rates. Nodes of
groups, repeats, stacks and components are listed too, with a `parent`. `features` holds the
node types in use (a `repeat` node shows up as `repeat`, a `stack` as
`stack`) plus these names, each when the document uses it:

| Feature | When |
| --- | --- |
| `animation` | a node has an animation |
| `anim_repeat` | an animation has a `repeat` |
| `wiggle` | a node has a wiggle animation |
| `transition` | a clip has a transition |
| `clip` | a node has a `clip` |
| `effects` | a node has `effects` |
| `blend` | a node's `blend` is not `normal` |
| `backdrop` | a node has a `backdrop` |
| `mask` | a node has a `mask` |
| `motion` | a node has a `motion` path |
| `stroke_dash` | a stroke has a `dash` |
| `stroke_trim` | a stroke has a `trim` |
| `gradient` | a fill is a gradient |
| `shadow` | a node has a `shadow` |
| `stagger` | text has a `stagger` |
| `spans` | a `text` node has more than one span |
| `text_decoration` | text is underlined, struck through or highlighted |
| `bidi` | text or captions have `direction: "rtl"` or hold right-to-left characters |
| `svg` | an `image` shows an SVG file |
| `component` | a component instance is used |
| `color_glyphs` | some laid-out glyph is drawn from COLR or bitmap color data |

To decide `color_glyphs`, `inspect` reads the declared fonts and lays
out the text whenever the document has `text` or `captions` nodes; if the
fonts cannot be read or the text cannot be laid out, the feature is left out
and nothing is reported.

`--layout` (default `--at 0`) adds `layout_at`, `layout_frame` and `layout`:
one entry per node active at that frame, in paint order, with `id`, `type`,
`track`, `visible`, `opacity`, `bounds` (`[x0, y0, x1, y1]` in canvas pixels)
and, for text, a `text` object (`lines`, `size`, `rendered_size`, `content`,
`overflow`). Inside a repeat there is one entry per copy, with `#<copy>`
appended to the id (`dot#0`, `dot#1`, ...). Children of a `stack` are
reported at the boxes the stack computed for them at that frame.

## edit

```
fastframes edit <doc> (--cmd <json> | --cmds <file>) [--plan] [--json]
```

Applies edit commands (one object or an array; see `fastframes schema edit`).
The edited document is written back pretty-printed (two spaces, key order
kept) unless `--plan` is given, which never writes. Numbers are written in
their shortest form, so `1e0` becomes `1.0` and `2.50` becomes `2.5`. Prints what changed and
how the diagnostics moved.

```
$ fastframes edit doc.ff.json --cmd '{"op":"set","id":"title","path":"size","value":80}' --plan --json
{"ok": true, "plan": true, "job_sha256_updated": false, "changed": ["/tracks/1/clips/0/size"],
 "new_codes": [], "resolved_codes": [], "revealed_codes": [], "semantic_checked": true,
 "report": {"ok": true, "errors": 0, ...}}
```

If the engine rejects the edit (a malformed or inapplicable command, or an
edit that adds an error), the report is printed, nothing is written and the
exit code is 2.

The before and after reports are compared stage by stage. Structural errors
(unknown fields, wrong types, missing fields) normally stop validation before
the timing, anchor and value checks. For the comparison, unknown fields are
set aside so those checks still run, which lets a typo fix through and still
rejects an edit that breaks an anchor behind the typo. When another kind of
structural error remains after the edit, the later checks cannot run:
`semantic_checked` is `false` and the edit was verified only structurally.
When an edit fixes the last structural error, problems that `check` could
not show before (because the structural error hid them) become visible; the
edit did not cause them, so their codes are listed in `revealed_codes` and do
not reject the edit. A finding at a value the batch wrote, on a node it
added, or about a node it removed (an anchor to it, say) is the batch's own
doing, though: it counts as new and an error rejects the edit.

A nested `set` path (`box.x`) on a field the node takes from its style
applies to a copy of the style's value, which is written into the node; the
rest of the style's value is kept. A style named through a binding is
resolved first (an unresolvable one rejects the command with
`edit_invalid_command`). When the value already equals the style's, nothing
is written and no change is reported.

## schema

```
fastframes schema [document|component|job|edit] [--json]
```

Prints a JSON Schema: the document (default), component or job format, or the
edit command union. The schema is printed as is, so it can be saved to a
file; with `--json` it is wrapped as `{"ok": true, "kind": "...", "schema": {...}}`.

The document and component schemas describe files as they are written, before
binding: any value may instead be a binding string (`"$name"`,
`"$tokens.name"`), and a node that names a `style` needs only `type` and `id`.
Every document that passes `check`'s structural stage without a job validates
against them; `check` remains the authority, since only it sees the bound
values, what a style supplies and a job's overrides.

## hash

```
fastframes hash <doc> [--frames a..b] [--no-cache] [--workers N]
    [--html-pages N] [--html-browsers N] [html flags] [--json]
```

Prints one line per frame, `<frame> <sha256 of the frame's RGBA8 bytes>`.
`--frames` is a half-open range (`0..30`, `10..`, `..5`); the default is every
frame. `--no-cache` renders without the frame cache and the html frame cache;
the output must not change. `--workers` (default 1), `--html-pages` and
`--html-browsers` work as for `render` and do not change the output either. For html layers this
holds with one Chrome build on one machine and for pages whose picture
depends on the frame time only; see
[format.md](format.md#requirements-and-determinism) for what is and is not
guaranteed. Compare every line of two runs (for example with `--no-cache`
and different `--html-pages`), not only the last frame's. Video frames are decoded
as needed (FFmpeg required).

```
$ fastframes hash doc.ff.json --frames 0..2
0 91cf9ed72d41caf9973ea363432a1f75dbd953f0d7aa16946610017a11634f63
1 792e3fd62265755667e2b0c3b0b2d9a540630ae84ffba6172c54d8b913b5100f
```

With `--json`: `{"ok": true, "frames": [{"frame": 0, "sha256": "..."}, ...], "warnings": [...]}`,
where `warnings` holds the html pages' warning diagnostics (empty without
html nodes); `frame --json` and `sheet --json` have the same field.

## render

```
fastframes render <doc> -o <out.mp4> [--workers N] [--range a..b] [--crf N]
    [--preset NAME] [--no-cache] [--html-pages N] [--html-browsers N] [--stats-json <file>]
    [--ffmpeg-path <path>] [--ffprobe-path <path>] [--force] [html flags] [--json]
```

Renders the document (or a job) to an MP4 file: H.264 video (yuv420p, BT.709)
and, when the scene has sound, an AAC stereo track at 48 kHz.

| Flag | Meaning |
| --- | --- |
| `-o, --output <file>` | The file to write. It is an MP4 file whatever its extension. Its directory must exist and it must not be a directory; both are checked before rendering (exit 3). |
| `--workers <n>` | Frames rendered in parallel, at least 1. Default: half the CPUs, at least 1 and at most 8 (the encoder and any video decoder use the rest). The output does not depend on it. |
| `--range <a..b>` | Render only frames `a` to `b - 1` (half-open; `10..`, `..30` work too). The file has `b - a` frames and its sound is cut to the same span. |
| `--crf <n>` | x264 constant rate factor, `0` (lossless) to `51`. Default `20`. |
| `--preset <name>` | x264 preset, `ultrafast` ... `placebo`. Default `fast`. |
| `--no-cache` | Render without the frame cache and the html frame cache (slower; the pixels are the same). Nothing is written to `.fastframes/`. |
| `--html-pages <n>` | Chrome tabs open at once for html layers, 1 to 16, shared by all html nodes. Default: two per worker, at most 8 (with the default workers about one per CPU; more tabs than workers capture frames ahead). The output does not depend on it. |
| `--html-browsers <n>` | Chrome processes the html tabs are split over, 1 to 4 (never more than the tabs). Default 1. Chrome turns every capture into a PNG on one thread per process, shared by its tabs; with large captures (a page that shows video or photos over the whole frame) that thread is busy. With two processes the bench video scene renders with 8 tabs in 6.5 s instead of 7.0 s with chrome-headless-shell, but only about 3 % faster with desktop Chrome; pages of flat graphics gain nothing. Each further process costs about 1 GB more memory at 8 tabs (1.5 GB with desktop Chrome). The output does not depend on it. |
| `--stats-json <file>` | Also write the summary and timings to this file. |
| `--ffmpeg-path`, `--ffprobe-path` | Use these programs instead of the ones on `PATH`. |
| `--force` | Replace an existing output file. It is replaced only when the render succeeded. |
| `--json` | Print the JSON summary instead of the text line, and no progress. |

What happens, in order:

1. FFmpeg and ffprobe are located (missing: exit 3 with install instructions).
2. The document is loaded and fully checked, exactly like `check` (structure,
   assets, text layout, design lint). Any error stops the render with exit 2
   and nothing is written; warnings are printed on stderr and the render goes
   on. `external` nodes are `unsupported_node` errors. A frame whose color
   glyphs turn out to be over the drawing limits all the same stops the
   render with exit 2 (`missing_glyph`).
3. Every video and audio file is probed once. Lengths are those of the
   stream a node uses, not of the file: a file whose video ends before its
   sound has a shorter video than the file. A clip samples its source once
   per canvas frame; the last sample, `trim.in + (clip length - one canvas
   frame) * speed`, must fall before the end of the stream (or of `trim.out`).
   A video clip that breaks this rule is the error `video_too_short`; `check`
   applies exactly the same rule (when ffprobe is available), so a document
   that passes `check` passes this step. An `audio` clip that breaks it is
   allowed: the sound ends early and the warning `audio_shorter_than_clip`
   says so. Should a video stream still end before a frame the clip shows
   while rendering (a file whose stated length is wrong), its last frame is
   shown once more if the stream ended exactly one frame early; otherwise the
   render stops with `video_too_short` naming the clip and the frame. A
   canvas with an odd width or height cannot be encoded
   (`canvas_not_encodable`, exit 2).
4. An existing output file stops the render with exit 3 unless `--force` is
   given.
5. Frames are rendered in batches of `workers` frames and streamed to FFmpeg
   in order. Decoding video, rendering and encoding run at the same time:
   while one batch goes to FFmpeg, the next is rendered and the video frames
   of the one after are decoded. The file is written as
   `<name>.partial-<pid>.<ext>` next to the output (the render refuses to
   start, exit 3, if that file exists) and renamed onto the output once
   FFmpeg has finished successfully; where a rename cannot replace a file,
   the old output is moved aside first and put back if the new one cannot
   take its place. On any failure, or Ctrl-C (checked between batches,
   while waiting for a video decoder, and once more before the file is
   finished), FFmpeg is stopped, the partial
   file is removed and the output path is left as it was. SIGTERM and SIGHUP
   (`timeout`, `docker stop`, a cancelled CI job, a closed terminal) are
   handled exactly like Ctrl-C (SIGINT). All three exit with code 130, not
   the shell's usual 128 + signal number.

**Sound.** Every `audio` node is mixed in, and so is the sound of every
`video` node that is not `muted`, has a `volume` above zero and whose file has
an audio stream. Clips are placed at their scene times with their `trim`,
`speed`, `volume` and fades; with `--range` they are shifted so the range
starts at zero, clips outside the range are dropped and a clip that starts
before the range plays from where the range cuts it, mid-fade included: a
range sounds exactly like the same span of the full render.

**Memory and decoding.** At most two batches of rendered frames and the
decoded video frames of two batches are held (`2 * workers` frames of each).
Each video file keeps one decoder per place it is read at (up to 16 per file;
a file used by several clips at once gets several) open between batches,
reading forward; a decoder is opened with a seek only when no open one is at
or at most 60 frames before the wanted frame. In a container with an index
(MP4/MOV, MKV/WebM, AVI, ASF, MXF) a seek starts decoding at the keyframe
before a point up to 10 seconds earlier and drops the frames in between, so
it gives exactly the frames a sequential decode would, with B-frames and
however far apart the keyframes are. A container without an index (MPEG-TS,
MPEG-PS, FLV, Ogg, raw streams, ...) is decoded from its start and the frames
before the wanted one are dropped: exact, but slow for long files, so remux
such sources to MP4 or MKV (`ffmpeg -i in.ts -c copy out.mp4`) when they are
long. The frame caches of all workers share a 512 MiB budget.

**Progress** goes to stderr, at most two lines a second, and is not printed
with `--json`:

```
frame 120/180 (66%) 85.3 fps
```

The summary goes to stdout:

```
rendered 180 frames (6.000 s, 1080x1920 at 30 fps) to out.mp4 in 2.11 s (85.3 fps, 8 workers, 2 audio clips)
```

With `--json`:

```json
{"ok": true, "output": "out.mp4", "frames": 180, "width": 1080, "height": 1920,
 "fps": 30.0, "seconds": 6.0, "render_fps": 85.3, "workers": 8, "audio_clips": 2,
 "warnings": []}
```

`seconds` is the length of the video, `render_fps` frames per second of wall
time from the start of encoding to the finished file, and `warnings` the
check's warning diagnostics. The `--stats-json` file holds the same fields
(without `warnings`) plus `elapsed_seconds` (encoding wall time),
`render_seconds` (drawing frames), `decode_seconds` (decoding video frames),
`encode_wait_seconds` (waiting for FFmpeg to take frames and to finish; the
three stages overlap, so they can add up to more than `elapsed_seconds`),
`peak_batch_frames` (the most rendered frames held at once, at most
`2 * workers`), `peak_decoded_frames` (the most decoded video pictures and
html captures held for rendering at once) and `decoder_opens`
(video decoders started, including seeks), `html_browsers` (Chrome
processes started: 0 when every html frame came from the cache) and
`html_page_loads` (html pages opened in tabs), `html_video_decoder_opens`
(FFmpeg decoders started for the videos of html pages, including restarts)
and `html_video_peak_bytes` (the most bytes of decoded pictures one such
video held at once). The stats file is written after
the video; if it cannot be written, a warning goes to stderr and the exit code
stays 0.

## import-html

```
fastframes import-html <dir | file.html> [-o <out.ff.json>] [--fps N]
    [--duration S] [--force] [--skip-html] [html flags] [--json]
```

Writes a document that plays an HTML composition, such as a
[HyperFrames](hyperframes.md) project, through an
[`html` node](format.md#html-layers), and checks it. The argument is the
composition's directory (its `index.html` is read) or its HTML file. The page
is read as text (UTF-8, or UTF-16 with a byte order mark; at most 32 MiB)
and never run; nothing outside its directory is read except the media files
it names. The importer itself only reads the files; the check it runs
afterwards opens the page in Chrome unless `--skip-html` is given.

The composition's root is the first element with `data-composition-id`
outside a `<template>` (the contents of `<template>` and `<noscript>` are
not read); its
`data-width` and `data-height` become the canvas size and its
`data-duration` the length. The document has one track `html` with one node
`composition` (`"seek": "auto"`) showing the page for the whole length, and,
since html layers capture pictures only, an `audio` node for every
`<audio>` with a numeric `data-start` and for every `<video>` without
`muted` whose file has an audio stream (found with ffprobe; when ffprobe is
missing, every such video is imported, with a note). The audio node takes
`at` from `data-start`, `dur` from `data-duration` (when present),
`trim.in` from `data-media-start`, `volume` from `data-volume` (default
1, kept within 0 to 3.98), and `fade_in` and `fade_out` from `data-fade-in`
and `data-fade-out` (scaled down to fit together within a known
`data-duration`). Audio nodes that overlap go on separate tracks
(`audio`, `audio_2`, ...). The node id is the element's `id` when that is a
valid, unused node id, else `<tag>-<n>`. The same page always gives the same
file, byte for byte.

| Flag | Meaning |
| --- | --- |
| `-o, --output <file>` | The document to write. Default `composition.ff.json` in the composition's directory. It must be in that directory or one above it (so the page is inside the document's project), else a usage error (exit 2). An existing file is an error (exit 3) unless `--force` is given. |
| `--fps <n>` | The document's frame rate. Default 30. |
| `--duration <s>` | The length in seconds, instead of (or without) the root's `data-duration`. |
| `--force` | Replace an existing output file. |
| `--skip-html` | Check the result without opening the page in Chrome. |
| html flags | As for `check`; they only affect the check of the result. |

Not everything can be carried over. Each of these is reported, never
dropped silently: a nested composition is the warning
`html_nested_composition_unsupported`. These are notes: a second root
composition after the first (ignored); an element whose `data-start` or
`data-duration` is not a plain number of seconds (`2s`, or a start relative
to another clip: such an element is always shown); a media element without a
numeric `data-start`, without a `src`, whose `src` is a URL, leaves the
project (also through a symbolic link), names no file or a directory, or
carries a `#t=` media fragment (ignored); a muted `<audio>`; a
`data-playback-rate` other than 1 (played at normal speed); more than 1,000
media elements with sound (the rest are not imported); a page that calls
`requestAnimationFrame` (the check with Chrome tells whether it follows the
frame time). At most 100 notes are listed, then a count of the rest; nested
compositions get one warning each for the first 20, then one that counts
the rest.

Every file the page loads from another host (`<script>`, `<img>`,
`<source>`, `<video>`, `<audio>`, `<iframe>`, `<embed>` and `<track>`
`src`, `<link href>` other than `preconnect` and `dns-prefetch`, and
`url(...)` and `@import` in `<style>` text and `style` attributes, outside
CSS comments and strings) gets a ready-to-paste `--map-url` argument naming
a file under `vendor/` next to the document, with the URL as Chrome requests
it: a scheme-relative `//host` URL is `http:`, because pages are served over
`http:`; `\` reads as `/`; scheme and host are lowercased (a non-ASCII host
in punycode); the default port, the fragment and any user name are dropped;
`.` and `..` segments are resolved; and the characters Chrome escapes are
percent-encoded. Download each file there and pass the arguments to `check`,
`frame`, `sheet`, `hash` and `render`. A URL already given to `import-html`
with a `--map-url` is not listed when it is written exactly as listed (the
match is exact, as when rendering). The first 100 URLs are listed and the
rest counted. Files that those files load in turn (a font named by a remote
stylesheet) cannot be seen without fetching them; `check` with Chrome
reports them as `html_network_blocked`.

The output is the written path, the notes, the `--map-url` lines, then the
report of `check` on the new document. With `--json` it is the check's report
with `output`, `notes` (strings) and `map_url` (`[{"url", "file", "arg"}]`)
added (`map_url` entries also have `what`, the element that loads the URL).
No composition root is the error `import_no_composition` (also when the only
root is inside a `<template>`: a sub-composition file, which is imported
through the page that uses it), a root without `data-duration` and no
`--duration` is `import_no_duration`, and a root whose `data-width`,
`data-height` or `data-duration` is not a positive number (the size a whole
one, at most 16384) is `invalid_value`; nothing is written then (exit 2). A
file larger than 32 MiB, one that is neither UTF-8 nor UTF-16 with a byte
order mark, and `--fps` outside 0 to 1000 are usage errors (exit 2). Otherwise the exit code is that of the check: 0, or 2 when the
written document has errors (a missing audio file, for example).

```
$ fastframes import-html bench/hyperframes/shapes-9x16-5s
wrote bench/hyperframes/shapes-9x16-5s/composition.ff.json
note: the page loads 1 file(s) from the network, which html layers refuse by default: ...
  <script src> loads https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js:
    --map-url 'https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js=bench/hyperframes/shapes-9x16-5s/vendor/gsap.min.js'
...
```

## browser

```
fastframes browser install [--browser-version <version>] [--archive <file.zip>] [--force] [--json]
fastframes browser path [--chrome-path <file>] [--json]
```

`browser install` downloads chrome-headless-shell, the browser made for
drawing pages without a window, and unpacks it into
`~/.cache/fastframes/chrome-headless-shell/<platform>-<version>`. The
rendering commands then use it without any flag (see the search order
under [Conventions](#conventions)); it starts faster than a desktop Chrome
and renders html layers faster. It is about 200 MB on disk. Nothing else on
the machine is changed, and removing that directory uninstalls it.

The download comes from Chrome for Testing, Google's builds of Chrome for
automation: the current Stable version, read from its version list
(`googlechromelabs.github.io/chrome-for-testing`), or the one named with
`--browser-version`; the file itself is fetched from
`storage.googleapis.com/chrome-for-testing-public` over HTTPS and nowhere
else. fastframes runs the system's `curl` to download and `unzip` to
unpack, so both must be on `PATH` (exit 3 otherwise). After unpacking, the
program is started once (`--version`); when it does not start, nothing is
installed (exit 3). On Linux it needs the system libraries Chrome needs.

| Flag | Meaning |
| --- | --- |
| `--browser-version <version>` | Install this Chrome version (four numbers, such as `140.0.7339.82`) instead of the current Stable one. |
| `--archive <file.zip>` | Install from a chrome-headless-shell zip that is already on disk, without any download; `--browser-version` must say which version it is. For machines without network access. |
| `--force` | Install again when that version is already there (otherwise the command only says so). |

Builds exist for macOS (arm64 and x64) and Linux x64. On Linux arm64 the
command fails with exit 3: install Chromium from the distribution and pass
`--chrome-path` or set `FASTFRAMES_CHROME`. Several versions can be
installed side by side; the newest is used. A different browser version
may draw text slightly differently, so the html frame cache keeps each
version's frames apart.

```
$ fastframes browser install
Downloading chrome-headless-shell 159.0.8154.112 (mac-arm64)
Installed chrome-headless-shell 159.0.8154.112
/Users/me/.cache/fastframes/chrome-headless-shell/mac-arm64-159.0.8154.112/chrome-headless-shell-mac-arm64/chrome-headless-shell
```

With `--json` the result is `{"ok": true, "installed", "version",
"platform", "path"}`; `installed` is false when the version was already
there.

`browser path` prints the browser the rendering commands would use, found
in the order given under [Conventions](#conventions), or the reason none
is usable (exit 3). `--chrome-path` checks one program instead of
searching. With `--json`: `{"ok": true, "path"}`.

## Environment

FFmpeg and ffprobe are found on `PATH`. They are only needed for video and
audio: `ffprobe` reads the length of media files while a document is
resolved (a video without `dur` reports `missing_duration` when it cannot, with
a note saying ffprobe was not found), and `ffmpeg` decodes video frames for
`frame`, `sheet` and `hash`, and for the `<video>` elements of html pages.
Without FFmpeg, a scene that needs video frames exits with code 3 and
install instructions; html pages still render, with their videos sought in
Chrome and a `html_video_sought` warning for each. `render` always needs
both; use `--ffmpeg-path` and `--ffprobe-path` to pick other builds (for
`render` they also decode the videos of html pages).

**HTML layers.** Pages of `html` nodes are captured by Chrome in the decode
stage, next to video frames. Captures come from the html frame cache
(`.fastframes/cache/html/` in the document's directory, see
[format.md](format.md#html-layers)) when they can; otherwise Chrome is started
on the first missing capture, the document's directory is served on a
loopback address, and up to `--html-pages` tabs capture the missing frames in
parallel. The nodes with missing frames in a batch share the tabs, each
getting `--html-pages` divided by their number (at least one); nodes that do
not fit wait for a tab. With `--html-browsers`, that many Chrome processes are
started at once, each with the same flags, limits and network blocking and a
profile of its own, and each new tab opens in the one with the fewest tabs. Tabs stay open between batches, and when one must be
closed it is first one of a node that needs nothing more in this batch, least
recently used first. While a node's page is open, its frames for the next 64
frames are captured as well (kept in the cache, and in memory up to 256 MiB),
so with more html nodes than tabs each page is still loaded only about once
per 64 frames. The pictures of a page's `<video>` elements come from FFmpeg,
which decodes each file once for all tabs, so they have the colours of a
`video` layer of the same file and not those of Chrome's own video decoding;
a tab loads the picture of its next frame while it captures the current one
(see [format.md](format.md#video-in-pages)). A page error (`html_load_timeout`,
`html_frame_timeout`, `html_seek_failed`, `html_page_navigated`, `html_path_outside_project`,
`html_files_changed_during_render`) stops
`render`, `hash`, `frame` and `sheet` with exit 2; page warnings are printed on
stderr, and with `--json` listed under `warnings` (`render`, `hash`, `frame`
and `sheet`). On every exit, including Ctrl-C, SIGTERM and SIGHUP (exit 130,
also for `check`, `hash`, `frame` and `sheet` of a document with html nodes),
Chrome and its temporary profile are removed; a page that is still loading or
seeking is abandoned at once.

| Variable | Meaning |
| --- | --- |
| `FASTFRAMES_CHROME` | The Chrome program, when `--chrome-path` is not given. |
| `FASTFRAMES_CHROME_ARGS` | Extra Chrome flags, separated by spaces (for example `--no-sandbox` in a container). They are part of the html cache key. Flags that would undo the limits html layers run under make Chrome refuse to start (exit 3): a DevTools port or address, `-AppleLanguages` and `-AppleLocale` (the interface language is en-US), `--user-data-dir`, `--load-extension`, `--disable-web-security`, anything that turns site isolation back on (`--site-per-process`, `--isolate-origins`, `--enable-features` with `site-per-process`, `IsolateOrigins` or `IsolateSandboxedIframes`), and, without `--allow-network`, proxy and host-resolver flags. A `--disable-features` list is added to the features fastframes turns off. |
| `FASTFRAMES_HTML_TIMEOUT_SCALE` | Multiplies the page limits (page load 30 s, one frame 10 s); default 1. A scale above 1 also lengthens the browser's limits (start 20 s, shutdown 2 s), but a scale below 1 leaves them as they are, so shortening the page limits never makes a slow Chrome start fail. |

More variables are read only by the test suite:
`FASTFRAMES_REQUIRE_CHROME=1` makes the tests that need Chrome fail instead
of skipping when none is found; `FASTFRAMES_REQUIRE_FFMPEG=1` does the same
for the tests that need FFmpeg and ffprobe (such as the ones that render a
document and measure where its sound lands); `FASTFRAMES_REQUIRE_ALL=1`
makes every test that would skip for a missing requirement (Chrome, FFmpeg,
the test fonts, a local GSAP) fail instead (the Chrome driver crate's own
tests read only `FASTFRAMES_REQUIRE_CHROME`), except the full test of the Lottie example, which needs
third-party files that are never fetched for it and stays skipped with a
note; `FASTFRAMES_TEST_GSAP` names a local
`gsap.min.js` (3.15.0) that the HyperFrames import tests map to the
compositions' CDN URL, so they run without the network; and
`FASTFRAMES_TEST_LOTTIE_DIR` names a directory holding the vendor files of
[`examples/lottie`](../examples/lottie), for that example's full test. CI
sets all of them except the last.
