//! The live model can orbit fully and page animations have finite lifetimes.

use std::{
    array::from_fn,
    f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, PI, TAU},
};

use mx4_core::{
    gltf::{ModelData, Quaternion, Vec3, View, rotation, transform},
    model_motion::{
        Axis, DRAG_RADIANS_PER_PIXEL, IDENTITY, MAX_ZOOM, MIN_ZOOM, ModelMotion, REVEAL_SECONDS,
        Showcase, axis_quaternion, normalize_quaternion, quaternion_multiply,
    },
};
use serde_json::Value;

fn turned(pose: Quaternion, vector: Vec3) -> Vec3 {
    transform(&rotation(pose), vector, 0.0)
}

fn near(actual: &[f64], expected: &[f64], tolerance: f64) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() <= tolerance)
}

#[track_caller]
fn close(actual: &[f64], expected: &[f64], tolerance: f64) {
    assert!(
        near(actual, expected, tolerance),
        "{actual:?} != {expected:?}"
    );
}

/// Starts an animated turn whose clock begins at `now`.
fn started(motion: &mut ModelMotion, target: Quaternion, backward: bool, now: f64) {
    assert!(motion.transition_to(target, true, backward));
    assert!(motion.advance(now));
}

fn floats(value: &Value) -> Vec<f64> {
    let values = value.as_array().unwrap();
    values.iter().map(|v| v.as_f64().unwrap()).collect()
}

#[test]
fn matches_the_python_implementation() {
    let golden: Value = serde_json::from_str(include_str!("golden/model_motion.json")).unwrap();
    for (script, steps) in golden["motion"].as_array().unwrap().iter().enumerate() {
        let mut motion = ModelMotion::new(View::Overview.orientation());
        for (index, step) in steps.as_array().unwrap().iter().enumerate() {
            let args = &step["args"];
            let number = |k: usize| args[k].as_f64().unwrap();
            let result = match step["op"].as_str().unwrap() {
                "advance" => motion.advance(number(0)),
                "transition" => {
                    let target = floats(&args[0]).try_into().unwrap();
                    motion.transition_to(target, args[1] == true, args[2] == true)
                }
                "fling" => motion.fling(number(0), number(1)),
                "drag" => {
                    motion.begin_drag();
                    let moved = motion.drag(number(0), number(1));
                    motion.end_drag();
                    moved
                }
                "rotate" => motion.rotate(number(0), number(1)),
                "scroll" => motion.scroll(number(0)),
                "reset" => motion.reset(args[0] == true),
                "stop" => {
                    motion.stop();
                    false
                }
                "suspend" => {
                    motion.suspend();
                    false
                }
                other => panic!("Unknown step {other}"),
            };
            let at = format!("script {script}, step {index}: {step}");
            assert_eq!(result, step["result"] == true, "{at}");
            assert_eq!(motion.active(), step["active"] == true, "{at}");
            assert!(
                near(&motion.orientation, &floats(&step["orientation"]), 1e-9),
                "{at}"
            );
            assert!(
                (motion.zoom - step["zoom"].as_f64().unwrap()).abs() < 1e-12,
                "{at}"
            );
            match motion.spin() {
                Some(spin) => assert!(near(&spin, &floats(&step["spin"]), 1e-9), "{at}"),
                None => assert!(step["spin"].is_null(), "{at}"),
            }
        }
    }
    for (script, steps) in golden["showcase"].as_array().unwrap().iter().enumerate() {
        let mut showcase = Showcase::default();
        for (index, step) in steps.as_array().unwrap().iter().enumerate() {
            let args = &step["args"];
            let number = |k: usize| args[k].as_f64().unwrap();
            let at = format!("showcase {script}, step {index}: {step}");
            match step["op"].as_str().unwrap() {
                "advance" => {
                    assert_eq!(showcase.advance(number(0)), step["result"] == true, "{at}");
                }
                "point" => showcase.point(number(0), number(1)),
                "sway" => showcase.sway = args[0] == true,
                "reveal" => showcase.start_reveal(),
                "bake" => {
                    showcase.bake();
                }
                "suspend" => showcase.suspend(),
                other => panic!("Unknown step {other}"),
            }
            assert!(
                near(&showcase.offset(), &floats(&step["offset"]), 1e-9),
                "{at}"
            );
            assert!(
                (showcase.scale() - step["scale"].as_f64().unwrap()).abs() < 1e-12,
                "{at}"
            );
            assert_eq!(showcase.active(), step["active"] == true, "{at}");
            assert_eq!(showcase.steady(), step["steady"] == true, "{at}");
        }
    }
}

