//! Check-time text preparation: loading the declared fonts, laying out every
//! text node and caption cue once, fitting text to its box, and building
//! glyph outlines.
//!
//! Problems found here are the layout-stage diagnostics `Renderer::new`
//! reports.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use fastframes_doc::{
    Align as DocAlign, BreakMode as DocBreak, Category, Diagnostic, Fps, Overflow, Prop, SAnim,
    SKind, SNode, STextProps, Scene, Severity, Skipped, Target as DiagTarget, Ticks,
    TICKS_PER_SECOND,
};
use fastframes_text::{
    layout_runs_with, Align, BreakMode, ColorKind, ColorProblem, Complexity, Direction, FontDb,
    FontId, OutlineSink, ParaStyle, Run, RunStyle, TextError, TextLayout, TextWarning,
};
use serde_json::json;
use tiny_skia::{Path, PathBuilder};

use crate::cache::{Fnv, Generations};
use crate::color_glyph::{Bitmap, ColorInfo};
use crate::reach::{Reach, Turn};

#[path = "stack_fit.rs"]
mod stack_fit;

/// Slack when comparing laid-out text with its box, in pixels.
const FIT_EPS: f32 = 0.01;

/// One laid-out piece of text: the text of a `text` node, or one cue.
#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub layout: Arc<TextLayout>,
    /// The node's font size after any shrinking.
    pub size: f32,
    /// Hash of everything the layout depends on.
    pub key: u128,
}

/// The prepared text of one node.
#[derive(Clone, Debug)]
pub(crate) struct Prepared {
    /// The fonts of each span (`text`) or of every cue (`captions`, one entry).
    pub fonts: Vec<Vec<FontId>>,
    /// One block for `text`, one per cue for `captions`.
    pub blocks: Vec<Block>,
    /// `size` or `box.w` is animated: lay out again at each frame.
    pub dynamic: bool,
    /// The width the blocks are laid out in: `box.w`, the width a stack
    /// stretches the text to, or `None` for text as wide as its widest line.
    pub width: Option<f32>,
    /// For text a stack stretches: the text laid out without a width, its
    /// natural size in the stack.
    pub natural: Option<Block>,
    /// The estimated cost of the color glyphs one copy of the node draws in
    /// a frame, at the largest size and scale it reaches.
    pub color_cost: f64,
}

/// Layouts made while rendering (animated sizes, text stretched by a stack),
/// by node id, block index and the bits of size, width and height. Only a
/// cache: a block is a pure function of its key.
type Relayouts = Generations<RelayoutKey, Block>;

/// Node id, block index and the bits of size, width and height.
type RelayoutKey = (String, usize, u32, Option<u32>, Option<u32>);

/// Fewest layouts kept per generation of [`Relayouts`]; scenes with more
/// text keep two per text node (see [`layout_cap`]).
const MIN_RELAYOUTS: usize = 512;

/// Fewest natural sizes kept per generation of the stack memo.
const MIN_NATURALS: usize = 8192;

/// Bytes the two generations of each render-time memo may hold together.
/// A memo holds at most twice its per-generation cap (see
/// [`crate::cache::Generations`]), so each generation gets half.
const MEMO_BYTES: usize = 64 << 20;

/// Rough bytes of one memo entry besides its glyphs: the key, the block's
/// lines and sizes and the map's own nodes.
const ENTRY_BYTES: usize = 512;

/// Rough bytes of one laid-out glyph and its share of the line data.
const GLYPH_BYTES: usize = 64;

/// Rough bytes of one natural size in the stack memo: the key (an id of up
/// to a few dozen bytes), the size and the map's own nodes.
const NATURAL_BYTES: usize = 160;

/// Text nodes and all nodes of `scene`, counting every copy a repeat draws
/// (saturating), and the length in bytes of the longest text or cue.
fn expanded_counts(scene: &Scene) -> (usize, usize, usize) {
    fn walk(n: &SNode, copies: usize, counts: &mut (usize, usize, usize)) {
        counts.1 = counts.1.saturating_add(copies);
        if matches!(n.kind, SKind::Text(_) | SKind::Captions(_)) {
            counts.0 = counts.0.saturating_add(copies);
        }
        let longest = match &n.kind {
            SKind::Text(t) => t.text.len(),
            SKind::Captions(c) => c.cues.iter().map(|q| q.text.len()).max().unwrap_or(0),
            _ => 0,
        };
        counts.2 = counts.2.max(longest);
        let inner = match &n.kind {
            SKind::Repeat(r) => copies.saturating_mul(r.count as usize),
            _ => copies,
        };
        for sub in n.sub_nodes() {
            walk(sub, inner, counts);
        }
    }
    let mut counts = (0, 0, 0);
    for track in &scene.tracks {
        for n in &track.nodes {
            walk(n, 1, &mut counts);
        }
    }
    counts
}

/// Entries per generation of a render-time memo: enough for every layout
/// of one frame (a stretched text may need two: measured by its stack and
/// drawn), so a frame never evicts what it is still using, and at least
/// `floor`; but no more than keeps both generations within [`MEMO_BYTES`]
/// at about `entry` bytes per entry, and at least 8. A scene whose frame
/// needs more than that lays some text out again each frame instead of
/// growing the memo. So a memo holds at most [`MEMO_BYTES`], or 16 entries
/// when one entry is larger than a 16th of it.
fn layout_cap(per_frame: usize, floor: usize, entry: usize) -> usize {
    let fits = MEMO_BYTES / 2 / entry.max(1);
    per_frame.saturating_mul(2).max(floor).min(fits).max(8)
}

/// Fonts, glyph outlines and the prepared text of every node of a scene.
pub(crate) struct TextEngine {
    pub db: FontDb,
    /// Hash of the font names and data.
    pub fonts_key: u128,
    /// Glyph outlines in font units, y down; `None` for glyphs without one.
    glyphs: BTreeMap<(u32, u16), Option<Path>>,
    /// Color glyphs measured so far (bounds, layers and drawing plan). Layouts
    /// made while rendering may add to it.
    colors: Mutex<BTreeMap<(u32, u16, ColorKind), Arc<ColorInfo>>>,
    /// Color glyph estimates by glyph, scale and reach (see `estimate`).
    estimates: Mutex<BTreeMap<EstimateKey, crate::color_glyph::Estimate>>,
    /// Bitmap glyphs checked so far, by (font, glyph, strike).
    bitmaps: Mutex<Bitmaps>,
    nodes: BTreeMap<String, Prepared>,
    relayouts: Mutex<Relayouts>,
    /// Natural sizes of stack children, a cache like `relayouts`.
    pub(crate) naturals: Mutex<crate::stack::Naturals>,
    /// Text that a stack stretches to its width, laid out at its natural
    /// width until [`fit_stretched`] fits it at the stack's.
    deferred: std::collections::BTreeSet<String>,
    /// Bitmap glyphs of each node to decode once preparing found no errors.
    undecoded: Vec<(String, Vec<Image>)>,
    /// Text nodes a stack gives their width.
    stretched: std::collections::BTreeSet<String>,
    /// Layouts made by [`TextEngine::relayout`] (memo misses), for tests.
    #[cfg(test)]
    pub fits: std::sync::atomic::AtomicUsize,
    /// Text is checked against the color glyph budgets but not drawn, for
    /// tests that render many frames of costly text.
    #[cfg(test)]
    pub dry: std::sync::atomic::AtomicBool,
    /// Glyphs drawn larger than their reach allows (see `note_scale`).
    #[cfg(test)]
    pub over_scale: Mutex<Vec<String>>,
    /// Canvas width and height: no color glyph raster is larger.
    canvas: (f64, f64),
    /// How far each text node's glyphs can be scaled and turned.
    reaches: BTreeMap<String, Arc<Reach>>,
}

#[derive(Default)]
struct Bitmaps {
    states: BTreeMap<BitmapId, BitmapState>,
    /// Decoded images kept between frames, oldest first.
    kept: std::collections::VecDeque<(BitmapId, Arc<Bitmap>)>,
    bytes: usize,
}

impl TextEngine {
    pub fn prepared(&self, id: &str) -> Option<&Prepared> {
        self.nodes.get(id)
    }

