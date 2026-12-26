//! Connect a window with a renderer.
use crate::core::Color;
use crate::graphics::color;
use crate::graphics::compositor;
use crate::graphics::error;
use crate::graphics::{self, Shell, Viewport};
use crate::settings::{self, Settings};
use crate::{Engine, Renderer};

use std::sync::atomic::{AtomicBool, Ordering};

static SUPPRESS_PRESENT: AtomicBool = AtomicBool::new(false);

/// Suppresses GPU swapchain presentation while the Linux main window is
/// minimized/backgrounded so X11/XWayland vsync waits never stall the UI loop.
pub fn set_suppress_present(suppress: bool) {
    SUPPRESS_PRESENT.store(suppress, Ordering::Release);
}

/// Returns whether swapchain presentation is currently suppressed.
pub fn is_present_suppressed() -> bool {
    SUPPRESS_PRESENT.load(Ordering::Acquire)
}

/// A window graphics backend for iced powered by `wgpu`.
pub struct Compositor {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    format: wgpu::TextureFormat,
    alpha_mode: wgpu::CompositeAlphaMode,
    engine: Engine,
    settings: Settings,
    format_blit: Option<FormatBlit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormatBlitMode {
    Passthrough,
    SrgbToLinear,
    LinearToSrgb,
}

impl FormatBlitMode {
    pub(crate) fn as_f32(self) -> f32 {
        match self {
            Self::Passthrough => 0.0,
            Self::SrgbToLinear => 1.0,
            Self::LinearToSrgb => 2.0,
        }
    }
}

pub(crate) fn choose_render_format(
    surface_format: wgpu::TextureFormat,
    gamma_correction: bool,
) -> wgpu::TextureFormat {
    if surface_format.is_srgb() == gamma_correction {
        surface_format
    } else if gamma_correction {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    }
}

pub(crate) fn choose_blit_mode(
    render_format: wgpu::TextureFormat,
    surface_format: wgpu::TextureFormat,
) -> FormatBlitMode {
    match (render_format.is_srgb(), surface_format.is_srgb()) {
        (false, true) => FormatBlitMode::SrgbToLinear,
        (true, false) => FormatBlitMode::LinearToSrgb,
        _ => FormatBlitMode::Passthrough,
    }
}

pub(crate) fn choose_alpha_mode(
    alpha_modes: &[wgpu::CompositeAlphaMode],
) -> wgpu::CompositeAlphaMode {
    if cfg!(any(target_os = "android", target_os = "ios"))
        && alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque)
    {
        wgpu::CompositeAlphaMode::Opaque
    } else if alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
        wgpu::CompositeAlphaMode::PreMultiplied
    } else if alpha_modes.contains(&wgpu::CompositeAlphaMode::PostMultiplied) {
        wgpu::CompositeAlphaMode::PostMultiplied
    } else if alpha_modes.contains(&wgpu::CompositeAlphaMode::Inherit) {
        wgpu::CompositeAlphaMode::Inherit
    } else {
        wgpu::CompositeAlphaMode::Auto
    }
}

struct OffscreenTarget {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

pub(crate) struct FormatBlit {
    pub(crate) render_format: wgpu::TextureFormat,
    passthrough: bool,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params_buffer: wgpu::Buffer,
    targets: Vec<OffscreenTarget>,
}

impl FormatBlit {
    pub(crate) fn new(
        device: &wgpu::Device,
        render_format: wgpu::TextureFormat,
        surface_format: wgpu::TextureFormat,
    ) -> Self {
        use wgpu::util::DeviceExt as _;

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("iced_wgpu.format_blit.sampler"),
            ..Default::default()
        });

