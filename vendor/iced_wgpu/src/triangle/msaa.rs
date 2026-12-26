use crate::core::{Point, Rectangle, Size, Transformation};
use crate::graphics;

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone)]
pub struct Pipeline {
    format: wgpu::TextureFormat,
    sampler: wgpu::Sampler,
    raw: wgpu::RenderPipeline,
    constant_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    sample_count: u32,
    targets: Arc<RwLock<Option<Targets>>>,
    used_this_frame: Arc<AtomicBool>,
    idle_frames: Arc<AtomicU32>,
}

impl Pipeline {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        antialiasing: graphics::Antialiasing,
    ) -> Pipeline {
        let sampler =
            device.create_sampler(&wgpu::SamplerDescriptor::default());

        let constant_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("iced_wgpu::triangle:msaa uniforms layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(
                            wgpu::SamplerBindingType::NonFiltering,
                        ),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });

        let texture_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("iced_wgpu::triangle::msaa texture layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float {
                            filterable: false,
                        },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }],
            });

        let layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("iced_wgpu::triangle::msaa pipeline layout"),
                push_constant_ranges: &[],
                bind_group_layouts: &[&constant_layout, &texture_layout],
            });

        let shader =
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("iced_wgpu triangle blit_shader"),
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(
                    include_str!("../shader/blit.wgsl"),
                )),
            });

        let pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("iced_wgpu::triangle::msaa pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options:
                        wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(
                            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
                        ),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options:
                        wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Cw,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: 1,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview: None,
                cache: None,
            });

        Self {
            format,
            sampler,
            raw: pipeline,
            constant_layout,
            texture_layout,
            sample_count: antialiasing.sample_count(),
            targets: Arc::new(RwLock::new(None)),
            used_this_frame: Arc::new(AtomicBool::new(false)),
            idle_frames: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn trim(&self) -> bool {
        if Self::should_drop_after_idle(
            &self.used_this_frame,
            &self.idle_frames,
        ) {
            self.targets
                .write()
                .expect("Write MSAA targets")
                .take()
                .is_some()
        } else {
            false
        }
    }

    const IDLE_TRIM_FRAMES: u32 = 2;

    fn should_drop_after_idle(
        used_this_frame: &AtomicBool,
        idle_frames: &AtomicU32,
    ) -> bool {
        if used_this_frame.swap(false, Ordering::AcqRel) {
            idle_frames.store(0, Ordering::Release);
            false
        } else {
            let idle = idle_frames.fetch_add(1, Ordering::AcqRel) + 1;
            if idle >= Self::IDLE_TRIM_FRAMES {
                idle_frames.store(0, Ordering::Release);
                true
            } else {
                false
            }
        }
    }

    fn targets(
        &self,
        device: &wgpu::Device,
        region_size: Size<u32>,
        max_size: Size<u32>,
    ) -> Targets {
        self.used_this_frame.store(true, Ordering::Release);
        self.idle_frames.store(0, Ordering::Release);
        let max_w = max_size.width.max(1);
        let max_h = max_size.height.max(1);
        let req_w = region_size.width.clamp(1, max_w);
        let req_h = region_size.height.clamp(1, max_h);
        let alloc_w = req_w.next_multiple_of(64).min(max_w).max(req_w);
        let alloc_h = req_h.next_multiple_of(64).min(max_h).max(req_h);
        let req_area = u64::from(alloc_w).saturating_mul(u64::from(alloc_h)).max(256 * 256);
        let mut targets = self.targets.write().expect("Write MSAA targets");

        let fits = targets.as_ref().is_some_and(|t| {
            req_w <= t.size.width
                && req_h <= t.size.height
                && u64::from(t.size.width).saturating_mul(u64::from(t.size.height))
                    <= req_area.saturating_mul(4)
        });
        if !fits {
            *targets = Some(Targets::new(
                device,
                self.format,
                &self.texture_layout,
                self.sample_count,
                Size::new(alloc_w, alloc_h),
            ));
        }

        targets.as_ref().unwrap().clone()
    }

    pub fn current_target_size(&self) -> Size<u32> {
        self.targets
            .read()
            .expect("Read MSAA targets")
            .as_ref()
            .map_or(Size::new(1, 1), |t| t.size)
    }

    pub fn render_pass<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
    ) -> wgpu::RenderPass<'a> {
        self.used_this_frame.store(true, Ordering::Release);
        self.idle_frames.store(0, Ordering::Release);
        let targets = self.targets.read().expect("Read MSAA targets");
        let targets = targets.as_ref().unwrap();

        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("iced_wgpu.triangle.render_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.attachment,
                depth_slice: None,
                resolve_target: Some(&targets.resolve),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        })
    }
}

#[derive(Debug, Clone)]
struct Targets {
    attachment: wgpu::TextureView,
    resolve: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    size: Size<u32>,
}

