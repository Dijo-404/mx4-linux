//! Finite 3D pose transitions, direct manipulation and home-card presentation.
//!
//! Quaternions are `[w, x, y, z]` and rotate model coordinates into the scene.
//! Scene X points right, Y points up, and Z points toward the viewer. Only an
//! enabled [`Showcase`] sway runs without an end; every other motion settles
//! and stops.

use std::{
    array::from_fn,
    f64::consts::{FRAC_PI_2, FRAC_PI_3, TAU},
};

use crate::gltf::Quaternion;

pub const IDENTITY: Quaternion = [1.0, 0.0, 0.0, 0.0];
pub const DRAG_RADIANS_PER_PIXEL: f64 = 0.008;
pub const MIN_ZOOM: f64 = 0.7;
pub const MAX_ZOOM: f64 = 1.6;
/// Seconds of a page turn.
const DURATION: f64 = 0.65;
/// 1/s; a released flick coasts for about a second.
const FRICTION: f64 = 3.2;
/// rad/s; slower coasting stops.
const MIN_SPIN: f64 = 0.08;
/// rad/s.
const MAX_SPIN: f64 = 14.0;
pub const REVEAL_SECONDS: f64 = 1.3;
const SWAY_PERIOD: f64 = 12.0;
/// Idle seconds before the sway blends back in.
const SWAY_DELAY: f64 = 2.5;
/// Seconds to blend the sway in or out.
const SWAY_RAMP: f64 = 1.6;
/// Pointer lean in radians at the viewport edge (yaw, pitch).
const TILT: [f64; 2] = [0.20, 0.14];
/// 1/s; how quickly the lean follows the pointer.
const TILT_RATE: f64 = 8.0;

/// Returns a unit quaternion, or `None` for nonfinite or zero input.
pub fn normalize_quaternion(value: Quaternion) -> Option<Quaternion> {
    let valid = value.iter().all(|v| v.is_finite()) && value.iter().any(|&v| v != 0.0);
    valid.then(|| unit(value))
}

fn unit(value: Quaternion) -> Quaternion {
    // Scaling before computing the length also handles very large finite inputs.
    let scale = value.iter().fold(0.0_f64, |scale, v| scale.max(v.abs()));
    let scaled = value.map(|v| v / scale);
    let length = dot(&scaled, &scaled).sqrt();
    scaled.map(|v| v / length)
}

fn dot(a: &Quaternion, b: &Quaternion) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Composes unit rotations; `second` is applied before `first`.
pub fn quaternion_multiply(first: Quaternion, second: Quaternion) -> Quaternion {
    let [w, x, y, z] = first;
    let [a, b, c, d] = second;
    unit([
        w * a - x * b - y * c - z * d,
        w * b + x * a + y * d - z * c,
        w * c - x * d + y * a + z * b,
        w * d + x * c - y * b + z * a,
    ])
}

/// A scene axis; the value is its place in a quaternion.
#[derive(Clone, Copy, Debug)]
pub enum Axis {
    X = 1,
    Y = 2,
    Z = 3,
}

/// Builds a scene-axis rotation, with `angle` in radians.
pub fn axis_quaternion(axis: Axis, angle: f64) -> Quaternion {
    let half = angle.rem_euclid(TAU) * 0.5;
    let mut components = [half.cos(), 0.0, 0.0, 0.0];
    components[axis as usize] = half.sin();
    components
}

/// `yaw` around scene Y, applied after `pitch` around scene X.
fn turn(yaw: f64, pitch: f64) -> Quaternion {
    quaternion_multiply(
        axis_quaternion(Axis::Y, yaw),
        axis_quaternion(Axis::X, pitch),
    )
}

/// Interpolates the shortest orientation arc without Euler singularities.
fn quaternion_slerp(first: Quaternion, mut second: Quaternion, progress: f64) -> Quaternion {
    let mut cosine = dot(&first, &second);
    if cosine < 0.0 {
        second = second.map(|v| -v);
        cosine = -cosine;
    }
    let (a, b) = if cosine > 0.9995 {
        (1.0 - progress, progress)
    } else {
        let angle = cosine.min(1.0).acos();
        let denominator = angle.sin();
        (
            ((1.0 - progress) * angle).sin() / denominator,
            (progress * angle).sin() / denominator,
        )
    };
    unit(from_fn(|k| a * first[k] + b * second[k]))
}

