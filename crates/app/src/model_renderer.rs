//! Native, demand-rendered GLB product canvas using GTK's own GL context.
//!
//! libepoxy is already a GTK dependency and resolves the OpenGL entry points.
//! Context or model failures are reported to the host, which retains the
//! static illustration.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io::Write as _,
    rc::Rc,
    sync::OnceLock,
};

use adw::{prelude::*, subclass::prelude::*};
use anyhow::{Context as _, Result, anyhow, ensure};
use glow::HasContext;
use gtk::{gdk, gio, glib};
use mx4_core::gltf::{
    AlphaMode, Matrix, ModelData, Primitive, Quaternion, View, clip_scale, contact_shadow, rotation,
};

use crate::assets;

const VERTEX_SHADER: &str = r"#version 330 core
layout(location=0) in vec3 position;
layout(location=1) in vec3 normal;
layout(location=2) in vec4 tangent;
layout(location=3) in vec2 uv;
uniform mat4 node;
uniform mat4 rotation;
uniform vec3 center;
uniform vec2 scale;
out vec3 vNormal;
out vec3 vTangent;
out float vHandedness;
out vec2 vUV;
out vec3 vPosition;
void main() {
    vec3 world = (node * vec4(position, 1.0)).xyz - center;
    vec3 p = (rotation * vec4(world, 0.0)).xyz;
    gl_Position = vec4(p.x * scale.x, p.y * scale.y, -p.z * 5.0, 1.0);
    vNormal = normalize(mat3(rotation * node) * normal);
    vTangent = normalize(mat3(rotation * node) * tangent.xyz);
    vHandedness = tangent.w;
    vPosition = p;
    vUV = uv;
}
";
const FRAGMENT_SHADER: &str = r"#version 330 core
in vec3 vNormal;
in vec3 vTangent;
in float vHandedness;
in vec2 vUV;
in vec3 vPosition;
uniform sampler2D baseMap;
uniform sampler2D normalMap;
uniform sampler2D ormMap;
uniform sampler2D emissiveMap;
uniform vec4 baseFactor;
uniform vec2 materialFactors;
uniform vec3 emissiveFactor;
uniform bool transparent;
out vec4 color;
const float PI = 3.14159265359;
const vec3 KEY = vec3(-0.42, 0.78, 0.46);
// A Gaussian softbox that widens with roughness while keeping its energy.
float box(vec3 r, vec3 d, float size, float rough) {
    float w = size*size + rough*rough;
    return exp(-2.0*(1.0-dot(r,normalize(d)))/w) * size*size/w;
}
// Procedural photo studio in view space: dark floor, soft ceiling, an overhead
// key, a right strip and a rear kicker that outlines the silhouette.
vec3 studio(vec3 r, float rough) {
    float spread = 0.55 + rough;
    vec3 env = mix(vec3(0.03,0.028,0.028), vec3(0.62,0.62,0.64), smoothstep(-spread, spread, r.y));
    env += vec3(3.4,3.35,3.3) * box(r, KEY, 0.48, rough);
    env += vec3(1.5) * box(r, vec3(0.15,0.10,1.0), 0.62, rough);
    env += vec3(1.9,1.92,2.0) * box(r, vec3(0.95,0.18,0.05), 0.20, rough);
    env += vec3(1.5) * box(r, vec3(-0.30,0.45,-1.0), 0.32, rough);
    return env;
}
// Split-sum environment BRDF fit (Karis 2014): no lookup texture required.
vec2 envBRDF(float rough, float nv) {
    vec4 r = rough*vec4(-1.0,-0.0275,-0.572,0.022) + vec4(1.0,0.0425,1.04,-0.04);
    float a = min(r.x*r.x, exp2(-9.28*nv))*r.x + r.y;
    return vec2(-1.04,1.04)*a + r.zw;
}
vec3 filmic(vec3 x) {
    return clamp((x*(2.51*x+0.03))/(x*(2.43*x+0.59)+0.14),0.0,1.0);
}
vec3 srgb(vec3 x) {
    return mix(12.92*x,1.055*pow(x,vec3(1.0/2.4))-0.055,step(vec3(0.0031308),x));
}
void main() {
    vec4 base = texture(baseMap,vUV)*baseFactor;
    vec3 albedo = pow(base.rgb,vec3(2.2));
    vec3 orm = texture(ormMap,vUV).rgb;
    float rough = clamp(orm.g*materialFactors.y,0.06,1.0);
    float metal = clamp(orm.b*materialFactors.x,0.0,1.0);
    vec3 n = normalize(vNormal);
    vec3 t = normalize(vTangent-n*dot(n,vTangent));
    vec3 b = normalize(cross(n,t))*vHandedness;
    n = normalize(mat3(t,b,n)*(texture(normalMap,vUV).xyz*2.0-1.0));
    if (!gl_FrontFacing) n = -n;
    vec3 v = vec3(0.0,0.0,1.0);
    float nv = max(dot(n,v),1e-4);
    vec3 f0 = mix(vec3(0.04),albedo,metal);
    vec2 ab = envBRDF(rough, nv);
    float ao = orm.r;
    // Lagarde's specular occlusion keeps crevices from mirroring the studio.
    float specAO = clamp(pow(nv+ao, exp2(-16.0*rough-1.0)) - 1.0 + ao, 0.0, 1.0);
    vec3 lit = albedo*(1.0-metal)*studio(n,1.0)*ao;
    lit += studio(reflect(-v,n), rough)*(f0*ab.x+ab.y)*specAO;
    // One crisp direct highlight from the key's direction adds sparkle on gloss.
    vec3 l = normalize(KEY);
    vec3 h = normalize(v+l);
    float a2 = pow(max(rough*rough,0.03),2.0);
    float d = a2/(PI*pow(max(dot(n,h),0.0)*max(dot(n,h),0.0)*(a2-1.0)+1.0,2.0));
    lit += vec3(0.9)*d*(f0+(1.0-f0)*pow(1.0-max(dot(v,h),0.0),5.0))*max(dot(n,l),0.0)*0.25*specAO;
    lit += pow(texture(emissiveMap,vUV).rgb,vec3(2.2))*emissiveFactor*1.6;
    float alpha = transparent ? base.a : 1.0;
    if (alpha < 0.01) discard;
    color = vec4(srgb(filmic(lit*1.3))*alpha,alpha);
}
";
const SHADOW_VERTEX: &str = r"#version 330 core
out vec2 position;
void main() {
    position = vec2(gl_VertexID & 1, gl_VertexID >> 1)*2.0-1.0;
    gl_Position = vec4(position, 0.0, 1.0);
}
";
const SHADOW_FRAGMENT: &str = r"#version 330 core
in vec2 position;
uniform vec4 ellipse;
out vec4 color;
void main() {
    vec2 d = (position-ellipse.xy)/ellipse.zw;
    float r = dot(d,d);
    // Wide penumbra plus a tighter contact core, premultiplied black.
    color = vec4(0.0,0.0,0.0, 0.16*exp(-r*1.6) + 0.30*exp(-r*7.0));
}
";