    /// The outline of `glyph` in font units with y growing downwards.
    pub fn glyph(&self, font: FontId, glyph: u16) -> Option<std::borrow::Cow<'_, Path>> {
        match self.glyphs.get(&(font.0, glyph)) {
            Some(p) => p.as_ref().map(std::borrow::Cow::Borrowed),
            // A layout made at render time may use a glyph not seen at check
            // time; build it on the spot.
            None => outline(&self.db, font, glyph).map(std::borrow::Cow::Owned),
        }
    }

    pub fn units_per_em(&self, font: FontId) -> f32 {
        self.db.units_per_em(font) as f32
    }

    /// Which image the bitmap of `glyph` from strike `strike` is, and its
    /// size, from its PNG header (nothing is decoded).
    pub fn bitmap_id(&self, font: FontId, glyph: u16, strike: u16) -> Option<(BitmapId, u32, u32)> {
        let h = self.db.bitmap_header(font, glyph, strike as f32)?;
        Some(((font.0, h.offset, h.len), h.width, h.height))
    }

    /// The decoded bitmap of `glyph` from strike `strike`: kept from an
    /// earlier frame, or decoded now and kept (the oldest images give way
    /// when the cache is full). `None` when it does not decode.
    pub fn bitmap(&self, font: FontId, glyph: u16, strike: u16) -> Option<Arc<Bitmap>> {
        let (id, ..) = self.bitmap_id(font, glyph, strike)?;
        {
            let b = self.bitmaps.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(found) = b.kept.iter().find(|k| k.0 == id) {
                return Some(found.1.clone());
            }
            if b.states.get(&id) == Some(&BitmapState::Invalid) {
                return None;
            }
        }
        let decoded = crate::color_glyph::load_bitmap(&self.db, font, glyph, strike).map(Arc::new);
        let mut b = self.bitmaps.lock().unwrap_or_else(|e| e.into_inner());
        let Some(bm) = decoded else {
            b.states.insert(id, BitmapState::Invalid);
            return None;
        };
        b.states.insert(id, BitmapState::Valid);
        let bytes = bm.image.data().len();
        if bytes <= BITMAP_CACHE_BYTES {
            while b.bytes + bytes > BITMAP_CACHE_BYTES {
                let Some((_, old)) = b.kept.pop_front() else {
                    break;
                };
                b.bytes -= old.image.data().len();
            }
            b.bytes += bytes;
            b.kept.push_back((id, bm.clone()));
        }
        Some(bm)
    }

    /// Whether the bitmap of `glyph` from strike `strike` is known not to
    /// decode (it is decoded only by [`TextEngine::bitmap`]).
    ///
    /// A small image (up to 512 by 512 pixels) is decoded now: that is
    /// quick, and the layout can then give a damaged one to the next font.
    fn bitmap_damaged(&self, font: FontId, glyph: u16, strike: u16) -> bool {
        let Some((id, w, h)) = self.bitmap_id(font, glyph, strike) else {
            return true;
        };
        let state = {
            let b = self.bitmaps.lock().unwrap_or_else(|e| e.into_inner());
            b.states.get(&id).map(|s| *s == BitmapState::Invalid)
        };
        match state {
            Some(damaged) => damaged,
            None if w <= 512 && h <= 512 => self.bitmap(font, glyph, strike).is_none(),
            None => false,
        }
    }

    /// Decodes every bitmap of `images` not decoded yet; the characters
    /// whose image turned out damaged, each once.
    fn find_damaged(&self, images: &[Image]) -> Vec<(char, String)> {
        let mut damaged: Vec<(char, String)> = Vec::new();
        for i in images {
            let Some((id, ..)) = self.bitmap_id(i.font, i.glyph, i.strike) else {
                continue;
            };
            let known = self
                .bitmaps
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .states
                .get(&id)
                .copied();
            let bad = match known {
                Some(state) => state == BitmapState::Invalid,
                None => self.bitmap(i.font, i.glyph, i.strike).is_none(),
            };
            if bad && !damaged.iter().any(|d| d.0 == i.ch) {
                damaged.push((i.ch, i.field.clone()));
            }
        }
        damaged
    }

    /// What measuring the color glyph `glyph` drawn as `kind` finds, measured
    /// once.
    pub fn color_info(&self, font: FontId, glyph: u16, kind: ColorKind) -> Arc<ColorInfo> {
        let key = (font.0, glyph, kind);
        let mut colors = self.colors.lock().unwrap_or_else(|e| e.into_inner());
        colors
            .entry(key)
            .or_insert_with(|| Arc::new(crate::color_glyph::measure(&self.db, font, glyph, kind)))
            .clone()
    }

    /// Records a glyph drawn with `dev` (font units to device pixels) when
    /// its device size is over `bound` pixels per em, for tests.
    #[cfg(test)]
    pub fn note_scale(&self, id: &str, bound: f32, dev: &tiny_skia::Transform, font: FontId) {
        // The largest singular value of the linear part.
        let (a, b, c, d) = (dev.sx as f64, dev.ky as f64, dev.kx as f64, dev.sy as f64);
        let s = a * a + b * b + c * c + d * d;
        let det = a * d - b * c;
        let norm = libm::sqrt((s + libm::sqrt((s * s - 4.0 * det * det).max(0.0))) / 2.0);
        let px = norm * self.units_per_em(font) as f64;
        if px > bound as f64 * 1.001 + 1e-3 {
            self.over_scale
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(format!("{id}: {px} px per em over {bound}"));
        }
    }

    /// The largest surface the glyphs of a node with `reach` are drawn on:
    /// the canvas, or an effect layer, which reaches at most
    /// [`crate::effects::MAX_EFFECT_SPREAD`] past each side of it.
    pub fn surface(&self, reach: &Reach) -> (f64, f64) {
        let grow = if reach.effects {
            2.0 * crate::effects::MAX_EFFECT_SPREAD as f64
        } else {
            0.0
        };
        (self.canvas.0 + grow, self.canvas.1 + grow)
    }

    /// Canvas width and height.
    pub fn canvas(&self) -> (f64, f64) {
        self.canvas
    }

    /// The reach of node `id` (identity for nodes without one).
    pub fn reach(&self, id: &str) -> Arc<Reach> {
        self.reaches
            .get(id)
            .cloned()
            .unwrap_or_else(crate::reach::identity)
    }

    /// Why the color glyph `glyph` of `font`, drawn as `kind` at sizes from
    /// `sizes.0` to `sizes.1` pixels per em and then scaled and turned as far
    /// as `reach` allows, cannot be drawn, if it cannot: a bitmap of a strike
    /// one of those sizes draws from is known not to decode, its paint graph
    /// uses too large an outline, or the estimated cost or memory of drawing
    /// it once at the largest size is over the budget.
    pub fn refusal(
        &self,
        font: FontId,
        glyph: u16,
        kind: ColorKind,
        sizes: (f32, f32),
        reach: &Reach,
    ) -> Option<ColorProblem> {
        let size = sizes.1;
        match kind {
            ColorKind::Outline => return None,
            ColorKind::Bitmap { strike_ppem } => {
                let mut strikes = self.db.bitmap_strikes(font, glyph, sizes.0, sizes.1);
                if !strikes.contains(&strike_ppem) {
                    strikes.push(strike_ppem);
                }
                if strikes.iter().any(|s| self.bitmap_damaged(font, glyph, *s)) {
                    return Some(ColorProblem::Damaged);
                }
            }
            ColorKind::Colr0 | ColorKind::Colr1 => {}
        }
        let info = self.color_info(font, glyph, kind);
        if info.refused {
            return Some(ColorProblem::TooComplex(info.why));
        }
        let k = size / self.units_per_em(font);
        let e = self.estimate(font, glyph, kind, &info, k, reach);
        (!e.fits()).then_some(ColorProblem::TooMuchWork {
            px: size_px(size * reach.norm),
        })
    }

    /// The estimate of drawing a color glyph once at `k` pixels per font
    /// unit, scaled and turned as far as `reach` allows (the worst of its
    /// angles), into a raster as large as the glyph or the canvas. A bitmap
    /// adds decoding its image.
    fn estimate(
        &self,
        font: FontId,
        glyph: u16,
        kind: ColorKind,
        info: &ColorInfo,
        k: f32,
        reach: &Reach,
    ) -> crate::color_glyph::Estimate {
        let Some(b) = info.bounds else {
            return Default::default();
        };
        use crate::color_glyph::{flip, raster_extent};
        use tiny_skia::Transform;
        let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
        let surface = self.surface(reach);
        // The same transform (font units, y up, to device pixels) and
        // raster size as the check made before drawing each frame, at `c`
        // times the largest scale.
        let at = |cx: f32, cy: f32| -> crate::color_glyph::Estimate {
            let k = k * cx.max(cy);
            match &reach.turn {
                Turn::None => {
                    let (kx, ky) = (
                        k * cx / cx.max(cy) * reach.axis[0],
                        k * cy / cx.max(cy) * reach.axis[1],
                    );
                    let (w, h) = raster_extent((bw * kx) as f64, (bh * ky) as f64, surface);
                    info.estimate(&Transform::from_scale(kx, ky).pre_concat(flip()), w, h)
                }
                Turn::Angles(angles) => {
                    let kk = k * reach.norm;
                    let mut worst = crate::color_glyph::Estimate::default();
                    for a in angles {
                        let (cos, sin) = crate::layout::cos_sin(*a);
                        let base = Transform::from_row(cos, sin, -sin, cos, 0.0, 0.0)
                            .pre_scale(kk, kk)
                            .pre_concat(flip());
                        let r = crate::layout::rect_bounds(&base, b[0], -b[3], bw, bh);
                        let (w, h) =
                            raster_extent((r[2] - r[0]) as f64, (r[3] - r[1]) as f64, surface);
                        let e = info.estimate(&base, w, h);
                        worst.cost = worst.cost.max(e.cost);
                        worst.bytes = worst.bytes.max(e.bytes);
                    }
                    worst
                }
                Turn::Any => {
                    let kk = k * reach.norm;
                    let d = (libm::hypotf(bw, bh) * kk) as f64;
                    let (w, h) = raster_extent(d, d, surface);
                    info.estimate_with(&Transform::from_scale(kk, kk), w, h, true)
                }
            }
        };
        // A glyph larger than its surface costs less the larger it gets
        // (less of it shows), so a smaller scale the node also reaches may
        // cost more: scales down to where the glyph fits are tried too.
        let key = (
            font.0,
            glyph,
            kind,
            k.to_bits(),
            reach.axis.map(f32::to_bits),
            reach.norm.to_bits(),
            match &reach.turn {
                Turn::None => vec![],
                Turn::Angles(a) => a.iter().map(|a| a.to_bits()).collect(),
                Turn::Any => vec![u32::MAX],
            },
            reach.effects,
        );
        let found = self
            .estimates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied();
        let mut e = match found {
            Some(e) => e,
            None => {
                // Each axis from where the glyph fits its surface up to the
                // largest scale (a turned glyph: both axes together).
                let (lx, ly) = match &reach.turn {
                    Turn::None => (
                        ladder(0.9 * surface.0 as f32 / (bw * k * reach.axis[0])),
                        ladder(0.9 * surface.1 as f32 / (bh * k * reach.axis[1])),
                    ),
                    _ => {
                        let d = libm::hypotf(bw, bh) * k * reach.norm;
                        (ladder(0.9 * surface.0.min(surface.1) as f32 / d), vec![])
                    }
                };
                let mut e = crate::color_glyph::Estimate::default();
                let mut try_at = |cx: f32, cy: f32| {
                    let m = at(cx, cy);
                    e.cost = e.cost.max(m.cost);
                    e.bytes = e.bytes.max(m.bytes);
                };
                if ly.is_empty() {
                    for c in &lx {
                        try_at(*c, *c);
                    }
                } else {
                    for cx in &lx {
                        for cy in &ly {
                            try_at(*cx, *cy);
                        }
                    }
                }
                self.estimates
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, e);
                e
            }
        };
        if let ColorKind::Bitmap { strike_ppem } = kind {
            if let Some((_, w, h)) = self.bitmap_id(font, glyph, strike_ppem) {
                e.cost += w as f64 * h as f64 * crate::color_glyph::W_DECODE;
                e.bytes += 4.0 * w as f64 * h as f64;
            }
        }
        e
    }

    /// The estimated cost of drawing the color glyph `glyph` once at `k`
    /// pixels per font unit as far as `reach` takes it, its image's decoding
    /// not included.
    pub fn color_cost(
        &self,
        font: FontId,
        glyph: u16,
        kind: ColorKind,
        k: f32,
        reach: &Reach,
    ) -> f64 {
        let info = self.color_info(font, glyph, kind);
        let mut e = self.estimate(font, glyph, kind, &info, k, reach);
        if let ColorKind::Bitmap { strike_ppem } = kind {
            if let Some((_, w, h)) = self.bitmap_id(font, glyph, strike_ppem) {
                e.cost -= w as f64 * h as f64 * crate::color_glyph::W_DECODE;
            }
        }
        e.cost
    }

    /// Whether any prepared layout has a glyph drawn in color.
    pub fn uses_color_glyphs(&self) -> bool {
        self.nodes.values().any(|p| {
            p.blocks.iter().any(|b| {
                b.layout
                    .glyphs
                    .iter()
                    .any(|g| g.color != ColorKind::Outline)
            })
        })
    }

    /// Bounds `[x0, y0, x1, y1]` (font units, y down) of what `glyph` draws as
    /// `kind`, if anything.
    pub fn glyph_bounds(&self, font: FontId, glyph: u16, kind: ColorKind) -> Option<[f32; 4]> {
        if kind == ColorKind::Outline {
            return self.glyph(font, glyph).map(|p| {
                let b = p.bounds();
                [b.left(), b.top(), b.right(), b.bottom()]
            });
        }
        self.color_info(font, glyph, kind).bounds
    }

    /// Lays out `runs`, block `index` of node `id`, for a frame where its
    /// size or width differs from the prepared layout.
    #[allow(clippy::too_many_arguments)]
    pub fn relayout(
        &self,
        id: &str,
        index: usize,
        runs: &[RunIn<'_>],
        props: &STextProps,
        size: f32,
        w: Option<f32>,
        h: Option<f32>,
    ) -> Result<Block, TextError> {
        let key = (
            id.to_string(),
            index,
            size.to_bits(),
            w.map(f32::to_bits),
            h.map(f32::to_bits),
        );
        let found = self
            .relayouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key);
        if let Some(b) = found {
            return Ok(b);
        }
        #[cfg(test)]
        self.fits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let b = match fit_text(self, runs, props, size, w, h, &self.reach(id)) {
            Fitted::Fits(b) | Fitted::Shrunk(b) | Fitted::Overflows(b) => b,
            Fitted::Failed(e) => return Err(e),
        };
        self.relayouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, b.clone());
        Ok(b)
    }

    /// Layouts kept by the render-time memo, and its size per generation.
    #[cfg(test)]
    pub(crate) fn relayouts_kept(&self) -> (usize, usize) {
        let m = self
            .relayouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (m.len(), m.cap())
    }
}

