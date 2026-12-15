use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, Weak};

use wgpu::util::DeviceExt;
use zeronium_visual::shader::{Blend, MAX_BUFFERS, MAX_INPUTS, MAX_TEXTURES, ShaderUniforms};

use crate::{EDGE_FADE, FORMAT, Frame, PixelFormat, gpu};

const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const NOISE_SIZE: u32 = 256;

pub struct ShaderSpec<'a> {
    pub image: &'a str,
    pub buffers: &'a [String],
    pub inputs: &'a [String],
    pub blend: Blend,
    pub bloom: f32,
    pub textures: &'a [zeronium_visual::TextureData],
}

enum CachedTexKey {
    None,
    Empty,
    Encoded(Weak<[u8]>, usize),
    Rgba(Weak<[u8]>, usize, u32, u32),
}

impl CachedTexKey {
    fn matches(&self, data: Option<&zeronium_visual::TextureData>) -> bool {
        match (self, data) {
            (Self::None, None) => true,
            (Self::Empty, Some(zeronium_visual::TextureData::Encoded(bytes))) => bytes.is_empty(),
            (Self::Encoded(weak, len), Some(zeronium_visual::TextureData::Encoded(bytes))) => {
                !bytes.is_empty()
                    && *len == bytes.len()
                    && weak.strong_count() > 0
                    && std::ptr::addr_eq(weak.as_ptr(), Arc::as_ptr(bytes))
            }
            (
                Self::Rgba(weak, len, w, h),
                Some(zeronium_visual::TextureData::Rgba {
                    width,
                    height,
                    pixels,
                }),
            ) => {
                *w == *width
                    && *h == *height
                    && *len == pixels.len()
                    && weak.strong_count() > 0
                    && std::ptr::addr_eq(weak.as_ptr(), Arc::as_ptr(pixels))
            }
            _ => false,
        }
    }

    fn from_data(data: Option<&zeronium_visual::TextureData>) -> Self {
        match data {
            None => Self::None,
            Some(zeronium_visual::TextureData::Encoded(bytes)) if bytes.is_empty() => Self::Empty,
            Some(zeronium_visual::TextureData::Encoded(bytes)) => {
                Self::Encoded(Arc::downgrade(bytes), bytes.len())
            }
            Some(zeronium_visual::TextureData::Rgba {
                width,
                height,
                pixels,
            }) => Self::Rgba(Arc::downgrade(pixels), pixels.len(), *width, *height),
        }
    }
}

struct CachedPassBinds {
    tex_keys: [CachedTexKey; MAX_TEXTURES],
    binds: [Vec<wgpu::BindGroup>; 2],
}

struct CachedShaderPasses {
    image: String,
    buffers: Vec<String>,
    inputs: Vec<String>,
    pipelines: Vec<Arc<wgpu::RenderPipeline>>,
}

impl CachedShaderPasses {
    fn matches(&self, image: &str, buffers: &[String], inputs: &[String]) -> bool {
        self.image == image && self.buffers.as_slice() == buffers && self.inputs.as_slice() == inputs
    }
}

pub struct ShaderState {
    size: (u32, u32),
    buffers: Vec<[wgpu::Texture; 2]>,
    buffer_views: Vec<[wgpu::TextureView; 2]>,
    latest: usize,
    image: wgpu::Texture,
    image_view: wgpu::TextureView,
    bloom: [wgpu::Texture; 2],
    bloom_views: [wgpu::TextureView; 2],
    output: wgpu::Texture,
    output_view: wgpu::TextureView,
    uniform_buffer: wgpu::Buffer,
    post_zero: wgpu::Buffer,
    post_step_x: wgpu::Buffer,
    post_step_y: wgpu::Buffer,
    post_composite: wgpu::Buffer,
    last_composite: [u32; 4],
    bright_bind: wgpu::BindGroup,
    blur_x_bind: wgpu::BindGroup,
    blur_y_bind: wgpu::BindGroup,
    composite_bloom_bind: wgpu::BindGroup,
    composite_plain_bind: wgpu::BindGroup,
    pass_binds: Option<CachedPassBinds>,
    cached_passes: Option<CachedShaderPasses>,
    staging: Option<wgpu::Buffer>,
    pipeline_cache_hits: u64,
    pipeline_cache_misses: u64,
}

impl ShaderState {
    pub fn pipeline_cache_hits(&self) -> u64 {
        self.pipeline_cache_hits
    }

    pub fn pipeline_cache_misses(&self) -> u64 {
        self.pipeline_cache_misses
    }
}

struct PassEntry {
    code: String,
    inputs: Vec<String>,
    pipeline: Result<Arc<wgpu::RenderPipeline>, String>,
}

pub(crate) struct Pipelines {
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    fullscreen: wgpu::ShaderModule,
    post_layout: wgpu::BindGroupLayout,
    bright: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    clamp: wgpu::Sampler,
    repeat: wgpu::Sampler,
    _noise: wgpu::Texture,
    noise_view: wgpu::TextureView,
    _empty: wgpu::Texture,
    empty_view: wgpu::TextureView,
    passes: Mutex<HashMap<u64, Vec<PassEntry>>>,
}

