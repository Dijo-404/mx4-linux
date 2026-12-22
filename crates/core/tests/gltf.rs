//! Original geometry and registered controls survive continuous 3D rotation.

use std::{f64::consts::PI, fs, path::PathBuf, sync::LazyLock};

use mx4_core::gltf::{
    AlphaMode, EXTENT, ModelData, SurfaceAnchors, View, contact_shadow, project_point, rotation,
    transform,
};
use serde_json::{Value, json};

fn asset(name: &str) -> Vec<u8> {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../app/assets/mouse");
    fs::read(assets.join(name)).unwrap()
}

static GLB: LazyLock<Vec<u8>> = LazyLock::new(|| asset("model.glb"));
static SURFACE: LazyLock<SurfaceAnchors> =
    LazyLock::new(|| serde_json::from_slice(&asset("surface-anchors.json")).unwrap());
static MODEL: LazyLock<ModelData> = LazyLock::new(|| ModelData::parse(&GLB, &SURFACE).unwrap());

fn floats(value: &Value) -> Vec<f64> {
    let values = value.as_array().unwrap();
    values.iter().map(|v| v.as_f64().unwrap()).collect()
}

fn array<const N: usize>(value: &Value) -> [f64; N] {
    floats(value).try_into().unwrap()
}

#[track_caller]
fn close(actual: &[f64], expected: &[f64], tolerance: f64) {
    let near = |(a, b): (&f64, &f64)| (a - b).abs() <= tolerance;
    assert!(
        actual.len() == expected.len() && actual.iter().zip(expected).all(near),
        "{actual:?} != {expected:?}"
    );
}

#[test]
fn matches_the_python_implementation() {
    let golden: Value = serde_json::from_str(include_str!("golden/gltf.json")).unwrap();
    for (name, view) in [
        ("overview", View::Overview),
        ("haptic", View::Haptic),
        ("underside", View::Underside),
    ] {
        close(&view.orientation(), &floats(&golden["poses"][name]), 1e-15);
    }
    close(&MODEL.center, &floats(&golden["center"]), 1e-15);
    assert_eq!(MODEL.samples.len() as u64, golden["samples"]);
    let sum = [0, 1, 2].map(|k| MODEL.samples.iter().map(|p| p[k]).sum::<f64>());
    close(&sum, &floats(&golden["sample_sum"]), 1e-12);
    let anchors = golden["anchors"].as_object().unwrap();
    assert!(MODEL.anchors.keys().eq(anchors.keys()));
    for (name, point) in anchors {
        close(&MODEL.anchors[name], &floats(point), 1e-14);
    }
    let primitives = golden["primitives"].as_array().unwrap();
    assert_eq!(MODEL.primitives.len(), primitives.len());
    for (primitive, expected) in MODEL.primitives.iter().zip(primitives) {
        assert_eq!(primitive.name, expected["name"]);
        assert_eq!(primitive.material as u64, expected["material"]);
        assert_eq!(primitive.indices.count, expected["indices"]);
        assert_eq!(primitive.indices.offset, expected["offset"]);
        assert_eq!(primitive.position.count, expected["positions"]);
        close(&primitive.matrix, &floats(&expected["matrix"]), 1e-15);
    }
    for case in golden["projections"].as_array().unwrap() {
        let pose = array(&case["orientation"]);
        let (zoom, aspect) = (
            case["zoom"].as_f64().unwrap(),
            case["aspect"].as_f64().unwrap(),
        );
        for (name, expected) in case["anchors"].as_object().unwrap() {
            let actual = MODEL.project_anchor(name, pose, zoom, aspect).unwrap();
            close(&actual, &floats(expected), 1e-12);
        }
        let shadow = contact_shadow(&MODEL.samples, pose, zoom, aspect);
        close(&shadow, &floats(&case["shadow"]), 1e-12);
    }
}

