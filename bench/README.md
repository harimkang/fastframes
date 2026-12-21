# Benchmarks

Four scenes that cover the common kinds of short-form video work, and a
script that renders them and prints wall time, peak memory and frames per
second as a Markdown table.

| Scene | Canvas | What it exercises |
| --- | --- | --- |
| `shapes-9x16-5s` | 1080x1920, 30 fps, 5 s | One rectangle with keyframed position, scale and opacity. Almost no drawing: the time is the frame pipeline and the H.264 encoder. |
| `kinetic-16x9-4s` | 1920x1080, 30 fps, 4 s | Kinetic typography: three text lines with per-character stagger (spring, rotation, scale, cubic-bezier easing), an underline group scaled on x, and a fade and scale-up of the whole group (an offscreen layer) at the end. |
| `video-korean-9x16-6s` | 1080x1920, 30 fps, 6 s | A 1920x1080 video layer fitted with `cover` (decoding, scaling, its audio track mixed in), a translucent gradient plate with rounded corners, a Korean title with per-character stagger and a wrapped Korean paragraph. |
| `expressive-9x16-6s` | 1080x1920, 30 fps, 6 s | The [expressive showcase](../examples/expressive-9x16) with its timing scaled to 6 s: blurred layers (a blurred group of color blobs, a title coming into focus, a glow), a frosted-glass stack with backdrop blur, rich text with a color emoji, Korean and Arabic, trimmed and dashed strokes, a motion path, a mask, a screen-blended light, a 12-copy repeater, a wiggle and an SVG logo. Drawing-bound: the blurs are most of the time. |

## Running

```sh
cargo build --release
bench/run.sh target/release/fastframes
```

The script needs FFmpeg. It copies the Pretendard fonts from
`examples/short-9x16/fonts`, the expressive scene's Arabic and emoji fonts
and logo, and the scenes into `bench/assets/` (ignored by git), generates
the scene's video clip there once (`testsrc2`, 1920x1080, 30 fps, 6 s, with
a 440 Hz tone), renders every scene once to warm up and
then `RUNS` times (default 5), and prints the median and minimum wall time,
the median peak RSS and one sampled RSS of the tool's own process.

Other command-line renderers can be measured in the same runs, interleaved
with fastframes, by passing command templates (`{scene}` is the scene name,
`{assets}` the absolute path of `bench/assets`, `{out}` the output file):

```sh
bench/run.sh target/release/fastframes \
  'other=/path/to/other render /path/to/other-scenes/{scene}.json -o {out}'
```

Environment variables: `RUNS`, `SCENES` (a subset of the scene names),
`FF_FLAGS` (extra flags for `fastframes render`, for example `--workers 8`)
and `OWN_RSS=0` to skip the sampled run.

**Reading the memory columns.** "Peak RSS, process tree" comes from
`/usr/bin/time` (`-l` on macOS, `-f %M` on Linux). The kernel reports the
largest resident set of the process *and of the child processes it waited
for*, and the x264 encoder FFmpeg runs as a child needs 700 to 850 MB at
these sizes, so that column shows the encoder for every tool that encodes
with FFmpeg's libx264. "Own RSS, sampled" polls `ps` for the renderer's own
process every 20 ms during one extra run, so it can miss short peaks, but it
is the memory the renderer itself uses.

## Comparison with HyperFrames

