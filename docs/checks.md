# Design checks

`fastframes` has two kinds of checks. The structural check validates a document
and produces errors; this page is about the second kind, the **design lint**.
It looks at a few sampled frames of a scene and reports things that usually
look wrong to a viewer. It never draws a pixel: it asks the renderer where
every node is and reads colors and sizes from the resolved scene.

Every lint finding is a **warning**. Warnings do not fail a report.

## What a diagnostic contains

```json
{
  "code": "off_canvas",
  "severity": "warning",
  "category": "layout",
  "path": "/tracks/1/clips/0",
  "target": {"kind": "node", "id": "title"},
  "message": "Text \"title\" extends outside the 1080x1920 canvas at 1.20s ...",
  "next": ["Move the node inside the canvas or give it a narrower box."],
  "fix": [{"op": "set", "id": "title", "path": "box.x", "value": 680}],
  "at": 1.2
}
```

- `path` is the JSON pointer of the node in the document.
- `at` is the scene time, in seconds, of the sampled frame the finding is about.
- `fix`, when present, is a list of edit commands that
  `fastframes_doc::apply_edits` accepts. It is only offered when the change is
  unambiguous (see `off_canvas`).
- There is one diagnostic per code and node. `text_overlap` is one per pair of
  nodes. For a `captions` node, each cue is checked and the worst cue is
  reported once per code, with its index in the message.
- Diagnostics are sorted by `at`, then code, then target id.

Checks that could not be decided are listed under `skipped` with a
human-readable `reason`; there is one entry per check and node.

## Sampled frames

For each node the lint looks at the frame 60% into the node's duration (the
"settled" frame) and, for the overlap check, at 20% and 90%. A clip that has a
transition is never sampled before the first frame after its overlap window;
this also holds for everything inside a group that has the transition. Each
caption cue is sampled at its own midpoint.

Text that is not visible at its settled frame (faded out, for example) is
checked at the 20% and then the 90% frame instead (of the cue, for captions).
If it is visible at none of them, `low_contrast`, `small_text`, `off_canvas`
and, with a safe zone, `outside_safe_zone` are listed under `skipped` with the
reason "not visible at any sampled frame".

Because the settled frame is the one that counts, an element that slides in
from outside the canvas is fine as long as it has arrived by then.

A wiggle can peak between the sampled frames, so for `off_canvas` and
`outside_safe_zone` the bounds are grown by how far the wiggles running at
the sampled frame can move the node at their full amplitude, separately
along x and y:

- `box.x`, `box.y`, `transform.translate.*` and `box.w`/`box.h` move it
  by their amplitude along their own axis. Position and size add up: a
  right-aligned node whose `box.x` and `box.w` both wiggle can move by both
  amplitudes. Size grows along the node's own axes, so on a node turned a
  quarter `box.w` reaches along y.
- `transform.rotate` and `transform.scale*` move each point by the change
  their amplitude makes over the point's distance from the transform
  origin. A wiggling group turns or scales everything it holds, so the
  distance is taken from the group's origin to each descendant, however far
  outside the group's own box that descendant is. A node with such a
  wiggle counts as turned even at a frame where the wiggle passes through
  no turn, and the moves and growth of what it holds are taken in any
  direction it can turn them (and as much longer as it can scale them),
  so a wiggled turn or scale above a wiggled position or size is
  covered. A size wiggle that moves a turning node's transform origin
  turns with it too.
- `motion.progress` moves the node by the amplitude times the length of
  the path, and, on a path with `rotate: true`, may also turn it.
- On a repeat, `offset.x` and `offset.y` add up over the copies: the n-th
  copy can move by n times the amplitude. `offset.rotate` and
  `offset.scale` turn and scale the copies about the repeat's origin, n
  times over.
- A text or captions `size` wiggle grows the node over its whole diagonal
  (text grows from where it is aligned, not from the origin), along both
  axes.

