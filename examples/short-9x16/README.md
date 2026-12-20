# Example: a 9:16 short

An 8-second, 1080x1920, 30 fps short that uses most of the format:

- two video clips joined by a 0.5 s crossfade (`v2` starts at `"v1.end - 0.5"`);
- gradient shades over the video so the text stays readable;
- a Korean title that enters character by character (`stagger`), on line
  plates, with a small kicker label above it, both grouped in `head`;
- word-timed Korean captions whose active word turns the accent color;
- the built-in `std/lower-third@1` component;
- a local component, [`components/cta-badge@1.ffc.json`](components/cta-badge@1.ffc.json),
  that springs in at the marker `cta`, which is itself anchored on a caption
  word (the word for "subscribe" in the last cue);
- a music bed at low volume with fades;
- `tokens` for the palette, a named style (`headline`), and the inputs `title`
  and `cta_label`, which [`short.job.json`](short.job.json) fills in.

## Run it

From the repository root, after `cargo build --release`:

```sh
sh examples/short-9x16/make-assets.sh
./target/release/fastframes check examples/short-9x16/short.job.json --safe-zone shorts
mkdir -p out
./target/release/fastframes sheet examples/short-9x16/short.job.json -o out/sheet.png
./target/release/fastframes render examples/short-9x16/short.job.json -o out/short.mp4
```

`make-assets.sh` writes `assets/clip-a.mp4`, `assets/clip-b.mp4` and
`assets/music.m4a` with FFmpeg's built-in test sources (`testsrc2`,
`smptebars`, sine tones), so the example needs no downloaded media. The
`assets/` folder is not committed. Pass a directory to write the files
somewhere else.

`check --safe-zone shorts` reports no errors and no warnings. It lists two
skipped contrast checks: the lower third's plate is translucent, so the color
behind its text depends on the video and cannot be judged without pixels.

## Files

| File | |
| --- | --- |
| `short.ff.json` | The document. |
| `short.job.json` | The job: the document plus values for `title` and `cta_label`. |
| `components/cta-badge@1.ffc.json` | The call-to-action badge component. |
| `fonts/` | Pretendard Bold and Regular (SIL Open Font License 1.1, see `fonts/OFL.txt`). The repository's tests use these files too. |
| `make-assets.sh` | Generates the media. |