/// Samples a spherical cubic with continuous orientation and no waypoint stop.
fn quaternion_bezier([a, b, c, d]: [Quaternion; 4], progress: f64) -> Quaternion {
    let slerp = |a, b| quaternion_slerp(a, b, progress);
    let (ab, bc, cd) = (slerp(a, b), slerp(b, c), slerp(c, d));
    slerp(slerp(ab, bc), slerp(bc, cd))
}

fn backward_controls(source: Quaternion, target: Quaternion) -> [Quaternion; 4] {
    let mut points = [
        source,
        quaternion_multiply(axis_quaternion(Axis::X, FRAC_PI_2), source),
        quaternion_multiply(axis_quaternion(Axis::X, -FRAC_PI_3), target),
        target,
    ];
    // Pick a consistent quaternion lift along the control polygon. The shipped
    // page poses fit in one hemisphere, avoiding antipodal interpolation jumps.
    for k in 1..4 {
        if dot(&points[k - 1], &points[k]) < 0.0 {
            points[k] = points[k].map(|v| -v);
        }
    }
    points
}

fn same_orientation(first: &Quaternion, second: &Quaternion) -> bool {
    // q and -q describe the same orientation.
    dot(first, second).abs() >= 1.0 - 1e-12
}

#[derive(Clone, Copy, Debug)]
struct Transition {
    source: Quaternion,
    target: Quaternion,
    /// Control points of a turn that starts backward around screen X.
    controls: Option<[Quaternion; 4]>,
    elapsed: f64,
}

/// Owns one mouse's orientation, bounded zoom and optional pose animation.
///
/// [`advance`](Self::advance) accepts monotonic seconds and returns whether
/// another frame is needed. Call [`suspend`](Self::suspend) when hidden; the
/// first frame after resuming establishes a fresh timestamp without including
/// hidden time. Drag offsets are cumulative GTK gesture offsets, not deltas
/// between successive events.
#[derive(Debug)]
pub struct ModelMotion {
    pub orientation: Quaternion,
    pub zoom: f64,
    home: Quaternion,
    transition: Option<Transition>,
    /// Coasting yaw and pitch in radians per second.
    spin: Option<[f64; 2]>,
    /// The orientation at the start of the current drag.
    drag_source: Option<Quaternion>,
    updated: Option<f64>,
}

impl ModelMotion {
    /// `home` must be a unit quaternion; `reset` returns to it.
    pub fn new(home: Quaternion) -> Self {
        Self {
            orientation: home,
            zoom: 1.0,
            home,
            transition: None,
            spin: None,
            drag_source: None,
            updated: None,
        }
    }

    /// A page turn is in progress.
    pub fn active(&self) -> bool {
        self.transition.is_some()
    }

    pub fn dragging(&self) -> bool {
        self.drag_source.is_some()
    }

    /// A page turn or a coast is in progress.
    pub fn moving(&self) -> bool {
        self.active() || self.spin.is_some()
    }

    pub fn spin(&self) -> Option<[f64; 2]> {
        self.spin
    }

    /// Retargets from the displayed pose, or snaps when animation is disabled.
    ///
    /// Interpolation starts at the last displayed pose on the next frame.
    /// `backward` starts around screen X, then curves into the target pose;
    /// this exposes the underside while ending with its labels upright.
    /// Invalid targets leave the current view unchanged. Returns whether the
    /// target differs from the displayed pose.
    pub fn transition_to(&mut self, target: Quaternion, animate: bool, backward: bool) -> bool {
        let Some(target) = normalize_quaternion(target) else {
            return false;
        };
        self.stop();
        self.drag_source = None;
        let source = self.orientation;
        let changed = !same_orientation(&source, &target);
        if animate && changed {
            self.transition = Some(Transition {
                source,
                target,
                controls: backward.then(|| backward_controls(source, target)),
                elapsed: 0.0,
            });
        } else {
            self.orientation = target;
        }
        changed
    }