/// Embedded textures decoded at the same time.
const DECODERS: usize = 4;

/// The immutable source model, shared by all canvases.
fn load_model() -> Result<&'static ModelData<'static>> {
    static MODEL: OnceLock<Result<ModelData<'static>, String>> = OnceLock::new();
    let parse = || ModelData::parse(assets::MODEL, &assets::ANCHORS).map_err(|e| e.to_string());
    MODEL
        .get_or_init(parse)
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
}

/// GTK's GL contexts share texture objects, so every live renderer uses one decoded
/// set. The last renderer to release its context deletes it.
#[derive(Default)]
struct Textures {
    users: Vec<ModelRenderer>,
    uploaded: BTreeMap<usize, glow::Texture>,
    waiting: Vec<usize>,
    /// Textures that are not uploaded yet, including those being decoded.
    missing: usize,
    /// Changes with every new set, so that a decoder of an old set stops.
    generation: u32,
}

thread_local! {
    static TEXTURES: RefCell<Textures> = RefCell::default();
}

impl Textures {
    /// Adds a renderer whose context is set up; the first one starts the decoders.
    fn acquire(user: &ModelRenderer, model: &ModelData) {
        let generation = TEXTURES.with_borrow_mut(|textures| {
            textures.users.push(user.clone());
            if textures.users.len() > 1 {
                return None;
            }
            let used = model.materials.iter().flat_map(|material| {
                [
                    material.pbr.base_color_texture,
                    material.normal_texture,
                    material.pbr.metallic_roughness_texture,
                    material.emissive_texture,
                ]
            });
            textures.waiting = used.flatten().map(|texture| texture.index).collect();
            textures.waiting.sort_unstable();
            textures.waiting.dedup();
            textures.missing = textures.waiting.len();
            textures.generation += 1;
            Some(textures.generation)
        });
        if let Some(generation) = generation {
            for _ in 0..DECODERS {
                glib::spawn_future_local(Self::load(generation));
            }
        }
    }

    /// Decodes on worker threads and uploads on this one, until nothing is waiting.
    async fn load(generation: u32) {
        let current = |textures: &Textures| textures.generation == generation;
        while let Some(index) =
            TEXTURES.with_borrow_mut(|t| if current(t) { t.waiting.pop() } else { None })
        {
            let decoded = gio::spawn_blocking(move || decode_texture(index)).await;
            let users = TEXTURES.with_borrow(|t| if current(t) { t.users.clone() } else { vec![] });
            let Some(first) = users.first() else { return };
            let result = decoded
                .unwrap_or_else(|_| Err(anyhow!("Embedded material texture could not be decoded")))
                .and_then(|image| first.imp().upload_texture(&image));
            match result {
                Ok(texture) => {
                    let complete = TEXTURES.with_borrow_mut(|textures| {
                        textures.uploaded.insert(index, texture);
                        textures.missing -= 1;
                        textures.missing == 0
                    });
                    if complete {
                        users.iter().for_each(|user| user.queue_render());
                    }
                }
                Err(error) => {
                    for user in users {
                        user.make_current();
                        user.imp().release(user.error().is_none());
                        user.imp().defer_failure(format!("{error:#}"));
                    }
                    return;
                }
            }
        }
    }

