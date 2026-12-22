//! Camera playback stays registered, pausable and bounded.

use mx4_core::{
    gltf::SurfaceAnchors,
    mouse_motion::{Orbit, OrbitMotion, anchor_position, sample_pose},
};
use serde_json::Value;

const ORBIT: &str = include_str!("../../app/assets/mouse/orbit.json");
const SURFACE: &str = include_str!("../../app/assets/mouse/surface-anchors.json");

#[test]
fn matches_the_python_implementation() {
    let golden: Value = serde_json::from_str(include_str!("golden/mouse_motion.json")).unwrap();
    let mut motion = OrbitMotion::default();
    for step in golden["orbit"].as_array().unwrap() {
        if let Some(pointer) = step[0].as_f64() {
            motion.steer(pointer);
        }
        if step[1] == true {
            motion.suspend();
        }
        let pose = motion.advance(step[2].as_f64().unwrap());
        assert!((pose - step[3].as_f64().unwrap()).abs() < 1e-12);
        assert!((motion.phase - step[4].as_f64().unwrap()).abs() < 1e-12);
    }
    let views = serde_json::from_str::<Orbit>(ORBIT).unwrap().views;
    for case in golden["anchors"].as_array().unwrap() {
        let frames = if case[0] == "overview" {
            &views.overview
        } else {
            &views.underside
        };
        let name = case[2].as_str().unwrap();
        let actual = anchor_position(frames, case[1].as_f64().unwrap(), name).unwrap();
        for k in 0..2 {
            assert!((actual[k] - case[3][k].as_f64().unwrap()).abs() < 1e-14);
        }
    }
}

#[test]
fn hidden_time_does_not_advance_the_camera_on_resume() {
    let mut motion = OrbitMotion::default();
    for step in 0..61 {
        motion.advance(f64::from(step) / 60.0);
    }
    let (phase, pose) = (motion.phase, motion.pose);
    assert!(pose > 0.1);
    motion.suspend();
    assert_eq!(motion.advance(1000.0), pose);
    assert_eq!(motion.phase, phase);
    assert_ne!(motion.advance(1000.0 + 1.0 / 60.0), pose);
}

#[test]
fn camera_steering_stays_inside_the_registered_views() {
    let mut motion = OrbitMotion::default();
    motion.steer(1000.0);
    for step in 0..1500 {
        assert!((-1.0..=1.0).contains(&motion.advance(f64::from(step) / 60.0)));
    }
    motion.steer(f64::NAN);
    let pose = motion.pose;
    assert_eq!(motion.advance(f64::NAN), pose);
    assert!(motion.advance(25.1).is_finite());
}

#[test]
fn baked_camera_centers_preserve_the_original_surface_registration() {
    let surface: SurfaceAnchors = serde_json::from_str(SURFACE).unwrap();
    let views = serde_json::from_str::<Orbit>(ORBIT).unwrap().views;
    for (frames, original) in [
        (&views.overview, &surface.overview),
        (&views.underside, &surface.underside),
    ] {
        assert_eq!(frames.len(), 17);
        for (name, source) in original {
            let center = anchor_position(frames, 0.0, name).unwrap();
            for k in 0..2 {
                assert!((center[k] - source.normalized[k]).abs() < 1e-7);
            }
            assert_ne!(
                anchor_position(frames, -0.9, name),
                anchor_position(frames, 0.9, name)
            );
        }
        let inside = |v: &f64| 0.0 < *v && *v < 1.0;
        assert!(
            frames
                .iter()
                .flat_map(|f| f.anchors.values().flatten())
                .all(inside)
        );
    }
    assert!(anchor_position(&views.overview, 0.0, "easy_switch").is_none());
    assert!(sample_pose(&[], 0.0).is_none());
}