#[test]
fn drag_allows_the_underside_and_full_turns_in_both_axes() {
    for horizontal in [true, false] {
        let mut motion = ModelMotion::new(IDENTITY);
        motion.begin_drag();
        for turns in [0.5, 1.0, 1.5, 2.0, -1.5, -2.0] {
            let offset = TAU * turns / DRAG_RADIANS_PER_PIXEL;
            let (dx, dy) = if horizontal {
                (offset, 0.0)
            } else {
                (0.0, offset)
            };
            assert!(motion.drag(dx, dy));
            let facing = if turns % 1.0 == 0.0 { 1.0 } else { -1.0 };
            close(
                &turned(motion.orientation, [0.0, 0.0, 1.0]),
                &[0.0, 0.0, facing],
                1e-12,
            );
            assert!(!motion.active());
        }
        motion.end_drag();
        assert!(!motion.dragging());
    }
}

#[test]
fn drag_offsets_are_cumulative_and_the_next_gesture_starts_at_the_displayed_pose() {
    let mut motion = ModelMotion::new(IDENTITY);
    motion.begin_drag();
    motion.drag(35.0, -25.0);
    let first = motion.orientation;
    motion.drag(35.0, -25.0);
    assert_eq!(motion.orientation, first);
    motion.drag(0.0, 0.0);
    assert_eq!(motion.orientation, IDENTITY);
    motion.drag(35.0, -25.0);
    motion.end_drag();
    assert!(!motion.drag(100.0, 100.0));
    assert_eq!(motion.orientation, first);
    motion.begin_drag();
    motion.drag(0.0, 0.0);
    close(&motion.orientation, &first, 1e-12);
}

#[test]
fn keyboard_rotates_the_scene_axes_and_reset_restores_home() {
    let home = axis_quaternion(Axis::Y, FRAC_PI_4);
    let mut motion = ModelMotion::new(home);
    assert!(motion.rotate(-FRAC_PI_4, 0.0) && motion.rotate(0.0, FRAC_PI_2));
    close(
        &turned(motion.orientation, [0.0, 0.0, 1.0]),
        &[0.0, -1.0, 0.0],
        1e-12,
    );
    motion.scroll(-2.0);
    assert!(motion.reset(false));
    assert_eq!((motion.orientation, motion.zoom), (home, 1.0));
    assert!(!motion.active() && !motion.reset(false));
}

#[test]
fn transition_reaches_the_exact_pose_and_stops_at_any_frame_rate() {
    let target = axis_quaternion(Axis::X, -PI * 0.8);
    for fps in [30.0, 60.0, 144.0] {
        let mut motion = ModelMotion::new(IDENTITY);
        started(&mut motion, target, false, 0.0);
        for frame in 1..=(fps * 0.65) as u32 {
            motion.advance(f64::from(frame) / fps);
        }
        assert!(!motion.advance(0.65));
        assert_eq!(motion.orientation, normalize_quaternion(target).unwrap());
        assert!(!motion.advance(1000.0));
    }
}

#[test]
fn animation_uses_elapsed_time_and_stays_on_the_backwards_arc() {
    let target = axis_quaternion(Axis::X, -PI * 0.8);
    let (mut a, mut b) = (ModelMotion::new(IDENTITY), ModelMotion::new(IDENTITY));
    started(&mut a, target, false, 10.0);
    started(&mut b, target, false, 10.0);
    for frame in 1..20 {
        a.advance(10.0 + f64::from(frame) / 60.0);
    }
    a.advance(10.325);
    b.advance(10.325);
    close(&a.orientation, &b.orientation, 1e-9);
    // Halfway through an eased symmetric flip: +Y faces toward the viewer's far side.
    assert!(turned(a.orientation, [0.0, 1.0, 0.0])[2] < -0.9);
    assert!(turned(a.orientation, [0.0, 0.0, 1.0])[1] > 0.9);
}

/// The model-space vector that currently points along a screen axis.
fn on_screen(pose: Quaternion, axis: Vec3) -> Vec3 {
    let [w, x, y, z] = pose;
    turned([w, -x, -y, -z], axis)
}