/// Font, glyph, kind, pixels per font unit, and the reach's axes, norm,
/// turn and effects (bits).
type EstimateKey = (u32, u16, ColorKind, u32, [u32; 2], u32, Vec<u32>, bool);

/// Most times text using damaged bitmap images is prepared again, each time
/// with the next font for them.
const MOST_FONT_ROUNDS: usize = 4;

/// Most scales per axis a color glyph larger than its surface is estimated
/// at (see `TextEngine::estimate`), from where it fits up.
const MOST_SCALES: usize = 16;

/// Factors of a scale from `fits` (where a glyph fits its surface) up to 1,
/// 1 included, in steps of at most 1.25 (fewer, longer steps when `fits` is
/// very small); just 1 when the glyph fits at 1.
fn ladder(fits: f32) -> Vec<f32> {
    if !(fits.is_finite() && fits > 0.0 && fits < 1.0) {
        return vec![1.0];
    }
    let n = (libm::logf(1.0 / fits) / libm::logf(1.25))
        .ceil()
        .clamp(1.0, MOST_SCALES as f32);
    let step = libm::powf(1.0 / fits, 1.0 / n);
    let mut out: Vec<f32> = (0..n as usize)
        .map(|i| fits * libm::powf(step, i as f32))
        .collect();
    out.push(1.0);
    out
}

/// A font size in whole pixels, rounded up.
pub(crate) fn size_px(size: f32) -> u32 {
    if size.is_finite() && size > 0.0 {
        // Products of scales are rounded first: 800 x 2.4 is 1,920 px.
        let size = (size as f64 * 1000.0).round() / 1000.0;
        size.ceil().min(u32::MAX as f64) as u32
    } else {
        0
    }
}

/// Builds the text engine for `scene` with the supplied fonts, adding the
/// layout diagnostics to `diags`.
/// The warning `span_splits_ligature` when a glyph formed across a span boundary
/// hides the look of the later span (its fill, highlight or decorations differ).
fn split_ligature(
    d: &Diags,
    spans: &[fastframes_doc::SSpan],
    layout: &fastframes_text::TextLayout,
) -> Option<Diagnostic> {
    let fill_animated = d
        .node
        .common
        .anims
        .iter()
        .any(|a| a.prop == Prop::Fill && !a.keys.is_empty());
    let mut start = 0usize;
    let mut starts = Vec::with_capacity(spans.len());
    for s in spans {
        starts.push(start);
        start += s.text.len();
    }
    for k in 1..spans.len() {
        let span = &spans[k];
        let at = starts[k] as u32;
        let first = span.text.chars().next();
        if first.is_none_or(|c| c == '\n' || c == '\r') {
            continue;
        }
        if layout.glyphs.iter().any(|g| g.byte == at) {
            continue;
        }
        // The glyph that took the span's first character.
        let Some(g) = layout
            .glyphs
            .iter()
            .filter(|g| g.byte < at)
            .max_by_key(|g| g.byte)
        else {
            continue;
        };
        let owner = &spans[(g.run as usize).min(spans.len() - 1)];
        // Fills are resolved: a span that inherits the node fill and one that
        // sets the same color look alike, unless the node fill is animated.
        let same_fill = owner.fill == span.fill
            && (owner.inherits_fill == span.inherits_fill || !fill_animated);
        let same_look = same_fill
            && owner.highlight == span.highlight
            && owner.underline == span.underline
            && owner.strike == span.strike;
        if same_look {
            continue;
        }
        return Some(d.make(
            "span_splits_ligature",
            Severity::Warning,
            &format!("/spans/{k}"),
            format!(
                "text \"{}\": the font joins the end of span {} and the start of span {k} into one glyph, which is drawn in the style of span {} (span {k}'s fill, highlight and decorations do not show on it)",
                d.node.id,
                g.run,
                g.run
            ),
            if owner.ligatures || span.ligatures {
                vec![
                    "Set `ligatures` to false on the spans so the characters stay separate glyphs."
                        .into(),
                    "Or move the span boundary so the joined characters are in one span.".into(),
                ]
            } else {
                // Required forms (an Indic syllable, a required ligature) join
                // even without ligatures.
                vec!["Move the span boundary so the joined characters are in one span: the font joins them even with `ligatures` off.".into()]
            },
        ));
    }
    None
}

/// Whether a bitmap glyph's image decodes, once known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BitmapState {
    Invalid,
    Valid,
}

/// A bitmap glyph's image: font, and offset and length of its PNG in the
/// font data. Glyphs that share an image share it.
pub(crate) type BitmapId = (u32, usize, usize);

/// Most bytes of decoded bitmap glyphs kept between frames.
const BITMAP_CACHE_BYTES: usize = 64 << 20;

pub(crate) fn prepare(
    scene: &Scene,
    fonts: &[(String, Arc<Vec<u8>>)],
    diags: &mut Vec<Diagnostic>,
    skipped: &mut Vec<Skipped>,
) -> TextEngine {
    let mut db = FontDb::new();
    let mut h = Fnv::new();
    for name in scene.fonts.keys() {
        let target = Some(DiagTarget {
            kind: "font".into(),
            id: name.clone(),
        });
        let path = format!("/assets/fonts/{}", pointer_escape(name));
        let Some((_, data)) = fonts.iter().find(|(n, _)| n == name) else {
            diags.push(Diagnostic {
                code: "font_not_loaded".into(),
                severity: Severity::Error,
                category: Category::Structure,
                path,
                target,
                message: format!("font \"{name}\" is declared but was not loaded"),
                next: vec![format!(
                    "Make sure the file `{}` exists and is passed to the renderer.",
                    scene.fonts[name]
                )],
                fix: None,
                at: None,
            });
            continue;
        };
        match db.add(name, data.clone()) {
            Ok(_) => {
                h.str(name);
                h.bulk(data);
            }
            Err(e) => diags.push(Diagnostic {
                code: "invalid_font".into(),
                severity: Severity::Error,
                category: Category::Structure,
                path,
                target,
                message: format!("font \"{name}\" cannot be used: {e}"),
                next: vec!["Use an OpenType (.otf) or TrueType (.ttf) font file.".into()],
                fix: None,
                at: None,
            }),
        }
    }
    let (texts, all, longest) = expanded_counts(scene);
    // A block holds about one glyph per byte of text at most.
    let block_bytes = ENTRY_BYTES.saturating_add(longest.saturating_mul(GLYPH_BYTES));
    let mut engine = TextEngine {
        db,
        fonts_key: h.finish(),
        glyphs: BTreeMap::new(),
        colors: Mutex::new(BTreeMap::new()),
        estimates: Mutex::new(BTreeMap::new()),
        bitmaps: Mutex::new(Bitmaps::default()),
        nodes: BTreeMap::new(),
        relayouts: Mutex::new(Relayouts::new(layout_cap(
            texts,
            MIN_RELAYOUTS,
            block_bytes,
        ))),
        naturals: Mutex::new(crate::stack::Naturals::new(layout_cap(
            all,
            MIN_NATURALS,
            NATURAL_BYTES,
        ))),
        #[cfg(test)]
        fits: std::sync::atomic::AtomicUsize::new(0),
        #[cfg(test)]
        dry: std::sync::atomic::AtomicBool::new(false),
        #[cfg(test)]
        over_scale: Mutex::new(Vec::new()),
        deferred: std::collections::BTreeSet::new(),
        undecoded: Vec::new(),
        stretched: std::collections::BTreeSet::new(),
        canvas: (scene.canvas.width as f64, scene.canvas.height as f64),
        reaches: crate::reach::reaches(scene)
            .into_iter()
            .map(|(k, v)| (k, Arc::new(v)))
            .collect(),
    };
    let fonts_ok = !diags.iter().any(|d| d.severity == Severity::Error);
    let fps = scene.canvas.fps;
    for track in &scene.tracks {
        for node in &track.nodes {
            prepare_node(&mut engine, node, fps, fonts_ok, false, diags, skipped);
        }
    }
    stack_fit::fit_stretched(&mut engine, scene, diags, skipped);
    check_frame_colors(&engine, scene, diags);
    // Large bitmap images are decoded once, to find damaged ones, only when
    // nothing was refused: a document over the budgets is refused from the
    // images' headers alone. Text using a damaged one is prepared again,
    // which gives the glyph to the next font for the whole animation (and
    // checks the frames again); text a stack gives its width cannot be, and
    // is refused.
    for _ in 0..MOST_FONT_ROUNDS {
        let undecoded = std::mem::take(&mut engine.undecoded);
        if diags.iter().any(|d| d.severity == Severity::Error) {
            break;
        }
        let mut again = false;
        for (id, images) in undecoded {
            let damaged = engine.find_damaged(&images);
            if damaged.is_empty() {
                continue;
            }
            let Some(node) = find_node(scene, &id) else {
                continue;
            };
            if !engine.stretched.contains(&id) {
                let ours = |t: &Option<DiagTarget>| t.as_ref().is_some_and(|t| t.id == id);
                diags.retain(|d| !ours(&d.target));
                skipped.retain(|s| !ours(&s.target));
                engine.nodes.remove(&id);
                prepare_node(&mut engine, node, fps, true, false, diags, skipped);
                again = true;
                continue;
            }
            let d = Diags {
                node,
                reach: engine.reach(&id),
            };
            for (ch, field) in damaged {
                let e = TextError::MissingGlyph {
                    chars: vec![ch],
                    unusable: vec![(ch, ColorProblem::Damaged)],
                };
                diags.push(d.text_error(&e, &field));
            }
        }
        if !again {
            break;
        }
        check_frame_colors(&engine, scene, diags);
    }
    engine.undecoded.clear();
    // Outlines of every glyph the prepared layouts use (with the layers of color
    // glyphs) and the bounds of color glyphs, built once.
    let mut wanted: Vec<(FontId, u16)> = Vec::new();
    let mut colored: Vec<(FontId, u16, ColorKind)> = Vec::new();
    for p in engine.nodes.values() {
        for b in &p.blocks {
            for g in &b.layout.glyphs {
                wanted.push((g.font, g.id));
                if g.color != ColorKind::Outline {
                    colored.push((g.font, g.id, g.color));
                }
            }
        }
    }
    colored.sort();
    colored.dedup();
    for (font, id, kind) in colored {
        let info = engine.color_info(font, id, kind);
        wanted.extend(info.outlines.iter().map(|l| (font, *l)));
    }
    for (font, id) in wanted {
        if let std::collections::btree_map::Entry::Vacant(e) = engine.glyphs.entry((font.0, id)) {
            e.insert(outline(&engine.db, font, id));
        }
    }
    engine
}

