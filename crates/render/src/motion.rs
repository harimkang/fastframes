//! Motion paths: a node's transform origin placed along a path in parent
//! space.

use fastframes_doc::SMotion;

use crate::raster::svg_path;
use crate::stroke::{Measured, TOLERANCE};

/// Where the node's origin goes for `motion` at `progress` (0..=1): the
/// point at that fraction of the path's length and the path's direction
/// there in degrees. A path without length keeps the node at its start;
/// `None` when the path data holds no point at all.
pub(crate) fn motion_point(motion: &SMotion, progress: f32) -> Option<([f32; 2], f32)> {
    // A lone move-to is no drawable path; a zero-length line from it keeps
    // its start point measurable.
    let path = svg_path(&motion.path).or_else(|| svg_path(&format!("{} l0 0", motion.path)))?;
    let m = Measured::new(&path, TOLERANCE);
    let p = if progress.is_nan() {
        0.0
    } else {
        progress.clamp(0.0, 1.0)
    };
    Some(m.point_at(p * m.length()))
}
