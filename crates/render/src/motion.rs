//! Motion paths: a node's transform origin placed along a path in parent
//! space.

use fastframes_doc::SMotion;

use crate::raster::svg_path;
use crate::stroke::{Measured, TOLERANCE};

/// Where the node's origin goes for `motion` at `progress` (0..=1): the
/// point at that fraction of the path's length and the path's direction
/// there in degrees. A path without length keeps the node at its start;
/// `None` when the path data holds no point at all.
///
/// The path is parsed and measured once, on first use, and kept in the
/// scene for every later frame and every worker (measured again only if the
/// path changes).
pub(crate) fn motion_point(motion: &SMotion, progress: f32) -> Option<([f32; 2], f32)> {
    let held = motion
        .measured
        .get_or_init(&motion.path, || measure(&motion.path));
    let m = held.as_ref().as_ref()?;
    let p = if progress.is_nan() {
        0.0
    } else {
        progress.clamp(0.0, 1.0)
    };
    Some(m.point_at(p * m.length()))
}

/// The length of `motion`'s path in parent pixels; 0 when it has none.
pub(crate) fn motion_length(motion: &SMotion) -> f32 {
    let held = motion
        .measured
        .get_or_init(&motion.path, || measure(&motion.path));
    held.as_ref().as_ref().map_or(0.0, |m| m.length())
}

fn measure(d: &str) -> Option<Measured> {
    #[cfg(test)]
    tests::MEASURED.with(|n| n.set(n.get() + 1));
    // A lone move-to is no drawable path; a zero-length line from it keeps
    // its start point measurable.
    let path = svg_path(d).or_else(|| svg_path(&format!("{d} l0 0")))?;
    Some(Measured::new(&path, TOLERANCE))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        pub(super) static MEASURED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn the_path_is_measured_once_for_every_frame_and_clone() {
        let motion = SMotion {
            path: "M0 0 C100 0 100 100 200 100".into(),
            rotate: true,
            progress: 0.0,
            measured: Default::default(),
        };
        let copy = motion.clone();
        let before = MEASURED.with(Cell::get);
        for k in 0..=60 {
            let p = motion_point(&motion, k as f32 / 60.0).unwrap();
            assert_eq!(motion_point(&copy, k as f32 / 60.0), Some(p));
        }
        assert_eq!(MEASURED.with(Cell::get) - before, 1);
        // A clone given another path shares the slot but never reads the
        // old measure: it measures its own path.
        let other = SMotion {
            path: "M0 0 L0 50".into(),
            ..motion.clone()
        };
        let (p, angle) = motion_point(&other, 1.0).unwrap();
        assert_eq!((p, angle), ([0.0, 50.0], 90.0));
        assert_eq!(MEASURED.with(Cell::get) - before, 2);
        // And the original still gets its own.
        let end = motion_point(&motion, 1.0).unwrap().0;
        assert!((end[0] - 200.0).abs() < 1e-3, "{end:?}");
        let end = motion_point(&motion, 1.0).unwrap().0;
        assert!((end[0] - 200.0).abs() < 1e-3 && (end[1] - 100.0).abs() < 1e-3);
    }
}