fn pointer_escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

/// Prepares the text of `node` and everything inside it. `stretched` says
/// that a stack gives the node its width (a column stack with
/// `align: "stretch"`).
fn prepare_node(
    engine: &mut TextEngine,
    node: &SNode,
    fps: Fps,
    fonts_ok: bool,
    stretched: bool,
    diags: &mut Vec<Diagnostic>,
    skipped: &mut Vec<Skipped>,
) {
    if let Some(mask) = &node.common.mask {
        for m in &mask.nodes {
            prepare_node(engine, m, fps, fonts_ok, false, diags, skipped);
        }
    }
    let props = match &node.kind {
        SKind::Group { children, .. } | SKind::Repeat(fastframes_doc::SRepeat { children, .. }) => {
            for child in children {
                prepare_node(engine, child, fps, fonts_ok, false, diags, skipped);
            }
            return;
        }
        SKind::Stack(st) => {
            let gives_width = st.direction == fastframes_doc::StackDirection::Column
                && st.align == fastframes_doc::StackAlign::Stretch;
            for child in &st.children {
                prepare_node(engine, child, fps, fonts_ok, gives_width, diags, skipped);
            }
            return;
        }
        SKind::Text(t) => &t.props,
        SKind::Captions(c) => &c.props,
        _ => return,
    };
    let d = Diags {
        node,
        reach: engine.reach(&node.id),
    };
    let animated_w = node
        .common
        .anims
        .iter()
        .any(|a| a.prop == Prop::BoxW && a.animates());
    let w = node.common.boxx.w;
    // Text in a column that stretches it gets its width from the stack: it
    // is laid out at its natural width here, and fitted and checked at the
    // stack's width once every node is prepared.
    if stretched {
        engine.stretched.insert(node.id.clone());
    }
    let deferred = stretched && w.is_none() && !animated_w && matches!(node.kind, SKind::Text(_));
    if w.is_none() && !animated_w {
        if matches!(node.kind, SKind::Captions(_)) {
            diags.push(d.make(
                "missing_box_width",
                Severity::Error,
                "/box",
                format!(
                    "captions \"{}\" have no `box.w`; captions need a width to wrap in",
                    node.id
                ),
                vec!["Give the node a `box.w`.".into()],
            ));
            return;
        }
        if props.overflow == Overflow::Shrink && !stretched {
            let mut diag = d.make(
                "shrink_needs_width",
                Severity::Error,
                "/overflow",
                format!(
                    "text \"{}\" has `overflow: \"shrink\"` but no width to shrink into: without `box.w` it is as wide as its text",
                    node.id
                ),
                vec![
                    "Give the node a `box.w` to shrink the text into.".into(),
                    "Or remove `overflow` so the text keeps its size.".into(),
                ],
            );
            if !d.in_component() {
                diag.fix = Some(vec![json!({
                    "op": "set", "id": node.id, "path": "overflow", "value": null
                })]);
            }
            diags.push(diag);
            return;
        }
    }
    // An animated width without a static one starts from its first value.
    let w = match (w, animated_w) {
        (Some(w), _) => Some(w),
        (None, true) => {
            Some(crate::eval::wiggle_span(&node.common.anims, Prop::BoxW, Ticks(0), 0.0).0)
        }
        (None, false) => None,
    };
    if !fonts_ok {
        // The font problems are already reported; laying out would only
        // repeat them.
        return;
    }
    let ids = |names: &mut dyn Iterator<Item = &String>| -> Option<Vec<FontId>> {
        names.map(|n| engine.db.id(n)).collect()
    };
    // The resolver reports undeclared fonts.
    let fonts: Vec<Vec<FontId>> = match &node.kind {
        SKind::Text(t) => {
            let Some(f) = t
                .spans
                .iter()
                .map(|s| ids(&mut s.fonts.iter()))
                .collect::<Option<Vec<_>>>()
            else {
                return;
            };
            f
        }
        _ => {
            let Some(f) = ids(&mut std::iter::once(&props.font).chain(props.fallback.iter()))
            else {
                return;
            };
            vec![f]
        }
    };
    if fonts.iter().any(Vec::is_empty) {
        return;
    }
    let texts = node_runs(node, &fonts);
    let h = node.common.boxx.h;
    let dynamic = node
        .common
        .anims
        .iter()
        .any(|a| matches!(a.prop, Prop::Size | Prop::BoxW) && a.animates());
    // A layout that changes over time (an animated size or box, or a width a
    // stack gives) places glyphs at other sub-pixel positions than the one
    // checked: each color glyph is priced as a raster of its own.
    let rewraps = dynamic
        || stretched
        || node
            .common
            .anims
            .iter()
            .any(|a| a.prop == Prop::BoxH && a.animates());
    if rewraps && engine.reach(&node.id).exact {
        let mut r = (*engine.reach(&node.id)).clone();
        r.exact = false;
        engine.reaches.insert(node.id.clone(), Arc::new(r));
    }
    // Color glyphs are chosen and checked at the largest size the node
    // reaches.
    if node
        .common
        .anims
        .iter()
        .any(|a| a.prop == Prop::Size && a.animates())
        && props.size > 0.0
    {
        let grow = (largest_size(node, props, fps) / props.size).max(1.0);
        let low = (smallest_size(node, props, fps) / props.size).clamp(0.0, 1.0);
        let mut r = (*engine.reach(&node.id)).clone();
        r.grow = if grow.is_finite() { grow } else { f32::MAX };
        r.low = if low.is_finite() { low } else { 0.0 };
        engine.reaches.insert(node.id.clone(), Arc::new(r));
    }
    // Text that shrinks into a width or height that changes over time (or
    // that a stack gives it) may be drawn at any size down to `min_size`:
    // its glyphs are chosen for every size from there up.
    if props.overflow == Overflow::Shrink && rewraps && props.size > 0.0 {
        let floor = props.min_size.unwrap_or(props.size / 2.0).min(props.size) / props.size;
        let r = engine.reach(&node.id);
        if floor.is_finite() && floor < r.low {
            let mut r = (*r).clone();
            r.low = floor.max(0.0);
            engine.reaches.insert(node.id.clone(), Arc::new(r));
        }
    }
    let reach = engine.reach(&node.id);
    let d = Diags {
        node,
        reach: reach.clone(),
    };
    let mut blocks = Vec::new();
    let mut failed = false;
    let mut shrunk: Vec<(usize, f32)> = Vec::new();
    let mut color_cost = 0.0;
    {
        let mut found = Vec::new();
        for (k, (field, runs)) in texts.iter().enumerate() {
            let at = cue_time(node, k);
            let cue = matches!(node.kind, SKind::Captions(_)).then_some(k);
            match fit_text(engine, runs, props, props.size, w, h, &reach) {
                Fitted::Fits(b) => blocks.push(b),
                Fitted::Shrunk(b) => {
                    if !deferred {
                        shrunk.push((k, b.size));
                    }
                    blocks.push(b);
                }
                Fitted::Overflows(b) => {
                    match props.overflow {
                        _ if deferred => {}
                        Overflow::Visible => {}
                        _ => {
                            failed = true;
                            let mut diag = d.overflow(props, &b, w, h, cue);
                            diag.at = at;
                            found.push(diag);
                        }
                    }
                    blocks.push(b);
                }
                Fitted::Failed(e) => {
                    failed = true;
                    let mut diag = d.text_error(&e, field);
                    diag.at = at;
                    found.push(diag);
                }
            }
        }
        // Every color glyph a layout uses can be drawn once at the largest
        // size and scale the node reaches: the layout gave the others to the
        // next font. Together, the distinct color glyph rasters of a node
        // must stay within the node budget.
        let mut images = Vec::new();
        if !failed {
            match check_colors(
                engine,
                &d,
                node,
                props,
                &texts,
                &blocks,
                dynamic,
                w,
                h,
                fps,
                &mut found,
                &mut images,
            ) {
                Some(c) => color_cost = c,
                None => failed = true,
            }
        }
        // Within the budgets, also those of each frame, large images are
        // decoded once to find damaged ones (see `prepare`).
        if !failed && !images.is_empty() {
            engine.undecoded.push((node.id.clone(), images));
        }
        diags.extend(found);
    }
    // A ligature across a span boundary draws in the style of the earlier span.
    if let (SKind::Text(t), Some(b)) = (&node.kind, blocks.first()) {
        if !failed {
            if let Some(diag) = split_ligature(&d, &t.spans, &b.layout) {
                diags.push(diag);
            }
        }
    }
    // Complex-script text shaped with a font that has no rules for it, and
    // letter spacing left out inside joined words.
    if !failed {
        let mut seen: Vec<&TextWarning> = Vec::new();
        for b in &blocks {
            for w in &b.layout.warnings {
                let same = |o: &&TextWarning| match (*o, w) {
                    (
                        TextWarning::FontLacksScript {
                            font: a, script: s, ..
                        },
                        TextWarning::FontLacksScript {
                            font: b, script: t, ..
                        },
                    ) => a == b && s == t,
                    (
                        TextWarning::SpacingInCursiveScript { script: s, .. },
                        TextWarning::SpacingInCursiveScript { script: t, .. },
                    ) => s == t,
                    // Once per character and font (spans and cues may
                    // repeat it): at the largest size it is refused at.
                    (
                        TextWarning::ColorFallback {
                            ch: a, refused: f, ..
                        },
                        TextWarning::ColorFallback {
                            ch: b, refused: g, ..
                        },
                    ) => a == b && f == g,
                    _ => false,
                };
                let px = |w: &TextWarning| match w {
                    TextWarning::ColorFallback {
                        problem: ColorProblem::TooMuchWork { px },
                        ..
                    } => *px,
                    _ => 0,
                };
                match seen.iter().position(same) {
                    None => seen.push(w),
                    Some(i) if px(w) > px(seen[i]) => seen[i] = w,
                    Some(_) => {}
                }
            }
        }
        // The span that sets `field` itself, or the node.
        let field_of = |run: u32, field: &str, own: &dyn Fn(&fastframes_doc::SSpan) -> bool| {
            match &node.kind {
                SKind::Text(t) => match t.spans.get(run as usize) {
                    Some(span) if t.has_spans && own(span) => {
                        format!("/spans/{run}/{field}")
                    }
                    _ => format!("/{field}"),
                },
                _ => format!("/{field}"),
            }
        };
        let node_fonts: Vec<String> = std::iter::once(props.font.clone())
            .chain(props.fallback.iter().cloned())
            .collect();
        for w in seen {
            let mut diag = match w {
                TextWarning::FontLacksScript { font, script, run } => {
                    let name = engine.db.name(*font);
                    d.make(
                        "font_lacks_script",
                        Severity::Warning,
                        &field_of(*run, "font", &|s| s.fonts != node_fonts),
                        format!(
                            "{} \"{}\": font \"{name}\" has no shaping rules for the {script} script, so its {script} text is drawn without joining or reordering",
                            kind_word(node),
                            node.id
                        ),
                        vec![format!(
                            "Use a font made for the {script} script for this text, listed before \"{name}\" in the `font` list."
                        )],
                    )
                }
                TextWarning::SpacingInCursiveScript { script, run } => d.make(
                    "letter_spacing_in_cursive_script",
                    Severity::Warning,
                    &field_of(*run, "letter_spacing", &|s| {
                        s.letter_spacing != props.letter_spacing
                    }),
                    format!(
                        "{} \"{}\": {script} letters join within a word, so `letter_spacing` is not added between them; it applies only around spaces and other characters",
                        kind_word(node),
                        node.id
                    ),
                    vec![
                        "Remove `letter_spacing` from the joined text, or keep it knowing joined words stay as tight as the font draws them.".into(),
                    ],
                ),
                TextWarning::ColorFallback {
                    ch,
                    refused,
                    used,
                    problem,
                    run,
                } => {
                    // A damaged image (at one of the sizes the text takes):
                    // the next font draws it at every frame.
                    if *problem == ColorProblem::Damaged {
                        let diag = d.make(
                            "color_glyph_fallback",
                            Severity::Warning,
                            &field_of(*run, "font", &|s| s.fonts != node_fonts),
                            format!(
                                "{} \"{}\": the color glyph for {} in font \"{}\" has a damaged image (at a size the text is drawn at), so font \"{}\" draws it at every frame",
                                kind_word(node),
                                node.id,
                                describe_chars(&[*ch]),
                                engine.db.name(*refused),
                                engine.db.name(*used),
                            ),
                            vec![format!(
                                "Repair the image in font \"{}\", or keep the glyph of \"{}\".",
                                engine.db.name(*refused),
                                engine.db.name(*used)
                            )],
                        );
                        let mut diag = diag;
                        diag.category = Category::Legibility;
                        diags.push(diag);
                        continue;
                    }
                    // Only a refusal that depends on the size is worth a
                    // warning: the others are never drawn from that font.
                    let ColorProblem::TooMuchWork { px } = problem else {
                        continue;
                    };
                    let mut next = vec![format!(
                        "Use a smaller size to draw it with \"{}\", or keep the glyph of \"{}\".",
                        engine.db.name(*refused),
                        engine.db.name(*used)
                    )];
                    for hint in d.reach.hints() {
                        next.push(format!("Or {hint}."));
                    }
                    d.make(
                        "color_glyph_fallback",
                        Severity::Warning,
                        &field_of(*run, "font", &|s| s.fonts != node_fonts),
                        format!(
                            "{} \"{}\": the color glyph for {} in font \"{}\" is too complex to draw at {px} px{}, so font \"{}\" draws it at every frame",
                            kind_word(node),
                            node.id,
                            describe_chars(&[*ch]),
                            engine.db.name(*refused),
                            d.reach.after(),
                            engine.db.name(*used),
                        ),
                        next,
                    )
                }
            };
            if matches!(
                diag.code.as_str(),
                "font_lacks_script" | "color_glyph_fallback"
            ) {
                diag.category = Category::Legibility;
            }
            diags.push(diag);
        }
    }
    // An animated height alone does not lay the text out again, so only the
    // `error` mode can be decided for it here.
    let animated_h = node
        .common
        .anims
        .iter()
        .any(|a| a.prop == Prop::BoxH && a.animates());
    let check_frames = !deferred && checks_frames(props, dynamic, animated_h);
    if check_frames && !failed {
        let samples = dynamic_samples(node, fps);
        let anims = &node.common.anims;
        let at: Vec<Sample> = samples
            .times
            .iter()
            .map(|&t| Sample {
                local: t,
                width: w.map(|w| {
                    let base = crate::eval::wiggle_span(anims, Prop::BoxW, t, w).0;
                    (worst(anims, Prop::BoxW, t, w, -1.0), base)
                }),
                window: None,
            })
            .collect();
        let found = dynamic_overflow(engine, node, props, &texts, h, &at, &d);
        if let Some(diag) = found {
            failed = true;
            diags.push(diag);
        } else if samples.frames_checked < samples.frames {
            skipped.push(Skipped {
                check: "text_overflow".into(),
                target: Some(DiagTarget {
                    kind: "node".into(),
                    id: node.id.clone(),
                }),
                reason: format!(
                    "checked at {} of {} frames while it animates (every keyframe and up to {PER_SEGMENT} frames between two keyframes); an overflow between them may be missed",
                    samples.frames_checked, samples.frames
                ),
            });
        }
    }
    if !shrunk.is_empty() {
        let smallest = shrunk.iter().map(|s| s.1).fold(f32::INFINITY, f32::min);
        let message = match node.kind {
            SKind::Captions(_) => format!(
                "{} of {} cues of \"{}\" were shrunk to fit the box, the smallest from {} px to {} px",
                shrunk.len(),
                texts.len(),
                node.id,
                props.size,
                smallest
            ),
            _ => format!(
                "text of \"{}\" was shrunk from {} px to {} px to fit its box",
                node.id, props.size, smallest
            ),
        };
        diags.push(d.make(
            "text_shrunk",
            Severity::Warning,
            "/size",
            message,
            vec!["Shorten the text or enlarge the box to keep the full size.".into()],
        ));
    }
    if !failed {
        engine.nodes.insert(
            node.id.clone(),
            Prepared {
                natural: deferred.then(|| blocks.first().cloned()).flatten(),
                fonts,
                blocks,
                dynamic,
                width: w,
                color_cost,
            },
        );
        if deferred {
            engine.deferred.insert(node.id.clone());
        }
    }
}