    /// Removes a renderer; returns the textures that nobody uses any more.
    fn release(user: &ModelRenderer) -> BTreeMap<usize, glow::Texture> {
        TEXTURES.with_borrow_mut(|textures| {
            textures.users.retain(|other| other != user);
            if !textures.users.is_empty() {
                return BTreeMap::new();
            }
            textures.waiting.clear();
            textures.generation += 1;
            std::mem::take(&mut textures.uploaded)
        })
    }
}

/// RGBA pixels without padding between the rows.
struct Image {
    width: i32,
    height: i32,
    pixels: glib::Bytes,
}

fn decode_texture(index: usize) -> Result<Image> {
    let data = glib::Bytes::from_static(load_model()?.image_bytes(index)?);
    let texture = gdk::Texture::from_bytes(&data)
        .context("Embedded material texture could not be decoded")?;
    let (width, height) = (texture.width(), texture.height());
    ensure!(
        width <= 2048 && height <= 2048,
        "Embedded material texture exceeds the product texture limit"
    );
    let mut downloader = gdk::TextureDownloader::new(&texture);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (pixels, stride) = downloader.download_bytes();
    ensure!(
        stride == width as usize * 4 && pixels.len() == stride * height as usize,
        "Embedded material texture has an unexpected layout"
    );
    Ok(Image {
        width,
        height,
        pixels,
    })
}

#[derive(Default)]
struct Uniforms {
    node: Option<glow::UniformLocation>,
    rotation: Option<glow::UniformLocation>,
    scale: Option<glow::UniformLocation>,
    base_factor: Option<glow::UniformLocation>,
    material_factors: Option<glow::UniformLocation>,
    emissive_factor: Option<glow::UniformLocation>,
    transparent: Option<glow::UniformLocation>,
    ellipse: Option<glow::UniformLocation>,
}

struct Multisample {
    framebuffer: Option<glow::Framebuffer>,
    color: Option<glow::Renderbuffer>,
    depth: Option<glow::Renderbuffer>,
    size: (i32, i32),
}

/// Everything that one renderer owns in its GL context.
///
/// All methods need that context to be current; that is the only safety
/// requirement of the GL calls, whose arguments come from the validated model.
struct Resources {
    gl: glow::Context,
    model: &'static ModelData<'static>,
    program: Option<glow::Program>,
    shadow_program: Option<glow::Program>,
    shadow_array: Option<glow::VertexArray>,
    buffer: Option<glow::Buffer>,
    vertex_arrays: Vec<(glow::VertexArray, &'static Primitive)>,
    uniforms: Uniforms,
    samples: i32,
    multisample: Option<Multisample>,
}

impl Resources {
    fn new() -> Result<Self> {
        let model = load_model()?;
        // SAFETY: The library is the one GTK is linked with, so it is initialized already and
        // the pointers stay valid. Each `epoxy_gl*` symbol is a variable holding a function
        // pointer, which resolves the real entry point on its first call.
        let gl = unsafe {
            let epoxy = libloading::Library::new("libepoxy.so.0")?;
            glow::Context::from_loader_function(|name| {
                epoxy
                    .get::<*const *const std::ffi::c_void>(format!("epoxy_{name}").as_bytes())
                    .map_or(std::ptr::null(), |symbol| **symbol)
            })
        };
        let mut resources = Self {
            gl,
            model,
            program: None,
            shadow_program: None,
            shadow_array: None,
            buffer: None,
            vertex_arrays: Vec::new(),
            uniforms: Uniforms::default(),
            samples: 0,
            multisample: None,
        };
        if let Err(error) = resources.load() {
            resources.delete();
            return Err(error);
        }
        Ok(resources)
    }

