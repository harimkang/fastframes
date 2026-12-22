# Document format reference (version 1)

fastframes reads three kinds of JSON files:

| File | `format` | Purpose |
| --- | --- | --- |
| `*.ff.json` | `"fastframes"` | A **document**: the canvas, tracks of nodes, and everything they use. |
| `*.ffc.json` | `"fastframes-component"` | A **component**: a reusable group of nodes with parameters. |
| `*.job.json` | `"fastframes-job"` | A **job**: one document plus the input values, tokens and overrides for one render. |

Every file has `"version": 1`. The file kind is decided by `format`, not by
the file name.

The format is strict. Unknown fields, values out of range, unresolved
references and wrongly typed values are errors; nothing is silently ignored,
clamped or replaced by a default you did not ask for. `fastframes schema`
prints the JSON Schema (draft 2020-12) of each file kind as it is written:
it allows a [binding](#bindings) wherever a value goes and lets a node with a
`style` leave fields to the style, so every document `check` accepts also
validates against it. Being a schema of the unbound file, it cannot see
what a binding or style will supply; `fastframes check` validates the bound
document and reports every problem it finds at once (see
[Diagnostics](#diagnostics)).

All field names are `snake_case`. Lengths are pixels, times and durations are
seconds, angles are degrees, and colors are strings.

The complete documents on this page live under [`docs/examples/`](examples)
and are checked by the test suite. They expect the two Pretendard fonts in a
`fonts/` folder next to them, as in [`examples/short-9x16`](../examples/short-9x16).

## Contents

- [A first document](#a-first-document)
- [Documents](#documents)
- [Nodes](#nodes)
- [Time](#time)
- [Animation](#animation)
- [Transitions](#transitions)
- [Text](#text)
- [Rich text](#rich-text)
- [Complex scripts and bidirectional text](#complex-scripts-and-bidirectional-text)
- [Emoji and color fonts](#emoji-and-color-fonts)
- [Captions](#captions)
- [Images, video and audio](#images-video-and-audio)
- [Groups and components](#groups-and-components)
- [Effects, blend and backdrop](#effects-blend-and-backdrop)
- [Masks](#masks)
- [Stroke styling](#stroke-styling)
- [Motion paths](#motion-paths)
- [Repeaters](#repeaters)
- [HTML layers](#html-layers)
- [Auto layout](#auto-layout)
- [Inputs, tokens, styles and overrides](#inputs-tokens-styles-and-overrides)
- [Jobs](#jobs)
- [Edit commands](#edit-commands)
- [Diagnostics](#diagnostics)
- [Determinism](#determinism)
- [Limitations](#limitations)

## A first document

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

The video is as long as its last clip ends: here 3 seconds, 90 frames.

## Documents

| Field | Type | Required | Meaning |
| --- | --- | --- | --- |
| `format` | `"fastframes"` | yes | |
| `version` | `1` | yes | Any other version is `unsupported_version`. |
| `canvas` | object | yes | Size, frame rate and background. |
| `assets` | object | no | `{"fonts": {<name>: {"src": <path>}}}`: the fonts text may use. |
| `inputs` | object | no | Named values a job can fill in. See [Inputs](#inputs). |
| `tokens` | object | no | Named constants (colors, sizes, ...). See [Tokens](#tokens). |
| `styles` | object | no | Named bundles of node fields. See [Styles](#styles). |
| `markers` | object | no | Named points in time. See [Time](#time). |
| `components` | object | no | Aliases for components: `{<alias>: {"ref": "<name>@<revision>"}}`. |
| `tracks` | array | yes | `[{"id", "clips": [Node, ...]}]`, drawn first to last. |

### Canvas

| Field | Type | Meaning |
| --- | --- | --- |
| `width`, `height` | integer | 1 to 16384 pixels. `render` additionally needs both to be even (`canvas_not_encodable`; a warning in `check`). |
| `fps` | number or `{"num", "den"}` | Frames per second, above 0 and at most 1000. |
| `background` | color | Default `#000000`. |

The frame rate is exact. A number may have up to three decimals; `23.976`,
`29.97` and `59.94` mean `24000/1001`, `30000/1001` and `60000/1001`. Internally
time is counted in ticks, 705,600,000 per second, and **any rate whose frame is a
whole number of ticks is accepted**: 24, 25, 30, 48, 50, 60, 120 and the 1001
rates all are. The rate must be above 0 and at most 1000 frames per second,
in both forms (`{"num": 1001, "den": 1}` is refused like `1001`). A rate that
breaks either rule is `fps_not_supported`.

### Colors

A color is `#rgb`, `#rrggbb` or `#rrggbbaa` (straight alpha), for example
`"#ffd23f"` or `"#00000080"`. Anything else is `invalid_color`.

### Fills

Shapes and text plates take a `fill`: a color, or a gradient whose coordinates
are fractions of the node's box (`[0, 0]` is the top-left corner, `[1, 1]` the
bottom-right):

```json
{
  "fill": {
    "type": "linear", "from": [0, 0], "to": [0, 1],
    "stops": [
      { "offset": 0, "color": "#00000000" },
      { "offset": 1, "color": "#000000d0" }
    ]
  }
}
```

```json
{
  "fill": {
    "type": "radial", "center": [0.5, 0.5], "radius": 0.5,
    "stops": [{ "offset": 0, "color": "#ffffff" }, { "offset": 1, "color": "#1e293b" }]
  }
}
```

A gradient needs at least one stop; offsets are within 0..1 and do not
decrease.

### Tracks and paint order

Tracks are drawn in order: the first track is at the bottom, the last one on
top. Within a track, clips must not overlap in time, except through a
[transition](#transitions). Put things that must be visible at the same time on
different tracks, or inside a [group](#groups-and-components).

Track ids and node ids are unique across the document. Node ids match
`[A-Za-z_][A-Za-z0-9_-]*` (`invalid_id` otherwise), because time expressions
name them; `self` is reserved for the enclosing component instance. Marker
names follow the same rule, and a track id may not be empty.

### Paths

Every path in a document (fonts, images, video, audio, cue files,
components) is relative to the document's directory and must stay inside it:
absolute paths and paths that leave the directory, with `..` or through a
symbolic link, are `path_outside_project`. A missing file is `asset_not_found`.
A [job's](#jobs) `document.src` is not confined.

## Nodes

Every node has an `id` and a `type`. These fields are common to all types:

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `id` | string | | Unique id. |
| `type` | string | | One of the types below. |
| `at` | time | `0` | Start. |
| `dur` | seconds | | Length. Give exactly one of `dur` and `end` (`duration_conflict`, `missing_duration`). |
| `end` | time | | End. Video and audio may omit both `dur` and `end`; see [media](#images-video-and-audio). |
| `box` | `{x, y, w, h}` | see below | Position and size in the parent's coordinates. |
| `transform` | object | none | `translate {x, y}`, `scale` (number or `{x, y}`), `rotate` (degrees, clockwise), `origin {x, y}`. |
| `opacity` | number | `1` | 0 to 1. |
| `clip` | object | none | A shape the node and its children are clipped to. |
| `style` | string | none | Name of a [style](#styles). |
| `animate` | array | none | [Animations](#animation). |
| `transition` | object | none | How the clip enters over the previous one. See [Transitions](#transitions). |
| `effects` | array | none | Up to 8 filter effects, applied in order. See [Effects](#effects-blend-and-backdrop). |
| `blend` | string | `"normal"` | How the node combines with what is below it. |
| `backdrop` | object | none | Blurs what is behind a shape. `rect`, `ellipse`, `path` and `stack` only. |
| `mask` | object | none | Nodes whose alpha or luminance decides where the node shows. See [Masks](#masks). |
| `motion` | object | none | Places the node along a path. See [Motion paths](#motion-paths). |

**Box.** `x` and `y` default to 0 and are relative to the parent's box (the
canvas for clips on a track). `w` and `h` default to the parent's size, except
that a component instance defaults to the component's `size`, text without
`w` is as wide as its widest line, text and captions without `h` are as tall
as their text, captions **must** have a `w` (`missing_box_width`), and a
`stack` without `w` or `h` takes the size of its content. Inside a stack the
stack decides a child's box; see [Auto layout](#auto-layout).

**Transform.** The transform is applied around `origin`, a fraction of the box
(default `{"x": 0.5, "y": 0.5}`, the center): the box is scaled, then rotated
about the origin, then moved by `translate`. A transform does not change
layout; text wraps in the untransformed box. Transforms of groups apply to
their children.

**Clip.** `{"type": "rect", "x", "y", "w", "h", "radius"}`,
`{"type": "ellipse", "x", "y", "w", "h"}` or `{"type": "path", "d"}`, in
pixels relative to the node's box. `x` and `y` default to 0 and `w`, `h` to the
box size. `d` is SVG path data and only valid for path clips.

**Shadow.** Shapes and text take
`{"dx": <px>, "dy": <px>, "blur": <px>, "color": <color>}`. The blur is a
Gaussian whose standard deviation is half of `blur`. Shadows scale with the
node's transform (a node scaled to 2x casts a shadow with twice the offset and
blur). A shadow is cast by what the node actually paints, so a fully
transparent fill casts no shadow.

**Stroke.** `{"color": <color>, "width": <px>}`, plus optional `cap`, `join`,
`dash`, `dash_offset` and `trim`; see [Stroke styling](#stroke-styling).

### Node types

| Type | Own fields |
| --- | --- |
| `rect` | `fill?`, `stroke?`, `radius?` (corner radius), `shadow?` |
| `ellipse` | `fill?`, `stroke?`, `shadow?`; the ellipse fills the box |
| `path` | `d` (SVG path data, box-relative pixels), `fill?`, `stroke?`, `shadow?` |
| `text` | see [Text](#text) |
| `captions` | see [Captions](#captions) |
| `image` | `src`, `fit?`, `radius?` |
| `video` | `src`, `fit?`, `trim?`, `speed?`, `volume?`, `muted?` |
| `audio` | `src`, `trim?`, `speed?`, `volume?`, `fade_in?`, `fade_out?` |
| `html` | `src`, `vars?`, `viewport?`, `transparent?`, `seek?`, `fit?`: a web page captured by headless Chrome; see [HTML layers](#html-layers) |
| `group` | `children` (nodes) |
| `repeat` | `count`, `offset?`, `delay?`, `children`: draws its children several times; see [Repeaters](#repeaters) |
| `stack` | `direction?`, `gap?`, `padding?`, `align?`, `justify?`, `wrap?`, `fill?`, `stroke?`, `radius?`, `shadow?`, `children`: lays its children out in a row or column; see [Auto layout](#auto-layout) |
| `component` | `use` (an alias from `components`), `vars?` (object) |
| `external` | `provider`, `params?`: reserved; rejected in version 1 (`unsupported_node`) |

A shape without `fill` and `stroke` draws nothing. Path data that does not
parse, or that has more than 10,000 segments, is `invalid_path_data`. Every
command letter counts as one segment, the first `M` and each `Z` included,
and so does every extra set of numbers repeating a command (`L 1 1 2 2` is
two). The same limit applies to path clips and motion paths.

## Time

A time field (`at`, `end`, a marker) is either a number of seconds or a
**time expression** string:

| Expression | Meaning |
| --- | --- |
| `"2.5"` | 2.5 seconds, like the number `2.5`. |
| `"intro.start"`, `"intro.end"` | Where the node `intro` starts or ends. |
| `"intro.at(75%)"` | 75 % of the way through `intro`. |
| `"@reveal"` | The marker `reveal`. |
| `"cap.word(\"shorter\").start"` | When the word `shorter` of the captions node `cap` starts (or `.end`). `cap.word("it", 2).start` picks the second occurrence. |

Any expression may end in ` + <seconds>` or ` - <seconds>`, with spaces around
the sign: `"intro.end - 0.5"`, `"@reveal + 0.2"`.

`dur` is always a plain number of seconds and above zero
(`non_positive_duration`); use `end` for anything anchored.

**Absolute and relative.** A plain number is relative to the parent: clips on
a track count from the start of the video, children of a group or component
from the start of that group. An expression names an absolute point of the
video, whatever the node's parent. Children must lie within their parent's
time (`child_outside_parent`).

**Markers** are named times declared in `markers`. A marker may itself be an
expression, as long as the anchors do not form a loop (`anchor_cycle`):

```json
{ "markers": { "cta": "cap.word(\"subscribe\").start - 0.3", "outro": 7.5 } }
```

Errors: `unresolved_anchor` (no such node), `unknown_marker`, `word_not_found`,
`ambiguous_word` (the word occurs more than once and no occurrence was given),
`invalid_time` (a malformed expression, or a time below 0 or above 1,000,000
seconds).

**Frames.** Every start, end and marker is snapped to the nearest frame
boundary (exact halves round up). A node is visible on the frames whose time
`t` satisfies `start <= t < end`, so a node must last at least one frame.
Animation times inside a node are not snapped.

### Example

Two full-screen scenes joined by a slide, and a card that appears at a marker
and wobbles into place:

```json title="docs/examples/timing.ff.json"
{
  "format": "fastframes",
  "version": 1,
  "canvas": { "width": 1080, "height": 1920, "fps": 30 },
  "assets": {
    "fonts": { "bold": { "src": "fonts/Pretendard-Bold.otf" } }
  },
  "markers": { "reveal": 2.5 },
  "tracks": [
    {
      "id": "scenes",
      "clips": [
        { "id": "intro", "type": "rect", "dur": 3, "fill": "#1e3a8a" },
        {
          "id": "outro", "type": "rect", "at": "intro.end - 0.5", "dur": 3, "fill": "#7c2d12",
          "transition": { "type": "slide", "dur": 0.5, "direction": "left" }
        }
      ]
    },
    {
      "id": "cards",
      "clips": [
        {
          "id": "card", "type": "group", "at": "@reveal", "end": "outro.end",
          "box": { "x": 140, "y": 760, "w": 800, "h": 400 },
          "animate": [
            {
              "prop": "transform.rotate",
              "keyframes": [
                { "t": 0, "value": -4 },
                { "t": 0.5, "value": 2, "ease": "out-quad" },
                { "t": 0.9, "value": 0, "ease": "in-out-sine" }
              ]
            }
          ],
          "children": [
            {
              "id": "card-bg", "type": "rect", "end": "card.end",
              "fill": "#ffffff", "radius": 32,
              "shadow": { "dx": 0, "dy": 16, "blur": 40, "color": "#00000066" }
            },
            {
              "id": "card-text", "type": "text", "at": 0.2, "end": "card.end",
              "box": { "x": 40, "y": 0, "w": 720, "h": 400 },
              "text": "Anchored to a marker", "font": "bold", "size": 64,
              "fill": "#101418", "align": "center", "valign": "middle"
            }
          ]
        }
      ]
    }
  ]
}
```

`outro` starts at 2.5 s and ends at 5.5 s; the card's children run from the
card's start (`"at": 0.2` means 0.2 s after the card starts) to its end.

## Animation

`animate` is a list of animations. A **tween** goes from one value to another:

```json
{ "prop": "opacity", "from": 0, "to": 1, "at": 0.2, "dur": 0.4, "ease": "out-cubic" }
```

- `from` is optional and defaults to the property's static value.
- `at` is when the tween starts, relative to the node: seconds from the start
  (`0.2`), `"start + 0.2"`, or `"end - 0.5"` (half a second before the node
  ends). Default 0.
- `dur` is above zero; the tween must fit inside the node (half a frame of
  slack is allowed at the end, for nodes whose end was snapped).

A **keyframe** animation lists values at times from the node start:

```json
{
  "prop": "transform.scale",
  "keyframes": [
    { "t": 0, "value": 0.8 },
    { "t": 0.3, "value": 1.05, "ease": "out-quad" },
    { "t": 0.5, "value": 1, "ease": "in-out-sine" }
  ]
}
```

A keyframe's `ease` shapes the segment that arrives at it. Times must not go
backwards (`invalid_keyframes`).

A **wiggle** shakes a numeric property around its value (see
[Wiggle](#wiggle) below).

**Animatable properties** (a closed list; anything else is a schema error):

| `prop` | Nodes |
| --- | --- |
| `opacity`, `box.x`, `box.y`, `box.w`, `box.h` | all |
| `transform.translate.x`, `transform.translate.y`, `transform.rotate` | all |
| `transform.scale`, `transform.scale.x`, `transform.scale.y` | all |
| `fill` | `rect`, `ellipse`, `path`, `stack` with a solid (or no) fill; `text`, `captions` |
| `size` | `text`, `captions` |
| `radius` | `rect`, `image`, `stack` |
| `clip.x`, `clip.y`, `clip.w`, `clip.h` | nodes with a `rect` or `ellipse` clip |
| `clip.radius` | nodes with a `rect` clip |
| `shadow.dx`, `shadow.dy`, `shadow.blur`, `shadow.color` | nodes with a `shadow` |
| `backdrop.blur`, `backdrop.brightness`, `backdrop.saturate` | nodes with a `backdrop` |
| `effects.<i>.<field>` | nodes whose effect `i` (0 to 7) has that field: `radius`, `amount`, `deg`, `dx`, `dy`, `blur` or `color` |
| `stroke.width`, `stroke.color` | nodes with a `stroke` (shapes, stacks, text, captions) |
| `stroke.dash_offset`, `stroke.trim.start`, `stroke.trim.end`, `stroke.trim.offset` | `rect`, `ellipse`, `path` and `stack` with a `stroke` |
| `motion.progress` | nodes with a `motion` |
| `offset.x`, `offset.y`, `offset.rotate`, `offset.scale`, `offset.opacity` | `repeat` |
| `gap` | `stack` |

Effect, backdrop, trim, motion, repeat offset and gap values must stay in the
field's range in `from`, `to` and keyframes (`invalid_value`); a spring or
`back` easing that overshoots the range is clamped to it while rendering. An animated stroke
width below zero draws as zero.

Animating a property the node does not have is `invalid_anim_prop`. Colors
interpolate per channel in sRGB.

**Several animations of one property.** The value comes from the last
tween or keyframe animation in the list that has started; before any has
started, it is the first animation's first value. An animated property
replaces the static value. After its last key an animation holds its final
value. Wiggles are then added on top (see below).

### Looping animations

A tween or a keyframe animation can play more than once:

```json
{ "prop": "transform.scale", "from": 1, "to": 1.15, "dur": 0.4, "repeat": "forever", "yoyo": true }
```

| Field | Default | Meaning |
| --- | --- | --- |
| `repeat` | none | How many times to play **again** after the first play: `2` plays three times. An integer from 0 to 10,000, or `"forever"` to keep playing until the node ends. |
| `yoyo` | `false` | Play every second time backwards, so the value swings back and forth instead of jumping back to the start. |

One play lasts from the animation's first key to its last: `at` to
`at + dur` for a tween, the first to the last keyframe for a keyframe
animation. Plays follow each other without a gap. Before the first key the
first value holds, as without `repeat`. After the last play the value stays
where that play ended: on the last value, or on the first value when the
last play ran backwards. Easings run backwards with their play. The keys
themselves must still lie inside the node; only the repetitions run past
them. A `repeat` above 10,000 is `invalid_value`; repeating an animation
whose keys all sit at one time (a single keyframe, for example) is
`invalid_repeat`. `yoyo` without `repeat` changes nothing.

### Easing

`ease` is one of:

- `linear` (the default);
- `in-`, `out-` or `in-out-` followed by `quad`, `cubic`, `quart`, `quint`,
  `sine`, `expo`, `circ` or `back` (for example `out-cubic`, `in-out-back`);
  the `back` curves overshoot slightly;
- `cubic-bezier(x1, y1, x2, y2)`, as in CSS, with `x1` and `x2` within 0..1;
- `steps(n)`, `n` from 1 to 10,000: jumps at the end of each of `n` equal steps;
- `spring`, or `{"type": "spring", "stiffness": 170, "damping": 26, "mass": 1}`
  (those are the defaults; all three must be above zero).

**The spring** describes a weight on a spring, released at the start value and
pulled toward the end value. Depending on the parameters it either glides in
(high damping) or overshoots and settles with a few decaying wobbles (low
damping). fastframes computes that motion up to the moment the wobble stays
within 0.1 % of the end value for good, and stretches exactly that span over
the animation's `dur`. So a spring animation always lasts `dur` and ends
exactly on its `to` value; the parameters change the shape of the motion, not
its length.

### Wiggle

A wiggle adds a smooth random shake to a numeric property, around whatever
value the property has (its static value and its tweens and keyframes). A
title shaking by up to ±3° for its whole life:

```json
{ "prop": "transform.rotate", "wiggle": { "amp": 3, "freq": 4 } }
```

| Field | Default | Meaning |
| --- | --- | --- |
| `wiggle.amp` | required | The largest distance from the value, in the property's own units: pixels for `box.*` and `transform.translate.*`, degrees for `transform.rotate`, plain numbers for scales, opacity and the like. Above 0 and at most 1,000,000. |
| `wiggle.freq` | required | Wiggles per second, above 0 and at most 60. |
| `wiggle.seed` | 0 | An integer from 0 to 4,294,967,295 that picks the shape of the shake. The same seed always gives the same motion; two seeds give unrelated ones. |
| `at` | 0 | When the shake starts, in the same forms as a tween's `at`. |
| `dur` | until the node ends | Seconds above 0. Like a tween, the wiggle must fit inside the node. |
| `fade` | `1 / freq`, at most half of `dur` | Seconds over which the shake grows at its start and dies down at its end; at most half of `dur`. `0` starts and stops at once. |

With `tau` the seconds since the wiggle started, the property's value is

```
value + amp * n(tau * freq) * env(tau)       while the wiggle runs
env(tau) = smoothstep(tau / fade) * smoothstep((dur - tau) / fade)
```

where `smoothstep(x)` is `3x² - 2x³` of `x` clamped to 0..1 (and `env` is 1
when `fade` is 0). `n` is one-dimensional gradient noise in -1..1: it passes
through 0 at every whole number of wiggles and swings smoothly to a random
height in between. So the value starts exactly at the property's value, stays
within `amp` of it, averages out to it over time and is back on it exactly
when the wiggle ends; outside its span a wiggle adds nothing. With `fade: 0`
the shake stops at once, a jump of at most `amp`.

Several wiggles of one property add up, and a wiggle adds to a tween or
keyframe animation of the same property rather than replacing it. The sum is
clamped to the property's range, as an overshooting easing is. A wiggle
needs the property to be set on the node or animated by a tween or keyframes
on the same node; defaults such as opacity 1, rotate 0 and scale 1 count.
Otherwise, for example for `box.h` of text that takes its height from its
lines, or `transform.scale` when the scale differs between x and y, it is
`invalid_anim_prop`.
Colors cannot wiggle (`invalid_anim_prop`). An entry with a `wiggle` is read
as a wiggle: a `from`, `to`, `keyframes`, `ease`, `repeat` or `yoyo` next to
it is `unknown_field` on that field, and a `wiggle` without `amp` or `freq` is
`missing_field`. `amp`, `freq` and `fade` out of range are `invalid_value`;
a wiggle that starts after the node ends is reported at its `at`, one that
runs past the end at its `dur`. Give two wiggling properties different seeds so
they do not shake in step. Inside a [repeat](#repeaters) with a `delay`, each
copy shakes on its own clock, so the copies are out of step.

The noise is computed with fixed integer hashing and 64-bit arithmetic, so it
is identical on every machine and stays precise late in long videos. Because
it passes through the value at every whole wiggle, a `freq` above half the
frame rate is caught too rarely by the frames and freezes or flickers; the
lint warns about it (`wiggle_aliases`).

## Transitions

A clip on a track may enter over the clip before it:

```json
{ "id": "b", "type": "video", "src": "b.mp4", "at": "a.end - 0.5", "dur": 4,
  "transition": { "type": "crossfade", "dur": 0.5 } }
```

- The transition belongs to the **incoming** clip.
- The incoming clip must start before the previous clip on the track ends, and
  the overlap must equal `dur` exactly (after snapping to frames);
  otherwise `transition_overlap_mismatch`. Overlapping clips without a
  transition are `clip_overlap`.
- Two transitions on a track may not run at the same time: a clip's outgoing
  transition (the next clip's) may start only when its incoming one has
  ended, so a clip must last at least as long as its two transitions
  together (`overlapping_transitions`).
- Only clips directly on a track can have a transition
  (`transition_not_top_level`).
- `type` is `crossfade`, `slide` or `wipe`. Progress follows `in-out-cubic`.
- `direction` (`left`, `right`, `up`, `down`) is the **direction of motion**:
  a `slide` to the `left` moves the old clip out to the left while the new one
  comes in from the right; a `wipe` to the `right` reveals the new clip from
  the left edge toward the right. Defaults: `slide` goes `left`, `wipe` goes
  `right`. A crossfade has no direction.

While a transition runs, all clips of its track are drawn into one layer
first. During that time a `backdrop` on that track sees nothing below the
track and a `blend` mode has nothing to blend with; put glass and blended
nodes on another track. The lint warns about it (`blend_in_transition`).

## Text

```json
{
  "id": "title", "type": "text", "dur": 3,
  "box": { "x": 64, "y": 300, "w": 720 },
  "text": "한강에서 보내는 여름 밤", "font": "bold", "size": 100,
  "fill": "#ffffff", "line_height": 1.18,
  "background": { "fill": "#101418", "padding": 20, "radius": 16, "mode": "line" }
}
```

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `text` | string | | The text; `\n` starts a new line. Give `text` or `spans`, not both. |
| `spans` | array of spans | | Styled pieces of text; see [Rich text](#rich-text). |
| `font` | name or array of names | | A name from `assets.fonts` (`unknown_font` otherwise), or a list of names: the first is the main font, the rest are its fallbacks. |
| `fallback` | array of names | `[]` | More declared fonts, tried in order for characters the first font lacks. Not allowed together with a `font` list (`font_fallback_conflict`). |
| `size` | px | | Font size, above zero. |
| `fill` | color | `#ffffff` | Text color (solid colors only). |
| `align` | `left`, `center`, `right` | `left` | Horizontal alignment of each line in the box. |
| `valign` | `top`, `middle`, `bottom` | `top` | Vertical placement in the box when `box.h` is given. |
| `line_height` | multiplier | `1.2` | Line spacing as a multiple of `size`. |
| `letter_spacing` | px | `0` | Extra space after each character, from minus half the `size` to 10 times it (the size as written: neither `shrink` nor an animated `size` changes the range). Turns off the `liga` and `clig` ligatures. |
| `ligatures` | bool | `true` | `false` turns off the font's `liga`, `clig`, `dlig` and `calt` features, so characters are never joined into one glyph. |
| `break` | `word`, `char` | `word` | Where lines may break. |
| `underline` | bool | `false` | Underline the text. |
| `strike` | bool | `false` | Strike the text through. |
| `highlight` | color | none | A rectangle of this color behind each line of the text. |
| `text_transform` | `none`, `uppercase`, `lowercase`, `capitalize` | `none` | Changes letter case before layout. |
| `direction` | `auto`, `ltr`, `rtl` | `auto` | The paragraph direction for bidirectional text: `auto` takes it from the first letter with a strong direction in each paragraph (left to right when there is none). See [Complex scripts and bidirectional text](#complex-scripts-and-bidirectional-text). |
| `overflow` | `error`, `shrink`, `visible` | `error` | What happens when the text does not fit. |
| `min_size` | px | `size / 2` | The smallest size `shrink` may use. |
| `stroke` | stroke | none | An outline; takes `cap` and `join`, not dashes or trims ([Stroke styling](#stroke-styling)). |
| `shadow` | shadow | none | A drop shadow. |
| `background` | object | none | A plate behind the text: `fill` (a fill), `padding` (px, default 0), `radius` (px, default 0), `mode` (`block` or `line`, default `block`). |
| `stagger` | object | none | Per-character, word or line entrance animation (text only). |

**Layout.** Text wraps inside `box.w`. Without `box.w` it does not wrap
(only `\n` starts a new line) and its box is as wide as its widest line;
`align` then places shorter lines within that width. Such text cannot shrink
to fit, so `overflow: "shrink"` without `box.w` is the error
`shrink_needs_width`, unless a column stack with `align: "stretch"` gives the
text its width (see [Auto layout](#auto-layout)). With `break: "word"` a line may only
break after whitespace or a hyphen, so runs of Hangul, Kana or Han stay
together; `break: "char"` may break between any two characters where Unicode
allows it. A single word wider than the box is split between characters.
When the text still does not fit (taller than `box.h`, or a character wider
than the box), `overflow` decides:

- `error`: the error `text_overflow`, with a `fix` that sets `overflow` to `shrink`;
- `shrink`: the largest size from `min_size` to `size` (in 0.01 px steps) that
  fits is used and the warning `text_shrunk` says so; if even `min_size` does
  not fit, `text_overflow`;
- `visible`: the text is drawn past the box.

When `size` or `box.w` is animated, the text is laid out again at every
frame. `check` then tests every keyframe of `size`, `box.w` and `box.h` and,
between two keyframes (or a keyframe and an end of the node), every frame, or
48 evenly spaced frames when there are more; that is enough to follow an
overshooting ease. It reports `text_overflow` with `at` set to the first
tested frame that does not fit. When some frames were not tested, the report
says so under `skipped` (`"check": "text_overflow"`, with how many frames
were tested). An animated `box.h` is tested the same way under
`overflow: "error"`. A wiggle counts as an animation here (its start is
tested like a keyframe), and because it can peak between tested frames it is
taken at its full `amp` in the direction that fits worse: the text larger and
its box narrower and lower by the sum of the amplitudes running at that
frame. When the text fits without its wiggles, the report has no `at` and
the message names the span the wiggles run in instead.

**Fonts.** Fonts are OpenType or TrueType files declared in `assets.fonts`.
Nothing else is used: there are no system fonts and no implicit fallback. Each
character cluster uses the first font of `font` then `fallback` that has all
of its glyphs; a character no declared font has is `missing_glyph`, naming the
code points. Emoji therefore only work with a declared font that has them.
A font file that does not parse is `invalid_font` on the font; one that
parses but whose layout tables make shaping fail is `invalid_font` on the
text that uses it (also when found only while rendering a frame), never a
crash.

**Control characters.** `\n` breaks a line, and so do `\r\n` and a lone `\r`;
a tab is drawn as a space. Any other control character (U+0000 to U+001F,
U+007F to U+009F, for example the vertical tab some office software uses for
a soft line break) is `control_character`, naming the code points, because no
font draws it.

**Scripts.** Text in every horizontal script is shaped with the font's own
rules, including right-to-left scripts (Arabic, Hebrew) and scripts that join
or reorder letters (the Indic scripts, Thai, Khmer, Myanmar, Tibetan); see
[Complex scripts and bidirectional text](#complex-scripts-and-bidirectional-text).
The vertical scripts Mongolian and Phags-pa are rejected with
`unsupported_script` rather than drawn wrong.

**Plates.** `background` with `mode: "block"` draws one rectangle around all
lines; `mode: "line"` draws one per line, each as wide as its line. `padding`
grows the plates on every side.

**Paint order.** A text node paints its shadow, then its plates, then
highlights, underlines, the stroke, the fill and finally strikethrough lines.
The stroke is centred on the glyph outline and drawn under the fill, so only
its outer half shows. Underlines and strikethrough lines are part of the
shadow but are not stroked.

**Stagger.** `stagger` animates units of the text one after another:

```json
{
  "stagger": {
    "unit": "char", "each": 0.04,
    "animate": [
      { "prop": "opacity", "from": 0, "to": 1, "dur": 0.3 },
      { "prop": "transform.translate.y", "from": 36, "to": 0, "dur": 0.45, "ease": "out-cubic" }
    ]
  }
}
```

`unit` is `char` (a visible character), `word` (whitespace-separated) or
`line`. Unit `k` runs the animations `k * each` seconds after the node
starts, around its own center. Only `opacity` and `transform.*` may be
animated here; an omitted `from` is the neutral value (opacity 1, scale 1,
translate and rotate 0). Plates do not stagger. A stroked text whose units are
fading (opacity between 0 and 1) is composited one unit at a time, so that a
stroke does not show through its own fill: several hundred fading characters
with a stroke cost seconds per frame.

## Rich text

`spans` replaces `text` when parts of the text need their own look. The spans
are laid out as one paragraph: lines wrap across span boundaries. A
character cluster split between two spans (an emoji sequence such as a ZWJ
family, a flag or a skin tone, or a letter and its combining mark) stays one
piece when both spans use the same fonts and size: it is drawn in the look of
the span of its first character, and the warning `span_splits_ligature` says
so when the later span looks different. Across a change of font or size the
parts are shaped apart and show as separate pieces.

Shaping (kerning, ligatures, contextual forms) runs across span boundaries as
long as the font, the size and which ligatures are allowed (`ligatures`, and
whether there is `letter_spacing`) stay the same; color and decorations never
interrupt it. A glyph formed from characters of two spans (a ligature across
the boundary) takes the color, decorations and letter spacing of the span of
its first character. When that hides a different look of the later span, the
warning `span_splits_ligature` says so; set `ligatures: false` on the spans or
move the boundary. Some joins are required by the script and happen even with
`ligatures: false` (an Indic syllable, Arabic lam-alef in many fonts); for
those only moving the boundary helps.

```json
{
  "id": "promo", "type": "text", "dur": 3, "box": { "x": 64, "y": 300, "w": 900 },
  "font": "regular", "size": 64, "fill": "#ffffff",
  "spans": [
    { "text": "Big ", "font": "bold", "size": "1.5x", "fill": "#ffcc00" },
    { "text": "sale", "underline": true },
    { "text": " today only", "highlight": "#2060ff" }
  ]
}
```

| Span field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `text` | string | | The text of the span. |
| `fill` | color | the node's `fill` | Text color of the span. |
| `font` | name or array of names | the node's fonts | A name keeps the node's `fallback` list behind it; a list is used exactly. |
| `size` | px or `"<k>x"` | the node's `size` | A size in pixels, or a multiple of the node size such as `"1.5x"` (`invalid_value` otherwise). |
| `underline`, `strike` | bool | the node's | Decorations of the span. |
| `highlight` | color | the node's | A rectangle behind the span. |
| `letter_spacing` | px | the node's | Extra space after each character of the span, from minus half the span's size (as written) to 10 times it; the node's value, when the span inherits it, must be in that range too. |
| `ligatures` | bool | the node's | Whether the span's characters may be joined into ligatures. |

The node fields `underline`, `strike`, `highlight` and `letter_spacing` are
defaults that each span may override. A span without its own `fill` follows
the node fill, including an animated one. `stroke`, `shadow`, `background`,
alignment, line height and overflow belong to the whole node. A node with
neither `text` nor `spans` is `missing_field`; a node with both is
`text_and_spans`.

**Mixed sizes.** A line is as tall as `line_height` times its largest span
size, and all spans on a line share one baseline placed for the tallest
ascent. With `overflow: "shrink"` every span is scaled by the same factor, so
their proportions stay. `small_text` is judged on the smallest span.

**Decorations.** Underline position and thickness come from the font's `post`
table, strikethrough from its `OS/2` table; a font without them gets an
underline 0.1 em below the baseline and a strikethrough 0.3 em above it, each
1/18 em thick. Both use the span's color and its main font. A highlight covers,
on each line, the span's glyphs from the first to the end of the last, and
reaches from the ascender to the descender of the span's main font.
Decorations follow staggered units and the active caption word.

**Letter case.** `text_transform` is applied to each span before layout
(`capitalize` upper-cases the first letter of each word, also across spans).
For captions it is applied to each cue and its words, so word timing still
matches.

## Complex scripts and bidirectional text

Each run of text is shaped with its script and direction set explicitly, so
the font's rules apply: Arabic letters take their joining forms, Indic vowel
signs move before their consonants and conjuncts form, Thai marks stack on
their base. Runs are cut wherever the font, the size, the script or the
direction changes; spaces, digits and punctuation belong to the script of the
text before them. Spans that differ only in color or decorations are shaped
together, so nothing changes at their boundaries. Where a cut is real (another
font or size, or a change of `ligatures`), the shaper still sees the
neighbouring letters, so Arabic letters keep their joining forms on both
sides; but rules that replace letters on both sides of the cut with one form
cannot apply across it. For example, lam followed by alef takes its required
lam-alef shape only when both letters are in the same font and size.

```json
{
  "id": "hello", "type": "text", "dur": 3, "box": { "x": 64, "y": 300, "w": 900 },
  "font": ["arabic", "regular"], "size": 72, "align": "right",
  "text": "مرحبا fastframes 2026"
}
```

**Direction.** Text may mix left-to-right and right-to-left writing. Every
paragraph (text between line feeds) has a direction: `direction: "ltr"` or
`"rtl"` sets it, and `auto` takes the direction of the paragraph's first
letter that has one (left to right when there is none, for example only
digits). Within a paragraph the Unicode Bidirectional Algorithm decides which
pieces read right to left; numbers keep reading left to right inside Arabic or
Hebrew text. The explicit formatting characters work as defined there: the
isolates U+2066 to U+2069, the embeddings and overrides U+202A to U+202E and
the Arabic letter mark U+061C. They draw nothing, take no space and are not
counted as characters for `stagger` or as letters for `text_transform:
"capitalize"`. They, the marks U+200E and U+200F, the zero-width space U+200B,
the word joiner U+2060 and U+FEFF do not cut the text into separate shaping
runs, so letters on both sides of one keep joining, kerning and forming
ligatures (lam-alef included) as if it were not there; they take no letter
spacing either. Only where a control changes the direction of the text after
it (it opens an isolate, an embedding or an override) is the text cut there,
since the two sides are then laid out apart. A tab separates segments: it and
the spaces before it take the paragraph's direction, so the text on either side
of a tab is ordered on its own.

**Lines.** Lines are broken in reading (logical) order, and a line's width
does not depend on direction, so the same text breaks at the same places in
either direction. Each line is then put in display order on its own: in a
right-to-left paragraph the first word is on the right. Spaces at the end of
a line are left out of its width, as for left-to-right text.

**Alignment** is physical: `left`, `center` and `right` mean the same in both
directions, so right-to-left text usually wants `"align": "right"`.

**Logical order.** Stagger units (`char`, `word`), caption word timing and
everything that counts characters follow reading order, not screen position:
staggered Arabic or Hebrew appears from right to left, and the active caption
word is the spoken one. A grapheme cluster (an Indic syllable with its vowel
signs, a Thai letter with its marks) is one `char` unit.

**Letter spacing** is not added between two letters of a cursive script
(Arabic, Syriac, N'Ko, Mandaic, Adlam, Hanifi Rohingya, Manichaean, Psalter
Pahlavi, Sogdian, Old Uyghur) within one word, whether the font joins that
particular pair or not, nor between such a letter and a tatweel (U+0640, the
Arabic joining stroke), since spacing would pull joined letters apart. It is
still added around spaces, digits and letters of other scripts. When spacing
is left out this way, the warning `letter_spacing_in_cursive_script` says so.

Where the spacing goes on a line: invisible characters (the controls, marks
and zero-width characters listed under Direction) are left out, as if they
were not there; every other character but the line's last in reading order
adds its spacing to exactly one gap, so the drawn line is
exactly as wide as the measured one. Within a stretch of one direction, a gap
takes the spacing of the character that comes first in reading order (the
one on its left in left-to-right text, on its right in right-to-left text), as
in plain text. At a gap where the direction changes, the two characters on
either side are usually not neighbours in reading order; such a gap takes the
spacing of the character that ends, in reading order, the stretch on one side:
the stretch on its left when the stretch holding the line's last character
lies further right, otherwise the stretch on its right. For example, an Arabic
word between two English words in a left-to-right line is spaced like any
other word on both sides, and nothing is added inside it.

**Decorations and highlights** follow the glyphs on screen. A span whose text
crosses a change of direction can show as two or more pieces on one line, and
each piece gets its own underline, strikethrough and highlight.

**Fonts.** A script that needs the font's rules (Arabic, Syriac, N'Ko, the
Indic scripts, Sinhala, Myanmar, Khmer, Tibetan) shaped with a font whose
`GSUB` table has no entry for it is still drawn, without joining or
reordering, and reported with the warning `font_lacks_script`, naming the font
and the script and pointing at the `font` field to change (the span's, when
the span sets its own font). Digits and punctuation of such a script need no
rules and do not trigger it. Fallback picks fonts per character cluster by whether they
have the glyphs, not by their rules, so list the font made for the script
first for that text.

**Line breaks** follow the Unicode line breaking rules. Thai, Lao, Khmer and
Myanmar write words without spaces and need a dictionary to find word
boundaries, which fastframes does not have: their text breaks only at spaces
(or, when a single word is wider than the box, between characters).

## Emoji and color fonts

Emoji are drawn from declared fonts like any other character: list a color
font as a fallback. With a color emoji font declared next to the text font,

```json
{
  "assets": {
    "fonts": {
      "regular": { "src": "fonts/Pretendard-Regular.otf" },
      "emoji": { "src": "fonts/NotoColorEmoji-subset.ttf" }
    }
  }
}
```

a text node uses it for the characters the first font lacks:

```json
{
  "id": "launch", "type": "text", "dur": 3, "box": { "x": 64, "y": 300 },
  "text": "Launch day ✨🚀", "font": ["regular", "emoji"], "size": 72
}
```

([`examples/expressive-9x16`](../examples/expressive-9x16) has such a font:
a two-character subset of Noto Color Emoji.) Fallback works
per grapheme cluster, so a whole emoji sequence (a ZWJ family, a skin tone
modifier, a keycap or a flag) comes from one font and is one unit for
`stagger`. Variation selectors and joiners never force a font change on their
own.

Supported color formats, in order of preference when a font has several:

1. `COLR` version 1 (gradients, layers, clips and blend modes);
2. `COLR` version 0 (solid color layers);
3. `sbix` and `CBDT` bitmaps in PNG format.

Color fonts use their first palette. The special foreground color of `COLR`
is the text color of the span. Sweep gradients are approximated with 64
solid wedges. A bitmap glyph uses the smallest strike at least as large as the
glyph's size on screen, or the largest one, and is scaled with bilinear
filtering. Color glyphs are not stroked; their shadow follows their alpha.
A glyph that a font maps but cannot draw comes from the next font of the list
that can draw it; when no font can, the character is `missing_glyph`. That
covers a glyph with no outline, color layers or bitmap, and color data that is
refused:

- a `COLR` paint graph that expands to 16,384 paint operations or more (paints
  shared by several layers count at every use; a composite counts 10 because
  it paints through two offscreen layers, and so does a sweep gradient, which
  is drawn into a layer of its own), nests deeper than 64 levels, loops, or
  cannot be read. Most emoji glyphs use tens of operations, the most detailed
  flags of a full emoji font about 6,700;
- a `COLR` glyph that fills or clips with an outline of more than 36,000
  points (the largest outline of a full emoji font has about 14,700);
- a `COLR` gradient of more than 256 color stops (emoji fonts use fewer
  than 20). The drawing cost below does not count stops: a gradient near
  that limit fills about 5 times slower than one of two stops;
- a color glyph that would take too long to draw, or too much memory, at the
  largest size it is drawn at (see below). The drawing cost is estimated from
  the paint graph: for every outline filled, and again for every clip mask
  built from it, its points, the rows of pixels its edges cross, the line
  segments its curves are flattened into, how often its edges may cross each
  other, and the pixels it covers, weighted by the paint (a linear gradient 3
  times a solid color, a radial or sweep gradient 6 times); the pixels of
  every offscreen layer and clip mask; and for a bitmap, decoding its image
  (read from the PNG header, so a refused image is never decoded). One glyph
  may cost about half a second of drawing on a desktop computer and hold
  256 MB at once; every glyph of a full emoji font fits at 2,000 px with room
  to spare, but a very large or very elaborate emoji may be refused. The cost
  grows with the size, so a glyph refused at one size may be drawn smaller; a
  glyph whose cost alone, without its pixels, is over the limit is refused at
  any size. A glyph far larger than the canvas (zoomed in) is charged only for
  the outlines near the part of it the canvas can show, and since such a
  glyph costs less the more it is zoomed in, it is also checked at the
  smaller sizes down to where it fits the canvas. A glyph inside a node with
  effects (or a group with them) is drawn on a layer that may reach 750 px
  past each side of the canvas, and is checked on that larger surface;
- a bitmap that is not a valid PNG, cannot be decoded, or is larger than 2048
  pixels on a side, in any strike the text's sizes draw from (a font may
  hold its bitmaps at several sizes, and an animated `size` moves through
  them, as does `overflow: "shrink"` into a box whose width or height
  changes or that a stack gives it: such text is checked at every size from
  `min_size` up). Small images (up to 512 px on a side) are decoded while laying out;
  larger ones only once the whole document is within the budgets below, and
  text using a damaged one is then laid out again. Either way the glyph goes
  to the next font of the list for the whole animation, with the
  `color_glyph_fallback` warning; with no later font it is `missing_glyph`.
  (Text a stack gives its width is refused with `missing_glyph` for a large
  damaged image.) A frame never leaves a glyph out: drawing fails with
  `missing_glyph` should an image not decode all the same.

The `missing_glyph` message says which of these applies to each character:
too complex at any size, too complex at a given size, too large, or damaged.

Glyphs are checked at the largest size they are drawn at, which `check`
works out from the document alone: the text's size (after `shrink`; for an
animated `size`, the largest it reaches) times every scale on the way to the
canvas — the node's own `transform.scale`, those of its groups, stacks and
repeats (a repeat's last copy adds `offset.scale` once per copy), the scale
of stagger units and of the active word of captions — each at the largest
its value, keyframes (with the overshoot of their easing) and wiggle
amplitudes reach over the node's life. A rotation makes the glyph's box
larger: a fixed angle is checked at that angle, and an animated or wiggled
one (or a motion path that turns the node) at every angle. A font's glyph is
chosen once for the whole animation: when it is refused at the largest size,
the next font draws the character at every frame, and `check` warns with
`color_glyph_fallback`. The `missing_glyph` message names the size and what
makes it that large, such as "at 2400 px after its group "g"'s scale 1.6
and its group "g"'s rotation". Drawing checks each glyph again at the scale
and position of the frame (allowing 5% for the rounding between the two) and
fails with `missing_glyph`, naming the frame, should it be over a limit that
`check` did not see; a glyph is never left out or drawn with another font on
some frames only. Turns that cancel out, such as a group turned 10 degrees
holding text turned -10, count as none.

The color glyphs of one text node (or caption cue) are also bounded together,
at that largest size: every raster it draws in a frame adds to the node's
cost, which may reach about three times that of one glyph (twice as much with
a shadow, which draws the glyphs again). A glyph repeated at the same size
and sub-pixel position is drawn once when nothing scales, turns or moves the
glyphs apart, the layout does not change over time and the glyph is no
larger than the canvas (copies the canvas cuts reuse the whole raster);
otherwise each counts. A layout changes when the text's `size`, `box.w` or
`box.h` is animated or wiggled, or a stack gives it its width: re-wrapping
moves glyphs to other sub-pixel positions, so each color glyph of such text
counts as drawn on its own, also where drawing could share one. Each distinct bitmap image is decoded
once a frame, if the node's images fit in 64 MB decoded, else once per
glyph. A node over its budget is `missing_glyph`.

Last, the color glyphs that can be on screen at the same time are bounded per
frame: the cost of every text node, times its copies in repeats, summed over
the nodes whose times overlap (each copy of a repeat at its own times, later
by its `delay`), at the worst moment. Nodes count while they are on the
timeline, also when they are transparent or off the canvas. That may reach
about sixteen times the cost of one glyph at the limit, a few seconds of
drawing; above it, `check` and `render` fail with `color_glyphs_too_heavy`,
naming the time and the nodes that weigh most with their shares.

These are estimates, made to stay on the safe side, and they have limits:

- The per-glyph, per-node and per-frame budgets bound the drawing work of
  the layouts checked. A frame at the frame budget takes roughly 6 to 8
  seconds of processor time (about 1 ns per unit of cost).
- The cost per unit was measured on one desktop computer; a slower machine
  takes proportionally longer for the same accepted document.
- Text whose layout changes over time counts each color glyph on its own,
  also where the layouts it takes would share rasters (for example a width
  that wraps the line only at whole glyph advances), so such text may be
  refused although it would draw in time.
- Copies of a repeat and nodes on screen together are counted separately,
  even when drawing could reuse a raster from the frame cache.
- A turned glyph is charged for its bounding box at the widest angle, and a
  zoomed-in glyph that is also turned is charged as if every outline could be
  on the canvas, so such text may be refused although it would draw quickly.
- A zoomed-in glyph is charged for the boxes of the outlines near the canvas;
  thin shapes with large boxes count as if they filled them.

Regional indicator letters pair up from the start of a run of them in the
paragraph, also across spans (a pair split by a span boundary is drawn in the
style of the earlier span), and each pair is drawn on its own: a font's flag
for two letters is used only when the two form one pair.

While a `COLR` glyph is drawn, at most 16 offscreen layers and 16 clips are
open at once; each layer is only as large as what it paints (within its
clips). A deeper layer paints directly into the one below it (its blend
mode is lost), and a deeper clip is ignored (its paint is bounded by the outer
clips only). A bitmap glyph is drawn from the strike chosen for the laid-out
size, also when the node is scaled: scaling it up shows the strike's pixels
enlarged.

## Captions

A `captions` node shows timed cues with the text fields of `text` (all of
them except `text`, `spans` and `stagger`), plus `cues` and `active`. Cue and word
times are seconds **from the captions node's start**. A cue is visible while
`start <= t < end`; cues are in order and must not overlap (`invalid_cues`).
A cue that ends after the node gets the warning `cue_outside_node`.

`words` is optional. When given, its entries must be the whitespace-separated
words of the cue's `text`, in order and spelled the same, including
punctuation (`caption_words_mismatch`); each word lies inside its cue and
words do not overlap. `active` styles the word being spoken: `fill` (a
color) and `scale` (above zero; the word is scaled around its center, without
moving its neighbours). `cues` may also be `{"src": "<file>.json"}`, a file
holding the same array.

Words can be [anchors](#time) for other nodes. Here the headline appears on
the word "then":

```json title="docs/examples/captions.ff.json"
{
  "format": "fastframes",
  "version": 1,
  "canvas": { "width": 1080, "height": 1920, "fps": 30, "background": "#0b1020" },
  "assets": {
    "fonts": { "bold": { "src": "fonts/Pretendard-Bold.otf" } }
  },
  "inputs": {
    "headline": { "type": "text", "default": "Edit less, say more" },
    "accent": { "type": "color", "default": "#ffd23f", "brand": true }
  },
  "tokens": { "ink": "#0b1020", "paper": "#ffffff" },
  "styles": {
    "caption": { "font": "bold", "size": 64, "fill": "$tokens.paper", "align": "center" }
  },
  "tracks": [
    {
      "id": "subtitles",
      "clips": [
        {
          "id": "cap", "type": "captions", "style": "caption", "dur": 4,
          "box": { "x": 90, "y": 1300, "w": 900 },
          "active": { "fill": "$accent" },
          "cues": [
            {
              "text": "Make it short", "start": 0, "end": 1.6,
              "words": [
                { "text": "Make", "start": 0, "end": 0.4 },
                { "text": "it", "start": 0.4, "end": 0.7 },
                { "text": "short", "start": 0.7, "end": 1.6 }
              ]
            },
            {
              "text": "then make it shorter", "start": 1.8, "end": 3.8,
              "words": [
                { "text": "then", "start": 1.8, "end": 2.2 },
                { "text": "make", "start": 2.2, "end": 2.6 },
                { "text": "it", "start": 2.6, "end": 2.9 },
                { "text": "shorter", "start": 2.9, "end": 3.8 }
              ]
            }
          ]
        }
      ]
    },
    {
      "id": "headline",
      "clips": [
        {
          "id": "headline", "type": "text",
          "at": "cap.word(\"then\").start", "end": "cap.end",
          "box": { "x": 90, "y": 700, "w": 900 },
          "text": "$headline", "font": "bold", "size": 88, "fill": "$tokens.ink",
          "align": "center",
          "background": { "fill": "$accent", "padding": 24, "radius": 16 }
        }
      ]
    }
  ]
}
```

Word matching in anchors is exact: `cap.word("Make")` and `cap.word("make")`
are different words.

## Images, video and audio

**Images** (`image`): PNG, JPEG, WebP or SVG (see [SVG images](#svg-images)).
`fit` places the image in the box:
`cover` (default; fills the box, cropping), `contain` (fits inside,
letterboxed) or `fill` (stretched). `radius` rounds the corners.

**Video** (`video`) shows the frames of a video file and, unless `muted`, mixes
in its sound. **Audio** (`audio`) only plays sound.

| Field | Default | Meaning |
| --- | --- | --- |
| `trim` | whole file | `{"in": <s>, "out": <s>}`: the part of the source to use, in source seconds. |
| `speed` | `1` | Playback speed, from 0.01 to 100. |
| `volume` | `1` | Gain, zero or more. |
| `muted` | `false` | Video only: drop the clip's sound. |
| `fade_in`, `fade_out` | `0` | Audio only: fade lengths in seconds; together at most the clip length. |
| `fit` | `cover` | Video only: as for images. |

At scene time `t` a clip shows the source at `trim.in + (t - start) * speed`.
Without `dur` and `end`, a clip lasts `(trim.out - trim.in) / speed`, where
`trim.out` defaults to the length of the stream; the length is read with
ffprobe (`missing_duration` when it cannot be known). `trim` outside the source
is `trim_out_of_range`. A video clip that needs more source than there is is
`video_too_short`; an audio clip that does gets the warning
`audio_shorter_than_clip` and is silent for the rest. The lengths are those of
the stream the node uses: a file whose picture ends before its sound has a
shorter video than audio.

Stream lengths come from ffprobe: a stream's own duration, else its frame
count divided by its rate, else the container's duration. Containers that do
not report per-stream durations (Matroska, for example) are therefore checked
against the container length, so a video stream that is shorter than its file
is only found during `render`, which then stops with `video_too_short`.

Video is decoded with FFmpeg. A video stream that reports more than 1000
frames per second (usually a timebase standing in for a missing rate) is
refused as `invalid_media`. To start reading in the middle of a file, the
decoder seeks through the container's index to a keyframe before the wanted
frame and decodes forward; a container without an index (MPEG-TS, for
example) is decoded from its start. Either way the frames are exactly those
of a sequential decode. Images and video frames are scaled with a bilinear filter.

### SVG images

An `image` whose `src` ends in `.svg` (in any letter case) is read as an SVG
document instead of being decoded into pixels:

```json
{
  "id": "logo", "type": "image", "src": "logo.svg", "dur": 3,
  "box": { "x": 440, "y": 200, "w": 200, "h": 200 }, "fit": "contain",
  "animate": [{ "prop": "transform.scale", "from": 0.5, "to": 2, "dur": 3, "ease": "out-cubic" }]
}
```

The logo stays sharp while it grows to twice its box. Its intrinsic size is the
root `width` and `height`, or the `viewBox` size when those are missing, and
`fit` uses that aspect ratio exactly as for raster images. `radius` rounds
the corners of the area that shows the picture, and anything the SVG draws
outside that area is cut off.

The SVG is rasterized again for every frame at the node's final on-screen
transform, so scaling it up (with `transform.scale`, an animation or a big
box) keeps edges sharp instead of magnifying pixels. Frames where nothing
about the node changes reuse the previous rasterization, so a still SVG costs
about as much as a raster image.

Only the file itself is used. These parts of an SVG are not drawn, and
`check` warns about each kind it finds:

| Content | Warning |
| --- | --- |
| `<script>` elements and `on…` event attributes (never run) | `svg_script_ignored` |
| `<animate>`, `<animateMotion>`, `<animateTransform>`, `<animateColor>`, `<set>` (the static state is drawn) | `svg_animation_ignored` |
| References to other files or web addresses: `href` / `xlink:href` values that are not `#id` or `data:` URLs, `url(...)` in attributes, `style` and `<style>` that is not `url(#id)`, and CSS `@import` | `svg_external_reference_ignored` |
| `<image>` elements (embedded or linked raster pictures) | `svg_image_ignored` |
| `<text>` elements (convert text to outlines in your editor, or use a `text` node) | `svg_text_unsupported` |

A file that cannot be read as an SVG (not well-formed XML, not an `<svg>`
root, or a zero or negative `width`/`height`) is the error `svg_invalid`, as
is a gzip-compressed file named `.svg`. Compressed `.svgz` files are not
supported: such a source is treated as a raster image and refused as
`invalid_media`. The rest of static SVG is drawn: paths and basic shapes,
fills and strokes, linear and radial gradients, patterns, `<use>` within the
file, clip paths, masks, opacity, CSS `<style>` rules and filters.

## Groups and components

A `group` holds `children`. Children are positioned in the group's box and
timed from the group's start, and inherit its transform, opacity and clip. A
group with an opacity below 1 is composited as one layer, so overlapping
children do not show through each other. Groups nest up to 32 levels
(`nesting_too_deep`); a file nested past the 128 levels of JSON the parser
reads gets the same code.

A **component** is a group stored in its own file and used through an alias:

```json
{
  "components": { "badge": { "ref": "cta-badge@1" } },
  "tracks": [
    {
      "id": "graphics",
      "clips": [
        {
          "id": "cta", "type": "component", "use": "badge", "at": 5, "dur": 3,
          "box": { "x": 260, "y": 1050 },
          "vars": { "label": "Subscribe", "font": "bold" }
        }
      ]
    }
  ]
}
```

The reference `<name>@<revision>` is loaded from
`components/<name>@<revision>.ffc.json` next to the document; names starting
with `std/` come from the components built into fastframes. A missing file is
`component_not_found`, an alias that is not declared `unknown_component`.

A component file:

| Field | Meaning |
| --- | --- |
| `format`, `version` | `"fastframes-component"`, `1`. |
| `name`, `revision` | Must match the reference. |
| `params` | Parameter declarations, written like [inputs](#inputs). |
| `size` | `{"w", "h"}`: the default box size of an instance. |
| `nodes` | The nodes, in the instance's coordinates and time. |

See [`examples/short-9x16/components/cta-badge@1.ffc.json`](../examples/short-9x16/components/cta-badge@1.ffc.json)
for a complete one.

- An instance's `vars` supply the params, checked against their declarations
  (`unknown_param`, `missing_param`, `invalid_param`). Inside the component,
  `"$<param>"` binds a param exactly as `"$<input>"` binds an input, and
  `"$tokens.<name>"` reads the document's tokens.
- The nodes of an instance get the ids `<instance id>/<node id>` (for example
  `cta/label`); those are the ids diagnostics and `inspect` show.
- Inside a component, time expressions name the component's own nodes by their
  short ids, and `self.start` / `self.end` refer to the instance. A typical
  component node lasts as long as its instance: `"end": "self.end"`.
- Components may contain components, up to 15 levels; a component that
  contains itself is `component_cycle`. A component file has no `components`
  table of its own: the `use` of a component node inside a component is
  looked up in the consuming document's `components`, so the document must
  declare that alias too (`unknown_component` otherwise).
- Styles do not reach into components.

**Built-in: `std/lower-third@1`.** A 960 x 220 name plate: a translucent dark
plate with an accent bar, a title and a subtitle, sliding in.

| Param | Type | Default |
| --- | --- | --- |
| `title` | text | required |
| `subtitle` | text | `""` |
| `accent` | color | `#ffcc00` |
| `font` | text (a font name from `assets.fonts`) | required |

## Effects, blend and backdrop

Every visual node (not `audio`, where these fields are
`field_not_applicable`) can be filtered, blended and, for shapes, placed over
a blurred copy of what is behind it:

```json
{
  "id": "card", "type": "rect", "dur": 3,
  "box": { "x": 140, "y": 600, "w": 800, "h": 500 }, "radius": 48,
  "fill": "#ffffff24",
  "backdrop": { "blur": 24, "saturate": 1.4 },
  "effects": [
    { "type": "drop_shadow", "dx": 0, "dy": 24, "blur": 60, "color": "#00000080" }
  ],
  "blend": "normal"
}
```

**Effects.** `effects` is a list of at most 8 objects, each with a `type`.
They apply in order to everything the node draws (for a group, to all of its
children together), so `[blur, grayscale]` and `[grayscale, blur]` are both
possible. Lengths are in the node's own pixels and scale with its transform,
like `shadow`.

| `type` | Fields | Range | Neutral value |
| --- | --- | --- | --- |
| `blur` | `radius` | 0 to 250 | 0 |
| `brightness` | `amount` | 0 to 10 | 1 |
| `contrast` | `amount` | 0 to 10 | 1 |
| `saturate` | `amount` | 0 to 10 | 1 |
| `grayscale` | `amount` | 0 to 1 | 0 |
| `invert` | `amount` | 0 to 1 | 0 |
| `sepia` | `amount` | 0 to 1 | 0 |
| `hue_rotate` | `deg` | -1000000 to 1000000 | 0 |
| `drop_shadow` | `dx`, `dy`, `blur`, `color` | `dx`, `dy` -1000000 to 1000000; `blur` 0 to 250 | |

Every field is required; a value outside its range is `invalid_value`, for
static values and animated ones alike.

- `blur` is a Gaussian whose standard deviation is `radius` pixels (as CSS
  `blur()`), approximated by three box blurs; it spreads the node's pixels
  about three times that far (a `radius` of 250 on an unscaled node reaches
  about 750 px). Blurs above 32 device pixels run at a reduced resolution,
  which keeps their cost bounded and their falloff smooth.
- `drop_shadow` draws a copy of the node's alpha in `color`, moved by
  `dx`, `dy` and blurred with a standard deviation of half of `blur` (the
  same rule as `shadow`), under the node. Unlike `shadow`, it follows the
  result of the effects before it.
- The color effects are the matrices of the CSS Filter Effects
  specification, applied to sRGB values (not linear light): `brightness`
  multiplies each channel; `contrast` scales the distance from mid-grey;
  `saturate`, `grayscale`, `sepia` and `hue_rotate` mix the channels with
  the usual luminance weights; `invert` moves each channel toward
  `1 - value`. Each result is clamped to the 0 to 1 range before the next
  effect. Effects never change alpha, so transparent pixels stay
  transparent.

**Blend.** `blend` is one of `normal`, `multiply`, `screen`, `overlay`,
`darken`, `lighten`, `color-dodge`, `color-burn`, `hard-light`,
`soft-light`, `difference`, `exclusion`, `hue`, `saturation`, `color`,
`luminosity` or `plus` (written with hyphens, as in CSS). The node is
combined with what is already drawn below it in its group or on the canvas,
using premultiplied sRGB colors.

**Backdrop.** `backdrop` is `{"blur": <px>, "brightness"?: 1, "saturate"?: 1}`
with `blur` from 0 to 250 and the other two from 0 to 10. Before the shape is
drawn, what is already drawn under its outline (rounded corners included) is
blurred, adjusted (brightness first, then saturation) and put back, clipped
to the outline, the node's `clip` and scaled by its opacity. The shape's own
fill then goes on top, so a translucent `fill` gives frosted glass. Only
`rect`, `ellipse`, `path` and `stack` (under its background) take a backdrop
(`backdrop_needs_shape`). Inside
a group that is drawn as one layer (because of its opacity, effects or blend),
the backdrop sees only what that group has drawn so far. The blur uses only
the pixels inside the shape's bounding box on the canvas and repeats the edge
pixels of that box past it, as browsers bound `backdrop-filter`: nothing
outside the glass is blurred in, so an opaque backdrop stays opaque up to the
glass's edges, while transparent parts inside the box stay transparent and
blur with the rest. The box is rounded out to whole pixels, so up to one
pixel of what lies just past the glass's edge can be blurred in. A `mask`
does not cut the node's `backdrop`; clip the node instead. Effects and
backdrops are recomputed every frame even when nothing moves; each copy of a
repeat with effects is a layer of its own.

**Order.** A node is drawn as: its content (with its own `shadow`), then the
`effects` in order, then its [`mask`](#masks), then its `clip`, then it is
combined with `opacity` and `blend` into what is below. The `backdrop` is
drawn before all of that. A node with effects, a mask or a blend mode other
than `normal` is drawn into a layer of its own first, as is a group with an
opacity below 1, which is also what isolates the children of a group: a group
with `blend: "normal"`, no effects, no mask and opacity 1 is not a layer, and
its children blend with what is below the group.

Effects make a node draw outside its box; the extra area is not part of its
`box` for layout or lint. A layer holds what the node draws up to 750 px past
the canvas on each side, however deeply groups with effects nest; content
further out does not reach the canvas through a blur. When a blur reaches
more than 10% further than that and the node has content out there, `check`
warns with `effects_cut_off`. The bound applies to each layer, so in a blurred
group inside another blurred group the inner blur already ends 750 px past
the canvas, and the outer one then fades that toward the canvas edges: light
near the edges is lower than one combined blur would give.

## Masks

A `mask` decides, pixel by pixel, how much of a node shows. It holds nodes of
its own, drawn the way children are drawn, whose result becomes the node's
coverage instead of reaching the canvas:

```json
{
  "id": "photo", "type": "image", "src": "photo.jpg", "dur": 4,
  "box": { "x": 140, "y": 400, "w": 800, "h": 800 },
  "mask": {
    "type": "alpha",
    "nodes": [
      { "id": "hole", "type": "ellipse", "dur": 4, "fill": "#ffffff",
        "animate": [{ "prop": "transform.scale", "from": 0, "to": 1, "dur": 0.6, "ease": "out-cubic" }] }
    ]
  }
}
```

| Field | Default | Meaning |
| --- | --- | --- |
| `type` | | `alpha`: the coverage is the alpha of what the mask nodes draw. `luminance`: it is their brightness (0.2126 R + 0.7152 G + 0.0722 B of the sRGB color) times their alpha. |
| `invert` | `false` | Use 1 minus the coverage, so the mask cuts a hole instead. |
| `nodes` | | The mask's nodes; may be empty. |

- Mask nodes are laid out in the masked node's **box space**: `box.x` and
  `box.y` of 0 are its top-left corner, sizes default to its box, and the
  masked node's transform (and its parents') applies to them, so the mask
  moves, scales and turns with the node.
- Their times work like a group's children: `at` is relative to the masked
  node's start (an anchor such as `"title.end"` still names that absolute
  time), they must lie within the masked node (`child_outside_parent`), they
  need `dur` or `end`, and they may be animated.
- Their ids are unique across the whole document like every other id;
  overrides, styles and edit commands reach them by id. Like `children`,
  `mask` itself holds nodes, so a style may not supply it and an override
  may not set it (`override_forbidden_path`); change the fields of the nodes
  inside it by their ids instead.
- Where no mask node draws, the coverage is 0: the node is hidden there (shown,
  with `invert`). A mask with no nodes hides the node entirely.
- Any visual node type may be in a mask, including groups, text, images and
  video (a video in a mask is decoded for its pictures; its sound is not
  played). `audio` is not allowed (`invalid_mask_node`). Mask nodes may have
  masks of their own, up to 4 levels deep (`mask_depth`).
- The mask is applied after `effects` and before `clip`, `opacity` and
  `blend` (see [Order](#effects-blend-and-backdrop)), so a drop shadow
  outside the mask is masked away too. A masked node is drawn through a
  layer of its own.
- Mask nodes do not appear in `inspect --layout` boxes or the design lint:
  they draw nothing themselves.

## Stroke styling

Strokes on `rect`, `ellipse`, `path` and `stack` take these optional fields
besides `color` and `width`:

| Field | Default | Meaning |
| --- | --- | --- |
| `cap` | `"butt"` | Ends of open lines and dashes: `butt`, `round` or `square`. |
| `join` | `"miter"` | Corners: `miter` (with a miter limit of 4), `round` or `bevel`. |
| `dash` | none | Dash and gap lengths in pixels, alternating: 1 to 16 numbers, none negative, adding up to more than 0 (`invalid_dash`). An odd list is repeated once, as in SVG, so `[10]` means 10 on, 10 off. |
| `dash_offset` | `0` | Starts the dash pattern this many pixels into it. |
| `trim` | none | `{"start"?: 0, "end"?: 1, "offset"?: 0}`: only the part of the stroke from `start` to `end` is drawn, as fractions (0 to 1) of its length. |

```json
{
  "id": "underline", "type": "path", "dur": 2, "d": "M0 0 L600 0",
  "box": { "x": 240, "y": 980 },
  "stroke": { "color": "#ffffff", "width": 8, "cap": "round", "trim": { "end": 0 } },
  "animate": [{ "prop": "stroke.trim.end", "to": 1, "dur": 0.5, "ease": "out-cubic" }]
}
```

**Trim.** The length of a path is the sum of all its subpaths, in the order
they are written. A `start` larger than `end` is swapped; `start` equal to
`end` draws no stroke, and a span from 0 to 1 draws the whole stroke
whatever the offset. `offset` moves both ends forward and wraps around at the
end of the path. On a path whose only outline is closed, a part that wraps
runs on through the starting point as one line, so the corner there keeps its
join; on other paths it comes in two pieces. Animating `stroke.trim.end`
from 0 to 1 draws a line on; animating `stroke.trim.offset` runs a fixed
piece around a closed outline. A trim only shortens the stroke; the fill is
always whole. A rectangle's outline starts at its top-left corner (after the
corner radius) and runs clockwise; an ellipse's starts at its rightmost point
and runs clockwise.

**Dashes** run along what the trim leaves, from its start and across
subpaths, shifted by `dash_offset` (animate it to make the dashes march).
On a whole closed outline, a dash that runs into the end and one that starts
at the start are drawn as one dash through the starting point, so the corner
there keeps its join.

Curves are measured by cutting them into straight pieces no more than 0.1 px
(in the node's own units) from the curve, so lengths are the same on every
platform and at any scale. One curve is cut into at most 256 pieces, so a
very long, strongly bent single curve is measured a little less closely
than that; split it into several curves if its exact length matters. What a
trim or dash draws is cut from the original lines and curves at those
lengths, so a trimmed or dashed curve stays smooth however far it is scaled
up. A dash pattern that would cut the stroke into more than 100,000 pieces
is drawn as a solid line, and the lint warns with `dash_too_dense`.

Text and captions keep their round outline strokes; they accept `cap` and
`join` but not `dash`, `dash_offset` or `trim` (`unsupported_text_stroke`).

## Motion paths

`motion` moves a node along a path:

```json
{
  "id": "plane", "type": "image", "src": "plane.png", "dur": 3,
  "box": { "w": 120, "h": 80 },
  "motion": { "path": "M80 1400 C300 900 800 1100 1000 300", "rotate": true },
  "animate": [{ "prop": "motion.progress", "from": 0, "to": 1, "dur": 3, "ease": "in-out-sine" }]
}
```

| Field | Default | Meaning |
| --- | --- | --- |
| `path` | | SVG path data in the parent's coordinates (where `box.x` and `box.y` are measured). |
| `rotate` | `false` | Turn the node to follow the path's direction. |
| `progress` | `0` | How far along the path, as a fraction (0 to 1) of its length. |

The point of the node given by `transform.origin` (its center unless set) is
placed on the path at `progress` of its length; `box.x` and `box.y` are
ignored for placement, while `box.w`, `box.h`, `transform.translate`,
`transform.scale` and `transform.rotate` still apply (translate as an extra
offset from the path). With `rotate`, the path's direction at that point (in
degrees, 0 pointing right, clockwise), taken from the curve itself so that it
turns smoothly, is added to `transform.rotate`. A path
with no length keeps the node at its first point. Lengths are measured as for
[trims](#stroke-styling). Bad path data is `invalid_path_data`; a `progress`
outside 0 to 1 is `invalid_value`. `inspect --layout` and the lint see the
node where the path puts it. The path is measured once per render, not once
per frame.

## Repeaters

A `repeat` draws its `children` several times, each copy a step further
along than the one before:

```json
{
  "id": "spinner", "type": "repeat", "dur": 3, "count": 12, "delay": 0.1,
  "box": { "x": 440, "y": 860, "w": 200, "h": 200 },
  "offset": { "rotate": 30 },
  "children": [
    {
      "id": "dot", "type": "ellipse", "dur": 3, "fill": "#4fd1c5",
      "box": { "x": 88, "y": 4, "w": 24, "h": 24 },
      "animate": [{ "prop": "opacity", "repeat": "forever", "keyframes": [
        { "t": 0, "value": 0.2 }, { "t": 0.3, "value": 1 }, { "t": 1.2, "value": 0.2 }
      ] }]
    }
  ]
}
```

| Field | Default | Meaning |
| --- | --- | --- |
| `count` | | Number of copies, 1 to 1,000 (`invalid_value` otherwise). |
| `offset.x`, `offset.y` | `0` | Pixels each copy moves from the one before. |
| `offset.rotate` | `0` | Degrees each copy turns from the one before. |
| `offset.scale` | `1` | Factor each copy is scaled by from the one before (0 or more). |
| `offset.opacity` | `1` | Factor each copy's opacity is multiplied by (0 to 1). |
| `delay` | `0` | Seconds each copy's children run behind the copy before (0 or more). |

A repeat is a group in every other respect: it has a box (the parent's size by
default), its children are positioned in that box and timed from its start,
and its transform, opacity, clip, effects and mask apply to all copies
together.

- **Placement.** The step translates by `offset.x`/`offset.y`, rotates by
  `offset.rotate` and scales by `offset.scale`, all about the repeat's
  transform origin (the center of its box unless `transform.origin` is
  set). Copy 0 is the children as written; copy `i` applies the step `i`
  times, so rotations add up, scales multiply and moves follow the turned,
  scaled steps (a constant `x` with a `rotate` walks around a circle).
- **Opacity.** Copy `i` is drawn with `offset.opacity` to the power `i`,
  composited as one layer like a translucent group, so the children of one
  copy do not show through each other, and so a child's `blend` or
  `backdrop` in a copy with opacity below 1 sees only that copy.
- **Time.** Copy `i` sees the time `i * delay` earlier than the repeat:
  its children start `i * delay` later and their animations run that much
  behind. Copies are only drawn while the repeat itself is on screen, so
  delayed copies are cut off when it ends; a copy whose children have not
  started yet draws nothing.
- **Order.** Copies are painted in order, copy 0 at the bottom.
- **Animation.** The five `offset.*` values can be animated (see
  [Animation](#animation)); the spacing then changes from frame to frame.
- Children may be any node, including groups, masks and other repeats.
  Every copy of a node carries its effects, masks, motion path and the rest;
  a mask follows its node's time, so it is delayed with its copy. Video
  inside a repeat is fetched once per copy at that copy's time. Sound plays
  once: audio inside a repeat, and the sound of its videos, are mixed as if
  the repeat had one copy.
- Ids stay unique in the document. `inspect --layout` and the lint report
  the boxes of copy `i` with `#<i>` appended to the child's id (`dot#0`,
  `dot#1`, ...); nested repeats append one suffix per level, outermost
  first (`dot#2#0`).
- A repeat counts as a group level for `nesting_too_deep`, and the number of
  nodes a document expands to counts every copy: nested repeats of 1,000
  copies each quickly pass the 100,000-node limit (`scene_too_large`).

## HTML layers

An `html` node shows a web page from the project, captured by a headless
Chrome at every frame and drawn like a video frame. It is the way to use
anything the native nodes cannot draw: a canvas or WebGL scene, a chart
library, CSS animations, an existing HTML composition.

```json
{
  "id": "chart", "type": "html", "src": "chart/", "dur": 4,
  "box": { "x": 0, "y": 600, "w": 1080, "h": 720 },
  "vars": { "title": "Q3 revenue", "values": [12, 18, 27] }
}
```

| Field | Default | Meaning |
| --- | --- | --- |
| `src` | | The page, relative to the document: a file ending in `.html` or `.htm`, or a directory ending in `/` (its `index.html`). Anything else is `invalid_value`; a path outside the project is `path_outside_project`, a missing file `asset_not_found`. |
| `vars` | `{}` | An object handed to the page as `window.__ff.vars`. It may hold [bindings](#bindings). |
| `viewport` | box size | `{"w", "h"}`, the page size in CSS pixels, each 1 to 4,096. Without it, the node's box size at its start, rounded (and kept within 1 to 4,096). |
| `transparent` | `true` | Keep the page background transparent, so what is below the node shows through. With `false` the page's own (usually white) background is captured. |
| `seek` | `"auto"` | What follows the frame time: `"function"`, `"timelines"`, `"animations"` or `"auto"` (all three); see below. |
| `fit` | `"fill"` | How the captured page fills the box: `"fill"`, `"cover"` or `"contain"`, as for [images](#images-video-and-audio). |

An `html` node needs `dur` or `end` (`missing_duration`). It takes every
common field: it can be moved, animated, clipped, masked, blended, given
effects and repeated, like a video. Inside a `repeat` with a `delay`, each
copy shows the page at its own, delayed time.

### How a page follows the frame time

Before any script of the page runs, fastframes installs a small shim:

- `window.__ff` holds `vars`. A page assigns `window.__ff.seek` and, if it
  needs to load something first, `window.__ff.ready` (a promise); it never
  replaces `window.__ff` itself. `window.__timelines` is an object a page
  registers its timelines in (anything with `pause()` and `seek(t)`, such as
  a GSAP timeline).
- The clock is virtual: `performance.now()` is the local time in
  milliseconds, `Date.now()` is 2000-01-01T00:00:00Z plus that time,
  `requestAnimationFrame` callbacks receive it, and `Math.random` is a seeded
  generator (reseeded from the time at every frame), so a frame looks the
  same however often and in whatever order it is captured. Timers and
  animation frames still run, but they are not advanced by the frame time.
- The same holds in every frame of the page (iframes of any origin,
  sandboxed or not, `srcdoc` and `data:` frames) and in its dedicated
  workers: before each seek fastframes sets their clock to the frame time,
  which also reseeds their `Math.random` (each frame draws its own numbers),
  and runs steps 1 to 6 below in every frame, so CSS animations, timelines
  and media inside an iframe follow the frame time too (a frame's waits for
  rendering last at most 200 ms each, since a hidden iframe may not render).
  A frame or worker that starts during a seek (an iframe the page's seek
  adds, say) starts at that seek's time, is seeked once the page's seek is
  done, and the page then settles again before the capture. A worker or frame that is busy and does
  not answer makes the frame time out (`html_frame_timeout`). Workers that
  start workers are not supported with more than one page (`--html-pages`
  above 1): now and then an inner worker never starts and the frame times
  out; with one page they work. Every frame of
  the page is kept in the page's own browser process (Chrome's site
  isolation is off for html layers), where the shim and the network rules
  reach it. With `--allow-network`, frames from other sites share the
  page's process; give the network only to pages you trust.

The page is ready when it has loaded, its fonts are ready and
`window.__ff.ready` (if set) has resolved; a global GSAP timeline is then
paused. For each frame, at local time `t` seconds (time since the node's
start), fastframes then:

1. awaits `window.__ff.seek(t)` if it is a function (`seek` `auto` or
   `function`);
2. pauses every timeline in `window.__timelines` and seeks it to `0`,
   then to `t` (`auto` or `timelines`): a library may update only what
   changed since its previous seek (GSAP chooses between 3D and 2D
   transforms by the tweens it updated last), so seeking from the start
   leaves the same styles whatever frame the tab showed before;
3. pauses every CSS and Web Animation of the document that runs on time
   and sets it to `t` (`auto` or `animations`); scroll- and view-driven
   animations (`animation-timeline: scroll()` or `view()`) follow the
   page's scrolling, which its own seek sets, and are left alone. Between
   frames animations do not run: the page's document timeline stands still
   from the moment its tab opens, so an animation shorter than the wait
   before the first frame is still there to seek, and a page that waits for
   an animation to end (in `window.__ff.ready`, say) waits until the load
   limit;
4. places every `<video>` and `<audio>` at `t - data-start` (plus
   `data-media-start`, if present), or at `t` when it has no `data-start`;
   a `loop` element wraps around its duration, and an `autoplay` element is
   not captured wherever playback happened to be. A `<video>` shows the
   picture FFmpeg decodes for that time (see
   [Video in pages](#video-in-pages)), loaded before the frame goes on.
   Other media elements, and videos FFmpeg cannot be given, are paused and
   sought to that time (then 0.1 ms more, so a picture whose stored
   timestamp rounds to just after its time is still the one shown), even
   when already there (so a video hands its picture to Chrome again), and
   the frame waits until each has seeked;
5. inside every element with `data-composition-id` (an HTML composition
   root, as HyperFrames writes them), hides each element with a numeric
   `data-start` while `t` is outside `[data-start, data-start +
   data-duration)` (without a positive `data-duration`, from `data-start`
   on). Both must be plain decimal numbers: `2s` or `intro + 0.5` is no
   timing, and such an element is left alone. The top-level root itself is
   never hidden. Hiding uses `visibility: hidden` through an attribute and a
   style sheet of its own, so the page's inline styles are left alone. This
   step is skipped with `seek` `function`, where the page's own seek is in
   charge;
6. waits for two animation frames: one drawn with the content hidden (see
   below) and one that draws it again; if that layout started loading web
   fonts (a font loads when it is first used), waits for them and two more
   frames; then, when the page may have observers, gives them a task and
   two more frames to apply what they saw, and captures the viewport. A
   page may have observers when it or a frame in it ever created an
   intersection, resize, mutation, performance or reporting observer, has
   an element with `loading="lazy"`, loaded a web font in this seek,
   changed its document by itself during those frames (work it queued in
   the seek), or has a frame whose state cannot be read (another origin);
   other pages skip this round, which makes each frame faster. Animation
   frame work the seek queues is in the capture when it ends within four
   frames; a longer chain that does not change the document on the way may
   be left out.

**`seek(t)` must depend on `t` only.** Frames are captured in no particular
order, on several tabs at once, and a tab that captured one frame goes on to
another frame later (or earlier). A page whose picture depends on the seeks
before it (a simulation stepped once per call, a counter, state left over
from the previous frame) draws differently for different `--workers`,
`--html-pages` and cache states. Compute everything from `t`.

A page that animates only from `requestAnimationFrame` or timers does not
follow the frame time; `check` warns about it (`html_no_seek_target`).
`fastframes import-html` writes a document for an existing HTML
composition; see [hyperframes.md](hyperframes.md).
Shared workers and service workers are refused.

### Video in pages

The pictures of a page's `<video>` elements are decoded by FFmpeg, outside
the browser, with the same decoder and the same rule as a `video` layer of
the same file: at the element's time `s` (step 4 above), the picture shown
is the last one that starts at or before `s`, picture `i` starting at
`i / fps` of the video stream's average frame rate; past the end the last
picture stays. A page's video and a `video` layer of that file therefore
show identical pixels at the same time, and the pixels follow FFmpeg's
conversion to RGB (as for `video` layers: HDR is not tone-mapped), not
Chrome's own video decoding, which can differ slightly in colour. Each file
is decoded once per run, in order, by one FFmpeg process that every tab
shares; the pictures decoded on the way to one a tab asked for are kept
until another tab asks for them, within a fixed memory budget (128 MiB per
file, at least four pictures, and 256 MiB over all files, the file used
longest ago giving up its pictures first), and a picture outside it starts
the decoder again there. `--stats-json` reports the decoders started and the most
memory one file used (`html_video_decoder_opens`, `html_video_peak_bytes`).

The picture is shown as the element's poster, which the element draws
itself: its `object-fit`, `object-position`, padding, border radius,
transforms, filters, opacity, stacking and clipping by its ancestors all
apply as they would to its own picture, and its layout does not change.
What a page can tell:

- the element's `poster` attribute holds the picture's address (a page's
  own poster is replaced);
- the element stays paused: `play()` and `fastSeek()` do nothing, and an
  element that already played (`autoplay`) or was sought before the first
  frame is loaded again once;
- `currentTime` reads the element's time at the frame (setting it does not
  seek), and every frame fires `seeking`, `seeked` and `timeupdate`;
  `duration`, `videoWidth`, `videoHeight` and `readyState` are the
  element's own, since Chrome still loads the file;
- a video whose pixels are not square, or that is rotated by its
  metadata, is drawn at the size FFmpeg decodes it to.

Only a file the page itself may load is decoded: a file below the
document's directory (with the same refusals as any request) or the file a
`--map-url` gives for exactly the element's URL. The pictures are served
under `__fastframes__/video/` of the page's address, so a project file at
that path cannot be loaded. A video that is anything
else (a `blob:` or `data:` URL, a `MediaSource` or a media stream, a file
on another host, with or without `--allow-network`), or that FFmpeg cannot
read, and every video when FFmpeg is not installed, is sought in Chrome as
in step 4 and reported once as a warning, `html_video_sought`, naming the
element and why; `check` finds these too. The frame cache records which
FFmpeg programs decoded the pictures (or that Chrome did), so frames from
one are never reused for the other.

### Files and the network

The page is served over a loopback address from the document's directory and
may load any file below it. A request for anything outside it (`..`, an
absolute path, a symbolic link that leads out, a `file:` URL from any API,
with or without `--allow-network`) is refused and is an error
(`html_path_outside_project`). Only symbolic links are followed out and
refused: a hard link to a file elsewhere is a file below the directory and
is served, and on a case-insensitive file system (the macOS default) a page
may ask for `P.HTML` and get `p.html`. The server listens on a loopback
address and serves only URLs with the run's random token. Other local
processes cannot read project files without the token, but can delay a
render by holding its connections (32 slots, 10 s each). Chrome runs with a
temporary profile that is removed when it closes; a profile left by a run
that was killed (SIGKILL) is removed by the next run that starts Chrome.

A file below the directory that does not exist is answered with "not
found", as a web server would, and the page goes on without it: a missing
picture does not show and a missing script does not run, and the render
still succeeds. Each such file is reported once per node as a warning,
`html_file_missing`, naming the file and the page that asked for it.
Requests the browser makes on its own (such as for a site icon) are not
reported. The cache remembers that the file was absent, so adding it later
captures the page again. After adding a page, look at a frame (`frame` or
`sheet`) to see that everything it needs is in place.

There is no network access by default. A request to any other host is
refused and reported as a warning (`html_network_blocked`). This includes
what the browser would fetch on its own on a page's behalf (prerendering,
`<script type="speculationrules">`, `<link rel="preconnect">`): without
network access Chrome connects to nothing but the project server, which
refuses every other address. WebRTC, which sends UDP straight to IP
addresses, may then use only proxied connections, so it reaches nothing
either; constructing an `RTCPeerConnection` (or a `WebSocket`,
`WebTransport` or `EventSource` to another host) throws a `SecurityError`
and is reported. A connection to an `https://` address that Chrome opens on
a page's behalf (a preconnect, prefetch or prerender of an `https://` URL)
is refused as well but not reported: Chrome asks for such connections
without naming the page, as it does for its own background connections,
so they cannot be told apart. So that such a refusal can be blamed on its
page, files are then served with `Referrer-Policy: unsafe-url` (a page's
own policy still applies to its requests). Downloads are refused: a page
that clicks an `<a download>` link or opens a file the browser cannot show
saves nothing anywhere (a download link to another host is opened as a
page, and so is `html_page_navigated`). Two command-line
options open it up (see [cli.md](cli.md)):

- `--map-url <URL>=<FILE>` answers requests for exactly that URL with a
  local file, for instance a library a page loads from a CDN;
- `--allow-network` lets the page use the network.

### Frame cache

Captured frames are kept in `.fastframes/cache/html/` next to the document,
one directory per page and set of inputs: the entry page, `vars`, viewport,
`transparent`, `seek`, the Chrome program and its extra flags, the network
options, the mapped files, the FFmpeg programs that decoded the page's
videos (or that there were none), and the version of the scripts fastframes puts
into pages (so frames made by an older fastframes are not reused). Frames are
stored by local time, so changing the frame rate or rendering another range
reuses what matches. A render whose frames are all cached does not start
Chrome at all. `--no-cache` turns the cache off.

A cached frame is the frame Chrome drew when it was captured. It equals a
fresh capture under the conditions in
[Requirements and determinism](#requirements-and-determinism) (one Chrome
build, a page whose picture depends on the frame time only); for a page
that does not meet them, the cache keeps whichever version was captured
first, and a run with `--no-cache` may differ from it.

Inside that directory, frames are grouped by the exact contents of every
file the page loaded (stylesheets, scripts, images, and files it asked for
that did not exist or could not be read), by the path the page asked for (a
symbolic link is followed again at every check, so pointing it at another
file counts as a change): each group lists those files with their hashes and holds
only frames captured from exactly those contents. When a run starts it checks
every group against the files on disk and uses only the groups that still
match; the others are deleted and their frames captured again. Frames
captured while a file was being edited are never stored (see below).
Because of this, a run never uses a frame captured from other file contents
than the ones it found when it started, even while other runs are capturing
and files are being edited.

A run also uses one version of every page file (and every `--map-url`
file) from start to end. The files
are hashed whenever the server sends them (`--map-url` files when the run
starts) and once more when the run ends;
if any of them was edited in between (so some frames would show it before
the edit and others after), the run stops with the error
`html_files_changed_during_render` instead of writing a video that mixes
both, and nothing it captured is kept in the cache. Each run hashes every
file its pages load at least twice (when the cache is opened and when the
run ends), so very large files cost time on every run, about 1 s per
500 MB.

Page URLs in messages are given as paths in the project (`p.html:3:9`, not
the run's loopback address), so they read the same in every run and when a
warning is replayed from the cache.

The warnings a page produced while its frames were captured (for example
`html_network_blocked`) are stored with them and reported again when the
frames come from the cache, so a cached run warns like the run that filled it.

A page that used the network (with `--allow-network`), at any point while
loading or seeking, is never cached: what it had stored is deleted and its
directory is marked so that no run reads from it, since the network may
answer differently next time. The mark is removed by the first run that loads
the page, captures every frame it needs and sees no network use.

Several runs may use the same cache at once (two renders of one document,
`hash` next to `render`); each writes complete files only. A cache that can
be read but not written (a read-only checkout, for example) still serves the
frames it holds; when a frame has to be stored and cannot be, the run warns
once with `html_cache_disabled` for that node and goes on without storing.
Only when the `.fastframes/cache/html/` directory cannot be created at all is
the run stopped with exit code 3 (pass `--no-cache`). The cache is only kept
in real directories: if `.fastframes`, `cache`, `html` or a page's directory
in it is a symbolic link, the node's cache is not used at all (nothing is
read, written or deleted through the link) and the run warns with
`html_cache_disabled`.

The cache has no size limit and old directories are not removed
automatically. It is safe to delete `.fastframes/` (or any directory in it)
whenever no render is running; it is rebuilt as needed.

### Requirements and determinism

HTML layers need Chrome, Chromium or chrome-headless-shell (`npx
@puppeteer/browsers install chrome-headless-shell@stable` installs one);
`--chrome-path` and `FASTFRAMES_CHROME` choose it. Otherwise a
chrome-headless-shell is preferred over a full Chrome when both are found,
since it starts faster (see [cli.md](cli.md) for the search order). Without one, `check`
lists the html nodes as skipped and the rendering commands fail with exit
code 3. HTML layers are not supported on Windows in this version. Documents
without `html` nodes never look for Chrome.

Pages see the same environment on every machine: the time zone is UTC, the
language and locale are `en-US` (`navigator.language`, `Intl`,
`toLocaleString`, and the labels and date formats Chrome draws in form
controls, whatever the system's language), the colour scheme is light with no reduced motion,
transparency or contrast preference and no forced colours, and
`navigator.hardwareConcurrency` and `navigator.deviceMemory` are 4 and 8.
This holds in every frame and dedicated worker of the page. A page sees the
host's installed fonts; declare every font with `@font-face` from a project
file, or frames differ between machines.

The pixels of an html layer depend on the Chrome build and the platform:
another Chrome version, or the same version on Linux and on macOS, may draw
text or anti-aliasing slightly differently. With one Chrome on one machine, a
frame is the same in every run, for any `--workers`, `--html-pages` and
`--html-browsers`, and with the cache on or off, as long as the
page's picture depends on `t` only (see above). To make that hold, Chrome
draws pages on the CPU (rasterizing and compositing; GPU drawing through
SwiftShader rounded anti-aliased edges differently from run to run and when
several tabs drew at once), each tab is a window of its own (on Linux, Chrome
draws only the front tab of a window), and every frame is drawn anew: while a frame is
sought the page's content is hidden (opacity 0 on the root element, from a
style sheet of the shim's own) for one drawn frame, and shown again before
the frame settles, so the settling frames draw everything, video pictures
included. Chrome otherwise redraws only what changed since the frame the
tab drew last, and ignores very small changes of a transform until they add
up, so a frame would come out slightly different after its neighbour than
after a jump. WebGL still runs on SwiftShader.

What is not guaranteed:

- Pages whose picture depends on what happened in earlier seeks: state kept
  in the page, a library seeked by the page's own `seek` that updates only
  what changed (registered timelines are seeked from their start, see
  above), animation frame or timer work that does not depend on the frame
  time.
- A transition the page itself runs on the root element's `opacity` does
  not play (the hiding above cancels it), and a root element with an inline
  `opacity: ... !important` is not hidden, so its frames are not drawn anew.
- Workers that start workers, with more than one tab (see above).
- Videos sought in Chrome (see [Video in pages](#video-in-pages)): a
  decoder that answers a seek with a different frame on different runs
  would show here. Videos decoded by FFmpeg show the same picture in every
  run.

`fastframes hash` with `--no-cache` and different `--html-pages` values is
the way to check a page: every frame's hash, not only the last one, should
agree between runs.

### Diagnostics

| Code | Severity | When |
| --- | --- | --- |
| `html_load_timeout` | error | The page was not ready within the load time limit (30 s). |
| `html_frame_timeout` | error | Seeking and capturing one frame took longer than the frame limit (10 s), including media seeks. |
| `html_seek_failed` | error | `window.__ff.seek` threw or rejected (or `window.__ff.ready` rejected); the message has the error. |
| `html_page_navigated` | error | The page left itself for another document (a `location` change, a link or form it follows, a download link to another host, which Chrome opens as a page), while loading or later; the message names where it went. Changes within the page (`history.pushState`, `#fragment`) are fine. |
| `html_path_outside_project` | error | The page requested a file outside the document's directory, or a `file://` URL. |
| `html_network_blocked` | warning | A network request was refused; the message names the URL. |
| `html_file_missing` | warning | The page asked for a file below the document's directory that does not exist; the message names the file and the page, as project paths. |
| `html_script_error` | warning | An uncaught exception in the page, or a refused shared or service worker. |
| `html_video_sought` | warning | A `<video>` is sought in Chrome instead of decoded by FFmpeg (see [Video in pages](#video-in-pages)); the message names the element, its source and why. |
| `html_no_seek_target` | warning | (`check`) The page offers nothing the chosen `seek` mode can move (with `auto`, timed `data-start` clips and media count); the message counts its animation frame and timer calls. |
| `html_unregistered_tweens` | warning | (`check`) GSAP tweens run outside `window.__timelines`. |
| `html_files_changed_during_render` | error | A file the page loaded (or tried to load) had different contents in different parts of the run: edited while the run captured frames or between the cache being read and the run's end. The run stops, writes no output, and what it stored in the cache for the node is deleted. |
| `html_cache_disabled` | warning | The node's frame cache could not be opened or written (for example, a read-only directory, or a directory in `.fastframes` that is a symbolic link); its new frames are not stored for the rest of the run, cached ones are still used where the cache could be opened. |
| `html_nested_composition_unsupported` | warning | (`import-html`) The composition holds a nested composition (`data-composition-src`, or a second `data-composition-id` inside the root), which html layers do not mount or time. |
| `import_no_composition` | error | (`import-html`) No element of the page has `data-composition-id`. |
| `import_no_duration` | error | (`import-html`) The root has no `data-duration` and no `--duration` was given. |

`check` opens each page once, waits until it is ready and captures it at
60 % of its duration to find these; `render`, `hash`, `frame` and `sheet`
stop with exit code 2 on the errors and print the warnings. When an earlier
stage of `check` found errors, the html stage does not run and is listed
under `skipped` like the others. The load and frame limits are multiplied by
the environment variable `FASTFRAMES_HTML_TIMEOUT_SCALE` (default 1; see
[cli.md](cli.md#environment)).

## Auto layout

A `stack` places its `children` one after another along a row or a column,
spaced by `gap` and inset by `padding`, and is as large as what it holds
unless its `box` says otherwise. It is laid out again at every frame from
the values its children have then, so an animated child size moves its
neighbours.

```json
{
  "id": "badge", "type": "stack", "dur": 3, "box": { "x": 40, "y": 200 },
  "direction": "row", "align": "center", "gap": 10,
  "padding": { "top": 12, "right": 20, "bottom": 12, "left": 14 },
  "fill": "#ffcc00", "radius": 24, "stroke": { "color": "#ffffff", "width": 3 },
  "children": [
    { "id": "dot", "type": "ellipse", "dur": 3, "box": { "w": 22, "h": 22 }, "fill": "#d62828" },
    { "id": "label", "type": "text", "dur": 3, "text": "LIVE", "font": "bold", "size": 28, "fill": "#1d1d1d" }
  ]
}
```

| Field | Default | Meaning |
| --- | --- | --- |
| `direction` | `"column"` | The main axis: `row` (left to right) or `column` (top to bottom). The other axis is the cross axis. |
| `gap` | `0` | Pixels between neighbouring children, and between lines when wrapping (0 or more; animatable). |
| `padding` | `0` | Pixels between the stack's edges and its children: one number for every side, or `{"top", "right", "bottom", "left"}` with missing sides 0. |
| `align` | `"start"` | Cross-axis placement: `start`, `center`, `end` or `stretch` (children without a cross-axis size take the stack's inner cross size). |
| `justify` | `"start"` | Main-axis placement when the stack is longer than its children: `start`, `center`, `end` or `space-between` (the free space goes evenly between the children; with one child it is `start`). |
| `wrap` | `false` | Start a new line when the next child would pass the end of the main axis. Needs a main-axis size (`box.w` in a row, `box.h` in a column); without one there is a single line. |
| `fill`, `stroke`, `radius`, `shadow` | none | A background drawn like a `rect` of the stack's size, under the children. The stroke takes `dash` and `trim` like shapes. |

**Sizes.** On each axis a child is as large as its `box.w` / `box.h` when it
has one (animated values included). Otherwise text is as wide as its widest
line and as tall as its lines, captions are as tall as their current cue,
and a nested stack is as large as its content. With `align: "stretch"`, a
child without a cross-axis size takes the stack's inner cross size. Sizes
are not rounded to whole pixels: two children that meet at a fractional
position both cover the pixel between them partly, which can show as a
faint seam. Use whole-pixel sizes and gaps there, or give the stack a
`fill` that shows through.

**Stretched text.** In a column, text without `box.w` that the stack
stretches is laid out in the stack's inner width, exactly as if that were
its `box.w`: it wraps there, `overflow` applies there, and `check` reports
`text_overflow` and `text_shrunk` for it as for text with that `box.w`
(so `overflow: "shrink"` needs no `box.w` of its own). When the width
changes over time (the stack's size animates, or children come and go),
the text is checked at every keyframe and up to 48 frames between two, as
for an animated `box.w`. A stack checks at most 480 times and its stretched
text at most 8,192 widths in all (each text an even share, at least 16),
spread evenly; when that leaves frames out, the text gets a `skipped` note
saying how many frames it was checked at. While a `box.w`, `box.h`, `size`
or `gap` in the stack wiggles, the text is checked at the narrowest width
the wiggles can give it at their full amplitude, and reported like text
whose own `box.w` wiggles ("while it wiggles between ...", without a time). In a row, stretching only makes the text's box
taller; the text is not laid out again and sits in that box by its
`valign`. Any other
child without a size on an axis that is not stretched is the error
`stack_child_needs_size`: rects, ellipses, paths, images, videos, html pages, groups and
repeats need a `box` size, since they have no size of their own. A repeat in
a stack is one child with the box it gives itself; its copies are drawn in
that box as usual.

**The stack's size.** `box.w` and `box.h` when given; otherwise the padding
plus the children and gaps along the main axis, and the padding plus the
largest child across it. A stack never takes its parent's size by default.
A stack inside a stack gets its box from the outer stack like any child.

**Positions.** Each child's main-axis `box` coordinate (`box.x` in a row,
`box.y` in a column) is ignored (warning `stack_child_offset_ignored`, whose
`fix` removes it); its cross-axis coordinate is added after alignment, so it
can nudge a child. `transform` is drawn but never changes the layout, and a
`motion` path places a child after the stack has sized it. Audio takes no
space.

**Children that come and go.** A child takes space only while it is on
screen. Before its `at` and after its end it takes none, so its siblings
move (and a stack sized by its content shrinks) when it appears or ends.
Captions between two cues have nothing to show and take no height either.
To reserve the space, keep the child on screen for the stack's whole
duration and animate its `opacity` instead:

```json
{ "id": "tag", "type": "text", "dur": 3, "text": "NEW", "font": "bold", "size": 28,
  "animate": [{ "prop": "opacity", "from": 0, "to": 1, "at": 1, "dur": 0.3 }] }
```

**One pass.** At every frame the stack measures each child once, works out
its inner size, stretches, sums the main axis again from the stretched sizes
and places lines and children. In a stack sized by its content, stretching
uses the largest natural cross size, so a child never stretches against
itself and nothing changes between frames unless a value animates. When
wrapping, children are split into lines from their natural sizes, and each
line stretches its children to the tallest (in a row) or widest (in a
column) child of that line, not of the whole stack. `wrap` needs a main
size, from the stack's own `box.w` (row) or `box.h` (column) or from a
stack that stretches it and has that size itself (from its own box or,
in turn, from a stack around it); without one the children stay on a single
line and the lint warns with `stack_wrap_needs_size`.

When the children need more room than a stack's main size (its own, or the
one the stack around it gives it) and it does not `wrap`, the lint warns
with `stack_overflow` at a checked time it happens, or, when only wiggles
at their peaks make the children too long, naming the span the wiggles run
in; they are still
drawn, past the stack's end. `inspect --layout` and the lint see every child at its computed
box, `off_canvas` offers no `fix` for a node inside a stack (the stack places
it), and `add_node` with a stack as `parent` inserts into its `children`. A
stack counts as a group level for `nesting_too_deep`.

## Inputs, tokens, styles and overrides

These are applied to the document before anything else, in this order:
overrides, then tokens, then input and token bindings, then styles.

### Inputs

`inputs` declares values that a job (or `--inputs`) can supply:

```json
{
  "inputs": {
    "title": { "type": "text", "default": "Untitled", "label": "Title" },
    "count": { "type": "number", "default": 3, "min": 1, "max": 9 },
    "theme": { "type": "enum", "options": ["light", "dark"], "default": "dark" }
  }
}
```

| Field | Meaning |
| --- | --- |
| `type` | `text`, `number`, `color`, `enum`, `bool`, `image`, `video`, `audio`, `duration` or `cues`. |
| `default` | Used when no value is supplied. |
| `label`, `description` | For people and tools. |
| `brand` | Marks a brand value (for tools; it does not change rendering). |
| `min`, `max` | `number` and `duration` only. |
| `options` | `enum` only: the allowed strings. |

Input names follow the [binding](#bindings) name rule, and `tokens` is
reserved. `options` on a type other than `enum`, an `enum` without options,
`min` or `max` on a type other than `number` or `duration`, and `min` above
`max` are `invalid_value`, as are such names.

`image`, `video` and `audio` values are paths (strings), `duration` is a
non-negative number of seconds, and `cues` is a cue array or `{"src": path}`.
A value of the wrong type is `invalid_input`, a value for an undeclared input
`unknown_input`, and an input with neither a value nor a default that is used
`missing_input`.

### Bindings

A string that is **exactly** `"$<input>"` is replaced by the input's value, and
`"$tokens.<name>"` by the token's. A name starts with a letter or `_` and
continues with letters, digits, `_` or `-` (`[A-Za-z_][A-Za-z0-9_-]*`). Any
other string is literal text: `"$5off"`, `"$5 off"`, `"Only $9"` and `"$"` are
shown as written. The value keeps its type, so `"$count"` can
stand where a number is expected. Bindings are whole strings only: there is no
interpolation, so `"Hello $name"` is just text. Unknown names are
`unknown_binding`; `"$tokens"` on its own is reserved.

### Tokens

`tokens` holds named constants, typically a palette and sizes. A job's tokens
replace the document's of the same name, key by key. A job token must either
be defined in the document's `tokens` or be read by a `"$tokens.<name>"`
binding somewhere (in the document, an override value or a component the
document uses); any other name is the warning `unknown_token`, so a
misspelled token is never silently ignored. It is a warning, not an error,
because one shared token file (a brand palette, say) is normally passed to
several templates that each use only some of its tokens.

### Styles

`styles` holds named objects of node fields. A node with `"style": "<name>"`
gets every field of the style it does not set itself; the merge is shallow, so
a node's own `box` replaces the style's `box` as a whole. A style may not set
`id`, `type`, `style`, `children` or `mask`. An unknown name is `unknown_style`.

### Overrides

Overrides set fields of nodes by id, with dotted paths, from a job (or
`--overrides`):

```json
{ "overrides": [{ "id": "title", "set": { "size": 80, "box.y": 320, "fill": "#ffd23f" } }] }
```

Precedence is style, then the node's own fields, then overrides. A nested
path such as `box.y` changes one field of the object the node ends up with:
when the node has no `box` of its own and its style has one, the override
applies to the style's `box` and keeps its other fields. A style named
through a binding (`"style": "$tokens.look"` or `"$variant"`) is resolved
first, with the job's tokens and inputs over the document's; if it cannot be
resolved, a nested override on it is `override_invalid_path`, since the value
it would change is unknown. A whole-field override (`"box": {...}`) replaces
the value, like a node's own field does.

Missing objects along the path are created; an array index is a number
segment (`"animate.0.dur"`). An override may not set `id`, `type`, `children`,
`mask` or `style` (`override_forbidden_path`), and cannot reach inside component
instances (`override_component_internal`): set the instance's `vars` instead,
for example `{"id": "cta", "set": {"vars.label": "Follow"}}`. A path the node
type does not have is `override_invalid_path`, an unknown id
`override_unknown_id`.

## Jobs

A job names one document and the values to render it with:

```json
{
  "format": "fastframes-job",
  "version": 1,
  "document": { "src": "short.ff.json", "sha256": "<64 lowercase hex digits>" },
  "inputs": { "title": "한강에서 보내는 여름 밤" },
  "tokens": { "accent": "#7dd3fc" },
  "overrides": [{ "id": "kicker", "set": { "text": "EP.13" } }]
}
```

`document.src` is relative to the job file and, unlike paths inside a
document, not confined to any directory. `sha256` is optional; when present the
document must hash to it (`document_hash_mismatch`). Every command that takes a
document also takes a job. See [cli.md](cli.md) for the `--inputs`,
`--tokens` and `--overrides` flags, which are merged over the job.

## Edit commands

`fastframes edit` (and `fix` suggestions in diagnostics) change a document
with typed commands instead of text edits. Each command names its target by
id:

| `op` | Fields | Effect |
| --- | --- | --- |
| `set` | `id`, `path`, `value` | Sets a field by dotted path; `null` removes it. `id`, `type` and `children` cannot be set. |
| `add_node` | `track` or `parent`, `index?`, `node` | Inserts a node into a track, a group, a repeat or a stack, at `index` or at the end. |
| `remove_node` | `id` | Removes a node and everything in it. |
| `move_node` | `id`, `track?` or `parent?`, `index?` | Moves a node to another container, or to another index in its own. |
| `set_timing` | `id`, `at?`, `dur?`, `end?` | Sets timing; giving `dur` removes `end` and the other way round. |
| `set_keyframes` | `id`, `prop`, `animate` | Replaces every animation of `prop` with `animate` (`null` removes them). |
| `add_track` | `id`, `index?` | Adds an empty track. |
| `remove_track` | `id` | Removes a track and its clips. |
| `set_marker` | `name`, `time`, `ripple?` | Creates or moves a marker; with `ripple`, markers at later times move by the same amount. `ripple` needs plain numbers: it fails when the marker's old or new time is an expression. |

```json
[
  { "op": "set", "id": "title", "path": "size", "value": 84 },
  { "op": "set_timing", "id": "cta", "at": "@cta", "end": "v2.end" },
  { "op": "set_marker", "name": "cta", "time": 5.2 }
]
```

A batch is atomic: it is applied as a whole or not at all. It is refused when a
command is malformed or cannot apply (`edit_invalid_command`,
`edit_unknown_id`, `edit_unknown_track`, `edit_duplicate_id`,
`edit_index_out_of_range`, `edit_forbidden_path`, `edit_component_internal`),
and when the result has an error the original did not have. Edits work on the
document as written, so bindings such as `"$title"` stay in place. `edit
--plan` shows what would change and which diagnostics would appear or go away,
without writing anything. `fastframes schema edit` prints the schema of the
command union.

## Diagnostics

`check` (and every command that loads a document) reports problems as
diagnostics:

```json
{
  "code": "text_overflow",
  "severity": "error",
  "category": "layout",
  "path": "/tracks/0/clips/0",
  "target": { "kind": "node", "id": "title" },
  "message": "text of \"title\" does not fit its box: the text is 432.0 px tall but the box is 150 px tall",
  "next": [
    "Set `overflow` to \"shrink\" to scale the text down to fit.",
    "Shorten the text, or enlarge `box.w` / `box.h`."
  ],
  "fix": [{ "op": "set", "id": "title", "path": "overflow", "value": "shrink" }]
}
```

| Field | Meaning |
| --- | --- |
| `code` | A stable identifier to branch on. |
| `severity` | `error` (the document is not rendered) or `warning` (it is). |
| `category` | `structure`, `layout`, `legibility`, `safe_zone` or `animation`. |
| `path` | JSON pointer into the document (or the job) where the problem is. For nodes that come from a component it is the instance's pointer. |
| `target` | What it is about: `{"kind", "id"}`, where `kind` is `node`, `track`, `marker`, `input`, `token`, `component` or `document`. |
| `message` | What is wrong, with the values involved. |
| `next` | Plain-language next steps, most likely first. |
| `fix` | Optional. Edit commands that fix the problem, offered only when the change is unambiguous. `check --fix` applies them. |
| `at` | Optional. The scene time, in seconds, the finding is about. |

A report wraps them: `{"ok", "errors", "warnings", "diagnostics", "skipped"}`.
`ok` is true when there are no errors. `skipped` lists checks that could not
be decided, each with a `reason` (for example, contrast over video).

The idea is that a program, or a model, can act on a report without parsing
messages: branch on `code`, go to `path`, apply `fix` when there is one, and
otherwise follow `next`.

Codes by stage:

- **Reading and schema:** `invalid_json`, `invalid_job`, `unsupported_version`,
  `unknown_field`, `missing_field`, `wrong_type`, `invalid_value`,
  `unknown_node_type`, `invalid_document`, `document_hash_mismatch`.
- **Binding:** `unknown_binding`, `missing_input`, `invalid_input`,
  `unknown_input`, `unknown_token` (warning), `unknown_style`, `override_unknown_id`,
  `override_forbidden_path`, `override_invalid_path`,
  `override_component_internal`.
- **Components:** `unknown_component`, `component_not_found`,
  `invalid_component`, `component_cycle`, `unknown_param`, `missing_param`,
  `invalid_param`, `nesting_too_deep`, `scene_too_large`.
- **Ids and time:** `invalid_id`, `duplicate_id`, `invalid_time`,
  `duration_conflict`, `missing_duration`, `non_positive_duration`,
  `unresolved_anchor`, `unknown_marker`, `word_not_found`, `ambiguous_word`,
  `anchor_cycle`, `child_outside_parent`, `clip_overlap`,
  `transition_overlap_mismatch`, `overlapping_transitions`, `transition_not_top_level`, `fps_not_supported`,
  `empty_scene` (warning).
- **Values:** `invalid_color`, `invalid_path_data`, `invalid_anim_prop`,
  `invalid_keyframes`, `invalid_repeat`, `field_not_applicable`, `backdrop_needs_shape`,
  `invalid_mask_node`, `mask_depth`, `invalid_dash`, `unsupported_text_stroke`,
  `unknown_font`, `text_and_spans`, `font_fallback_conflict`, `invalid_cues`, `cues_not_found`, `caption_words_mismatch`,
  `cue_outside_node` (warning).
- **Stacks** (category `layout`): `stack_child_needs_size`,
  `stack_child_offset_ignored` (warning).
- **Files and media:** `path_outside_project`, `asset_not_found`,
  `invalid_media`, `no_video_stream`, `unsupported_media_format`,
  `svg_invalid`, `svg_script_ignored` (warning), `svg_animation_ignored`
  (warning), `svg_external_reference_ignored` (warning), `svg_image_ignored`
  (warning), `svg_text_unsupported` (warning),
  `trim_out_of_range`, `video_too_short`, `audio_shorter_than_clip` (warning),
  `unsupported_node`.
- **Text layout:** `font_not_loaded`, `invalid_font`, `missing_box_width`
  (captions), `shrink_needs_width`, `missing_glyph`, `control_character`,
  `unsupported_script`, `text_overflow`, `text_shrunk` (warning),
  `span_splits_ligature` (warning), `font_lacks_script` (warning,
  legibility), `letter_spacing_in_cursive_script` (warning),
  `color_glyph_fallback` (warning, legibility), `color_glyphs_too_heavy`.
- **HTML layers** (see [HTML layers](#html-layers)): `html_load_timeout`,
  `html_frame_timeout`, `html_seek_failed`, `html_page_navigated`, `html_path_outside_project`,
  `html_network_blocked` (warning), `html_file_missing` (warning),
  `html_script_error` (warning), `html_no_seek_target` (warning), `html_unregistered_tweens` (warning),
  `html_video_sought` (warning), `html_files_changed_during_render`, `html_cache_disabled` (warning); from
  `import-html`: `html_nested_composition_unsupported` (warning),
  `import_no_composition`, `import_no_duration`.
- **Design lint** (all warnings; see [checks.md](checks.md)): `off_canvas`,
  `effects_cut_off`, `repeat_too_heavy`, `dash_too_dense`, `stack_overflow`,
  `stack_wrap_needs_size`,
  `text_overlap`, `low_contrast`, `small_text`, `reading_speed`,
  `outside_safe_zone`, `wiggle_aliases`, `blend_in_transition`,
  `html_size_changes`.

## Determinism

A frame is a pure function of the resolved scene, the frame index and the
asset files. Rendering does not read clocks, does not depend on thread count
(`--workers`) or on the frame cache, and uses no platform math library for
curves and transforms. On one platform, the same inputs give the same pixels
every time; `fastframes hash` prints per-frame hashes to check that.

Text layout (line breaks, glyph positions, sizes after shrinking, every box
the lint and `inspect --layout` report) is identical across platforms; the
test suite compares it exactly on Linux and macOS. Pixel-exact output is only
promised on one platform: rasterization may round differently on another CPU
architecture.

Video frames are decoded by FFmpeg, so the pixels of video layers depend on the
FFmpeg build, and [HTML layers](#html-layers) are drawn by Chrome, so their
pixels depend on the Chrome build. Everything else in a frame does not.

## Limitations

Version 1 deliberately leaves these out:

- **Bindings are whole strings, without escapes.** A string that is exactly
  `$` followed by a name (`"$name"`, `"$sale_2026"`) or `"$tokens.<name>"` is
  always read as a binding, so such a literal text cannot be written in
  version 1. Strings like `"$5off"` (a digit after `$`), `"$5 off"` or
  `"Price: $name"` are not bindings and stay literal.
- **Scripts.** Only horizontal text; vertical scripts (Mongolian, Phags-pa)
  are rejected. Thai, Lao, Khmer and Myanmar break lines only at spaces (no
  dictionary); see
  [Complex scripts and bidirectional text](#complex-scripts-and-bidirectional-text).
- **Emoji** need a declared font that contains them; there is no color emoji
  font built in. `SVG` color glyphs and bitmap formats other than PNG are not
  drawn.
- **Overrides** cannot change ids, types, children or styles, and cannot reach
  inside component instances.
- **Images and video** are scaled bilinearly without mipmaps, so a large
  downscale (more than about 2x) can alias. HDR sources are not tone-mapped.
- **`external` nodes** are reserved for later versions and rejected.
- **No expressions.** There is no scripting and no arithmetic beyond
  `anchor + n` / `anchor - n` in times.
- **Text color** is solid (per span); gradients apply to shapes and text
  plates only, and inside `COLR` glyphs.
- **Audio** is mixed at 48 kHz stereo; there are no audio effects besides
  volume and fades.
- **Auto layout** measures and places each stack once per frame. There is
  no `flex-grow` or `flex-shrink`: children never take a share of free
  space beyond `align: "stretch"` and `justify`. Children that are not on
  screen take no space (see [Auto layout](#auto-layout)).
- **Translucent pictures cost more.** An image or video drawn with an
  opacity below 1 goes through a layer of its own; one that covers a
  1080x1920 canvas costs about 8 ms more per frame than the same picture at
  opacity 1.
- **Lint estimates for wiggles** are conservative and not exact: a text
  `size` wiggle is counted along both axes, and some wiggles are not counted
  at all: those of `stroke.width`, `shadow.*`, `offset.opacity` and the
  numbers of `effects`, and a wiggle under a tween that turns or scales a
  group over time beyond the turn and scale at the sampled frame; see
  [checks.md](checks.md#sampled-frames).
- **SVG images** are drawn without `<text>`, embedded or linked pictures,
  external files, scripts and animation (each is warned about); see
  [SVG images](#svg-images).
- **HTML layers** need Chrome (or Chromium, or chrome-headless-shell) and do
  not work on Windows. Each frame of a page is a screenshot taken through
  the browser, which costs far more than drawing natively: see
  [bench/README.md](../bench/README.md) for measured numbers. Their pixels
  depend on the Chrome build, and a page draws the same on every frame
  order only when its picture depends on the frame time alone (see
  [HTML layers](#html-layers)).
