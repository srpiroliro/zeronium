use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use wgpu::util::DeviceExt;
use zeronium_visual::{Camera, CameraFrame, Color, Scene, Token, V3};

use crate::textures::{Loaded, Space};
use crate::{EDGE_FADE, FORMAT, Frame, PixelFormat, gpu};

const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SAMPLES: u32 = 4;
const SHADOW_SIZE: u32 = 2048;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
    face: [f32; 3],
    color: [f32; 4],
    mat: [f32; 4],
    opt: [f32; 4],
    uv: [f32; 2],
}

impl Vertex {
    const ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
        0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x4,
        4 => Float32x4, 5 => Float32x4, 6 => Float32x2
    ];

    fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    light_view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    light: [f32; 4],
    sky: [f32; 4],
    ground: [f32; 4],
    viewport: [f32; 4],
    depth: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    forward: [f32; 4],
    env: [f32; 4],
    lens: [f32; 4],
}

fn bytes<T>(value: &T) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts((value as *const T).cast::<u8>(), std::mem::size_of::<T>())
    }
}

fn slice_bytes<T>(values: &[T]) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), std::mem::size_of_val(values))
    }
}

pub(crate) struct Pipelines {
    globals_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    glass_layout: wgpu::BindGroupLayout,
    post_layout: wgpu::BindGroupLayout,
    shadow: wgpu::RenderPipeline,
    opaque: wgpu::RenderPipeline,
    overlay: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    translucent: wgpu::RenderPipeline,
    background: wgpu::RenderPipeline,
    sprite: wgpu::RenderPipeline,
    bright: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    linear: wgpu::Sampler,
    shadow_sampler: wgpu::Sampler,
    material_sampler: wgpu::Sampler,
    env_sampler: wgpu::Sampler,
    white: wgpu::TextureView,
}

const SURFACE: &str = r#"
struct Globals {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    light: vec4<f32>,
    sky: vec4<f32>,
    ground: vec4<f32>,
    viewport: vec4<f32>,
    depth: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    forward: vec4<f32>,
    env: vec4<f32>,
    lens: vec4<f32>,
};
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(0) @binding(3) var env_map: texture_2d<f32>;
@group(0) @binding(4) var env_sampler: sampler;
@group(1) @binding(0) var material_map: texture_2d<f32>;
@group(1) @binding(1) var material_sampler: sampler;

struct In {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) face: vec3<f32>,
    @location(3) color: vec4<f32>,
    @location(4) mat: vec4<f32>,
    @location(5) opt: vec4<f32>,
    @location(6) uv: vec2<f32>,
};
struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) face: vec3<f32>,
    @location(3) color: vec4<f32>,
    @location(4) mat: vec4<f32>,
    @location(5) opt: vec4<f32>,
    @location(6) uv: vec2<f32>,
};

@vertex fn vs(v: In) -> Out {
    var o: Out;
    o.clip = g.view_proj * vec4<f32>(v.pos, 1.0);
    o.pos = v.pos;
    o.normal = v.normal;
    o.face = v.face;
    o.color = v.color;
    o.mat = v.mat;
    o.opt = v.opt;
    o.uv = v.uv;
    return o;
}

@vertex fn vs_shadow(v: In) -> @builtin(position) vec4<f32> {
    return g.light_view_proj * vec4<f32>(v.pos, 1.0);
}

const PI: f32 = 3.14159265;

fn shadow(pos: vec3<f32>, n: vec3<f32>) -> f32 {
    let clip = g.light_view_proj * vec4<f32>(pos + n * 0.004 * g.depth.z, 1.0);
    let uv = vec2<f32>(clip.x * 0.5 + 0.5, 0.5 - clip.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) { return 1.0; }
    let texel = 1.0 / f32(textureDimensions(shadow_map).x);
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            lit += textureSampleCompareLevel(shadow_map, shadow_sampler,
                uv + vec2<f32>(f32(x), f32(y)) * texel * 1.5, clip.z - 0.0015);
        }
    }
    return lit / 9.0;
}

