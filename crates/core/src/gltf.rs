//! Small, offline glTF 2.0 loader and projection math for the supplied mouse.
//!
//! Only embedded GLB resources and triangle meshes are accepted. The renderer uses
//! the original attribute buffers, node transforms and textures without a model
//! engine. Quaternion ordering is `[w, x, y, z]`, matrices are row-major.

use std::{array::from_fn, collections::HashSet, f64::consts::PI};

use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use serde::Deserialize;

pub type Vec3 = [f64; 3];
pub type Quaternion = [f64; 4];
pub type Matrix = [f64; 16];

/// Model width in metres that fills the viewport at zoom 1.
pub const EXTENT: f64 = 0.17;
const IDENTITY: Matrix = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    from_fn(|i| (0..4).map(|k| a[i / 4 * 4 + k] * b[k * 4 + i % 4]).sum())
}

/// Transforms a point (`w` 1) or a direction (`w` 0).
pub fn transform(matrix: &Matrix, point: Vec3, w: f64) -> Vec3 {
    from_fn(|r| (0..3).map(|k| matrix[r * 4 + k] * point[k]).sum::<f64>() + matrix[r * 4 + 3] * w)
}

fn rotation_matrix(quaternion: Quaternion) -> Result<Matrix> {
    let length = quaternion.iter().map(|v| v * v).sum::<f64>().sqrt();
    ensure!(
        length.is_finite() && length >= 1e-10,
        "Orientation must be a finite, nonzero quaternion"
    );
    Ok(rotation(quaternion.map(|v| v / length)))
}

/// Rotation matrix of a unit quaternion.
#[rustfmt::skip]
pub fn rotation([w, x, y, z]: Quaternion) -> Matrix {
    [
        1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w), 0.0,
        2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w), 0.0,
        2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y), 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]
}

/// Converts a rotation matrix to a normalized quaternion.
fn quaternion(m: &Matrix) -> Quaternion {
    let q = if m[0] + m[5] + m[10] > 0.0 {
        let s = (m[0] + m[5] + m[10] + 1.0).sqrt() * 2.0;
        [
            s / 4.0,
            (m[9] - m[6]) / s,
            (m[2] - m[8]) / s,
            (m[4] - m[1]) / s,
        ]
    } else if m[0] > m[5] && m[0] > m[10] {
        let s = (1.0 + m[0] - m[5] - m[10]).sqrt() * 2.0;
        [
            (m[9] - m[6]) / s,
            s / 4.0,
            (m[1] + m[4]) / s,
            (m[2] + m[8]) / s,
        ]
    } else if m[5] > m[10] {
        let s = (1.0 + m[5] - m[0] - m[10]).sqrt() * 2.0;
        [
            (m[2] - m[8]) / s,
            (m[1] + m[4]) / s,
            s / 4.0,
            (m[6] + m[9]) / s,
        ]
    } else {
        let s = (1.0 + m[10] - m[0] - m[5]).sqrt() * 2.0;
        [
            (m[4] - m[1]) / s,
            (m[2] + m[8]) / s,
            (m[6] + m[9]) / s,
            s / 4.0,
        ]
    };
    normalized(q)
}

fn normalized<const N: usize>(vector: [f64; N]) -> [f64; N] {
    let length = vector.iter().map(|v| v * v).sum::<f64>().sqrt();
    vector.map(|v| v / length)
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Matches the orthographic product camera of the baked pictures with a model rotation.
fn camera_orientation(offset: Vec3, roll: f64) -> Quaternion {
    let z = normalized(offset);
    let x = normalized(cross([0.0, 1.0, 0.0], z));
    let y = cross(z, x);
    let (s, c) = roll.sin_cos();
    let mut matrix = IDENTITY;
    for k in 0..3 {
        matrix[k] = c * x[k] + s * y[k];
        matrix[4 + k] = -s * x[k] + c * y[k];
        matrix[8 + k] = z[k];
    }
    quaternion(&matrix)
}

/// The parked page poses of the mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Overview,
    Haptic,
    Underside,
}

impl View {
    // The pictures were baked with this rounded angle; the anchors only match with it.
    #[allow(clippy::approx_constant)]
    pub fn orientation(self) -> Quaternion {
        match self {
            Self::Overview => camera_orientation([-0.15, 0.23, 0.13], 1.047198),
            Self::Haptic => camera_orientation([-0.30, 0.095, 0.055], 0.86),
            Self::Underside => camera_orientation([-0.04, -0.30, 0.07], PI),
        }
    }
}

