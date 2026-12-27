//! Custom `wgpu` WGSL shader widgets & real GPU backdrop Liquid Glass (`Iced 0.14`):
//! 1. `AmbientBackground` (`ambient_oklab.wgsl`): 16-point OKLab Gaussian RBF ambient drift.
//! 2. `LiquidGlassWidget` / `LiquidGlassPill` (`liquid_glass_blur.wgsl` + `liquid_glass.wgsl`):
//!    live framebuffer capture + 2-pass Gaussian blur + verbatim KMP `LIQUID_GLASS_SKSL`
//!    RGB chromatic refraction + directional specular highlight + interactive jelly bounce physics.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget, graphics::futures::MaybeSend, mouse};
use iced::widget::shader::{self, Pipeline, Primitive, Viewport};
use iced::{Color, Element, Event, Length, Point, Rectangle, Size, Transformation, wgpu};
use rl_core::color::ambient_seeds;

pub const AMBIENT_OKLAB_WGSL: &str = include_str!("shaders/ambient_oklab.wgsl");
pub const RECAP_COSMIC_WGSL: &str = include_str!("shaders/recap_cosmic.wgsl");
pub const LIQUID_GLASS_WGSL: &str = include_str!("shaders/liquid_glass.wgsl");
pub const LIQUID_GLASS_BLUR_WGSL: &str = include_str!("shaders/liquid_glass_blur.wgsl");

const MAX_GLASS_SLOTS: usize = 256;
const UNIFORM_STRIDE: u64 = 256;
const MAX_AMBIENT_SLOTS: usize = 8;
const AMBIENT_UNIFORM_STRIDE: u64 = 768;
const MAX_COSMIC_SLOTS: usize = 32;
const COSMIC_UNIFORM_STRIDE: u64 = 256;

static NEXT_GLASS_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_AMBIENT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_COSMIC_ID: AtomicU64 = AtomicU64::new(1);
static LIQUID_GLASS_BACKDROP_EPOCH: AtomicU64 = AtomicU64::new(1);
/// No-op compatibility hook: Layer-1 Liquid Glass always captures live on Android for zero scroll lag.
pub fn notify_touch_scroll_activity() {}

/// Invalidates reused Liquid Glass backdrop captures whenever content behind glass moves/changes.
pub fn invalidate_liquid_glass_backdrop() {
    LIQUID_GLASS_BACKDROP_EPOCH.fetch_add(1, Ordering::AcqRel);
}

// ---------------------------------------------------------------------------
// 1. Ambient OKLab Shader (1/4-res offscreen RBF + full-res dithered composite)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct AmbientUniforms {
    pub resolution_time_spread: [f32; 4],
    pub dim_pad: [f32; 4],
    pub origin_size: [f32; 4],
    pub colors: [[f32; 4]; 16],
    pub seeds: [[f32; 4]; 16],
}

impl AmbientUniforms {
    pub fn from_palette(
        width: f32,
        height: f32,
        time_secs: f32,
        spread: f32,
        dim: f32,
        palette_64: &[f32; 64],
    ) -> Self {
        Self::from_palette_styled(width, height, time_secs, spread, dim, 0.0, 1.0, palette_64)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_palette_styled(
        width: f32,
        height: f32,
        time_secs: f32,
        spread: f32,
        dim: f32,
        corner_radius: f32,
        alpha: f32,
        palette_64: &[f32; 64],
    ) -> Self {
        let seeds_raw = ambient_seeds();
        let mut colors = [[0.0_f32; 4]; 16];
        let mut seeds = [[0.0_f32; 4]; 16];
        for i in 0..16 {
            let base = i * 4;
            colors[i] = [
                palette_64[base],
                palette_64[base + 1],
                palette_64[base + 2],
                palette_64[base + 3],
            ];
            let sx = seeds_raw[base];
            let sy = seeds_raw[base + 1];
            let sz = seeds_raw[base + 2];
            let sw = seeds_raw[base + 3];
            let px =
                sx + 0.17 * (time_secs * (0.10 + 0.05 * sz) + sw * std::f32::consts::TAU).sin();
            let py =
                sy + 0.17 * (time_secs * (0.08 + 0.05 * sw) + sz * std::f32::consts::TAU).cos();
            let chroma_i = colors[i][1].hypot(colors[i][2]);
            seeds[i] = [px, py, chroma_i, 0.0];
        }
        Self {
            resolution_time_spread: [width.max(1.0), height.max(1.0), time_secs, spread],
            dim_pad: [dim, 0.0, corner_radius, alpha.clamp(0.0, 1.0)],
            origin_size: [0.0, 0.0, width.max(1.0), height.max(1.0)],
            colors,
            seeds,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AmbientBackground {
    pub time_secs: f32,
    pub spread: f32,
    pub dim: f32,
    pub corner_radius: f32,
    pub alpha: f32,
    pub palette: [f32; 64],
}

#[derive(Debug, Clone)]
pub struct AmbientPrimitive {
    id: u64,
    uniforms: AmbientUniforms,
}

#[derive(Debug, Clone, Copy)]
struct AmbientSlotMeta {
    slot_idx: u32,
    off_w: u32,
    off_h: u32,
    needs_offscreen: bool,
    is_opaque: bool,
}

struct AmbientOffscreenTarget {
    width: u32,
    height: u32,
    _tex: wgpu::Texture,
    view: wgpu::TextureView,
    composite_bind_group: wgpu::BindGroup,
    last_time_secs: f32,
    last_aspect_q: i32,
    last_spread_bits: u32,
    last_dim_bits: u32,
    last_colors_hash: u64,
    has_valid_frame: bool,
}

pub struct AmbientPipeline {
    offscreen_pipeline: wgpu::RenderPipeline,
    offscreen_bind_group: wgpu::BindGroup,
    composite_pipeline: wgpu::RenderPipeline,
    opaque_composite_pipeline: wgpu::RenderPipeline,
    composite_bind_group_layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    sampler: wgpu::Sampler,
    is_srgb: bool,
    offscreen_format: wgpu::TextureFormat,
    slot_targets: Vec<AmbientOffscreenTarget>,
    next_slot: u32,
    slots: HashMap<u64, AmbientSlotMeta>,
}

fn hash_ambient_colors(colors: &[[f32; 4]; 16]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytemuck::cast_slice::<[f32; 4], u8>(colors) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl AmbientPipeline {
    fn create_slot_target(
        &self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> AmbientOffscreenTarget {
        let w = width.max(1);
        let h = height.max(1);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rl_ui.ambient_oklab.offscreen_tex"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.offscreen_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform_size = std::num::NonZeroU64::new(
            u64::try_from(std::mem::size_of::<AmbientUniforms>()).unwrap_or(560),
        );
        let composite_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rl_ui.ambient_oklab.composite_bind_group"),
            layout: &self.composite_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniform_buffer,
                        offset: 0,
                        size: uniform_size,
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        AmbientOffscreenTarget {
            width: w,
            height: h,
            _tex: tex,
            view,
            composite_bind_group,
            last_time_secs: 0.0,
            last_aspect_q: 0,
            last_spread_bits: 0,
            last_dim_bits: 0,
            last_colors_hash: 0,
            has_valid_frame: false,
        }
    }
}

impl Pipeline for AmbientPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let is_srgb = format.is_srgb();
        let offscreen_format = if is_srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rl_ui.ambient_oklab.shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(AMBIENT_OKLAB_WGSL)),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rl_ui.ambient_oklab.sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let uniform_min_size = std::num::NonZeroU64::new(
            u64::try_from(std::mem::size_of::<AmbientUniforms>()).unwrap_or(560),
        );

        let offscreen_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rl_ui.ambient_oklab.offscreen_layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: uniform_min_size,
                    },
                    count: None,
                }],
            });

        let composite_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rl_ui.ambient_oklab.composite_layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: uniform_min_size,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rl_ui.ambient_oklab.uniforms"),
            size: AMBIENT_UNIFORM_STRIDE * (MAX_AMBIENT_SLOTS as u64),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let offscreen_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rl_ui.ambient_oklab.offscreen_bind_group"),
            layout: &offscreen_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: uniform_min_size,
                }),
            }],
        });

        let offscreen_pipe_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("rl_ui.ambient_oklab.offscreen_pipeline_layout"),
                bind_group_layouts: &[&offscreen_bind_group_layout],
                push_constant_ranges: &[],
            });
        let offscreen_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rl_ui.ambient_oklab.offscreen_pipeline"),
            layout: Some(&offscreen_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_offscreen"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: offscreen_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let composite_pipe_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("rl_ui.ambient_oklab.composite_pipeline_layout"),
                bind_group_layouts: &[&composite_bind_group_layout],
                push_constant_ranges: &[],
            });
        let composite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rl_ui.ambient_oklab.composite_pipeline"),
            layout: Some(&composite_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_composite"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let opaque_composite_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("rl_ui.ambient_oklab.opaque_composite_pipeline"),
                layout: Some(&composite_pipe_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_composite"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            });

        Self {
            offscreen_pipeline,
            offscreen_bind_group,
            composite_pipeline,
            opaque_composite_pipeline,
            composite_bind_group_layout,
            uniform_buffer,
            sampler,
            is_srgb,
            offscreen_format,
            slot_targets: Vec::new(),
            next_slot: 0,
            slots: HashMap::new(),
        }
    }

    fn trim(&mut self) {
        self.next_slot = 0;
        self.slots.clear();
    }
}

fn ambient_offscreen_dimensions_for(
    bw: f32,
    bh: f32,
    is_android: bool,
    is_linux: bool,
    android_tier: rl_platform::android_os::AndroidGraphicsTier,
) -> (u32, u32) {
    use rl_platform::android_os::AndroidGraphicsTier;
    if is_android {
        match android_tier {
            AndroidGraphicsTier::Low => (
                ((bw * 0.10).round() as u32).clamp(72, 160),
                ((bh * 0.10).round() as u32).clamp(48, 96),
            ),
            AndroidGraphicsTier::Medium => (
                ((bw * 0.13).round() as u32).clamp(96, 208),
                ((bh * 0.13).round() as u32).clamp(56, 120),
            ),
            AndroidGraphicsTier::High => (
                ((bw * 0.16).round() as u32).clamp(112, 256),
                ((bh * 0.16).round() as u32).clamp(64, 144),
            ),
        }
    } else if is_linux {
        (
            ((bw * 0.12).round() as u32).clamp(96, 192),
            ((bh * 0.12).round() as u32).clamp(54, 108),
        )
    } else {
        (
            ((bw * 0.16).round() as u32).clamp(112, 256),
            ((bh * 0.16).round() as u32).clamp(64, 144),
        )
    }
}

fn ambient_offscreen_cadence_for(
    high_res: bool,
    is_android: bool,
    is_linux: bool,
    android_tier: rl_platform::android_os::AndroidGraphicsTier,
) -> f32 {
    use rl_platform::android_os::AndroidGraphicsTier;
    if is_android {
        match android_tier {
            AndroidGraphicsTier::Low => 0.160,
            AndroidGraphicsTier::Medium => 0.066,
            AndroidGraphicsTier::High => {
                if high_res {
                    0.045
                } else {
                    0.032
                }
            }
        }
    } else if is_linux {
        if high_res { 0.180 } else { 0.120 }
    } else if high_res {
        0.140
    } else {
        0.080
    }
}

impl Primitive for AmbientPrimitive {
    type Pipeline = AmbientPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        if self.uniforms.dim_pad[3] <= 0.001 {
            return;
        }
        let slot_idx = pipeline.next_slot.min((MAX_AMBIENT_SLOTS - 1) as u32);
        if (pipeline.next_slot as usize) + 1 < MAX_AMBIENT_SLOTS {
            pipeline.next_slot += 1;
        }

        let dpx = viewport.scale_factor().max(1.0);
        let bx = bounds.x * dpx;
        let by = bounds.y * dpx;
        let bw = (bounds.width * dpx).max(1.0);
        let bh = (bounds.height * dpx).max(1.0);
        let (off_w, off_h) = ambient_offscreen_dimensions_for(
            bw,
            bh,
            cfg!(target_os = "android"),
            cfg!(target_os = "linux"),
            rl_platform::android_os::graphics_tier(),
        );

        let mut uniforms = self.uniforms;
        uniforms.resolution_time_spread[0] = bw;
        uniforms.resolution_time_spread[1] = bh;
        uniforms.dim_pad[1] = if pipeline.is_srgb { 1.0 } else { 0.0 };
        uniforms.dim_pad[2] *= dpx;
        uniforms.origin_size = [bx, by, bw, bh];

        let uniform_off = u64::from(slot_idx) * AMBIENT_UNIFORM_STRIDE;
        queue.write_buffer(
            &pipeline.uniform_buffer,
            uniform_off,
            bytemuck::bytes_of(&uniforms),
        );

        let idx = slot_idx as usize;
        while pipeline.slot_targets.len() <= idx {
            pipeline
                .slot_targets
                .push(pipeline.create_slot_target(device, off_w, off_h));
        }
        if pipeline.slot_targets[idx].width != off_w || pipeline.slot_targets[idx].height != off_h {
            pipeline.slot_targets[idx] = pipeline.create_slot_target(device, off_w, off_h);
        }

        let time_secs = uniforms.resolution_time_spread[2];
        let aspect_q = ((bw / bh.max(1.0)) * 1000.0).round() as i32;
        let spread_bits = uniforms.resolution_time_spread[3].to_bits();
        let dim_bits = uniforms.dim_pad[0].to_bits();
        let colors_hash = hash_ambient_colors(&uniforms.colors);
        let high_res = (bw * bh) >= 2_000_000.0;
        let offscreen_cadence = ambient_offscreen_cadence_for(
            high_res,
            cfg!(target_os = "android"),
            cfg!(target_os = "linux"),
            rl_platform::android_os::graphics_tier(),
        );
        let is_opaque = uniforms.dim_pad[2].abs() <= 0.25 && uniforms.dim_pad[3] >= 0.999;
        let st = &mut pipeline.slot_targets[idx];
        let needs_offscreen = !st.has_valid_frame
            || st.last_aspect_q != aspect_q
            || st.last_spread_bits != spread_bits
            || st.last_dim_bits != dim_bits
            || st.last_colors_hash != colors_hash
            || (time_secs - st.last_time_secs).abs() >= offscreen_cadence;
        if needs_offscreen {
            st.last_time_secs = time_secs;
            st.last_aspect_q = aspect_q;
            st.last_spread_bits = spread_bits;
            st.last_dim_bits = dim_bits;
            st.last_colors_hash = colors_hash;
            st.has_valid_frame = true;
        }

