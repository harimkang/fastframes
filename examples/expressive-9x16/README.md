# Example: the native features in one short

An 8-second, 1080x1920, 30 fps short that uses every drawing feature added
to the format after the first release. Everything in it is drawn by
fastframes itself: it needs no browser, no network and no media files.

| What you see | Node | Feature |
| --- | --- | --- |
| The title comes into focus | `title` | `effects` with an animated `effects.0.radius` (a blur from 36 px to 0) |
| A logo springs in | `logo` | an SVG `image` ([`logo.svg`](logo.svg)), rasterized at every scale it is drawn at |
| A yellow line is drawn under the title | `swoosh` | a `path` stroke with `trim`, animated through `stroke.trim.end` |
| "안녕하세요 · مرحبا بالعالم" | `hello` | a font list (`["regular", "arabic"]`): Korean and right-to-left Arabic on one line, ordered by the bidirectional algorithm |
| The frosted card | `card` | a `stack` (column, `align: "stretch"`, padding, gap) with `backdrop` blur and saturation, `radius`, a translucent `fill` and a stroke |
| Yellow underlined words, a bold word and ✨ | `card-body` | rich text `spans` with `underline`, their own `fill` and `font`, and a COLRv1 color emoji from a fallback font; the text wraps in the width the stack gives it |
| 🚀 and a note side by side | `card-row` | a row `stack` inside the column stack, sized by its content |
| A teal line drawn along a curve, with a glowing dot riding its tip | `trail`, `comet` | the same curve as a trimmed stroke and as a `motion` path animated through `motion.progress`; the dot has two `drop_shadow` effects, and a radial-gradient halo with `blend: "screen"` rides the same path |
| The marching dashed ring | `ring` | a `dash` pattern moved by an animated `stroke.dash_offset` |
| The twelve-dot loader | `loader` | a `repeat` of one dot, 12 copies turned 30 degrees apart, each 0.1 s behind the one before, with a looping (`"repeat": "forever"`) keyframe animation |
| "Masks reveal anything." wipes in | `reveal` | an alpha `mask` whose rectangle (with a soft gradient edge) grows from the left |
| The orange glow drifting across | `light-leak` | a radial-gradient ellipse with `blend: "screen"` |
| The shaking LIVE badge | `badge` | a `wiggle` on `transform.rotate` (±4 degrees, 3 per second), added on top of a spring entrance |
| The blurred color blobs | `blobs` | a `group` with a blur effect, drawn as one layer |

## Run it

From the repository root, after `cargo build --release`:

```sh
sh examples/expressive-9x16/make-assets.sh
./target/release/fastframes check examples/expressive-9x16/expressive.ff.json --safe-zone shorts
mkdir -p out
./target/release/fastframes sheet examples/expressive-9x16/expressive.ff.json -o out/expressive-sheet.png
./target/release/fastframes render examples/expressive-9x16/expressive.ff.json -o out/expressive.mp4
```

A document may only read files inside its own directory, so
`make-assets.sh` copies the text fonts it uses from elsewhere in this
repository into `assets/` (not committed): Pretendard Bold and Regular from
[`examples/short-9x16/fonts`](../short-9x16/fonts) and the Noto Sans Arabic
subset from [`crates/text/tests/fonts`](../../crates/text/tests/fonts). Pass a
directory to write them somewhere else. Only `render` needs FFmpeg.

`check --safe-zone shorts` reports no errors and no warnings. It lists eight
skipped contrast checks: text that has effects (or sits in a node that has
them), or whose background has effects or is rotated, has no single
background color to judge.

A version of this document with its timing scaled to six seconds is one of the
[benchmark scenes](../../bench/README.md#the-expressive-scene): on an Apple
M5 (10 CPUs) with the default 5 workers it renders in 2.48 s (73 frames per
second) at a one-minute load average of about 5, most of it drawing the blurs (the blobs, the title, the glass
card's backdrop and the glow of the moving dot).

## Files

| File | |
| --- | --- |
| `expressive.ff.json` | The document. |
| `logo.svg` | The logo: drawn for this example, part of this repository and under its license. |
| `fonts/NotoColorEmoji-subset.ttf` | A subset of Noto Color Emoji (COLRv1) holding only ✨ (U+2728) and 🚀 (U+1F680); SIL Open Font License 1.1, see [`fonts/OFL.txt`](fonts/OFL.txt). |
| `make-assets.sh` | Copies the text fonts into `assets/`. |

## Where the emoji font comes from

The subset was made with fontTools 4.59.2 from `2D/fonts/Noto-COLRv1.ttf` of
[googlefonts/noto-emoji](https://github.com/googlefonts/noto-emoji) at commit
`1ffdd21391dd1f25c081fa93a9dea0c7c029442b` (font version 2.057; git blob
`d1c82373d26e6949d81bbaefa4323f1e19f77262`; SHA-256 of the file
`b8e25ea68db82f9e4d0aee921f4420be2be39887bd5c893a2ad98710531f9d0c`). The
font's `name` table and the repository's `LICENSE` both give the SIL Open
Font License 1.1. In a directory holding that file:

```sh
pyftsubset Noto-COLRv1.ttf --unicodes=U+2728,U+1F680 --name-IDs='*' \
  --output-file=NotoColorEmoji-subset.ttf
```

The command gives the same bytes every time (SHA-256 of the subset:
`acbc87f35cda5baaab2f1df2240fced11a9738cfbfd9ccb524be4258d20aa1b1`). To use
other emoji, subset again with their code points, or declare a full color
emoji font instead; fastframes has no built-in one.