#[test]
fn easy_switch_starts_backward_and_finishes_with_the_upright_reference() {
    let overview = View::Overview.orientation();
    let right = on_screen(overview, [1.0, 0.0, 0.0]);
    let up = on_screen(overview, [0.0, 1.0, 0.0]);
    let mut motion = ModelMotion::new(overview);
    started(&mut motion, View::Underside.orientation(), true, 0.0);
    motion.advance(0.65 * 0.05);
    close(&turned(motion.orientation, right), &[1.0, 0.0, 0.0], 0.0001);
    assert!(turned(motion.orientation, up)[2] > 0.0);
    motion.advance(0.65 * 0.25);
    assert!(turned(motion.orientation, up)[2] > 0.4);
    motion.advance(0.65);
    close(&motion.orientation, &View::Underside.orientation(), 1e-12);
}

#[test]
fn backward_path_projects_the_real_switch_at_route_milestones() {
    let glb = include_bytes!("../../app/assets/mouse/model.glb");
    let surface = include_str!("../../app/assets/mouse/surface-anchors.json");
    let model = ModelData::parse(glb, &serde_json::from_str(surface).unwrap()).unwrap();
    let mut motion = ModelMotion::new(View::Overview.orientation());
    started(&mut motion, View::Underside.orientation(), true, 0.0);
    for (progress, expected) in [
        (0.0, [0.452, 0.724]),
        (0.25, [0.435, 0.677]),
        (0.5, [0.268, 0.493]),
        (0.75, [0.351, 0.533]),
        (1.0, [0.365, 0.586]),
    ] {
        motion.advance(progress * 0.65);
        let position = model.project_anchor("easy_switch", motion.orientation, 1.0, 1.0);
        close(&position.unwrap(), &expected, 0.001);
        let length: f64 = motion.orientation.iter().map(|v| v * v).sum();
        assert!((length - 1.0).abs() < 1e-12);
    }
    assert!(!motion.active());
}

#[test]
fn backward_curve_has_no_internal_stops_or_orientation_jumps() {
    let mut motion = ModelMotion::new(View::Overview.orientation());
    started(&mut motion, View::Underside.orientation(), true, 0.0);
    let mut previous = turned(motion.orientation, [0.0, 1.0, 0.0]);
    for step in 1..=240 {
        motion.advance(f64::from(step) / 240.0 * 0.65);
        let current = turned(motion.orientation, [0.0, 1.0, 0.0]);
        let delta: Vec3 = from_fn(|k| current[k] - previous[k]);
        let distance = delta.iter().map(|v| v * v).sum::<f64>().sqrt();
        assert!(distance < 0.06);
        assert!(!(25..216).contains(&step) || distance > 1e-6);
        previous = current;
    }
}

#[test]
fn retarget_continues_from_the_displayed_pose_without_a_jump() {
    for (first, second, backward) in [
        (
            View::Underside.orientation(),
            View::Haptic.orientation(),
            true,
        ),
        (
            axis_quaternion(Axis::Y, 1.5),
            axis_quaternion(Axis::X, -2.5),
            false,
        ),
    ] {
        let mut motion = ModelMotion::new(View::Overview.orientation());
        started(&mut motion, first, backward, 0.0);
        motion.advance(0.325);
        let displayed = motion.orientation;
        assert!(motion.transition_to(second, true, false));
        assert_eq!(motion.orientation, displayed);
        assert!(motion.advance(20.0));
        assert_eq!(motion.orientation, displayed);
        assert!(motion.advance(20.2));
        assert_ne!(motion.orientation, displayed);
        assert!(!motion.advance(20.65));
        close(&motion.orientation, &second, 1e-12);
    }
}

#[test]
fn haptic_pose_turns_sideways_toward_the_thumb_surface() {
    let facing = on_screen(View::Overview.orientation(), [0.0, 0.0, 1.0]);
    let [x, _, z] = turned(View::Haptic.orientation(), facing);
    assert!(x > 0.6 && 0.6 < z && z < 0.85);
}

#[test]
fn suspend_preserves_progress_without_a_hidden_time_jump() {
    let target = axis_quaternion(Axis::X, -2.5);
    let (mut motion, mut reference) = (ModelMotion::new(IDENTITY), ModelMotion::new(IDENTITY));
    for instance in [&mut motion, &mut reference] {
        started(instance, target, false, 0.0);
        instance.advance(0.2);
    }
    let displayed = motion.orientation;
    motion.suspend();
    assert!(motion.advance(1000.0));
    assert_eq!(motion.orientation, displayed);
    motion.advance(1000.2);
    reference.advance(0.4);
    close(&motion.orientation, &reference.orientation, 1e-9);
    assert!(!motion.advance(1000.46));
}