    /// Coasts after a released drag; rates are scene-axis radians per second.
    pub fn fling(&mut self, yaw: f64, pitch: f64) -> bool {
        let speed = yaw.hypot(pitch);
        if self.dragging() || self.active() || !speed.is_finite() || speed < MIN_SPIN * 4.0 {
            return false;
        }
        let limit = (MAX_SPIN / speed).min(1.0);
        self.spin = Some([yaw * limit, pitch * limit]);
        self.updated = None;
        true
    }

    /// Updates a transition or coast; reports whether more frames are needed.
    pub fn advance(&mut self, now: f64) -> bool {
        if !self.moving() || !now.is_finite() {
            return self.moving();
        }
        let Some(updated) = self.updated else {
            self.updated = Some(now);
            return true;
        };
        if now <= updated {
            return true;
        }
        let delta = now - updated;
        self.updated = Some(now);
        if let Some(transition) = &mut self.transition {
            transition.elapsed += delta;
            if transition.elapsed >= DURATION - 1e-9 {
                self.orientation = transition.target;
                self.transition = None;
            } else {
                // Zero velocity and acceleration at both endpoints, independent of FPS.
                let p = transition.elapsed / DURATION;
                let eased = p.powi(3) * (p * (p * 6.0 - 15.0) + 10.0);
                self.orientation = match transition.controls {
                    Some(controls) => quaternion_bezier(controls, eased),
                    None => quaternion_slerp(transition.source, transition.target, eased),
                };
            }
        } else if let Some([yaw, pitch]) = self.spin {
            self.orientation =
                quaternion_multiply(turn(yaw * delta, pitch * delta), self.orientation);
            let decay = (-FRICTION * delta).exp();
            self.spin =
                (yaw.hypot(pitch) * decay >= MIN_SPIN).then_some([yaw * decay, pitch * decay]);
        }
        if !self.moving() {
            self.updated = None;
        }
        self.moving()
    }

    /// Pauses the transition clock while retaining its elapsed fraction.
    pub fn suspend(&mut self) {
        self.updated = None;
        self.drag_source = None;
    }

    /// Cancels a transition or coast at its displayed orientation.
    pub fn stop(&mut self) {
        self.transition = None;
        self.spin = None;
        self.updated = None;
    }

    pub fn begin_drag(&mut self) {
        self.stop();
        self.drag_source = Some(self.orientation);
    }

    /// Orbits freely around scene X/Y; neither axis has a pitch/yaw limit.
    pub fn drag(&mut self, dx: f64, dy: f64) -> bool {
        let Some(source) = self.drag_source else {
            return false;
        };
        if !(dx.is_finite() && dy.is_finite()) {
            return false;
        }
        let rotation = turn(dx * DRAG_RADIANS_PER_PIXEL, dy * DRAG_RADIANS_PER_PIXEL);
        self.orientation = quaternion_multiply(rotation, source);
        true
    }

    pub fn end_drag(&mut self) {
        self.drag_source = None;
    }

    /// Applies a keyboard rotation in radians around the scene axes.
    pub fn rotate(&mut self, yaw: f64, pitch: f64) -> bool {
        if !(yaw.is_finite() && pitch.is_finite()) {
            return false;
        }
        self.stop();
        self.drag_source = None;
        self.orientation = quaternion_multiply(turn(yaw, pitch), self.orientation);
        true
    }