        pipeline.slots.insert(
            self.id,
            AmbientSlotMeta {
                slot_idx,
                off_w,
                off_h,
                needs_offscreen,
                is_opaque,
            },
        );
    }

    fn pre_render(&self, pipeline: &Self::Pipeline, encoder: &mut wgpu::CommandEncoder) {
        if self.uniforms.dim_pad[3] <= 0.001 {
            return;
        }
        let Some(meta) = pipeline.slots.get(&self.id).copied() else {
            return;
        };
        if !meta.needs_offscreen {
            return;
        }
        let Some(slot_target) = pipeline.slot_targets.get(meta.slot_idx as usize) else {
            return;
        };
        let dyn_off = meta.slot_idx * (AMBIENT_UNIFORM_STRIDE as u32);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rl_ui.ambient_oklab.offscreen_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &slot_target.view,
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
        });
        pass.set_viewport(0.0, 0.0, meta.off_w as f32, meta.off_h as f32, 0.0, 1.0);
        pass.set_scissor_rect(0, 0, meta.off_w, meta.off_h);
        pass.set_pipeline(&pipeline.offscreen_pipeline);
        pass.set_bind_group(0, &pipeline.offscreen_bind_group, &[dyn_off]);
        pass.draw(0..3, 0..1);
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        if self.uniforms.dim_pad[3] <= 0.001 {
            return true;
        }
        let Some(meta) = pipeline.slots.get(&self.id).copied() else {
            return true;
        };
        let Some(slot_target) = pipeline.slot_targets.get(meta.slot_idx as usize) else {
            return true;
        };
        let dyn_off = meta.slot_idx * (AMBIENT_UNIFORM_STRIDE as u32);
        render_pass.set_pipeline(if meta.is_opaque {
            &pipeline.opaque_composite_pipeline
        } else {
            &pipeline.composite_pipeline
        });
        render_pass.set_bind_group(0, &slot_target.composite_bind_group, &[dyn_off]);
        render_pass.draw(0..3, 0..1);
        true
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip_bounds: &Rectangle<u32>,
    ) {
        let Some(meta) = pipeline.slots.get(&self.id).copied() else {
            return;
        };
        let Some(slot_target) = pipeline.slot_targets.get(meta.slot_idx as usize) else {
            return;
        };
        let tex_size = target.texture().size();
        if tex_size.width == 0 || tex_size.height == 0 {
            return;
        }
        let sc_x = clip_bounds.x.min(tex_size.width);
        let sc_y = clip_bounds.y.min(tex_size.height);
        let sc_w = clip_bounds.width.min(tex_size.width.saturating_sub(sc_x));
        let sc_h = clip_bounds.height.min(tex_size.height.saturating_sub(sc_y));
        if sc_w == 0 || sc_h == 0 {
            return;
        }

        let dyn_off = meta.slot_idx * (AMBIENT_UNIFORM_STRIDE as u32);
        if meta.needs_offscreen {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rl_ui.ambient_oklab.offscreen_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &slot_target.view,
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
            });
            pass.set_viewport(0.0, 0.0, meta.off_w as f32, meta.off_h as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, meta.off_w, meta.off_h);
            pass.set_pipeline(&pipeline.offscreen_pipeline);
            pass.set_bind_group(0, &pipeline.offscreen_bind_group, &[dyn_off]);
            pass.draw(0..3, 0..1);
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rl_ui.ambient_oklab.composite_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_viewport(
            0.0,
            0.0,
            tex_size.width as f32,
            tex_size.height as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(sc_x, sc_y, sc_w, sc_h);
        pass.set_pipeline(if meta.is_opaque {
            &pipeline.opaque_composite_pipeline
        } else {
            &pipeline.composite_pipeline
        });
        pass.set_bind_group(0, &slot_target.composite_bind_group, &[dyn_off]);
        pass.draw(0..3, 0..1);
    }
}

impl<Message> shader::Program<Message> for AmbientBackground {
    type State = ();
    type Primitive = AmbientPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        bounds: Rectangle,
    ) -> Self::Primitive {
        AmbientPrimitive {
            id: NEXT_AMBIENT_ID.fetch_add(1, Ordering::Relaxed),
            uniforms: AmbientUniforms::from_palette_styled(
                bounds.width,
                bounds.height,
                self.time_secs,
                self.spread,
                self.dim,
                self.corner_radius,
                self.alpha,
                &self.palette,
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// 1b. Cosmic Analog Prism Recap Story Shader (Full-res WGSL, fluid 13-slide morph)
// ---------------------------------------------------------------------------

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp_f32(a[0], b[0], t),
        lerp_f32(a[1], b[1], t),
        lerp_f32(a[2], b[2], t),
    ]
}

#[inline]
fn lerp_v4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        lerp_f32(a[0], b[0], t),
        lerp_f32(a[1], b[1], t),
        lerp_f32(a[2], b[2], t),
        lerp_f32(a[3], b[3], t),
    ]
}

#[derive(Debug, Clone, Copy)]
pub struct CosmicStorySlideParams {
    pub bg_top: [f32; 3],
    pub bg_bot: [f32; 3],
    pub rim: [f32; 3],
    pub corona: [f32; 3],
    pub accent: [f32; 3],
    pub horizon_weight: f32,
    pub vortex_weight: f32,
    pub nebula_weight: f32,
    pub prism_rainbow_weight: f32,
    pub grain_strength: f32,
    /// `[center_u, center_v, radius_x_uv, radius_y_uv]`
    pub horizon_geom: [f32; 4],
    /// `[center_u, center_v, angle_rad, s_curve_amp]`
    pub vortex_geom: [f32; 4],
    /// `[dome_shift_x, dome_height_scale, phase, crest_flare_weight]`
    pub nebula_geom: [f32; 4],
    /// `[u, v, size, intensity]`
    pub star1: [f32; 4],
    /// `[u, v, size, intensity]`
    pub star2: [f32; 4],
}

impl CosmicStorySlideParams {
    pub fn primary_color(&self) -> Color {
        Color::from_rgb(
            self.rim[0].clamp(0.0, 1.0),
            self.rim[1].clamp(0.0, 1.0),
            self.rim[2].clamp(0.0, 1.0),
        )
    }

    pub fn accent_color(&self) -> Color {
        Color::from_rgb(
            self.accent[0].clamp(0.0, 1.0),
            self.accent[1].clamp(0.0, 1.0),
            self.accent[2].clamp(0.0, 1.0),
        )
    }

    pub fn mix(a: Self, b: Self, t_raw: f32) -> Self {
        let t = t_raw.clamp(0.0, 1.0);
        Self {
            bg_top: lerp_rgb(a.bg_top, b.bg_top, t),
            bg_bot: lerp_rgb(a.bg_bot, b.bg_bot, t),
            rim: lerp_rgb(a.rim, b.rim, t),
            corona: lerp_rgb(a.corona, b.corona, t),
            accent: lerp_rgb(a.accent, b.accent, t),
            horizon_weight: lerp_f32(a.horizon_weight, b.horizon_weight, t),
            vortex_weight: lerp_f32(a.vortex_weight, b.vortex_weight, t),
            nebula_weight: lerp_f32(a.nebula_weight, b.nebula_weight, t),
            prism_rainbow_weight: lerp_f32(a.prism_rainbow_weight, b.prism_rainbow_weight, t),
            grain_strength: lerp_f32(a.grain_strength, b.grain_strength, t),
            horizon_geom: lerp_v4(a.horizon_geom, b.horizon_geom, t),
            vortex_geom: lerp_v4(a.vortex_geom, b.vortex_geom, t),
            nebula_geom: lerp_v4(a.nebula_geom, b.nebula_geom, t),
            star1: lerp_v4(a.star1, b.star1, t),
            star2: lerp_v4(a.star2, b.star2, t),
        }
    }

    pub fn for_card_theme(theme_idx: usize) -> Self {
        let obs = [0.043, 0.051, 0.071]; // #0B0D12 exact Stitch obsidian-void
        match theme_idx % 4 {
            // 0: Cosmic Prism (Mood C — Cover style)
            0 => Self {
                bg_top: [0.086, 0.133, 0.243],
                bg_bot: obs,
                rim: [0.984, 0.443, 0.522],    // #FB7185 coral
                corona: [0.220, 0.741, 0.973], // #38BDF8 sky
                accent: [0.984, 0.443, 0.522], // #FB7185
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 1.0,
                grain_strength: 0.048,
                horizon_geom: [0.68, 1.16, 0.95, 0.84],
                vortex_geom: [0.50, 0.50, -0.54, 0.12],
                nebula_geom: [0.0, 1.0, 0.0, 1.0],
                star1: [0.80, 0.34, 0.046, 0.95],
                star2: [0.68, 0.48, 0.025, 0.82],
            },
            // 1: Prismatic Vortex (Mood B — Listening Time style)
            1 => Self {
                bg_top: [0.086, 0.098, 0.165],
                bg_bot: obs,
                rim: [0.769, 0.710, 0.992],    // #C4B5FD lavender
                corona: [0.576, 0.773, 0.992], // #93C5FD ice-blue
                accent: [0.992, 0.729, 0.455], // #FDBA74 peach-amber
                horizon_weight: 0.0,
                vortex_weight: 1.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.50, 1.12, 1.00, 0.85],
                vortex_geom: [0.56, 0.50, -0.54, 0.12],
                nebula_geom: [0.0, 1.0, 0.6, 0.0],
                star1: [0.22, 0.22, 0.014, 0.0],
                star2: [0.86, 0.78, 0.014, 0.0],
            },
            // 2: Solar Eclipse (Mood D — Top Songs / Vibe style)
            2 => Self {
                bg_top: [0.118, 0.227, 0.373],
                bg_bot: obs,
                rim: [0.984, 0.573, 0.235],    // #FB923C ember
                corona: [0.376, 0.647, 0.980], // #60A5FA steel-blue
                accent: [0.984, 0.573, 0.235], // #FB923C
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.048,
                horizon_geom: [0.50, 1.074, 1.00, 0.53],
                vortex_geom: [0.50, 0.50, 0.52, 0.12],
                nebula_geom: [0.0, 1.0, 1.2, 1.0],
                star1: [0.16, 0.24, 0.014, 0.20],
                star2: [0.88, 0.26, 0.016, 0.22],
            },
            // 3: Emerald Nebula (Mood A — Music MBTI style)
            _ => Self {
                bg_top: [0.063, 0.157, 0.173],
                bg_bot: obs,
                rim: [0.271, 0.875, 0.643],    // #45DFA4 emerald
                corona: [0.490, 0.827, 0.988], // #7DD3FC sky mist
                accent: [0.271, 0.875, 0.643], // #45DFA4
                horizon_weight: 0.0,
                vortex_weight: 0.0,
                nebula_weight: 1.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.50, 1.12, 1.00, 0.85],
                vortex_geom: [0.52, 0.48, 0.44, 0.12],
                nebula_geom: [0.02, 1.04, 1.9, 0.0],
                star1: [0.80, 0.22, 0.042, 0.92],
                star2: [0.54, 0.17, 0.016, 0.28],
            },
        }
    }

    pub fn for_slide(slide: usize, mbti_code: &str) -> Self {
        let (mbti_rim, mbti_accent) = match mbti_code {
            "INTJ" => ([0.376, 0.647, 0.980], [0.490, 0.827, 0.988]),
            "INTP" => ([0.220, 0.741, 0.973], [0.769, 0.710, 0.992]),
            "ENFP" => ([0.271, 0.875, 0.643], [0.490, 0.827, 0.988]),
            "ENFJ" => ([0.271, 0.875, 0.643], [0.992, 0.729, 0.455]),
            "ENTJ" | "ESTP" => ([0.984, 0.573, 0.235], [0.984, 0.749, 0.141]),
            "ESTJ" => ([0.984, 0.443, 0.522], [0.984, 0.749, 0.141]),
            "ESFJ" | "ESFP" => ([0.984, 0.443, 0.522], [0.992, 0.729, 0.455]),
            "ISFP" => ([0.271, 0.875, 0.643], [0.984, 0.443, 0.522]),
            "ISFJ" => ([0.271, 0.875, 0.643], [0.984, 0.749, 0.141]),
            "ISTJ" => ([0.376, 0.647, 0.980], [0.576, 0.773, 0.992]),
            "ISTP" => ([0.204, 0.827, 0.600], [0.490, 0.827, 0.988]),
            "ENTP" => ([0.271, 0.875, 0.643], [0.984, 0.749, 0.141]),
            _ => ([0.271, 0.875, 0.643], [0.271, 0.875, 0.643]), // #45DFA4 exact Stitch Mood A
        };

        let obs = [0.043, 0.051, 0.071]; // #0B0D12 exact Stitch obsidian-void

        match slide {
            // 01 Cover: Mood C — Planetary Rainbow Prism Horizon + Twin 4-pt Stars
            0 => Self {
                bg_top: [0.086, 0.133, 0.243], // rgba(22,34,62)
                bg_bot: obs,
                rim: [0.984, 0.443, 0.522],    // #FB7185 coral
                corona: [0.220, 0.741, 0.973], // #38BDF8 sky
                accent: [0.984, 0.443, 0.522], // #FB7185 progress active
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 1.0,
                grain_strength: 0.048,
                horizon_geom: [0.72, 1.18, 0.95, 0.88],
                vortex_geom: [0.50, 0.50, -0.54, 0.14],
                nebula_geom: [0.0, 1.0, 0.0, 1.0],
                star1: [0.80, 0.34, 0.046, 0.95],
                star2: [0.68, 0.48, 0.025, 0.82],
            },
            // 02 Listening Time: Mood B — Swirling Prismatic Vortex (Ice-Blue, Lavender, Peach)
            1 => Self {
                bg_top: [0.086, 0.098, 0.165],
                bg_bot: obs,
                rim: [0.769, 0.710, 0.992],    // #C4B5FD lavender
                corona: [0.576, 0.773, 0.992], // #93C5FD ice-blue
                accent: [0.992, 0.729, 0.455], // #FDBA74 peach-amber
                horizon_weight: 0.0,
                vortex_weight: 1.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.50, 1.12, 1.0, 0.85],
                vortex_geom: [0.667, 0.511, -0.54, 0.12],
                nebula_geom: [0.0, 1.0, 0.6, 0.0],
                star1: [0.22, 0.22, 0.014, 0.0],
                star2: [0.86, 0.78, 0.014, 0.0],
            },
            // 03 Top Songs: Mood D — Solar Eclipse Horizon (Burnt Orange & Steel-Blue Corona)
            2 => Self {
                bg_top: [0.118, 0.227, 0.373], // rgba(30,58,95)
                bg_bot: obs,
                rim: [0.984, 0.573, 0.235],    // #FB923C ember
                corona: [0.376, 0.647, 0.980], // #60A5FA steel-blue
                accent: [0.984, 0.573, 0.235], // #FB923C
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.048,
                horizon_geom: [0.50, 1.074, 1.00, 0.53],
                vortex_geom: [0.50, 0.50, 0.52, 0.12],
                nebula_geom: [0.0, 1.0, 1.2, 1.0],
                star1: [0.16, 0.24, 0.014, 0.20],
                star2: [0.88, 0.26, 0.016, 0.22],
            },
            // 04 Top Artists: Mood A — Nebula Emerald & Sky Mist
            3 => Self {
                bg_top: [0.063, 0.157, 0.173], // rgba(16,40,44)
                bg_bot: obs,
                rim: [0.271, 0.875, 0.643],    // #45DFA4 emerald
                corona: [0.490, 0.827, 0.988], // #7DD3FC sky mist
                accent: [0.271, 0.875, 0.643], // #45DFA4
                horizon_weight: 0.0,
                vortex_weight: 0.0,
                nebula_weight: 1.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.50, 1.12, 1.00, 0.85],
                vortex_geom: [0.48, 0.50, -0.46, 0.12],
                nebula_geom: [-0.04, 1.02, 0.8, 0.0],
                star1: [0.24, 0.24, 0.036, 0.88],
                star2: [0.76, 0.18, 0.016, 0.30],
            },
            // 05 Top Albums: Mood B — Swirling Prismatic Vortex (Lavender-Ice-Peach shifted left)
            4 => Self {
                bg_top: [0.098, 0.086, 0.180],
                bg_bot: obs,
                rim: [0.769, 0.710, 0.992],    // #C4B5FD lavender
                corona: [0.576, 0.773, 0.992], // #93C5FD ice-blue
                accent: [0.992, 0.729, 0.455], // #FDBA74 peach-amber
                horizon_weight: 0.0,
                vortex_weight: 1.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.46, 1.12, 0.98, 0.84],
                vortex_geom: [0.38, 0.48, 0.52, -0.12],
                nebula_geom: [0.0, 1.0, 2.0, 0.0],
                star1: [0.84, 0.22, 0.022, 0.0],
                star2: [0.18, 0.78, 0.015, 0.0],
            },
            // 06 Genre Breakdown: Mood C — Rainbow Prism Horizon (Tilted Left)
            5 => Self {
                bg_top: [0.086, 0.133, 0.243],
                bg_bot: obs,
                rim: [0.984, 0.749, 0.141],    // #FBBF24 amber
                corona: [0.220, 0.741, 0.973], // #38BDF8 sky
                accent: [0.220, 0.741, 0.973], // #38BDF8
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.95,
                grain_strength: 0.048,
                horizon_geom: [0.28, 1.08, 0.95, 0.56],
                vortex_geom: [0.56, 0.48, -0.42, 0.12],
                nebula_geom: [0.0, 1.0, 2.6, 0.55],
                star1: [0.76, 0.26, 0.032, 0.72],
                star2: [0.86, 0.38, 0.018, 0.48],
            },
            // 07 Listening Activity: Mood D — Solar Eclipse Horizon (Amber-Gold shifted right)
            6 => Self {
                bg_top: [0.118, 0.180, 0.310],
                bg_bot: obs,
                rim: [0.961, 0.620, 0.043],    // #F59E0B amber
                corona: [0.376, 0.647, 0.980], // #60A5FA steel-blue
                accent: [0.984, 0.573, 0.235], // #FB923C ember
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.048,
                horizon_geom: [0.64, 1.08, 0.98, 0.52],
                vortex_geom: [0.50, 0.52, -0.50, 0.12],
                nebula_geom: [0.0, 1.0, 3.2, 0.88],
                star1: [0.22, 0.26, 0.018, 0.32],
                star2: [0.82, 0.20, 0.016, 0.28],
            },
            // 08 Your Music MBTI: Mood A — Exact Stitch Nebula Emerald & Sky Mist
            7 => Self {
                bg_top: [0.063, 0.157, 0.173], // rgba(16,40,44)
                bg_bot: obs,
                rim: mbti_rim,
                corona: [0.490, 0.827, 0.988], // #7DD3FC sky mist
                accent: mbti_accent,
                horizon_weight: 0.0,
                vortex_weight: 0.0,
                nebula_weight: 1.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.50, 1.12, 1.00, 0.85],
                vortex_geom: [0.52, 0.48, 0.44, 0.12],
                nebula_geom: [0.02, 1.05, 1.9, 0.0],
                star1: [0.81, 0.22, 0.044, 0.96], // exact Stitch top-right 4-pt starburst
                star2: [0.54, 0.17, 0.016, 0.32],
            },
            // 09 Mood Breakdown: Mood C — Centered Rainbow Prism Horizon
            8 => Self {
                bg_top: [0.086, 0.133, 0.243],
                bg_bot: obs,
                rim: [0.204, 0.827, 0.600],    // #34D399 emerald
                corona: [0.220, 0.741, 0.973], // #38BDF8 sky
                accent: [0.984, 0.443, 0.522], // #FB7185 coral active segment
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 1.0,
                grain_strength: 0.048,
                horizon_geom: [0.50, 1.06, 0.95, 0.464],
                vortex_geom: [0.50, 0.48, -0.34, 0.12],
                nebula_geom: [0.0, 1.0, 3.8, 0.0],
                star1: [0.20, 0.24, 0.020, 0.0],
                star2: [0.82, 0.28, 0.018, 0.0],
            },
            // 10 Listening Trends: Mood B — Exact Stitch Swirling Prismatic Vortex
            9 => Self {
                bg_top: [0.086, 0.098, 0.165],
                bg_bot: obs,
                rim: [0.769, 0.710, 0.992],    // #C4B5FD lavender
                corona: [0.576, 0.773, 0.992], // #93C5FD ice-blue
                accent: [0.992, 0.729, 0.455], // #FDBA74 peach-amber
                horizon_weight: 0.0,
                vortex_weight: 1.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.50, 1.12, 1.00, 0.85],
                vortex_geom: [0.50, 0.50, -0.54, -0.12],
                nebula_geom: [0.0, 1.0, 4.4, 0.0],
                star1: [0.50, 0.50, 0.028, 0.65],
                star2: [0.24, 0.78, 0.014, 0.0],
            },
            // 11 Your Vibe: Mood D — Centered Solar Eclipse Horizon
            10 => Self {
                bg_top: [0.118, 0.227, 0.373],
                bg_bot: obs,
                rim: [0.984, 0.573, 0.235],    // #FB923C ember
                corona: [0.376, 0.647, 0.980], // #60A5FA steel-blue
                accent: [0.961, 0.620, 0.043], // #F59E0B amber
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.048,
                horizon_geom: [0.50, 1.074, 1.00, 0.53],
                vortex_geom: [0.50, 0.50, 0.0, 0.12],
                nebula_geom: [0.0, 1.0, 5.0, 1.0],
                star1: [0.18, 0.30, 0.016, 0.24],
                star2: [0.84, 0.28, 0.016, 0.24],
            },
            // 12 Listening Facts: Mood A — Nebula Emerald & Sky Mist (shifted slightly right)
            11 => Self {
                bg_top: [0.063, 0.157, 0.173],
                bg_bot: obs,
                rim: [0.271, 0.875, 0.643],    // #45DFA4 emerald
                corona: [0.490, 0.827, 0.988], // #7DD3FC sky mist
                accent: [0.271, 0.875, 0.643], // #45DFA4
                horizon_weight: 0.0,
                vortex_weight: 0.0,
                nebula_weight: 1.0,
                prism_rainbow_weight: 0.0,
                grain_strength: 0.050,
                horizon_geom: [0.50, 1.12, 1.00, 0.85],
                vortex_geom: [0.50, 0.48, 0.38, 0.12],
                nebula_geom: [0.06, 0.96, 3.1, 0.0],
                star1: [0.22, 0.26, 0.032, 0.78],
                star2: [0.82, 0.24, 0.018, 0.36],
            },
            // 13 Outro: Mood C — Full-Circle Planetary Rainbow Prism Horizon
            _ => Self {
                bg_top: [0.086, 0.133, 0.243],
                bg_bot: obs,
                rim: [0.984, 0.443, 0.522],    // #FB7185 coral
                corona: [0.220, 0.741, 0.973], // #38BDF8 sky
                accent: [0.984, 0.443, 0.522], // #FB7185
                horizon_weight: 1.0,
                vortex_weight: 0.0,
                nebula_weight: 0.0,
                prism_rainbow_weight: 1.0,
                grain_strength: 0.048,
                horizon_geom: [0.50, 1.06, 0.95, 0.48],
                vortex_geom: [0.50, 0.50, -0.50, 0.12],
                nebula_geom: [0.0, 1.0, 0.0, 0.0],
                star1: [0.22, 0.30, 0.024, 0.0],
                star2: [0.78, 0.26, 0.020, 0.0],
            },
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct CosmicStoryUniforms {
    pub origin_size: [f32; 4],
    pub frame_meta: [f32; 4],
    pub bg_top_hw: [f32; 4],
    pub bg_bot_vw: [f32; 4],
    pub rim_nw: [f32; 4],
    pub corona_pw: [f32; 4],
    pub accent_grain: [f32; 4],
    pub horizon_geom: [f32; 4],
    pub vortex_geom: [f32; 4],
    pub nebula_geom: [f32; 4],
    pub star1: [f32; 4],
    pub star2: [f32; 4],
}

