# fastframes

fastframes renders declarative JSON scene documents to MP4 video without a
browser. A document describes a canvas, tracks of timed nodes (shapes, text,
captions, images, video, audio, groups and reusable components) and their
animations; fastframes checks it, explains every problem it finds in a
machine-readable form, and draws each frame on the CPU.

**Status: early.** The document format is version 1 and may still change
before fastframes 1.0.

## Quick start

Requirements: Rust 1.91 or later, and FFmpeg 4.4 or later (`ffmpeg` and
`ffprobe` on `PATH`) for `render` and for documents with video layers.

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
and captions, components, inputs, tokens, styles, jobs, edit commands and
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

The workspace has five crates:

- `crates/doc` (`fastframes-doc`): the document model, binding of inputs,
  tokens, styles and overrides, time resolution, diagnostics and edit commands.
- `crates/text` (`fastframes-text`): font loading, shaping, line breaking and
  text layout.
- `crates/render` (`fastframes-render`): evaluates a scene at a frame and
  rasterizes it on the CPU, and runs the design lint.
- `crates/media` (`fastframes-media`): probing, decoding, encoding and audio
  mixing through FFmpeg and ffprobe, run as external programs.
- `crates/cli` (`fastframes-cli`): the `fastframes` command-line tool.

`fastframes-doc`, `fastframes-text` and `fastframes-render` do no file,
process or thread work and build for `wasm32-unknown-unknown`.


## Performance

Three short scenes rendered with fastframes and with
[HyperFrames](https://github.com/heygen-com/hyperframes) 0.10.56, which
renders HTML compositions in headless Chrome. Same canvas, frame rate,
duration, fonts, video clip and animation timings; both with default
settings, H.264 at CRF 20; medians of five interleaved runs on an Apple M5
(10 CPUs), 2026-12-20. Memory is the peak of the whole process tree,
FFmpeg included.

| Scene | fastframes | HyperFrames |
| --- | ---: | ---: |
| Animated shape, 1080x1920, 5 s | 0.78 s, 934 MB | 4.88 s, 2528 MB |
| Kinetic typography, 1920x1080, 4 s | 0.67 s, 1018 MB | 4.84 s, 2526 MB |
| Video layer with Korean text, 1080x1920, 6 s | 2.02 s, 1191 MB | 7.33 s, 3723 MB |

The two tools do different jobs: HyperFrames can render anything a browser
draws, fastframes only what its document format describes. The clips are
short, so the fixed cost of starting a browser weighs heavily, and the
machine was under other load during the runs. The method, the caveats and
the scripts to repeat the measurement are in
[bench/README.md](bench/README.md).

The release binary is 4.9 MB and needs only FFmpeg at run time.

## License

Apache-2.0; see [LICENSE](LICENSE). The Pretendard fonts in
`examples/short-9x16/fonts` are under the SIL Open Font License 1.1
(see the `OFL.txt` next to them).
