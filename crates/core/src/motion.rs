//! Small, time-based transitions shared by the native widgets.
//!
//! No frame counting: an interrupted animation continues from its current position, and a slow
//! frame still reaches the target on time. The caller passes the time in monotonic seconds.

/// Move from one value to another with a cubic ease-out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transition {
    start: f64,
    target: f64,
    started: f64,
    duration: f64,
}

impl Transition {
    /// At rest on `value`.
    pub fn new(value: f64, duration: f64) -> Self {
        Self {
            start: value,
            target: value,
            started: 0.0,
            duration,
        }
    }

    pub fn value(&self, now: f64) -> f64 {
        let progress = ((now - self.started) / self.duration).clamp(0.0, 1.0);
        self.start + (self.target - self.start) * (1.0 - (1.0 - progress).powi(3))
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    /// When the last movement started, or will start.
    pub fn started(&self) -> f64 {
        self.started
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Jump to `target`, without a movement.
    pub fn set(&mut self, target: f64) {
        self.start = target;
        self.target = target;
    }

    /// Move to `target` from the current position; without `animate`, jump.
    pub fn move_to(&mut self, target: f64, animate: bool, now: f64) {
        self.start = if animate { self.value(now) } else { target };
        self.target = target;
        self.started = now;
    }

    pub fn active(&self, now: f64) -> bool {
        self.start != self.target && now < self.started + self.duration
    }
}

/// Finite wheel impulse with exponential slowdown, independent of the frame rate.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelMotion {
    pub position: f64,
    pub velocity: f64,
    updated: Option<f64>,
}

impl WheelMotion {
    pub fn impulse(&mut self, amount: f64) {
        if amount.is_finite() {
            self.velocity = (self.velocity + amount * 6.0).clamp(-24.0, 24.0);
        }
    }

    /// Returns whether the wheel still turns.
    pub fn advance(&mut self, now: f64, free_spin: bool) -> bool {
        let decay = if free_spin { 3.8 } else { 8.0 };
        if let Some(updated) = self.updated {
            let elapsed = (now - updated).max(0.0);
            let remaining = (-decay * elapsed).exp();
            self.position += self.velocity * (1.0 - remaining) / decay;
            self.velocity *= remaining;
        }
        self.updated = Some(now);
        if self.velocity.abs() < 0.025 {
            // Settle the subpixel tail at the same position on every refresh rate.
            self.position += self.velocity / decay;
            self.velocity = 0.0;
        }
        self.velocity != 0.0
    }

    pub fn stop(&mut self) {
        self.velocity = 0.0;
        self.updated = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn close(value: f64, expected: &Value) -> bool {
        (value - expected.as_f64().unwrap()).abs() < 1e-12
    }

    #[test]
    fn matches_the_python_implementation() {
        let golden: Value =
            serde_json::from_str(include_str!("../tests/golden/motion.json")).unwrap();
        for case in golden["transitions"].as_array().unwrap() {
            let number = |value: &Value| value.as_f64().unwrap();
            let mut transition = Transition::new(number(&case["value"]), number(&case["duration"]));
            for op in case["ops"].as_array().unwrap() {
                if let Some([target, animate, now]) = op["move"].as_array().map(Vec::as_slice) {
                    transition.move_to(number(target), animate.as_bool().unwrap(), number(now));
                } else {
                    let now = number(&op["at"][0]);
                    assert!(close(transition.value(now), &op["at"][1]), "{case}");
                    assert_eq!(transition.active(now), op["at"][2], "{case}");
                }
            }
        }
        for case in golden["wheels"].as_array().unwrap() {
            let mut wheel = WheelMotion::default();
            for op in case.as_array().unwrap() {
                if let Some(amount) = op["impulse"].as_f64() {
                    wheel.impulse(amount);
                } else if let Some([now, free, active, position, velocity]) =
                    op["advance"].as_array().map(Vec::as_slice)
                {
                    let turning = wheel.advance(now.as_f64().unwrap(), free.as_bool().unwrap());
                    assert_eq!(turning, *active, "{case}");
                    assert!(close(wheel.position, position), "{case}");
                    assert!(close(wheel.velocity, velocity), "{case}");
                } else {
                    wheel.stop();
                }
            }
        }
    }

    #[test]
    fn transition_retargets_without_a_jump_and_finishes_on_time() {
        let mut transition = Transition::new(0.0, 0.2);
        transition.move_to(1.0, true, 10.0);
        let halfway = transition.value(10.1);
        assert!(0.0 < halfway && halfway < 1.0);
        transition.move_to(0.0, true, 10.1);
        assert_eq!(transition.value(10.1), halfway);
        assert!(transition.value(10.3).abs() < 1e-12);
        assert!(transition.active(10.2) && !transition.active(10.31));
    }

    #[test]
    fn a_jump_sets_the_final_value_immediately() {
        let mut transition = Transition::new(0.0, 0.16);
        transition.move_to(1.0, false, 5.0);
        assert_eq!(transition.value(5.0), 1.0);
        assert!(!transition.active(5.0));
        transition.set(0.5);
        assert_eq!(transition.value(0.0), 0.5);
        assert!(!transition.active(0.0));
    }

    #[test]
    fn wheel_travels_the_same_distance_at_different_frame_rates() {
        let positions = [30, 60, 144].map(|frames| {
            let mut wheel = WheelMotion::default();
            wheel.impulse(1.0);
            for frame in 0..=frames {
                wheel.advance(f64::from(frame) / f64::from(frames), false);
            }
            wheel.position
        });
        assert!(positions.iter().all(|p| (p - positions[0]).abs() < 1e-9));
    }

    #[test]
    fn wheel_bounds_impulses_and_stops_after_settling() {
        let mut wheel = WheelMotion::default();
        wheel.impulse(10_000.0);
        wheel.impulse(f64::NAN);
        assert_eq!(wheel.velocity, 24.0);
        wheel.advance(1.0, false);
        assert!(!wheel.advance(10.0, false));
        wheel.stop();
        assert_eq!(wheel.updated, None);
    }

    #[test]
    fn free_spin_coasts_farther_than_ratchet() {
        let [ratchet, free] = [false, true].map(|free_spin| {
            let mut wheel = WheelMotion::default();
            wheel.impulse(1.0);
            wheel.advance(0.0, false);
            wheel.advance(1.0, free_spin);
            wheel.position
        });
        assert!(free > ratchet);
    }
}