    fn load(&mut self) -> Result<()> {
        let (gl, model) = (&self.gl, self.model);
        // SAFETY: See `Resources`.
        unsafe {
            let program = link_program(gl, VERTEX_SHADER, FRAGMENT_SHADER)?;
            self.program = Some(program);
            let shadow = link_program(gl, SHADOW_VERTEX, SHADOW_FRAGMENT)?;
            self.shadow_program = Some(shadow);
            let location = |name| gl.get_uniform_location(program, name);
            self.uniforms = Uniforms {
                node: location("node"),
                rotation: location("rotation"),
                scale: location("scale"),
                base_factor: location("baseFactor"),
                material_factors: location("materialFactors"),
                emissive_factor: location("emissiveFactor"),
                transparent: location("transparent"),
                ellipse: gl.get_uniform_location(shadow, "ellipse"),
            };
            gl.use_program(self.program);
            for (unit, name) in ["baseMap", "normalMap", "ormMap", "emissiveMap"]
                .iter()
                .enumerate()
            {
                gl.uniform_1_i32(location(name).as_ref(), unit as i32);
            }
            let [x, y, z] = model.center.map(|v| v as f32);
            gl.uniform_3_f32(location("center").as_ref(), x, y, z);
            gl.use_program(None);

            self.shadow_array = Some(gl.create_vertex_array().map_err(anyhow::Error::msg)?);
            self.samples = gl.get_parameter_i32(glow::MAX_SAMPLES).min(4);
            self.buffer = Some(gl.create_buffer().map_err(anyhow::Error::msg)?);
            gl.bind_buffer(glow::ARRAY_BUFFER, self.buffer);
            let used = model
                .primitives
                .iter()
                .flat_map(|p| [&p.position, &p.normal, &p.tangent, &p.uv, &p.indices]);
            let geometry_end = used.map(|attribute| attribute.end()).max().unwrap_or(0);
            let geometry = &model.binary[..geometry_end];
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, geometry, glow::STATIC_DRAW);
            // Opaque surfaces establish depth before the two transparent button covers.
            let mut primitives: Vec<_> = model.primitives.iter().collect();
            primitives.sort_by_key(|p| model.materials[p.material].alpha_mode == AlphaMode::Blend);
            for primitive in primitives {
                let array = gl.create_vertex_array().map_err(anyhow::Error::msg)?;
                self.vertex_arrays.push((array, primitive));
                gl.bind_vertex_array(Some(array));
                gl.bind_buffer(glow::ARRAY_BUFFER, self.buffer);
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, self.buffer);
                let attributes = [
                    &primitive.position,
                    &primitive.normal,
                    &primitive.tangent,
                    &primitive.uv,
                ];
                for (location, attribute) in (0..).zip(attributes) {
                    gl.enable_vertex_attrib_array(location);
                    gl.vertex_attrib_pointer_f32(
                        location,
                        attribute.size as i32,
                        attribute.component,
                        attribute.normalized,
                        attribute.stride as i32,
                        attribute.offset as i32,
                    );
                }
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            let error = gl.get_error();
            ensure!(error == glow::NO_ERROR, "OpenGL setup error {error:#06x}");
        }
        Ok(())
    }