    /// Positive scroll zooms out; returns whether the bounded zoom changed.
    pub fn scroll(&mut self, delta: f64) -> bool {
        if !delta.is_finite() {
            return false;
        }
        let previous = self.zoom;
        let factor = (-delta.clamp(-100.0, 100.0) * 0.1).exp();
        self.zoom = (previous * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        previous != self.zoom
    }

    /// Restores the constructor's pose and default magnification.
    pub fn reset(&mut self, animate: bool) -> bool {
        let zoomed = self.zoom != 1.0;
        self.zoom = 1.0;
        self.transition_to(self.home, animate, false) || zoomed
    }
}

/// Home-card presentation layered over the user's orientation.
///
/// An entrance turn and pointer lean settle and stop; the slow sway runs only
/// while `sway` is enabled and the viewer has been idle. [`offset`](Self::offset)
/// never changes [`ModelMotion`], so drag, keyboard rotation and reset keep
/// their meaning. [`bake`](Self::bake) hands the visible offset to the direct
/// pose before a manipulation, so taking hold of the model never makes it jump.
#[derive(Debug)]
pub struct Showcase {
    pub sway: bool,
    /// Seconds since the viewer last touched the model.
    pub idle: f64,
    reveal: f64,
    phase: f64,
    weight: f64,
    tilt: [f64; 2],
    target: [f64; 2],
    updated: Option<f64>,
}

impl Default for Showcase {
    fn default() -> Self {
        Self {
            sway: false,
            idle: SWAY_DELAY,
            reveal: REVEAL_SECONDS,
            phase: 0.0,
            weight: 0.0,
            tilt: [0.0; 2],
            target: [0.0; 2],
            updated: None,
        }
    }
}

impl Showcase {
    pub fn active(&self) -> bool {
        self.sway || self.reveal < REVEAL_SECONDS || self.weight > 0.0 || self.tilt != self.target
    }

    /// Only the slow sway is moving; hosts may update it at a lower rate.
    pub fn steady(&self) -> bool {
        self.weight == 1.0 && self.reveal >= REVEAL_SECONDS && self.tilt == self.target
    }

    pub fn start_reveal(&mut self) {
        self.reveal = 0.0;
    }

    /// Leans toward a pointer at normalized viewport coordinates in [-1, 1].
    pub fn point(&mut self, x: f64, y: f64) {
        if x.is_finite() && y.is_finite() {
            self.target = [x.clamp(-1.0, 1.0) * TILT[0], y.clamp(-1.0, 1.0) * TILT[1]];
        }
    }

    pub fn suspend(&mut self) {
        self.updated = None;
    }

    pub fn advance(&mut self, now: f64) -> bool {
        if !now.is_finite() || !self.active() {
            return self.active();
        }
        let updated = match self.updated {
            Some(updated) if now > updated => updated,
            // The first frame, or a clock that went back.
            updated => {
                self.updated = updated.or(Some(now));
                return true;
            }
        };
        self.updated = Some(now);
        // A stalled frame never throws the sway or lean forward in one jump.
        let delta = (now - updated).min(0.1);
        self.reveal = (self.reveal + delta).min(REVEAL_SECONDS);
        self.idle += delta;
        let step = delta / SWAY_RAMP;
        self.weight = if self.sway && self.idle >= SWAY_DELAY && self.reveal >= REVEAL_SECONDS {
            (self.weight + step).min(1.0)
        } else {
            (self.weight - step).max(0.0)
        };
        if self.weight > 0.0 {
            self.phase = (self.phase + delta * TAU / SWAY_PERIOD).rem_euclid(TAU);
        }
        let follow = 1.0 - (-TILT_RATE * delta).exp();
        self.tilt = from_fn(|k| {
            let (a, b) = (self.tilt[k], self.target[k]);
            if (b - a).abs() < 1e-4 {
                b
            } else {
                a + (b - a) * follow
            }
        });
        self.active()
    }

    pub fn offset(&self) -> Quaternion {
        // Ease-out-back: the entrance turn overshoots by a few degrees, then settles.
        let p = self.reveal / REVEAL_SECONDS - 1.0;
        let remaining = -(1.9 * p.powi(3) + 0.9 * p.powi(2));
        let w = self.weight * self.weight * (3.0 - 2.0 * self.weight);
        turn(
            -1.1 * remaining + w * 0.30 * self.phase.sin() + self.tilt[0],
            0.35 * remaining + w * 0.06 * (2.0 * self.phase).sin() + self.tilt[1],
        )
    }

    pub fn scale(&self) -> f64 {
        1.0 - 0.12 * (1.0 - self.reveal / REVEAL_SECONDS).powi(3)
    }

    /// Returns the visible offset and clears it, before direct manipulation.
    pub fn bake(&mut self) -> Quaternion {
        let offset = self.offset();
        *self = Self {
            sway: self.sway,
            idle: 0.0,
            updated: self.updated,
            ..Self::default()
        };
        offset
    }
}