impl CosmicStoryUniforms {
    pub fn from_params(
        params: &CosmicStorySlideParams,
        width: f32,
        height: f32,
        time_secs: f32,
        alpha: f32,
    ) -> Self {
        let w = width.max(1.0);
        let h = height.max(1.0);
        Self {
            origin_size: [0.0, 0.0, w, h],
            frame_meta: [time_secs, 0.0, alpha.clamp(0.0, 1.0), w / h],
            bg_top_hw: [
                params.bg_top[0],
                params.bg_top[1],
                params.bg_top[2],
                params.horizon_weight,
            ],
            bg_bot_vw: [
                params.bg_bot[0],
                params.bg_bot[1],
                params.bg_bot[2],
                params.vortex_weight,
            ],
            rim_nw: [
                params.rim[0],
                params.rim[1],
                params.rim[2],
                params.nebula_weight,
            ],
            corona_pw: [
                params.corona[0],
                params.corona[1],
                params.corona[2],
                params.prism_rainbow_weight,
            ],
            accent_grain: [
                params.accent[0],
                params.accent[1],
                params.accent[2],
                params.grain_strength,
            ],
            horizon_geom: params.horizon_geom,
            vortex_geom: params.vortex_geom,
            nebula_geom: params.nebula_geom,
            star1: params.star1,
            star2: params.star2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CosmicStoryBackdrop {
    pub params: CosmicStorySlideParams,
    pub time_secs: f32,
    pub alpha: f32,
}

#[derive(Debug, Clone)]
pub struct CosmicStoryPrimitive {
    id: u64,
    uniforms: CosmicStoryUniforms,
}

pub struct CosmicStoryPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform_buffer: wgpu::Buffer,
    is_srgb: bool,
    next_slot: u32,
    slots: HashMap<u64, u32>,
}

impl Pipeline for CosmicStoryPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let is_srgb = format.is_srgb();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rl_ui.recap_cosmic.shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(RECAP_COSMIC_WGSL)),
        });

        let uniform_min_size = std::num::NonZeroU64::new(
            u64::try_from(std::mem::size_of::<CosmicStoryUniforms>()).unwrap_or(192),
        );

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rl_ui.recap_cosmic.bind_group_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: uniform_min_size,
                },
                count: None,
            }],
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rl_ui.recap_cosmic.uniforms"),
            size: COSMIC_UNIFORM_STRIDE * (MAX_COSMIC_SLOTS as u64),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rl_ui.recap_cosmic.bind_group"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: uniform_min_size,
                }),
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rl_ui.recap_cosmic.pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rl_ui.recap_cosmic.pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        Self {
            pipeline,
            bind_group,
            uniform_buffer,
            is_srgb,
            next_slot: 0,
            slots: HashMap::new(),
        }
    }

    fn trim(&mut self) {
        self.next_slot = 0;
        self.slots.clear();
    }
}

impl Primitive for CosmicStoryPrimitive {
    type Pipeline = CosmicStoryPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        if self.uniforms.frame_meta[2] <= 0.001 {
            return;
        }
        let slot_idx = pipeline.next_slot.min((MAX_COSMIC_SLOTS - 1) as u32);
        if (pipeline.next_slot as usize) + 1 < MAX_COSMIC_SLOTS {
            pipeline.next_slot += 1;
        }
        let dpx = viewport.scale_factor().max(1.0);
        let mut uniforms = self.uniforms;
        uniforms.origin_size = [
            bounds.x * dpx,
            bounds.y * dpx,
            (bounds.width * dpx).max(1.0),
            (bounds.height * dpx).max(1.0),
        ];
        uniforms.frame_meta[1] = if pipeline.is_srgb { 1.0 } else { 0.0 };
        uniforms.frame_meta[3] = (bounds.width / bounds.height.max(1.0)).max(0.05);

        let off = u64::from(slot_idx) * COSMIC_UNIFORM_STRIDE;
        queue.write_buffer(&pipeline.uniform_buffer, off, bytemuck::bytes_of(&uniforms));
        pipeline.slots.insert(self.id, slot_idx);
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        if self.uniforms.frame_meta[2] <= 0.001 {
            return true;
        }
        let Some(&slot_idx) = pipeline.slots.get(&self.id) else {
            return true;
        };
        let dyn_off = slot_idx * (COSMIC_UNIFORM_STRIDE as u32);
        render_pass.set_pipeline(&pipeline.pipeline);
        render_pass.set_bind_group(0, &pipeline.bind_group, &[dyn_off]);
        render_pass.draw(0..3, 0..1);
        true
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip_bounds: &Rectangle<u32>,
    ) {
        if self.uniforms.frame_meta[2] <= 0.001 {
            return;
        }
        let Some(&slot_idx) = pipeline.slots.get(&self.id) else {
            return;
        };
        let tex_size = target.texture().size();
        if tex_size.width == 0 || tex_size.height == 0 {
            return;
        }
        let sc_x = clip_bounds.x.min(tex_size.width);
        let sc_y = clip_bounds.y.min(tex_size.height);
        let sc_w = clip_bounds.width.min(tex_size.width.saturating_sub(sc_x));
        let sc_h = clip_bounds.height.min(tex_size.height.saturating_sub(sc_y));
        if sc_w == 0 || sc_h == 0 {
            return;
        }
        let dyn_off = slot_idx * (COSMIC_UNIFORM_STRIDE as u32);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rl_ui.recap_cosmic.pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_viewport(
            0.0,
            0.0,
            tex_size.width as f32,
            tex_size.height as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(sc_x, sc_y, sc_w, sc_h);
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, &pipeline.bind_group, &[dyn_off]);
        pass.draw(0..3, 0..1);
    }
}