fn ggx(n_h: f32, rough: f32) -> f32 {
    let a = rough * rough;
    let a2 = a * a;
    let d = n_h * n_h * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

fn smith(n_v: f32, n_l: f32, rough: f32) -> f32 {
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    return (n_v / (n_v * (1.0 - k) + k)) * (n_l / (n_l * (1.0 - k) + k));
}

fn fresnel(cos_t: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (1.0 - f0) * pow(1.0 - cos_t, 5.0);
}

fn env_uv(dir: vec3<f32>) -> vec2<f32> {
    let d = normalize(dir);
    return vec2<f32>(atan2(d.x, -d.z) / (2.0 * PI) + 0.5, acos(clamp(d.y, -1.0, 1.0)) / PI);
}

// The light arriving from `dir`, as blurred as a surface of roughness
// `rough` sees it: the environment map when there is one, else a sky over
// a ground.
fn environment_at(dir: vec3<f32>, rough: f32) -> vec3<f32> {
    if (g.env.y > 0.5) {
        let level = clamp(rough, 0.0, 1.0) * max(g.env.w - 3.0, 0.0);
        return textureSampleLevel(env_map, env_sampler, env_uv(dir), level).rgb * g.env.x;
    }
    return mix(g.ground.rgb, g.sky.rgb, smoothstep(-0.3, 0.6, dir.y));
}

fn environment(dir: vec3<f32>) -> vec3<f32> {
    return environment_at(dir, 0.0);
}

// Diffuse light from around `n`: the map's coarsest useful mip.
fn irradiance(n: vec3<f32>) -> vec3<f32> {
    if (g.env.y > 0.5) {
        let level = max(g.env.w - 3.0, 0.0);
        return textureSampleLevel(env_map, env_sampler, env_uv(n), level).rgb * g.env.x;
    }
    return environment(n);
}

// The shading normal turned toward the camera; w is 0 on the far side of a
// closed solid, which is not drawn.
fn facing(i: Out, v: vec3<f32>) -> vec4<f32> {
    var n = normalize(i.normal);
    if (i.opt.z < 0.5 && dot(i.face, v) < 0.0) { return vec4<f32>(0.0); }
    if (dot(n, v) < 0.0) { n = -n; }
    return vec4<f32>(n, 1.0);
}

fn shade(i: Out, albedo: vec3<f32>, n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let rough = clamp(i.mat.x, 0.04, 1.0);
    let metal = i.mat.y;
    let l = normalize(g.light.xyz);
    let h = normalize(l + v);
    let n_l = max(dot(n, l), 0.0);
    let n_v = max(dot(n, v), 0.001);
    let n_h = max(dot(n, h), 0.0);
    let f0 = mix(vec3<f32>(0.04), albedo, metal);
    let f = fresnel(max(dot(h, v), 0.0), f0);
    let spec = ggx(n_h, rough) * smith(n_v, n_l, rough) * f / max(4.0 * n_v * n_l, 0.001);
    let kd = (vec3<f32>(1.0) - f) * (1.0 - metal);
    let key = (kd * albedo / PI + spec) * n_l * 3.2 * shadow(i.pos, n);
    let fill_dir = normalize(vec3<f32>(-l.x, 0.35, -l.z));
    let fill = kd * albedo / PI * max(dot(n, fill_dir), 0.0) * 0.9;
    let r = reflect(-v, n);
    let env_f = fresnel(n_v, f0);
    var ambient = kd * albedo * environment(n) * 0.85
        + env_f * environment(r) * (1.0 - rough * 0.85) * 0.8;
    if (g.env.y > 0.5) {
        ambient = kd * albedo * irradiance(n) + env_f * environment_at(r, rough);
    }
    return key + fill + ambient + albedo * i.mat.z;
}

@fragment fn fs_opaque(i: Out) -> @location(0) vec4<f32> {
    // Sampled first, while every fragment is still running (derivatives).
    let tex = textureSample(material_map, material_sampler, i.uv);
    let v = normalize(g.eye.xyz - i.pos);
    let f = facing(i, v);
    // A texture's clear parts are cut out.
    if (f.w == 0.0 || tex.a < 0.5) { discard; }
    return vec4<f32>(shade(i, i.color.rgb * tex.rgb, f.xyz, v), 1.0);
}

// A see-through surface that isn't glass: lit like a solid one and laid over
// what's behind it, unbent (premultiplied).
@fragment fn fs_translucent(i: Out) -> @location(0) vec4<f32> {
    let tex = textureSample(material_map, material_sampler, i.uv);
    let v = normalize(g.eye.xyz - i.pos);
    let f = facing(i, v);
    let a = clamp(i.color.a * tex.a, 0.0, 1.0);
    if (f.w == 0.0 || a <= 0.0) { discard; }
    return vec4<f32>(shade(i, i.color.rgb * tex.rgb, f.xyz, v) * a, a);
}

struct Screen { @builtin(position) clip: vec4<f32>, @location(0) ndc: vec2<f32> };

@vertex fn vs_background(@builtin(vertex_index) k: u32) -> Screen {
    let p = vec2<f32>(f32((k << 1u) & 2u), f32(k & 2u)) * 2.0 - 1.0;
    var o: Screen;
    o.clip = vec4<f32>(p, 0.5, 1.0);
    o.ndc = p;
    return o;
}

// The environment map seen straight on, behind the scene.
@fragment fn fs_background(i: Screen) -> @location(0) vec4<f32> {
    let dir = g.forward.xyz + g.right.xyz * (i.ndc.x / g.lens.x) + g.up.xyz * (i.ndc.y / g.lens.y);
    return vec4<f32>(environment(dir), 1.0);
}

// A sprite's light: its image, or a soft round glow (mat.x 0).
@fragment fn fs_sprite(i: Out) -> @location(0) vec4<f32> {
    let tex = textureSample(material_map, material_sampler, vec2<f32>(i.uv.x * 0.5 + 0.5, 0.5 - i.uv.y * 0.5));
    let d2 = dot(i.uv, i.uv);
    var shape = tex.rgb * tex.a;
    if (i.mat.x < 0.5) {
        let soft = exp(-d2 * 5.0) * 0.7 + exp(-d2 * 48.0) * 0.8;
        shape = vec3<f32>(soft * (1.0 - smoothstep(0.7, 1.0, d2)));
    }
    let c = shape * i.color.rgb * i.color.a * i.mat.z;
    return vec4<f32>(c, clamp(max(c.r, max(c.g, c.b)), 0.0, 1.0));
}

@fragment fn fs_overlay(i: Out) -> @location(0) vec4<f32> {
    if (i.opt.w > 1.5 && dot(i.uv, i.uv) > 1.0) { discard; }
    let c = i.color.rgb * (1.0 + i.mat.z);
    return vec4<f32>(c * i.color.a, i.color.a);
}
"#;

const GLASS: &str = r#"
@group(2) @binding(0) var behind: texture_2d<f32>;
@group(2) @binding(1) var behind_sampler: sampler;

@fragment fn fs_glass(i: Out) -> @location(0) vec4<f32> {
    let tex = textureSample(material_map, material_sampler, i.uv);
    let v = normalize(g.eye.xyz - i.pos);
    let f = facing(i, v);
    if (f.w == 0.0) { discard; }
    let n = f.xyz;
    let ior = max(i.opt.x, 1.0);
    let spread = i.opt.y * 0.09;
    let screen = i.clip.xy * g.viewport.zw;
    let glass = clamp(i.mat.w, 0.0, 1.0);
    // Bend what's behind by the surface's tilt across the view, a little
    // more for each shorter wavelength; partial glass bends less.
    let view_n = vec2<f32>(dot(n, g.right.xyz), -dot(n, g.up.xyz));
    var seen = vec3<f32>(0.0);
    var cover = 0.0;
    let iors = vec3<f32>(ior - spread, ior, ior + spread);
    for (var c = 0; c < 3; c++) {
        let bend = (1.0 - 1.0 / iors[c]) * 0.34 * glass;
        let s = textureSampleLevel(behind, behind_sampler, screen - view_n * bend, 0.0);
        seen[c] = s[c];
        cover = max(cover, s.a);
    }
    let albedo = i.color.rgb * tex.rgb;
    // With an environment, what isn't covered behind shows the map, bent
    // through the glass per channel.
    if (g.env.y > 0.5) {
        var bent = vec3<f32>(0.0);
        for (var c = 0; c < 3; c++) {
            var t = refract(-v, n, 1.0 / iors[c]);
            if (dot(t, t) < 1e-4) { t = reflect(-v, n); }
            bent[c] = environment(t)[c];
        }
        seen = seen + bent * (1.0 - cover);
        cover = 1.0;
    }
    let tint = mix(vec3<f32>(1.0), albedo, 0.35);
    let f0 = pow((ior - 1.0) / (ior + 1.0), 2.0);
    let n_v = max(dot(n, v), 0.0);
    let fr = f0 + (1.0 - f0) * pow(1.0 - n_v, 5.0);
    let r = reflect(-v, n);
    let l = normalize(g.light.xyz);
    let glint = pow(max(dot(r, l), 0.0), 220.0) * 6.0;
    let reflection = environment(r) * 1.2 + vec3<f32>(glint);
    let through = seen * tint;
    // Where nothing stands behind the glass, it shows its reflection and a
    // faint body tint over the chat.
    let body = 0.12 + 0.25 * (1.0 - glass);
    let alpha = clamp(max(cover, fr + body + glint), 0.0, 1.0);
    let color = through + (reflection - through) * fr + albedo * body * (1.0 - cover)
        + albedo * i.mat.z;
    return vec4<f32>(color, alpha);
}
"#;

const POST: &str = r#"
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> post: vec4<f32>;
@group(0) @binding(3) var bloom: texture_2d<f32>;
@group(0) @binding(4) var depth: texture_depth_multisampled_2d;

struct Out { @builtin(position) clip: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex fn vs(@builtin(vertex_index) i: u32) -> Out {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: Out;
    o.clip = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

fn luma(c: vec3<f32>) -> f32 { return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)); }

@fragment fn fs_bright(i: Out) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(source, source_sampler, i.uv, 0.0);
    let over = max(luma(c.rgb) - 1.0, 0.0);
    return vec4<f32>(c.rgb * (over / max(luma(c.rgb), 0.0001)), 1.0);
}

// post.xy: one texel step along the blur direction.
@fragment fn fs_blur(i: Out) -> @location(0) vec4<f32> {
    let w = array<f32, 5>(0.227, 0.194, 0.121, 0.054, 0.016);
    var sum = textureSampleLevel(source, source_sampler, i.uv, 0.0).rgb * w[0];
    for (var k = 1; k < 5; k++) {
        let o = post.xy * f32(k) * 1.5;
        sum += textureSampleLevel(source, source_sampler, i.uv + o, 0.0).rgb * w[k];
        sum += textureSampleLevel(source, source_sampler, i.uv - o, 0.0).rgb * w[k];
    }
    return vec4<f32>(sum, 1.0);
}

fn aces(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51; let b = 0.03; let c = 2.43; let d = 0.59; let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

const NEIGHBOURS = array<vec2<i32>, 4>(vec2<i32>(1, 0), vec2<i32>(-1, 0), vec2<i32>(0, 1), vec2<i32>(0, -1));

// post.x: bloom strength, post.z: output format (0 rgba, 1 bgra, 2 premultiplied bgra).
@fragment fn fs_composite(i: Out) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(source, source_sampler, i.uv, 0.0);
    let glow = textureSampleLevel(bloom, source_sampler, i.uv, 0.0).rgb * post.x;
    // A fine outline where depth jumps: silhouettes and folds.
    let size = vec2<i32>(textureDimensions(depth));
    let at = clamp(vec2<i32>(i.clip.xy), vec2<i32>(0), size - 1);
    let z = textureLoad(depth, at, 0);
    var edge = 0.0;
    if (z < 1.0) {
        for (var k = 0; k < 4; k++) {
            let zn = textureLoad(depth, clamp(at + NEIGHBOURS[k], vec2<i32>(0), size - 1), 0);
            if (zn >= 1.0 || abs(zn - z) > 0.004 * (1.0 - z) + 0.0004) { edge = 1.0; }
        }
    }
    let alpha = clamp(c.a + luma(glow), 0.0, 1.0);
    if (alpha <= 0.0001) { return vec4<f32>(0.0); }
    var straight = (c.rgb + glow) / alpha;
    straight = straight * (1.0 - 0.18 * edge);
    let fade = edge_fade(i.clip.xy, vec2<f32>(size));
    return encode_output(vec4<f32>(to_srgb(aces(straight)), alpha * fade), post.z);
}
"#;