[HyperFrames](https://github.com/heygen-com/hyperframes) renders HTML, CSS
and GSAP compositions by driving headless Chrome and encoding the captured
frames with FFmpeg. `bench/hyperframes/` holds the first three scenes
rewritten as HyperFrames compositions: the same canvas, frame rate, duration,
fonts, video clip, texts, positions and animation timings (springs are
approximated with GSAP's `elastic` and `back` eases).

`compare-hyperframes.py` renders each scene three ways, interleaved run by
run:

- **fastframes**: the native scene from `bench/scenes`;
- **HyperFrames**: the composition, rendered by HyperFrames;
- **fastframes (html layer)**: the same composition imported with
  `fastframes import-html` and rendered by fastframes through an
  [`html` layer](../docs/format.md#html-layers), with the html frame cache
  off (`--no-cache`), so every frame is captured from Chrome.

```sh
bench/run.sh target/release/fastframes          # once: creates bench/assets
npm install hyperframes@0.10.56                  # the version measured; outside this repository
python3 bench/compare-hyperframes.py target/release/fastframes \
  /path/to/node_modules/.bin/hyperframes 3 --gsap /path/to/gsap.min.js
```

`--gsap` names a local copy of GSAP 3.15.0 (`npm pack gsap@3.15.0`, or the
file the compositions load from the CDN); the html layer gets it for the
compositions' CDN URL through `--map-url`. Without it the html layer renders
with `--allow-network` and downloads GSAP, as HyperFrames does. The imported
documents are written to `bench/hyperframes/<scene>.ff.json` (ignored by
git). Memory is sampled from `ps` every 30 ms as the sum over each tool's
whole process tree, because both Chrome-based paths draw in Chrome processes
started as children.

- Date: 2026-12-21; fastframes commit `ca08e39`; HyperFrames 0.10.56 with
  its bundled chrome-headless-shell 158.0.8127.107; the html layer used
  Google Chrome 159.0.8154.108 (headless), the Chrome installed on the
  machine.
- Machine: Apple M5 (10 CPUs), 32 GB, macOS 27.0.1; FFmpeg 8.0.1; Node 25.6.1.
- All three ran with their default settings and worker counts (fastframes 5
  workers and, for the html layer, 4 Chrome tabs), H.264 at CRF 20, three
  runs each, interleaved.
- The machine was shared with other builds: the one-minute load average
  was 4.8 when the runs started and 5.7 when they ended (10 CPUs).

| scene | tool | wall median (s) | wall min (s) | fps (median) | peak memory, process tree (MB) | peak memory without FFmpeg (MB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| shapes-9x16-5s | fastframes | 0.59 | 0.59 | 253 | 940 | 91 |
| shapes-9x16-5s | HyperFrames | 3.56 | 3.52 | 42 | 2534 | 2519 |
| shapes-9x16-5s | fastframes (html layer) | 7.38 | 7.33 | 20 | 2434 | 1684 |
| kinetic-16x9-4s | fastframes | 0.46 | 0.45 | 261 | 1032 | 201 |
| kinetic-16x9-4s | HyperFrames | 4.08 | 4.04 | 29 | 2490 | 2479 |
| kinetic-16x9-4s | fastframes (html layer) | 6.44 | 6.40 | 19 | 2657 | 1910 |
| video-korean-9x16-6s | fastframes | 1.54 | 1.51 | 117 | 1227 | 184 |
| video-korean-9x16-6s | HyperFrames | 5.30 | 5.25 | 34 | 3729 | 3321 |
| video-korean-9x16-6s | fastframes (html layer) | 13.05 | 12.70 | 14 | 2864 | 2122 |

**Native.** On these scenes native fastframes finishes in 11 to 29 % of
HyperFrames' time (3.4 to 8.9 times faster), and its whole process tree
peaks at 33 to 41 % of the memory.

**The html layer costs more than HyperFrames.** Rendering the same
compositions through fastframes' html layer took 1.6 to 2.5 times as long
as HyperFrames (7.38 s against 3.56 s, 6.44 s against 4.08 s, 13.05 s against
5.30 s) and 8 to 14 times as long as the native scenes. Its process tree
peaked close to HyperFrames' on the two scenes without video and well
below it on the video scene. Every frame is a PNG screenshot taken over
Chrome's DevTools protocol and decoded again, after the page has been
seeked, together with every frame inside it, and has drawn two animation
frames; a page with a `<video>` also waits for the video to seek. Use the html layer for what the format cannot
draw, not for what it can.

**Cached html frames.** Captured frames are kept in the html frame cache,
so a second render of an unchanged page does not start Chrome. One cached
run of each scene (at commit `ac27aa8`, load average about 11) took 1.63 s, 0.98 s and 1.45 s,
0.9 to 2.6 times the native time: the frames are then decoded from the
cache's PNG files instead of drawn (for the video scene, instead of decoding
and scaling the video).

**Read this with care.**

- The tools do different jobs. HyperFrames and the html layer render
  anything a browser can draw (arbitrary HTML and CSS, JavaScript animation
  libraries, WebGL); native fastframes draws only what its document format
  describes. The native rows say what the browser costs for scenes both can
  express, not that one replaces the other.
- These clips are 4 to 6 seconds long, so the fixed cost of starting Node
  and Chrome is a large part of the Chrome-based times. On longer videos
  the ratios will differ; a one-minute scene would be needed to say by how
  much.
- The two Chrome-based paths did not use the same browser: HyperFrames
  brings its own chrome-headless-shell 158, while the html layer found the
  full Google Chrome 159 installed on the machine (run with
  `--headless=new`). The two builds differ in version and in kind, so part
  of the difference between those rows may be the browser. To compare like
  with like, render the html layer with HyperFrames' browser, for example
  `--chrome-path ~/.cache/hyperframes/chrome/chrome-headless-shell/mac_arm-158.0.8127.107/chrome-headless-shell-mac-arm64/chrome-headless-shell`
  added to its command in `compare-hyperframes.py` (the path differs by
  platform and version); that was not measured here.
- Encoder settings are not identical. All encode with libx264 at CRF 20,
  but fastframes uses preset `fast` and HyperFrames a lighter one (its
  streams report `subme=4`, `rc_lookahead=20` against `subme=6`,
  `rc_lookahead=30`), which favours HyperFrames slightly.
- The machine was shared and under varying load. The tools were
  interleaved, so all three saw similar load, but absolute times are slower
  than on a quiet machine. Three runs per tool are enough to rank the tools,
  not to resolve differences of a few percent.
- Memory is a sum of resident sizes over a process tree, which counts pages
  shared between Chrome's processes more than once.
- HyperFrames loads GSAP from a CDN during the render; the html layer got
  the same file from disk through `--map-url`, and native fastframes needs
  no network.

## The expressive scene

`expressive-9x16-6s` measured with `bench/run.sh` (five runs after a
warm-up, `SCENES="shapes-9x16-5s expressive-9x16-6s"`), on the same machine
with the same binary (the code of commit `ac27aa8`) and the scene as
committed (with the comet's halo), 2026-12-21; one-minute load average 4.9
at the start and 6.3 at the end (the 15-minute average was still about 24
from earlier builds):

| scene | tool | wall median (s) | wall min (s) | fps (median) | peak RSS median, process tree (MB) | own RSS, sampled (MB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| shapes-9x16-5s | fastframes | 0.51 | 0.51 | 294 | 849 | 91 |
| expressive-9x16-6s | fastframes | 2.48 | 2.39 | 73 | 678 | 211 |

The scene is bound by drawing, not by the encoder: in a run with
`--stats-json`, drawing (`render_seconds`, 5 workers in parallel) took
2.35 s of the 2.47 s, while the encoder waited 0.90 s. The blurs (a 50 px blur over a group of large
shapes, the title's blur, the glass card's backdrop and the glow of the
moving dot) are most of it. A first run of all four scenes, under a load
average rising from 7 to 19 and before the halo was added, gave 5.66 s for
this scene: drawing-bound scenes slow down with the machine's other work
far more than encoder-bound ones.

## Results: the render pipeline

These runs measure fastframes against itself, before and after the stages
of the render pipeline were made to overlap.

- Date: 2026-12-20; fastframes commit `b8ba107`.
- Machine: Apple M5 (10 CPUs), 32 GB, macOS 27.0.1; FFmpeg 8.0.1 (libx264,
  preset `fast`, CRF 20); Rust 1.91.1.
- "baseline" is fastframes before the change (the stages ran one after
  another, 10 workers by default).
- Each build ran with its own default worker count, on purpose, since the
  defaults are what users get: fastframes 5 (half of 10 CPUs), baseline 10
  (all CPUs, the old default).
- The machine was shared: other processes kept roughly 30 % of the CPU busy
  during the runs, so absolute times are about twice those of a quiet
  machine. Both builds ran under the same load, interleaved run by run.

| scene | tool | wall median (s) | wall min (s) | fps (median) | peak RSS median, process tree (MB) | own RSS, sampled (MB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| shapes-9x16-5s | fastframes | 1.05 | 0.96 | 143 | 847 | 89 |
| shapes-9x16-5s | baseline | 1.02 | 0.98 | 147 | 847 | 169 |
| kinetic-16x9-4s | fastframes | 0.79 | 0.75 | 152 | 837 | 199 |
| kinetic-16x9-4s | baseline | 0.86 | 0.81 | 140 | 838 | 271 |
| video-korean-9x16-6s | fastframes | 2.74 | 2.62 | 66 | 694 | 167 |
| video-korean-9x16-6s | baseline | 3.02 | 2.87 | 60 | 683 | 346 |

**Caveats.** (1) Background load: about 30 % of the CPU was busy with other
processes, so differences below about 5 % are noise. (2) The process-tree
peak is the x264 encoder child's, not the renderer's. (3) Own RSS is one
sampled run per build and scene (`ps` every 20 ms) and can miss short peaks;
it varied by up to about 30 MB between runs.

## What the numbers say

- **Speed.** On `shapes` and `kinetic` drawing takes a few percent of the
  time (`render_seconds` in `--stats-json` is 0.03 to 0.06 s); the wall time
  is the x264 encoder. On `video` the work is split between FFmpeg decoding
  the clip, scaling it onto the canvas (bilinear sampling of 2 million
  pixels a frame) and encoding; the overlapped pipeline runs the three at
  once, and the machine's CPUs are then the limit.
- **Memory.** The renderer's own memory fell on every scene (169 to 89 MB,
  271 to 199 MB, 346 to 167 MB). The process-tree peak did not, because it
  is the FFmpeg encoder's; lowering it would mean changing the encoder's
  threading or lookahead, which changes speed and the encoded stream.
- **Binary size.** 7,489,248 bytes (7.1 MiB; macOS arm64, stripped) at
  commit `ca08e39`, with the SVG rasterizer and the html layer client; it
  was 4.9 MB at commit `e33de08`, before them. The test suite at that
  commit: 1,193 tests pass, 7 are ignored (macOS, with Chrome and GSAP).
- **Workers:** frames held in memory grow with the number of workers (two
  batches of `workers` frames rendered and two decoded, 8 MB each at
  1080x1920), while more than about five workers did not make these scenes
  measurably faster on this 10-CPU machine (in noisy, interleaved runs),
  because the encoder and decoder need the other CPUs. The default is
  therefore half the CPUs (1 to 8); `--workers` overrides it and never
  changes the output.