A child of a `stack` is also moved along the stack's main axis by how much
longer the wiggles of other children can make them (their own size
wiggles, a text `size` wiggle, and wiggles inside a nested stack, along
both axes) and how much wider the `gap` wiggle can make the gaps: with
`justify: "start"`, of the children placed before it; with any other
`justify`, of every other child and of the stack's own main size. Across
the main axis, unless `align` is `"start"`, it is moved by the stack's own
cross size wiggle and, in a stack sized by its content, by how much larger
another child can grow across it. In a stack that wraps, each line is
taken like a stack of its own, and a line further down is also moved
across by how much taller the lines before it can get. Only when a
wiggle can change where a line breaks (a line can grow longer than the
stack's inner width, or shrink enough for the next line's first child to
fit) can a child move to another line; it is then taken anywhere inside
the stack's inner box, with the lines as tall as all children together,
but never further out than that box.

A node in a stack is also checked at each frame where something in the
outermost stack around it starts or ends: a child shown only between the
sampled frames still moves its siblings.

A wiggle with its own `at` or `dur` that is not running at the settled
frame is also checked at the middle of the time it runs (for the node's own
wiggles and those of the groups around it).

Tweens and keyframes are taken at the sampled frame only: a wiggle under
a tween that turns or scales a group over time is counted with the turn
and scale the tween has at that frame, so where the tween later turns
further, the wiggle can carry the node further than reported.

This is a conservative estimate, not the exact peak, so a node that shakes
close to an edge can be reported although it never quite crosses it. A
text `size` wiggle in particular is counted along both axes, so wide text
that only grows sideways can be reported at the top or bottom edge, and a
turning group counts the full turn for its farthest child.

Wiggles that change how a node looks rather than where its box is are not
counted: `opacity`, `radius`, `clip.*`, `backdrop.*`, `stroke.dash_offset`
and `stroke.trim.*` draw inside the box. `stroke.width`, `shadow.*`,
`offset.opacity` and the numbers of `effects` change what is drawn past
the box (a wider stroke, a shadow, a blur, how faint a copy is); the
off-canvas checks use the node's box and text ink and do not count them,
wiggling or not.

Inside a repeat, the frames are taken from the child's own start and end, and
every copy is checked at those frames. A copy with a `delay` runs behind
them, so with a large delay a late copy may still be on its way in at the
settled frame, or not have started yet, in which case it is not checked.

## Codes

### `off_canvas` (layout)

A text or captions node reaches outside the canvas at the settled frame, or any
other node lies entirely outside the canvas.

- Threshold: the node's bounds (box, glyphs, stroke, shadow and background plate
  together) extend more than 2 px past a canvas edge. For shapes and media only
  a node that is completely outside counts; a background that bleeds over the
  edge is normal.
- Fix: for a node with no animation of `box.*` or `transform.*`, the diagnostic
  carries `set` commands that move `box.x` and `box.y` to the nearest position
  that is fully inside. An axis is left alone when the node is larger than the
  canvas on that axis. A fix is only offered when applying it makes the node
  fully inside on both axes; a node that is larger than the canvas gets none, and
  `next` says so. No fix is offered for nodes inside component instances
  (ids containing `/`), inside repeats (one `box` places every copy), inside
  stacks (the stack places its children), or inside groups that move, scale
  or rotate their children.
- Inside a repeat every copy is checked; the first copy that is outside is
  reported, named with its copy suffix (`dot#3`) in the message.