#[test]
fn direct_interaction_cancels_a_transition_without_a_jump() {
    for drag in [true, false] {
        let mut motion = ModelMotion::new(IDENTITY);
        started(&mut motion, axis_quaternion(Axis::Y, 1.0), false, 0.0);
        motion.advance(0.3);
        let displayed = motion.orientation;
        if drag {
            motion.begin_drag();
            motion.drag(0.0, 0.0);
        } else {
            motion.rotate(0.0, 0.0);
        }
        assert!(!motion.active() && !motion.advance(5.0));
        close(&motion.orientation, &displayed, 1e-12);
    }
}

#[test]
fn reduced_motion_snaps_the_page_pose_but_still_allows_direct_rotation() {
    let mut motion = ModelMotion::new(IDENTITY);
    let target = axis_quaternion(Axis::X, -2.0);
    assert!(motion.transition_to(target, false, true));
    close(&motion.orientation, &target, 1e-15);
    assert!(!motion.active());
    motion.begin_drag();
    motion.drag(20.0, 30.0);
    assert!(!near(&motion.orientation, &target, 0.01) && !motion.active());
}

#[test]
fn equivalent_quaternion_sign_does_not_trigger_a_full_turn() {
    let target = axis_quaternion(Axis::Y, 1.0);
    let mut motion = ModelMotion::new(target);
    assert!(!motion.transition_to(target.map(|v| -v), true, false));
    assert!(!motion.active());
    let facing = [0.0, 0.0, 1.0];
    close(
        &turned(motion.orientation, facing),
        &turned(target, facing),
        1e-12,
    );
}

#[test]
fn zoom_is_bounded_and_reversible_with_extreme_scroll_values() {
    let mut motion = ModelMotion::new(IDENTITY);
    assert!(motion.scroll(-1e308) && motion.zoom == MAX_ZOOM && !motion.scroll(-100.0));
    assert!(motion.scroll(1e308) && motion.zoom == MIN_ZOOM && !motion.scroll(100.0));
    motion.scroll(-1.0);
    assert!(MIN_ZOOM < motion.zoom && motion.zoom < MAX_ZOOM);
}

#[test]
fn nonfinite_events_and_poses_do_not_corrupt_the_view() {
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut motion = ModelMotion::new(IDENTITY);
        motion.begin_drag();
        assert!(!motion.drag(invalid, 0.0) && !motion.drag(0.0, invalid));
        assert!(!motion.rotate(invalid, 0.0) && !motion.scroll(invalid));
        assert!(!motion.transition_to([invalid, 0.0, 0.0, 1.0], true, false));
        assert_eq!((motion.orientation, motion.zoom), (IDENTITY, 1.0));
        motion.end_drag();
        assert!(!motion.fling(invalid, 5.0));
        started(&mut motion, axis_quaternion(Axis::X, 1.0), false, 0.0);
        assert!(motion.advance(invalid));
        assert_eq!(motion.orientation, IDENTITY);
    }
}

#[test]
fn clock_regression_does_not_count_the_same_time_twice() {
    let mut motion = ModelMotion::new(IDENTITY);
    started(&mut motion, axis_quaternion(Axis::X, 1.0), false, 10.0);
    motion.advance(10.2);
    let displayed = motion.orientation;
    motion.advance(9.0);
    motion.advance(10.2);
    assert!(motion.orientation == displayed && motion.active());
    assert!(!motion.advance(10.7));
}

#[test]
fn large_rotations_stay_normalized_and_a_zero_quaternion_is_rejected() {
    let large = normalize_quaternion([1e308, 1e308, 0.0, 0.0]).unwrap();
    close(&large, &[FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0, 0.0], 1e-12);
    let mut motion = ModelMotion::new(IDENTITY);
    motion.begin_drag();
    motion.drag(1e308, -1e308);
    motion.rotate(1e308, -1e308);
    let length: f64 = motion.orientation.iter().map(|v| v * v).sum();
    assert!((length - 1.0).abs() < 1e-12);
    let previous = motion.orientation;
    assert!(!motion.transition_to([0.0; 4], true, false));
    assert_eq!(motion.orientation, previous);
}

#[test]
fn released_flick_coasts_then_stops_in_finite_time() {
    for fps in [30, 60, 144] {
        let mut motion = ModelMotion::new(IDENTITY);
        assert!(motion.fling(6.0, -2.0) && motion.moving() && !motion.active());
        motion.advance(0.0);
        let coasted = (0..fps * 4).any(|frame| !motion.advance(f64::from(frame) / f64::from(fps)));
        assert!(coasted && motion.spin().is_none() && !motion.moving());
        let turned = motion.orientation;
        assert!(turned != IDENTITY && !motion.advance(100.0) && motion.orientation == turned);
        assert!(motion.fling(1e6, 0.0));
        assert_eq!(motion.spin(), Some([14.0, 0.0]));
    }
}