impl Pipelines {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture = |binding, sample_type, multisampled| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled,
            },
            count: None,
        };
        let sampler = |binding, kind| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(kind),
            count: None,
        };
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene globals"),
            entries: &[
                uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                texture(1, wgpu::TextureSampleType::Depth, false),
                sampler(2, wgpu::SamplerBindingType::Comparison),
                texture(3, float, false),
                sampler(4, wgpu::SamplerBindingType::Filtering),
            ],
        });
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene material"),
            entries: &[
                texture(0, float, false),
                sampler(1, wgpu::SamplerBindingType::Filtering),
            ],
        });
        let glass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene behind glass"),
            entries: &[
                texture(0, float, false),
                sampler(1, wgpu::SamplerBindingType::Filtering),
            ],
        });
        let post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene post"),
            entries: &[
                texture(0, float, false),
                sampler(1, wgpu::SamplerBindingType::Filtering),
                uniform(2, wgpu::ShaderStages::FRAGMENT),
                texture(3, float, false),
                texture(4, wgpu::TextureSampleType::Depth, true),
            ],
        });
        let surface = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene surfaces"),
            source: wgpu::ShaderSource::Wgsl(SURFACE.into()),
        });
        let glass_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene glass"),
            source: wgpu::ShaderSource::Wgsl(format!("{SURFACE}{GLASS}").into()),
        });
        let post = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene post"),
            source: wgpu::ShaderSource::Wgsl(format!("{EDGE_FADE}{POST}").into()),
        });
        let layout = |layouts: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: layouts,
                immediate_size: 0,
            })
        };
        let shadow_layout = layout(&[Some(&globals_layout)]);
        let surface_layout = layout(&[Some(&globals_layout), Some(&material_layout)]);
        let glass_pipeline_layout = layout(&[
            Some(&globals_layout),
            Some(&material_layout),
            Some(&glass_layout),
        ]);
        let post_pipeline_layout = layout(&[Some(&post_layout)]);
        let msaa = wgpu::MultisampleState {
            count: SAMPLES,
            ..Default::default()
        };
        let depth = |write: bool, bias: wgpu::DepthBiasState| {
            Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(write),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias,
            })
        };
        let surface_pipeline =
            |label: &str,
             module: &wgpu::ShaderModule,
             layout: &wgpu::PipelineLayout,
             fragment: &str,
             blend: Option<wgpu::BlendState>,
             depth_stencil: Option<wgpu::DepthStencilState>| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some("vs"),
                        compilation_options: Default::default(),
                        buffers: &[Vertex::layout()],
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil,
                    multisample: msaa,
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some(fragment),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: HDR,
                            blend,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let opaque = surface_pipeline(
            "scene opaque",
            &surface,
            &surface_layout,
            "fs_opaque",
            None,
            depth(true, Default::default()),
        );
        let overlay = surface_pipeline(
            "scene lines and points",
            &surface,
            &surface_layout,
            "fs_overlay",
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            depth(
                false,
                wgpu::DepthBiasState {
                    constant: -4,
                    slope_scale: -1.0,
                    clamp: 0.0,
                },
            ),
        );
        let glass = surface_pipeline(
            "scene glass",
            &glass_module,
            &glass_pipeline_layout,
            "fs_glass",
            None,
            depth(true, Default::default()),
        );
        let translucent = surface_pipeline(
            "scene translucent",
            &surface,
            &surface_layout,
            "fs_translucent",
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            depth(false, Default::default()),
        );
        let sprite = surface_pipeline(
            "scene sprites",
            &surface,
            &surface_layout,
            "fs_sprite",
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            depth(false, Default::default()),
        );
        let background = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene environment"),
            layout: Some(&surface_layout),
            vertex: wgpu::VertexState {
                module: &surface,
                entry_point: Some("vs_background"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: msaa,
            fragment: Some(wgpu::FragmentState {
                module: &surface,
                entry_point: Some("fs_background"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene shadow"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &surface,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[Vertex::layout()],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let post_pipeline = |label: &str, entry: &str, format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&post_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &post,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &post,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            bright: post_pipeline("scene bloom bright", "fs_bright", HDR),
            blur: post_pipeline("scene bloom blur", "fs_blur", HDR),
            composite: post_pipeline("scene composite", "fs_composite", FORMAT),
            globals_layout,
            material_layout,
            glass_layout,
            post_layout,
            shadow,
            opaque,
            overlay,
            glass,
            translucent,
            background,
            sprite,
            material_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("scene material"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp: 8,
                ..Default::default()
            }),
            env_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("scene environment"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
            white: crate::textures::solid(device, queue, [255; 4]),
            linear: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("scene linear"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                ..Default::default()
            }),
            shadow_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("scene shadow"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                compare: Some(wgpu::CompareFunction::LessEqual),
                ..Default::default()
            }),
        }
    }
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normalize(a: V3) -> V3 {
    let len = dot(a, a).sqrt();
    if len < 1e-9 {
        [0.0, 1.0, 0.0]
    } else {
        scale(a, 1.0 / len)
    }
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear(rgba: [f32; 4]) -> [f32; 4] {
    [
        to_linear(rgba[0]),
        to_linear(rgba[1]),
        to_linear(rgba[2]),
        rgba[3],
    ]
}

fn columns(rows: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut cols = [[0.0; 4]; 4];
    for (i, row) in rows.iter().enumerate() {
        for (j, value) in row.iter().enumerate() {
            cols[j][i] = *value;
        }
    }
    cols
}

const KEY_LIGHT: V3 = [-0.45, 0.85, 0.35];

#[derive(Debug, Clone, PartialEq)]
struct Batch {
    texture: Option<u32>,
    range: std::ops::Range<u32>,
}

fn push_batch(
    out: &mut Vec<Vertex>,
    batches: &mut Vec<Batch>,
    texture: Option<u32>,
    vertices: &[Vertex],
) {
    let start = out.len() as u32;
    out.extend_from_slice(vertices);
    let end = out.len() as u32;
    match batches.last_mut() {
        Some(last) if last.texture == texture && last.range.end == start => last.range.end = end,
        _ => batches.push(Batch {
            texture,
            range: start..end,
        }),
    }
}

type PaletteSignature = [[u32; 4]; 16];

fn palette_signature(rgba: &dyn Fn(Color) -> [f32; 4]) -> PaletteSignature {
    const TOKENS: [Token; 16] = [
        Token::Text,
        Token::Muted,
        Token::Faint,
        Token::Accent,
        Token::OnAccent,
        Token::Success,
        Token::Warning,
        Token::Danger,
        Token::Border,
        Token::Chart(0),
        Token::Chart(1),
        Token::Chart(2),
        Token::Chart(3),
        Token::Chart(4),
        Token::Chart(5),
        Token::Rgb(0x123456),
    ];
    std::array::from_fn(|i| rgba(Color::token(TOKENS[i])).map(f32::to_bits))
}

struct DynamicFace {
    centroid: V3,
    texture: Option<u32>,
    range: std::ops::Range<usize>,
}

struct CachedLine {
    a: V3,
    b: V3,
    color: [f32; 4],
    width: f32,
}

struct CachedPoint {
    at: V3,
    radius: f32,
    color: [f32; 4],
}

struct CachedSprite {
    at: V3,
    size: f32,
    texture: Option<u32>,
    color: [f32; 4],
    glow: f32,
}

struct CachedScene {
    scene: Weak<Scene>,
    palette: PaletteSignature,
    opaque_buffer: Option<wgpu::Buffer>,
    opaque_batches: Vec<Batch>,
    shadowed: usize,
    glass_verts: Vec<Vertex>,
    glass_faces: Vec<DynamicFace>,
    translucent_verts: Vec<Vertex>,
    translucent_faces: Vec<DynamicFace>,
    lines: Vec<CachedLine>,
    points: Vec<CachedPoint>,
    sprites: Vec<CachedSprite>,
    material_binds: Vec<wgpu::BindGroup>,
    environment: Option<(zeronium_visual::Environment, Loaded)>,
    globals_bind: wgpu::BindGroup,
    shadow_globals: wgpu::BindGroup,
    shadow_rendered: bool,
    shadow_light_view_proj: [[f32; 4]; 4],
}

impl CachedScene {
    fn matches(&self, scene: &Arc<Scene>, palette: &PaletteSignature) -> bool {
        self.palette == *palette
            && self.scene.strong_count() > 0
            && std::ptr::eq(self.scene.as_ptr(), Arc::as_ptr(scene))
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        gpu: &crate::Gpu,
        pipelines: &Pipelines,
        globals_buffer: &wgpu::Buffer,
        shadow_map_view: &wgpu::TextureView,
        dummy_depth_view: &wgpu::TextureView,
        scene: &Arc<Scene>,
        palette: PaletteSignature,
        rgba: &dyn Fn(Color) -> [f32; 4],
    ) -> Self {
        let device = &gpu.device;
        let mut lit: BTreeMap<Option<u32>, Vec<Vertex>> = BTreeMap::new();
        let mut glowing: BTreeMap<Option<u32>, Vec<Vertex>> = BTreeMap::new();
        let mut glass_verts: Vec<Vertex> = Vec::new();
        let mut glass_faces: Vec<DynamicFace> = Vec::new();
        let mut translucent_verts: Vec<Vertex> = Vec::new();
        let mut translucent_faces: Vec<DynamicFace> = Vec::new();

        for face in scene.face_views() {
            let m = face.material;
            let color = linear(rgba(face.color));
            let texture = face.texture.filter(|_| face.uvs.is_some());
            let vertex = |i: usize| Vertex {
                pos: face.corners[i],
                normal: face.normals.map_or(face.normal, |n| n[i]),
                face: face.normal,
                color,
                mat: [m.roughness, m.metalness, m.glow, m.glass],
                opt: [
                    m.ior,
                    m.dispersion,
                    if face.two_sided { 1.0 } else { 0.0 },
                    0.0,
                ],
                uv: face.uvs.map_or([0.0; 2], |uv| uv[i]),
            };
            let v0 = vertex(0);
            if m.glass > 0.0 || color[3] < 0.999 {
                let centroid = face.corners.iter().fold([0.0; 3], |acc, c| add(acc, *c));
                let centroid = scale(centroid, 1.0 / face.corners.len() as f32);
                let (verts, faces) = if m.glass > 0.0 {
                    (&mut glass_verts, &mut glass_faces)
                } else {
                    (&mut translucent_verts, &mut translucent_faces)
                };
                let start = verts.len();
                for i in 1..face.corners.len() - 1 {
                    verts.extend_from_slice(&[v0, vertex(i), vertex(i + 1)]);
                }
                let end = verts.len();
                faces.push(DynamicFace {
                    centroid,
                    texture,
                    range: start..end,
                });
            } else {
                let target = if m.glow > 0.0 {
                    glowing.entry(texture).or_default()
                } else {
                    lit.entry(texture).or_default()
                };
                for i in 1..face.corners.len() - 1 {
                    target.extend_from_slice(&[v0, vertex(i), vertex(i + 1)]);
                }
            }
        }

        let opaque_len: usize =
            lit.values().map(Vec::len).sum::<usize>() + glowing.values().map(Vec::len).sum::<usize>();
        let mut opaque = Vec::with_capacity(opaque_len);
        let mut opaque_batches = Vec::with_capacity(lit.len() + glowing.len());
        for (texture, tris) in &lit {
            push_batch(&mut opaque, &mut opaque_batches, *texture, tris);
        }
        let shadowed = opaque.len();
        for (texture, tris) in &glowing {
            push_batch(&mut opaque, &mut opaque_batches, *texture, tris);
        }
        let opaque_buffer = (!opaque.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("scene opaque"),
                contents: slice_bytes(&opaque),
                usage: wgpu::BufferUsages::VERTEX,
            })
        });

        let lines = scene
            .line_views()
            .map(|(a, b, color, width)| CachedLine {
                a,
                b,
                color: linear(rgba(color)),
                width,
            })
            .collect();
        let points = scene
            .point_views()
            .map(|(at, radius, color)| CachedPoint {
                at,
                radius,
                color: linear(rgba(color)),
            })
            .collect();
        let mut sprites: Vec<CachedSprite> = scene
            .sprites()
            .iter()
            .map(|s| CachedSprite {
                at: s.at,
                size: s.size,
                texture: s.texture,
                color: linear(rgba(s.color)),
                glow: s.glow,
            })
            .collect();
        sprites.sort_by_key(|s| s.texture);

        let loaded: Vec<Option<Loaded>> = scene
            .textures()
            .iter()
            .map(|t| {
                gpu.textures
                    .get(device, &gpu.queue, &t.data, Space::Color)
                    .ok()
            })
            .collect();
        let environment = scene
            .environment()
            .and_then(|e| Some((e, loaded.get(e.texture as usize)?.clone()?)));
        let env_view = environment
            .as_ref()
            .map_or(&pipelines.white, |(_, map)| &map.view);
        let material_binds: Vec<wgpu::BindGroup> = std::iter::once(Some(&pipelines.white))
            .chain(loaded.iter().map(|l| l.as_ref().map(|l| &l.view)))
            .map(|view| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("scene material"),
                    layout: &pipelines.material_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(
                                view.unwrap_or(&pipelines.white),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&pipelines.material_sampler),
                        },
                    ],
                })
            })
            .collect();
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene globals"),
            layout: &pipelines.globals_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(shadow_map_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&pipelines.shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(env_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&pipelines.env_sampler),
                },
            ],
        });
        let shadow_globals = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene shadow globals"),
            layout: &pipelines.globals_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(dummy_depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&pipelines.shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(env_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&pipelines.env_sampler),
                },
            ],
        });

        Self {
            scene: Arc::downgrade(scene),
            palette,
            opaque_buffer,
            opaque_batches,
            shadowed,
            glass_verts,
            glass_faces,
            translucent_verts,
            translucent_faces,
            lines,
            points,
            sprites,
            material_binds,
            environment,
            globals_bind,
            shadow_globals,
            shadow_rendered: false,
            shadow_light_view_proj: [[0.0; 4]; 4],
        }
    }

    fn material(&self, texture: Option<u32>) -> &wgpu::BindGroup {
        &self.material_binds[texture
            .map_or(0, |t| t as usize + 1)
            .min(self.material_binds.len() - 1)]
    }
}

