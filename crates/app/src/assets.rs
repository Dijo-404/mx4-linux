//! Files compiled into the binary.

use std::sync::LazyLock;

use mx4_core::{gltf::SurfaceAnchors, mouse_motion::Orbit};
use serde_json::Value;

pub const STYLESHEET: &str = include_str!("../assets/reference.css");
pub const APP_ICON: &[u8] = include_bytes!("../icons/io.github.mx4linux.Control.svg");
/// JetBrains Mono, regular and bold.
pub const FONTS: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
];
pub const MODEL: &[u8] = include_bytes!("../assets/mouse/model.glb");

// The `expect`s below read constants of this binary; the tests cover them.
pub static ANCHORS: LazyLock<SurfaceAnchors> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/mouse/surface-anchors.json"))
        .expect("surface-anchors.json is valid")
});
pub static ORBIT: LazyLock<Orbit> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/mouse/orbit.json")).expect("orbit.json is valid")
});
/// Picture names of one turn of the scroll wheel, in order.
pub static WHEEL_TIMELINE: LazyLock<Vec<String>> = LazyLock::new(|| {
    let manifest: Value = serde_json::from_str(include_str!("../assets/mouse/manifest.json"))
        .expect("manifest.json is valid");
    let timeline = manifest["wheel_motion"]["timeline"].as_array();
    let names = timeline.into_iter().flatten().filter_map(Value::as_str);
    names.map(str::to_owned).collect()
});

/// The file of a baked mouse picture, for example `overview.png`.
pub fn picture(name: &str) -> Option<&'static [u8]> {
    let found = PICTURES.iter().find(|(known, _)| *known == name);
    found.map(|(_, data)| *data)
}

const PICTURES: [(&str, &[u8]); 43] = [
    (
        "orbit-overview-00.png",
        include_bytes!("../assets/mouse/orbit-overview-00.png"),
    ),
    (
        "orbit-overview-01.png",
        include_bytes!("../assets/mouse/orbit-overview-01.png"),
    ),
    (
        "orbit-overview-02.png",
        include_bytes!("../assets/mouse/orbit-overview-02.png"),
    ),
    (
        "orbit-overview-03.png",
        include_bytes!("../assets/mouse/orbit-overview-03.png"),
    ),
    (
        "orbit-overview-04.png",
        include_bytes!("../assets/mouse/orbit-overview-04.png"),
    ),
    (
        "orbit-overview-05.png",
        include_bytes!("../assets/mouse/orbit-overview-05.png"),
    ),
    (
        "orbit-overview-06.png",
        include_bytes!("../assets/mouse/orbit-overview-06.png"),
    ),
    (
        "orbit-overview-07.png",
        include_bytes!("../assets/mouse/orbit-overview-07.png"),
    ),
    (
        "orbit-overview-08.png",
        include_bytes!("../assets/mouse/orbit-overview-08.png"),
    ),
    (
        "orbit-overview-09.png",
        include_bytes!("../assets/mouse/orbit-overview-09.png"),
    ),
    (
        "orbit-overview-10.png",
        include_bytes!("../assets/mouse/orbit-overview-10.png"),
    ),
    (
        "orbit-overview-11.png",
        include_bytes!("../assets/mouse/orbit-overview-11.png"),
    ),
    (
        "orbit-overview-12.png",
        include_bytes!("../assets/mouse/orbit-overview-12.png"),
    ),
    (
        "orbit-overview-13.png",
        include_bytes!("../assets/mouse/orbit-overview-13.png"),
    ),
    (
        "orbit-overview-14.png",
        include_bytes!("../assets/mouse/orbit-overview-14.png"),
    ),
    (
        "orbit-overview-15.png",
        include_bytes!("../assets/mouse/orbit-overview-15.png"),
    ),
    (
        "orbit-overview-16.png",
        include_bytes!("../assets/mouse/orbit-overview-16.png"),
    ),
    (
        "orbit-underside-00.png",
        include_bytes!("../assets/mouse/orbit-underside-00.png"),
    ),
    (
        "orbit-underside-01.png",
        include_bytes!("../assets/mouse/orbit-underside-01.png"),
    ),
    (
        "orbit-underside-02.png",
        include_bytes!("../assets/mouse/orbit-underside-02.png"),
    ),
    (
        "orbit-underside-03.png",
        include_bytes!("../assets/mouse/orbit-underside-03.png"),
    ),
    (
        "orbit-underside-04.png",
        include_bytes!("../assets/mouse/orbit-underside-04.png"),
    ),
    (
        "orbit-underside-05.png",
        include_bytes!("../assets/mouse/orbit-underside-05.png"),
    ),
    (
        "orbit-underside-06.png",
        include_bytes!("../assets/mouse/orbit-underside-06.png"),
    ),
    (
        "orbit-underside-07.png",
        include_bytes!("../assets/mouse/orbit-underside-07.png"),
    ),
    (
        "orbit-underside-08.png",
        include_bytes!("../assets/mouse/orbit-underside-08.png"),
    ),
    (
        "orbit-underside-09.png",
        include_bytes!("../assets/mouse/orbit-underside-09.png"),
    ),
    (
        "orbit-underside-10.png",
        include_bytes!("../assets/mouse/orbit-underside-10.png"),
    ),
    (
        "orbit-underside-11.png",
        include_bytes!("../assets/mouse/orbit-underside-11.png"),
    ),
    (
        "orbit-underside-12.png",
        include_bytes!("../assets/mouse/orbit-underside-12.png"),
    ),
    (
        "orbit-underside-13.png",
        include_bytes!("../assets/mouse/orbit-underside-13.png"),
    ),
    (
        "orbit-underside-14.png",
        include_bytes!("../assets/mouse/orbit-underside-14.png"),
    ),
    (
        "orbit-underside-15.png",
        include_bytes!("../assets/mouse/orbit-underside-15.png"),
    ),
    (
        "orbit-underside-16.png",
        include_bytes!("../assets/mouse/orbit-underside-16.png"),
    ),
    (
        "overview.png",
        include_bytes!("../assets/mouse/overview.png"),
    ),
    (
        "underside.png",
        include_bytes!("../assets/mouse/underside.png"),
    ),
    (
        "wheel-01.png",
        include_bytes!("../assets/mouse/wheel-01.png"),
    ),
    (
        "wheel-02.png",
        include_bytes!("../assets/mouse/wheel-02.png"),
    ),
    (
        "wheel-03.png",
        include_bytes!("../assets/mouse/wheel-03.png"),
    ),
    (
        "wheel-04.png",
        include_bytes!("../assets/mouse/wheel-04.png"),
    ),
    (
        "wheel-05.png",
        include_bytes!("../assets/mouse/wheel-05.png"),
    ),
    (
        "wheel-06.png",
        include_bytes!("../assets/mouse/wheel-06.png"),
    ),
    (
        "wheel-07.png",
        include_bytes!("../assets/mouse/wheel-07.png"),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_referenced_picture_is_embedded() {
        let views = &ORBIT.views;
        let orbit = views.overview.iter().chain(&views.underside);
        let named = orbit.map(|frame| &frame.file).chain(&*WHEEL_TIMELINE);
        for name in named {
            let data = picture(name).unwrap_or_else(|| panic!("{name} is missing"));
            assert!(data.starts_with(b"\x89PNG"));
        }
        assert!(WHEEL_TIMELINE.len() > 7);
        assert!(ANCHORS.overview.contains_key("main_wheel"));
        assert!(picture("other.png").is_none());
    }
}