        let blit_mode = choose_blit_mode(render_format, surface_format);
        let passthrough = blit_mode == FormatBlitMode::Passthrough;
        let params: [f32; 4] = [blit_mode.as_f32(), 0.0, 0.0, 0.0];
        let params_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("iced_wgpu.format_blit.params"),
            contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let tex_entry = wgpu::BindGroupLayoutEntry {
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
        };
        let bind_group_layout = if passthrough {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("iced_wgpu.format_blit.bind_group_layout"),
                entries: &[tex_entry],
            })
        } else {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("iced_wgpu.format_blit.bind_group_layout"),
                entries: &[
                    tex_entry,
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(
                            wgpu::SamplerBindingType::NonFiltering,
                        ),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            })
        };

        let pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("iced_wgpu.format_blit.pipeline_layout"),
                bind_group_layouts: &[&bind_group_layout],
                push_constant_ranges: &[],
            });

        let shader =
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("iced_wgpu.format_blit.shader"),
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(
                    include_str!("../shader/format_blit.wgsl"),
                )),
            });

        let pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("iced_wgpu.format_blit.pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options:
                        wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(if passthrough {
                        "fs_passthrough"
                    } else {
                        "fs_main"
                    }),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: surface_format,
                        blend: None,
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
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            });

        Self {
            render_format,
            passthrough,
            pipeline,
            bind_group_layout,
            sampler,
            params_buffer,
            targets: Vec::new(),
        }
    }

    fn acquire_target(&mut self, device: &wgpu::Device, width: u32, height: u32) -> usize {
        if let Some(idx) = self
            .targets
            .iter()
            .position(|t| t.width == width && t.height == height)
        {
            return idx;
        }
        if self.targets.len() >= 1 {
            drop(self.targets.remove(0));
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("iced_wgpu.format_blit.offscreen"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.render_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = if self.passthrough {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("iced_wgpu.format_blit.bind_group"),
                layout: &self.bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            })
        } else {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("iced_wgpu.format_blit.bind_group"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.params_buffer.as_entire_binding(),
                    },
                ],
            })
        };
        self.targets.push(OffscreenTarget {
            width,
            height,
            texture,
            view,
            bind_group,
        });
        self.targets.len() - 1
    }

    pub(crate) fn render_to_view(
        &mut self,
        renderer: &mut Renderer,
        background_color: Color,
        target_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        viewport: &Viewport,
    ) -> wgpu::SubmissionIndex {
        let idx = self.acquire_target(&renderer.engine.device, width, height);
        let render_format = self.render_format;
        let target = &self.targets[idx];
        let pipeline = &self.pipeline;
        let draw_blit = |pass: &mut wgpu::RenderPass<'_>| {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &target.bind_group, &[]);
            pass.draw(0..3, 0..1);
        };
        let fused = self.passthrough.then_some(crate::FusedFinalPass {
            target_view,
            draw_blit: &draw_blit,
        });
        renderer.present_with_fused_blit(
            Some(background_color),
            render_format,
            &target.view,
            viewport,
            fused,
            |encoder| {
                let _ = &target.texture;
                let mut pass =
                    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("iced_wgpu.format_blit.pass"),
                        color_attachments: &[Some(
                            wgpu::RenderPassColorAttachment {
                                view: target_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(
                                        wgpu::Color::TRANSPARENT,
                                    ),
                                    store: wgpu::StoreOp::Store,
                                },
                            },
                        )],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                draw_blit(&mut pass);
            },
        )
    }
}

/// A compositor error.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    /// The surface creation failed.
    #[error("the surface creation failed: {0}")]
    SurfaceCreationFailed(#[from] wgpu::CreateSurfaceError),
    /// The surface is not compatible.
    #[error("the surface is not compatible")]
    IncompatibleSurface,
    /// No adapter was found for the options requested.
    #[error("no adapter was found for the options requested: {0:?}")]
    NoAdapterFound(String),
    /// No device request succeeded.
    #[error("no device request succeeded: {0:?}")]
    RequestDeviceFailed(Vec<(wgpu::Limits, wgpu::RequestDeviceError)>),
}

impl From<Error> for graphics::Error {
    fn from(error: Error) -> Self {
        Self::GraphicsAdapterNotFound {
            backend: "wgpu",
            reason: error::Reason::RequestFailed(error.to_string()),
        }
    }
}

