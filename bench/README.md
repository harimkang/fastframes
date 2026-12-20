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

Other renderers can be measured in the same runs, interleaved with
fastframes, by passing command templates (`{scene}` is the scene name,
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

## Results

- Date: 2026-12-20; fastframes commit `b8ba107`.
- Machine: Apple M5 (10 CPUs), 32 GB, macOS 27.0.1; FFmpeg 8.0.1 (libx264,
  preset `fast`, CRF 20 for every tool); Rust 1.91.1.
- Release binary size: 4.7 MB (4,724,784 bytes, macOS arm64, stripped).
- "baseline" is fastframes before the changes in this pass (the stages ran
  one after another, 10 workers by default). "reference" is a Skia-based
  reference renderer measured with visually equivalent scenes (same canvas,
  frame rate, duration, layers and animations, the same fonts and video
  clip; its group blur on the kinetic scene's fade-out has no fastframes
  equivalent and is left in), with its default settings (4 workers).
- Each tool ran with its own default worker count, on purpose, since the
  defaults are what users get: fastframes 5 (half of 10 CPUs), baseline 10
  (all CPUs, the old default), reference 4.
- The machine was shared: other processes kept roughly 30 % of the CPU busy
  during the runs, so absolute times are about twice those of a quiet
  machine. Every tool ran under the same load, interleaved run by run.

| scene | tool | wall median (s) | wall min (s) | fps (median) | peak RSS median, process tree (MB) | own RSS, sampled (MB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| shapes-9x16-5s | fastframes | 1.05 | 0.96 | 143 | 847 | 89 |
| shapes-9x16-5s | baseline | 1.02 | 0.98 | 147 | 847 | 169 |
| shapes-9x16-5s | reference | 1.14 | 1.08 | 132 | 847 | 108 |
| kinetic-16x9-4s | fastframes | 0.79 | 0.75 | 152 | 837 | 199 |
| kinetic-16x9-4s | baseline | 0.86 | 0.81 | 140 | 838 | 271 |
| kinetic-16x9-4s | reference | 1.30 | 1.20 | 92 | 839 | 423 |
| video-korean-9x16-6s | fastframes | 2.74 | 2.62 | 66 | 694 | 167 |
| video-korean-9x16-6s | baseline | 3.02 | 2.87 | 60 | 683 | 346 |
| video-korean-9x16-6s | reference | 2.76 | 2.65 | 65 | 722 | 277 |

Single runs in a quieter moment earlier the same day (fastframes with the
overlapped pipeline and 10 workers; reference with defaults): shapes 0.54 s
vs 0.59 s, kinetic 0.43 s vs 0.62 s, video 1.32 s vs 1.47 s.

**Caveats.** (1) Background load: about 30 % of the CPU was busy with other
processes, so differences below about 5 % are noise. (2) The process-tree
peak is the x264 encoder child's, not the renderer's. (3) Own RSS is one
sampled run per tool and scene (`ps` every 20 ms) and can miss short peaks;
it varied by up to about 30 MB between runs. (4) The kinetic scene is not a
perfect match: the reference scene blurs the whole group during its
fade-out, which fastframes has no equivalent for, so the reference does that
extra work.

## What the numbers say

- **Speed: met.** fastframes is as fast as the reference renderer or
  faster on all three scenes (the goal was within 2x). On `shapes` and
  `kinetic` drawing takes a few percent of the time
  (`render_seconds` in `--stats-json` is 0.03 to 0.06 s); the wall time is
  the x264 encoder, which both tools run with the same settings. On `video`
  the work is split between FFmpeg decoding the clip, scaling it onto the
  canvas (bilinear sampling of 2 million pixels a frame) and encoding; the
  overlapped pipeline runs the three at once, and the machine's CPUs are
  then the limit.
- **Memory: met for the renderer's own memory**, which is below the
  reference renderer on every scene (89 vs 108 MB, 199 vs 423 MB, 167 vs
  277 MB). The process-tree peak is the same for all tools within noise,
  because it is the FFmpeg encoder's; lowering it would mean changing the
  encoder's threading or lookahead, which changes speed and the encoded
  stream for everyone.
- **Binary size: met** (4.7 MB, the goal was under 10 MB).
- **Workers:** frames held in memory grow with the number of workers (two
  batches of `workers` frames rendered and two decoded, 8 MB each at
  1080x1920), while more than about five workers did not make these scenes
  measurably faster on this 10-CPU machine (in noisy, interleaved runs),
  because the encoder and decoder need the other CPUs. The default is
  therefore half the CPUs (1 to 8); `--workers` overrides it and never
  changes the output.
