# Example: a Lottie animation in an HTML layer

[`lottie.ff.json`](lottie.ff.json) plays a Lottie animation with
lottie-web inside an [`html` node](../../docs/format.md#html-layers).
[`player/index.html`](player/index.html) loads the player and the
animation, creates it with `autoplay: false`, and in `window.__ff.seek(t)`
shows the frame at `t` with `goToAndStop(t * 1000, false)`. The animation
never plays by itself, so every frame depends only on its time.

Neither the player nor an animation is part of this repository. Put them in
`examples/lottie/vendor/` (ignored by git):

- `vendor/lottie.min.js`: lottie-web's player. With npm installed:

  ```sh
  npm pack lottie-web
  tar -xzf lottie-web-*.tgz
  mkdir -p examples/lottie/vendor
  cp package/build/player/lottie.min.js examples/lottie/vendor/
  rm -r package lottie-web-*.tgz
  ```

- `vendor/animation.json`: any Lottie animation exported as JSON (for
  example from After Effects with Bodymovin). The document shows the first
  3 seconds; change the node's `dur` to match your animation.

Without these files `check` (with Chrome) stops with `html_seek_failed`
saying which file is missing.

## Run it

HTML layers need Chrome, Chromium or chrome-headless-shell (`npx
@puppeteer/browsers install chrome-headless-shell@stable`). From the
repository root, after `cargo build --release`:

```sh
./target/release/fastframes check examples/lottie/lottie.ff.json
mkdir -p out
./target/release/fastframes sheet examples/lottie/lottie.ff.json -o out/lottie-sheet.png
./target/release/fastframes render examples/lottie/lottie.ff.json -o out/lottie.mp4
```