const FULLSCREEN: &str =
    "@vertex fn main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}";

const POST: &str = r#"
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
// Bright/blur: xy is one texel along the blur. Composite: x bloom strength,
// y blend mode (0 alpha, 1 light, 2 opaque), z output format (0 rgba, 1 bgra,
// 2 premultiplied bgra).
@group(0) @binding(2) var<uniform> post: vec4<f32>;
@group(0) @binding(3) var glow: texture_2d<f32>;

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
    let c = textureSampleLevel(source, source_sampler, i.uv, 0.0).rgb;
    // Soft knee from 0.6, so bright-but-not-clipped light still glows.
    let l = luma(c);
    let over = smoothstep(0.6, 1.2, l);
    return vec4<f32>(c * over, 1.0);
}

@fragment fn fs_blur(i: Out) -> @location(0) vec4<f32> {
    let w = array<f32, 5>(0.227, 0.194, 0.121, 0.054, 0.016);
    var sum = textureSampleLevel(source, source_sampler, i.uv, 0.0).rgb * w[0];
    for (var k = 1; k < 5; k++) {
        let o = post.xy * f32(k) * 1.6;
        sum += textureSampleLevel(source, source_sampler, i.uv + o, 0.0).rgb * w[k];
        sum += textureSampleLevel(source, source_sampler, i.uv - o, 0.0).rgb * w[k];
    }
    return vec4<f32>(sum, 1.0);
}

@fragment fn fs_composite(i: Out) -> @location(0) vec4<f32> {
    // Passes store rows bottom-up (Shadertoy's origin); turn them upright.
    let uv = vec2<f32>(i.uv.x, 1.0 - i.uv.y);
    let c = textureSampleLevel(source, source_sampler, uv, 0.0);
    let g = textureSampleLevel(glow, source_sampler, uv, 0.0).rgb * post.x;
    let rgb = clamp(c.rgb + g, vec3<f32>(0.0), vec3<f32>(1.0));
    var out = vec4<f32>(0.0);
    // An opaque shader is a deliberate box; the others fade at the edges.
    if (post.y > 1.5) {
        out = vec4<f32>(rgb, 1.0);
    } else {
        let fade = edge_fade(i.clip.xy, vec2<f32>(textureDimensions(source)));
        if (post.y > 0.5) {
            let a = max(rgb.r, max(rgb.g, rgb.b));
            if (a > 0.0001) {
                out = vec4<f32>(rgb / a, a * fade);
            }
        } else {
            // The shader's color is straight over its alpha; the glow is light over
            // nothing. Add them premultiplied, then return straight alpha.
            let a = clamp(c.a + luma(g), 0.0, 1.0);
            if (a > 0.0001) {
                let straight = clamp((clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * c.a + g) / a, vec3<f32>(0.0), vec3<f32>(1.0));
                out = vec4<f32>(straight, a * fade);
            }
        }
    }
    return encode_output(out, post.z);
}
"#;

fn hash_pass(code: &str, inputs: &[String]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    code.hash(&mut hasher);
    inputs.len().hash(&mut hasher);
    for name in inputs {
        name.hash(&mut hasher);
    }
    hasher.finish()
}