#[derive(Default)]
struct DynamicScratch {
    glass: Vec<Vertex>,
    glass_batches: Vec<Batch>,
    translucent: Vec<Vertex>,
    translucent_batches: Vec<Batch>,
    overlay: Vec<Vertex>,
    sprites: Vec<Vertex>,
    sprite_batches: Vec<Batch>,
    order: Vec<(f32, usize)>,
}

impl DynamicScratch {
    fn clear(&mut self) {
        self.glass.clear();
        self.glass_batches.clear();
        self.translucent.clear();
        self.translucent_batches.clear();
        self.overlay.clear();
        self.sprites.clear();
        self.sprite_batches.clear();
        self.order.clear();
    }

    fn build(&mut self, cached: &CachedScene, frame: &CameraFrame) {
        self.clear();
        if !cached.glass_faces.is_empty() {
            self.order.extend(
                cached
                    .glass_faces
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (dot(sub(f.centroid, frame.eye), frame.forward), i)),
            );
            self.order.sort_by(|a, b| b.0.total_cmp(&a.0));
            for &(_, idx) in &self.order {
                let face = &cached.glass_faces[idx];
                push_batch(
                    &mut self.glass,
                    &mut self.glass_batches,
                    face.texture,
                    &cached.glass_verts[face.range.clone()],
                );
            }
            self.order.clear();
        }
        if !cached.translucent_faces.is_empty() {
            self.order.extend(
                cached
                    .translucent_faces
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (dot(sub(f.centroid, frame.eye), frame.forward), i)),
            );
            self.order.sort_by(|a, b| b.0.total_cmp(&a.0));
            for &(_, idx) in &self.order {
                let face = &cached.translucent_faces[idx];
                push_batch(
                    &mut self.translucent,
                    &mut self.translucent_batches,
                    face.texture,
                    &cached.translucent_verts[face.range.clone()],
                );
            }
            self.order.clear();
        }

        let world_per_pixel =
            |p: V3| dot(sub(p, frame.eye), frame.forward).max(frame.near) / frame.focal;
        let flat = |pos: V3, color: [f32; 4], kind: f32, uv: [f32; 2]| Vertex {
            pos,
            normal: [0.0, 1.0, 0.0],
            face: [0.0, 1.0, 0.0],
            color,
            mat: [1.0, 0.0, 0.0, 0.0],
            opt: [1.0, 0.0, 1.0, kind],
            uv,
        };
        for line in &cached.lines {
            let dir = normalize(sub(line.b, line.a));
            let side_a = normalize(cross(dir, sub(line.a, frame.eye)));
            let side_b = normalize(cross(dir, sub(line.b, frame.eye)));
            let wa = scale(side_a, line.width.max(1.0) * 0.5 * world_per_pixel(line.a));
            let wb = scale(side_b, line.width.max(1.0) * 0.5 * world_per_pixel(line.b));
            let quad = [
                add(line.a, wa),
                add(line.b, wb),
                sub(line.b, wb),
                sub(line.a, wa),
            ];
            for i in [0, 1, 2, 0, 2, 3] {
                self.overlay.push(flat(quad[i], line.color, 1.0, [0.0; 2]));
            }
        }
        for point in &cached.points {
            let r = point.radius * world_per_pixel(point.at);
            let (x, y) = (scale(frame.right, r), scale(frame.up, r));
            let corners = [
                (add(sub(point.at, x), y), [-1.0, 1.0]),
                (add(add(point.at, x), y), [1.0, 1.0]),
                (sub(add(point.at, x), y), [1.0, -1.0]),
                (sub(sub(point.at, x), y), [-1.0, -1.0]),
            ];
            for i in [0, 1, 2, 0, 2, 3] {
                self.overlay
                    .push(flat(corners[i].0, point.color, 2.0, corners[i].1));
            }
        }
        for sprite in &cached.sprites {
            let r = sprite.size * 0.5 * world_per_pixel(sprite.at);
            let (x, y) = (scale(frame.right, r), scale(frame.up, r));
            let at = sprite.at;
            let corners = [
                (add(sub(at, x), y), [-1.0, 1.0]),
                (add(add(at, x), y), [1.0, 1.0]),
                (sub(add(at, x), y), [1.0, -1.0]),
                (sub(sub(at, x), y), [-1.0, -1.0]),
            ];
            let tex_flag = if sprite.texture.is_some() { 1.0 } else { 0.0 };
            let quad = [0, 1, 2, 0, 2, 3].map(|i| Vertex {
                mat: [tex_flag, 0.0, sprite.glow, 0.0],
                ..flat(corners[i].0, sprite.color, 3.0, corners[i].1)
            });
            push_batch(
                &mut self.sprites,
                &mut self.sprite_batches,
                sprite.texture,
                &quad,
            );
        }
    }
}