impl Compositor {
    /// Requests a new [`Compositor`] with the given [`Settings`].
    ///
    /// Returns `None` if no compatible graphics adapter could be found.
    pub async fn request<W: compositor::Window>(
        settings: Settings,
        compatible_window: Option<W>,
        shell: Shell,
    ) -> Result<Self, Error> {
        let instance = wgpu::util::new_instance_with_webgpu_detection(
            &wgpu::InstanceDescriptor {
                backends: settings.backends,
                flags: if cfg!(feature = "strict-assertions") {
                    wgpu::InstanceFlags::debugging()
                } else {
                    wgpu::InstanceFlags::empty()
                },
                ..Default::default()
            },
        )
        .await;

        log::info!("{settings:#?}");

        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        if log::max_level() >= log::LevelFilter::Info {
            let available_adapters: Vec<_> = instance
                .enumerate_adapters(settings.backends)
                .iter()
                .map(wgpu::Adapter::get_info)
                .collect();
            log::info!("Available adapters: {available_adapters:#?}");
        }

        #[allow(unsafe_code)]
        let compatible_surface = compatible_window
            .and_then(|window| instance.create_surface(window).ok());

        let adapter_options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::from_env().unwrap_or_else(
                || {
                    if cfg!(any(
                        target_os = "windows",
                        target_os = "linux",
                        target_os = "android"
                    )) {
                        wgpu::PowerPreference::HighPerformance
                    } else {
                        wgpu::PowerPreference::LowPower
                    }
                },
            ),
            compatible_surface: compatible_surface.as_ref(),
            force_fallback_adapter: false,
        };

        let adapter =
            instance.request_adapter(&adapter_options).await.map_err(
                |_error| Error::NoAdapterFound(format!("{adapter_options:?}")),
            )?;

        log::info!("Selected: {:#?}", adapter.get_info());

        let (format, alpha_mode, surface_supports_copy_src) =
            compatible_surface
                .as_ref()
                .and_then(|surface| {
                    let capabilities = surface.get_capabilities(&adapter);
                    let supports_copy_src = !cfg!(target_os = "android")
                        && capabilities
                            .usages
                            .contains(wgpu::TextureUsages::COPY_SRC);

                    let formats = capabilities.formats.iter().copied();

                    log::info!("Available formats: {formats:#?}");

                    let mut formats = formats.filter(|format| {
                        format.required_features() == wgpu::Features::empty()
                    });

                    let format = if color::GAMMA_CORRECTION {
                        formats.find(wgpu::TextureFormat::is_srgb)
                    } else {
                        formats
                            .find(|format| !wgpu::TextureFormat::is_srgb(format))
                    };

                    let format = format.or_else(|| {
                        log::warn!("No format found!");

                        capabilities.formats.first().copied()
                    });

                    let alpha_modes = capabilities.alpha_modes;

                    log::info!("Available alpha modes: {alpha_modes:#?}");

                    let preferred_alpha = choose_alpha_mode(&alpha_modes);

                    format.map(|f| (f, preferred_alpha, supports_copy_src))
                })
                .ok_or(Error::IncompatibleSurface)?;

        log::info!(
            "Selected format: {format:?} with alpha mode: {alpha_mode:?} (copy_src={surface_supports_copy_src})"
        );

        let adapter_limits = adapter.limits();
        log::info!(
            "Adapter limits: max_inter_stage_shader_components={}, max_texture_dimension_2d={}, max_vertex_buffer_array_stride={}",
            adapter_limits.max_inter_stage_shader_components,
            adapter_limits.max_texture_dimension_2d,
            adapter_limits.max_vertex_buffer_array_stride,
        );

        #[cfg(target_arch = "wasm32")]
        let limits = [wgpu::Limits::downlevel_webgl2_defaults()
            .using_resolution(adapter_limits.clone())];