impl Pipelines {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let uniform_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shader inputs"),
            entries: &[
                uniform_entry(0),
                texture_entry(1),
                texture_entry(2),
                texture_entry(3),
                texture_entry(4),
                texture_entry(5),
                sampler_entry(6),
                sampler_entry(7),
                texture_entry(8),
                texture_entry(9),
                texture_entry(10),
                texture_entry(11),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shader"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let fullscreen = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fullscreen"),
            source: wgpu::ShaderSource::Wgsl(FULLSCREEN.into()),
        });
        let post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shader post"),
            entries: &[
                texture_entry(0),
                sampler_entry(1),
                uniform_entry(2),
                texture_entry(3),
            ],
        });
        let post_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shader post"),
            bind_group_layouts: &[Some(&post_layout)],
            immediate_size: 0,
        });
        let post = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shader post"),
            source: wgpu::ShaderSource::Wgsl(format!("{EDGE_FADE}{POST}").into()),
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
        let sampler = |address| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("shader channel"),
                address_mode_u: address,
                address_mode_v: address,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        let mut state = 0x2545_f491_u32;
        let noise_bytes: Vec<u8> = (0..NOISE_SIZE * NOISE_SIZE * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 24) as u8
            })
            .collect();
        let noise = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("shader noise"),
                size: wgpu::Extent3d {
                    width: NOISE_SIZE,
                    height: NOISE_SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &noise_bytes,
        );
        let empty = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("shader empty channel"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[0, 0, 0, 0],
        );
        let noise_view = noise.create_view(&Default::default());
        let empty_view = empty.create_view(&Default::default());
        Self {
            bright: post_pipeline("shader bloom bright", "fs_bright", HDR),
            blur: post_pipeline("shader bloom blur", "fs_blur", HDR),
            composite: post_pipeline("shader composite", "fs_composite", FORMAT),
            layout,
            pipeline_layout,
            fullscreen,
            post_layout,
            clamp: sampler(wgpu::AddressMode::ClampToEdge),
            repeat: sampler(wgpu::AddressMode::Repeat),
            _noise: noise,
            noise_view,
            _empty: empty,
            empty_view,
            passes: Mutex::new(HashMap::new()),
        }
    }

    fn pass(
        &self,
        device: &wgpu::Device,
        code: &str,
        inputs: &[String],
    ) -> Result<Arc<wgpu::RenderPipeline>, String> {
        let hash = hash_pass(code, inputs);
        let mut passes = self.passes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bucket) = passes.get(&hash)
            && let Some(entry) = bucket
                .iter()
                .find(|e| e.code == code && e.inputs.as_slice() == inputs)
        {
            return entry.pipeline.clone();
        }
        let (program, _) = zeronium_visual::shader::program(code, inputs);
        let compiled = crate::guarded(device, || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("visual shader"),
                source: wgpu::ShaderSource::Glsl {
                    shader: program.into(),
                    stage: wgpu::naga::ShaderStage::Fragment,
                    defines: &[],
                },
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("visual shader"),
                layout: Some(&self.pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &self.fullscreen,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: HDR,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let result = compiled
            .map(Arc::new)
            .map_err(|error| format!("shader: {error}"));
        let total: usize = passes.values().map(Vec::len).sum();
        if total > 64 {
            passes.clear();
        }
        passes.entry(hash).or_default().push(PassEntry {
            code: code.to_owned(),
            inputs: inputs.to_vec(),
            pipeline: result.clone(),
        });
        result
    }
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn make_post_bind(
    device: &wgpu::Device,
    pipelines: &Pipelines,
    source: &wgpu::TextureView,
    values: &wgpu::Buffer,
    glow: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("shader post"),
        layout: &pipelines.post_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(source),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&pipelines.clamp),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: values.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(glow),
            },
        ],
    })
}

fn post_uniform_buffer(device: &wgpu::Device, label: &str, values: [f32; 4]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: uniform_bytes(&values),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    })
}

impl ShaderState {
    fn new(
        device: &wgpu::Device,
        pipelines: &Pipelines,
        size: (u32, u32),
        buffers: usize,
    ) -> Self {
        let half = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        let buffer_texs: Vec<[wgpu::Texture; 2]> = (0..buffers)
            .map(|_| {
                [
                    texture(device, "shader buffer", size, HDR),
                    texture(device, "shader buffer", size, HDR),
                ]
            })
            .collect();
        let buffer_views: Vec<[wgpu::TextureView; 2]> = buffer_texs
            .iter()
            .map(|pair| {
                [
                    pair[0].create_view(&Default::default()),
                    pair[1].create_view(&Default::default()),
                ]
            })
            .collect();
        let image = texture(device, "shader image", size, HDR);
        let image_view = image.create_view(&Default::default());
        let bloom = [
            texture(device, "shader bloom", half, HDR),
            texture(device, "shader bloom", half, HDR),
        ];
        let bloom_views = [
            bloom[0].create_view(&Default::default()),
            bloom[1].create_view(&Default::default()),
        ];
        let output = texture(device, "shader output", size, FORMAT);
        let output_view = output.create_view(&Default::default());
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shader inputs"),
            size: std::mem::size_of::<ShaderUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let post_zero = post_uniform_buffer(device, "shader post zero", [0.0; 4]);
        let post_step_x =
            post_uniform_buffer(device, "shader post step x", [1.0 / half.0 as f32, 0.0, 0.0, 0.0]);
        let post_step_y =
            post_uniform_buffer(device, "shader post step y", [0.0, 1.0 / half.1 as f32, 0.0, 0.0]);
        let initial_composite = [0.0f32; 4];
        let post_composite = post_uniform_buffer(device, "shader post composite", initial_composite);
        let bright_bind = make_post_bind(
            device,
            pipelines,
            &image_view,
            &post_zero,
            &pipelines.empty_view,
        );
        let blur_x_bind = make_post_bind(
            device,
            pipelines,
            &bloom_views[0],
            &post_step_x,
            &pipelines.empty_view,
        );
        let blur_y_bind = make_post_bind(
            device,
            pipelines,
            &bloom_views[1],
            &post_step_y,
            &pipelines.empty_view,
        );
        let composite_bloom_bind = make_post_bind(
            device,
            pipelines,
            &image_view,
            &post_composite,
            &bloom_views[0],
        );
        let composite_plain_bind = make_post_bind(
            device,
            pipelines,
            &image_view,
            &post_composite,
            &pipelines.empty_view,
        );
        Self {
            size,
            buffers: buffer_texs,
            buffer_views,
            latest: 0,
            image,
            image_view,
            bloom,
            bloom_views,
            output,
            output_view,
            uniform_buffer,
            post_zero,
            post_step_x,
            post_step_y,
            post_composite,
            last_composite: initial_composite.map(f32::to_bits),
            bright_bind,
            blur_x_bind,
            blur_y_bind,
            composite_bloom_bind,
            composite_plain_bind,
            pass_binds: None,
            cached_passes: None,
            staging: None,
            pipeline_cache_hits: 0,
            pipeline_cache_misses: 0,
        }
    }