/// Whether text is checked for overflow frame by frame: its size or width
/// changes over time (`changing`), or, in the `error` mode, its height.
fn checks_frames(props: &STextProps, changing: bool, animated_h: bool) -> bool {
    match props.overflow {
        Overflow::Visible => false,
        Overflow::Error => changing || animated_h,
        Overflow::Shrink => changing,
    }
}

/// `missing_glyph` when the distinct color glyph rasters of a block of
/// `blocks` are over the node budget at the largest size an animated `size`
/// reaches (laid out in `w` and `h`) and the largest scale its transforms
/// reach. The most a block costs, or `None` when one was reported. The
/// bitmap glyphs the blocks use are added to `images`.
#[allow(clippy::too_many_arguments)]
fn check_colors(
    engine: &TextEngine,
    d: &Diags<'_>,
    node: &SNode,
    props: &STextProps,
    texts: &[(String, Vec<RunIn<'_>>)],
    blocks: &[Block],
    dynamic: bool,
    w: Option<f32>,
    h: Option<f32>,
    fps: Fps,
    diags: &mut Vec<Diagnostic>,
    images: &mut Vec<Image>,
) -> Option<f64> {
    let mut failed = false;
    let mut most = 0.0f64;
    let largest = if dynamic {
        largest_size(node, props, fps)
    } else {
        props.size
    };
    let reach = &d.reach;
    for (k, b) in blocks.iter().enumerate() {
        let Some((field, runs)) = texts.get(k) else {
            continue;
        };
        let grown;
        let block = if largest > b.size && dynamic {
            match fit_text(engine, runs, props, largest, w, h, reach) {
                Fitted::Fits(b) | Fitted::Shrunk(b) | Fitted::Overflows(b) => {
                    grown = b;
                    &grown
                }
                Fitted::Failed(e) => {
                    failed = true;
                    let mut diag = d.text_error(&e, field);
                    diag.at = cue_time(node, k);
                    diags.push(diag);
                    continue;
                }
            }
        } else {
            b
        };
        let text: String = runs.iter().map(|r| r.text).collect();
        for (l, laid) in [(&b.layout, b.size), (&block.layout, block.size)] {
            // From the size laid out (shrunk, perhaps) back to the node's.
            let to_node = if laid > 0.0 { props.size / laid } else { 1.0 };
            for g in &l.glyphs {
                if let ColorKind::Bitmap { strike_ppem } = g.color {
                    // Every strike the sizes the node takes draw from.
                    let mut strikes = engine.db.bitmap_strikes(
                        g.font,
                        g.id,
                        g.size * to_node * reach.low.min(1.0),
                        g.size * to_node * reach.grow.max(1.0),
                    );
                    strikes.push(strike_ppem);
                    for strike in strikes {
                        let same =
                            |i: &Image| (i.font, i.glyph, i.strike) == (g.font, g.id, strike);
                        if !images.iter().any(same) {
                            let ch = text
                                .get(g.byte as usize..)
                                .and_then(|t| t.chars().next())
                                .unwrap_or('\u{FFFD}');
                            images.push(Image {
                                font: g.font,
                                glyph: g.id,
                                strike,
                                ch,
                                field: field.clone(),
                            });
                        }
                    }
                }
            }
        }
        let (cost, chars) = color_load(engine, &block.layout, &text, props.shadow.is_some(), reach);
        most = most.max(cost);
        if cost > crate::color_glyph::NODE_BUDGET {
            failed = true;
            let mut next = vec![
                "Use a smaller size or fewer different color glyphs in this node.".to_string(),
            ];
            for hint in reach.hints() {
                next.push(format!("Or {hint}."));
            }
            next.push("Or list a font that draws some of them without color first.".into());
            let mut diag = d.make(
                "missing_glyph",
                Severity::Error,
                field,
                format!(
                    "{} \"{}\" has more color glyphs than can be drawn together at {} px{}: {}",
                    kind_word(node),
                    node.id,
                    size_px(block.size * reach.norm),
                    reach.after(),
                    describe_chars(&chars)
                ),
                next,
            );
            diag.at = cue_time(node, k);
            diags.push(diag);
        }
    }
    (!failed).then_some(most)
}

/// `color_glyphs_too_heavy` when the color glyphs of the text that can be on
/// screen together cost more than [`crate::color_glyph::FRAME_BUDGET`]: the
/// cost of each node at the largest size and scale it reaches, times its
/// repeat copies, summed over the nodes whose times (later by repeat
/// delays) overlap, at the worst moment.
fn check_frame_colors(engine: &TextEngine, scene: &Scene, diags: &mut Vec<Diagnostic>) {
    let mut events: Vec<(i64, i32, f64, &str)> = Vec::new();
    for (id, p) in &engine.nodes {
        if p.color_cost <= 0.0 {
            continue;
        }
        let r = engine.reach(id);
        for show in &r.shows {
            let [from, to] = show.window;
            if from >= to {
                continue;
            }
            let cost = p.color_cost * show.copies;
            // Ends sort before starts at the same time: the end is excluded.
            events.push((from, 1, cost, id.as_str()));
            events.push((to, 0, cost, id.as_str()));
        }
    }
    events.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut on: Vec<(&str, f64)> = Vec::new();
    let (mut worst, mut at, mut heaviest) = (0.0f64, 0i64, Vec::new());
    for (t, start, cost, id) in events {
        if start == 1 {
            on.push((id, cost));
            let total: f64 = on.iter().map(|o| o.1).sum();
            if total > worst {
                worst = total;
                at = t;
                heaviest = on.clone();
            }
        } else if let Some(i) = on.iter().position(|o| o.0 == id) {
            on.remove(i);
        }
    }
    if worst <= crate::color_glyph::FRAME_BUDGET {
        return;
    }
    heaviest.sort_by(|a, b| b.1.total_cmp(&a.1));
    let seconds = at.max(0) as f64 / TICKS_PER_SECOND as f64;
    let names: Vec<String> = heaviest
        .iter()
        .take(3)
        .map(|(id, cost)| {
            let r = engine.reach(id);
            let copies = if r.copies > 1.0 {
                format!(" ({} copies)", r.copies)
            } else {
                String::new()
            };
            format!("\"{id}\"{copies} {}", share(*cost, worst))
        })
        .collect();
    let top: f64 = heaviest.iter().take(3).map(|h| h.1).sum();
    let names = if heaviest.len() > 3 {
        format!(
            "{} (these {} of {} nodes: {})",
            names.join(", "),
            names.len(),
            heaviest.len(),
            share(top, worst)
        )
    } else {
        names.join(", ")
    };
    let first = heaviest.first().map_or("", |h| h.0);
    let Some(node) = find_node(scene, first) else {
        return;
    };
    let d = Diags {
        node,
        reach: engine.reach(first),
    };
    let mut diag = d.make(
        "color_glyphs_too_heavy",
        Severity::Error,
        "",
        format!(
            "the color glyphs on screen together at {seconds:.2} s are estimated to take up to {:.0} s to draw in one frame, {:.1} times the most a frame may take; most of it: {}",
            worst * 0.6e-9,
            worst / crate::color_glyph::FRAME_BUDGET,
            names
        ),
        vec![
            "Use fewer or smaller color glyphs (emoji) in these nodes.".into(),
            "Or draw fewer copies of them (a lower repeat `count`), or show them at different times.".into(),
        ],
    );
    diag.at = Some(seconds);
    diags.push(diag);
}

/// The node `id` of `scene`, searched through groups, stacks, repeats and
/// masks.
fn find_node<'a>(scene: &'a Scene, id: &str) -> Option<&'a SNode> {
    fn find<'a>(n: &'a SNode, id: &str) -> Option<&'a SNode> {
        if n.id == id {
            return Some(n);
        }
        let kids: &[SNode] = match &n.kind {
            SKind::Group { children, .. } => children,
            SKind::Stack(st) => &st.children,
            SKind::Repeat(r) => &r.children,
            _ => &[],
        };
        let masks: &[SNode] = n.common.mask.as_ref().map_or(&[], |m| &m.nodes);
        kids.iter().chain(masks).find_map(|k| find(k, id))
    }
    scene
        .tracks
        .iter()
        .flat_map(|t| &t.nodes)
        .find_map(|n| find(n, id))
}