    fn upload_texture(&self, image: &Image) -> Result<glow::Texture> {
        let gl = &self.gl;
        // SAFETY: See `Resources`; the slice holds exactly width * height RGBA pixels.
        unsafe {
            let texture = gl.create_texture().map_err(anyhow::Error::msg)?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                image.width,
                image.height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&image.pixels)),
            );
            for (name, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::REPEAT),
                (glow::TEXTURE_WRAP_T, glow::REPEAT),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
            gl.generate_mipmap(glow::TEXTURE_2D);
            gl.bind_texture(glow::TEXTURE_2D, None);
            let error = gl.get_error();
            ensure!(error == glow::NO_ERROR, "OpenGL texture error {error:#06x}");
            Ok(texture)
        }
    }

    fn ensure_multisample(&mut self, size: (i32, i32)) -> Result<()> {
        if self.samples < 2 || self.multisample.as_ref().is_some_and(|m| m.size == size) {
            return Ok(());
        }
        self.delete_multisample();
        let gl = &self.gl;
        let target = self.multisample.insert(Multisample {
            framebuffer: None,
            color: None,
            depth: None,
            size,
        });
        // SAFETY: See `Resources`.
        unsafe {
            target.framebuffer = Some(gl.create_framebuffer().map_err(anyhow::Error::msg)?);
            gl.bind_framebuffer(glow::FRAMEBUFFER, target.framebuffer);
            for (buffer, format, attachment) in [
                (&mut target.color, glow::RGBA8, glow::COLOR_ATTACHMENT0),
                (
                    &mut target.depth,
                    glow::DEPTH_COMPONENT24,
                    glow::DEPTH_ATTACHMENT,
                ),
            ] {
                *buffer = Some(gl.create_renderbuffer().map_err(anyhow::Error::msg)?);
                gl.bind_renderbuffer(glow::RENDERBUFFER, *buffer);
                gl.renderbuffer_storage_multisample(
                    glow::RENDERBUFFER,
                    self.samples,
                    format,
                    size.0,
                    size.1,
                );
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    attachment,
                    glow::RENDERBUFFER,
                    *buffer,
                );
            }
            ensure!(
                gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE,
                "Multisample product framebuffer is incomplete"
            );
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        }
        Ok(())
    }

    fn delete_multisample(&mut self) {
        if let Some(target) = self.multisample.take() {
            // SAFETY: See `Resources`.
            unsafe {
                for buffer in [target.color, target.depth].into_iter().flatten() {
                    self.gl.delete_renderbuffer(buffer);
                }
                if let Some(framebuffer) = target.framebuffer {
                    self.gl.delete_framebuffer(framebuffer);
                }
            }
        }
    }

    /// Draws one frame into the bound framebuffer, or only clears it while textures load.
    fn draw(
        &mut self,
        (width, height): (i32, i32),
        aspect: f64,
        pose: Quaternion,
        zoom: f64,
        textures: &Textures,
    ) -> Result<()> {
        // SAFETY: See `Resources`.
        let target = unsafe {
            self.gl
                .get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING)
        };
        let result = self.ensure_multisample((width, height));
        let gl = &self.gl;
        let multisample = self.multisample.as_ref().and_then(|m| m.framebuffer);
        // SAFETY: See `Resources`; offsets and counts were validated against the uploaded buffer.
        unsafe {
            if result.is_err() {
                gl.bind_framebuffer(glow::FRAMEBUFFER, target);
                return result;
            }
            if multisample.is_some() {
                gl.bind_framebuffer(glow::FRAMEBUFFER, multisample);
                gl.enable(glow::MULTISAMPLE);
            }
            gl.viewport(0, 0, width, height);
            gl.disable(glow::SCISSOR_TEST);
            // The shader writes sRGB, matching GTK's GLArea texture.
            gl.disable(glow::FRAMEBUFFER_SRGB);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.depth_mask(true);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            if textures.missing == 0 {
                self.draw_product(aspect, pose, zoom, textures);
            }
            if multisample.is_some() {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, multisample);
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, target);
                gl.blit_framebuffer(
                    0,
                    0,
                    width,
                    height,
                    0,
                    0,
                    width,
                    height,
                    glow::COLOR_BUFFER_BIT,
                    glow::NEAREST,
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, target);
            }
            let error = gl.get_error();
            ensure!(error == glow::NO_ERROR, "OpenGL render error {error:#06x}");
        }
        Ok(())
    }

    fn draw_product(&self, aspect: f64, pose: Quaternion, zoom: f64, textures: &Textures) {
        let (gl, uniforms) = (&self.gl, &self.uniforms);
        // SAFETY: See `draw`.
        unsafe {
            gl.depth_func(glow::LEQUAL);
            gl.disable(glow::CULL_FACE);
            gl.enable(glow::BLEND);
            // Premultiplied alpha, including the GTK texture.
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            // The floor shadow is drawn first, beneath the product and its depth.
            gl.disable(glow::DEPTH_TEST);
            gl.use_program(self.shadow_program);
            let ellipse = contact_shadow(&self.model.samples, pose, zoom, aspect);
            gl.uniform_4_f32_slice(uniforms.ellipse.as_ref(), &ellipse.map(|v| v as f32));
            gl.bind_vertex_array(self.shadow_array);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.enable(glow::DEPTH_TEST);
            gl.use_program(self.program);
            let matrix = |location: &Option<glow::UniformLocation>, value: Matrix| {
                let value = value.map(|v| v as f32);
                gl.uniform_matrix_4_f32_slice(location.as_ref(), true, &value);
            };
            matrix(&uniforms.rotation, rotation(pose));
            let scale = clip_scale(zoom, aspect).map(|v| v as f32);
            gl.uniform_2_f32_slice(uniforms.scale.as_ref(), &scale);
            for (array, primitive) in &self.vertex_arrays {
                gl.bind_vertex_array(Some(*array));
                matrix(&uniforms.node, primitive.matrix);
                let material = &self.model.materials[primitive.material];
                let pbr = &material.pbr;
                let transparent = material.alpha_mode == AlphaMode::Blend;
                gl.uniform_1_i32(uniforms.transparent.as_ref(), transparent.into());
                gl.depth_mask(!transparent);
                gl.uniform_4_f32_slice(uniforms.base_factor.as_ref(), &pbr.base_color_factor);
                gl.uniform_2_f32(
                    uniforms.material_factors.as_ref(),
                    pbr.metallic_factor,
                    pbr.roughness_factor,
                );
                let emissive = match material.emissive_texture {
                    Some(_) => material.emissive_factor,
                    None => [0.0; 3],
                };
                gl.uniform_3_f32_slice(uniforms.emissive_factor.as_ref(), &emissive);
                let maps = [
                    pbr.base_color_texture,
                    material.normal_texture,
                    pbr.metallic_roughness_texture,
                    material.emissive_texture,
                ];
                for (unit, map) in (0..).zip(maps) {
                    let texture = map.and_then(|map| textures.uploaded.get(&map.index));
                    gl.active_texture(glow::TEXTURE0 + unit);
                    gl.bind_texture(glow::TEXTURE_2D, texture.copied());
                }
                gl.draw_elements(
                    glow::TRIANGLES,
                    primitive.indices.count as i32,
                    primitive.indices.component,
                    primitive.indices.offset as i32,
                );
            }
            gl.depth_mask(true);
            gl.bind_vertex_array(None);
            gl.use_program(None);
        }
    }

    fn delete(mut self) {
        self.delete_multisample();
        let gl = &self.gl;
        // SAFETY: See `Resources`; every object was created by this renderer.
        unsafe {
            for (array, _) in self.vertex_arrays {
                gl.delete_vertex_array(array);
            }
            if let Some(array) = self.shadow_array {
                gl.delete_vertex_array(array);
            }
            if let Some(buffer) = self.buffer {
                gl.delete_buffer(buffer);
            }
            for program in [self.program, self.shadow_program].into_iter().flatten() {
                gl.delete_program(program);
            }
        }
    }
}

