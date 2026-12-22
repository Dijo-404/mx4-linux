//! Presentation state of the baked mouse pictures (`orbit.json`).

use std::{collections::HashMap, f64::consts::TAU};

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

/// A bounded camera drift with gently damped pointer steering.
///
/// Time advances only when the owner is mapped and playback is enabled. The
/// model's physical buttons and wheel state are deliberately independent.
#[derive(Debug, Default)]
pub struct OrbitMotion {
    pub phase: f64,
    pub pose: f64,
    pointer: f64,
    updated: Option<f64>,
}

impl OrbitMotion {
    pub fn steer(&mut self, value: f64) {
        if value.is_finite() {
            self.pointer = value.clamp(-1.0, 1.0);
        }
    }

    pub fn suspend(&mut self) {
        self.updated = None;
    }

    pub fn advance(&mut self, now: f64) -> f64 {
        if now.is_finite()
            && let Some(updated) = self.updated.replace(now)
        {
            let delta = (now - updated).clamp(0.0, 0.1);
            self.phase = (self.phase + delta * TAU / 12.0).rem_euclid(TAU);
            let target = 0.68 * self.phase.sin() + 0.30 * self.pointer;
            self.pose += (target - self.pose) * (1.0 - (-delta / 0.26).exp());
        }
        self.pose
    }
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
