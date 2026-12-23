# fastframes

fastframes renders declarative JSON scene documents to MP4 video. A
document describes a canvas, tracks of timed nodes (shapes, text, captions,
images, video, audio, groups, stacks, repeaters and reusable components) and
their animations; fastframes checks it, explains every problem it finds in a
machine-readable form, and draws each frame on the CPU, without a browser.
Web pages can be added as layers too; those are captured by headless Chrome.

**Status: early.** The document format is version 1 and may still change
before fastframes 1.0.

## What it draws

**Natively**, with no browser and the same pixels for any number of
workers:

- shapes, paths, gradients, images (PNG, JPEG, WebP and SVG), video and
  audio, with keyframes, springs, looping animations and `wiggle`;
- text with rich spans (per-span font, size, color, underline, strikethrough
  and highlight), color emoji (COLR v0 and v1, sbix and CBDT fonts), complex
  scripts (Arabic, Hebrew, the Indic scripts, Thai and more) and
  bidirectional text, word-timed captions and per-character stagger;
- filter effects (blur, color adjustments, drop shadow), 17 blend modes,
  frosted-glass backdrop blur, alpha and luminance masks;
- stroke caps, joins, dashes and trims (draw-on lines), and motion along a
  path;
- auto layout (`stack`: rows and columns with gap, padding, alignment and
  wrapping) and repeaters (`repeat`: copies with a stepped offset and delay);
- components, inputs, tokens, styles and jobs for templating.

[`examples/expressive-9x16`](examples/expressive-9x16) uses all of these in
one short; [docs/format.md](docs/format.md) describes each.