/// # Safety
/// A GL context must be current.
unsafe fn link_program(gl: &glow::Context, vertex: &str, fragment: &str) -> Result<glow::Program> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let program = gl.create_program().map_err(anyhow::Error::msg)?;
        let link = || {
            for (kind, source) in [
                (glow::VERTEX_SHADER, vertex),
                (glow::FRAGMENT_SHADER, fragment),
            ] {
                let shader = gl.create_shader(kind).map_err(anyhow::Error::msg)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                let compiled = gl.get_shader_compile_status(shader);
                let log = gl.get_shader_info_log(shader);
                gl.attach_shader(program, shader);
                // The program keeps it until it is deleted itself.
                gl.delete_shader(shader);
                ensure!(compiled, "{log}");
            }
            gl.link_program(program);
            let linked = gl.get_program_link_status(program);
            ensure!(linked, "{}", gl.get_program_info_log(program));
            Ok(program)
        };
        let result = link();
        if result.is_err() {
            gl.delete_program(program);
        }
        result
    }
}

mod imp {
    use super::*;

    pub struct ModelRenderer {
        pub orientation: Cell<Quaternion>,
        pub zoom: Cell<f64>,
        pub ready: Cell<bool>,
        pub failure: RefCell<Option<String>>,
        pub disposed: Cell<bool>,
        pub on_ready: RefCell<Option<Rc<dyn Fn()>>>,
        pub on_failure: RefCell<Option<Rc<dyn Fn()>>>,
        pub(super) resources: RefCell<Option<Resources>>,
    }