/// `surface-anchors.json`: visible controls registered in the two product pictures.
#[derive(Debug, Deserialize)]
pub struct SurfaceAnchors {
    pub overview: IndexMap<String, SurfaceAnchor>,
    pub underside: IndexMap<String, SurfaceAnchor>,
}

#[derive(Debug, Deserialize)]
pub struct SurfaceAnchor {
    pub normalized: [f64; 2],
    pub source_mm: Option<Vec3>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    asset: Asset,
    #[serde(default)]
    extensions_required: Vec<String>,
    #[serde(default)]
    buffers: Vec<Buffer>,
    #[serde(default)]
    buffer_views: Vec<BufferView>,
    #[serde(default)]
    accessors: Vec<Accessor>,
    #[serde(default)]
    materials: Vec<Material>,
    #[serde(default)]
    meshes: Vec<Mesh>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    scene: usize,
    #[serde(default)]
    scenes: Vec<Scene>,
    #[serde(default)]
    images: Vec<Image>,
    #[serde(default)]
    textures: Vec<Texture>,
}

#[derive(Deserialize)]
struct Asset {
    version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Buffer {
    byte_length: u32,
    uri: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BufferView {
    #[serde(default)]
    buffer: u32,
    #[serde(default)]
    byte_offset: u32,
    byte_length: u32,
    byte_stride: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accessor {
    buffer_view: usize,
    #[serde(default)]
    byte_offset: u32,
    component_type: u32,
    count: u32,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    normalized: bool,
    sparse: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Mesh {
    #[serde(default)]
    name: String,
    primitives: Vec<MeshPrimitive>,
}

#[derive(Deserialize)]
struct MeshPrimitive {
    attributes: IndexMap<String, usize>,
    indices: usize,
    #[serde(default)]
    material: usize,
    mode: Option<u32>,
    targets: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Node {
    name: Option<String>,
    mesh: Option<usize>,
    #[serde(default)]
    children: Vec<usize>,
    matrix: Option<Matrix>,
    rotation: Option<[f64; 4]>,
    scale: Option<Vec3>,
    translation: Option<Vec3>,
}

impl Node {
    fn matrix(&self) -> Result<Matrix> {
        if let Some(columns) = self.matrix {
            return Ok(from_fn(|i| columns[i % 4 * 4 + i / 4]));
        }
        let [x, y, z, w] = self.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let mut matrix = rotation_matrix([w, x, y, z])?;
        let scale = self.scale.unwrap_or([1.0; 3]);
        let translation = self.translation.unwrap_or_default();
        for r in 0..3 {
            for c in 0..3 {
                matrix[r * 4 + c] *= scale[c];
            }
            matrix[r * 4 + 3] = translation[r];
        }
        Ok(matrix)
    }
}

#[derive(Deserialize)]
struct Scene {
    nodes: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    uri: Option<String>,
    mime_type: Option<String>,
    buffer_view: Option<usize>,
}

#[derive(Deserialize)]
struct Texture {
    source: usize,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct TextureRef {
    pub index: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum AlphaMode {
    #[default]
    #[serde(rename = "OPAQUE")]
    Opaque,
    #[serde(rename = "MASK")]
    Mask,
    #[serde(rename = "BLEND")]
    Blend,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pbr {
    pub base_color_factor: [f32; 4],
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub base_color_texture: Option<TextureRef>,
    pub metallic_roughness_texture: Option<TextureRef>,
}

impl Default for Pbr {
    fn default() -> Self {
        Self {
            base_color_factor: [1.0; 4],
            metallic_factor: 1.0,
            roughness_factor: 1.0,
            base_color_texture: None,
            metallic_roughness_texture: None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    #[serde(default)]
    pub alpha_mode: AlphaMode,
    #[serde(default, rename = "pbrMetallicRoughness")]
    pub pbr: Pbr,
    pub normal_texture: Option<TextureRef>,
    pub emissive_texture: Option<TextureRef>,
    #[serde(default)]
    pub emissive_factor: [f32; 3],
}

/// Where the renderer finds one vertex attribute or index list in the binary chunk.
#[derive(Clone, Copy, Debug)]
pub struct Attribute {
    pub size: u32,
    /// The OpenGL component type, for example 5126 for `f32`.
    pub component: u32,
    pub count: u32,
    pub offset: u32,
    pub stride: u32,
    pub normalized: bool,
}

impl Attribute {
    /// First byte after the last element.
    pub fn end(&self) -> usize {
        let last = (self.count as usize - 1) * self.stride as usize;
        self.offset as usize + last + self.size as usize * component_size(self.component)
    }
}

fn component_size(component: u32) -> usize {
    match component {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        _ => 4,
    }
}

#[derive(Debug)]
pub struct Primitive {
    pub name: String,
    pub position: Attribute,
    pub normal: Attribute,
    pub tangent: Attribute,
    pub uv: Attribute,
    pub indices: Attribute,
    pub material: usize,
    pub matrix: Matrix,
}

/// Validated embedded geometry, material descriptions and source anchors.
pub struct ModelData<'a> {
    pub binary: &'a [u8],
    pub materials: Vec<Material>,
    pub primitives: Vec<Primitive>,
    pub center: Vec3,
    /// Sparse surface points around the center, for the floor shadow.
    pub samples: Vec<Vec3>,
    /// Named controls in model coordinates.
    pub anchors: IndexMap<String, Vec3>,
    document: Document,
}

impl<'a> ModelData<'a> {
    pub fn parse(data: &'a [u8], anchors: &SurfaceAnchors) -> Result<Self> {
        let (json, binary) = chunks(data)?;
        let mut document: Document =
            serde_json::from_slice(json).context("Invalid glTF document")?;
        ensure!(
            document.asset.version == "2.0" && document.extensions_required.is_empty(),
            "Unsupported glTF version or required extension"
        );
        ensure!(
            matches!(&document.buffers[..], [only] if only.uri.is_none() && only.byte_length as usize <= binary.len()),
            "Only a single embedded GLB buffer is supported"
        );
        let mut model = Self {
            binary,
            materials: std::mem::take(&mut document.materials),
            primitives: Vec::new(),
            center: [0.0; 3],
            samples: Vec::new(),
            anchors: IndexMap::new(),
            document,
        };
        model.load_geometry(anchors)?;
        for image in &model.document.images {
            ensure!(
                image.uri.is_none()
                    && matches!(image.mime_type.as_deref(), Some("image/png" | "image/jpeg")),
                "Only embedded PNG/JPEG images are supported"
            );
            model.buffer_view(image.buffer_view.context("Image without embedded data")?)?;
        }
        Ok(model)
    }

    fn load_geometry(&mut self, surface: &SurfaceAnchors) -> Result<()> {
        let mut bounds: Option<(Vec3, Vec3)> = None;
        let mut visited = HashSet::new();
        let mut registration = None;
        let scene = self
            .document
            .scenes
            .get(self.document.scene)
            .context("Missing scene")?;
        // Depth first in document order: the last entry is the next node.
        let mut pending: Vec<_> = scene.nodes.iter().rev().map(|&n| (n, IDENTITY)).collect();
        while let Some((index, parent)) = pending.pop() {
            ensure!(visited.insert(index), "Repeated or cyclic model node");
            let node = self.document.nodes.get(index).context("Missing node")?;
            let matrix = multiply(&parent, &node.matrix()?);
            if node.name.as_deref() == Some("METAL_EXTRA_PARTS") {
                // The mesh child repeats the name with the same transform.
                registration = Some(matrix);
            }
            if let Some(mesh) = node.mesh {
                let mesh = self.document.meshes.get(mesh).context("Missing mesh")?;
                for source in &mesh.primitives {
                    let primitive = self.primitive(&mesh.name, source, matrix)?;
                    // Bounds are computed from actual positions, rather than trusting
                    // metadata that could clip the product or its projected controls.
                    let points = self.points(&primitive.position);
                    let low: Vec3 =
                        from_fn(|k| points.iter().map(|p| p[k]).fold(f64::MAX, f64::min));
                    let high: Vec3 =
                        from_fn(|k| points.iter().map(|p| p[k]).fold(f64::MIN, f64::max));
                    for corner in 0..8 {
                        let corner = from_fn(|k| {
                            if corner >> k & 1 == 0 {
                                low[k]
                            } else {
                                high[k]
                            }
                        });
                        let p = transform(&matrix, corner, 1.0);
                        let (low, high) = bounds.get_or_insert((p, p));
                        *low = from_fn(|k| low[k].min(p[k]));
                        *high = from_fn(|k| high[k].max(p[k]));
                    }
                    // A sparse surface sample lets the renderer follow the true silhouette cheaply.
                    let step = (points.len() / 120).max(1);
                    let sparse = points.iter().step_by(step);
                    self.samples
                        .extend(sparse.map(|&p| transform(&matrix, p, 1.0)));
                    self.primitives.push(primitive);
                }
            }
            pending.extend(node.children.iter().rev().map(|&child| (child, matrix)));
        }
        let (low, high) = bounds.context("Model has no geometry")?;
        self.center = from_fn(|k| (low[k] + high[k]) / 2.0);
        for p in &mut self.samples {
            *p = from_fn(|k| p[k] - self.center[k]);
        }
        if let Some(matrix) = registration {
            self.anchors = self.locate_anchors(&matrix, surface);
        }
        Ok(())
    }

    fn primitive(&self, name: &str, source: &MeshPrimitive, matrix: Matrix) -> Result<Primitive> {
        ensure!(
            source.mode.unwrap_or(4) == 4 && source.targets.is_none(),
            "Only static triangle meshes are supported"
        );
        let attribute = |name| {
            let index = source.attributes.get(name);
            self.attribute(*index.context("Missing product mesh attributes")?)
        };
        let primitive = Primitive {
            name: name.to_owned(),
            position: attribute("POSITION")?,
            normal: attribute("NORMAL")?,
            tangent: attribute("TANGENT")?,
            uv: attribute("TEXCOORD_0")?,
            indices: self.attribute(source.indices)?,
            material: source.material,
            matrix,
        };
        let Attribute {
            size,
            component,
            count,
            ..
        } = primitive.position;
        ensure!(size == 3 && component == 5126, "Expected float positions");
        ensure!(
            primitive.indices.size == 1
                && matches!(primitive.indices.component, 5121 | 5123 | 5125),
            "Invalid triangle indices"
        );
        for &index in source.attributes.values() {
            ensure!(
                self.attribute(index)?.count == count,
                "Mesh attribute counts differ"
            );
        }
        ensure!(source.material < self.materials.len(), "Invalid material");
        Ok(primitive)
    }

    /// Reads float triples; `attribute` has verified that they lie inside the binary chunk.
    fn points(&self, attribute: &Attribute) -> Vec<Vec3> {
        let bytes = &self.binary[attribute.offset as usize..attribute.end()];
        bytes
            .chunks(attribute.stride as usize)
            .map(|item| {
                from_fn(|k| {
                    f32::from_le_bytes([
                        item[k * 4],
                        item[k * 4 + 1],
                        item[k * 4 + 2],
                        item[k * 4 + 3],
                    ])
                    .into()
                })
            })
            .collect()
    }

    fn buffer_view(&self, index: usize) -> Result<&'a [u8]> {
        let view = self
            .document
            .buffer_views
            .get(index)
            .context("Missing buffer view")?;
        let start = view.byte_offset as usize;
        (view.buffer == 0)
            .then(|| self.binary.get(start..start + view.byte_length as usize))
            .flatten()
            .context("Buffer view exceeds embedded data")
    }

    fn attribute(&self, index: usize) -> Result<Attribute> {
        let accessor = self
            .document
            .accessors
            .get(index)
            .context("Missing accessor")?;
        ensure!(
            accessor.sparse.is_none(),
            "Sparse geometry is not supported"
        );
        self.buffer_view(accessor.buffer_view)?;
        let view = &self.document.buffer_views[accessor.buffer_view];
        let size = match accessor.kind.as_str() {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            other => bail!("Unsupported accessor type {other}"),
        };
        ensure!(
            matches!(accessor.component_type, 5120..=5123 | 5125 | 5126),
            "Unsupported component type {}",
            accessor.component_type
        );
        let item = size * component_size(accessor.component_type) as u32;
        let stride = view.byte_stride.unwrap_or(item);
        ensure!(
            accessor.count >= 1
                && stride >= item
                && u64::from(accessor.byte_offset)
                    + u64::from(accessor.count - 1) * u64::from(stride)
                    + u64::from(item)
                    <= u64::from(view.byte_length),
            "Accessor exceeds its buffer view"
        );
        Ok(Attribute {
            size,
            component: accessor.component_type,
            count: accessor.count,
            offset: view.byte_offset + accessor.byte_offset,
            stride,
            normalized: accessor.normalized,
        })
    }

    /// The embedded PNG or JPEG file of a texture.
    pub fn image_bytes(&self, texture: usize) -> Result<&'a [u8]> {
        let texture = self
            .document
            .textures
            .get(texture)
            .context("Missing texture")?;
        let image = self
            .document
            .images
            .get(texture.source)
            .context("Missing image")?;
        self.buffer_view(image.buffer_view.context("Image without embedded data")?)
    }

    fn locate_anchors(&self, matrix: &Matrix, surface: &SurfaceAnchors) -> IndexMap<String, Vec3> {
        let r = rotation(View::Underside.orientation());
        let determinant = r[0] * r[6] - r[2] * r[4];
        surface
            .overview
            .iter()
            .chain(&surface.underside)
            .map(|(name, anchor)| {
                let point = match anchor.source_mm {
                    Some(source) => transform(matrix, source, 1.0),
                    None => {
                        // The three LED centers were registered in the underside image.
                        // Recover their points on the flat bottom surface once so they
                        // follow every subsequent 3D pose, including a free orbit.
                        let [x, y] = anchor.normalized;
                        let cy = -self.center[1];
                        let a = (x - 0.5) * EXTENT - r[1] * cy;
                        let b = (0.5 - y) * EXTENT - r[5] * cy;
                        let px = (a * r[6] - r[2] * b) / determinant;
                        let pz = (r[0] * b - a * r[4]) / determinant;
                        [px + self.center[0], 0.0, pz + self.center[2]]
                    }
                };
                (name.clone(), point)
            })
            .collect()
    }

    /// Viewport position of a named control, from 0 to 1 in both axes.
    pub fn project_anchor(
        &self,
        name: &str,
        orientation: Quaternion,
        zoom: f64,
        aspect: f64,
    ) -> Option<[f64; 2]> {
        let point = *self.anchors.get(name)?;
        Some(project_point(point, self.center, orientation, zoom, aspect))
    }
}

/// Splits a GLB file into its JSON and binary chunks.
fn chunks(data: &[u8]) -> Result<(&[u8], &[u8])> {
    ensure!(
        (20..=32 * 1024 * 1024).contains(&data.len()),
        "Invalid GLB size"
    );
    let word = |offset: usize| -> Result<usize> {
        let bytes = data
            .get(offset..offset + 4)
            .context("Truncated GLB chunk")?;
        Ok(u32::from_le_bytes(bytes.try_into()?) as usize)
    };
    ensure!(
        data.starts_with(b"glTF") && word(4)? == 2 && word(8)? == data.len(),
        "Expected a complete glTF 2.0 binary"
    );
    let (mut json, mut binary) = (None, None);
    let mut seen = HashSet::new();
    let mut offset = 12;
    while offset < data.len() {
        let (size, kind) = (word(offset)?, word(offset + 4)?);
        offset += 8;
        let chunk = data
            .get(offset..offset + size)
            .context("Truncated GLB chunk")?;
        ensure!(seen.insert(kind), "Duplicate GLB chunk");
        match kind {
            0x4E4F_534A => json = Some(chunk),
            0x004E_4942 => binary = Some(chunk),
            _ => {}
        }
        offset += size;
    }
    json.zip(binary)
        .context("GLB must embed JSON and binary chunks")
}

/// Clip-space scale of a model point; the shorter viewport side shows the full extent.
pub fn clip_scale(zoom: f64, aspect: f64) -> [f64; 2] {
    [
        2.0 * zoom / (EXTENT * aspect.max(1.0)),
        2.0 * zoom / (EXTENT * (1.0 / aspect).max(1.0)),
    ]
}

/// `orientation` must be a unit quaternion here and below; `ModelMotion` only produces those.
pub fn project_point(
    point: Vec3,
    center: Vec3,
    orientation: Quaternion,
    zoom: f64,
    aspect: f64,
) -> [f64; 2] {
    let centered = from_fn(|k| point[k] - center[k]);
    let [x, y, _] = transform(&rotation(orientation), centered, 0.0);
    let [sx, sy] = clip_scale(zoom, aspect);
    [0.5 + x * sx / 2.0, 0.5 - y * sy / 2.0]
}

/// Clip-space `[cx, cy, rx, ry]` of a soft floor shadow under the posed model.
///
/// The floor stays fixed below the camera while the product turns, so the
/// ellipse follows the lowest visible part of the actual silhouette.
pub fn contact_shadow(
    samples: &[Vec3],
    orientation: Quaternion,
    zoom: f64,
    aspect: f64,
) -> [f64; 4] {
    let r = rotation(orientation);
    let points = || {
        samples.iter().map(|p| {
            let [x, y, _] = transform(&r, *p, 0.0);
            (x, y)
        })
    };
    let range = |values: &mut dyn Iterator<Item = f64>| {
        values.fold((f64::MAX, f64::MIN), |(low, high), v| {
            (low.min(v), high.max(v))
        })
    };
    let (low, high) = range(&mut points().map(|p| p.1));
    let (left, right) = range(&mut points().map(|p| p.0));
    let floor = low + 0.3 * (high - low);
    let (base_left, base_right) = range(&mut points().filter(|p| p.1 <= floor).map(|p| p.0));
    let [sx, sy] = clip_scale(zoom, aspect);
    let half = ((base_right - base_left) / 2.0).max((right - left) * 0.3) * 1.12;
    [
        (base_left + base_right) / 2.0 * sx,
        low * sy,
        half * sx,
        half * 0.2 * sy,
    ]
}
