# HyperFrames compositions

[HyperFrames](https://github.com/heygen-com/hyperframes) describes a video as
an HTML page: a root element with `data-composition-id`, timed elements with
`data-start` and `data-duration`, and animation in GSAP timelines registered
in `window.__timelines`. fastframes renders such a page with an
[`html` node](format.md#html-layers), captured by headless Chrome frame by
frame, and `fastframes import-html` writes the document for it. Nothing of
HyperFrames itself (its runtime, player or CLI) is used or needed.

This page says what carries over, what does not, and how the same scene
looks written natively and as HTML.

## Import a composition

```sh
fastframes import-html my-video/            # reads my-video/index.html
```

writes `my-video/composition.ff.json` and checks it. The importer itself
only reads the files; the check it runs afterwards opens the page in Chrome
unless `--skip-html` is given. For a composition that
loads GSAP from a CDN, the output ends with lines such as

```
  <script src> loads https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js:
    --map-url 'https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js=my-video/vendor/gsap.min.js'
```

Every file the page loads from another host gets such a line: scripts,
stylesheets, images and media, and `url(...)` and `@import` in its CSS.

HTML layers have no network access by default, so download that file to the
path shown and pass the line to every command that renders:

```sh
mkdir -p my-video/vendor
curl -L -o my-video/vendor/gsap.min.js https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js
MAP='https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js=my-video/vendor/gsap.min.js'
fastframes check my-video/composition.ff.json --map-url "$MAP"
fastframes render my-video/composition.ff.json -o out.mp4 --map-url "$MAP"
```

`--map-url` answers requests for exactly that URL with the local file, so
the page stays unmodified and the file is part of the frame cache key. The
alternative, `--allow-network`, lets the page fetch it, but a render that used
the network is never cached. See [cli.md](cli.md#import-html) for every
option of `import-html` and [format.md](format.md#html-layers) for how pages
are captured.

The generated document is an ordinary one: add native text, captions, music
or effects on further tracks, or place the `composition` node in a smaller
box, like any other node.

## What carries over

| HyperFrames | In fastframes |
| --- | --- |
| Root `data-composition-id`, `data-width`, `data-height`, `data-duration` | The canvas size and the length of the `html` node. Without `data-duration`, pass `--duration`. |
| GSAP timelines in `window.__timelines` | Paused and seeked to each frame's time. |
| CSS animations and transitions, Web Animations | Paused and set to each frame's time. |
| Timed elements: `data-start`, `data-duration` | Hidden outside `[data-start, data-start + data-duration)`, inside every `data-composition-id` root. |
| `<video>` and `<audio>` with `data-start`, `data-media-start` | Seeked to `t - data-start + data-media-start` in the page, for the picture. |
| Sound of `<audio>`, and of `<video>` without `muted` | Moved to `audio` nodes by `import-html` (Chrome runs muted): `data-start`, `data-duration`, `data-media-start`, `data-volume`, `data-fade-in`, `data-fade-out`. |
| Fonts, images, video and other files under the project | Served to the page from the document's directory. |

The attribute names are those of HyperFrames' published HTML schema
reference: `data-media-start` is the media offset it reads for `<video>` and
`<audio>`, `data-volume` the gain (0 to 3.98), `data-composition-src` the file
of a nested composition. `data-track-index` only orders rows in HyperFrames'
editor and is ignored, as HyperFrames' own renderer does.

Anything else the page does in the browser (canvas, WebGL, SVG, Lottie,
charts) works when it draws from the time it is given; see
[`examples/html-layer`](../examples/html-layer) and
[`examples/lottie`](../examples/lottie).

## What does not

- **Animation driven only by `requestAnimationFrame` or timers.** The clock
  is virtual (it reads the frame time), but nothing calls a page's animation
  loop once per frame, so such motion does not follow the video.
  `import-html` notes pages that call `requestAnimationFrame`, and `check`
  (with Chrome) warns with `html_no_seek_target` when a page has nothing that
  can be seeked. Register a timeline, use CSS animations, or assign
  `window.__ff.seek = (t) => ...`.
- **GSAP tweens outside `window.__timelines`.** A `gsap.to(...)` that is not
  part of a registered timeline is paused with the global timeline and stays
  where it was; `check` warns with `html_unregistered_tweens`.
- **Nested compositions** (`data-composition-src`, or a second
  `data-composition-id` inside the root). They are not fetched, mounted or
  offset to their host's `data-start`: `import-html` warns with
  `html_nested_composition_unsupported`. Inline them into the root
  composition, or render each one as its own `html` node. A sub-composition
  file (its root inside a `<template>`) cannot be imported on its own.
- **The network**, unless you map each URL with `--map-url` or pass
  `--allow-network` (above). Blocked requests are reported as
  `html_network_blocked`.
- **Sound inside the page.** Chrome is muted; only what `import-html` moved to
  `audio` nodes is heard. Sound a script makes (Web Audio) is lost.
- **Start times relative to another clip** (`data-start="intro + 0.5"`),
  times with units (`2s`), `data-playback-rate`, `data-has-audio` (ffprobe
  decides instead), volume and rate automation: `import-html` notes each, and
  an element whose `data-start` is not a plain number is always shown.

## Determinism

The pixels of an HTML layer come from Chrome, so they depend on the Chrome
build and the platform (text rendering and anti-aliasing above all). On one
machine with one Chrome, a page renders the same for any `--workers` and
`--html-pages`, and with the cache on or off, as long as its picture depends
on the frame time only: GSAP timelines and CSS animations do; a script that
advances state on every call, or measures real time, does not. `Math.random`
and the clocks are seeded and virtual, which covers most incidental use.
Fonts must come from files in the project (`@font-face` with a relative
`url`) to look the same on every machine; system fonts differ between hosts.
Native nodes have none of these caveats: their pixels are a pure function of
the document.

## The same scene, native and in HTML

A 3-second 1080x1920 scene: a title fades in and rises, and a purple square
slides across with an ease. Natively:

```json
{
  "format": "fastframes",
  "version": 1,
  "canvas": { "width": 1080, "height": 1920, "fps": 30, "background": "#101010" },
  "assets": { "fonts": { "bold": { "src": "fonts/Pretendard-Bold.otf" } } },
  "tracks": [
    {
      "id": "shapes",
      "clips": [
        {
          "id": "box", "type": "rect", "dur": 3,
          "box": { "x": 50, "y": 810, "w": 300, "h": 300 }, "fill": "#7c3aed",
          "animate": [
            { "prop": "transform.translate.x", "from": 0, "to": 680, "dur": 3, "ease": "in-out-cubic" }
          ]
        }
      ]
    },
    {
      "id": "titles",
      "clips": [
        {
          "id": "title", "type": "text", "dur": 3,
          "box": { "x": 90, "y": 400, "w": 900 }, "text": "Same scene",
          "font": "bold", "size": 120, "fill": "#ffffff", "align": "center",
          "animate": [
            { "prop": "opacity", "from": 0, "to": 1, "dur": 0.6, "ease": "out-cubic" },
            { "prop": "transform.translate.y", "from": 60, "to": 0, "dur": 0.6, "ease": "out-cubic" }
          ]
        }
      ]
    }
  ]
}
```

As a HyperFrames-style page, imported with `import-html`:

```html
<!doctype html>
<html>
<head>
<meta charset="utf-8">
<script src="https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js"></script>
<style>
  @font-face { font-family: "P"; font-weight: 700; src: url("fonts/Pretendard-Bold.otf"); }
  html, body { margin: 0; width: 1080px; height: 1920px; overflow: hidden; background: #101010; }
  #root { position: relative; width: 1080px; height: 1920px; font-family: "P"; }
  .clip { position: absolute; }
  #box { left: 50px; top: 810px; width: 300px; height: 300px; background: #7c3aed; }
  #title { left: 90px; top: 400px; width: 900px; text-align: center;
           font-size: 120px; font-weight: 700; color: #fff; }
</style>
</head>
<body>
<div id="root" data-composition-id="main" data-start="0" data-duration="3"
     data-width="1080" data-height="1920">
  <div id="box" class="clip" data-start="0" data-duration="3"></div>
  <div id="title" class="clip" data-start="0" data-duration="3">Same scene</div>
</div>
<script>
  const tl = gsap.timeline({ paused: true });
  tl.fromTo("#box", { x: 0 }, { x: 680, duration: 3, ease: "power2.inOut" }, 0);
  tl.fromTo("#title", { opacity: 0, y: 60 }, { opacity: 1, y: 0, duration: 0.6, ease: "power2.out" }, 0);
  window.__timelines["main"] = tl;
</script>
</body>
</html>
```

The two look alike, but they are made differently. The native document is
drawn by fastframes alone: no browser, the same pixels on every run on a
platform, text laid out by fastframes' own engine, and each frame
independent and cheap. The HTML page needs Chrome and GSAP, renders more
slowly, and its pixels follow the Chrome build, but anything a browser can
draw is available. How much more slowly was measured on three such scenes
(see [bench/README.md](../bench/README.md#comparison-with-hyperframes)):
through an html layer they took 7 to 11 times as long as the native
documents, and 1.3 to 2.1 times as long as HyperFrames itself, when every
frame was captured; a second render of an unchanged page comes from the
html frame cache. Both can live in one document: put an `html` node for what only a
browser can do among native nodes for the rest.