impl<Message> shader::Program<Message> for CosmicStoryBackdrop {
    type State = ();
    type Primitive = CosmicStoryPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        bounds: Rectangle,
    ) -> Self::Primitive {
        CosmicStoryPrimitive {
            id: NEXT_COSMIC_ID.fetch_add(1, Ordering::Relaxed),
            uniforms: CosmicStoryUniforms::from_params(
                &self.params,
                bounds.width,
                bounds.height,
                self.time_secs,
                self.alpha,
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Real KMP Liquid Glass Pipeline (`LiquidGlass.kt` + `LiquidGlassDesktop.kt`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiquidGlassMode {
    Default,
    Clear,
    Frosted,
}

impl LiquidGlassMode {
    pub const fn params(self) -> LiquidGlassModeParams {
        match self {
            Self::Default => LiquidGlassModeParams {
                sigma: 2.0,
                bezel: 18.0,
                bend: 16.0,
                tint_mul: 0.60,
                tint_add: 0.035,
                sat: 1.35,
                see_through: 0.0,
                border_alpha: 0.16,
            },
            Self::Clear => LiquidGlassModeParams {
                sigma: 2.0,
                bezel: 18.0,
                bend: 16.0,
                tint_mul: 0.94,
                tint_add: 0.012,
                sat: 1.12,
                see_through: 1.0,
                border_alpha: 0.16,
            },
            Self::Frosted => LiquidGlassModeParams {
                sigma: 16.0,
                bezel: 12.0,
                bend: 10.0,
                tint_mul: 0.42,
                tint_add: 0.055,
                sat: 1.55,
                see_through: 0.0,
                border_alpha: 0.18,
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LiquidGlassModeParams {
    pub sigma: f32,
    pub bezel: f32,
    pub bend: f32,
    pub tint_mul: f32,
    pub tint_add: f32,
    pub sat: f32,
    pub see_through: f32,
    pub border_alpha: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct BlurUniforms {
    pub tex_size_region: [f32; 4],
    pub dir_sigma: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct LiquidGlassUniforms {
    pub origin_size: [f32; 4],
    pub radius_bezel_bend_dpx: [f32; 4],
    pub touch_press_sat: [f32; 4],
    pub tint_flags: [f32; 4],
    pub capture_valid: [f32; 4],
    pub tex_and_mode: [f32; 4],
    pub fallback_rgb: [f32; 4],
    pub anim_params: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct LiquidGlassPrimitive {
    id: u64,
    capture_layer: u8,
    mode: LiquidGlassMode,
    corner_radius: f32,
    touch_local: [f32; 2],
    press: f32,
    border_alpha: f32,
    fallback_rgb: [f32; 3],
    fallback_alpha: f32,
    panel_alpha: f32,
}

#[derive(Debug, Clone, Copy)]
struct SlotDrawMeta {
    slot_idx: u32,
    capture_layer: u8,
    is_frosted: bool,
    src_x: u32,
    src_y: u32,
    end_x: u32,
    end_y: u32,
    bx0: u32,
    by0: u32,
    bw: u32,
    bh: u32,
}

fn slots_for_capture_layer(slots: &[SlotDrawMeta], capture_layer: u8) -> Vec<SlotDrawMeta> {
    slots
        .iter()
        .copied()
        .filter(|sm| sm.capture_layer == capture_layer)
        .collect()
}

struct BlurTierTargets {
    blur_w: u32,
    blur_h: u32,
    blur_tmp_view: wgpu::TextureView,
    blurred_view: wgpu::TextureView,
    blur_v_bind_group: wgpu::BindGroup,
    glass_bind_group: wgpu::BindGroup,
}

struct BackdropTargets {
    backdrop_w: u32,
    backdrop_h: u32,
    small_scale: u32,
    format: wgpu::TextureFormat,
    backdrop_tex: wgpu::Texture,
    blur_h_bind_group: wgpu::BindGroup,
    small: BlurTierTargets,
    frosted: Option<BlurTierTargets>,
}

pub struct LiquidGlassPipeline {
    device: wgpu::Device,
    blur_pipeline: wgpu::RenderPipeline,
    blur_bind_group_layout: wgpu::BindGroupLayout,
    blur_uniform_buf: wgpu::Buffer,
    glass_pipeline: wgpu::RenderPipeline,
    glass_bind_group_layout: wgpu::BindGroupLayout,
    glass_uniform_buf: wgpu::Buffer,
    sampler: wgpu::Sampler,
    format: wgpu::TextureFormat,
    is_srgb: bool,
    targets: Option<BackdropTargets>,
    direct_blur_h_cache: Mutex<Option<(wgpu::Texture, wgpu::BindGroup)>>,
    next_slot: u32,
    slots: HashMap<u64, SlotDrawMeta>,
    small_slots: Vec<SlotDrawMeta>,
    frosted_slots: Vec<SlotDrawMeta>,
    small_captured_mask: AtomicU8,
    frosted_captured_mask: AtomicU8,
    idle_frames_backdrop: u32,
    idle_frames_frosted: u32,
    last_target_size: (u32, u32),
    small_last_capture: Mutex<Option<(Instant, u64, u8, u64)>>,
    frosted_last_capture: Mutex<Option<(Instant, u64, u8, u64)>>,
    small_reuse_state: AtomicU8,
    frosted_reuse_state: AtomicU8,
    last_copy_ok: AtomicBool,
}

fn liquid_glass_slots_signature(
    slots: &[SlotDrawMeta],
    target_w: u32,
    target_h: u32,
) -> Option<(u64, u8)> {
    let first = slots.first()?;
    let layer = first.capture_layer;
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(u64::from(target_w));
    mix(u64::from(target_h));
    mix(slots.len() as u64);
    mix(u64::from(layer));
    for s in slots {
        if s.capture_layer != layer {
            return None;
        }
        mix(u64::from(s.src_x));
        mix(u64::from(s.src_y));
        mix(u64::from(s.end_x));
        mix(u64::from(s.end_y));
        mix(u64::from(u8::from(s.is_frosted)));
    }
    Some((h, layer))
}

fn create_blur_tier_targets(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    blur_layout: &wgpu::BindGroupLayout,
    blur_buf: &wgpu::Buffer,
    glass_layout: &wgpu::BindGroupLayout,
    glass_buf: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    blur_w: u32,
    blur_h: u32,
    label_suffix: &'static str,
) -> BlurTierTargets {
    let w = blur_w.max(1);
    let h = blur_h.max(1);
    let make_tex = |suffix: &str| {
        let lbl = format!("rl_ui.liquid_glass.{label_suffix}_{suffix}");
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(&lbl),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    };
    let blur_tmp_tex = make_tex("blur_tmp");
    let blurred_tex = make_tex("blurred");
    let blur_tmp_view = blur_tmp_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let blurred_view = blurred_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let blur_size =
        std::num::NonZeroU64::new(u64::try_from(std::mem::size_of::<BlurUniforms>()).unwrap_or(32));
    let glass_size = std::num::NonZeroU64::new(
        u64::try_from(std::mem::size_of::<LiquidGlassUniforms>()).unwrap_or(128),
    );

    let blur_v_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rl_ui.liquid_glass.blur_v_bg"),
        layout: blur_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: blur_buf,
                    offset: 0,
                    size: blur_size,
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&blur_tmp_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });

    let glass_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rl_ui.liquid_glass.glass_bg"),
        layout: glass_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: glass_buf,
                    offset: 0,
                    size: glass_size,
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&blurred_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });

    BlurTierTargets {
        blur_w: w,
        blur_h: h,
        blur_tmp_view,
        blurred_view,
        blur_v_bind_group,
        glass_bind_group,
    }
}

impl LiquidGlassPipeline {
    fn create_backdrop_targets(
        &self,
        device: &wgpu::Device,
        backdrop_w: u32,
        backdrop_h: u32,
        small_scale: u32,
        frosted_scale: u32,
        need_frosted: bool,
    ) -> BackdropTargets {
        let format = self.format;
        let bw = backdrop_w.max(4).next_multiple_of(4);
        let bh = backdrop_h.max(4).next_multiple_of(4);
        let copy_tex_w = if cfg!(target_os = "android") { 4 } else { bw };
        let copy_tex_h = if cfg!(target_os = "android") { 4 } else { bh };
        let backdrop_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rl_ui.liquid_glass.backdrop"),
            size: wgpu::Extent3d {
                width: copy_tex_w,
                height: copy_tex_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let backdrop_view = backdrop_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_size = std::num::NonZeroU64::new(
            u64::try_from(std::mem::size_of::<BlurUniforms>()).unwrap_or(32),
        );
        let blur_h_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rl_ui.liquid_glass.blur_h_bg"),
            layout: &self.blur_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.blur_uniform_buf,
                        offset: 0,
                        size: blur_size,
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&backdrop_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let small_scale = small_scale.clamp(2, 4);
        let small = create_blur_tier_targets(
            device,
            format,
            &self.blur_bind_group_layout,
            &self.blur_uniform_buf,
            &self.glass_bind_group_layout,
            &self.glass_uniform_buf,
            &self.sampler,
            (bw / small_scale).max(1),
            (bh / small_scale).max(1),
            "half",
        );
        let frosted_scale = frosted_scale.clamp(4, 6);
        let frosted = need_frosted.then(|| {
            create_blur_tier_targets(
                device,
                format,
                &self.blur_bind_group_layout,
                &self.blur_uniform_buf,
                &self.glass_bind_group_layout,
                &self.glass_uniform_buf,
                &self.sampler,
                (bw / frosted_scale).max(1),
                (bh / frosted_scale).max(1),
                "quarter",
            )
        });

        BackdropTargets {
            backdrop_w: bw,
            backdrop_h: bh,
            small_scale,
            format,
            backdrop_tex,
            blur_h_bind_group,
            small,
            frosted,
        }
    }
}

fn coalesce_copy_rects(
    slots: &[SlotDrawMeta],
    target_w: u32,
    target_h: u32,
) -> Vec<(u32, u32, u32, u32)> {
    const GAP: u32 = 16;
    let mut rects: Vec<(u32, u32, u32, u32)> = slots
        .iter()
        .filter_map(|s| {
            let x0 = s.src_x.min(target_w.saturating_sub(1));
            let y0 = s.src_y.min(target_h.saturating_sub(1));
            let x1 = s.end_x.min(target_w);
            let y1 = s.end_y.min(target_h);
            (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
        })
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        let mut i = 0;
        while i < rects.len() {
            let mut j = i + 1;
            while j < rects.len() {
                let a = rects[i];
                let b = rects[j];
                let overlap_x = a.0 <= b.2.saturating_add(GAP) && b.0 <= a.2.saturating_add(GAP);
                let overlap_y = a.1 <= b.3.saturating_add(GAP) && b.1 <= a.3.saturating_add(GAP);
                if overlap_x && overlap_y {
                    rects[i] = (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
                    rects.swap_remove(j);
                    changed = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    rects
}

#[cfg(test)]
const fn tier_blur_scale(mode: LiquidGlassMode) -> u32 {
    match mode {
        LiquidGlassMode::Frosted => 4,
        LiquidGlassMode::Default | LiquidGlassMode::Clear => {
            if cfg!(target_os = "linux") {
                3
            } else {
                2
            }
        }
    }
}

pub(crate) fn tier_blur_scale_for(mode: LiquidGlassMode, target_w: u32, target_h: u32) -> u32 {
    let high_res = (target_w as u64).saturating_mul(target_h as u64) >= 2_000_000;
    match mode {
        LiquidGlassMode::Frosted => {
            if cfg!(target_os = "android") {
                match rl_platform::android_os::graphics_tier() {
                    rl_platform::android_os::AndroidGraphicsTier::Low => 6,
                    rl_platform::android_os::AndroidGraphicsTier::Medium => 5,
                    rl_platform::android_os::AndroidGraphicsTier::High => 4,
                }
            } else {
                4
            }
        }
        LiquidGlassMode::Default | LiquidGlassMode::Clear => {
            if cfg!(target_os = "android") {
                match rl_platform::android_os::graphics_tier() {
                    rl_platform::android_os::AndroidGraphicsTier::Low => 4,
                    rl_platform::android_os::AndroidGraphicsTier::Medium => 3,
                    rl_platform::android_os::AndroidGraphicsTier::High => {
                        if high_res {
                            3
                        } else {
                            2
                        }
                    }
                }
            } else if cfg!(target_os = "linux") {
                if high_res { 4 } else { 3 }
            } else if high_res {
                3
            } else {
                2
            }
        }
    }
}

#[cfg(test)]
const fn allow_layer1_temporal_reuse(is_android: bool, is_linux: bool, high_res: bool) -> bool {
    !is_android && is_linux && high_res
}

impl LiquidGlassPipeline {
    fn decide_tier_reuse(&self, is_frosted: bool) -> bool {
        let (state_atomic, last_capture_mutex, tier_slots) = if is_frosted {
            (
                &self.frosted_reuse_state,
                &self.frosted_last_capture,
                &self.frosted_slots,
            )
        } else {
            (
                &self.small_reuse_state,
                &self.small_last_capture,
                &self.small_slots,
            )
        };
        match state_atomic.load(Ordering::Acquire) {
            1 => return true,
            2 => return false,
            _ => {}
        }
        let (tw, th) = self.last_target_size;
        let high_res = (tw as u64).saturating_mul(th as u64) >= 2_000_000;
        let reuse_window = Duration::from_millis(if cfg!(target_os = "android") {
            140
        } else if cfg!(target_os = "linux") {
            if high_res { 140 } else { 110 }
        } else if high_res {
            80
        } else {
            50
        });
        let epoch = LIQUID_GLASS_BACKDROP_EPOCH.load(Ordering::Acquire);
        let mut schedule_layer1_settle = false;
        let can_reuse =
            liquid_glass_slots_signature(tier_slots, tw, th).is_some_and(|(sig, layer)| {
                last_capture_mutex.lock().ok().and_then(|g| *g).is_some_and(
                    |(at, prev_sig, prev_layer, prev_epoch)| {
                        if layer == 2 {
                            prev_epoch == epoch
                                && at.elapsed() < reuse_window
                                && prev_sig == sig
                                && prev_layer == 2
                        } else if !cfg!(target_os = "android")
                            && cfg!(target_os = "linux")
                            && high_res
                            && layer == 1
                            && at.elapsed() < Duration::from_millis(32)
                            && prev_sig == sig
                            && prev_layer == 1
                        {
                            // Linux 2K rapid scroll: pace header + mini-player
                            // captures during active bursts, then settle crisply once idle.
                            // Android must NEVER reuse Layer 1 so scroll glass has zero delay.
                            schedule_layer1_settle = true;
                            true
                        } else {
                            false
                        }
                    },
                )
            });
        if can_reuse && schedule_layer1_settle {
            iced_winit::schedule_settle_redraw_ms(40);
        }
        state_atomic.store(if can_reuse { 1 } else { 2 }, Ordering::Release);
        can_reuse
    }
}

impl Pipeline for LiquidGlassPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let is_srgb = format.is_srgb();
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rl_ui.liquid_glass.blur_shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LIQUID_GLASS_BLUR_WGSL)),
        });
        let glass_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rl_ui.liquid_glass.shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LIQUID_GLASS_WGSL)),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rl_ui.liquid_glass.sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let make_layout = |label: &'static str, min_size: u64| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: std::num::NonZeroU64::new(min_size),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            })
        };

        let blur_bind_group_layout = make_layout(
            "rl_ui.liquid_glass.blur_layout",
            u64::try_from(std::mem::size_of::<BlurUniforms>()).unwrap_or(32),
        );
        let glass_bind_group_layout = make_layout(
            "rl_ui.liquid_glass.glass_layout",
            u64::try_from(std::mem::size_of::<LiquidGlassUniforms>()).unwrap_or(128),
        );

        let blur_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rl_ui.liquid_glass.blur_uniforms"),
            size: UNIFORM_STRIDE * (MAX_GLASS_SLOTS as u64) * 2,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glass_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rl_ui.liquid_glass.glass_uniforms"),
            size: UNIFORM_STRIDE * (MAX_GLASS_SLOTS as u64),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let blur_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rl_ui.liquid_glass.blur_pipeline_layout"),
            bind_group_layouts: &[&blur_bind_group_layout],
            push_constant_ranges: &[],
        });
        let blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rl_ui.liquid_glass.blur_pipeline"),
            layout: Some(&blur_pipe_layout),
            vertex: wgpu::VertexState {
                module: &blur_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blur_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let glass_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rl_ui.liquid_glass.pipeline_layout"),
            bind_group_layouts: &[&glass_bind_group_layout],
            push_constant_ranges: &[],
        });
        let glass_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rl_ui.liquid_glass.pipeline"),
            layout: Some(&glass_pipe_layout),
            vertex: wgpu::VertexState {
                module: &glass_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &glass_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        Self {
            device: device.clone(),
            blur_pipeline,
            blur_bind_group_layout,
            blur_uniform_buf,
            glass_pipeline,
            glass_bind_group_layout,
            glass_uniform_buf,
            sampler,
            format,
            is_srgb,
            targets: None,
            direct_blur_h_cache: Mutex::new(None),
            next_slot: 0,
            slots: HashMap::new(),
            small_slots: Vec::new(),
            frosted_slots: Vec::new(),
            small_captured_mask: AtomicU8::new(0),
            frosted_captured_mask: AtomicU8::new(0),
            idle_frames_backdrop: 0,
            idle_frames_frosted: 0,
            last_target_size: (0, 0),
            small_last_capture: Mutex::new(None),
            frosted_last_capture: Mutex::new(None),
            small_reuse_state: AtomicU8::new(0),
            frosted_reuse_state: AtomicU8::new(0),
            last_copy_ok: AtomicBool::new(true),
        }
    }

    fn trim(&mut self) {
        if self.small_slots.is_empty() && self.frosted_slots.is_empty() {
            self.idle_frames_backdrop = self.idle_frames_backdrop.saturating_add(1);
            if self.idle_frames_backdrop >= 45 {
                self.targets = None;
                if let Ok(mut g) = self.direct_blur_h_cache.lock() {
                    *g = None;
                }
                if let Ok(mut g) = self.small_last_capture.lock() {
                    *g = None;
                }
                if let Ok(mut g) = self.frosted_last_capture.lock() {
                    *g = None;
                }
            }
        } else {
            self.idle_frames_backdrop = 0;
        }
        if self.frosted_slots.is_empty() {
            self.idle_frames_frosted = self.idle_frames_frosted.saturating_add(1);
            if self.idle_frames_frosted >= 10
                && let Some(ref mut t) = self.targets
            {
                t.frosted = None;
                if let Ok(mut g) = self.frosted_last_capture.lock() {
                    *g = None;
                }
            }
        } else {
            self.idle_frames_frosted = 0;
        }
        self.next_slot = 0;
        self.slots.clear();
        self.small_slots.clear();
        self.frosted_slots.clear();
        self.small_captured_mask.store(0, Ordering::Release);
        self.frosted_captured_mask.store(0, Ordering::Release);
        self.small_reuse_state.store(0, Ordering::Release);
        self.frosted_reuse_state.store(0, Ordering::Release);
    }
}

impl Primitive for LiquidGlassPrimitive {
    type Pipeline = LiquidGlassPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        if self.panel_alpha <= 0.001 {
            return;
        }
        let phys = viewport.physical_size();
        let target_w = phys.width.max(1);
        let target_h = phys.height.max(1);
        pipeline.last_target_size = (target_w, target_h);

        let slot_idx = pipeline.next_slot.min((MAX_GLASS_SLOTS - 1) as u32);
        if (pipeline.next_slot as usize) + 1 < MAX_GLASS_SLOTS {
            pipeline.next_slot += 1;
        }

        let dpx = viewport.scale_factor().max(1.0);
        let bx = bounds.x * dpx;
        let by = bounds.y * dpx;
        let bw = (bounds.width * dpx).max(1.0);
        let bh = (bounds.height * dpx).max(1.0);

        let is_frosted = self.mode == LiquidGlassMode::Frosted;
        let blur_scale = tier_blur_scale_for(self.mode, target_w, target_h);
        let desired_small_scale = tier_blur_scale_for(LiquidGlassMode::Default, target_w, target_h);
        let desired_frosted_scale =
            tier_blur_scale_for(LiquidGlassMode::Frosted, target_w, target_h);
        if self.press > 0.01 {
            invalidate_liquid_glass_backdrop();
        }
        let mode = self.mode.params();
        let margin = if is_frosted {
            (mode.sigma * 2.5 * dpx)
                .clamp(24.0 * dpx, 56.0 * dpx)
                .ceil() as u32
        } else {
            ((mode.sigma * 2.5 + mode.bend * 0.5) * dpx)
                .clamp(12.0 * dpx, 22.0 * dpx)
                .ceil() as u32
        };
        let x0 = bx.floor().max(0.0) as u32;
        let y0 = by.floor().max(0.0) as u32;
        let x1 = ((bx + bw).ceil().max(0.0) as u32).min(target_w);
        let y1 = ((by + bh).ceil().max(0.0) as u32).min(target_h);

        let src_x = x0.saturating_sub(margin).min(target_w.saturating_sub(1));
        let src_y = y0.saturating_sub(margin).min(target_h.saturating_sub(1));
        let end_x = (x1 + margin).min(target_w).max(src_x + 1);
        let end_y = (y1 + margin).min(target_h).max(src_y + 1);

        let req_w = target_w.next_multiple_of(64).max(256);
        let req_h = target_h.next_multiple_of(64).max(128);
        let (alloc_w, alloc_h, needs_alloc, needs_small_resize) = match &pipeline.targets {
            Some(t)
                if t.format == pipeline.format
                    && t.backdrop_w >= target_w
                    && t.backdrop_h >= target_h =>
            {
                (
                    t.backdrop_w,
                    t.backdrop_h,
                    false,
                    t.small_scale != desired_small_scale,
                )
            }
            Some(t) if t.format == pipeline.format => (
                t.backdrop_w.max(req_w),
                t.backdrop_h.max(req_h),
                true,
                false,
            ),
            _ => (req_w, req_h, true, false),
        };
        if needs_alloc {
            pipeline.targets = Some(pipeline.create_backdrop_targets(
                device,
                alloc_w,
                alloc_h,
                desired_small_scale,
                desired_frosted_scale,
                is_frosted,
            ));
            if let Ok(mut g) = pipeline.small_last_capture.lock() {
                *g = None;
            }
            if let Ok(mut g) = pipeline.frosted_last_capture.lock() {
                *g = None;
            }
        } else {
            if needs_small_resize && let Some(ref mut t) = pipeline.targets {
                t.small_scale = desired_small_scale;
                t.small = create_blur_tier_targets(
                    device,
                    pipeline.format,
                    &pipeline.blur_bind_group_layout,
                    &pipeline.blur_uniform_buf,
                    &pipeline.glass_bind_group_layout,
                    &pipeline.glass_uniform_buf,
                    &pipeline.sampler,
                    (t.backdrop_w / desired_small_scale).max(1),
                    (t.backdrop_h / desired_small_scale).max(1),
                    "half",
                );
                if let Ok(mut g) = pipeline.small_last_capture.lock() {
                    *g = None;
                }
            }
            if is_frosted
                && let Some(ref mut t) = pipeline.targets
                && t.frosted.is_none()
            {
                t.frosted = Some(create_blur_tier_targets(
                    device,
                    pipeline.format,
                    &pipeline.blur_bind_group_layout,
                    &pipeline.blur_uniform_buf,
                    &pipeline.glass_bind_group_layout,
                    &pipeline.glass_uniform_buf,
                    &pipeline.sampler,
                    (t.backdrop_w / desired_frosted_scale).max(1),
                    (t.backdrop_h / desired_frosted_scale).max(1),
                    "quarter",
                ));
                if let Ok(mut g) = pipeline.frosted_last_capture.lock() {
                    *g = None;
                }
            }
        }

        let (tier_bw, tier_bh) = if let Some(ref t) = pipeline.targets {
            if is_frosted {
                t.frosted.as_ref().map_or(
                    (
                        (alloc_w / desired_frosted_scale).max(1),
                        (alloc_h / desired_frosted_scale).max(1),
                    ),
                    |f| (f.blur_w, f.blur_h),
                )
            } else {
                (t.small.blur_w, t.small.blur_h)
            }
        } else {
            ((alloc_w / blur_scale).max(1), (alloc_h / blur_scale).max(1))
        };

        let bx0 = (src_x / blur_scale).min(tier_bw.saturating_sub(1));
        let by0 = (src_y / blur_scale).min(tier_bh.saturating_sub(1));
        let bx1 = end_x.div_ceil(blur_scale).min(tier_bw).max(bx0 + 1);
        let by1 = end_y.div_ceil(blur_scale).min(tier_bh).max(by0 + 1);
        let blur_w_rect = (bx1 - bx0).max(1);
        let blur_h_rect = (by1 - by0).max(1);

        let r_px = if self.corner_radius < 0.0 {
            bw.min(bh) * 0.5
        } else {
            (self.corner_radius * dpx).min(bw.min(bh) * 0.5)
        };
        let touch_x = bx + self.touch_local[0] * dpx;
        let touch_y = by + self.touch_local[1] * dpx;

        let scale_f = blur_scale as f32;
        let sigma_src = (mode.sigma * dpx).max(0.5);
        let blur_h = BlurUniforms {
            tex_size_region: [src_x as f32, src_y as f32, end_x as f32, end_y as f32],
            dir_sigma: [1.0, 0.0, sigma_src, scale_f],
        };
        let blur_v = BlurUniforms {
            tex_size_region: [bx0 as f32, by0 as f32, bx1 as f32, by1 as f32],
            dir_sigma: [0.0, 1.0, (sigma_src / scale_f).max(0.5), 1.0],
        };
        let glass = LiquidGlassUniforms {
            origin_size: [bx, by, bw, bh],
            radius_bezel_bend_dpx: [r_px, mode.bezel * dpx, mode.bend * dpx, dpx],
            touch_press_sat: [touch_x, touch_y, self.press.clamp(0.0, 1.0), mode.sat],
            tint_flags: [
                mode.tint_mul,
                mode.tint_add,
                mode.see_through,
                if pipeline.is_srgb { 1.0 } else { 0.0 },
            ],
            capture_valid: [src_x as f32, src_y as f32, end_x as f32, end_y as f32],
            tex_and_mode: [
                alloc_w as f32,
                alloc_h as f32,
                if pipeline.targets.is_some() && pipeline.last_copy_ok.load(Ordering::Acquire) {
                    1.0
                } else {
                    0.0
                },
                self.fallback_alpha.clamp(0.12, 0.94),
            ],
            fallback_rgb: [
                self.fallback_rgb[0],
                self.fallback_rgb[1],
                self.fallback_rgb[2],
                self.border_alpha,
            ],
            anim_params: [self.panel_alpha.clamp(0.0, 1.0), scale_f, 0.0, 0.0],
        };

        let blur_h_off = (u64::from(slot_idx) * 2) * UNIFORM_STRIDE;
        let blur_v_off = (u64::from(slot_idx) * 2 + 1) * UNIFORM_STRIDE;
        let glass_off = u64::from(slot_idx) * UNIFORM_STRIDE;

        queue.write_buffer(
            &pipeline.blur_uniform_buf,
            blur_h_off,
            bytemuck::bytes_of(&blur_h),
        );
        queue.write_buffer(
            &pipeline.blur_uniform_buf,
            blur_v_off,
            bytemuck::bytes_of(&blur_v),
        );
        queue.write_buffer(
            &pipeline.glass_uniform_buf,
            glass_off,
            bytemuck::bytes_of(&glass),
        );

        let meta = SlotDrawMeta {
            slot_idx,
            capture_layer: self.capture_layer.min(7),
            is_frosted,
            src_x,
            src_y,
            end_x,
            end_y,
            bx0,
            by0,
            bw: blur_w_rect,
            bh: blur_h_rect,
        };
        pipeline.slots.insert(self.id, meta);
        if is_frosted {
            pipeline.frosted_slots.push(meta);
        } else {
            pipeline.small_slots.push(meta);
        }
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        if self.panel_alpha <= 0.001 {
            return true;
        }
        let Some(meta) = pipeline.slots.get(&self.id).copied() else {
            return true;
        };
        let Some(targets) = pipeline.targets.as_ref() else {
            return true;
        };
        let tier = if meta.is_frosted {
            match targets.frosted.as_ref() {
                Some(f) => f,
                None => return true,
            }
        } else {
            &targets.small
        };
        let captured_mask = if meta.is_frosted {
            &pipeline.frosted_captured_mask
        } else {
            &pipeline.small_captured_mask
        };
        let layer_bit = 1_u8 << meta.capture_layer.min(7);
        let already_captured = (captured_mask.load(Ordering::Acquire) & layer_bit) != 0;
        if !already_captured && !pipeline.decide_tier_reuse(meta.is_frosted) {
            return false;
        }
        let glass_dyn = meta.slot_idx * (UNIFORM_STRIDE as u32);
        render_pass.set_pipeline(&pipeline.glass_pipeline);
        render_pass.set_bind_group(0, &tier.glass_bind_group, &[glass_dyn]);
        render_pass.draw(0..3, 0..1);
        true
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip_bounds: &Rectangle<u32>,
    ) {
        if self.panel_alpha <= 0.001 {
            return;
        }
        let Some(meta) = pipeline.slots.get(&self.id).copied() else {
            return;
        };
        let Some(targets) = pipeline.targets.as_ref() else {
            return;
        };
        let tier = if meta.is_frosted {
            match targets.frosted.as_ref() {
                Some(f) => f,
                None => return,
            }
        } else {
            &targets.small
        };

        let tex = target.texture();
        let tex_size = tex.size();
        if tex_size.width == 0 || tex_size.height == 0 {
            return;
        }
        let target_w = tex_size.width.min(targets.backdrop_w);
        let target_h = tex_size.height.min(targets.backdrop_h);

        let direct_sample = tex.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING)
            && tex.sample_count() == 1
            && tex.format() == pipeline.format
            && target_w > 0
            && target_h > 0;
        let backdrop_sz = targets.backdrop_tex.size();
        let can_copy_fallback = !direct_sample
            && tex.usage().contains(wgpu::TextureUsages::COPY_SRC)
            && tex.sample_count() == 1
            && tex.format() == pipeline.format
            && backdrop_sz.width >= target_w
            && backdrop_sz.height >= target_h
            && target_w > 0
            && target_h > 0;
        let can_copy = direct_sample || can_copy_fallback;
        pipeline.last_copy_ok.store(can_copy, Ordering::Release);

        let (captured_mask, tier_slots) = if meta.is_frosted {
            (&pipeline.frosted_captured_mask, &pipeline.frosted_slots)
        } else {
            (&pipeline.small_captured_mask, &pipeline.small_slots)
        };

        let layer_bit = 1_u8 << meta.capture_layer.min(7);
        let was_unset = (captured_mask.fetch_or(layer_bit, Ordering::AcqRel) & layer_bit) == 0;
        let first_for_layer = can_copy && was_unset;
        let layer_slots = if first_for_layer {
            slots_for_capture_layer(tier_slots, meta.capture_layer)
        } else {
            Vec::new()
        };
        let copy_rects = if first_for_layer {
            coalesce_copy_rects(&layer_slots, target_w, target_h)
        } else {
            Vec::new()
        };

        if !copy_rects.is_empty() {
            let blur_h_load = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
            let blur_v_load = if layer_slots.len() == tier_slots.len() {
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
            } else {
                wgpu::LoadOp::Load
            };
            if !direct_sample {
                for (cx0, cy0, cx1, cy1) in copy_rects {
                    let copy_w = cx1 - cx0;
                    let copy_h = cy1 - cy0;
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: cx0,
                                y: cy0,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &targets.backdrop_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: cx0,
                                y: cy0,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: copy_w,
                            height: copy_h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
            let direct_bg_guard = if direct_sample {
                let mut guard = pipeline.direct_blur_h_cache.lock().ok();
                if let Some(ref mut slot) = guard {
                    let needs_new = slot
                        .as_ref()
                        .is_none_or(|(cached_tex, _)| cached_tex != tex);
                    if needs_new {
                        let blur_size = std::num::NonZeroU64::new(
                            u64::try_from(std::mem::size_of::<BlurUniforms>()).unwrap_or(32),
                        );
                        let bg = pipeline
                            .device
                            .create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("rl_ui.liquid_glass.direct_blur_h_bg"),
                                layout: &pipeline.blur_bind_group_layout,
                                entries: &[
                                    wgpu::BindGroupEntry {
                                        binding: 0,
                                        resource: wgpu::BindingResource::Buffer(
                                            wgpu::BufferBinding {
                                                buffer: &pipeline.blur_uniform_buf,
                                                offset: 0,
                                                size: blur_size,
                                            },
                                        ),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 1,
                                        resource: wgpu::BindingResource::TextureView(target),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 2,
                                        resource: wgpu::BindingResource::Sampler(&pipeline.sampler),
                                    },
                                ],
                            });
                        **slot = Some((tex.clone(), bg));
                    }
                }
                guard
            } else {
                None
            };
            let blur_h_bg: &wgpu::BindGroup = direct_bg_guard
                .as_deref()
                .and_then(|opt| opt.as_ref().map(|(_, bg)| bg))
                .unwrap_or(&targets.blur_h_bind_group);

            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rl_ui.liquid_glass.blur_h"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &tier.blur_tmp_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: blur_h_load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_viewport(0.0, 0.0, tier.blur_w as f32, tier.blur_h as f32, 0.0, 1.0);
                pass.set_pipeline(&pipeline.blur_pipeline);
                for sm in &layer_slots {
                    let sc_x = sm.bx0.min(tier.blur_w.saturating_sub(1));
                    let sc_y = sm.by0.min(tier.blur_h.saturating_sub(1));
                    let sc_w = sm.bw.min(tier.blur_w - sc_x);
                    let sc_h = sm.bh.min(tier.blur_h - sc_y);
                    if sc_w > 0 && sc_h > 0 {
                        let blur_h_dyn = sm.slot_idx * 2 * (UNIFORM_STRIDE as u32);
                        pass.set_scissor_rect(sc_x, sc_y, sc_w, sc_h);
                        pass.set_bind_group(0, blur_h_bg, &[blur_h_dyn]);
                        pass.draw(0..3, 0..1);
                    }
                }
            }

            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rl_ui.liquid_glass.blur_v"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &tier.blurred_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: blur_v_load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_viewport(0.0, 0.0, tier.blur_w as f32, tier.blur_h as f32, 0.0, 1.0);
                pass.set_pipeline(&pipeline.blur_pipeline);
                for sm in &layer_slots {
                    let sc_x = sm.bx0.min(tier.blur_w.saturating_sub(1));
                    let sc_y = sm.by0.min(tier.blur_h.saturating_sub(1));
                    let sc_w = sm.bw.min(tier.blur_w - sc_x);
                    let sc_h = sm.bh.min(tier.blur_h - sc_y);
                    if sc_w > 0 && sc_h > 0 {
                        let blur_v_dyn = (sm.slot_idx * 2 + 1) * (UNIFORM_STRIDE as u32);
                        pass.set_scissor_rect(sc_x, sc_y, sc_w, sc_h);
                        pass.set_bind_group(0, &tier.blur_v_bind_group, &[blur_v_dyn]);
                        pass.draw(0..3, 0..1);
                    }
                }
            }
            if first_for_layer {
                let cache_slot = if meta.is_frosted {
                    &pipeline.frosted_last_capture
                } else {
                    &pipeline.small_last_capture
                };
                if let Some((sig, layer)) =
                    liquid_glass_slots_signature(tier_slots, target_w, target_h)
                    && let Ok(mut guard) = cache_slot.lock()
                {
                    let epoch = LIQUID_GLASS_BACKDROP_EPOCH.load(Ordering::Acquire);
                    *guard = Some((Instant::now(), sig, layer, epoch));
                }
            }
        }
        // Compositing happens inline inside iced_wgpu's resumed render pass via `draw()`,
        // eliminating redundant full-screen swapchain LoadOp::Load passes on TBDR GPUs.
        let _ = clip_bounds;
    }

    fn capture_layer_hint(&self) -> Option<u8> {
        (self.panel_alpha > 0.001).then_some(self.capture_layer.min(7))
    }
}