#[derive(Default)]
struct DynamicVertexBuffer {
    buffer: Option<wgpu::Buffer>,
    capacity: usize,
}

impl DynamicVertexBuffer {
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, label: &str, data: &[Vertex]) {
        if data.is_empty() {
            return;
        }
        if self.capacity < data.len() {
            let new_cap = data.len().max(self.capacity.saturating_mul(2)).max(64);
            let size = (new_cap * std::mem::size_of::<Vertex>()) as u64;
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.capacity = new_cap;
        }
        if let Some(buffer) = &self.buffer {
            queue.write_buffer(buffer, 0, slice_bytes(data));
        }
    }

    fn slice(&self, count: usize) -> Option<wgpu::BufferSlice<'_>> {
        if count == 0 {
            return None;
        }
        let size = (count * std::mem::size_of::<Vertex>()) as u64;
        self.buffer.as_ref().map(|b| b.slice(..size))
    }
}

struct SizeTargets {
    _msaa_color: wgpu::Texture,
    msaa_color_view: wgpu::TextureView,
    _msaa_depth: wgpu::Texture,
    msaa_depth_view: wgpu::TextureView,
    _msaa_depth_sample_view: wgpu::TextureView,
    _opaque_resolved: wgpu::Texture,
    opaque_resolved_view: wgpu::TextureView,
    _lit: wgpu::Texture,
    lit_view: wgpu::TextureView,
    _bloom_a: wgpu::Texture,
    bloom_a_view: wgpu::TextureView,
    _bloom_b: wgpu::Texture,
    bloom_b_view: wgpu::TextureView,
    output: wgpu::Texture,
    output_view: wgpu::TextureView,
    behind_bind: wgpu::BindGroup,
    bright_opaque_bind: wgpu::BindGroup,
    bright_lit_bind: wgpu::BindGroup,
    blur_x_bind: wgpu::BindGroup,
    blur_y_bind: wgpu::BindGroup,
    composite_opaque_bind: wgpu::BindGroup,
    composite_lit_bind: wgpu::BindGroup,
}

fn scene_texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn make_post_bind(
    device: &wgpu::Device,
    pipelines: &Pipelines,
    source: &wgpu::TextureView,
    uniform: &wgpu::Buffer,
    bloom: &wgpu::TextureView,
    depth: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene post"),
        layout: &pipelines.post_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(source),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&pipelines.linear),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(bloom),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(depth),
            },
        ],
    })
}

impl SizeTargets {
    #[allow(clippy::too_many_arguments)]
    fn new(
        gpu: &crate::Gpu,
        pipelines: &Pipelines,
        (w, h): (u32, u32),
        dummy_lit_view: &wgpu::TextureView,
        post_zero: &wgpu::Buffer,
        post_step_x: &wgpu::Buffer,
        post_step_y: &wgpu::Buffer,
        post_strength: &wgpu::Buffer,
    ) -> Self {
        use wgpu::TextureUsages as U;
        let device = &gpu.device;
        let sampled = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let half = ((w / 2).max(1), (h / 2).max(1));
        let msaa_color = scene_texture(device, "scene color", (w, h), HDR, SAMPLES, U::RENDER_ATTACHMENT);
        let msaa_color_view = msaa_color.create_view(&Default::default());
        let msaa_depth = scene_texture(device, "scene depth", (w, h), DEPTH, SAMPLES, sampled);
        let msaa_depth_view = msaa_depth.create_view(&Default::default());
        let msaa_depth_sample_view = msaa_depth.create_view(&wgpu::TextureViewDescriptor {
            aspect: wgpu::TextureAspect::DepthOnly,
            ..Default::default()
        });
        let opaque_resolved = scene_texture(device, "scene behind glass", (w, h), HDR, 1, sampled);
        let opaque_resolved_view = opaque_resolved.create_view(&Default::default());
        let lit = scene_texture(device, "scene lit", (w, h), HDR, 1, sampled);
        let lit_view = lit.create_view(&Default::default());
        let bloom_a = scene_texture(device, "scene bloom", half, HDR, 1, sampled);
        let bloom_a_view = bloom_a.create_view(&Default::default());
        let bloom_b = scene_texture(device, "scene bloom", half, HDR, 1, sampled);
        let bloom_b_view = bloom_b.create_view(&Default::default());
        let output = gpu.target(w, h, "scene output");
        let output_view = output.create_view(&Default::default());

        let behind_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene behind glass"),
            layout: &pipelines.glass_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&opaque_resolved_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&pipelines.linear),
                },
            ],
        });
        let bright_opaque_bind = make_post_bind(
            device,
            pipelines,
            &opaque_resolved_view,
            post_zero,
            &bloom_b_view,
            &msaa_depth_sample_view,
        );
        let bright_lit_bind = make_post_bind(
            device,
            pipelines,
            &lit_view,
            post_zero,
            &bloom_b_view,
            &msaa_depth_sample_view,
        );
        let blur_x_bind = make_post_bind(
            device,
            pipelines,
            &bloom_a_view,
            post_step_x,
            dummy_lit_view,
            &msaa_depth_sample_view,
        );
        let blur_y_bind = make_post_bind(
            device,
            pipelines,
            &bloom_b_view,
            post_step_y,
            dummy_lit_view,
            &msaa_depth_sample_view,
        );
        let composite_opaque_bind = make_post_bind(
            device,
            pipelines,
            &opaque_resolved_view,
            post_strength,
            &bloom_a_view,
            &msaa_depth_sample_view,
        );
        let composite_lit_bind = make_post_bind(
            device,
            pipelines,
            &lit_view,
            post_strength,
            &bloom_a_view,
            &msaa_depth_sample_view,
        );
        Self {
            _msaa_color: msaa_color,
            msaa_color_view,
            _msaa_depth: msaa_depth,
            msaa_depth_view,
            _msaa_depth_sample_view: msaa_depth_sample_view,
            _opaque_resolved: opaque_resolved,
            opaque_resolved_view,
            _lit: lit,
            lit_view,
            _bloom_a: bloom_a,
            bloom_a_view,
            _bloom_b: bloom_b,
            bloom_b_view,
            output,
            output_view,
            behind_bind,
            bright_opaque_bind,
            bright_lit_bind,
            blur_x_bind,
            blur_y_bind,
            composite_opaque_bind,
            composite_lit_bind,
        }
    }
}

pub struct SceneState {
    size: (u32, u32),
    _shadow_map: wgpu::Texture,
    shadow_map_view: wgpu::TextureView,
    _dummy_depth: wgpu::Texture,
    dummy_depth_view: wgpu::TextureView,
    _dummy_lit: wgpu::Texture,
    dummy_lit_view: wgpu::TextureView,
    globals_buffer: wgpu::Buffer,
    post_zero: wgpu::Buffer,
    post_step_x: wgpu::Buffer,
    post_step_y: wgpu::Buffer,
    post_strength: wgpu::Buffer,
    last_strength: [u32; 4],
    targets: SizeTargets,
    cached_scene: Option<CachedScene>,
    glass_buf: DynamicVertexBuffer,
    translucent_buf: DynamicVertexBuffer,
    overlay_buf: DynamicVertexBuffer,
    sprites_buf: DynamicVertexBuffer,
    scratch: DynamicScratch,
    staging: Option<wgpu::Buffer>,
    opaque_cache_hits: u64,
    opaque_cache_misses: u64,
}

impl SceneState {
    pub fn opaque_cache_hits(&self) -> u64 {
        self.opaque_cache_hits
    }

    pub fn opaque_cache_misses(&self) -> u64 {
        self.opaque_cache_misses
    }

