//! The leaf cache: text nodes and shadows are rasterized into their own
//! pixmaps and composited with a pixel blit, so a pixmap can be reused when
//! nothing that affects it changed.
//!
//! The composite path is the same whether the cache is enabled or not; only
//! the source of the leaf pixmap differs. Enabled and disabled caches
//! therefore give byte-identical frames.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::paint::{IRect, Target};

/// Default memory budget of a [`FrameCache`]: 256 MiB of pixels.
pub const DEFAULT_CACHE_BYTES: usize = 256 << 20;

/// A deterministic 128-bit FNV-1a hasher. Keys never depend on process
/// state, so the same leaf gets the same key in every run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fnv(u128);

impl Fnv {
    const OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;

    pub fn new() -> Fnv {
        Fnv(Self::OFFSET)
    }

    pub fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= x as u128;
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    /// Hashes long data eight bytes at a time (used for font files).
    pub fn bulk(&mut self, b: &[u8]) {
        self.u64(b.len() as u64);
        let mut chunks = b.chunks_exact(8);
        for c in &mut chunks {
            let mut w = [0u8; 8];
            w.copy_from_slice(c);
            self.0 ^= u64::from_le_bytes(w) as u128;
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
        self.bytes(chunks.remainder());
    }

    pub fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }

    pub fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn u128(&mut self, v: u128) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }

    pub fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.bytes(s.as_bytes());
    }

    /// Hashes the `Debug` form of a value; `Debug` of floats and plain data
    /// is deterministic.
    pub fn debug(&mut self, v: &impl fmt::Debug) {
        self.str(&format!("{v:?}"));
    }

    pub fn transform(&mut self, t: &Transform) {
        for v in [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty] {
            self.f32(v);
        }
    }

    pub fn finish(&self) -> u128 {
        self.0
    }
}

struct Entry {
    pixmap: Arc<Pixmap>,
    used: u64,
}

/// Leaf pixmaps reused across frames of one render. Rendering never depends
/// on what is cached, so frames come out the same in any order and with the
/// cache enabled or disabled.
pub struct FrameCache {
    enabled: bool,
    budget: usize,
    bytes: usize,
    clock: u64,
    // Only looked up by key; iteration order never affects output.
    entries: HashMap<u128, Entry>,
}

impl Default for FrameCache {
    fn default() -> Self {
        FrameCache::new(false)
    }
}

impl fmt::Debug for FrameCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameCache")
            .field("enabled", &self.enabled)
            .field("entries", &self.entries.len())
            .field("bytes", &self.bytes)
            .field("budget", &self.budget)
            .finish()
    }
}

impl FrameCache {
    /// A cache with the default budget ([`DEFAULT_CACHE_BYTES`]).
    pub fn new(enabled: bool) -> Self {
        FrameCache::with_budget(enabled, DEFAULT_CACHE_BYTES)
    }