    fn resize(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        size: (u32, u32),
        buffers: usize,
    ) {
        let half = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        self.size = size;
        self.latest = 0;
        self.buffers = (0..buffers)
            .map(|_| {
                [
                    texture(device, "shader buffer", size, HDR),
                    texture(device, "shader buffer", size, HDR),
                ]
            })
            .collect();
        self.buffer_views = self
            .buffers
            .iter()
            .map(|pair| {
                [
                    pair[0].create_view(&Default::default()),
                    pair[1].create_view(&Default::default()),
                ]
            })
            .collect();
        self.image = texture(device, "shader image", size, HDR);
        self.image_view = self.image.create_view(&Default::default());
        self.bloom = [
            texture(device, "shader bloom", half, HDR),
            texture(device, "shader bloom", half, HDR),
        ];
        self.bloom_views = [
            self.bloom[0].create_view(&Default::default()),
            self.bloom[1].create_view(&Default::default()),
        ];
        self.output = texture(device, "shader output", size, FORMAT);
        self.output_view = self.output.create_view(&Default::default());
        queue.write_buffer(
            &self.post_step_x,
            0,
            uniform_bytes(&[1.0 / half.0 as f32, 0.0, 0.0, 0.0]),
        );
        queue.write_buffer(
            &self.post_step_y,
            0,
            uniform_bytes(&[0.0, 1.0 / half.1 as f32, 0.0, 0.0]),
        );
        self.bright_bind = make_post_bind(
            device,
            pipelines,
            &self.image_view,
            &self.post_zero,
            &pipelines.empty_view,
        );
        self.blur_x_bind = make_post_bind(
            device,
            pipelines,
            &self.bloom_views[0],
            &self.post_step_x,
            &pipelines.empty_view,
        );
        self.blur_y_bind = make_post_bind(
            device,
            pipelines,
            &self.bloom_views[1],
            &self.post_step_y,
            &pipelines.empty_view,
        );
        self.composite_bloom_bind = make_post_bind(
            device,
            pipelines,
            &self.image_view,
            &self.post_composite,
            &self.bloom_views[0],
        );
        self.composite_plain_bind = make_post_bind(
            device,
            pipelines,
            &self.image_view,
            &self.post_composite,
            &pipelines.empty_view,
        );
        self.pass_binds = None;
    }

    fn ensure_pass_binds(
        &mut self,
        gpu: &crate::Gpu,
        pipelines: &Pipelines,
        textures: &[zeronium_visual::TextureData],
    ) {
        let hit = self.pass_binds.as_ref().is_some_and(|cached| {
            (0..MAX_TEXTURES).all(|i| cached.tex_keys[i].matches(textures.get(i)))
        });
        if hit {
            return;
        }
        let device = &gpu.device;
        let images: [wgpu::TextureView; MAX_TEXTURES] = std::array::from_fn(|i| {
            textures
                .get(i)
                .and_then(|data| {
                    gpu.textures
                        .get(device, &gpu.queue, data, crate::textures::Space::Raw)
                        .ok()
                })
                .map_or_else(|| pipelines.empty_view.clone(), |loaded| loaded.view)
        });
        let tex_keys = std::array::from_fn(|i| CachedTexKey::from_data(textures.get(i)));
        let buffers = self.buffer_views.len();
        let build_for_write = |write: usize| -> Vec<wgpu::BindGroup> {
            let read = 1 - write;
            (0..=buffers)
                .map(|pass| {
                    let ch = |j: usize| -> &wgpu::TextureView {
                        if j >= buffers {
                            &pipelines.empty_view
                        } else {
                            let frame = if j < pass { write } else { read };
                            &self.buffer_views[j][frame]
                        }
                    };
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("shader inputs"),
                        layout: &pipelines.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.uniform_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(ch(0)),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(ch(1)),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(ch(2)),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::TextureView(ch(3)),
                            },
                            wgpu::BindGroupEntry {
                                binding: 5,
                                resource: wgpu::BindingResource::TextureView(&pipelines.noise_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 6,
                                resource: wgpu::BindingResource::Sampler(&pipelines.clamp),
                            },
                            wgpu::BindGroupEntry {
                                binding: 7,
                                resource: wgpu::BindingResource::Sampler(&pipelines.repeat),
                            },
                            wgpu::BindGroupEntry {
                                binding: 8,
                                resource: wgpu::BindingResource::TextureView(&images[0]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 9,
                                resource: wgpu::BindingResource::TextureView(&images[1]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 10,
                                resource: wgpu::BindingResource::TextureView(&images[2]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 11,
                                resource: wgpu::BindingResource::TextureView(&images[3]),
                            },
                        ],
                    })
                })
                .collect()
        };
        self.pass_binds = Some(CachedPassBinds {
            tex_keys,
            binds: [build_for_write(0), build_for_write(1)],
        });
    }
}