        #[cfg(not(target_arch = "wasm32"))]
        let limits = [
            wgpu::Limits::default(),
            wgpu::Limits::downlevel_defaults()
                .using_resolution(adapter_limits.clone())
                .using_alignment(adapter_limits.clone()),
            wgpu::Limits {
                max_inter_stage_shader_components: adapter_limits
                    .max_inter_stage_shader_components
                    .min(60),
                max_vertex_buffer_array_stride: adapter_limits
                    .max_vertex_buffer_array_stride
                    .min(2048),
                ..wgpu::Limits::downlevel_webgl2_defaults()
                    .using_resolution(adapter_limits.clone())
                    .using_alignment(adapter_limits.clone())
            },
            adapter_limits.clone(),
        ];

        let max_non_sampler =
            2048_u32.min(adapter_limits.max_non_sampler_bindings);
        let max_bind_groups = 2_u32.min(adapter_limits.max_bind_groups);
        let limits = limits.into_iter().map(move |limits| wgpu::Limits {
            max_bind_groups,
            max_non_sampler_bindings: max_non_sampler,
            ..limits
        });

        let mut errors = Vec::new();

        for required_limits in limits {
            let result = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some(
                        "iced_wgpu::window::compositor device descriptor",
                    ),
                    required_features: wgpu::Features::empty(),
                    required_limits: required_limits.clone(),
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                    trace: wgpu::Trace::Off,
                    experimental_features: wgpu::ExperimentalFeatures::disabled(
                    ),
                })
                .await;

            match result {
                Ok((device, queue)) => {
                    #[cfg(target_os = "android")]
                    device.on_uncaptured_error(std::sync::Arc::new(|err| {
                        log::error!("wgpu uncaptured device error on Android: {err}");
                    }));

                    let render_format =
                        choose_render_format(format, color::GAMMA_CORRECTION);
                    let device_type = adapter.get_info().device_type;
                    let fast_gpu_msaa = !cfg!(target_os = "android")
                        && !matches!(
                            device_type,
                            wgpu::DeviceType::Cpu | wgpu::DeviceType::VirtualGpu
                        )
                        && !(cfg!(target_os = "linux")
                            && device_type == wgpu::DeviceType::IntegratedGpu);
                    let supports_msaa4 = fast_gpu_msaa
                        && adapter
                            .get_texture_format_features(render_format)
                            .flags
                            .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);
                    let antialiasing = settings
                        .antialiasing
                        .filter(|_| supports_msaa4);
                    let engine = Engine::new(
                        &adapter,
                        device,
                        queue,
                        render_format,
                        antialiasing,
                        shell,
                    );
                    let format_blit =
                        (render_format != format || !surface_supports_copy_src)
                            .then(|| {
                                log::info!(
                                    "Using FormatBlit offscreen pass: render_format={render_format:?} -> surface_format={format:?} (surface_copy_src={surface_supports_copy_src})"
                                );
                                FormatBlit::new(
                                    &engine.device,
                                    render_format,
                                    format,
                                )
                            });

                    return Ok(Compositor {
                        instance,
                        adapter,
                        format,
                        alpha_mode,
                        engine,
                        settings,
                        format_blit,
                    });
                }
                Err(error) => {
                    errors.push((required_limits, error));
                }
            }
        }

        Err(Error::RequestDeviceFailed(errors))
    }
}

/// Creates a [`Compositor`] with the given [`Settings`] and window.
pub async fn new<W: compositor::Window>(
    settings: Settings,
    compatible_window: W,
    shell: Shell,
) -> Result<Compositor, Error> {
    Compositor::request(settings, Some(compatible_window), shell).await
}

