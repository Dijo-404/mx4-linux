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
}
