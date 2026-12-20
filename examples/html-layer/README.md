# Example: HTML layers under native text

Two 4-second, 1080x1920, 30 fps documents that draw a web page with an
[`html` node](../../docs/format.md#html-layers) and put native text on top:

- [`webgl.ff.json`](webgl.ff.json) shows [`webgl/index.html`](webgl/index.html),
  a rotating cube in raw WebGL (no library). Its `window.__ff.seek(t)` sets
  the angle from `t` and draws at once; `vars.speed` is the number of turns
  per second.
- [`canvas.ff.json`](canvas.ff.json) shows [`canvas/index.html`](canvas/index.html),
  particle bursts on a 2D canvas. Every particle is generated from
  `vars.seed` when the page loads, and its position at `t` is computed from
  `t` alone, so the same seed gives the same sparks in every render, in any
  frame order.

Both pages compute their picture from the time they are given and nothing
else; that is what makes an HTML layer render the same with any number of
workers and with or without the frame cache. Opened in an ordinary browser
(without fastframes), they animate by themselves.

## Run it

HTML layers need Chrome, Chromium or chrome-headless-shell (`npx
@puppeteer/browsers install chrome-headless-shell@stable`). The titles use
the Pretendard font of the other example, which is not committed twice: copy
it first. From the repository root, after `cargo build --release`:

```sh
mkdir -p examples/html-layer/fonts
cp examples/short-9x16/fonts/Pretendard-Bold.otf examples/html-layer/fonts/
./target/release/fastframes check examples/html-layer/webgl.ff.json
mkdir -p out
./target/release/fastframes sheet examples/html-layer/webgl.ff.json -o out/webgl-sheet.png
./target/release/fastframes render examples/html-layer/canvas.ff.json -o out/canvas.mp4
```

Captured frames are kept in `examples/html-layer/.fastframes/` (not
committed), so a second render of an unchanged page does not start Chrome.