- A node with a wiggle counts as outside when the wiggle can carry it there at
  its peaks (see [Sampled frames](#sampled-frames)); the message says so
  ("its wiggle" for the node's own, "a wiggle in its stack" or "a wiggle of a
  group around it" for other nodes'), and when only the peaks carry it out,
  it names the span those wiggles run in rather than a time, and `at` is
  left out. For text the message then says it "can be carried outside" the
  canvas, with the bounds where it is drawn at the sampled frame. A
  wiggle of the position counts as an animation, so no fix is offered.
- For a wiggled text `size` the reach is taken on both axes, so text near a
  corner can be reported although it stays inside.
- How to fix by hand: move the node, narrow its box, or reduce the text size.

### `effects_cut_off` (layout)

A node's `effects` reach further than effect layers hold content past the
canvas, and the node has content out there, so part of what its blur would
carry onto the canvas is left out and the blur may end in a hard edge.

- Threshold: the reach of the node's blurs and drop shadows (in canvas pixels,
  after its transform) is more than 825 px (10% past the 750 px bound; a
  shorter overshoot leaves out a tail too faint to show), and the node's bounds at the
  settled frame extend more than 750 px past a canvas edge while still lying
  within that reach of the canvas.
- Inside a repeat every copy is checked; the first copy that is cut off is
  named with its copy suffix (`dot#3`) in the message.
- How to fix: reduce the blur or the node's scale, or keep what it draws
  within 750 px of the canvas.

### `repeat_too_heavy` (layout)

A repeat's copies draw so many pixels of effect layers that one frame takes
about a second or more to render. Every copy of a node with `effects` is a
layer of its own, and effects and backdrops are recomputed at every frame
even when nothing moves, so a few hundred blurred copies of a large node can
make a render very slow.

- Threshold: at the repeat's settled frame, the area of every visible copy
  of a node with `effects` or a `backdrop` inside it, each grown by the
  reach of its effects and cut at 750 px past the canvas, adds up to more
  than 60 million pixels (blurring takes roughly 11 to 19 ns per pixel on
  one core, whatever the radius, so this is about a second).
- Checked for the outermost repeat only; copies of nested repeats count
  toward it.
- The message gives the number of copies, the node with the most layer
  area, the total in millions of pixels and a rough time per frame.
- How to fix: use fewer copies, make the children with effects smaller, or
  put the effect on the repeat itself, so that all copies share one layer.

### `dash_too_dense` (layout)

A `rect`, `ellipse`, `path` or `stack` has a stroke `dash` pattern so fine that it is
drawn as a solid line.

- Threshold: at the settled frame, the dashes and gaps would cut what the
  trim leaves of the stroke into more than 100,000 pieces.
- How to fix: lengthen the dashes and gaps in `stroke.dash`, or remove
  `stroke.dash` for a solid stroke.

### `stack_overflow` (layout)

The children of a `stack` that does not `wrap` need more room than its main
size (`box.w` in a row, `box.h` in a column, or the size a stack around it
gives it) leaves them, so the last ones reach past its end.

- Threshold: the children's main sizes plus the gaps exceed the stack's
  inner main size (its size minus padding) by more than 0.01 px at a checked
  frame: the settled frame, and the first frame at or after every keyframe
  of a size or `gap` of the stack, of the stacks around it and of what it
  lays out, and of every start of a child. The earliest checked frame that
  overflows is reported (`at`), once per stack; the overflow can start
  between checked frames, so it is a frame that overflows, not necessarily
  the first. Inside a repeat, the first copy that overflows is reported.
- Wiggles of `box.w`, `box.h`, `size` or `gap` can peak between checked
  frames, so at each checked frame where one runs the stack is also laid
  out with each wiggle at its full amplitude in the direction that fits
  worse: every child longer along the main axis by its own wiggle (text
  laid out at the peak of its `size` wiggle), every gap wider by the `gap`
  wiggle, and the stack's own box (or text it stretches) smaller by its size
  wiggle, in the stacks inside it too. A stack sized by the stacks around
  it is checked against the size they give it with their own `box.w` or
  `box.h` wiggles at the peak that makes them smallest (minus padding). When
  only this worst case overflows, the message names the span the wiggles
  run in instead of a time, and `at` is left out. Drawing, `inspect
  --layout` and the other checks use the exact sizes. A stack inside a
  `repeat` is checked at the exact sizes only, and gets a `skipped` note
  saying so when size wiggles run in it.
- How to fix: set `wrap: true`, enlarge or remove the stack's main-axis box
  size (a stack without one grows with its children), or make the children
  or the `gap` smaller.

### `stack_wrap_needs_size` (layout)

A `stack` has `wrap: true` but nothing gives it a main size, so it grows
with its children and never starts a second line.

- Threshold: the stack has no `box.w` (row) or `box.h` (column), static or
  animated, and is not stretched along its main axis by a stack around it
  that has a size on that axis itself (a column with `align: "stretch"`
  gives a row child its width when the column's own width is set by its
  `box.w` or, in turn, by a stack that stretches it; a column sized by its
  content gives none).
- How to fix: give the stack `box.w` (row) or `box.h` (column), or remove
  `wrap`.

### `html_size_changes` (layout)

An `html` node without a `viewport` is laid out at the size of its box at its
start (see [format.md](format.md#html-layers)). When its box later has
another size, because `box.w` or `box.h` is animated or a stack around it
changes the size it gives it, the page is not laid out again: its capture is
stretched to the box.

- Threshold: the node's laid-out box at 17 evenly spaced frames from its
  first to its last differs from the box at its first frame by more than
  0.5 px in width or height. The frame with the largest difference is
  reported (`at`). Nodes inside a `repeat` are not checked.
- How to fix: set `viewport` to the size the page should be laid out at, or
  keep the box the same size for the node's whole life.

### `text_overlap` (layout)

Two text or captions nodes show text in the same place at the same time.

- Threshold: the content boxes of the laid-out text intersect by more than 4 px
  in both axes at a sampled frame. The check uses the space the text occupies,
  not the node's box.
- Reported once per pair on the lexicographically smaller id; the message names
  the other node.
- Frames inside a transition window are ignored for the clips on both sides
  of it, and for the text inside those clips when they are groups, so a
  crossfade between two titles or two scenes is not an overlap.
- Copies of a repeat are placed on purpose, so two boxes from different
  copies of the same repeat never count as an overlap; two text nodes inside
  the same copy still do.
- How to fix: move one of them, or end one before the other starts.

### `low_contrast` (legibility)

The text color is too close to what is behind it.

- Threshold: WCAG 2.x contrast ratio below 3.0 at the settled frame. For
  captions each cue is checked, including the active-word color. For text with
  `spans` every span color is checked and the worst ratio counts; a span with
  an opaque `highlight` is checked against the highlight color (a translucent
  highlight skips the check).
- The backdrop is, in order: the text's own `background` plate if it is opaque;
  otherwise the topmost opaque solid-color `rect` that fully covers the text, or
  the canvas background if nothing is in the way. Animated fills are evaluated
  at the sampled frame.
- **Skipped**, with a reason, when the backdrop cannot be known without looking
  at pixels:
  - the backdrop is an image, a video, an external layer, an ellipse, a path or
    a gradient;
  - the text overlaps other text that is painted earlier (`overlaps other
    text`); earlier copies of the same text in a repeat are not other text, and
    only their plates count as a backdrop;
  - it is a solid shape that only partly covers the text, is clipped or rotated,
    or is translucent (opacity or color alpha below 0.95);
  - the text itself is translucent (effective opacity below 0.95);
  - the text, or a group it is in, has `effects`, a `blend` mode or a
    `backdrop` (`text has effects`, `text has a blend mode`, or `group "card"
    around the text has a backdrop`, naming the innermost such group);
  - something painted earlier under the text has `effects`, a `blend` mode or
    a `backdrop` (`backdrop has effects`).
- The plate of another text node counts as a backdrop only when it is opaque,
  solid, a `block` plate and covers the whole text; otherwise the check is
  skipped.
- A clean lint is **not a guarantee of legibility on video or image
  backdrops**: those are reported under `skipped`, not passed. Text strokes and
  shadows are not taken into account when the backdrop is a known solid color.
- How to fix: change the text or backdrop color, or give the text a `background`
  plate.

### `small_text` (legibility)

The text is drawn smaller than it can be read comfortably on a phone.

- Threshold: rendered size below `32 * shorter side / 1080` px, where the
  shorter side is the smaller of the canvas width and height (32 px on 1080 x
  1920 and on 1920 x 1080, 16 px on 540 x 960). The size is the one used after any
  `overflow: "shrink"` and after the node's and its groups' scale; for text
  with `spans` it is the smallest span.
- How to fix: raise `size`, or shorten the text so that it fits at a larger
  size.

### `reading_speed` (legibility)

A caption cue or a text node does not stay long enough to be read.

- Threshold: more than 17 non-space graphemes per second of visible time. Visible
  time is never counted as less than one frame. A
  grapheme is what a reader sees as one character (an emoji or an accented
  letter counts once); spaces do not count. A text node is visible for its
  whole duration, a cue for the time between its `start` and `end`.
- How to fix: show the text for longer, shorten it, or split a cue.

### `wiggle_aliases` (animation)

A wiggle shakes faster than the frames can show.

- Threshold: a wiggle's `freq` above half the frame rate (15 at 30 fps). Its
  noise passes through the property's value at every whole wiggle, so at
  `freq` equal to the frame rate every frame lands on the value and nothing
  moves, and close to it the shake turns into a slow drift or a flicker.
- Reported once per node, for its fastest such wiggle, at the frame the
  wiggle starts.
- How to fix: lower `freq` to at most half the frame rate.

### `blend_in_transition` (animation)

A node with a `backdrop` or a `blend` other than `normal` is on screen while
a transition on its track runs. During a transition all clips of the track
are drawn into one layer first and that layer is then put on the canvas, so
the backdrop blurs an empty layer and the blend mode has nothing to mix
with: the glass turns clear and the blend looks like `normal` until the
transition ends.

- Threshold: the node (or a group around it) is a clip on a track with a
  transition, and the node is on screen during the transition. Both sides
  count: the clip coming in and the clip going out, and any other clip of
  the track on screen then.
- Reported once per node, for the first such transition, at the frame the
  node is first on screen during it. The message names the clip the
  transition belongs to and its time window.
- How to fix: move the node to a track of its own, above or below the one
  with the transition.

### `outside_safe_zone` (safe_zone)

Text runs into the part of the screen that a platform's interface covers.
Only checked when a safe zone is selected.

- Applies to 9:16 canvases (`width * 16 == height * 9`). On any other canvas
  the check is **skipped** with the reason
  `safe zones are defined for 9:16 only`.
- Threshold: the text's content box intersects a margin. Margins are fractions
  of the canvas size:

  | Platform | top  | bottom | left | right |
  |----------|------|--------|------|-------|
  | Shorts   | 0.10 | 0.20   | 0.04 | 0.14  |
  | Reels    | 0.12 | 0.22   | 0.04 | 0.14  |
  | TikTok   | 0.08 | 0.20   | 0.04 | 0.13  |

- **The margins are approximations** of where each platform draws its
  interface (titles, buttons, progress bars) over a video. The platforms change
  their interfaces without notice, and the real areas differ between devices
  and between feed and full-screen views, so the numbers may change in later
  versions. Treat a clean result as "probably fine", not as a promise. The
  table lives in one place in the code (`safe_zone_margins`) so tools print the
  same numbers.
- How to fix: move the text toward the center of the frame.

### `span_splits_ligature` (layout)

A ligature joins the last character of one span and the first character of the
next, so the joined glyph is drawn in the style of the earlier span and the
later span's fill, highlight or decorations do not show on it.

- Reported once when the text is laid out (not per sampled frame), only when the
  two spans look different (fill, highlight, underline or strikethrough). Fills
  are compared as resolved colors: a span that inherits the node's fill and one
  that sets the same color look alike, unless the node's fill is animated.
- How to fix: set `ligatures: false` on the spans (or the node) so the
  characters stay separate glyphs, or move the span boundary so the joined
  characters are in one span. When the spans already have `ligatures: false`,
  the join is required by the script (an Indic syllable, a required ligature)
  and only moving the boundary helps; the hint then says only that.

### `font_lacks_script` (legibility)

Text in a script that needs the font's shaping rules (Arabic, Syriac, N'Ko,
Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Telugu, Kannada,
Malayalam, Sinhala, Myanmar, Khmer, Tibetan) was shaped with a font whose
`GSUB` table has no entry for that script. The letters are drawn, but without
joining forms, conjuncts or reordering, which readers of the script see as
broken text.

- Reported once per font and script when the text is laid out, also by
  `render` (it is a warning, so rendering goes on). The path is the `font`
  field to change: the span's when the span sets its own fonts, else the
  node's. Only letters and marks count; digits and punctuation of the script
  need no rules.
- How to fix: use a font made for the script and list it before the other
  fonts for that text (in the node's or the span's `font` list).

### `letter_spacing_in_cursive_script` (layout)

The text has `letter_spacing` and letters of a cursive script (Arabic, Syriac,
N'Ko, Mandaic, Adlam, Hanifi Rohingya, Manichaean, Psalter Pahlavi, Sogdian,
Old Uyghur) next to each other in a word, or such a letter next to a tatweel
(U+0640). Spacing is not added between them, because it would break the joins, so those words look tighter than the
setting suggests. Spacing still applies around spaces and other characters.

- Reported once per script when the text is laid out. The path is the
  `letter_spacing` field that applies: the span's when the span sets its own,
  else the node's.
- How to fix: remove `letter_spacing` from the joined text, or keep it if the
  rest of the text should be spaced and the joined words may stay tight.

### `color_glyph_fallback` (legibility)

A font's color glyph (an emoji) would take too long to draw at the largest
size the text reaches (its size, animated size and every scale on the way to
the canvas; see the color font section of [format.md](format.md)), so a later
font of the list draws that character instead, at every frame of the node.
The same happens when the glyph's image is damaged in a bitmap strike that
one of the sizes the text takes draws from. The character still shows, but
not in the font that was asked for first.

- Reported once per character and font when the text is laid out (also
  when several spans or cues use the character; the message names the
  largest size it is refused at), also by `render`. The message names the character, the size, what makes the text
  that large and the font that draws it. The path is the `font` field: the
  span's when the span sets its own fonts, else the node's.
- How to fix: use a smaller size or scale (or, for a damaged image, repair
  the font), or accept the other font's glyph.

## Transforms

Positions and sizes come from the transformed layout, so text inside a scaled or
rotated group is judged where it ends up. For rotation by other than multiples
of 90 degrees the checks use the axis-aligned box around the rotated text, which
can be larger than the text itself.

## Codes outside the lint

The structural checks report errors (and a few warnings) that stop or
change rendering rather than judge the design. Each is described where its
feature is, in [format.md](format.md); the codes added with the drawing and
HTML features are:

| Codes | Described in |
| --- | --- |
| `backdrop_needs_shape` | [Effects, blend and backdrop](format.md#effects-blend-and-backdrop) |
| `invalid_mask_node`, `mask_depth` | [Masks](format.md#masks) |
| `invalid_dash`, `unsupported_text_stroke` | [Stroke styling](format.md#stroke-styling) |
| `invalid_anim_prop` for wiggles (no base value, colors), `invalid_repeat` | [Wiggle](format.md#wiggle), [Looping animations](format.md#looping-animations) |
| `text_and_spans`, `font_fallback_conflict` | [Text](format.md#text), [Rich text](format.md#rich-text) |
| `missing_glyph` (refused color glyphs), `color_glyphs_too_heavy` | [Emoji and color fonts](format.md#emoji-and-color-fonts) |
| `stack_child_needs_size`, `stack_child_offset_ignored` (warning) | [Auto layout](format.md#auto-layout) |
| `svg_invalid`, `svg_script_ignored`, `svg_animation_ignored`, `svg_external_reference_ignored`, `svg_image_ignored`, `svg_text_unsupported` (all but the first are warnings) | [SVG images](format.md#svg-images) |
| `html_load_timeout`, `html_frame_timeout`, `html_seek_failed`, `html_page_navigated`, `html_path_outside_project`, `html_files_changed_during_render`; warnings `html_network_blocked`, `html_file_missing`, `html_script_error`, `html_no_seek_target`, `html_unregistered_tweens`, `html_video_sought`, `html_cache_disabled` | [HTML layers](format.md#html-layers) |
| `import_no_composition`, `import_no_duration`; warning `html_nested_composition_unsupported` | [`import-html`](cli.md#import-html), [HyperFrames compositions](hyperframes.md) |

## What the lint does not do

- It does not look at pixels, so it cannot judge text over photos or video.
  Those cases show up under `skipped`.
- It checks sampled frames, not every frame. A problem that only exists for a
  few frames between samples can be missed.
- It does not judge taste: spacing, hierarchy and color choices are up to you.
