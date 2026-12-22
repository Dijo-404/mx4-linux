//! The baked pictures stay registered with their controls.

use mx4_core::{
    gltf::SurfaceAnchors,
    mouse_motion::{Orbit, anchor_position, sample_pose},
};
use serde_json::Value;

const ORBIT: &str = include_str!("../../app/assets/mouse/orbit.json");
const SURFACE: &str = include_str!("../../app/assets/mouse/surface-anchors.json");

#[test]
fn matches_the_python_implementation() {
    let golden: Value = serde_json::from_str(include_str!("golden/mouse_motion.json")).unwrap();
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