impl Targets {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        texture_layout: &wgpu::BindGroupLayout,
        sample_count: u32,
        size: Size<u32>,
    ) -> Targets {
        let extent = wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        };

        let attachment = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("iced_wgpu::triangle::msaa attachment"),
            size: extent,
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });

        let resolve = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("iced_wgpu::triangle::msaa resolve target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });

        let attachment =
            attachment.create_view(&wgpu::TextureViewDescriptor::default());

        let resolve =
            resolve.create_view(&wgpu::TextureViewDescriptor::default());

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("iced_wgpu::triangle::msaa texture bind group"),
            layout: texture_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&resolve),
            }],
        });

        Targets {
            attachment,
            resolve,
            bind_group,
            size,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct BlitUniforms {
    uv_scale: [f32; 2],
    ndc_min: [f32; 2],
    ndc_size: [f32; 2],
    _pad: [f32; 2],
}

pub struct State {
    uniforms: wgpu::Buffer,
    constants: wgpu::BindGroup,
    last_uniforms: Option<BlitUniforms>,
    region: Rectangle<u32>,
}

impl State {
    pub fn new(device: &wgpu::Device, pipeline: &Pipeline) -> Self {
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("iced_wgpu::triangle::msaa uniforms"),
            size: std::mem::size_of::<BlitUniforms>() as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });

        let constants = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("iced_wgpu::triangle::msaa uniforms bind group"),
            layout: &pipeline.constant_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Sampler(&pipeline.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: uniforms.as_entire_binding(),
                },
            ],
        });

        Self {
            uniforms,
            constants,
            last_uniforms: None,
            region: Rectangle {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
        }
    }

    pub fn region(&self) -> Rectangle<u32> {
        self.region
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        pipeline: &Pipeline,
        region: Rectangle<u32>,
        target_size: Size<u32>,
    ) -> Transformation {
        let tw = target_size.width.max(1);
        let th = target_size.height.max(1);
        let rx = region.x.min(tw.saturating_sub(1));
        let ry = region.y.min(th.saturating_sub(1));
        let rw = region.width.max(1).min(tw - rx);
        let rh = region.height.max(1).min(th - ry);
        self.region = Rectangle {
            x: rx,
            y: ry,
            width: rw,
            height: rh,
        };

        let targets = pipeline.targets(device, Size::new(rw, rh), target_size);

        let tw_f = tw as f32;
        let th_f = th as f32;
        let uniforms = BlitUniforms {
            uv_scale: [
                rw as f32 / targets.size.width.max(1) as f32,
                rh as f32 / targets.size.height.max(1) as f32,
            ],
            ndc_min: [(rx as f32 / tw_f) * 2.0 - 1.0, 1.0 - (ry as f32 / th_f) * 2.0],
            ndc_size: [(rw as f32 / tw_f) * 2.0, -(rh as f32 / th_f) * 2.0],
            _pad: [0.0; 2],
        };

        if Some(uniforms) != self.last_uniforms {
            belt.write_buffer(
                encoder,
                &self.uniforms,
                0,
                NonZeroU64::new(std::mem::size_of::<BlitUniforms>() as u64)
                    .expect("non-empty blit uniforms"),
                device,
            )
            .copy_from_slice(bytemuck::bytes_of(&uniforms));

            self.last_uniforms = Some(uniforms);
        }

        Transformation::orthographic(targets.size.width, targets.size.height)
            * Transformation::translate(-(rx as f32), -(ry as f32))
    }

    pub fn render(
        &self,
        pipeline: &Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        bounds: crate::core::Rectangle,
    ) {
        let region_f = Rectangle::new(
            Point::new(self.region.x as f32, self.region.y as f32),
            Size::new(self.region.width as f32, self.region.height as f32),
        );
        let Some(scissor) = bounds.intersection(&region_f).and_then(Rectangle::snap) else {
            return;
        };
        let target_size = target.texture().size();
        let sc_x = scissor.x.min(target_size.width);
        let sc_y = scissor.y.min(target_size.height);
        let sc_w = scissor.width.min(target_size.width.saturating_sub(sc_x));
        let sc_h = scissor.height.min(target_size.height.saturating_sub(sc_y));
        if sc_w == 0 || sc_h == 0 {
            return;
        }

        let mut render_pass =
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("iced_wgpu::triangle::msaa render pass"),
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

        render_pass.set_scissor_rect(sc_x, sc_y, sc_w, sc_h);
        render_pass.set_pipeline(&pipeline.raw);
        render_pass.set_bind_group(0, &self.constants, &[]);
        render_pass.set_bind_group(
            1,
            &pipeline
                .targets
                .read()
                .expect("Read MSAA targets")
                .as_ref()
                .unwrap()
                .bind_group,
            &[],
        );
        render_pass.draw(0..6, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msaa_idle_tracker_drops_only_after_sustained_idle_frames() {
        assert_eq!(Pipeline::IDLE_TRIM_FRAMES, 2);
        let used = AtomicBool::new(true);
        let idle = AtomicU32::new(0);

        assert!(!Pipeline::should_drop_after_idle(&used, &idle));
        assert_eq!(idle.load(Ordering::Acquire), 0);

        for _ in 1..Pipeline::IDLE_TRIM_FRAMES {
            assert!(!Pipeline::should_drop_after_idle(&used, &idle));
        }
        assert!(Pipeline::should_drop_after_idle(&used, &idle));
        assert_eq!(idle.load(Ordering::Acquire), 0);
    }
}
