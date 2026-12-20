# Command-line reference

`fastframes` checks, inspects and edits scene documents and renders single
frames of them without a browser. This page documents every command except
`render`, which is documented with the video pipeline.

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

**Binding flags.** These flags are accepted by every command that opens a
document and are merged over the job's own values:

| Flag | Meaning |
| --- | --- |
| `--inputs <file>` | JSON object of input values, merged key by key |
| `--overrides <file>` | JSON array of `{"id", "set"}` overrides, appended after the job's |
| `--tokens <file>` | JSON object of tokens, merged key by key |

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

with `kind` one of `usage`, `environment` or `internal`; a failing document
prints its report (see `check`).

**Exit codes.**

| Code | Meaning |
| --- | --- |
| 0 | Success. |
| 1 | Internal error, including a panic (one line `internal error: ...` on stderr). |
| 2 | Document error (any error diagnostic) or a usage error (unknown flag, missing argument, frame out of range). |
| 3 | Environment error: FFmpeg missing when the scene needs video frames, a file not found or undecodable, an output that cannot be written. |

**Pixels.** Frames are rendered as premultiplied RGBA8; PNG files are written
with straight alpha. `hash` hashes the premultiplied buffer.

## check

```
fastframes check <doc> [--inputs f] [--overrides f] [--tokens f]
                 [--safe-zone shorts|reels|tiktok] [--fix] [--json]
```

Runs, in order: load and bind, structure and semantics (`build_scene`), asset
existence, text layout (`Renderer::new`), and the design lint (see
[checks.md](checks.md); `--safe-zone` adds the platform margin check on 9:16
canvases). When a stage reports errors, the later stages do not run and are
listed under `skipped` with the reason `document has errors`.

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

`fixed` and `job_sha256_updated` are only present with `--fix`. A document with
an `external` node is an error (`unsupported_node`): external layers are not
supported by this version, so a clean `check` means the document renders. Exit 0 when there are no errors
(warnings do not fail), 2 otherwise.

## frame

```
fastframes frame <doc> (--at <seconds> | --frame <n>) -o out.png [--json]
```

Renders one frame to a PNG of the canvas size. `--at` selects the frame shown
at that time. Prints the frame, its time and the ids of the nodes that put
pixels on the canvas at that frame. A frame outside `0..frames` is a usage
error. The document must have no errors.

```
$ fastframes frame doc.ff.json --at 1.5 -o f.png --json
{"ok": true, "frame": 45, "time": 1.5, "visible": ["back", "title", "pill"], "output": "f.png"}
```

## sheet

```
fastframes sheet <doc> -o out.png [--count N=8] [--at t1,t2,...] [--columns C=4] [--json]
```

Renders a contact sheet. Without `--at`, the times are the settled sample of
each top-level clip (halfway between the end of the clip's own animations and
the end of the clip), deduplicated by frame, in time order, and evenly thinned
to `--count`. Cells are scaled to 360 px wide (box filter) and placed on a
`#111111` background with an 8 px gutter around and between them, so the sheet
is `columns * 360 + (columns + 1) * 8` pixels wide. No labels are drawn; the
printed list maps cells to times.

```
$ fastframes sheet doc.ff.json -o s.png --json
{"ok": true, "output": "s.png", "width": 1480, "height": 656, "columns": 4,
 "cells": [{"cell": 0, "time": 1.8, "frame": 54, "visible": ["back", "title", "pill"]}, ...]}
```

## measure

```
fastframes measure <doc> (--node <id> | --text <s> --font <name> --size <n>)
                   [--width <w>] [--break word|char] [--line-height 1.2]
                   [--letter-spacing 0] [--json]
```

Lays out text with the document's fonts and prints its size. `--node` uses a
`text` node's text, font, size, line height, letter spacing, break mode and
`box.w` (before any animation); `--text` measures a string with the font named
by `--font`, which must be declared in the document's `assets.fonts`.
`--width` wraps at that width and overrides the node's box width.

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
groups and components are listed too, with a `parent`. `features` holds the
node types in use plus `animation`, `transition`, `clip`, `stagger`,
`component`, `gradient` and `shadow` when used.

`--layout` (default `--at 0`) adds `layout_at`, `layout_frame` and `layout`:
one entry per node active at that frame, in paint order, with `id`, `type`,
`track`, `visible`, `opacity`, `bounds` (`[x0, y0, x1, y1]` in canvas pixels)
and, for text, a `text` object (`lines`, `size`, `rendered_size`, `content`,
`overflow`).

## edit

```
fastframes edit <doc> (--cmd <json> | --cmds <file>) [--plan] [--json]
```

Applies edit commands (one object or an array; see `fastframes schema edit`).
The edited document is written back pretty-printed (two spaces, key order
kept) unless `--plan` is given, which never writes. Prints what changed and
how the diagnostics moved.

```
$ fastframes edit doc.ff.json --cmd '{"op":"set","id":"title","path":"size","value":80}' --plan --json
{"ok": true, "plan": true, "job_sha256_updated": false, "changed": ["/tracks/1/clips/0/size"],
 "new_codes": [], "resolved_codes": [], "report": {"ok": true, "errors": 0, ...}}
```

If the engine rejects the edit (a malformed or inapplicable command, or an
edit that adds an error), the report is printed, nothing is written and the
exit code is 2.

## schema

```
fastframes schema [document|component|job|edit] [--json]
```

Prints a JSON Schema: the document (default), component or job format, or the
edit command union. The schema is printed as is, so it can be saved to a
file; with `--json` it is wrapped as `{"ok": true, "kind": "...", "schema": {...}}`.

## hash

```
fastframes hash <doc> [--frames a..b] [--no-cache] [--json]
```

Prints one line per frame, `<frame> <sha256 of the frame's RGBA8 bytes>`.
`--frames` is a half-open range (`0..30`, `10..`, `..5`); the default is every
frame. `--no-cache` renders without the frame cache; the output must not
change. Video frames are decoded as needed (FFmpeg required).

```
$ fastframes hash doc.ff.json --frames 0..2
0 91cf9ed72d41caf9973ea363432a1f75dbd953f0d7aa16946610017a11634f63
1 792e3fd62265755667e2b0c3b0b2d9a540630ae84ffba6172c54d8b913b5100f
```

With `--json`: `{"ok": true, "frames": [{"frame": 0, "sha256": "..."}, ...]}`.

## Environment

FFmpeg and ffprobe are found on `PATH`. They are only needed for video and
audio: `ffprobe` reads the length of media files while a document is
resolved (a video without `dur` reports `missing_duration` when it cannot, with
a note saying ffprobe was not found), and `ffmpeg` decodes video frames for
`frame`, `sheet` and `hash`. Without FFmpeg, a scene that needs video frames
exits with code 3 and install instructions.