    fn new(gpu: &crate::Gpu, pipelines: &Pipelines, (w, h): (u32, u32)) -> Self {
        use wgpu::TextureUsages as U;
        let device = &gpu.device;
        let sampled = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let half = ((w / 2).max(1), (h / 2).max(1));
        let shadow_map = scene_texture(
            device,
            "scene shadow map",
            (SHADOW_SIZE, SHADOW_SIZE),
            DEPTH,
            1,
            sampled,
        );
        let shadow_map_view = shadow_map.create_view(&Default::default());
        let dummy_depth = lit_dummy_depth(device);
        let dummy_depth_view = dummy_depth.create_view(&Default::default());
        let dummy_lit = lit_dummy(device);
        let dummy_lit_view = dummy_lit.create_view(&Default::default());
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let post_uniform = |label: &str, values: [f32; 4]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: slice_bytes(&values),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };
        let post_zero = post_uniform("scene post zero", [0.0; 4]);
        let post_step_x =
            post_uniform("scene post step x", [1.0 / half.0 as f32, 0.0, 0.0, 0.0]);
        let post_step_y =
            post_uniform("scene post step y", [0.0, 1.0 / half.1 as f32, 0.0, 0.0]);
        let initial_strength = [0.0f32; 4];
        let post_strength = post_uniform("scene post strength", initial_strength);
        let targets = SizeTargets::new(
            gpu,
            pipelines,
            (w, h),
            &dummy_lit_view,
            &post_zero,
            &post_step_x,
            &post_step_y,
            &post_strength,
        );
        Self {
            size: (w, h),
            _shadow_map: shadow_map,
            shadow_map_view,
            _dummy_depth: dummy_depth,
            dummy_depth_view,
            _dummy_lit: dummy_lit,
            dummy_lit_view,
            globals_buffer,
            post_zero,
            post_step_x,
            post_step_y,
            post_strength,
            last_strength: initial_strength.map(f32::to_bits),
            targets,
            cached_scene: None,
            glass_buf: DynamicVertexBuffer::default(),
            translucent_buf: DynamicVertexBuffer::default(),
            overlay_buf: DynamicVertexBuffer::default(),
            sprites_buf: DynamicVertexBuffer::default(),
            scratch: DynamicScratch::default(),
            staging: None,
            opaque_cache_hits: 0,
            opaque_cache_misses: 0,
        }
    }

    fn resize(&mut self, gpu: &crate::Gpu, pipelines: &Pipelines, (w, h): (u32, u32)) {
        let half = ((w / 2).max(1), (h / 2).max(1));
        self.size = (w, h);
        gpu.queue.write_buffer(
            &self.post_step_x,
            0,
            slice_bytes(&[1.0 / half.0 as f32, 0.0, 0.0, 0.0]),
        );
        gpu.queue.write_buffer(
            &self.post_step_y,
            0,
            slice_bytes(&[0.0, 1.0 / half.1 as f32, 0.0, 0.0]),
        );
        self.targets = SizeTargets::new(
            gpu,
            pipelines,
            (w, h),
            &self.dummy_lit_view,
            &self.post_zero,
            &self.post_step_x,
            &self.post_step_y,
            &self.post_strength,
        );
    }
}