pub fn render_shader(
    spec: &ShaderSpec,
    uniforms: &ShaderUniforms,
    width: u32,
    height: u32,
    state: &mut Option<ShaderState>,
) -> Result<Frame, String> {
    render_shader_format(spec, uniforms, width, height, PixelFormat::Bgra, state)
}

pub fn render_shader_format(
    spec: &ShaderSpec,
    uniforms: &ShaderUniforms,
    width: u32,
    height: u32,
    format: PixelFormat,
    state: &mut Option<ShaderState>,
) -> Result<Frame, String> {
    let gpu = gpu().ok_or_else(|| {
        format!(
            "this device has no GPU for shaders ({})",
            crate::unavailable_reason().unwrap_or_default()
        )
    })?;
    let width = width.clamp(1, 8192);
    let height = height.clamp(1, 8192);
    let buffers = spec.buffers.len().min(MAX_BUFFERS);
    let buffers_slice = &spec.buffers[..buffers];
    let inputs_slice = &spec.inputs[..spec.inputs.len().min(MAX_INPUTS)];
    let device = &gpu.device;
    let pipelines = gpu
        .shaders
        .get_or_init(|| Pipelines::new(device, &gpu.queue));

    let cached_hit = state
        .as_ref()
        .and_then(|s| s.cached_passes.as_ref())
        .is_some_and(|c| c.matches(spec.image, buffers_slice, inputs_slice));
    let compiled = if cached_hit {
        None
    } else {
        let mut resolved = Vec::with_capacity(buffers + 1);
        for code in buffers_slice
            .iter()
            .map(String::as_str)
            .chain([spec.image])
        {
            resolved.push(pipelines.pass(device, code, inputs_slice)?);
        }
        Some(CachedShaderPasses {
            image: spec.image.to_owned(),
            buffers: buffers_slice.to_vec(),
            inputs: inputs_slice.to_vec(),
            pipelines: resolved,
        })
    };

    match state {
        Some(existing) => {
            if existing.size != (width, height) || existing.buffers.len() != buffers {
                existing.resize(device, &gpu.queue, pipelines, (width, height), buffers);
            }
        }
        None => {
            *state = Some(ShaderState::new(device, pipelines, (width, height), buffers));
        }
    }
    let state = state.as_mut().expect("just made");
    if let Some(fresh_passes) = compiled {
        state.cached_passes = Some(fresh_passes);
        state.pipeline_cache_misses += 1;
    } else {
        state.pipeline_cache_hits += 1;
    }
    state.ensure_pass_binds(gpu, pipelines, spec.textures);

    let write = 1 - state.latest;
    let mut uniforms = *uniforms;
    for channel in &mut uniforms.channels {
        *channel = [width as f32, height as f32, 1.0, 0.0];
    }
    gpu.queue
        .write_buffer(&state.uniform_buffer, 0, uniforms.as_bytes());

    let mode = match spec.blend {
        Blend::Alpha => 0.0,
        Blend::Light => 1.0,
        Blend::Opaque => 2.0,
    };
    let composite_values = [spec.bloom, mode, format.shader_mode(), 0.0];
    let composite_bits = composite_values.map(f32::to_bits);
    if state.last_composite != composite_bits {
        gpu.queue.write_buffer(
            &state.post_composite,
            0,
            uniform_bytes(&composite_values),
        );
        state.last_composite = composite_bits;
    }

    let programs = &state
        .cached_passes
        .as_ref()
        .expect("cached above")
        .pipelines;
    let pass_binds = &state.pass_binds.as_ref().expect("bound above").binds[write];

    let mut encoder = device.create_command_encoder(&Default::default());
    for (pass, (pipeline, bind)) in programs.iter().zip(pass_binds.iter()).enumerate() {
        let target = if pass < buffers {
            &state.buffer_views[pass][write]
        } else {
            &state.image_view
        };
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shader pass"),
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
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, bind, &[]);
        rp.draw(0..3, 0..1);
    }

    let fullscreen = |encoder: &mut wgpu::CommandEncoder,
                      target: &wgpu::TextureView,
                      pipeline: &wgpu::RenderPipeline,
                      bind: &wgpu::BindGroup| {
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shader post"),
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
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, bind, &[]);
        rp.draw(0..3, 0..1);
    };
    if spec.bloom > 0.0 {
        fullscreen(
            &mut encoder,
            &state.bloom_views[0],
            &pipelines.bright,
            &state.bright_bind,
        );
        for _ in 0..3 {
            fullscreen(
                &mut encoder,
                &state.bloom_views[1],
                &pipelines.blur,
                &state.blur_x_bind,
            );
            fullscreen(
                &mut encoder,
                &state.bloom_views[0],
                &pipelines.blur,
                &state.blur_y_bind,
            );
        }
    }
    let composite_bind = if spec.bloom > 0.0 {
        &state.composite_bloom_bind
    } else {
        &state.composite_plain_bind
    };
    fullscreen(
        &mut encoder,
        &state.output_view,
        &pipelines.composite,
        composite_bind,
    );
    let frame = gpu.read_back(encoder, &state.output, format, &mut state.staging);
    state.latest = write;
    Ok(frame)
}