/// Bytes of decoded bitmap images one draw of a text node keeps for reuse
/// (the cache kept between frames holds as many).
pub(crate) const DECODED_BYTES: usize = 64 << 20;

/// The estimated cost of the color glyphs `layout` draws once scaled and
/// turned as far as `reach` allows, doubled for a shadow, and the characters
/// drawn in color. A glyph at one size and sub-pixel position is rasterized
/// once when nothing moves glyphs apart (`reach.exact`); otherwise every
/// glyph counts. Each bitmap image is decoded once when the images fit the
/// draw's cache, else once per glyph.
pub(crate) fn color_load(
    engine: &TextEngine,
    layout: &TextLayout,
    text: &str,
    shadow: bool,
    reach: &Reach,
) -> (f64, Vec<char>) {
    let mut seen = std::collections::BTreeSet::new();
    let (mut kept, mut full) = (0.0f64, false);
    let mut cost = 0.0;
    let mut chars: Vec<char> = Vec::new();
    // Each image's decoding cost and bytes, and the glyphs that use it.
    let mut images: BTreeMap<BitmapId, (f64, f64, f64)> = BTreeMap::new();
    for g in layout
        .glyphs
        .iter()
        .filter(|g| g.color != ColorKind::Outline)
    {
        if let ColorKind::Bitmap { strike_ppem } = g.color {
            if let Some((id, w, h)) = engine.bitmap_id(g.font, g.id, strike_ppem) {
                let px = w as f64 * h as f64;
                let e =
                    images
                        .entry(id)
                        .or_insert((px * crate::color_glyph::W_DECODE, 4.0 * px, 0.0));
                e.2 += 1.0;
            }
        }
        let fraction = |v: f32| (v - v.floor()).to_bits();
        let key = (
            g.font.0,
            g.id,
            g.color,
            g.size.to_bits(),
            fraction(g.x),
            fraction(g.y),
        );
        let k = g.size / engine.units_per_em(g.font);
        // Drawing rasterizes a glyph no larger than the canvas whole, once
        // per sub-pixel position while its rasters fit a byte budget; a
        // larger glyph is drawn again for every copy.
        let raster = engine.glyph_bounds(g.font, g.id, g.color).map(|b| {
            crate::color_glyph::raster_extent(
                ((b[2] - b[0]) * k) as f64,
                ((b[3] - b[1]) * k) as f64,
                (f64::INFINITY, f64::INFINITY),
            )
        });
        let canvas = engine.canvas();
        let reused =
            reach.exact && !full && raster.is_some_and(|(w, h)| w <= canvas.0 && h <= canvas.1);
        if reused && !seen.insert(key) {
            continue;
        }
        let c = engine.color_cost(g.font, g.id, g.color, k, reach);
        cost += c;
        if reused {
            if let Some((w, h)) = raster {
                kept += 4.0 * w * h;
                full = kept > crate::color_glyph::RASTER_BYTES as f64;
            }
        }
        if let Some(c) = text.get(g.byte as usize..).and_then(|t| t.chars().next()) {
            if !chars.contains(&c) {
                chars.push(c);
            }
        }
    }
    let bytes: f64 = images.values().map(|i| i.1).sum();
    let decode: f64 = if bytes <= DECODED_BYTES as f64 {
        images.values().map(|i| i.0).sum()
    } else {
        images.values().map(|i| i.0 * i.2).sum()
    };
    (if shadow { 2.0 * cost } else { cost } + decode, chars)
}

/// `part` as a share of `whole`, with enough digits to tell small shares
/// apart from none.
fn share(part: f64, whole: f64) -> String {
    let p = 100.0 * part / whole;
    if p >= 10.0 {
        format!("{p:.0}%")
    } else if p >= 0.1 {
        format!("{p:.1}%")
    } else {
        format!("{p:.3}%")
    }
}

/// A bitmap glyph a node draws, not decoded while preparing it.
#[derive(Clone, Debug)]
pub(crate) struct Image {
    font: FontId,
    glyph: u16,
    strike: u16,
    ch: char,
    /// The path of the text it draws.
    field: String,
}

/// The largest `size` an animated text node reaches: its keys, as far past
/// them as their eases overshoot, plus the amplitudes of all its `size`
/// wiggles, and at least what the frames checked for overflow give.
fn largest_size(node: &SNode, props: &STextProps, fps: Fps) -> f32 {
    // Keys, how far each ease overshoots between them, and wiggles.
    let mut largest =
        crate::reach::span(&node.common.anims, Prop::Size, (props.size, props.size)).1;
    for t in dynamic_samples(node, fps).times {
        largest = largest.max(worst(&node.common.anims, Prop::Size, t, props.size, 1.0));
    }
    largest
}

/// The smallest `size` an animated text node reaches (see
/// [`largest_size`]), at least 0.
fn smallest_size(node: &SNode, props: &STextProps, fps: Fps) -> f32 {
    let mut smallest =
        crate::reach::span(&node.common.anims, Prop::Size, (props.size, props.size)).0;
    for t in dynamic_samples(node, fps).times {
        smallest = smallest.min(worst(&node.common.anims, Prop::Size, t, props.size, -1.0));
    }
    smallest.max(0.0)
}

/// Most frames checked for overflow between two keyframes of `size`,
/// `box.w` or `box.h` (evenly spaced, the first and last included). Enough to
/// follow an overshooting ease; a segment with fewer frames is checked at
/// every one.
const PER_SEGMENT: u64 = 48;

/// `prop` at `local` without its wiggles, moved by their full amplitude in
/// direction `sign` (not below 0); the animated value without wiggles.
fn worst(anims: &[SAnim], prop: Prop, local: Ticks, v: f32, sign: f32) -> f32 {
    let (base, reach) = crate::eval::wiggle_span(anims, prop, local, v);
    let n = if reach > 0.0 {
        (base + sign * reach).max(0.0)
    } else {
        base
    };
    if n.is_finite() {
        n
    } else {
        v
    }
}

/// Where an animated text node is checked for overflow.
struct Samples {
    /// Times relative to the node's start.
    times: Vec<Ticks>,
    /// Frames the node is on screen.
    frames: u64,
    /// Of those, the frames in `times`.
    frames_checked: u64,
}

/// Times, relative to the node's start, at which an animated text node is
/// checked: every keyframe and wiggle start of `size`, `box.w` and `box.h`,
/// and between two breakpoints (the node's ends and those times) each frame,
/// or [`PER_SEGMENT`] evenly spaced frames when there are more. Wiggles are
/// taken at their full amplitude at each of these times.
fn dynamic_samples(node: &SNode, fps: Fps) -> Samples {
    let (start, end) = (node.start, node.end);
    let len = end.0 - start.0;
    let mut breaks: Vec<i64> = vec![0, len];
    for a in &node.common.anims {
        if matches!(a.prop, Prop::Size | Prop::BoxW | Prop::BoxH) {
            breaks.extend(
                a.keys
                    .iter()
                    .map(|k| k.t.0)
                    .chain(a.wiggle.iter().map(|w| w.start.0))
                    .filter(|t| (0..len).contains(t)),
            );
        }
    }
    breaks.sort();
    breaks.dedup();
    let mut times: Vec<Ticks> = breaks
        .iter()
        .filter(|t| **t < len)
        .map(|t| Ticks(*t))
        .collect();
    let mut frames = 0;
    let mut frames_checked = 0;
    if fps.num > 0 && len > 0 {
        let ft = |f: u64| crate::layout::frame_time(fps, f).0;
        // The first frame shown at or after scene time `t`.
        let first_at = |t: i64| {
            let mut f = fps.frame_of(Ticks(t));
            while ft(f) < t {
                f += 1;
            }
            f
        };
        for pair in breaks.windows(2) {
            let (a, b) = (start.0 + pair[0], start.0 + pair[1]);
            let (f0, f1) = (first_at(a), first_at(b));
            if f1 <= f0 {
                continue;
            }
            let n = f1 - f0;
            let picks = n.min(PER_SEGMENT);
            frames += n;
            frames_checked += picks;
            for j in 0..picks {
                let f = if picks == n {
                    f0 + j
                } else {
                    f0 + j * (n - 1) / (picks - 1).max(1)
                };
                times.push(Ticks(ft(f) - start.0));
            }
        }
    }
    times.sort();
    times.dedup();
    Samples {
        times,
        frames,
        frames_checked,
    }
}