pub fn render_scene(
    scene: &Arc<Scene>,
    camera: Camera,
    width: f32,
    height: f32,
    pixel_scale: f32,
    rgba: &dyn Fn(Color) -> [f32; 4],
    state: &mut Option<SceneState>,
) -> Option<Frame> {
    render_scene_format(
        scene,
        camera,
        width,
        height,
        pixel_scale,
        rgba,
        PixelFormat::Bgra,
        state,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_scene_format(
    scene: &Arc<Scene>,
    camera: Camera,
    width: f32,
    height: f32,
    pixel_scale: f32,
    rgba: &dyn Fn(Color) -> [f32; 4],
    format: PixelFormat,
    state: &mut Option<SceneState>,
) -> Option<Frame> {
    let gpu = gpu()?;
    let frame = scene.camera_frame(camera, width, height)?;
    let (w, h) = (
        (width * pixel_scale).round().max(1.0) as u32,
        (height * pixel_scale).round().max(1.0) as u32,
    );
    let pipelines = gpu
        .scene
        .get_or_init(|| Pipelines::new(&gpu.device, &gpu.queue));
    let device = &gpu.device;

    match state {
        Some(existing) => {
            if existing.size != (w, h) {
                existing.resize(gpu, pipelines, (w, h));
            }
        }
        None => {
            *state = Some(SceneState::new(gpu, pipelines, (w, h)));
        }
    }
    let state = state.as_mut().expect("made above");

    let palette = palette_signature(rgba);
    let cache_hit = state
        .cached_scene
        .as_ref()
        .is_some_and(|c| c.matches(scene, &palette));
    if cache_hit {
        state.opaque_cache_hits += 1;
    } else {
        state.opaque_cache_misses += 1;
        state.cached_scene = Some(CachedScene::build(
            gpu,
            pipelines,
            &state.globals_buffer,
            &state.shadow_map_view,
            &state.dummy_depth_view,
            scene,
            palette,
            rgba,
        ));
    }
    let cached = state.cached_scene.as_mut().expect("built above");

    state.scratch.build(cached, &frame);
    state
        .glass_buf
        .upload(device, &gpu.queue, "scene glass", &state.scratch.glass);
    state.translucent_buf.upload(
        device,
        &gpu.queue,
        "scene translucent",
        &state.scratch.translucent,
    );
    state
        .overlay_buf
        .upload(device, &gpu.queue, "scene overlay", &state.scratch.overlay);
    state
        .sprites_buf
        .upload(device, &gpu.queue, "scene sprites", &state.scratch.sprites);

    let distance = dot(sub(frame.center, frame.eye), sub(frame.center, frame.eye)).sqrt();
    let near = frame.near;
    let far = distance + frame.radius * 2.0;
    let (sx, sy) = (frame.focal / (width / 2.0), frame.focal / (height / 2.0));
    let (a, b) = (far / (far - near), -far * near / (far - near));
    let row = |axis: V3, s: f32| {
        [
            axis[0] * s,
            axis[1] * s,
            axis[2] * s,
            -dot(axis, frame.eye) * s,
        ]
    };
    let f = frame.forward;
    let view_proj = columns([
        row(frame.right, sx),
        row(frame.up, sy),
        [f[0] * a, f[1] * a, f[2] * a, -dot(f, frame.eye) * a + b],
        row(f, 1.0),
    ]);
    let light = normalize(KEY_LIGHT);
    let light_forward = scale(light, -1.0);
    let light_right = normalize(cross(light_forward, [0.0, 0.0, 1.0]));
    let light_up = cross(light_right, light_forward);
    let r = frame.radius * 1.1;
    let c = frame.center;
    let light_view_proj = columns([
        [
            light_right[0] / r,
            light_right[1] / r,
            light_right[2] / r,
            -dot(light_right, c) / r,
        ],
        [
            light_up[0] / r,
            light_up[1] / r,
            light_up[2] / r,
            -dot(light_up, c) / r,
        ],
        [
            light_forward[0] / (2.0 * r),
            light_forward[1] / (2.0 * r),
            light_forward[2] / (2.0 * r),
            (-dot(light_forward, c) + r) / (2.0 * r),
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    let globals = Globals {
        view_proj,
        light_view_proj,
        eye: [frame.eye[0], frame.eye[1], frame.eye[2], 0.0],
        light: [light[0], light[1], light[2], 0.0],
        sky: [0.62, 0.66, 0.74, 0.0],
        ground: [0.26, 0.24, 0.22, 0.0],
        viewport: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
        depth: [near, far, frame.radius, 0.0],
        right: [frame.right[0], frame.right[1], frame.right[2], 0.0],
        up: [frame.up[0], frame.up[1], frame.up[2], 0.0],
        forward: [f[0], f[1], f[2], 0.0],
        env: match &cached.environment {
            Some((e, map)) => [
                e.intensity,
                1.0,
                if e.background { 1.0 } else { 0.0 },
                map.mips as f32,
            ],
            None => [0.0; 4],
        },
        lens: [sx, sy, 0.0, 0.0],
    };
    gpu.queue
        .write_buffer(&state.globals_buffer, 0, bytes(&globals));

    let strength_values = [0.9f32, 0.0, format.shader_mode(), 0.0];
    let strength_bits = strength_values.map(f32::to_bits);
    if state.last_strength != strength_bits {
        gpu.queue
            .write_buffer(&state.post_strength, 0, slice_bytes(&strength_values));
        state.last_strength = strength_bits;
    }

    let draw_slice = |pass: &mut wgpu::RenderPass, slice: Option<wgpu::BufferSlice<'_>>, count: usize| {
        if count > 0
            && let Some(slice) = slice
        {
            pass.set_vertex_buffer(0, slice);
            pass.draw(0..count as u32, 0..1);
        }
    };
    let draw_batches_slice = |pass: &mut wgpu::RenderPass,
                              slice: Option<wgpu::BufferSlice<'_>>,
                              batches: &[Batch],
                              cached: &CachedScene| {
        if let Some(slice) = slice {
            pass.set_vertex_buffer(0, slice);
            for batch in batches {
                pass.set_bind_group(1, cached.material(batch.texture), &[]);
                pass.draw(batch.range.clone(), 0..1);
            }
        }
    };

    let mut encoder = device.create_command_encoder(&Default::default());
    let need_shadow = !cached.shadow_rendered || cached.shadow_light_view_proj != light_view_proj;
    if need_shadow {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene shadow"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &state.shadow_map_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipelines.shadow);
        pass.set_bind_group(0, &cached.shadow_globals, &[]);
        draw_slice(
            &mut pass,
            cached.opaque_buffer.as_ref().map(|b| b.slice(..)),
            cached.shadowed,
        );
        cached.shadow_rendered = true;
        cached.shadow_light_view_proj = light_view_proj;
    }

    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene main"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &state.targets.msaa_color_view,
                depth_slice: None,
                resolve_target: Some(&state.targets.opaque_resolved_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &state.targets.msaa_depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &cached.globals_bind, &[]);
        pass.set_bind_group(1, cached.material(None), &[]);
        if cached.environment.as_ref().is_some_and(|(e, _)| e.background) {
            pass.set_pipeline(&pipelines.background);
            pass.draw(0..3, 0..1);
        }
        pass.set_pipeline(&pipelines.opaque);
        draw_batches_slice(
            &mut pass,
            cached.opaque_buffer.as_ref().map(|b| b.slice(..)),
            &cached.opaque_batches,
            cached,
        );
        pass.set_pipeline(&pipelines.translucent);
        draw_batches_slice(
            &mut pass,
            state.translucent_buf.slice(state.scratch.translucent.len()),
            &state.scratch.translucent_batches,
            cached,
        );
        pass.set_pipeline(&pipelines.sprite);
        draw_batches_slice(
            &mut pass,
            state.sprites_buf.slice(state.scratch.sprites.len()),
            &state.scratch.sprite_batches,
            cached,
        );
        pass.set_bind_group(1, cached.material(None), &[]);
        pass.set_pipeline(&pipelines.overlay);
        draw_slice(
            &mut pass,
            state.overlay_buf.slice(state.scratch.overlay.len()),
            state.scratch.overlay.len(),
        );
    }

    let has_glass = !state.scratch.glass.is_empty();
    if has_glass {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene glass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &state.targets.msaa_color_view,
                depth_slice: None,
                resolve_target: Some(&state.targets.lit_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &state.targets.msaa_depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &cached.globals_bind, &[]);
        pass.set_bind_group(2, &state.targets.behind_bind, &[]);
        pass.set_pipeline(&pipelines.glass);
        draw_batches_slice(
            &mut pass,
            state.glass_buf.slice(state.scratch.glass.len()),
            &state.scratch.glass_batches,
            cached,
        );
    }

    let fullscreen = |encoder: &mut wgpu::CommandEncoder,
                      target: &wgpu::TextureView,
                      pipeline: &wgpu::RenderPipeline,
                      bind: &wgpu::BindGroup| {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene post"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw(0..3, 0..1);
    };
    let (bright_bind, composite_bind) = if has_glass {
        (
            &state.targets.bright_lit_bind,
            &state.targets.composite_lit_bind,
        )
    } else {
        (
            &state.targets.bright_opaque_bind,
            &state.targets.composite_opaque_bind,
        )
    };
    fullscreen(
        &mut encoder,
        &state.targets.bloom_a_view,
        &pipelines.bright,
        bright_bind,
    );
    for _ in 0..2 {
        fullscreen(
            &mut encoder,
            &state.targets.bloom_b_view,
            &pipelines.blur,
            &state.targets.blur_x_bind,
        );
        fullscreen(
            &mut encoder,
            &state.targets.bloom_a_view,
            &pipelines.blur,
            &state.targets.blur_y_bind,
        );
    }
    fullscreen(
        &mut encoder,
        &state.targets.output_view,
        &pipelines.composite,
        composite_bind,
    );
    Some(gpu.read_back(encoder, &state.targets.output, format, &mut state.staging))
}

fn lit_dummy(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene unused"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn lit_dummy_depth(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene unused depth"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(color: Color) -> [f32; 4] {
        let [r, g, b] = match color.token {
            Token::Chart(0) => [0.3, 0.6, 0.95],
            Token::Chart(1) => [0.95, 0.45, 0.35],
            Token::Chart(2) => [0.4, 0.85, 0.5],
            Token::Chart(3) => [0.95, 0.8, 0.3],
            _ => [0.75, 0.75, 0.78],
        };
        [r, g, b, color.alpha]
    }

    fn alt_palette(color: Color) -> [f32; 4] {
        let [r, g, b] = match color.token {
            Token::Chart(0) => [0.95, 0.2, 0.2],
            Token::Chart(1) => [0.2, 0.95, 0.2],
            Token::Chart(2) => [0.2, 0.2, 0.95],
            Token::Chart(3) => [0.95, 0.2, 0.95],
            _ => [0.3, 0.3, 0.32],
        };
        [r, g, b, color.alpha]
    }

    fn scene(script: &str) -> Arc<Scene> {
        let mut visual = zeronium_visual::Visual::load(script, 1).unwrap();
        let tree = visual.render().unwrap();
        let zeronium_visual::NodeKind::Scene(node) = tree.kind else {
            panic!("a scene")
        };
        Arc::new(visual.draw_scene(node.draw, 0.0).unwrap())
    }

    fn room() -> Arc<Scene> {
        let mut visual = zeronium_visual::Visual::load(
            r#"
            return function()
              return ui.scene { height = 300, draw = function(s)
                s:box { at = { 0, -0.05, 0 }, size = { 6, 0.1, 4 }, color = "muted" }
                s:box { at = { -1.6, 0.5, 0 }, size = { 1, 1, 1 }, color = "chart1", roughness = 0.35 }
                s:sphere { at = { 0, 0.6, 0.4 }, radius = 0.6, color = "chart2", metal = 1, roughness = 0.25 }
                s:box { at = { 1.6, 0.6, 0 }, size = { 0.9, 1.2, 0.9 }, color = "chart3", glass = true, dispersion = 1 }
                s:sphere { at = { 1.6, 1.6, -1 }, radius = 0.2, color = "chart4", glow = 4 }
              end }
            end
            "#,
            1,
        )
        .unwrap();
        let tree = visual.render().unwrap();
        let zeronium_visual::NodeKind::Scene(node) = tree.kind else {
            panic!("a scene")
        };
        Arc::new(visual.draw_scene(node.draw, 0.0).unwrap())
    }

    fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> std::sync::Arc<[u8]> {
        let mut out = Vec::new();
        image::RgbaImage::from_fn(width, height, |x, y| image::Rgba(pixel(x, y)))
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out.into()
    }

    fn gallery() -> Arc<Scene> {
        let assets = zeronium_visual::Assets::new(
            [
                (
                    "checker.png".to_owned(),
                    png(64, 64, |x, y| {
                        if (x / 8 + y / 8) % 2 == 0 {
                            [240, 240, 240, 255]
                        } else {
                            [30, 60, 200, 255]
                        }
                    }),
                ),
                (
                    "sky.png".to_owned(),
                    png(256, 128, |x, y| {
                        let band = (x / 32) % 2 == 0;
                        let up = 255 - (y * 2).min(255) as u8;
                        if band {
                            [255, up, 80, 255]
                        } else {
                            [40, 80, up, 255]
                        }
                    }),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let mut visual = zeronium_visual::Visual::load(
            r##"
            return ui.scene { height = 300, draw = function(s)
              s:environment { asset = "sky.png", intensity = 1.2, background = true }
              s:box { at = { -1.4, 0.5, 0 }, size = 1, texture = "checker.png", roughness = 0.6 }
              s:mesh { vertices = { {0.2,0,-0.5}, {1.2,0,-0.5}, {0.7,1.4,-0.5}, {0.2,0,0.5}, {1.2,0,0.5}, {0.7,1.4,0.5} },
                faces = { {1,2,3}, {4,6,5}, {1,4,5,2}, {2,5,6,3}, {3,6,4,1} },
                color = "#ffffff", glass = true, ior = 1.5, dispersion = 1 }
              s:sphere { at = { 2.2, 0.6, 0 }, radius = 0.6, color = "#dddddd", metal = 1, roughness = 0.1 }
              s:sprite { at = { 0.7, 1.6, 0 }, size = 120, color = "#ffd9a0", glow = 2 }
            end }
            "##,
            1,
        )
        .unwrap()
        .with_assets(assets);
        let tree = visual.render().unwrap();
        let zeronium_visual::NodeKind::Scene(node) = tree.kind else {
            panic!("a scene")
        };
        Arc::new(visual.draw_scene(node.draw, 0.0).unwrap())
    }

    #[test]
    fn textures_environments_and_sprites_render() {
        if !crate::available() {
            return;
        }
        let scene = gallery();
        let mut state = None;
        let camera = Camera {
            yaw: 0.5,
            pitch: 0.35,
            zoom: 1.0,
        };
        let frame = render_scene(&scene, camera, 720.0, 360.0, 2.0, &palette, &mut state).unwrap();
        if let Ok(path) = std::env::var("ZERONIUM_VISUAL_DUMP_ASSETS") {
            crate::dump_ppm(&frame, &path);
        }
        let (w, h) = (frame.width as usize, frame.height as usize);
        let band = 110;
        let mut inside = frame.pixels.chunks_exact(4).enumerate().filter(|(i, _)| {
            let (x, y) = (i % w, i / w);
            (band..w - band).contains(&x) && (band..h - band).contains(&y)
        });
        assert!(inside.all(|(_, p)| p[3] == 255));
        assert!(frame.pixels[3] < 3, "the corner fades out");
        let blueish = frame
            .pixels
            .chunks_exact(4)
            .filter(|p| p[0] > 150 && p[2] < 90 && p[1] < 120)
            .count();
        assert!(blueish > 500, "{blueish}");
        render_scene(&scene, camera, 720.0, 360.0, 2.0, &palette, &mut state).unwrap();
    }

    #[test]
    fn a_room_renders_lit_with_glass_and_glow() {
        if !crate::available() {
            return;
        }
        let scene = room();
        let mut state = None;
        let camera = Camera {
            yaw: 0.6,
            pitch: 0.45,
            zoom: 1.0,
        };
        render_scene(&scene, camera, 720.0, 360.0, 2.0, &palette, &mut state).unwrap();
        let start = std::time::Instant::now();
        let frame = render_scene(&scene, camera, 720.0, 360.0, 2.0, &palette, &mut state).unwrap();
        eprintln!(
            "gpu scene {}x{} in {:?}",
            frame.width,
            frame.height,
            start.elapsed()
        );
        if let Ok(path) = std::env::var("ZERONIUM_VISUAL_DUMP") {
            crate::dump_ppm(&frame, &path);
        }
        assert_eq!((frame.width, frame.height), (1440, 720));
        let drawn = frame.pixels.chunks_exact(4).filter(|p| p[3] > 0).count();
        let total = (frame.width * frame.height) as usize;
        assert!(drawn > total / 8, "geometry fills the frame: {drawn}");
        assert!(drawn < total, "and the background stays clear");
    }

    fn red_center(frame: &Frame) -> f64 {
        let (mut sum, mut count) = (0.0, 0usize);
        for (i, p) in frame.pixels.chunks_exact(4).enumerate() {
            if p[2] > 120 && p[2] as i32 - p[0] as i32 > 50 {
                sum += (i % frame.width as usize) as f64;
                count += 1;
            }
        }
        assert!(count > 1000, "the red box shows: {count}");
        sum / count as f64
    }

    #[test]
    fn translucent_surfaces_show_what_is_behind_them_in_place() {
        if !crate::available() {
            return;
        }
        let camera = Camera {
            yaw: 0.6,
            pitch: 0.3,
            zoom: 1.0,
        };
        let render = |shell: &str| {
            let script = format!(
                r#"return ui.scene {{ height = 300, draw = function(s)
                  s:box {{ at = {{ 0, 0.5, 0 }}, size = 1, color = "chart2" }}
                  {shell}
                end }}"#
            );
            render_scene(
                &scene(&script),
                camera,
                720.0,
                360.0,
                1.0,
                &palette,
                &mut None,
            )
            .unwrap()
        };
        let bare = red_center(&render(""));
        let shelled = red_center(&render(
            r#"s:box { at = { 0, 0.6, 0 }, size = 1.8, color = ui.color("muted", 0.3) }"#,
        ));
        assert!(
            (bare - shelled).abs() < 6.0,
            "box moved from {bare} to {shelled}"
        );
    }

    #[test]
    fn scene_pixel_formats_are_equivalent_without_double_swizzle() {
        if !crate::available() {
            return;
        }
        let s = room();
        let camera = Camera {
            yaw: 0.6,
            pitch: 0.45,
            zoom: 1.0,
        };
        let mut state = None;
        let rgba = render_scene_format(&s, camera, 320.0, 160.0, 1.0, &palette, PixelFormat::Rgba, &mut state)
            .unwrap();
        let bgra = render_scene_format(&s, camera, 320.0, 160.0, 1.0, &palette, PixelFormat::Bgra, &mut state)
            .unwrap();
        let premul = render_scene_format(
            &s,
            camera,
            320.0,
            160.0,
            1.0,
            &palette,
            PixelFormat::BgraPremul,
            &mut state,
        )
        .unwrap();

        let mut saw_opaque = false;
        let mut saw_translucent = false;
        let mut saw_transparent = false;
        let mut red_pixels_rgba = 0usize;
        for ((r, b), p) in rgba
            .pixels
            .chunks_exact(4)
            .zip(bgra.pixels.chunks_exact(4))
            .zip(premul.pixels.chunks_exact(4))
        {
            assert_eq!([r[2], r[1], r[0], r[3]], [b[0], b[1], b[2], b[3]]);
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{p:?}");
            assert_eq!(p[3], b[3]);
            let a = u16::from(b[3]);
            for ch in 0..3 {
                let expected = ((u16::from(b[ch]) * a + 127) / 255) as i32;
                assert!(
                    (i32::from(p[ch]) - expected).abs() <= 1,
                    "ch {ch}: premul={} expected={expected} (straight={b:?})",
                    p[ch]
                );
            }
            if r[3] == 255 {
                saw_opaque = true;
                if r[0] > 140 && r[0] as i32 - r[2] as i32 > 50 {
                    red_pixels_rgba += 1;
                }
            } else if r[3] > 10 && r[3] < 245 {
                saw_translucent = true;
            } else if r[3] == 0 {
                saw_transparent = true;
            }
        }
        assert!(red_pixels_rgba > 500, "chart2 red sphere appears red in RGBA: {red_pixels_rgba}");
        assert!(saw_opaque && saw_translucent && saw_transparent);
    }

    #[test]
    fn static_scene_orbit_reuses_cached_opaque_geometry_and_invalidates_on_scene_or_palette_change() {
        if !crate::available() {
            return;
        }
        let s1 = room();
        let mut state = None;
        let cam_a = Camera {
            yaw: 0.4,
            pitch: 0.4,
            zoom: 1.0,
        };
        let cam_b = Camera {
            yaw: 1.1,
            pitch: 0.3,
            zoom: 1.0,
        };

        render_scene(&s1, cam_a, 240.0, 140.0, 1.0, &palette, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().opaque_cache_misses(), 1);
        assert_eq!(state.as_ref().unwrap().opaque_cache_hits(), 0);

        // Orbiting the camera on the same Arc<Scene> and palette must reuse cached opaque GPU buffers.
        let cached_orbit =
            render_scene(&s1, cam_b, 240.0, 140.0, 1.0, &palette, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().opaque_cache_misses(), 1);
        assert_eq!(state.as_ref().unwrap().opaque_cache_hits(), 1);

        // Resizing the viewport on the same Arc<Scene> also preserves the cached opaque scene.
        render_scene(&s1, cam_b, 300.0, 180.0, 1.0, &palette, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().opaque_cache_misses(), 1);
        assert_eq!(state.as_ref().unwrap().opaque_cache_hits(), 2);

        // Cached orbit output must match a fresh uncached render bit-for-bit.
        let fresh_orbit =
            render_scene(&s1, cam_b, 240.0, 140.0, 1.0, &palette, &mut None).unwrap();
        assert_eq!(cached_orbit.pixels, fresh_orbit.pixels);

        // Changing palette must invalidate the cache and produce visibly different pixels.
        let recolored =
            render_scene(&s1, cam_b, 240.0, 140.0, 1.0, &alt_palette, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().opaque_cache_misses(), 2);
        assert_eq!(state.as_ref().unwrap().opaque_cache_hits(), 2);
        assert_ne!(recolored.pixels, cached_orbit.pixels);

        // Replacing with a new Arc<Scene> (even if the old Arc is dropped first) must invalidate.
        drop(s1);
        let s2 = room();
        render_scene(&s2, cam_b, 240.0, 140.0, 1.0, &alt_palette, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().opaque_cache_misses(), 3);
        assert_eq!(state.as_ref().unwrap().opaque_cache_hits(), 2);
    }
}