fn uniform_bytes(values: &[f32; 4]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), 16) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec<'a>(image: &'a str, buffers: &'a [String], blend: Blend) -> ShaderSpec<'a> {
        ShaderSpec {
            image,
            buffers,
            inputs: &[],
            blend,
            bloom: 0.0,
            textures: &[],
        }
    }

    fn px(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * frame.width + x) * 4) as usize;
        match frame.format {
            PixelFormat::Bgra | PixelFormat::BgraPremul => [
                frame.pixels[o + 2],
                frame.pixels[o + 1],
                frame.pixels[o],
                frame.pixels[o + 3],
            ],
            PixelFormat::Rgba => [
                frame.pixels[o],
                frame.pixels[o + 1],
                frame.pixels[o + 2],
                frame.pixels[o + 3],
            ],
        }
    }

    #[test]
    fn a_shader_renders_its_gradient_upright_with_time() {
        if !crate::available() {
            return;
        }
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            vec2 uv = fragCoord / iResolution.xy;\n\
            fragColor = vec4(uv.x, uv.y, fract(iTime), 1.0);\n\
        }";
        let mut uniforms = ShaderUniforms {
            resolution: [64.0, 32.0, 1.0, 0.0],
            ..Default::default()
        };
        uniforms.time[0] = 0.5;
        let frame = render_shader(
            &spec(code, &[], Blend::Opaque),
            &uniforms,
            64,
            32,
            &mut None,
        )
        .unwrap();
        assert!(px(&frame, 60, 16)[0] > px(&frame, 4, 16)[0]);
        assert!(px(&frame, 32, 2)[1] > px(&frame, 32, 29)[1]);
        assert!(
            (i32::from(px(&frame, 32, 16)[2]) - 128).abs() < 3,
            "iTime reaches the shader"
        );
    }

    #[test]
    fn image_textures_are_sampled_as_stored() {
        if !crate::available() {
            return;
        }
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            fragColor = texture(iTexture0, fragCoord / iResolution.xy);\n\
        }";
        let textures = [zeronium_visual::TextureData::Rgba {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 0, 128, 255].into(),
        }];
        let spec = ShaderSpec {
            textures: &textures,
            ..spec(code, &[], Blend::Opaque)
        };
        let uniforms = ShaderUniforms {
            resolution: [64.0, 16.0, 1.0, 0.0],
            ..Default::default()
        };
        let frame = render_shader(&spec, &uniforms, 64, 16, &mut None).unwrap();
        let left = px(&frame, 16, 8);
        assert!(left[0] > 245 && left[2] < 8, "{left:?}");
        let right = px(&frame, 48, 8);
        assert!(
            right[0] < 8 && (i32::from(right[2]) - 128).abs() < 6,
            "{right:?}"
        );
    }

    #[test]
    fn image_textures_show_upright_as_on_shadertoy() {
        if !crate::available() {
            return;
        }
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            fragColor = texture(iTexture0, fragCoord / iResolution.xy);\n\
        }";
        let textures = [zeronium_visual::TextureData::Rgba {
            width: 1,
            height: 2,
            pixels: vec![255, 0, 0, 255, 0, 0, 255, 255].into(),
        }];
        let spec = ShaderSpec {
            textures: &textures,
            ..spec(code, &[], Blend::Opaque)
        };
        let uniforms = ShaderUniforms {
            resolution: [16.0, 64.0, 1.0, 0.0],
            ..Default::default()
        };
        let frame = render_shader(&spec, &uniforms, 16, 64, &mut None).unwrap();
        let (top, bottom) = (px(&frame, 8, 16), px(&frame, 8, 48));
        assert!(top[0] > 245 && top[2] < 8, "{top:?}");
        assert!(bottom[2] > 245 && bottom[0] < 8, "{bottom:?}");
    }

    #[test]
    fn light_blend_makes_black_clear_and_light_opaque() {
        if !crate::available() {
            return;
        }
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            float d = length(fragCoord - iResolution.xy * 0.5);\n\
            fragColor = vec4(vec3(d < 8.0 ? 1.0 : 0.0), 1.0);\n\
        }";
        let uniforms = ShaderUniforms {
            resolution: [48.0, 48.0, 1.0, 0.0],
            ..Default::default()
        };
        let frame =
            render_shader(&spec(code, &[], Blend::Light), &uniforms, 48, 48, &mut None).unwrap();
        assert_eq!(px(&frame, 2, 2)[3], 0, "black is see-through");
        assert_eq!(px(&frame, 24, 24)[3], 255, "light is solid");
    }

    #[test]
    fn light_fades_out_toward_the_edges_unless_opaque() {
        if !crate::available() {
            return;
        }
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            fragColor = vec4(1.0);\n\
        }";
        let uniforms = ShaderUniforms {
            resolution: [200.0, 100.0, 1.0, 0.0],
            ..Default::default()
        };
        let render =
            |blend| render_shader(&spec(code, &[], blend), &uniforms, 200, 100, &mut None).unwrap();
        let light = render(Blend::Light);
        let row: Vec<u8> = (0..20).map(|x| px(&light, x, 50)[3]).collect();
        assert!(row[0] < 3, "{row:?}");
        assert_eq!(row[16], 255, "{row:?}");
        assert!(row.windows(2).all(|w| w[0] <= w[1]), "{row:?}");
        assert!(px(&light, 100, 0)[3] < 3, "the top fades too");
        assert!(px(&light, 199, 99)[3] < 3, "and the corners");
        let opaque = render(Blend::Opaque);
        assert_eq!(px(&opaque, 0, 0)[3], 255, "an opaque shader keeps its box");
    }

    #[test]
    fn a_buffer_reads_its_own_previous_frame() {
        if !crate::available() {
            return;
        }
        let buffer = vec![
            "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            vec4 last = texture(iChannel0, fragCoord / iResolution.xy);\n\
            fragColor = vec4(last.r + 0.25, 0.0, 0.0, 1.0);\n\
        }"
            .to_owned(),
        ];
        let image = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            fragColor = vec4(texture(iChannel0, fragCoord / iResolution.xy).r, 0.0, 0.0, 1.0);\n\
        }";
        let uniforms = ShaderUniforms {
            resolution: [16.0, 16.0, 1.0, 0.0],
            ..Default::default()
        };
        let mut state = None;
        let mut reds = Vec::new();
        for _ in 0..3 {
            let frame = render_shader(
                &spec(image, &buffer, Blend::Opaque),
                &uniforms,
                16,
                16,
                &mut state,
            )
            .unwrap();
            reds.push(px(&frame, 8, 8)[0]);
        }
        assert!(
            reds[0] < reds[1] && reds[1] < reds[2],
            "accumulates: {reds:?}"
        );
        assert!(
            (i32::from(reds[2]) - 191).abs() < 4,
            "0.75 after three frames: {reds:?}"
        );
    }

    #[test]
    fn a_raymarched_mandelbulb_compiles_and_draws() {
        if !crate::available() {
            return;
        }
        let code = include_str!("../tests/mandelbulb.glsl");
        zeronium_visual::shader::validate(code, &[]).unwrap();
        let uniforms = ShaderUniforms {
            resolution: [96.0, 96.0, 1.0, 0.0],
            camera: [0.6, 0.3, 1.0, 0.0],
            ..Default::default()
        };
        let frame =
            render_shader(&spec(code, &[], Blend::Alpha), &uniforms, 96, 96, &mut None).unwrap();
        let lit = frame.pixels.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(lit > 96 * 96 / 10, "the fractal covers the middle: {lit}");
        assert!(lit < 96 * 96, "and the sky stays clear");
    }

    #[test]
    fn pixel_formats_match_across_opaque_translucent_and_transparent_pixels() {
        if !crate::available() {
            return;
        }
        // Left third: opaque red-orange; middle third: translucent green-blue; right third: clear.
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            vec2 uv = fragCoord / iResolution.xy;\n\
            if (uv.x < 0.33) {\n\
                fragColor = vec4(0.9, 0.3, 0.1, 1.0);\n\
            } else if (uv.x < 0.66) {\n\
                fragColor = vec4(0.2, 0.8, 0.6, 0.5);\n\
            } else {\n\
                fragColor = vec4(0.9, 0.5, 0.2, 0.0);\n\
            }\n\
        }";
        // Use a non-64-multiple width (67) as well as a 64-multiple width (64) to exercise both
        // padded and unpadded readback paths.
        for width in [64u32, 67u32] {
            let height = 32u32;
            let uniforms = ShaderUniforms {
                resolution: [width as f32, height as f32, 1.0, 0.0],
                ..Default::default()
            };
            let s = spec(code, &[], Blend::Alpha);
            let mut state = None;
            let rgba = render_shader_format(&s, &uniforms, width, height, PixelFormat::Rgba, &mut state).unwrap();
            let bgra = render_shader_format(&s, &uniforms, width, height, PixelFormat::Bgra, &mut state).unwrap();
            let premul = render_shader_format(&s, &uniforms, width, height, PixelFormat::BgraPremul, &mut state).unwrap();

            // Check that RGBA has true red > blue in the opaque left band (no double-swizzle bug!).
            let sample_opaque = (16 * width + width / 6) as usize * 4;
            assert!(rgba.pixels[sample_opaque] > 200, "R channel high in RGBA");
            assert!(rgba.pixels[sample_opaque + 2] < 40, "B channel low in RGBA");
            assert_eq!(rgba.pixels[sample_opaque + 3], 255);

            let mut saw_opaque = false;
            let mut saw_translucent = false;
            let mut saw_transparent = false;
            for ((r, b), p) in rgba
                .pixels
                .chunks_exact(4)
                .zip(bgra.pixels.chunks_exact(4))
                .zip(premul.pixels.chunks_exact(4))
            {
                // Straight RGBA vs straight BGRA must be exact channel swap.
                assert_eq!([r[2], r[1], r[0], r[3]], [b[0], b[1], b[2], b[3]]);
                // Premultiplied BGRA must satisfy c <= a and match CPU premultiply within ±1 LSB.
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
                } else if r[3] > 20 && r[3] < 235 {
                    saw_translucent = true;
                } else if r[3] == 0 {
                    saw_transparent = true;
                }
            }
            assert!(saw_opaque && saw_translucent && saw_transparent);
        }
    }

    #[test]
    fn shader_pipeline_cache_hits_across_animated_uniforms_without_recompiling() {
        if !crate::available() {
            return;
        }
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            // unique marker for cache test: 9f41b2c7\n\
            fragColor = vec4(fract(iTime), speed, 0.25, 1.0);\n\
        }";
        let inputs = vec!["speed".to_owned()];
        let s = ShaderSpec {
            image: code,
            buffers: &[],
            inputs: &inputs,
            blend: Blend::Opaque,
            bloom: 0.0,
            textures: &[],
        };
        let mut uniforms = ShaderUniforms {
            resolution: [32.0, 32.0, 1.0, 0.0],
            ..Default::default()
        };
        uniforms.inputs[0][0] = 0.5;
        let mut state = None;
        let f0 = render_shader(&s, &uniforms, 32, 32, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().pipeline_cache_misses(), 1);
        assert_eq!(state.as_ref().unwrap().pipeline_cache_hits(), 0);
        let first_pipeline = state
            .as_ref()
            .unwrap()
            .cached_passes
            .as_ref()
            .unwrap()
            .pipelines[0]
            .clone();

        // Animate time and uniform inputs — must hit ShaderState cache without recompiling.
        uniforms.time[0] = 0.5;
        uniforms.inputs[0][0] = 0.9;
        let f1 = render_shader(&s, &uniforms, 32, 32, &mut state).unwrap();
        uniforms.time[0] = 0.75;
        let f2 = render_shader(&s, &uniforms, 32, 32, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().pipeline_cache_misses(), 1);
        assert_eq!(state.as_ref().unwrap().pipeline_cache_hits(), 2);
        assert!(Arc::ptr_eq(
            &first_pipeline,
            &state
                .as_ref()
                .unwrap()
                .cached_passes
                .as_ref()
                .unwrap()
                .pipelines[0]
        ));
        // Verify animated uniforms actually reached the GPU via reused uniform buffer.
        assert_ne!(px(&f0, 16, 16), px(&f1, 16, 16));
        assert_ne!(px(&f1, 16, 16), px(&f2, 16, 16));

        // Fresh ShaderState with the same shader must hit the global cache and return the
        // exact same Arc<RenderPipeline> without formatting or recompiling GLSL.
        let mut fresh = None;
        render_shader(&s, &uniforms, 32, 32, &mut fresh).unwrap();
        assert_eq!(fresh.as_ref().unwrap().pipeline_cache_misses(), 1);
        assert_eq!(fresh.as_ref().unwrap().pipeline_cache_hits(), 0);
        assert!(Arc::ptr_eq(
            &first_pipeline,
            &fresh
                .as_ref()
                .unwrap()
                .cached_passes
                .as_ref()
                .unwrap()
                .pipelines[0]
        ));

        // Changing inputs or shader source must invalidate ShaderState cache and compile a new pipeline.
        let other_inputs = vec!["rate".to_owned()];
        let other_code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            // unique marker for cache test: 9f41b2c7-alt\n\
            fragColor = vec4(fract(iTime), rate, 0.75, 1.0);\n\
        }";
        let s2 = ShaderSpec {
            image: other_code,
            buffers: &[],
            inputs: &other_inputs,
            blend: Blend::Opaque,
            bloom: 0.0,
            textures: &[],
        };
        render_shader(&s2, &uniforms, 32, 32, &mut state).unwrap();
        assert_eq!(state.as_ref().unwrap().pipeline_cache_misses(), 2);
        assert_eq!(state.as_ref().unwrap().pipeline_cache_hits(), 2);
        assert!(!Arc::ptr_eq(
            &first_pipeline,
            &state
                .as_ref()
                .unwrap()
                .cached_passes
                .as_ref()
                .unwrap()
                .pipelines[0]
        ));
    }
}