/// A time at which [`dynamic_overflow`] checks text.
pub(crate) struct Sample {
    /// Relative to the node's start.
    pub local: Ticks,
    /// The narrowest width wiggles can give the text then, and its width
    /// without them; `None` for text as wide as its widest line.
    pub width: Option<(f32, f32)>,
    /// Scene seconds in which wiggles of the stack that sizes the text run
    /// then, besides the text's own.
    pub window: Option<(f64, f64)>,
}

/// For a node whose `size` or width changes, the overflow at the first
/// checked frame where the text does not fit (with `shrink`: not even at
/// `min_size`), as render time would lay it out. `samples` are times
/// relative to the node's start with the width the text has then: the
/// narrowest its wiggles can make it, and the width without them.
fn dynamic_overflow(
    engine: &TextEngine,
    node: &SNode,
    props: &STextProps,
    texts: &[(String, Vec<RunIn<'_>>)],
    h: Option<f32>,
    samples: &[Sample],
    d: &Diags<'_>,
) -> Option<Diagnostic> {
    let anims = &node.common.anims;
    let animated_h = anims.iter().any(|a| a.prop == Prop::BoxH && a.animates());
    let mut seen = std::collections::BTreeSet::new();
    for sample in samples {
        let (local, width) = (sample.local, sample.width);
        let (k, cue) = match &node.kind {
            SKind::Captions(c) => {
                // Between cues nothing is shown.
                let Some(k) = c
                    .cues
                    .iter()
                    .position(|cue| cue.start <= local && local < cue.end)
                else {
                    continue;
                };
                (k, Some(k))
            }
            _ => (0, None),
        };
        let Some((_, runs)) = texts.get(k) else {
            continue;
        };
        // A wiggle can peak between the checked frames, so it is taken at
        // its full amplitude in the direction that fits worse: the text as
        // large and its box as small as the wiggles can make them.
        let size = worst(anims, Prop::Size, local, props.size, 1.0);
        let w_t = width.map(|w| w.0);
        let h_t = if h.is_some() || animated_h {
            Some(worst(anims, Prop::BoxH, local, h.unwrap_or(0.0), -1.0))
        } else {
            None
        };
        if !seen.insert((
            k,
            size.to_bits(),
            w_t.map(f32::to_bits),
            h_t.map(f32::to_bits),
        )) {
            continue;
        }
        let at = Some((node.start.0 + local.0) as f64 / TICKS_PER_SECOND as f64);
        match fit_text(engine, runs, props, size, w_t, h_t, &engine.reach(&node.id)) {
            Fitted::Overflows(b) => {
                let mut diag = d.overflow(props, &b, w_t, h_t, cue);
                diag.message = format!("{} (at {} px while it animates)", diag.message, b.size);
                diag.at = at;
                // When the text fits without its wiggles, no single checked
                // time shows the overflow: name the span the wiggles run in.
                let window = match (wiggle_window(node, local), sample.window) {
                    (Some((a0, z0)), Some((a1, z1))) => Some((a0.min(a1), z0.max(z1))),
                    (own, stack) => own.or(stack),
                };
                if let Some((a, z)) = window {
                    let base =
                        |prop: Prop, v: f32| crate::eval::wiggle_span(anims, prop, local, v).0;
                    let h_b = h_t.map(|_| base(Prop::BoxH, h.unwrap_or(0.0)));
                    let size_b = base(Prop::Size, props.size);
                    let w_b = width.map(|w| w.1);
                    if matches!(
                        fit_text(
                            engine,
                            runs,
                            props,
                            size_b,
                            w_b,
                            h_b,
                            &engine.reach(&node.id)
                        ),
                        Fitted::Fits(_) | Fitted::Shrunk(_)
                    ) {
                        let mut diag = d.overflow(props, &b, w_t, h_t, cue);
                        diag.message = format!(
                            "{} (at {} px while it wiggles between {a:.2} s and {z:.2} s)",
                            diag.message, b.size
                        );
                        diag.at = None;
                        return Some(diag);
                    }
                }
                return Some(diag);
            }
            Fitted::Failed(e) => {
                let mut diag = d.text_error(&e, "");
                diag.at = at;
                return Some(diag);
            }
            Fitted::Fits(_) | Fitted::Shrunk(_) => {}
        }
    }
    None
}

/// The scene seconds from the earliest start to the latest end of the
/// wiggles of `size`, `box.w` and `box.h` running at `local`.
fn wiggle_window(node: &SNode, local: Ticks) -> Option<(f64, f64)> {
    let secs = |t: i64| (node.start.0 + t) as f64 / TICKS_PER_SECOND as f64;
    node.common
        .anims
        .iter()
        .filter(|a| matches!(a.prop, Prop::Size | Prop::BoxW | Prop::BoxH))
        .filter_map(|a| a.wiggle.as_ref())
        .filter(|w| w.start <= local && local.0 < w.start.0 + w.dur.0)
        .map(|w| (secs(w.start.0), secs(w.start.0 + w.dur.0)))
        .reduce(|(a0, z0), (a1, z1)| (a0.min(a1), z0.max(z1)))
}

/// A run of text to lay out: a span of a `text` node or a whole cue.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RunIn<'a> {
    pub text: &'a str,
    pub fonts: &'a [FontId],
    /// Pixels at the node's unshrunk size.
    pub size: f32,
    pub letter_spacing: f32,
    pub ligatures: bool,
}

/// The pieces of text of a node with the pointer to report them at: the spans of a
/// `text` node as one piece, or one piece per cue.
pub(crate) fn node_runs<'a>(
    node: &'a SNode,
    fonts: &'a [Vec<FontId>],
) -> Vec<(String, Vec<RunIn<'a>>)> {
    match &node.kind {
        SKind::Text(t) => {
            let runs = t
                .spans
                .iter()
                .zip(fonts)
                .map(|(s, f)| RunIn {
                    text: &s.text,
                    fonts: f,
                    size: s.size,
                    letter_spacing: s.letter_spacing,
                    ligatures: s.ligatures,
                })
                .collect();
            let field = if t.has_spans { "/spans" } else { "/text" };
            vec![(field.to_string(), runs)]
        }
        SKind::Captions(c) => c
            .cues
            .iter()
            .enumerate()
            .map(|(k, cue)| {
                let run = RunIn {
                    text: &cue.text,
                    fonts: &fonts[0],
                    size: c.props.size,
                    letter_spacing: c.props.letter_spacing,
                    ligatures: c.props.ligatures,
                };
                (format!("/cues/{k}/text"), vec![run])
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn kind_word(node: &SNode) -> &'static str {
    match node.kind {
        SKind::Captions(_) => "captions",
        _ => "text",
    }
}

/// Scene time in seconds of cue `k` of a captions node.
fn cue_time(node: &SNode, k: usize) -> Option<f64> {
    match &node.kind {
        SKind::Captions(c) => c
            .cues
            .get(k)
            .map(|cue| (node.start.0 + cue.start.0) as f64 / TICKS_PER_SECOND as f64),
        _ => None,
    }
}

/// Diagnostics about one node.
struct Diags<'a> {
    node: &'a SNode,
    /// How far its glyphs can be scaled and turned, for messages.
    reach: Arc<Reach>,
}

impl Diags<'_> {
    /// Nodes expanded from a component carry the instance's pointer and
    /// cannot be edited in the document.
    fn in_component(&self) -> bool {
        self.node.id.contains('/')
    }

    fn make(
        &self,
        code: &str,
        severity: Severity,
        field: &str,
        message: String,
        next: Vec<String>,
    ) -> Diagnostic {
        let path = if self.in_component() {
            self.node.pointer.clone()
        } else {
            format!("{}{}", self.node.pointer, field)
        };
        Diagnostic {
            code: code.into(),
            severity,
            category: Category::Layout,
            path,
            target: Some(DiagTarget {
                kind: "node".into(),
                id: self.node.id.clone(),
            }),
            message,
            next,
            fix: None,
            at: None,
        }
    }

    fn overflow(
        &self,
        props: &STextProps,
        b: &Block,
        w: Option<f32>,
        h: Option<f32>,
        cue: Option<usize>,
    ) -> Diagnostic {
        let l = &b.layout;
        let what = match cue {
            Some(k) => format!("cue {k} of \"{}\"", self.node.id),
            None => format!("text of \"{}\"", self.node.id),
        };
        let widest = l.lines.iter().fold(0.0f32, |m, ln| m.max(ln.width));
        let mut why = Vec::new();
        if let Some(w) = w.filter(|w| widest > w + FIT_EPS) {
            why.push(format!(
                "a line is {widest:.1} px wide but the box is {w} px wide"
            ));
        }
        if let Some(h) = h {
            if l.height > h + FIT_EPS {
                why.push(format!(
                    "the text is {:.1} px tall but the box is {h} px tall",
                    l.height
                ));
            }
        }
        let shrinking = props.overflow == Overflow::Shrink;
        let message = if shrinking {
            format!(
                "{what} does not fit its box even at min_size {} px: {}",
                b.size,
                why.join("; ")
            )
        } else {
            format!("{what} does not fit its box: {}", why.join("; "))
        };
        let mut next = Vec::new();
        if !shrinking {
            next.push("Set `overflow` to \"shrink\" to scale the text down to fit.".to_string());
        } else {
            next.push("Lower `min_size` so the text can shrink further.".to_string());
        }
        next.push("Shorten the text, or enlarge `box.w` / `box.h`.".to_string());
        let field = match cue {
            Some(k) if shrinking => format!("/cues/{k}/text"),
            // The node itself: `overflow` and `min_size` may be absent.
            _ => String::new(),
        };
        let mut d = self.make("text_overflow", Severity::Error, &field, message, next);
        if !shrinking && !self.in_component() {
            d.fix = Some(vec![json!({
                "op": "set", "id": self.node.id, "path": "overflow", "value": "shrink"
            })]);
        }
        d
    }

    fn text_error(&self, e: &TextError, field: &str) -> Diagnostic {
        match e {
            TextError::MissingGlyph { chars, unusable } => {
                let mut next = vec![
                    "Remove the characters, or declare a font that has them and list it in `fallback`."
                        .to_string(),
                ];
                let mut reasons = Vec::new();
                let mut sized = false;
                for (these, why, hint) in color_reasons(unusable) {
                    // A size it reaches through its transforms names them.
                    let why = if why.ends_with(" px") {
                        sized = true;
                        format!("{why}{}", self.reach.after())
                    } else {
                        why
                    };
                    reasons.push(format!("the color glyph for {these} {why}"));
                    next.push(format!(
                        "The font's color glyph for {these} {why}, and no later font draws it; {hint}."
                    ));
                }
                if sized {
                    for hint in self.reach.hints() {
                        next.push(format!("Or {hint}."));
                    }
                }
                let mut message = format!(
                    "{} \"{}\" has characters no declared font can draw: {}",
                    kind_word(self.node),
                    self.node.id,
                    describe_chars(chars)
                );
                if !reasons.is_empty() {
                    message.push_str(&format!(" ({})", reasons.join("; ")));
                }
                self.make("missing_glyph", Severity::Error, field, message, next)
            }
            TextError::UnsupportedScript { script, chars } => self.make(
                "unsupported_script",
                Severity::Error,
                field,
                format!(
                    "{} \"{}\" uses the {script} script, which cannot be laid out yet: {}",
                    kind_word(self.node),
                    self.node.id,
                    describe_chars(chars)
                ),
                vec!["Remove the characters or write the text in a supported script.".into()],
            ),
            TextError::ControlCharacter { chars } => self.make(
                "control_character",
                Severity::Error,
                field,
                format!(
                    "{} \"{}\" contains control characters, which cannot be drawn: {}",
                    kind_word(self.node),
                    self.node.id,
                    describe_controls(chars)
                ),
                vec!["Remove the characters; use \"\\n\" for a line break.".into()],
            ),
            TextError::InvalidFont(m) => {
                let mut d = self.make(
                    "invalid_font",
                    Severity::Error,
                    "",
                    format!(
                        "{} \"{}\" cannot be laid out: {m}",
                        kind_word(self.node),
                        self.node.id
                    ),
                    vec!["Use another font, or a repaired copy of this one.".into()],
                );
                d.category = Category::Structure;
                d
            }
            TextError::InvalidStyle(m) => self.make(
                "invalid_value",
                Severity::Error,
                "",
                format!(
                    "{} \"{}\" cannot be laid out: {m}",
                    kind_word(self.node),
                    self.node.id
                ),
                vec!["Use a finite, positive `size`, `line_height` and `box.w`.".into()],
            ),
        }
    }
}

/// `U+0001, U+007F`: control characters have no printable form.
fn describe_controls(chars: &[char]) -> String {
    chars
        .iter()
        .map(|c| format!("U+{:04X}", *c as u32))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `'😀' U+1F600, 'x' U+0078`.
/// The characters a font has color data for that cannot be drawn, grouped
/// by why: (the characters, why, what to do).
fn color_reasons(unusable: &[(char, ColorProblem)]) -> Vec<(String, String, &'static str)> {
    let mut problems: Vec<ColorProblem> = unusable.iter().map(|u| u.1).collect();
    problems.sort();
    problems.dedup();
    problems
        .into_iter()
        .map(|problem| {
            let these: Vec<char> = unusable
                .iter()
                .filter(|(_, p)| *p == problem)
                .map(|(c, _)| *c)
                .collect();
            let (why, hint) = match problem {
                ColorProblem::TooComplex(c) => (
                    format!("is too complex to draw at any size ({})", complexity(c)),
                    "use another color font for it",
                ),
                ColorProblem::TooMuchWork { px } => (
                    format!("is too complex to draw at {px} px"),
                    "use a smaller size, or another color font for it",
                ),
                ColorProblem::TooLarge => (
                    format!(
                        "is a bitmap larger than {} px on a side",
                        fastframes_text::MAX_BITMAP_SIDE
                    ),
                    "use another color font for it",
                ),
                ColorProblem::Damaged => (
                    "is damaged and cannot be decoded".to_string(),
                    "use another color font for it",
                ),
            };
            (describe_chars(&these), why, hint)
        })
        .collect()
}

/// What makes a color glyph too complex to draw at any size, in words.
fn complexity(c: Complexity) -> String {
    match c {
        Complexity::Operations => format!(
            "{} paint operations or more",
            fastframes_text::COLR_MAX_OPERATIONS
        ),
        Complexity::Depth => "its paints are nested more than 64 deep".to_string(),
        Complexity::Stops => format!(
            "a gradient of more than {} color stops",
            fastframes_text::COLR_MAX_STOPS
        ),
        Complexity::Points => format!(
            "an outline of more than {} points",
            crate::color_glyph::MAX_PATH_POINTS
        ),
        Complexity::FixedWork => {
            "its layers and masks alone take more drawing work than one glyph may".to_string()
        }
    }
}

/// Why a layout made while rendering failed, for a render error.
pub(crate) fn missing_reason(e: &TextError) -> String {
    match e {
        TextError::MissingGlyph { chars, unusable } => {
            let mut m = format!("no declared font can draw {}", describe_chars(chars));
            let reasons: Vec<String> = color_reasons(unusable)
                .into_iter()
                .map(|(these, why, _)| format!("the color glyph for {these} {why}"))
                .collect();
            if !reasons.is_empty() {
                m.push_str(&format!(" ({})", reasons.join("; ")));
            }
            m
        }
        e => e.to_string(),
    }
}

/// Why color glyphs `switched` to a later font while drawing a frame.
pub(crate) fn switch_reason(switched: &[(char, ColorProblem)]) -> String {
    let reasons: Vec<String> = color_reasons(switched)
        .into_iter()
        .map(|(these, why, _)| format!("the color glyph for {these} {why}"))
        .collect();
    format!(
        "{}, and drawing it with the next font of its list on some frames only is not allowed",
        reasons.join("; ")
    )
}

fn describe_chars(chars: &[char]) -> String {
    chars
        .iter()
        .map(|c| format!("'{c}' U+{:04X}", *c as u32))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) enum Fitted {
    Fits(Block),
    Shrunk(Block),
    /// Does not fit (at `min_size` when shrinking).
    Overflows(Block),
    Failed(TextError),
}

fn fits(l: &TextLayout, w: Option<f32>, h: Option<f32>) -> bool {
    w.is_none_or(|w| l.lines.iter().all(|ln| ln.width <= w + FIT_EPS))
        && h.is_none_or(|h| l.height <= h + FIT_EPS)
}

/// Lays out `text` at `size` in width `w` and applies the overflow mode:
/// `shrink` finds the largest size, in steps of 0.01 px, between `min_size`
/// (default half the size) and `size` that fits.
///
/// Whether a color glyph can be drawn is decided at the largest size the
/// node reaches (`reach`: its animated size, its transforms and those of its
/// parents), whatever `size` is, so a character keeps its font through an
/// animation.
pub(crate) fn fit_text(
    engine: &TextEngine,
    runs: &[RunIn<'_>],
    props: &STextProps,
    size: f32,
    w: Option<f32>,
    h: Option<f32>,
    reach: &Reach,
) -> Fitted {
    let para = ParaStyle {
        line_height: props.line_height,
        align: match props.align {
            DocAlign::Left => Align::Left,
            DocAlign::Center => Align::Center,
            DocAlign::Right => Align::Right,
        },
        break_mode: match props.break_mode {
            DocBreak::Word => BreakMode::Word,
            DocBreak::Char => BreakMode::Char,
        },
        direction: match props.direction {
            fastframes_doc::TextDirection::Auto => Direction::Auto,
            fastframes_doc::TextDirection::Ltr => Direction::Ltr,
            fastframes_doc::TextDirection::Rtl => Direction::Rtl,
        },
    };
    let at = |size: f32| -> Result<Block, TextError> {
        // Every run scales by the node's factor; a run at the node size is the
        // node size exactly.
        let factor = size / props.size;
        let sizes: Vec<f32> = runs
            .iter()
            .map(|r| {
                if r.size == props.size {
                    size
                } else {
                    r.size * factor
                }
            })
            .collect();
        let styled: Vec<Run<'_>> = runs
            .iter()
            .zip(&sizes)
            .map(|(r, s)| Run {
                text: r.text,
                style: RunStyle {
                    fonts: r.fonts.to_vec(),
                    size: *s,
                    letter_spacing: r.letter_spacing,
                    ligatures: r.ligatures,
                },
            })
            .collect();
        // The run at the node's smallest and largest sizes.
        let up = props.size * reach.grow.max(1.0) / size;
        let down = props.size * reach.low.min(1.0) / size;
        let refuse = |f: FontId, g: u16, k: ColorKind, s: f32| {
            engine.refusal(f, g, k, ((s * down).min(s), (s * up).max(s)), reach)
        };
        let l = layout_runs_with(&engine.db, &styled, &para, w, &refuse)?;
        let mut k = Fnv::new();
        k.u128(engine.fonts_key);
        for (r, s) in runs.iter().zip(&sizes) {
            k.str(r.text);
            k.u32(r.fonts.len() as u32);
            for f in r.fonts {
                k.u32(f.0);
            }
            k.f32(*s);
            k.f32(r.letter_spacing);
            k.u8(r.ligatures as u8);
        }
        for v in [size, props.line_height] {
            k.f32(v);
        }
        // A missing width hashes as NaN, which no real width is.
        k.f32(w.unwrap_or(f32::NAN));
        k.u8(para.align as u8);
        k.u8(para.break_mode as u8);
        k.u8(para.direction as u8);
        Ok(Block {
            layout: Arc::new(l),
            size,
            key: k.finish(),
        })
    };
    let full = match at(size) {
        Ok(b) => b,
        Err(e) => return Fitted::Failed(e),
    };
    if fits(&full.layout, w, h) {
        return Fitted::Fits(full);
    }
    if props.overflow != Overflow::Shrink {
        return Fitted::Overflows(full);
    }
    let min = props.min_size.unwrap_or(size / 2.0).min(size);
    // Centipixel search range; the lower bound never exceeds `size`.
    let hi = (size * 100.0).floor() as i64;
    if hi < 1 {
        return Fitted::Overflows(full);
    }
    let lo = ((min * 100.0).ceil() as i64).clamp(1, hi);
    let smallest = match at(lo as f32 / 100.0) {
        Ok(b) => b,
        Err(e) => return Fitted::Failed(e),
    };
    if !fits(&smallest.layout, w, h) {
        return Fitted::Overflows(smallest);
    }
    let (mut lo, mut hi, mut best) = (lo, hi, smallest);
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        match at(mid as f32 / 100.0) {
            Ok(b) if fits(&b.layout, w, h) => {
                lo = mid;
                best = b;
            }
            Ok(_) => hi = mid - 1,
            Err(e) => return Fitted::Failed(e),
        }
    }
    Fitted::Shrunk(best)
}

/// Collects a glyph outline as a tiny-skia path, flipping y.
struct Flip(PathBuilder);

impl OutlineSink for Flip {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, -y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, -y1, x, -y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, -y1, x2, -y2, x, -y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

pub(crate) fn outline(db: &FontDb, font: FontId, glyph: u16) -> Option<Path> {
    let mut sink = Flip(PathBuilder::new());
    if !db.outline(font, glyph, &mut sink) {
        return None;
    }
    sink.0.finish()
}