    impl Default for ModelRenderer {
        fn default() -> Self {
            Self {
                orientation: Cell::new(View::Overview.orientation()),
                zoom: Cell::new(1.0),
                ready: Cell::default(),
                failure: RefCell::default(),
                disposed: Cell::default(),
                on_ready: RefCell::default(),
                on_failure: RefCell::default(),
                resources: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ModelRenderer {
        const NAME: &'static str = "Mx4ModelRenderer";
        type Type = super::ModelRenderer;
        type ParentType = gtk::GLArea;
    }

    impl ObjectImpl for ModelRenderer {
        fn constructed(&self) {
            self.parent_constructed();
            let area = self.obj();
            area.set_hexpand(true);
            area.set_vexpand(true);
            area.set_can_target(false);
            area.set_required_version(3, 3);
            area.set_allowed_apis(gdk::GLAPI::GL);
            area.set_has_depth_buffer(true);
            area.set_auto_render(false);
        }
    }

    impl WidgetImpl for ModelRenderer {
        fn realize(&self) {
            self.parent_realize();
            if self.disposed.get() {
                return;
            }
            let area = self.obj();
            area.make_current();
            if let Some(error) = area.error() {
                self.defer_failure(error.to_string());
                return;
            }
            match Resources::new() {
                Ok(resources) => {
                    let model = resources.model;
                    self.resources.replace(Some(resources));
                    self.failure.take();
                    Textures::acquire(&area, model);
                    area.queue_render();
                }
                Err(error) => self.defer_failure(format!("{error:#}")),
            }
        }

        fn unrealize(&self) {
            let area = self.obj();
            area.make_current();
            // A lost context owns no recoverable resources; do not issue GL calls.
            self.release(area.error().is_none());
            self.parent_unrealize();
        }
    }

    impl GLAreaImpl for ModelRenderer {
        fn render(&self, _context: &gdk::GLContext) -> glib::Propagation {
            if self.disposed.get() || self.failure.borrow().is_some() {
                return glib::Propagation::Proceed;
            }
            let area = self.obj();
            let (width, height) = (area.width().max(1), area.height().max(1));
            let factor = area.scale_factor();
            let Some(result) = self.resources.borrow_mut().as_mut().map(|resources| {
                TEXTURES.with_borrow(|textures| {
                    let aspect = f64::from(width) / f64::from(height);
                    let size = (width * factor, height * factor);
                    let (pose, zoom) = (self.orientation.get(), self.zoom.get());
                    resources.draw(size, aspect, pose, zoom, textures)?;
                    anyhow::Ok(textures.missing == 0)
                })
            }) else {
                return glib::Propagation::Proceed;
            };
            match result {
                Ok(complete) => {
                    if complete && !self.ready.replace(true) {
                        let callback = self.on_ready.borrow().clone();
                        callback.inspect(|callback| callback());
                    }
                    glib::Propagation::Stop
                }
                Err(error) => {
                    self.release(true);
                    self.defer_failure(format!("{error:#}"));
                    glib::Propagation::Proceed
                }
            }
        }

        fn resize(&self, width: i32, height: i32) {
            self.parent_resize(width, height);
            self.obj().queue_render();
        }
    }

    impl ModelRenderer {
        pub(super) fn upload_texture(&self, image: &Image) -> Result<glow::Texture> {
            let area = self.obj();
            area.make_current();
            if let Some(error) = area.error() {
                return Err(error.into());
            }
            let resources = self.resources.borrow();
            let resources = resources.as_ref().context("The OpenGL context is gone")?;
            resources.upload_texture(image)
        }

        /// Gives up all GL objects; `current` tells whether the context can delete them.
        pub(super) fn release(&self, current: bool) {
            let Some(resources) = self.resources.take() else {
                return;
            };
            self.ready.set(false);
            let textures = Textures::release(&self.obj());
            if current {
                for texture in textures.into_values() {
                    // SAFETY: See `Resources`.
                    unsafe { resources.gl.delete_texture(texture) };
                }
                resources.delete();
            }
        }

        pub(crate) fn fail(&self, error: String) {
            // This runs in a GLib callback, where the panic of eprintln! without a reader aborts.
            let _ = writeln!(
                std::io::stderr(),
                "Native mouse rendering unavailable: {error}"
            );
            self.failure.replace(Some(error));
            self.ready.set(false);
            let callback = self.on_failure.borrow().clone();
            callback.inspect(|callback| callback());
        }

        /// The host hides this widget, which GTK forbids while realizing or snapshotting it.
        pub(super) fn defer_failure(&self, error: String) {
            self.failure.replace(Some(error.clone()));
            let area = self.obj().downgrade();
            glib::idle_add_local_once(move || {
                if let Some(area) = area.upgrade() {
                    area.imp().fail(error);
                }
            });
        }
    }
}

glib::wrapper! {
    /// Transparent mouse viewport. The host owns all interaction and timing.
    pub struct ModelRenderer(ObjectSubclass<imp::ModelRenderer>)
        @extends gtk::GLArea, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ModelRenderer {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl ModelRenderer {
    /// Called once per context, during the frame that first shows the model.
    pub fn connect_ready(&self, callback: impl Fn() + 'static) {
        self.imp().on_ready.replace(Some(Rc::new(callback)));
    }

    /// Called when this display cannot show the model.
    pub fn connect_failure(&self, callback: impl Fn() + 'static) {
        self.imp().on_failure.replace(Some(Rc::new(callback)));
    }

    pub fn ready(&self) -> bool {
        self.imp().ready.get()
    }

    pub fn failure(&self) -> Option<String> {
        self.imp().failure.borrow().clone()
    }

    pub fn orientation(&self) -> Quaternion {
        self.imp().orientation.get()
    }

    /// `orientation` must be a unit quaternion.
    pub fn set_orientation(&self, orientation: Quaternion) {
        self.imp().orientation.set(orientation);
        self.queue_render();
    }

    pub fn set_zoom(&self, zoom: f64) {
        if zoom.is_finite() {
            self.imp().zoom.set(zoom.clamp(0.65, 1.8));
            self.queue_render();
        }
    }

    /// Position of a named control in this widget, from 0 to 1 in both axes.
    pub fn project_anchor(&self, name: &str) -> Option<[f64; 2]> {
        let aspect = f64::from(self.width().max(1)) / f64::from(self.height().max(1));
        let model = load_model().ok()?;
        model.project_anchor(name, self.orientation(), self.imp().zoom.get(), aspect)
    }

    /// Whether the surface that carries a control faces the viewer.
    pub fn anchor_visible(&self, name: &str) -> bool {
        let normal = match name {
            "easy_switch" | "power" => [0.0, -1.0, 0.0],
            _ if name.starts_with("channel_") => [0.0, -1.0, 0.0],
            "haptic_panel" | "forward_button" | "back_button" | "extra_thumb_button"
            | "thumb_wheel" => [-0.9, 0.45, 0.0],
            _ => [0.0, 1.0, 0.0],
        };
        let rotation = rotation(self.orientation());
        (0..3).map(|k| rotation[8 + k] * normal[k]).sum::<f64>() > 0.10
    }

    /// Releases the GL objects and callbacks now instead of with the widget.
    pub fn dispose_art(&self) {
        let imp = self.imp();
        imp.disposed.set(true);
        imp.on_ready.take();
        imp.on_failure.take();
        if self.is_realized() {
            self.make_current();
            imp.release(self.error().is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mouse_view::tests::{assert_no_opengl, gui, pump};

    /// `None` on a display without OpenGL.
    #[track_caller]
    fn shown(width: i32, height: i32) -> Option<(ModelRenderer, gtk::Window)> {
        let renderer = ModelRenderer::default();
        let window = gtk::Window::builder()
            .default_width(width)
            .default_height(height)
            .child(&renderer)
            .build();
        window.present();
        pump(|| renderer.ready() || renderer.failure().is_some());
        if let Some(failure) = renderer.failure() {
            assert_no_opengl(&failure);
            window.destroy();
            return None;
        }
        Some((renderer, window))
    }

    fn render(renderer: &ModelRenderer) -> glib::Propagation {
        renderer.make_current();
        renderer.attach_buffers();
        GLAreaImpl::render(renderer.imp(), &renderer.context().unwrap())
    }

    /// Draws a frame and reads it back as RGBA rows, bottom up.
    fn frame(renderer: &ModelRenderer) -> Vec<u8> {
        assert_eq!(render(renderer), glib::Propagation::Stop);
        let factor = renderer.scale_factor();
        let (width, height) = (renderer.width() * factor, renderer.height() * factor);
        let mut pixels = vec![0; (width * height * 4) as usize];
        let resources = renderer.imp().resources.borrow();
        let gl = &resources.as_ref().unwrap().gl;
        // SAFETY: The context is current and the buffer holds the requested area.
        unsafe {
            let target = glow::PixelPackData::Slice(Some(&mut pixels));
            gl.read_pixels(0, 0, width, height, glow::RGBA, glow::UNSIGNED_BYTE, target);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
        pixels
    }

    #[test]
    fn every_material_texture_is_decoded_without_a_display() {
        for index in 0..25 {
            let image = decode_texture(index).unwrap();
            assert_eq!(image.pixels.len() as i32, image.width * image.height * 4);
        }
    }

    fn texture_count() -> usize {
        TEXTURES.with_borrow(|textures| textures.uploaded.len())
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_textured_frame_changes_with_rotation() {
        gui(|| {
            let Some((renderer, window)) = shown(500, 420) else {
                return;
            };
            let first = frame(&renderer);
            let alpha = || first.iter().skip(3).step_by(4);
            assert!(first[3] < 8 && alpha().any(|&a| a == 255));
            if renderer.imp().resources.borrow().as_ref().unwrap().samples >= 2 {
                assert!(alpha().any(|&a| 0 < a && a < 255));
            }
            renderer.set_orientation(View::Haptic.orientation());
            assert_ne!(frame(&renderer), first);
            assert!(!renderer.is_auto_render());
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn projection_follows_pose_and_zoom_without_a_display() {
        gui(|| {
            let renderer = ModelRenderer::default();
            let visible = |name| renderer.anchor_visible(name);
            assert!(!visible("easy_switch") && visible("main_wheel") && visible("back_button"));
            renderer.set_orientation(View::Underside.orientation());
            assert!(visible("easy_switch") && visible("channel_2_indicator"));
            assert!(!visible("main_wheel"));
            let [x, y] = renderer.project_anchor("easy_switch").unwrap();
            renderer.set_zoom(1.2);
            renderer.set_zoom(f64::NAN);
            let [zoomed_x, zoomed_y] = renderer.project_anchor("easy_switch").unwrap();
            assert!((zoomed_x - (0.5 + (x - 0.5) * 1.2)).abs() < 1e-12);
            assert!((zoomed_y - (0.5 + (y - 0.5) * 1.2)).abs() < 1e-12);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_new_context_reloads_the_resources() {
        gui(|| {
            let Some((renderer, window)) = shown(300, 300) else {
                return;
            };
            window.set_child(gtk::Widget::NONE);
            assert!(!renderer.ready() && renderer.imp().resources.borrow().is_none());
            assert_eq!(texture_count(), 0);
            window.set_child(Some(&renderer));
            // Leaving while the textures are decoded must not mix two sets.
            window.set_child(gtk::Widget::NONE);
            window.set_child(Some(&renderer));
            pump(|| renderer.ready() || renderer.failure().is_some());
            assert_eq!(renderer.failure(), None);
            assert_eq!(texture_count(), 25);
            window.destroy();
            assert_eq!(texture_count(), 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn renderers_share_textures_until_the_last_one_releases() {
        gui(|| {
            let Some((first, window)) = shown(500, 420) else {
                return;
            };
            let before = frame(&first);
            let generation = || TEXTURES.with_borrow(|textures| textures.generation);
            let (count, loaded) = (texture_count(), generation());
            let (second, other) = shown(300, 300).unwrap();
            assert_eq!((texture_count(), generation()), (count, loaded));
            second.dispose_art();
            other.destroy();
            assert!(count > 0 && texture_count() == count);
            assert!(frame(&first) == before);
            first.dispose_art();
            assert!(!first.ready() && texture_count() == 0);
            assert_eq!(render(&first), glib::Propagation::Proceed);
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_deferred_failure_reaches_the_host() {
        gui(|| {
            let renderer = ModelRenderer::default();
            let failures = Rc::new(Cell::new(0));
            let counter = failures.clone();
            renderer.connect_failure(move || counter.set(counter.get() + 1));
            renderer.imp().defer_failure("Simulated".to_owned());
            assert_eq!(failures.get(), 0);
            pump(|| failures.get() > 0);
            assert_eq!(renderer.failure().unwrap(), "Simulated");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failure_without_a_reader_of_stderr_does_not_abort() {
        let (reader, stderr) = std::io::pipe().unwrap();
        drop(reader);
        // The test harness captures stderr, so the test above runs in a process of its own.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--ignored", "--nocapture"])
            .arg("model_renderer::tests::a_deferred_failure_reaches_the_host")
            .stderr(stderr)
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{}: {report}", output.status);
        assert!(report.contains("1 passed"), "{report}");
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failure_reaches_the_host_after_the_frame() {
        gui(|| {
            let Some((renderer, window)) = shown(300, 300) else {
                return;
            };
            let failures = Rc::new(Cell::new(0));
            let counter = failures.clone();
            renderer.connect_failure(move || counter.set(counter.get() + 1));
            renderer.make_current();
            if let Some(resources) = &*renderer.imp().resources.borrow() {
                // SAFETY: The context is current; an invalid name only raises a GL error.
                unsafe { resources.gl.enable(0xFFFF) };
            }
            assert_eq!(render(&renderer), glib::Propagation::Proceed);
            // Hiding a widget inside its own snapshot is invalid.
            assert!(renderer.failure().is_some() && failures.get() == 0);
            pump(|| failures.get() > 0);
            assert!(!renderer.ready() && texture_count() == 0);
            window.destroy();
        });
    }
}
