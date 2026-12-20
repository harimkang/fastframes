# Benchmarks

Three scenes that cover the common kinds of short-form video work, and a
script that renders them and prints wall time, peak memory and frames per
second as a Markdown table.

| Scene | Canvas | What it exercises |
| --- | --- | --- |
| `shapes-9x16-5s` | 1080x1920, 30 fps, 5 s | One rectangle with keyframed position, scale and opacity. Almost no drawing: the time is the frame pipeline and the H.264 encoder. |
| `kinetic-16x9-4s` | 1920x1080, 30 fps, 4 s | Kinetic typography: three text lines with per-character stagger (spring, rotation, scale, cubic-bezier easing), an underline group scaled on x, and a fade and scale-up of the whole group (an offscreen layer) at the end. |
| `video-korean-9x16-6s` | 1080x1920, 30 fps, 6 s | A 1920x1080 video layer fitted with `cover` (decoding, scaling, its audio track mixed in), a translucent gradient plate with rounded corners, a Korean title with per-character stagger and a wrapped Korean paragraph. |

## Running

```sh
cargo build --release
bench/run.sh target/release/fastframes
```

The script needs FFmpeg. It copies the Pretendard fonts from
`examples/short-9x16/fonts` and the scenes into `bench/assets/` (ignored by
git), generates the scene's video clip there once (`testsrc2`, 1920x1080,
30 fps, 6 s, with a 440 Hz tone), renders every scene once to warm up and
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
frames with FFmpeg. `bench/hyperframes/` holds the three scenes rewritten as
HyperFrames compositions: the same canvas, frame rate, duration, fonts,
video clip, texts, positions and animation timings (springs are approximated
with GSAP's `elastic` and `back` eases).

```sh
bench/run.sh target/release/fastframes          # once: creates bench/assets
npm install hyperframes                          # anywhere outside this repository
python3 bench/compare-hyperframes.py target/release/fastframes \
  /path/to/node_modules/.bin/hyperframes
```

The script interleaves the two tools run by run and samples memory from
`ps` every 30 ms as the sum over each tool's whole process tree, because
HyperFrames draws in Chrome processes it starts as children.

- Date: 2026-12-20; fastframes commit `e33de08`; HyperFrames 0.10.56 with
  its bundled headless Chrome 158.
- Machine: Apple M5 (10 CPUs), 32 GB, macOS 27.0.1; FFmpeg 8.0.1; Node 25.6.
- Both tools ran with their default settings and worker counts, H.264 at
  CRF 20, five runs each after one warm-up render.

| scene | tool | wall median (s) | wall min (s) | fps (median) | peak memory, process tree (MB) | peak memory without FFmpeg (MB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| shapes-9x16-5s | fastframes | 0.78 | 0.75 | 193 | 934 | 90 |
| shapes-9x16-5s | HyperFrames | 4.88 | 4.68 | 31 | 2528 | 2513 |
| kinetic-16x9-4s | fastframes | 0.67 | 0.53 | 179 | 1018 | 199 |
| kinetic-16x9-4s | HyperFrames | 4.84 | 4.70 | 25 | 2526 | 2448 |
| video-korean-9x16-6s | fastframes | 2.02 | 1.74 | 89 | 1191 | 175 |
| video-korean-9x16-6s | HyperFrames | 7.33 | 7.07 | 25 | 3723 | 3313 |

On these scenes fastframes finishes in 14 to 28 % of the time (3.6 to 7.2
times faster) and its whole process tree peaks at 32 to 40 % of the memory.

**Read this with care.**

- The two tools do different jobs. HyperFrames renders anything a browser
  can draw (arbitrary HTML and CSS, JavaScript animation libraries, WebGL);
  fastframes draws only what its document format describes. The comparison
  says what the browser costs for scenes both can express, not that one
  replaces the other.
- These clips are 4 to 6 seconds long, so the fixed cost of starting Node
  and Chrome is a large part of the HyperFrames time. On longer videos the
  ratio will be smaller. A second measurement of a one-minute scene would be
  needed to say by how much.
- Encoder settings are not identical. Both encode with libx264 at CRF 20,
  but fastframes uses preset `fast` and HyperFrames a lighter one (its
  streams report `subme=4`, `rc_lookahead=20` against `subme=6`,
  `rc_lookahead=30`), which favours HyperFrames slightly.
- The machine was shared and became busier during the runs (load average 10
  at the start, above 20 at the end). The tools were interleaved, so both
  saw the same load, but absolute times are slower than on a quiet machine.
  An earlier run on the same day with less load gave 0.69 s against 4.36 s,
  0.53 s against 4.36 s and 1.64 s against 6.24 s.
- Memory is a sum of resident sizes over a process tree, which counts pages
  shared between Chrome's processes more than once.
- HyperFrames loads GSAP from a CDN during the render; fastframes needs no
  network.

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
- **Binary size.** 4.9 MB (macOS arm64, stripped) at commit `e33de08`.
- **Workers:** frames held in memory grow with the number of workers (two
  batches of `workers` frames rendered and two decoded, 8 MB each at
  1080x1920), while more than about five workers did not make these scenes
  measurably faster on this 10-CPU machine (in noisy, interleaved runs),
  because the encoder and decoder need the other CPUs. The default is
  therefore half the CPUs (1 to 8); `--workers` overrides it and never
  changes the output.