**Through Chrome**, an [`html` layer](docs/format.md#html-layers) shows a web
page from the project, seeked and captured at every frame: canvas and WebGL
drawings, chart libraries, Lottie players, CSS and GSAP animation. `fastframes
import-html` turns a HyperFrames composition into a document with such a
layer; [docs/hyperframes.md](docs/hyperframes.md) says what carries over.
This path needs Chrome, Chromium or chrome-headless-shell (`fastframes
browser install` downloads one), does not work on Windows, has no network access unless allowed, and is much slower than
native drawing (see [Performance](#performance)); its frames are cached on
disk between runs. Documents without `html` layers never start or look for
Chrome.

## Quick start

Requirements: Rust 1.91 or later, and FFmpeg 4.4 or later (`ffmpeg` and
`ffprobe` on `PATH`) for `render` and for documents with video layers.
Chrome is optional: only documents with `html` layers need it.

```sh
cargo build --release
sh examples/short-9x16/make-assets.sh        # generates test-pattern media with FFmpeg
./target/release/fastframes check examples/short-9x16/short.job.json --safe-zone shorts
mkdir -p out
./target/release/fastframes sheet examples/short-9x16/short.job.json -o out/sheet.png
./target/release/fastframes render examples/short-9x16/short.job.json -o out/short.mp4
```

The example is an 8-second 1080x1920 short with two crossfaded video clips, a
staggered Korean title, word-timed captions, a lower third, a call-to-action
badge and background music. See [examples/short-9x16](examples/short-9x16).

More examples:
[examples/expressive-9x16](examples/expressive-9x16) (every native drawing
feature: glass card, emoji, Korean and Arabic, masks, trims, motion path,
repeater, wiggle, SVG),
[examples/html-layer](examples/html-layer) (a WebGL scene and a canvas
animation under native text, needs Chrome) and
[examples/lottie](examples/lottie) (a Lottie player in an `html` layer).

## A document

This is [`docs/examples/hello.ff.json`](docs/examples/hello.ff.json), which the
test suite checks (it expects the fonts in a `fonts/` folder next to it):

```json title="docs/examples/hello.ff.json"
{
  "format": "fastframes",
  "version": 1,
  "canvas": { "width": 1080, "height": 1920, "fps": 30, "background": "#101418" },
  "assets": {
    "fonts": { "bold": { "src": "fonts/Pretendard-Bold.otf" } }
  },
  "tracks": [
    {
      "id": "main",
      "clips": [
        {
          "id": "title", "type": "text", "dur": 3,
          "box": { "x": 90, "y": 860, "w": 900 },
          "text": "Hello, fastframes", "font": "bold", "size": 96,
          "align": "center",
          "animate": [
            { "prop": "opacity", "from": 0, "to": 1, "dur": 0.4, "ease": "out-cubic" },
            { "prop": "transform.translate.y", "from": 60, "to": 0, "dur": 0.8, "ease": "spring" }
          ]
        }
      ]
    }
  ]
}
```

The full format (time expressions, animation and easing, transitions, text
and captions, effects, masks, strokes, motion paths, auto layout, repeaters,
html layers, components, inputs, tokens, styles, jobs, edit commands and
diagnostics) is described in [docs/format.md](docs/format.md).

## Commands

| Command | What it does |
| --- | --- |
| `fastframes check <doc>` | Validates a document or job and runs the design lint; `--fix` applies suggested fixes. |
| `fastframes render <doc> -o out.mp4` | Renders to H.264 MP4 with AAC sound, frames in parallel. |
| `fastframes frame <doc> --at <s> -o f.png` | Renders one frame to PNG. |
| `fastframes sheet <doc> -o sheet.png` | Renders a contact sheet of representative frames. |
| `fastframes measure <doc> ...` | Lays out text with the document's fonts and prints its size and lines. |
| `fastframes inspect <doc>` | Describes the resolved scene; `--layout` adds every node's box at a time. |
| `fastframes edit <doc> --cmd <json>` | Applies typed edit commands; `--plan` previews them. |
| `fastframes schema [document\|component\|job\|edit]` | Prints a JSON Schema. |
| `fastframes hash <doc>` | Prints a SHA-256 of every frame's pixels. |
| `fastframes browser install` | Downloads chrome-headless-shell for `html` layers into `~/.cache/fastframes`; `browser path` prints the browser in use. |
| `fastframes import-html <dir>` | Writes a document that plays an HTML composition, such as a HyperFrames project, in an `html` layer; see [docs/hyperframes.md](docs/hyperframes.md). |

Every command takes `--json`. Exit codes, flags and output formats are in
[docs/cli.md](docs/cli.md); the design checks are in
[docs/checks.md](docs/checks.md).

## For agents

fastframes is built to be driven by programs, including language models:

- `fastframes check <doc> --json` prints one report: every diagnostic has a
  stable `code`, a JSON pointer `path`, a `target` id, plain-language `next`
  steps and, when the change is unambiguous, a `fix` made of edit commands.
- `fastframes edit <doc> --cmds edits.json --plan --json` shows what a batch of
  edits would change and which diagnostics it would add or resolve, without
  writing; drop `--plan` to apply. Edits are atomic and refused if they add
  an error.
- `fastframes sheet <doc> -o sheet.png` gives a quick visual of the whole video
  in one image.
- `fastframes schema` prints the JSON Schema of documents, components, jobs
  and edit commands.

## How it fits together

The workspace has six crates:

- `crates/doc` (`fastframes-doc`): the document model, binding of inputs,
  tokens, styles and overrides, time resolution, diagnostics and edit commands.
- `crates/text` (`fastframes-text`): font loading, shaping, line breaking and
  text layout.
- `crates/render` (`fastframes-render`): evaluates a scene at a frame and
  rasterizes it on the CPU, and runs the design lint.
- `crates/media` (`fastframes-media`): probing, decoding, encoding and audio
  mixing through FFmpeg and ffprobe, run as external programs.
- `crates/web` (`fastframes-web`): html layers: finding and driving Chrome
  over its DevTools pipe, the loopback file server confined to the
  document's directory, the seek script put into pages, and the html frame
  cache.
- `crates/cli` (`fastframes-cli`): the `fastframes` command-line tool.

`fastframes-doc`, `fastframes-text` and `fastframes-render` do no file,
process or thread work and build for `wasm32-unknown-unknown`.


## Performance

Three short scenes rendered natively by fastframes, by
[HyperFrames](https://github.com/heygen-com/hyperframes) 0.10.56 (HTML
compositions in headless Chrome), and by fastframes from those same
HyperFrames compositions through an `html` layer (imported with
`import-html`, html frame cache off). Same canvas, frame rate, duration,
fonts, video clip and animation timings; default settings, H.264 at CRF 20;
medians of three interleaved runs on an Apple M5 (10 CPUs), 2026-12-21.
Memory is the peak of the whole process tree, FFmpeg and Chrome included.

| Scene | fastframes | HyperFrames | fastframes, html layer |
| --- | ---: | ---: | ---: |
| Animated shape, 1080x1920, 5 s | 0.62 s, 940 MB | 3.69 s, 2541 MB | 4.22 s, 2825 MB |
| Kinetic typography, 1920x1080, 4 s | 0.55 s, 1033 MB | 4.06 s, 2551 MB | 3.93 s, 3245 MB |
| Video layer with Korean text, 1080x1920, 6 s | 1.54 s, 1219 MB | 5.24 s, 3736 MB | 7.63 s, 5442 MB |

Native drawing is 3.4 to 7.4 times faster than HyperFrames here. The html
layer takes about as long as HyperFrames on the two scenes without video
and 1.5 times as long on the video scene, because every frame is a lossless
PNG screenshot taken through Chrome's DevTools protocol; it is there for
what the format cannot draw. In this table it ran in the desktop Google
Chrome found on the machine; with chrome-headless-shell, the kind of
browser HyperFrames brings along, the same three scenes took 3.49 s, 3.44 s
and 7.10 s (HyperFrames in those runs: 3.86 s, 4.22 s and 5.29 s). A second
render of an unchanged page reads its frames from the html frame cache and
does not start Chrome. HyperFrames and the html layer can render anything a
browser draws, native fastframes only what its document format describes;
the clips are short, so starting a browser weighs heavily; and the machine
was under other load during the runs. The method, the caveats, the
expressive scene's numbers and the scripts to repeat the measurement are in
[bench/README.md](bench/README.md).

The release binary is 7.2 MiB and needs only FFmpeg at run time (and
Chrome for html layers).

## License

Apache-2.0; see [LICENSE](LICENSE). The fonts in the repository are under
the SIL Open Font License 1.1, each with an `OFL.txt` next to it: Pretendard
in `examples/short-9x16/fonts`, the Noto Sans subsets in
`crates/text/tests/fonts` and the Noto Color Emoji subset in
`examples/expressive-9x16/fonts`.