/// Legacy shader-program wrapper kept for compatibility (delegates to the real `LiquidGlassPrimitive`).
#[derive(Debug, Clone)]
pub struct LiquidGlassPill {
    pub corner_radius: f32,
    pub press: f32,
    pub accent_rgb: [f32; 3],
    pub tint_alpha: f32,
}

impl LiquidGlassPill {
    pub fn dark(corner_radius: f32, accent_rgb: [f32; 3], press: f32) -> Self {
        Self {
            corner_radius,
            press,
            accent_rgb,
            tint_alpha: 0.68,
        }
    }
}

impl<Message> shader::Program<Message> for LiquidGlassPill {
    type State = ();
    type Primitive = LiquidGlassPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        cursor: mouse::Cursor,
        bounds: Rectangle,
    ) -> Self::Primitive {
        let local_touch = cursor
            .position_in(bounds)
            .map(|p| [p.x, p.y])
            .unwrap_or([bounds.width * 0.5, bounds.height * 0.5]);
        LiquidGlassPrimitive {
            id: NEXT_GLASS_ID.fetch_add(1, Ordering::Relaxed),
            capture_layer: 0,
            mode: if self.tint_alpha < 0.25 {
                LiquidGlassMode::Clear
            } else {
                LiquidGlassMode::Default
            },
            corner_radius: self.corner_radius,
            touch_local: local_touch,
            press: self.press,
            border_alpha: 0.16,
            fallback_rgb: self.accent_rgb,
            fallback_alpha: self.tint_alpha,
            panel_alpha: 1.0,
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Interactive KMP Jelly Bounce + `SwipeToOpen` Liquid Glass Widget
// ---------------------------------------------------------------------------

pub fn kmp_rubber(value: f32, limit: f32) -> f32 {
    if limit <= 0.001 || value.abs() <= 0.0001 {
        return 0.0;
    }
    let amount = value.abs() / limit;
    value.signum() * limit * (1.0 - 1.0 / (amount * 0.6 + 1.0))
}

pub fn kmp_jelly_transform(
    pull_x: f32,
    pull_y: f32,
    press: f32,
    width: f32,
    height: f32,
) -> (f32, f32, f32, f32) {
    let w = width.max(1.0);
    let h = height.max(1.0);
    let reach = w.min(h);
    let dx = kmp_rubber(pull_x, reach * 0.9);
    let dy = kmp_rubber(pull_y, reach * 0.9);
    let held = press.clamp(0.0, 1.5);
    let swell = 0.06 * held * (reach / w.max(h)).clamp(0.25, 1.0);
    let scale_x = 1.0 + swell + dx.abs() / w * 0.55 - dy.abs() / h * 0.10;
    let scale_y = 1.0 + swell + dy.abs() / h * 0.55 - dx.abs() / w * 0.10;
    let tx = dx * 0.5;
    let ty = dy * 0.5;
    (scale_x, scale_y, tx, ty)
}

pub fn kmp_child_transform(
    bounds: Rectangle,
    deformed_bounds: Rectangle,
    scale_x: f32,
    scale_y: f32,
) -> Transformation {
    let orig_cx = bounds.x + bounds.width * 0.5;
    let orig_cy = bounds.y + bounds.height * 0.5;
    let def_cx = deformed_bounds.x + deformed_bounds.width * 0.5;
    let def_cy = deformed_bounds.y + deformed_bounds.height * 0.5;
    let child_scale = scale_x.min(scale_y);
    Transformation::translate(def_cx, def_cy)
        * Transformation::scale(child_scale)
        * Transformation::translate(-orig_cx, -orig_cy)
}

#[allow(clippy::too_many_arguments)]
fn step_spring_tol(
    pos: &mut f32,
    vel: &mut f32,
    target: f32,
    stiffness: f32,
    damping_ratio: f32,
    dt: f32,
    pos_tol: f32,
    vel_tol: f32,
) {
    let damping = 2.0 * damping_ratio * stiffness.sqrt();
    let sub_dt = (dt * 0.5).clamp(0.0005, 0.025);
    for _ in 0..2 {
        let accel = stiffness * (target - *pos) - damping * (*vel);
        *vel += accel * sub_dt;
        *pos += *vel * sub_dt;
    }
    if (*pos - target).abs() < pos_tol && vel.abs() < vel_tol {
        *pos = target;
        *vel = 0.0;
    }
}

#[derive(Debug)]
struct LiquidGlassAnimState {
    id: u64,
    hover: f32,
    hovered: bool,
    press: f32,
    press_vel: f32,
    pressed: bool,
    pull_x: f32,
    pull_y: f32,
    pull_vx: f32,
    pull_vy: f32,
    anchor_local: Option<Point>,
    cursor_local: Option<Point>,
    press_start_win: Option<Point>,
    swipe_lift_y: f32,
    swipe_vel_y: f32,
    swipe_raw_pull_y: f32,
    swipe_last_y: f32,
    swipe_last_t: Option<Instant>,
    swipe_dragging: bool,
    swipe_triggered_drag: bool,
    drag_up_emitted: bool,
    press_epoch: u64,
    last_tick: Option<Instant>,
}

impl Default for LiquidGlassAnimState {
    fn default() -> Self {
        Self {
            id: NEXT_GLASS_ID.fetch_add(1, Ordering::Relaxed),
            hover: 0.0,
            hovered: false,
            press: 0.0,
            press_vel: 0.0,
            pressed: false,
            pull_x: 0.0,
            pull_y: 0.0,
            pull_vx: 0.0,
            pull_vy: 0.0,
            anchor_local: None,
            cursor_local: None,
            press_start_win: None,
            swipe_lift_y: 0.0,
            swipe_vel_y: 0.0,
            swipe_raw_pull_y: 0.0,
            swipe_last_y: 0.0,
            swipe_last_t: None,
            swipe_dragging: false,
            swipe_triggered_drag: false,
            drag_up_emitted: false,
            press_epoch: 0,
            last_tick: None,
        }
    }
}

impl LiquidGlassAnimState {
    fn reset_interaction(&mut self) {
        self.pressed = false;
        self.hovered = false;
        self.press_start_win = None;
        self.swipe_dragging = false;
        self.swipe_triggered_drag = false;
        self.drag_up_emitted = false;
        self.swipe_raw_pull_y = 0.0;
        self.swipe_last_t = None;
    }

    fn release_interaction(&mut self) {
        self.pressed = false;
        self.press_start_win = None;
        self.swipe_dragging = false;
        self.swipe_triggered_drag = false;
        self.drag_up_emitted = false;
        self.swipe_raw_pull_y = 0.0;
        self.swipe_last_t = None;
    }

    fn is_animating(&self) -> bool {
        let hover_target = if self.hovered { 1.0 } else { 0.0 };
        let press_target = if self.pressed { 1.0 } else { 0.0 };
        (self.hover - hover_target).abs() > 0.005
            || (self.press - press_target).abs() > 0.004
            || self.press_vel.abs() > 0.02
            || (!self.pressed
                && (self.pull_x.abs() > 0.35
                    || self.pull_y.abs() > 0.35
                    || self.pull_vx.abs() > 3.0
                    || self.pull_vy.abs() > 3.0))
            || (!self.swipe_dragging
                && (self.swipe_lift_y.abs() > 0.35 || self.swipe_vel_y.abs() > 3.0))
    }

    fn step(&mut self, dt: f32) {
        let step_dt = dt.clamp(0.001, 0.050);
        if self.hovered {
            self.hover = (self.hover + step_dt / 0.18).min(1.0);
        } else {
            self.hover = (self.hover - step_dt / 0.26).max(0.0);
        }

        if self.pressed {
            step_spring_tol(
                &mut self.press,
                &mut self.press_vel,
                1.0,
                700.0,
                0.70,
                step_dt,
                0.004,
                0.02,
            );
        } else {
            step_spring_tol(
                &mut self.press,
                &mut self.press_vel,
                0.0,
                320.0,
                0.55,
                step_dt,
                0.004,
                0.02,
            );
            step_spring_tol(
                &mut self.pull_x,
                &mut self.pull_vx,
                0.0,
                280.0,
                0.62,
                step_dt,
                0.35,
                3.0,
            );
            step_spring_tol(
                &mut self.pull_y,
                &mut self.pull_vy,
                0.0,
                280.0,
                0.62,
                step_dt,
                0.35,
                3.0,
            );
            if self.press == 0.0 && self.pull_x == 0.0 && self.pull_y == 0.0 {
                self.anchor_local = None;
            }
        }

        if !self.swipe_dragging {
            step_spring_tol(
                &mut self.swipe_lift_y,
                &mut self.swipe_vel_y,
                0.0,
                500.0,
                0.72,
                step_dt,
                0.35,
                3.0,
            );
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SharedDragOffset(Arc<AtomicU64>);

impl SharedDragOffset {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, tx: f32, ty: f32) {
        let lo = u64::from(tx.to_bits());
        let hi = u64::from(ty.to_bits()) << 32;
        self.0.store(lo | hi, Ordering::Relaxed);
    }

    pub fn get(&self) -> (f32, f32) {
        let bits = self.0.load(Ordering::Relaxed);
        let tx = f32::from_bits((bits & 0xFFFF_FFFF) as u32);
        let ty = f32::from_bits((bits >> 32) as u32);
        (
            if tx.is_finite() { tx } else { 0.0 },
            if ty.is_finite() { ty } else { 0.0 },
        )
    }
}

pub struct LiquidGlassWidget<'a, Message> {
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
    capture_layer: u8,
    mode: LiquidGlassMode,
    corner_radius: f32,
    interactive: bool,
    border_alpha: f32,
    fallback_rgb: [f32; 3],
    fallback_alpha: f32,
    swipe_up_msg: Option<Message>,
    drag_up_start_msg: Option<fn(f32, f32) -> Message>,
    on_press_peek: Option<Message>,
    drag_offset_out: Option<SharedDragOffset>,
    width: Option<Length>,
    height: Option<Length>,
    panel_scale_x: f32,
    panel_scale_y: f32,
    panel_origin_x: f32,
    panel_origin_y: f32,
    panel_alpha: f32,
    pull_scale_x: f32,
    pull_scale_y: f32,
}

pub fn liquid_glass<'a, Message: Clone + 'a>(
    content: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
    mode: LiquidGlassMode,
    corner_radius: f32,
) -> LiquidGlassWidget<'a, Message> {
    let params = mode.params();
    LiquidGlassWidget {
        content: content.into(),
        capture_layer: 0,
        mode,
        corner_radius,
        interactive: true,
        border_alpha: params.border_alpha,
        fallback_rgb: [0.11, 0.115, 0.14],
        fallback_alpha: if mode == LiquidGlassMode::Clear {
            0.14
        } else {
            0.56
        },
        swipe_up_msg: None,
        drag_up_start_msg: None,
        on_press_peek: None,
        drag_offset_out: None,
        width: None,
        height: None,
        panel_scale_x: 1.0,
        panel_scale_y: 1.0,
        panel_origin_x: 0.5,
        panel_origin_y: 0.5,
        panel_alpha: 1.0,
        pull_scale_x: 1.0,
        pull_scale_y: 1.0,
    }
}

impl<'a, Message> LiquidGlassWidget<'a, Message> {
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    pub fn capture_layer(mut self, layer: u8) -> Self {
        self.capture_layer = layer.min(7);
        self
    }

    pub fn pull_scale(mut self, x: f32, y: f32) -> Self {
        self.pull_scale_x = x.clamp(0.0, 1.5);
        self.pull_scale_y = y.clamp(0.0, 1.5);
        self
    }

    pub fn panel_unfold(
        mut self,
        scale_x: f32,
        scale_y: f32,
        origin_x: f32,
        origin_y: f32,
        alpha: f32,
    ) -> Self {
        self.panel_scale_x = scale_x.clamp(0.05, 1.5);
        self.panel_scale_y = scale_y.clamp(0.05, 1.5);
        self.panel_origin_x = origin_x.clamp(0.0, 1.0);
        self.panel_origin_y = origin_y.clamp(0.0, 1.0);
        self.panel_alpha = alpha.clamp(0.0, 1.0);
        self
    }

    pub fn swipe_up(mut self, msg: Message) -> Self {
        self.swipe_up_msg = Some(msg);
        self
    }

    pub fn on_drag_up_start(mut self, msg_fn: fn(f32, f32) -> Message) -> Self {
        self.drag_up_start_msg = Some(msg_fn);
        self
    }

    /// Publishes `msg` on left press inside bounds without intercepting child widgets (such as `text_input`).
    pub fn on_press_peek(mut self, msg: Message) -> Self {
        self.on_press_peek = Some(msg);
        self
    }

    /// Publishes this pill's live rubber-band drag translation `(tx, ty)` so paired popups can track it.
    pub fn publish_drag_offset(mut self, slot: SharedDragOffset) -> Self {
        self.drag_offset_out = Some(slot);
        self
    }

    pub fn border_alpha(mut self, alpha: f32) -> Self {
        self.border_alpha = alpha;
        self
    }

    pub fn fallback_tint(mut self, color: Color, alpha: f32) -> Self {
        self.fallback_rgb = [color.r, color.g, color.b];
        self.fallback_alpha = alpha;
        self
    }

    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = Some(width.into());
        self
    }

    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = Some(height.into());
        self
    }
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer>
    for LiquidGlassWidget<'_, Message>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<LiquidGlassAnimState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(LiquidGlassAnimState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        let child_sz = self.content.as_widget().size();
        Size {
            width: self.width.unwrap_or(child_sz.width),
            height: self.height.unwrap_or(child_sz.height),
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let child_node = if let Some(child_tree) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .layout(child_tree, renderer, limits)
        } else {
            layout::Node::new(Size::ZERO)
        };
        let sz = child_node.size();
        layout::Node::with_children(sz, vec![child_node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content
                .as_widget_mut()
                .operate(child_tree, child_layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<LiquidGlassAnimState>();
        let mut suppress_child = false;

        if self.interactive {
            match event {
                Event::Window(iced::window::Event::RedrawRequested(now)) => {
                    if (state.pressed || state.drag_up_emitted || state.swipe_dragging)
                        && crate::app::should_abort_orphaned_drag(state.press_epoch, event)
                    {
                        state.reset_interaction();
                        shell.request_redraw();
                    }
                    let dt = state
                        .last_tick
                        .map_or(0.016, |prev| now.duration_since(prev).as_secs_f32());
                    state.last_tick = Some(*now);
                    state.step(dt);
                    if state.is_animating() {
                        shell.request_redraw_at(*now + std::time::Duration::from_millis(16));
                    }
                }
                Event::Mouse(mouse::Event::CursorLeft) => {
                    state.hovered = false;
                    state.cursor_local = None;
                    if state.is_animating() {
                        shell.request_redraw();
                    }
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    let over = cursor.is_over(bounds);
                    if over != state.hovered {
                        state.hovered = over;
                        shell.request_redraw();
                    }
                    if let Some(local) = cursor.position_in(bounds) {
                        state.cursor_local = Some(local);
                    }
                    if (state.pressed || state.drag_up_emitted || state.swipe_dragging)
                        && crate::app::should_abort_orphaned_drag(state.press_epoch, event)
                    {
                        state.reset_interaction();
                        shell.request_redraw();
                    } else if state.pressed
                        && let Some(start_win) = state.press_start_win
                        && let Some(win) = cursor.position()
                    {
                        state.pull_x = (win.x - start_win.x) * self.pull_scale_x;
                        state.pull_y = (win.y - start_win.y) * self.pull_scale_y;
                        state.pull_vx = 0.0;
                        state.pull_vy = 0.0;
                        state.cursor_local = Some(Point::new(win.x - bounds.x, win.y - bounds.y));

                        if self.drag_up_start_msg.is_some() || self.swipe_up_msg.is_some() {
                            let pulled = win.y - start_win.y;
                            if let Some(drag_fn) = self.drag_up_start_msg {
                                if pulled < -8.0 && !state.drag_up_emitted {
                                    state.drag_up_emitted = true;
                                    state.swipe_triggered_drag = true;
                                    state.swipe_dragging = true;
                                    shell.publish(drag_fn(start_win.y, win.y));
                                } else if state.drag_up_emitted {
                                    state.swipe_dragging = true;
                                }
                            } else if self.swipe_up_msg.is_some() {
                                if pulled.abs() > 8.0 {
                                    state.swipe_dragging = true;
                                }
                                if pulled.abs() > 14.0 {
                                    state.swipe_triggered_drag = true;
                                }
                            }
                            if state.swipe_dragging {
                                let now = Instant::now();
                                if let Some(prev_t) = state.swipe_last_t {
                                    let dt = now.duration_since(prev_t).as_secs_f32().max(0.002);
                                    let inst_v = (win.y - state.swipe_last_y) / dt;
                                    state.swipe_vel_y = state.swipe_vel_y * 0.55 + inst_v * 0.45;
                                }
                                state.swipe_last_t = Some(now);
                                state.swipe_last_y = win.y;
                                state.swipe_raw_pull_y = pulled;
                                const MAX_LIFT: f32 = 36.0;
                                state.swipe_lift_y = if pulled < 0.0 {
                                    let up = -pulled;
                                    -MAX_LIFT * (1.0 - 1.0 / (1.0 + up / (MAX_LIFT * 2.5)))
                                } else {
                                    pulled * 0.12
                                };
                            }
                        }
                        shell.request_redraw();
                    }
                }
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                    if let Some(local) = cursor.position_in(bounds)
                        && let Some(win) = cursor.position()
                    {
                        if let Some(peek) = self.on_press_peek.as_ref() {
                            shell.publish(peek.clone());
                        }
                        state.pressed = true;
                        state.anchor_local = Some(local);
                        state.cursor_local = Some(local);
                        state.press_start_win = Some(win);
                        state.pull_x = 0.0;
                        state.pull_y = 0.0;
                        state.swipe_raw_pull_y = 0.0;
                        state.swipe_last_y = win.y;
                        state.swipe_last_t = Some(Instant::now());
                        state.swipe_dragging = false;
                        state.swipe_triggered_drag = false;
                        state.drag_up_emitted = false;
                        state.press_epoch = crate::app::left_mouse_release_epoch();
                        state.last_tick = Some(Instant::now());
                        shell.request_redraw();
                    }
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    if state.pressed || state.drag_up_emitted || state.swipe_dragging =>
                {
                    let was_drag_up = state.drag_up_emitted;
                    let was_swipe_dragging = state.swipe_dragging;
                    let was_swipe_triggered = state.swipe_triggered_drag;
                    let raw_pull = state.swipe_raw_pull_y;
                    let vel_y = state.swipe_vel_y;
                    state.release_interaction();
                    if was_drag_up {
                        suppress_child = true;
                    } else if was_swipe_dragging {
                        let triggered = (-raw_pull) > 44.0 || (vel_y < -700.0 && raw_pull < 0.0);
                        if triggered && let Some(msg) = self.swipe_up_msg.as_ref() {
                            shell.publish(msg.clone());
                        }
                    }
                    if was_swipe_triggered {
                        suppress_child = true;
                    }
                    shell.request_redraw();
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                    if bounds.contains(*position) =>
                {
                    let local = Point::new(position.x - bounds.x, position.y - bounds.y);
                    if let Some(peek) = self.on_press_peek.as_ref() {
                        shell.publish(peek.clone());
                    }
                    state.pressed = true;
                    state.hovered = true;
                    state.anchor_local = Some(local);
                    state.cursor_local = Some(local);
                    state.press_start_win = Some(*position);
                    state.pull_x = 0.0;
                    state.pull_y = 0.0;
                    state.swipe_raw_pull_y = 0.0;
                    state.swipe_last_y = position.y;
                    state.swipe_last_t = Some(Instant::now());
                    state.swipe_dragging = false;
                    state.swipe_triggered_drag = false;
                    state.drag_up_emitted = false;
                    state.press_epoch = crate::app::left_mouse_release_epoch();
                    state.last_tick = Some(Instant::now());
                    shell.request_redraw();
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    let over = bounds.contains(*position);
                    if over {
                        state.cursor_local =
                            Some(Point::new(position.x - bounds.x, position.y - bounds.y));
                    }
                    if (state.pressed || state.drag_up_emitted || state.swipe_dragging)
                        && crate::app::should_abort_orphaned_drag(state.press_epoch, event)
                    {
                        state.reset_interaction();
                        shell.request_redraw();
                    } else if state.pressed
                        && let Some(start_win) = state.press_start_win
                    {
                        state.pull_x = (position.x - start_win.x) * self.pull_scale_x;
                        state.pull_y = (position.y - start_win.y) * self.pull_scale_y;
                        state.pull_vx = 0.0;
                        state.pull_vy = 0.0;
                        state.cursor_local =
                            Some(Point::new(position.x - bounds.x, position.y - bounds.y));

                        if self.drag_up_start_msg.is_some() || self.swipe_up_msg.is_some() {
                            let pulled = position.y - start_win.y;
                            if let Some(drag_fn) = self.drag_up_start_msg {
                                if pulled < -8.0 && !state.drag_up_emitted {
                                    state.drag_up_emitted = true;
                                    state.swipe_triggered_drag = true;
                                    state.swipe_dragging = true;
                                    shell.publish(drag_fn(start_win.y, position.y));
                                } else if state.drag_up_emitted {
                                    state.swipe_dragging = true;
                                }
                            } else if self.swipe_up_msg.is_some() {
                                if pulled.abs() > 8.0 {
                                    state.swipe_dragging = true;
                                }
                                if pulled.abs() > 14.0 {
                                    state.swipe_triggered_drag = true;
                                }
                            }
                            if state.swipe_dragging {
                                let now = Instant::now();
                                if let Some(prev_t) = state.swipe_last_t {
                                    let dt = now.duration_since(prev_t).as_secs_f32().max(0.002);
                                    let inst_v = (position.y - state.swipe_last_y) / dt;
                                    state.swipe_vel_y = state.swipe_vel_y * 0.55 + inst_v * 0.45;
                                }
                                state.swipe_last_t = Some(now);
                                state.swipe_last_y = position.y;
                                state.swipe_raw_pull_y = pulled;
                                const MAX_LIFT: f32 = 36.0;
                                state.swipe_lift_y = if pulled < 0.0 {
                                    let up = -pulled;
                                    -MAX_LIFT * (1.0 - 1.0 / (1.0 + up / (MAX_LIFT * 2.5)))
                                } else {
                                    pulled * 0.12
                                };
                            }
                        }
                        shell.request_redraw();
                    }
                }
                Event::Touch(
                    iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
                ) if state.pressed || state.drag_up_emitted || state.swipe_dragging => {
                    let was_drag_up = state.drag_up_emitted;
                    let was_swipe_dragging = state.swipe_dragging;
                    let was_swipe_triggered = state.swipe_triggered_drag;
                    let raw_pull = state.swipe_raw_pull_y;
                    let vel_y = state.swipe_vel_y;
                    state.reset_interaction();
                    if was_drag_up {
                        suppress_child = true;
                    } else if was_swipe_dragging {
                        let triggered = (-raw_pull) > 44.0 || (vel_y < -700.0 && raw_pull < 0.0);
                        if triggered && let Some(msg) = self.swipe_up_msg.as_ref() {
                            shell.publish(msg.clone());
                        }
                    }
                    if was_swipe_triggered {
                        suppress_child = true;
                    }
                    shell.request_redraw();
                }
                Event::Window(iced::window::Event::Unfocused)
                    if state.pressed || state.drag_up_emitted || state.swipe_dragging =>
                {
                    state.reset_interaction();
                    shell.request_redraw();
                }
                _ => {}
            }
            if let Some(ref slot) = self.drag_offset_out {
                let (_, _, tx, ty) = kmp_jelly_transform(
                    state.pull_x,
                    state.pull_y,
                    state.press,
                    bounds.width,
                    bounds.height,
                );
                slot.set(tx, ty + state.swipe_lift_y);
            }
        }

        if !suppress_child
            && let (Some(child_tree), Some(child_layout)) =
                (tree.children.first_mut(), layout.children().next())
        {
            self.content.as_widget_mut().update(
                child_tree,
                event,
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first(), layout.children().next())
        {
            self.content.as_widget().mouse_interaction(
                child_tree,
                child_layout,
                cursor,
                viewport,
                renderer,
            )
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        core_check();
        let bounds = layout.bounds();
        if self.panel_alpha <= 0.001 {
            return;
        }
        let state = tree.state.downcast_ref::<LiquidGlassAnimState>();

        let (scale_x, scale_y, tx, ty, frac_x, frac_y) = if self.interactive {
            let (sx, sy, tx, ty) = kmp_jelly_transform(
                state.pull_x,
                state.pull_y,
                state.press,
                bounds.width,
                bounds.height,
            );
            let anchor_local = state
                .anchor_local
                .unwrap_or(Point::new(bounds.width * 0.5, bounds.height * 0.5));
            (
                sx * self.panel_scale_x,
                sy * self.panel_scale_y,
                tx,
                ty,
                (anchor_local.x / bounds.width.max(1.0)).clamp(0.0, 1.0),
                (anchor_local.y / bounds.height.max(1.0)).clamp(0.0, 1.0),
            )
        } else {
            (
                self.panel_scale_x,
                self.panel_scale_y,
                0.0,
                0.0,
                self.panel_origin_x,
                self.panel_origin_y,
            )
        };
        let total_ty = ty + state.swipe_lift_y;
        if let Some(ref slot) = self.drag_offset_out {
            slot.set(tx, total_ty);
        }

        let deformed_w = (bounds.width * scale_x).max(1.0);
        let deformed_h = (bounds.height * scale_y).max(1.0);
        let deformed_bounds = Rectangle::new(
            Point::new(
                bounds.x + frac_x * (bounds.width - deformed_w) + tx,
                bounds.y + frac_y * (bounds.height - deformed_h) + total_ty,
            ),
            Size::new(deformed_w, deformed_h),
        );

        let touch_local = state
            .cursor_local
            .or_else(|| cursor.position_in(bounds))
            .map(|p| [p.x * scale_x, p.y * scale_y])
            .unwrap_or([deformed_w * 0.5, deformed_h * 0.5]);
        let held_press = state.press.max(state.hover * 0.4).clamp(0.0, 1.0);

        let pad = 40.0;
        let min_x = bounds.x.min(deformed_bounds.x) - pad;
        let min_y = bounds.y.min(deformed_bounds.y) - pad;
        let max_x = (bounds.x + bounds.width).max(deformed_bounds.x + deformed_bounds.width) + pad;
        let max_y =
            (bounds.y + bounds.height).max(deformed_bounds.y + deformed_bounds.height) + pad;
        let layer_bounds = Rectangle::new(
            Point::new(min_x.max(viewport.x), min_y.max(viewport.y)),
            Size::new(
                (max_x.min(viewport.x + viewport.width) - min_x.max(viewport.x)).max(1.0),
                (max_y.min(viewport.y + viewport.height) - min_y.max(viewport.y)).max(1.0),
            ),
        );

        let prim = LiquidGlassPrimitive {
            id: state.id,
            capture_layer: self.capture_layer,
            mode: self.mode,
            corner_radius: self.corner_radius,
            touch_local,
            press: held_press,
            border_alpha: self.border_alpha,
            fallback_rgb: self.fallback_rgb,
            fallback_alpha: self.fallback_alpha,
            panel_alpha: self.panel_alpha,
        };

        struct PrimitiveProgram(LiquidGlassPrimitive);

        impl shader::Program<()> for PrimitiveProgram {
            type State = ();
            type Primitive = LiquidGlassPrimitive;

            fn draw(
                &self,
                _state: &Self::State,
                _cursor: mouse::Cursor,
                _bounds: Rectangle,
            ) -> Self::Primitive {
                self.0.clone()
            }
        }

        let prim_shader = iced::widget::shader(PrimitiveProgram(prim));
        let prim_node =
            layout::Node::new(deformed_bounds.size()).move_to(deformed_bounds.position());
        let prim_tree = Tree {
            tag: Widget::<(), iced::Theme, iced::Renderer>::tag(&prim_shader),
            state: Widget::<(), iced::Theme, iced::Renderer>::state(&prim_shader),
            children: Vec::new(),
        };
        renderer.with_layer(layer_bounds, |r| {
            Widget::<(), iced::Theme, iced::Renderer>::draw(
                &prim_shader,
                &prim_tree,
                r,
                theme,
                style,
                Layout::new(&prim_node),
                cursor,
                &layer_bounds,
            );
        });

        if self.panel_alpha <= 0.01 {
            return;
        }
        let tr = if !self.interactive
            && ((self.panel_scale_x - 1.0).abs() > 0.001
                || (self.panel_scale_y - 1.0).abs() > 0.001)
        {
            let ox = bounds.x + frac_x * bounds.width;
            let oy = bounds.y + frac_y * bounds.height;
            Transformation::translate(ox, oy)
                * Transformation::scale(scale_x.min(scale_y))
                * Transformation::translate(-ox, -oy)
        } else {
            kmp_child_transform(bounds, deformed_bounds, scale_x, scale_y)
        };

        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first(), layout.children().next())
        {
            let near_identity = (scale_x - 1.0).abs() < 0.002
                && (scale_y - 1.0).abs() < 0.002
                && (deformed_bounds.x - bounds.x).abs() < 0.35
                && (deformed_bounds.y - bounds.y).abs() < 0.35;
            renderer.with_layer(layer_bounds, |r| {
                if near_identity {
                    self.content.as_widget().draw(
                        child_tree,
                        r,
                        theme,
                        style,
                        child_layout,
                        cursor,
                        &layer_bounds,
                    );
                } else {
                    r.with_transformation(tr, |r| {
                        self.content.as_widget().draw(
                            child_tree,
                            r,
                            theme,
                            style,
                            child_layout,
                            cursor,
                            &layer_bounds,
                        );
                    });
                }
            });
        }
    }
}

const fn core_check() {}

impl<'a, Message: Clone + 'a> From<LiquidGlassWidget<'a, Message>>
    for Element<'a, Message, iced::Theme, iced::Renderer>
{
    fn from(w: LiquidGlassWidget<'a, Message>) -> Self {
        Element::new(w)
    }
}

/// Translates child layout/hit-testing/rendering by the latest [`SharedDragOffset`],
/// used so Search Suggestions smoothly follow a rubber-band dragged Search Box.
pub fn follow_drag_offset<'a, Message: 'a>(
    content: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
    slot: SharedDragOffset,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    struct FollowDragOffsetWidget<'a, Message> {
        content: Element<'a, Message, iced::Theme, iced::Renderer>,
        slot: SharedDragOffset,
    }

    fn shifted_cursor(cursor: mouse::Cursor, tx: f32, ty: f32) -> mouse::Cursor {
        match cursor {
            mouse::Cursor::Available(p) => mouse::Cursor::Available(Point::new(p.x - tx, p.y - ty)),
            other => other,
        }
    }

    impl<Message> Widget<Message, iced::Theme, iced::Renderer> for FollowDragOffsetWidget<'_, Message> {
        fn children(&self) -> Vec<Tree> {
            vec![Tree::new(&self.content)]
        }

        fn diff(&self, tree: &mut Tree) {
            tree.diff_children(std::slice::from_ref(&self.content));
        }

        fn size(&self) -> Size<Length> {
            self.content.as_widget().size()
        }

        fn layout(
            &mut self,
            tree: &mut Tree,
            renderer: &iced::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            self.content
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, limits)
        }

        fn operate(
            &mut self,
            tree: &mut Tree,
            layout: Layout<'_>,
            renderer: &iced::Renderer,
            operation: &mut dyn iced::advanced::widget::Operation,
        ) {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                layout,
                renderer,
                operation,
            );
        }

        fn update(
            &mut self,
            tree: &mut Tree,
            event: &Event,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            renderer: &iced::Renderer,
            clipboard: &mut dyn Clipboard,
            shell: &mut Shell<'_, Message>,
            viewport: &Rectangle,
        ) {
            let (tx, ty) = self.slot.get();
            if matches!(
                event,
                Event::Window(iced::window::Event::RedrawRequested(_))
            ) && (tx.abs() > 0.05 || ty.abs() > 0.05)
            {
                shell.request_redraw();
            }
            let shifted_vp = Rectangle::new(
                Point::new(viewport.x - tx, viewport.y - ty),
                viewport.size(),
            );
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                layout,
                shifted_cursor(cursor, tx, ty),
                renderer,
                clipboard,
                shell,
                &shifted_vp,
            );
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
            renderer: &iced::Renderer,
        ) -> mouse::Interaction {
            let (tx, ty) = self.slot.get();
            let shifted_vp = Rectangle::new(
                Point::new(viewport.x - tx, viewport.y - ty),
                viewport.size(),
            );
            self.content.as_widget().mouse_interaction(
                &tree.children[0],
                layout,
                shifted_cursor(cursor, tx, ty),
                &shifted_vp,
                renderer,
            )
        }

        fn draw(
            &self,
            tree: &Tree,
            renderer: &mut iced::Renderer,
            theme: &iced::Theme,
            style: &renderer::Style,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
        ) {
            use iced::advanced::Renderer as _;
            let (tx, ty) = self.slot.get();
            let shifted_vp = Rectangle::new(
                Point::new(viewport.x - tx, viewport.y - ty),
                viewport.size(),
            );
            renderer.with_translation(iced::Vector::new(tx, ty), |r| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    r,
                    theme,
                    style,
                    layout,
                    shifted_cursor(cursor, tx, ty),
                    &shifted_vp,
                );
            });
        }
    }

    Element::new(FollowDragOffsetWidget {
        content: content.into(),
        slot,
    })
}