    /// A cache that keeps at most `bytes` of pixels; the least recently used
    /// leaves are dropped first.
    pub fn with_budget(enabled: bool, bytes: usize) -> Self {
        FrameCache {
            enabled,
            budget: bytes,
            bytes: 0,
            clock: 0,
            entries: HashMap::new(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Number of cached leaves.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Pixel bytes held by cached leaves.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn get(&mut self, key: u128) -> Option<Arc<Pixmap>> {
        if !self.enabled {
            return None;
        }
        self.clock += 1;
        let clock = self.clock;
        self.entries.get_mut(&key).map(|e| {
            e.used = clock;
            e.pixmap.clone()
        })
    }

    fn put(&mut self, key: u128, pixmap: Arc<Pixmap>) {
        let size = pixmap.data().len();
        if !self.enabled || size > self.budget {
            return;
        }
        while self.bytes + size > self.budget {
            // Least recently used first; `used` values are unique.
            let Some((&old, _)) = self.entries.iter().min_by_key(|(_, e)| e.used) else {
                break;
            };
            if let Some(e) = self.entries.remove(&old) {
                self.bytes -= e.pixmap.data().len();
            }
        }
        self.clock += 1;
        self.bytes += size;
        if let Some(prev) = self.entries.insert(
            key,
            Entry {
                pixmap,
                used: self.clock,
            },
        ) {
            self.bytes -= prev.pixmap.data().len();
        }
    }
}

/// Coordinates beyond this are not split into an integer offset; nothing
/// that far out reaches a canvas anyway.
const OFFSET_LIMIT: f32 = (1 << 24) as f32;

/// Draws a leaf: everything `paint` draws under the canvas transform `m`,
/// rasterized into its own pixmap and blitted into `target` with `opacity`
/// and the target's clip.
///
/// The leaf is rasterized with `m` reduced to its sub-pixel part and placed
/// at the integer part, so moving a node by whole pixels reuses its pixmap.
/// `bounds` gives the extent of the drawing under a transform; `key` hashes
/// everything else that affects the pixels. `paint` receives the leaf as a
/// [`Target`] in the reduced coordinate space and the reduced transform.
pub(crate) fn draw_leaf(
    cache: &RefCell<FrameCache>,
    target: &mut Target,
    m: Transform,
    opacity: f32,
    bounds: impl FnOnce(&Transform) -> Option<[f32; 4]>,
    key: impl FnOnce(&mut Fnv),
    paint: impl FnOnce(&mut Target, Transform),
) {
    if opacity <= 0.0 {
        return;
    }
    let split = |v: f32| {
        if v.is_finite() && v.abs() < OFFSET_LIMIT {
            v.floor()
        } else {
            0.0
        }
    };
    let (ix, iy) = (split(m.tx), split(m.ty));
    let mf = Transform::from_row(m.sx, m.ky, m.kx, m.sy, m.tx - ix, m.ty - iy);
    let (ix, iy) = (ix as i32, iy as i32);
    let t = target.rect();
    let visible = IRect {
        x: t.x - ix,
        y: t.y - iy,
        w: t.w,
        h: t.h,
    };
    let Some(r) = bounds(&mf)
        .and_then(IRect::round_out)
        .and_then(|b| b.intersect(&visible))
    else {
        return;
    };
    let mut h = Fnv::new();
    key(&mut h);
    h.transform(&mf);
    for v in [r.x, r.y, r.w, r.h] {
        h.i32(v);
    }
    let k = h.finish();
    let cached = cache.borrow_mut().get(k);
    let pixmap = match cached {
        Some(p) => p,
        None => {
            let Some(mut leaf) = Target::new(r) else {
                return;
            };
            paint(&mut leaf, mf);
            let p = Arc::new(leaf.pixmap);
            cache.borrow_mut().put(k, p.clone());
            p
        }
    };
    let paint = PixmapPaint {
        opacity,
        ..PixmapPaint::default()
    };
    target.pixmap.draw_pixmap(
        ix + r.x - target.x,
        iy + r.y - target.y,
        Pixmap::as_ref(&pixmap),
        &paint,
        Transform::identity(),
        target.mask.as_ref(),
    );
}

/// A bounded memo that keeps what was used lately: entries go into the
/// current generation; when it holds `cap` entries it becomes the previous
/// generation and the one before is dropped. A hit in the previous
/// generation moves the entry back into the current one, so a working set of
/// up to `cap` entries that is used again and again (the layouts of one
/// frame) is never evicted, and at most `2 * cap` entries are kept.
pub(crate) struct Generations<K, V> {
    current: std::collections::BTreeMap<K, V>,
    previous: std::collections::BTreeMap<K, V>,
    cap: usize,
}

impl<K: Ord, V: Clone> Generations<K, V> {
    pub fn new(cap: usize) -> Self {
        Generations {
            current: std::collections::BTreeMap::new(),
            previous: std::collections::BTreeMap::new(),
            cap: cap.max(1),
        }
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        if let Some(v) = self.current.get(key) {
            return Some(v.clone());
        }
        let (k, v) = self.previous.remove_entry(key)?;
        self.insert(k, v.clone());
        Some(v)
    }

    pub fn insert(&mut self, key: K, value: V) {
        if self.current.len() >= self.cap {
            self.previous = std::mem::take(&mut self.current);
        }
        self.current.insert(key, value);
    }

    pub fn clear(&mut self) {
        self.current.clear();
        self.previous.clear();
    }

    /// Entries kept, in both generations.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.current.len() + self.previous.len()
    }

    #[cfg(test)]
    pub fn cap(&self) -> usize {
        self.cap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generations_keep_the_working_set() {
        let mut g: Generations<u32, u32> = Generations::new(4);
        for round in 0..10 {
            // A working set of 3 used every round stays; one new key per
            // round pushes old ones out.
            for k in 0..3 {
                if round > 0 {
                    assert_eq!(g.get(&k), Some(k), "round {round}");
                } else {
                    g.insert(k, k);
                }
            }
            g.insert(100 + round, 0);
            assert!(g.len() <= 8);
        }
        assert_eq!(g.get(&100), None);
    }

    fn pm(w: u32) -> Arc<Pixmap> {
        Arc::new(Pixmap::new(w, 1).unwrap())
    }

    #[test]
    fn fnv_is_stable() {
        let mut a = Fnv::new();
        a.str("abc");
        let mut b = Fnv::new();
        b.str("abc");
        assert_eq!(a.finish(), b.finish());
        let mut c = Fnv::new();
        c.str("abd");
        assert_ne!(a.finish(), c.finish());
    }

    #[test]
    fn budget_evicts_least_recently_used() {
        let mut c = FrameCache::with_budget(true, 100);
        c.put(1, pm(10)); // 40 bytes
        c.put(2, pm(10));
        assert!(c.get(1).is_some()); // 1 is now newer than 2
        c.put(3, pm(10));
        assert_eq!(c.len(), 2);
        assert!(c.get(2).is_none());
        assert!(c.get(1).is_some() && c.get(3).is_some());
        assert!(c.bytes() <= 100);
        // Larger than the whole budget: not kept.
        c.put(4, pm(100));
        assert!(c.get(4).is_none());
    }

    #[test]
    fn disabled_cache_keeps_nothing() {
        let mut c = FrameCache::new(false);
        c.put(1, pm(10));
        assert!(c.get(1).is_none());
        assert!(c.is_empty());
    }
}
