//! Views of the baked mouse pictures (`orbit.json`).

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Orbit {
    pub views: OrbitViews,
}

#[derive(Debug, Deserialize)]
pub struct OrbitViews {
    pub overview: Vec<Frame>,
    pub underside: Vec<Frame>,
}

/// One baked picture and the registered position of its visible controls.
#[derive(Debug, Deserialize)]
pub struct Frame {
    pub file: String,
    pub pose: f64,
    pub anchors: HashMap<String, [f64; 2]>,
}

/// Adjacent baked frames and their shared image/anchor interpolation; `None` without frames.
pub fn sample_pose(frames: &[Frame], pose: f64) -> Option<(&Frame, &Frame, f64)> {
    let last = frames.len().checked_sub(1)?;
    let index = (pose.clamp(-1.0, 1.0) + 1.0) * 0.5 * last as f64;
    let lower = index as usize;
    Some((
        &frames[lower],
        &frames[(lower + 1).min(last)],
        index - lower as f64,
    ))
}

pub fn anchor_position(frames: &[Frame], pose: f64, name: &str) -> Option<[f64; 2]> {
    let (first, second, blend) = sample_pose(frames, pose)?;
    let (a, b) = (first.anchors.get(name)?, second.anchors.get(name)?);
    Some([a[0] + (b[0] - a[0]) * blend, a[1] + (b[1] - a[1]) * blend])
}