/// Presents the given primitives with the given [`Compositor`].
pub fn present(
    renderer: &mut Renderer,
    surface: &mut wgpu::Surface<'static>,
    viewport: &Viewport,
    background_color: Color,
    on_pre_present: impl FnOnce(),
) -> Result<(), compositor::SurfaceError> {
    match surface.get_current_texture() {
        Ok(frame) => {
            let view = &frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());

            let _submission = renderer.present(
                Some(background_color),
                frame.texture.format(),
                view,
                viewport,
            );

            // Present the frame
            on_pre_present();
            frame.present();

            Ok(())
        }
        Err(error) => match error {
            wgpu::SurfaceError::Timeout => {
                Err(compositor::SurfaceError::Timeout)
            }
            wgpu::SurfaceError::Outdated => {
                Err(compositor::SurfaceError::Outdated)
            }
            wgpu::SurfaceError::Lost => Err(compositor::SurfaceError::Lost),
            wgpu::SurfaceError::OutOfMemory => {
                Err(compositor::SurfaceError::OutOfMemory)
            }
            wgpu::SurfaceError::Other => Err(compositor::SurfaceError::Other),
        },
    }
}

impl graphics::Compositor for Compositor {
    type Renderer = Renderer;
    type Surface = wgpu::Surface<'static>;

    async fn with_backend(
        settings: graphics::Settings,
        _display: impl compositor::Display,
        compatible_window: impl compositor::Window + Clone,
        shell: Shell,
        backend: Option<&str>,
    ) -> Result<Self, graphics::Error> {
        match backend {
            None | Some("wgpu") => {
                let mut settings = Settings::from(settings);

                if let Some(present_mode) = settings::present_mode_from_env() {
                    settings.present_mode = present_mode;
                } else if cfg!(any(target_os = "android", target_os = "linux")) {
                    settings.present_mode = wgpu::PresentMode::Fifo;
                }

                if let Some(backends) = wgpu::Backends::from_env() {
                    settings.backends = backends;
                    return Ok(new(settings, compatible_window, shell).await?);
                }

                let candidates: &[wgpu::Backends] = if cfg!(target_os = "windows")
                {
                    &[
                        wgpu::Backends::VULKAN,
                        wgpu::Backends::DX12,
                        wgpu::Backends::PRIMARY,
                    ]
                } else if cfg!(target_os = "linux") {
                    &[wgpu::Backends::VULKAN, wgpu::Backends::GL]
                } else if cfg!(target_os = "android") {
                    // Android Mali r25p0-r38p1 Vulkan ICDs (`libGLES_mali.so` on MediaTek Helio G85/G99)
                    // SIGSEGV inside `vkBeginCommandBuffer` under `wgpu-hal` Vulkan; native EGL/GLES 3.x
                    // is CDD-mandated across all Android 8+ GPUs and runs FormatBlit + Liquid Glass reliably.
                    &[wgpu::Backends::GL, wgpu::Backends::VULKAN]
                } else {
                    std::slice::from_ref(&settings.backends)
                };

                let mut last_err = None;
                for &cand in candidates {
                    let mut attempt = settings;
                    attempt.backends = cand;
                    match new(
                        attempt,
                        compatible_window.clone(),
                        shell.clone(),
                    )
                    .await
                    {
                        Ok(comp) => return Ok(comp),
                        Err(err) => {
                            log::warn!(
                                "wgpu backend {cand:?} unavailable: {err}"
                            );
                            last_err = Some(err);
                        }
                    }
                }

                Err(last_err
                    .unwrap_or_else(|| {
                        Error::NoAdapterFound(
                            "No compatible wgpu backend".into(),
                        )
                    })
                    .into())
            }
            Some(backend) => Err(graphics::Error::GraphicsAdapterNotFound {
                backend: "wgpu",
                reason: error::Reason::DidNotMatch {
                    preferred_backend: backend.to_owned(),
                },
            }),
        }
    }

    fn create_renderer(&self) -> Self::Renderer {
        Renderer::new(
            self.engine.clone(),
            self.settings.default_font,
            self.settings.default_text_size,
        )
    }