#[test]
fn flick_rejects_wobble_held_and_animated_states_and_every_input_cancels_it() {
    let mut motion = ModelMotion::new(IDENTITY);
    assert!(!motion.fling(0.1, 0.1));
    motion.begin_drag();
    assert!(!motion.fling(5.0, 0.0));
    motion.end_drag();
    motion.transition_to(axis_quaternion(Axis::X, 1.0), true, false);
    assert!(!motion.fling(5.0, 0.0));
    let cancels: [fn(&mut ModelMotion); 4] = [
        |motion| motion.stop(),
        |motion| motion.begin_drag(),
        |motion| assert!(motion.rotate(0.1, 0.0)),
        |motion| assert!(motion.transition_to(IDENTITY, false, false)),
    ];
    for cancel in cancels {
        motion.end_drag();
        motion.stop();
        assert!(motion.fling(5.0, 0.0));
        cancel(&mut motion);
        assert!(motion.spin().is_none());
    }
}

#[test]
fn showcase_reveal_overshoots_settles_and_parks_without_sway() {
    let mut showcase = Showcase::default();
    assert!(!showcase.active() && showcase.offset() == IDENTITY && showcase.scale() == 1.0);
    showcase.start_reveal();
    assert!(showcase.active() && showcase.offset() != IDENTITY && showcase.scale() < 1.0);
    let mut angles = Vec::new();
    let mut step = 0.0;
    showcase.advance(0.0);
    while showcase.advance(step / 60.0) {
        step += 1.0;
        assert!(step < 180.0);
        let [w, _, y, _] = showcase.offset();
        angles.push((2.0 * y.atan2(w) + PI).rem_euclid(TAU) - PI);
    }
    assert!((step / 60.0 - REVEAL_SECONDS).abs() < 0.05);
    // Swings past its pose, then returns.
    assert!(angles.iter().any(|&angle| angle > 0.0) && angles[0] < 0.0);
    close(&showcase.offset(), &IDENTITY, 1e-12);
    assert_eq!(showcase.scale(), 1.0);
}

#[test]
fn showcase_sway_waits_for_idle_blends_in_and_bakes_without_a_jump() {
    let mut showcase = Showcase::default();
    showcase.sway = true;
    let mut now = 0.0;
    showcase.advance(now);
    for _ in 0..240 {
        now += 1.0 / 60.0;
        assert!(showcase.advance(now)); // An enabled sway never parks on its own.
    }
    assert!(showcase.steady() && showcase.offset() != IDENTITY);
    let base = axis_quaternion(Axis::X, 0.4);
    let visible = quaternion_multiply(showcase.offset(), base);
    close(&quaternion_multiply(showcase.bake(), base), &visible, 1e-12);
    assert!(showcase.offset() == IDENTITY && showcase.idle == 0.0);
    for _ in 0..148 {
        now += 1.0 / 60.0;
        showcase.advance(now);
    }
    // Manipulation earns a quiet pause before the sway returns.
    assert_eq!(showcase.offset(), IDENTITY);
    showcase.sway = false;
    assert!(!showcase.advance(now + 1.0 / 60.0));
}

#[test]
fn showcase_pointer_lean_is_bounded_follows_and_ignores_hidden_time() {
    let mut showcase = Showcase::default();
    showcase.point(50.0, -50.0);
    showcase.point(f64::NAN, 0.0);
    showcase.advance(0.0);
    showcase.advance(1.0 / 60.0);
    let leaning = showcase.offset();
    // Right and up, but not yet at the full lean.
    let [x, y, _] = turned(leaning, [0.0, 0.0, 1.0]);
    assert!(0.0 < x && x < 0.19 && 0.0 < y && y < 0.13);
    showcase.suspend();
    showcase.advance(1000.0);
    assert_eq!(showcase.offset(), leaning);
    for step in 0..120 {
        showcase.advance(1000.0 + f64::from(step) / 60.0);
    }
    let edge = quaternion_multiply(
        axis_quaternion(Axis::Y, 0.20),
        axis_quaternion(Axis::X, -0.14),
    );
    assert_eq!(showcase.offset(), edge);
    showcase.point(0.0, 0.0);
    let settled = (0..120).any(|step| !showcase.advance(1002.0 + f64::from(step) / 60.0));
    assert!(settled && showcase.offset() == IDENTITY && !showcase.active());
}