#[test]
fn runtime_model_is_the_supplied_embedded_glb() {
    let manifest: Value = serde_json::from_slice(&asset("manifest.json")).unwrap();
    assert_eq!(GLB.len() as u64, manifest["source"]["bytes"]);
    let triangles: u32 = MODEL.primitives.iter().map(|p| p.indices.count / 3).sum();
    assert_eq!((MODEL.primitives.len(), triangles), (8, 64001));
    let target = &manifest["cameras"]["common"]["target_world_m"];
    close(&MODEL.center, &floats(target), 2e-8);
    for material in &MODEL.materials {
        let texture = material.pbr.base_color_texture.unwrap().index;
        let image = MODEL.image_bytes(texture).unwrap();
        assert!(image.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
    let blended = |m: &&mx4_core::gltf::Material| m.alpha_mode == AlphaMode::Blend;
    assert_eq!(MODEL.materials.iter().filter(blended).count(), 2);
}

#[test]
fn source_anchors_project_to_the_reference_including_recovered_leds() {
    for (view, anchors) in [
        (View::Overview, &SURFACE.overview),
        (View::Underside, &SURFACE.underside),
    ] {
        for (name, anchor) in anchors {
            let projected = MODEL.project_anchor(name, view.orientation(), 1.0, 1.0);
            close(&projected.unwrap(), &anchor.normalized, 2e-8);
        }
    }
    assert!(
        MODEL
            .project_anchor("nothing", View::Overview.orientation(), 1.0, 1.0)
            .is_none()
    );
}

#[test]
fn rotation_and_zoom_keep_surface_registration() {
    for angle in [-PI, -0.7, 0.7, PI] {
        let pose = [(angle / 2.0).cos(), (angle / 2.0).sin(), 0.0, 0.0];
        let projected = MODEL
            .project_anchor("haptic_panel", pose, 1.15, 1.5)
            .unwrap();
        let point = MODEL.anchors["haptic_panel"];
        let delta = std::array::from_fn(|k| point[k] - MODEL.center[k]);
        let [x, y, _] = transform(&rotation(pose), delta, 0.0);
        let expected = [0.5 + x * 1.15 / (EXTENT * 1.5), 0.5 - y * 1.15 / EXTENT];
        close(&projected, &expected, 1e-12);
    }
    let center = project_point([0.0; 3], [0.0; 3], View::Overview.orientation(), 1.7, 0.6);
    assert_eq!(center, [0.5, 0.5]);
}

#[test]
fn contact_shadow_sits_under_the_true_silhouette_for_any_pose() {
    // Sparse enough to evaluate every frame.
    assert!((500..1500).contains(&MODEL.samples.len()));
    for pose in [
        View::Overview.orientation(),
        View::Haptic.orientation(),
        View::Underside.orientation(),
        [0.0, 0.0, 0.0, 1.0],
    ] {
        let points = MODEL
            .samples
            .iter()
            .map(|&p| transform(&rotation(pose), p, 0.0));
        let points: Vec<_> = points.map(|p| p.map(|v| v * 2.0 / EXTENT)).collect();
        let low = |k: usize| points.iter().map(|p| p[k]).fold(f64::MAX, f64::min);
        let high = |k: usize| points.iter().map(|p| p[k]).fold(f64::MIN, f64::max);
        let [cx, cy, rx, ry] = contact_shadow(&MODEL.samples, pose, 1.0, 1.0);
        close(&[cy], &[low(1)], 1e-12);
        assert!(low(0) <= cx && cx <= high(0));
        assert!(0.0 < ry && ry < rx && rx <= high(0) - low(0));
        let wide = contact_shadow(&MODEL.samples, pose, 1.4, 2.0);
        close(&wide, &[cx * 0.7, cy * 1.4, rx * 0.7, ry * 1.4], 1e-12);
    }
}

fn error(data: &[u8]) -> String {
    let error = ModelData::parse(data, &SURFACE).err();
    error.expect("The model must be rejected").to_string()
}

fn rewritten(pointer: &str, value: Value) -> String {
    let size = u32::from_le_bytes(GLB[12..16].try_into().unwrap()) as usize;
    let mut document: Value = serde_json::from_slice(&GLB[20..20 + size]).unwrap();
    match document.pointer_mut(pointer) {
        Some(slot) => *slot = value,
        None => document[&pointer[1..]] = value,
    }
    let json = document.to_string();
    let mut data = b"glTF\x02\0\0\0".to_vec();
    let total = 20 + json.len() + GLB.len() - 20 - size;
    data.extend((total as u32).to_le_bytes());
    data.extend((json.len() as u32).to_le_bytes());
    data.extend(b"JSON");
    data.extend(json.as_bytes());
    data.extend(&GLB[20 + size..]);
    error(&data)
}

#[test]
fn rejects_truncated_external_and_malformed_models() {
    assert!(error(&GLB[..GLB.len() - 4]).contains("complete"));
    assert!(error(b"glTF").contains("size"));
    let node = MODEL.primitives.len(); // Any node below the root closes a cycle.
    for (pointer, value, message) in [
        ("/asset/version", json!("1.0"), "Unsupported glTF version"),
        (
            "/extensionsRequired",
            json!(["KHR_x"]),
            "required extension",
        ),
        (
            "/buffers/0",
            json!({"byteLength": 4, "uri": "https://example.com/private.bin"}),
            "embedded",
        ),
        ("/buffers/0", json!({"byteLength": 99_999_999}), "embedded"),
        (
            "/images/0",
            json!({"uri": "file:///not-an-asset.png"}),
            "embedded",
        ),
        (
            "/images/0",
            json!({"mimeType": "image/jpeg", "bufferView": 0}),
            "embedded PNG",
        ),
        (
            "/images/0",
            json!({"mimeType": "image/png", "bufferView": 9999}),
            "buffer view",
        ),
        ("/nodes/0", json!({"children": [0]}), "cyclic"),
        ("/nodes/0", json!({"children": [node, node]}), "Repeated"),
        ("/nodes/0", json!({}), "no geometry"),
        (
            "/nodes/0",
            json!({"rotation": [0, 0, 0, 0], "children": [1]}),
            "quaternion",
        ),
        (
            "/meshes/0",
            json!({"primitives": [{"attributes": {}, "indices": 0, "mode": 1}]}),
            "triangle meshes",
        ),
        (
            "/meshes/0",
            json!({"primitives": [{"attributes": {}, "indices": 0}]}),
            "product mesh attributes",
        ),
        ("/accessors", json!([]), "Missing accessor"),
        ("/scenes", json!([]), "Missing scene"),
    ] {
        let error = rewritten(pointer, value);
        assert!(error.contains(message), "{pointer}: {error}");
    }
}

#[test]
fn rejects_accessors_outside_their_buffer_view() {
    let accessor = |count: u64, offset: u64| json!({"bufferView": 0, "componentType": 5126, "type": "VEC3", "count": count, "byteOffset": offset});
    let position = 1; // The first attribute that the first mesh loads.
    for value in [
        accessor(99_999_999, 0),
        accessor(u64::from(u32::MAX), u64::from(u32::MAX)),
        accessor(0, 0),
    ] {
        let error = rewritten(&format!("/accessors/{position}"), value);
        assert!(error.contains("Accessor exceeds"), "{error}");
    }
}