// Keep unused import suppression clean
const _: fn() = || {
    fn _check<T: MaybeSend>(_v: T) {}
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_structs_are_std140_16_byte_aligned() {
        assert_eq!(std::mem::size_of::<AmbientUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<LiquidGlassUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<BlurUniforms>() % 16, 0);
        assert!(AMBIENT_OKLAB_WGSL.contains("oklab_to_linear"));
        assert!(LIQUID_GLASS_WGSL.contains("sd_round"));
        assert!(LIQUID_GLASS_BLUR_WGSL.contains("fs_main"));
    }

    #[test]
    fn shared_drag_offset_roundtrips_finely() {
        let slot = SharedDragOffset::new();
        assert_eq!(slot.get(), (0.0, 0.0));
        slot.set(-14.25, 9.75);
        assert_eq!(slot.get(), (-14.25, 9.75));
    }

    #[test]
    fn liquid_glass_rubber_and_jelly_physics_match_kmp() {
        assert!((kmp_rubber(0.0, 50.0) - 0.0).abs() < 1e-5);
        let r_half = kmp_rubber(50.0, 50.0);
        assert!((r_half - 50.0 * (1.0 - 1.0 / 1.6)).abs() < 1e-4);
        assert!(kmp_rubber(-5000.0, 50.0) > -50.0);

        let (sx0, sy0, tx0, ty0) = kmp_jelly_transform(0.0, 0.0, 0.0, 200.0, 68.0);
        assert!((sx0 - 1.0).abs() < 1e-5);
        assert!((sy0 - 1.0).abs() < 1e-5);
        assert!((tx0 - 0.0).abs() < 1e-5);
        assert!((ty0 - 0.0).abs() < 1e-5);

        let (sx_p, sy_p, _, _) = kmp_jelly_transform(0.0, 0.0, 1.0, 200.0, 68.0);
        assert!(sx_p > 1.01 && sy_p > 1.01);

        let (sx_drag, sy_drag, tx_drag, ty_drag) =
            kmp_jelly_transform(40.0, -30.0, 1.0, 200.0, 68.0);
        assert!(sx_drag > 1.0 && sy_drag > 1.0);
        assert!(tx_drag > 0.0 && ty_drag < 0.0);

        let d = LiquidGlassMode::Default.params();
        let c = LiquidGlassMode::Clear.params();
        let f = LiquidGlassMode::Frosted.params();
        assert_eq!(d.tint_mul, 0.60);
        assert_eq!(c.see_through, 1.0);
        assert_eq!(f.sigma, 16.0);
        let expected_small = if cfg!(target_os = "linux") { 3 } else { 2 };
        assert_eq!(tier_blur_scale(LiquidGlassMode::Default), expected_small);
        assert_eq!(tier_blur_scale(LiquidGlassMode::Clear), expected_small);
        assert_eq!(tier_blur_scale(LiquidGlassMode::Frosted), 4);
    }

    #[test]
    fn child_transform_stays_strictly_inside_deformed_bounds() {
        for &(w, h) in &[(44.0_f32, 44.0_f32), (560.0, 48.0), (1100.0, 68.0)] {
            let bounds = Rectangle::new(Point::new(100.0, 120.0), Size::new(w, h));
            for &(pull_x, pull_y) in &[
                (0.0_f32, 80.0_f32),
                (80.0, 0.0),
                (-90.0, -70.0),
                (120.0, 90.0),
            ] {
                let (sx, sy, tx, ty) = kmp_jelly_transform(pull_x, pull_y, 1.0, w, h);
                let dw = (w * sx).max(1.0);
                let dh = (h * sy).max(1.0);
                for &fx in &[0.0_f32, 0.5, 1.0] {
                    for &fy in &[0.0_f32, 0.5, 1.0] {
                        let def_b = Rectangle::new(
                            Point::new(
                                bounds.x + fx * (w - dw) + tx,
                                bounds.y + fy * (h - dh) + ty,
                            ),
                            Size::new(dw, dh),
                        );
                        let tr = kmp_child_transform(bounds, def_b, sx, sy);
                        for &(px, py) in &[
                            (bounds.x, bounds.y),
                            (bounds.x + w, bounds.y),
                            (bounds.x, bounds.y + h),
                            (bounds.x + w, bounds.y + h),
                        ] {
                            let pt = Point::new(px, py) * tr;
                            assert!(
                                pt.x >= def_b.x - 0.05 && pt.x <= def_b.x + dw + 0.05,
                                "x out of bounds for ({w}x{h}) pull ({pull_x},{pull_y}): {} vs [{}, {}]",
                                pt.x,
                                def_b.x,
                                def_b.x + dw
                            );
                            assert!(
                                pt.y >= def_b.y - 0.05 && pt.y <= def_b.y + dh + 0.05,
                                "y out of bounds for ({w}x{h}) pull ({pull_x},{pull_y}): {} vs [{}, {}]",
                                pt.y,
                                def_b.y,
                                def_b.y + dh
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn coalesce_copy_rects_keeps_top_and_bottom_bars_separate_and_merges_neighbors() {
        let slot = |src_x, src_y, end_x, end_y| SlotDrawMeta {
            slot_idx: 0,
            capture_layer: 0,
            is_frosted: false,
            src_x,
            src_y,
            end_x,
            end_y,
            bx0: 0,
            by0: 0,
            bw: 1,
            bh: 1,
        };
        let mut rects = coalesce_copy_rects(
            &[
                slot(100, 10, 500, 70),
                slot(510, 10, 560, 70),
                slot(80, 980, 920, 1060),
            ],
            1920,
            1080,
        );
        rects.sort_unstable();
        assert_eq!(rects, vec![(80, 980, 920, 1060), (100, 10, 560, 70)]);
    }

    #[test]
    fn slots_for_capture_layer_isolates_base_and_overlay_glass_regions() {
        let make = |slot_idx, capture_layer, src_x, src_y, end_x, end_y| SlotDrawMeta {
            slot_idx,
            capture_layer,
            is_frosted: false,
            src_x,
            src_y,
            end_x,
            end_y,
            bx0: 0,
            by0: 0,
            bw: 1,
            bh: 1,
        };
        let all = vec![
            make(0, 0, 100, 10, 500, 70),
            make(1, 1, 16, 16, 56, 56),
            make(2, 1, 1800, 1000, 1904, 1064),
        ];
        let base_only = slots_for_capture_layer(&all, 0);
        assert_eq!(base_only.len(), 1);
        assert_eq!(base_only[0].slot_idx, 0);

        let overlay_only = slots_for_capture_layer(&all, 1);
        assert_eq!(overlay_only.len(), 2);
        let mut rects = coalesce_copy_rects(&overlay_only, 1920, 1080);
        rects.sort_unstable();
        assert_eq!(rects, vec![(16, 16, 56, 56), (1800, 1000, 1904, 1064)]);
    }

    #[test]
    fn liquid_glass_slots_signature_tracks_bounds_and_rejects_multilayer() {
        let make = |slot_idx, capture_layer, is_frosted, src_x, src_y, end_x, end_y| SlotDrawMeta {
            slot_idx,
            capture_layer,
            is_frosted,
            src_x,
            src_y,
            end_x,
            end_y,
            bx0: 0,
            by0: 0,
            bw: 1,
            bh: 1,
        };
        assert_eq!(liquid_glass_slots_signature(&[], 1920, 1080), None);

        let single_a = vec![
            make(0, 0, false, 10, 10, 100, 50),
            make(1, 0, false, 200, 10, 400, 50),
        ];
        let single_b = vec![
            make(0, 0, false, 12, 10, 100, 50),
            make(1, 0, false, 200, 10, 400, 50),
        ];
        let sig_a = liquid_glass_slots_signature(&single_a, 1920, 1080);
        let sig_b = liquid_glass_slots_signature(&single_b, 1920, 1080);
        let sig_resize = liquid_glass_slots_signature(&single_a, 1280, 720);
        assert!(sig_a.is_some());
        assert_eq!(sig_a.unwrap().1, 0);
        assert_ne!(sig_a, sig_b);
        assert_ne!(sig_a, sig_resize);

        let multilayer = vec![
            make(0, 0, false, 10, 10, 100, 50),
            make(1, 1, false, 200, 10, 400, 50),
        ];
        assert_eq!(liquid_glass_slots_signature(&multilayer, 1920, 1080), None);
    }

    #[test]
    fn tier_blur_scale_for_adapts_to_2k_resolution() {
        let low = tier_blur_scale_for(LiquidGlassMode::Default, 1280, 820);
        let qhd = tier_blur_scale_for(LiquidGlassMode::Default, 2560, 1440);
        assert!(qhd >= low);
        #[cfg(target_os = "linux")]
        assert_eq!(qhd, 4);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(qhd, 3);
        assert_eq!(tier_blur_scale_for(LiquidGlassMode::Frosted, 2560, 1440), 4,);
        assert_eq!(
            tier_blur_scale_for(LiquidGlassMode::Frosted, 2560, 1440),
            tier_blur_scale_for(LiquidGlassMode::Frosted, 1280, 820),
        );
    }

    #[test]
    fn slots_for_capture_layer_isolates_page_mini_player_and_overlay() {
        let make = |slot_idx: u32, capture_layer: u8, y: u32| SlotDrawMeta {
            slot_idx,
            capture_layer,
            is_frosted: false,
            src_x: 10,
            src_y: y,
            end_x: 200,
            end_y: y + 48,
            bx0: 0,
            by0: 0,
            bw: 1,
            bh: 1,
        };
        let slots = vec![make(0, 0, 80), make(1, 1, 740), make(2, 2, 700)];
        let page = slots_for_capture_layer(&slots, 0);
        let chrome = slots_for_capture_layer(&slots, 1);
        let overlay = slots_for_capture_layer(&slots, 2);
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].slot_idx, 0);
        assert_eq!(chrome.len(), 1);
        assert_eq!(chrome[0].slot_idx, 1);
        assert_eq!(overlay.len(), 1);
        assert_eq!(overlay[0].slot_idx, 2);
    }

    #[test]
    fn layer1_temporal_reuse_disabled_on_android_zero_scroll_delay() {
        assert!(!allow_layer1_temporal_reuse(true, false, true));
        assert!(!allow_layer1_temporal_reuse(true, false, false));
        assert!(allow_layer1_temporal_reuse(false, true, true));
        assert!(!allow_layer1_temporal_reuse(false, false, true));
    }

    #[test]
    fn android_adaptive_ambient_quality_and_cadence_scale_by_tier() {
        use rl_platform::android_os::AndroidGraphicsTier;
        let low =
            ambient_offscreen_dimensions_for(1280.0, 720.0, true, false, AndroidGraphicsTier::Low);
        let med = ambient_offscreen_dimensions_for(
            1280.0,
            720.0,
            true,
            false,
            AndroidGraphicsTier::Medium,
        );
        let high =
            ambient_offscreen_dimensions_for(1280.0, 720.0, true, false, AndroidGraphicsTier::High);
        assert_eq!(low, (128, 72));
        assert!(med.0 > low.0 && med.1 > low.1);
        assert!(high.0 > med.0 && high.1 > med.1);
        assert_eq!(
            high,
            ambient_offscreen_dimensions_for(1280.0, 720.0, false, false, AndroidGraphicsTier::Low)
        );
        let c_low = ambient_offscreen_cadence_for(false, true, false, AndroidGraphicsTier::Low);
        let c_med = ambient_offscreen_cadence_for(false, true, false, AndroidGraphicsTier::Medium);
        let c_high = ambient_offscreen_cadence_for(false, true, false, AndroidGraphicsTier::High);
        assert!((c_low - 0.160).abs() < 1e-4);
        assert!(c_med < c_low);
        assert!(c_high < c_med);
    }

    #[test]
    fn liquid_glass_pull_up_release_and_orphan_reset_swipe_lift() {
        let mut st = LiquidGlassAnimState {
            pressed: true,
            drag_up_emitted: true,
            swipe_dragging: true,
            swipe_triggered_drag: true,
            pull_y: -80.0,
            swipe_lift_y: -26.0,
            press_start_win: Some(Point::new(100.0, 500.0)),
            ..Default::default()
        };
        st.release_interaction();
        assert!(!st.pressed);
        assert!(!st.swipe_dragging);
        assert!(!st.drag_up_emitted);
        assert!(st.press_start_win.is_none());
        for _ in 0..80 {
            st.step(0.016);
        }
        assert_eq!(st.swipe_lift_y, 0.0);
        assert_eq!(st.pull_y, 0.0);

        st.pressed = true;
        st.drag_up_emitted = true;
        st.swipe_dragging = true;
        st.swipe_lift_y = -24.0;
        st.pull_y = -70.0;
        st.reset_interaction();
        assert!(!st.pressed);
        assert!(!st.swipe_dragging);
        assert!(!st.drag_up_emitted);
        for _ in 0..80 {
            st.step(0.016);
        }
        assert_eq!(st.swipe_lift_y, 0.0);
        assert_eq!(st.pull_y, 0.0);
    }

    #[test]
    fn cosmic_story_slide_params_are_distinct_and_mix_cleanly() {
        assert_eq!(std::mem::size_of::<CosmicStoryUniforms>(), 192);
        let presets: Vec<CosmicStorySlideParams> = (0..13)
            .map(|i| CosmicStorySlideParams::for_slide(i, "INFP"))
            .collect();
        for i in 0..presets.len() {
            let p = presets[i];
            let next = presets[(i + 1) % presets.len()];
            let diff = (p.rim[0] - next.rim[0]).abs()
                + (p.rim[1] - next.rim[1]).abs()
                + (p.rim[2] - next.rim[2]).abs()
                + (p.horizon_weight - next.horizon_weight).abs()
                + (p.vortex_weight - next.vortex_weight).abs()
                + (p.nebula_weight - next.nebula_weight).abs()
                + (p.horizon_geom[0] - next.horizon_geom[0]).abs()
                + (p.vortex_geom[2] - next.vortex_geom[2]).abs();
            assert!(
                diff > 0.05,
                "slides {i} and {} should have distinct visual presets",
                (i + 1) % presets.len()
            );
            let mid = CosmicStorySlideParams::mix(p, next, 0.5);
            let u = CosmicStoryUniforms::from_params(&mid, 1440.0, 900.0, 3.25, 0.85);
            assert!(
                bytemuck::cast_slice::<CosmicStoryUniforms, f32>(&[u])
                    .iter()
                    .all(|v| v.is_finite()),
                "mixed uniforms must stay finite"
            );
        }
    }
}