    fn create_surface<W: compositor::Window>(
        &mut self,
        window: W,
        width: u32,
        height: u32,
    ) -> Self::Surface {
        let mut surface = self
            .instance
            .create_surface(window)
            .expect("Create surface");

        if width > 0 && height > 0 {
            self.configure_surface(&mut surface, width, height);
        }

        surface
    }

    fn configure_surface(
        &mut self,
        surface: &mut Self::Surface,
        width: u32,
        height: u32,
    ) {
        let caps = surface.get_capabilities(&self.adapter);
        if caps.formats.is_empty() || width == 0 || height == 0 {
            log::warn!(
                "Skipping configure_surface on unavailable/zero surface (w={width}, h={height}, formats={})",
                caps.formats.len()
            );
            return;
        }
        let max_dim = self
            .engine
            .device
            .limits()
            .max_texture_dimension_2d
            .max(1);
        let width = width.min(max_dim);
        let height = height.min(max_dim);

        let format = if caps.formats.contains(&self.format) {
            self.format
        } else {
            caps.formats[0]
        };
        let present_mode = if caps.present_modes.contains(&self.settings.present_mode) {
            self.settings.present_mode
        } else if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        };
        let alpha_mode = if caps.alpha_modes.contains(&self.alpha_mode) {
            self.alpha_mode
        } else {
            choose_alpha_mode(&caps.alpha_modes)
        };

        let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let supports_copy_src = !cfg!(target_os = "android")
            && caps.usages.contains(wgpu::TextureUsages::COPY_SRC);
        if supports_copy_src {
            usage |= wgpu::TextureUsages::COPY_SRC;
        } else if self.format_blit.is_none() {
            let render_format =
                choose_render_format(format, color::GAMMA_CORRECTION);
            log::info!(
                "Enabling FormatBlit on surface configure (surface lacks COPY_SRC): render_format={render_format:?} -> surface_format={format:?}"
            );
            self.format_blit =
                Some(FormatBlit::new(&self.engine.device, render_format, format));
        }
        surface.configure(
            &self.engine.device,
            &wgpu::SurfaceConfiguration {
                usage,
                format,
                present_mode,
                width,
                height,
                alpha_mode,
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
            },
        );
    }

    fn information(&self) -> compositor::Information {
        let information = self.adapter.get_info();

        compositor::Information {
            adapter: information.name,
            backend: format!("{:?}", information.backend),
        }
    }

    fn present(
        &mut self,
        renderer: &mut Self::Renderer,
        surface: &mut Self::Surface,
        viewport: &Viewport,
        background_color: Color,
        on_pre_present: impl FnOnce(),
    ) -> Result<(), compositor::SurfaceError> {
        if is_present_suppressed() {
            return Ok(());
        }
        if let Some(blit) = self.format_blit.as_mut() {
            match surface.get_current_texture() {
                Ok(frame) => {
                    let extent = frame.texture.size();
                    let view = frame
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default());

                    let _submission = blit.render_to_view(
                        renderer,
                        background_color,
                        &view,
                        extent.width,
                        extent.height,
                        viewport,
                    );

                    on_pre_present();
                    frame.present();

                    Ok(())
                }
                Err(error) => match error {
                    wgpu::SurfaceError::Timeout => {
                        Err(compositor::SurfaceError::Timeout)
                    }
                    wgpu::SurfaceError::Outdated => {
                        Err(compositor::SurfaceError::Outdated)
                    }
                    wgpu::SurfaceError::Lost => Err(compositor::SurfaceError::Lost),
                    wgpu::SurfaceError::OutOfMemory => {
                        Err(compositor::SurfaceError::OutOfMemory)
                    }
                    wgpu::SurfaceError::Other => Err(compositor::SurfaceError::Other),
                },
            }
        } else {
            present(
                renderer,
                surface,
                viewport,
                background_color,
                on_pre_present,
            )
        }
    }

    fn screenshot(
        &mut self,
        renderer: &mut Self::Renderer,
        viewport: &Viewport,
        background_color: Color,
    ) -> Vec<u8> {
        renderer.screenshot(viewport, background_color)
    }
}
