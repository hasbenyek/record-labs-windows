//! A [`wgpu`] renderer for [Iced].
//!
//! ![The native path of the Iced ecosystem](https://github.com/iced-rs/iced/blob/0525d76ff94e828b7b21634fa94a747022001c83/docs/graphs/native.png?raw=true)
//!
//! [`wgpu`] supports most modern graphics backends: Vulkan, Metal, DX11, and
//! DX12 (OpenGL and WebGL are still WIP). Additionally, it will support the
//! incoming [WebGPU API].
//!
//! Currently, `iced_wgpu` supports the following primitives:
//! - Text, which is rendered using [`glyphon`].
//! - Quads or rectangles, with rounded borders and a solid background color.
//! - Clip areas, useful to implement scrollables or hide overflowing content.
//! - Images and SVG, loaded from memory or the file system.
//! - Meshes of triangles, useful to draw geometry freely.
//!
//! [Iced]: https://github.com/iced-rs/iced
//! [`wgpu`]: https://github.com/gfx-rs/wgpu-rs
//! [WebGPU API]: https://gpuweb.github.io/gpuweb/
//! [`glyphon`]: https://github.com/grovesNL/glyphon
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/iced-rs/iced/9ab6923e943f784985e9ef9ca28b10278297225d/docs/logo.svg"
)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![allow(missing_docs)]
pub mod layer;
pub mod primitive;
pub mod settings;
pub mod window;

#[cfg(feature = "geometry")]
pub mod geometry;

mod buffer;
mod color;
mod engine;
mod quad;
mod text;
mod triangle;

#[cfg(any(feature = "image", feature = "svg"))]
#[path = "image/mod.rs"]
mod image;

#[cfg(not(any(feature = "image", feature = "svg")))]
#[path = "image/null.rs"]
mod image;

use buffer::Buffer;

use iced_debug as debug;
pub use iced_graphics as graphics;
pub use iced_graphics::core;

pub use wgpu;

pub use engine::Engine;
pub use layer::Layer;
pub use primitive::Primitive;
pub use settings::Settings;

#[cfg(feature = "geometry")]
pub use geometry::Geometry;

use crate::core::renderer;
use crate::core::{
    Background, Color, Font, Pixels, Point, Rectangle, Size, Transformation,
};
use crate::graphics::mesh;
use crate::graphics::text::{Editor, Paragraph};
use crate::graphics::{Shell, Viewport};

pub(crate) struct FusedFinalPass<'a> {
    pub(crate) target_view: &'a wgpu::TextureView,
    pub(crate) draw_blit: &'a dyn Fn(&mut wgpu::RenderPass<'_>),
}

/// A [`wgpu`] graphics renderer for [`iced`].
///
/// [`wgpu`]: https://github.com/gfx-rs/wgpu-rs
/// [`iced`]: https://github.com/iced-rs/iced
pub struct Renderer {
    engine: Engine,

    default_font: Font,
    default_text_size: Pixels,
    layers: layer::Stack,

    quad: quad::State,
    triangle: triangle::State,
    text: text::State,
    text_viewport: text::Viewport,

    #[cfg(any(feature = "svg", feature = "image"))]
    image: image::State,

    // TODO: Centralize all the image feature handling
    #[cfg(any(feature = "svg", feature = "image"))]
    image_cache: std::cell::RefCell<image::Cache>,

    staging_belt: wgpu::util::StagingBelt,
}

impl Renderer {
    pub fn new(
        engine: Engine,
        default_font: Font,
        default_text_size: Pixels,
    ) -> Self {
        Self {
            default_font,
            default_text_size,
            layers: layer::Stack::new(),

            quad: quad::State::new(),
            triangle: triangle::State::new(
                &engine.device,
                &engine.triangle_pipeline,
            ),
            text: text::State::new(),
            text_viewport: engine.text_pipeline.create_viewport(&engine.device),

            #[cfg(any(feature = "svg", feature = "image"))]
            image: image::State::new(),

            #[cfg(any(feature = "svg", feature = "image"))]
            image_cache: std::cell::RefCell::new(engine.create_image_cache()),

            // TODO: Resize belt smartly (?)
            // It would be great if the `StagingBelt` API exposed methods
            // for introspection to detect when a resize may be worth it.
            staging_belt: wgpu::util::StagingBelt::new(
                buffer::MAX_WRITE_SIZE as u64,
            ),

            engine,
        }
    }

    fn draw(
        &mut self,
        clear_color: Option<Color>,
        target: &wgpu::TextureView,
        viewport: &Viewport,
        fused_final: Option<FusedFinalPass<'_>>,
    ) -> (wgpu::CommandEncoder, bool) {
        let mut encoder = self.engine.device.create_command_encoder(
            &wgpu::CommandEncoderDescriptor {
                label: Some("iced_wgpu encoder"),
            },
        );

        self.prepare(&mut encoder, viewport);
        let switched =
            self.render(&mut encoder, target, clear_color, viewport, fused_final);

        self.quad.trim();
        self.triangle.trim();
        self.text.trim();

        // TODO: Provide window id (?)
        self.engine.trim();

        #[cfg(any(feature = "svg", feature = "image"))]
        {
            self.image.trim();
            let mut image_cache = self.image_cache.borrow_mut();
            image_cache.trim();
            image_cache.shrink_atlas(&self.engine.device, &mut encoder);
        }

        (encoder, switched)
    }

    pub fn present(
        &mut self,
        clear_color: Option<Color>,
        _format: wgpu::TextureFormat,
        frame: &wgpu::TextureView,
        viewport: &Viewport,
    ) -> wgpu::SubmissionIndex {
        let (encoder, _) = self.draw(clear_color, frame, viewport, None);

        self.staging_belt.finish();
        let submission = self.engine.queue.submit([encoder.finish()]);
        self.staging_belt.recall();
        submission
    }

    pub(crate) fn present_with_fused_blit(
        &mut self,
        clear_color: Option<Color>,
        _format: wgpu::TextureFormat,
        offscreen_view: &wgpu::TextureView,
        viewport: &Viewport,
        fused_final: Option<FusedFinalPass<'_>>,
        fallback_post_pass: impl FnOnce(&mut wgpu::CommandEncoder),
    ) -> wgpu::SubmissionIndex {
        let (mut encoder, switched) =
            self.draw(clear_color, offscreen_view, viewport, fused_final);
        if !switched {
            fallback_post_pass(&mut encoder);
        }

        self.staging_belt.finish();
        let submission = self.engine.queue.submit([encoder.finish()]);
        self.staging_belt.recall();
        submission
    }

    /// Renders the current surface to an offscreen buffer.
    ///
    /// Returns RGBA bytes of the texture data.
    pub fn screenshot(
        &mut self,
        viewport: &Viewport,
        background_color: Color,
    ) -> Vec<u8> {
        #[derive(Clone, Copy, Debug)]
        struct BufferDimensions {
            width: u32,
            height: u32,
            unpadded_bytes_per_row: usize,
            padded_bytes_per_row: usize,
        }

        impl BufferDimensions {
            fn new(size: Size<u32>) -> Self {
                let unpadded_bytes_per_row = size.width as usize * 4; //slice of buffer per row; always RGBA
                let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize; //256
                let padded_bytes_per_row_padding = (alignment
                    - unpadded_bytes_per_row % alignment)
                    % alignment;
                let padded_bytes_per_row =
                    unpadded_bytes_per_row + padded_bytes_per_row_padding;

                Self {
                    width: size.width,
                    height: size.height,
                    unpadded_bytes_per_row,
                    padded_bytes_per_row,
                }
            }
        }

        let dimensions = BufferDimensions::new(viewport.physical_size());

        let texture_extent = wgpu::Extent3d {
            width: dimensions.width,
            height: dimensions.height,
            depth_or_array_layers: 1,
        };

        let texture =
            self.engine.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("iced_wgpu.offscreen.source_texture"),
                size: texture_extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.engine.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let (mut encoder, _) =
            self.draw(Some(background_color), &view, viewport, None);

        let texture = crate::color::convert(
            &self.engine.device,
            &mut encoder,
            texture,
            if graphics::color::GAMMA_CORRECTION {
                wgpu::TextureFormat::Rgba8UnormSrgb
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            },
        );

        let output_buffer =
            self.engine.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("iced_wgpu.offscreen.output_texture_buffer"),
                size: (dimensions.padded_bytes_per_row
                    * dimensions.height as usize) as u64,
                usage: wgpu::BufferUsages::MAP_READ
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });

        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &output_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(dimensions.padded_bytes_per_row as u32),
                    rows_per_image: None,
                },
            },
            texture_extent,
        );

        self.staging_belt.finish();
        let index = self.engine.queue.submit([encoder.finish()]);
        self.staging_belt.recall();

        let slice = output_buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});

        let _ = self.engine.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: None,
        });

        let mapped_buffer = slice.get_mapped_range();

        mapped_buffer.chunks(dimensions.padded_bytes_per_row).fold(
            vec![],
            |mut acc, row| {
                acc.extend(&row[..dimensions.unpadded_bytes_per_row]);
                acc
            },
        )
    }

    fn prepare(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        viewport: &Viewport,
    ) {
        let scale_factor = viewport.scale_factor();

        self.text_viewport
            .update(&self.engine.queue, viewport.physical_size());

        let physical_bounds = Rectangle::<f32>::from(Rectangle::with_size(
            viewport.physical_size(),
        ));

        self.layers.merge();

        let msaa_region = if self.engine.triangle_pipeline.has_msaa() {
            let mut union: Option<Rectangle> = None;
            let tri_scale = Transformation::scale(scale_factor);
            for layer in self.layers.iter() {
                if layer.triangles.is_empty() {
                    continue;
                }
                let Some(layer_phys) = physical_bounds
                    .intersection(&(layer.bounds * scale_factor))
                else {
                    continue;
                };
                if let Some(b) = triangle::tight_physical_bounds(
                    &layer.triangles,
                    tri_scale,
                    layer_phys,
                ) {
                    union = Some(match union {
                        Some(prev) => prev.union(&b),
                        None => b,
                    });
                }
            }
            union
                .and_then(|r| physical_bounds.intersection(&r))
                .and_then(Rectangle::snap)
                .unwrap_or(Rectangle {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                })
        } else {
            Rectangle {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }
        };

        for layer in self.layers.iter() {
            let clip_bounds = layer.bounds * scale_factor;

            if physical_bounds
                .intersection(&clip_bounds)
                .and_then(Rectangle::snap)
                .is_none()
            {
                continue;
            }

            if !layer.quads.is_empty() {
                let prepare_span = debug::prepare(debug::Primitive::Quad);

                self.quad.prepare(
                    &self.engine.quad_pipeline,
                    &self.engine.device,
                    &mut self.staging_belt,
                    encoder,
                    &layer.quads,
                    viewport.projection(),
                    scale_factor,
                );

                prepare_span.finish();
            }

            if !layer.triangles.is_empty() {
                let prepare_span = debug::prepare(debug::Primitive::Triangle);

                self.triangle.prepare(
                    &self.engine.triangle_pipeline,
                    &self.engine.device,
                    &mut self.staging_belt,
                    encoder,
                    &layer.triangles,
                    Transformation::scale(scale_factor),
                    viewport.physical_size(),
                    msaa_region,
                );

                prepare_span.finish();
            }

            if !layer.primitives.is_empty() {
                let prepare_span = debug::prepare(debug::Primitive::Shader);

                let mut primitive_storage = self
                    .engine
                    .primitive_storage
                    .write()
                    .expect("Write primitive storage");

                for instance in &layer.primitives {
                    instance.primitive.prepare(
                        &mut primitive_storage,
                        &self.engine.device,
                        &self.engine.queue,
                        self.engine.format,
                        &instance.bounds,
                        viewport,
                    );
                }

                prepare_span.finish();
            }

            #[cfg(any(feature = "svg", feature = "image"))]
            if !layer.images.is_empty() {
                let prepare_span = debug::prepare(debug::Primitive::Image);

                self.image.prepare(
                    &self.engine.image_pipeline,
                    &self.engine.device,
                    &self.engine.queue,
                    &mut self.staging_belt,
                    encoder,
                    &mut self.image_cache.borrow_mut(),
                    &layer.images,
                    viewport.projection(),
                    scale_factor,
                );

                prepare_span.finish();
            }

            if !layer.text.is_empty() {
                let prepare_span = debug::prepare(debug::Primitive::Text);

                self.text.prepare(
                    &self.engine.text_pipeline,
                    &self.engine.device,
                    &self.engine.queue,
                    &self.text_viewport,
                    encoder,
                    &layer.text,
                    layer.bounds,
                    Transformation::scale(scale_factor),
                );

                prepare_span.finish();
            }
        }
    }

    fn render(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::TextureView,
        clear_color: Option<Color>,
        viewport: &Viewport,
        fused_final: Option<FusedFinalPass<'_>>,
    ) -> bool {
        use std::mem::ManuallyDrop;

        let scale_factor = viewport.scale_factor();
        let physical_bounds = Rectangle::<f32>::from(Rectangle::with_size(
            viewport.physical_size(),
        ));
        let scale = Transformation::scale(scale_factor);
        let max_capture_layer = fused_final.as_ref().and_then(|_| {
            self.layers
                .iter()
                .filter(|layer| {
                    physical_bounds
                        .intersection(&(layer.bounds * scale_factor))
                        .is_some_and(|b| b.snap().is_some())
                })
                .flat_map(|layer| layer.primitives.iter())
                .filter_map(|inst| inst.primitive.capture_layer_hint())
                .max()
        });
        let mut active_frame: &wgpu::TextureView = frame;
        let mut switched_to_final = false;

        {
            let primitive_storage = self
                .engine
                .primitive_storage
                .read()
                .expect("Read primitive storage");
            for layer in self.layers.iter() {
                if !layer.primitives.is_empty()
                    && physical_bounds
                        .intersection(&(layer.bounds * scale_factor))
                        .is_some_and(|bounds| bounds.snap().is_some())
                {
                    for instance in &layer.primitives {
                        instance.primitive.pre_render(&primitive_storage, encoder);
                    }
                }
            }
        }

        let mut render_pass = ManuallyDrop::new(encoder.begin_render_pass(
            &wgpu::RenderPassDescriptor {
                label: Some("iced_wgpu render pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: frame,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: match clear_color {
                            Some(background_color) => wgpu::LoadOp::Clear({
                                let [r, g, b, a] =
                                    graphics::color::pack(background_color)
                                        .components();

                                wgpu::Color {
                                    r: f64::from(r),
                                    g: f64::from(g),
                                    b: f64::from(b),
                                    a: f64::from(a),
                                }
                            }),
                            None => wgpu::LoadOp::Load,
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            },
        ));

        let mut quad_layer = 0;
        let mut mesh_layer = 0;
        let mut text_layer = 0;

        #[cfg(any(feature = "svg", feature = "image"))]
        let mut image_layer = 0;

        for layer in self.layers.iter() {
            let Some(physical_bounds) =
                physical_bounds.intersection(&(layer.bounds * scale_factor))
            else {
                continue;
            };

            let Some(scissor_rect) = physical_bounds.snap() else {
                continue;
            };

            if !layer.quads.is_empty() {
                let render_span = debug::render(debug::Primitive::Quad);
                self.quad.render(
                    &self.engine.quad_pipeline,
                    quad_layer,
                    scissor_rect,
                    &layer.quads,
                    &mut render_pass,
                );
                render_span.finish();

                quad_layer += 1;
            }

            if !layer.triangles.is_empty() {
                if !self.engine.triangle_pipeline.has_msaa() {
                    let render_span = debug::render(debug::Primitive::Triangle);
                    mesh_layer += self.triangle.render_inline(
                        &self.engine.triangle_pipeline,
                        mesh_layer,
                        &layer.triangles,
                        physical_bounds,
                        scale,
                        &mut render_pass,
                    );
                    render_pass.set_scissor_rect(
                        0,
                        0,
                        viewport.physical_width(),
                        viewport.physical_height(),
                    );
                    render_span.finish();
                } else {
                    let _ = ManuallyDrop::into_inner(render_pass);

                    let render_span = debug::render(debug::Primitive::Triangle);
                    mesh_layer += self.triangle.render(
                        &self.engine.triangle_pipeline,
                        encoder,
                        active_frame,
                        mesh_layer,
                        &layer.triangles,
                        physical_bounds,
                        scale,
                    );
                    render_span.finish();

                    render_pass = ManuallyDrop::new(encoder.begin_render_pass(
                        &wgpu::RenderPassDescriptor {
                            label: Some("iced_wgpu render pass"),
                            color_attachments: &[Some(
                                wgpu::RenderPassColorAttachment {
                                    view: active_frame,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Load,
                                        store: wgpu::StoreOp::Store,
                                    },
                                },
                            )],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                        },
                    ));
                }
            }

            if !layer.primitives.is_empty() {
                let render_span = debug::render(debug::Primitive::Shader);

                let primitive_storage = self
                    .engine
                    .primitive_storage
                    .read()
                    .expect("Read primitive storage");

                let mut need_render = Vec::new();

                for instance in &layer.primitives {
                    let bounds = instance.bounds * scale;

                    if let Some(clip_bounds) = (instance.bounds * scale)
                        .intersection(&physical_bounds)
                        .and_then(Rectangle::snap)
                    {
                        render_pass.set_viewport(
                            bounds.x,
                            bounds.y,
                            bounds.width,
                            bounds.height,
                            0.0,
                            1.0,
                        );

                        render_pass.set_scissor_rect(
                            clip_bounds.x,
                            clip_bounds.y,
                            clip_bounds.width,
                            clip_bounds.height,
                        );

                        let drawn = instance
                            .primitive
                            .draw(&primitive_storage, &mut render_pass);

                        if !drawn {
                            need_render.push((instance, clip_bounds));
                        }
                    }
                }

                render_pass.set_viewport(
                    0.0,
                    0.0,
                    viewport.physical_width() as f32,
                    viewport.physical_height() as f32,
                    0.0,
                    1.0,
                );

                render_pass.set_scissor_rect(
                    0,
                    0,
                    viewport.physical_width(),
                    viewport.physical_height(),
                );

                if !need_render.is_empty() {
                    let _ = ManuallyDrop::into_inner(render_pass);

                    for &(instance, ref clip_bounds) in &need_render {
                        instance.primitive.render(
                            &primitive_storage,
                            encoder,
                            active_frame,
                            clip_bounds,
                        );
                    }

                    let switch_now = !switched_to_final
                        && fused_final.is_some()
                        && max_capture_layer.is_some_and(|max_l| {
                            need_render
                                .iter()
                                .filter_map(|(inst, _)| {
                                    inst.primitive.capture_layer_hint()
                                })
                                .any(|l| l >= max_l)
                        });
                    if switch_now
                        && let Some(ref final_pass) = fused_final
                    {
                        active_frame = final_pass.target_view;
                        switched_to_final = true;
                        render_pass = ManuallyDrop::new(
                            encoder.begin_render_pass(
                                &wgpu::RenderPassDescriptor {
                                    label: Some("iced_wgpu fused final pass"),
                                    color_attachments: &[Some(
                                        wgpu::RenderPassColorAttachment {
                                            view: final_pass.target_view,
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
                                },
                            ),
                        );
                        (final_pass.draw_blit)(&mut render_pass);
                    } else {
                        render_pass = ManuallyDrop::new(
                            encoder.begin_render_pass(
                                &wgpu::RenderPassDescriptor {
                                    label: Some("iced_wgpu render pass"),
                                    color_attachments: &[Some(
                                        wgpu::RenderPassColorAttachment {
                                            view: active_frame,
                                            depth_slice: None,
                                            resolve_target: None,
                                            ops: wgpu::Operations {
                                                load: wgpu::LoadOp::Load,
                                                store: wgpu::StoreOp::Store,
                                            },
                                        },
                                    )],
                                    depth_stencil_attachment: None,
                                    timestamp_writes: None,
                                    occlusion_query_set: None,
                                },
                            ),
                        );
                    }

                    for (instance, clip_bounds) in need_render {
                        render_pass.set_viewport(
                            clip_bounds.x as f32,
                            clip_bounds.y as f32,
                            clip_bounds.width as f32,
                            clip_bounds.height as f32,
                            0.0,
                            1.0,
                        );
                        render_pass.set_scissor_rect(
                            clip_bounds.x,
                            clip_bounds.y,
                            clip_bounds.width,
                            clip_bounds.height,
                        );
                        let _ = instance
                            .primitive
                            .draw(&primitive_storage, &mut render_pass);
                    }

                    render_pass.set_viewport(
                        0.0,
                        0.0,
                        viewport.physical_width() as f32,
                        viewport.physical_height() as f32,
                        0.0,
                        1.0,
                    );
                    render_pass.set_scissor_rect(
                        0,
                        0,
                        viewport.physical_width(),
                        viewport.physical_height(),
                    );
                }

                render_span.finish();
            }

            #[cfg(any(feature = "svg", feature = "image"))]
            if !layer.images.is_empty() {
                let render_span = debug::render(debug::Primitive::Image);
                self.image.render(
                    &self.engine.image_pipeline,
                    image_layer,
                    scissor_rect,
                    &mut render_pass,
                );
                render_span.finish();

                image_layer += 1;
            }

            if !layer.text.is_empty() {
                let render_span = debug::render(debug::Primitive::Text);
                text_layer += self.text.render(
                    &self.engine.text_pipeline,
                    &self.text_viewport,
                    text_layer,
                    &layer.text,
                    scissor_rect,
                    &mut render_pass,
                );
                render_span.finish();
            }
        }

        let _ = ManuallyDrop::into_inner(render_pass);

        debug::layers_rendered(|| {
            self.layers
                .iter()
                .filter(|layer| {
                    !layer.is_empty()
                        && physical_bounds
                            .intersection(&(layer.bounds * scale_factor))
                            .is_some_and(|viewport| viewport.snap().is_some())
                })
                .count()
        });
        switched_to_final
    }
}

impl core::Renderer for Renderer {
    fn start_layer(&mut self, bounds: Rectangle) {
        self.layers.push_clip(bounds);
    }

    fn end_layer(&mut self) {
        self.layers.pop_clip();
    }

    fn start_transformation(&mut self, transformation: Transformation) {
        self.layers.push_transformation(transformation);
    }

    fn end_transformation(&mut self) {
        self.layers.pop_transformation();
    }

    fn fill_quad(
        &mut self,
        quad: core::renderer::Quad,
        background: impl Into<Background>,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_quad(quad, background.into(), transformation);
    }

    fn reset(&mut self, new_bounds: Rectangle) {
        self.layers.reset(new_bounds);
    }

    fn allocate_image(
        &mut self,
        _handle: &core::image::Handle,
        _callback: impl FnOnce(Result<core::image::Allocation, core::image::Error>)
        + Send
        + 'static,
    ) {
        #[cfg(feature = "image")]
        self.image_cache
            .get_mut()
            .allocate_image(_handle, _callback);
    }
}

impl core::text::Renderer for Renderer {
    type Font = Font;
    type Paragraph = Paragraph;
    type Editor = Editor;

    const ICON_FONT: Font = Font::with_name("Iced-Icons");
    const CHECKMARK_ICON: char = '\u{f00c}';
    const ARROW_DOWN_ICON: char = '\u{e800}';
    const ICED_LOGO: char = '\u{e801}';
    const SCROLL_UP_ICON: char = '\u{e802}';
    const SCROLL_DOWN_ICON: char = '\u{e803}';
    const SCROLL_LEFT_ICON: char = '\u{e804}';
    const SCROLL_RIGHT_ICON: char = '\u{e805}';

    fn default_font(&self) -> Self::Font {
        self.default_font
    }

    fn default_size(&self) -> Pixels {
        self.default_text_size
    }

    fn fill_paragraph(
        &mut self,
        text: &Self::Paragraph,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();

        layer.draw_paragraph(
            text,
            position,
            color,
            clip_bounds,
            transformation,
        );
    }

    fn fill_editor(
        &mut self,
        editor: &Self::Editor,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_editor(editor, position, color, clip_bounds, transformation);
    }

    fn fill_text(
        &mut self,
        text: core::Text,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_text(text, position, color, clip_bounds, transformation);
    }
}

impl graphics::text::Renderer for Renderer {
    fn fill_raw(&mut self, raw: graphics::text::Raw) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_text_raw(raw, transformation);
    }
}

#[cfg(feature = "image")]
impl core::image::Renderer for Renderer {
    type Handle = core::image::Handle;

    fn load_image(
        &self,
        handle: &Self::Handle,
    ) -> Result<core::image::Allocation, core::image::Error> {
        self.image_cache.borrow_mut().load_image(
            &self.engine.device,
            &self.engine.queue,
            handle,
        )
    }

    fn measure_image(&self, handle: &Self::Handle) -> Option<core::Size<u32>> {
        self.image_cache.borrow_mut().measure_image(handle)
    }

    fn draw_image(
        &mut self,
        image: core::Image,
        bounds: Rectangle,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_raster(image, bounds, clip_bounds, transformation);
    }
}

#[cfg(feature = "svg")]
impl core::svg::Renderer for Renderer {
    fn measure_svg(&self, handle: &core::svg::Handle) -> core::Size<u32> {
        self.image_cache.borrow_mut().measure_svg(handle)
    }

    fn draw_svg(
        &mut self,
        svg: core::Svg,
        bounds: Rectangle,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_svg(svg, bounds, clip_bounds, transformation);
    }
}

impl graphics::mesh::Renderer for Renderer {
    fn draw_mesh(&mut self, mesh: graphics::Mesh) {
        debug_assert!(
            !mesh.indices().is_empty(),
            "Mesh must not have empty indices"
        );

        debug_assert!(
            mesh.indices().len().is_multiple_of(3),
            "Mesh indices length must be a multiple of 3"
        );

        let (layer, transformation) = self.layers.current_mut();
        layer.draw_mesh(mesh, transformation);
    }

    fn draw_mesh_cache(&mut self, cache: mesh::Cache) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_mesh_cache(cache, transformation);
    }
}

#[cfg(feature = "geometry")]
impl graphics::geometry::Renderer for Renderer {
    type Geometry = Geometry;
    type Frame = geometry::Frame;

    fn new_frame(&self, bounds: Rectangle) -> Self::Frame {
        geometry::Frame::new(bounds)
    }

    fn draw_geometry(&mut self, geometry: Self::Geometry) {
        let (layer, transformation) = self.layers.current_mut();

        match geometry {
            Geometry::Live {
                meshes,
                images,
                text,
            } => {
                layer.draw_mesh_group(meshes, transformation);

                for image in images {
                    layer.draw_image(image, transformation);
                }

                layer.draw_text_group(text, transformation);
            }
            Geometry::Cached(cache) => {
                if let Some(meshes) = cache.meshes {
                    layer.draw_mesh_cache(meshes, transformation);
                }

                if let Some(images) = cache.images {
                    for image in images.iter().cloned() {
                        layer.draw_image(image, transformation);
                    }
                }

                if let Some(text) = cache.text {
                    layer.draw_text_cache(text, transformation);
                }
            }
        }
    }
}

impl primitive::Renderer for Renderer {
    fn draw_primitive(&mut self, bounds: Rectangle, primitive: impl Primitive) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_primitive(bounds, primitive, transformation);
    }
}

impl graphics::compositor::Default for crate::Renderer {
    type Compositor = window::Compositor;
}

impl renderer::Headless for Renderer {
    async fn new(
        default_font: Font,
        default_text_size: Pixels,
        backend: Option<&str>,
    ) -> Option<Self> {
        if backend.is_some_and(|backend| backend != "wgpu") {
            return None;
        }

        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env()
                .unwrap_or(wgpu::Backends::PRIMARY),
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::default()
        });

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
            })
            .await
            .ok()?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("iced_wgpu [headless]"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits {
                    max_bind_groups: 2,
                    ..wgpu::Limits::default()
                },
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            })
            .await
            .ok()?;

        let engine = Engine::new(
            &adapter,
            device,
            queue,
            if graphics::color::GAMMA_CORRECTION {
                wgpu::TextureFormat::Rgba8UnormSrgb
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            },
            Some(graphics::Antialiasing::MSAAx4),
            Shell::headless(),
        );

        Some(Self::new(engine, default_font, default_text_size))
    }

    fn name(&self) -> String {
        "wgpu".to_owned()
    }

    fn screenshot(
        &mut self,
        size: Size<u32>,
        scale_factor: f32,
        background_color: Color,
    ) -> Vec<u8> {
        self.screenshot(
            &Viewport::with_physical_size(size, scale_factor),
            background_color,
        )
    }
}

#[cfg(test)]
mod compositor_parity_tests {
    use super::*;
    use crate::core::image::Handle as ImageHandle;
    use crate::graphics::geometry::fill::Fill;
    use crate::graphics::geometry::{Frame as GeoFrame, Path as GeoPath};
    use crate::graphics::gradient::Linear as GradLinear;
    use crate::window::compositor::{
        FormatBlit, FormatBlitMode, choose_alpha_mode, choose_blit_mode, choose_render_format,
    };

    fn create_test_device(backends: wgpu::Backends) -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends,
            ..Default::default()
        });
        let adapter = futures::executor::block_on(instance.request_adapter(
            &wgpu::RequestAdapterOptions {
                compatible_surface: None,
                ..Default::default()
            },
        ))
        .ok()?;
        let (device, queue) = futures::executor::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("iced_wgpu.parity_test"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits {
                    max_bind_groups: 2,
                    ..wgpu::Limits::downlevel_defaults()
                },
                ..Default::default()
            },
        ))
        .ok()?;
        Some((adapter, device, queue))
    }

    fn read_raw_texture_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let unpadded = width * 4;
        let padded = unpadded + (align - unpadded % align) % align;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("iced_wgpu.test_readback"),
            size: u64::from(padded * height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("iced_wgpu.test_copy"),
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let sub = queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: Some(sub),
            timeout: None,
        });
        let mapped = slice.get_mapped_range();
        let out = mapped
            .chunks(padded as usize)
            .flat_map(|row| row[..unpadded as usize].iter().copied())
            .collect();
        drop(mapped);
        readback.unmap();
        out
    }

    fn draw_wipe_and_glow(renderer: &mut Renderer, w: f32, h: f32) {
        let mut frame = GeoFrame::new(renderer, Size::new(w, h));
        let dim = Color::from_rgba(1.0, 1.0, 1.0, 0.18);
        let soft = Color::from_rgba(1.0, 1.0, 1.0, 0.29);
        let mid = Color::from_rgba(1.0, 1.0, 1.0, 0.69);
        let lit = Color::from_rgba(1.0, 1.0, 1.0, 1.0);

        let grad = GradLinear::new(Point::new(60.0, 0.0), Point::new(160.0, 0.0))
            .add_stop(0.0, lit)
            .add_stop(0.35, mid)
            .add_stop(0.60, soft)
            .add_stop(1.0, dim);
        frame.fill_rectangle(Point::new(20.0, 10.0), Size::new(200.0, 20.0), Fill::from(grad));

        // Duplicate-offset stop (curr_offset == next_offset) must not produce NaN/black pixels.
        let dup_grad = GradLinear::new(Point::new(60.0, 0.0), Point::new(160.0, 0.0))
            .add_stop(0.0, lit)
            .add_stop(0.50, mid)
            .add_stop(0.50, soft)
            .add_stop(1.0, dim);
        frame.fill_rectangle(Point::new(20.0, 40.0), Size::new(200.0, 20.0), Fill::from(dup_grad));

        let mut glow_rgba = vec![255u8; 32 * 32 * 4];
        for py in 0..32usize {
            for px in 0..32usize {
                let dx = (px as f32 - 15.5) / 16.0;
                let dy = (py as f32 - 15.5) / 16.0;
                let a = (1.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                glow_rgba[(py * 32 + px) * 4 + 3] = (a * 255.0).round() as u8;
            }
        }
        let glow_handle = ImageHandle::from_rgba(32, 32, glow_rgba);
        let _ = &GeoPath::circle;
        frame.draw_image(
            Rectangle::new(Point::new(80.0, 62.0), Size::new(60.0, 16.0)),
            core::Image::new(glow_handle).opacity(0.28_f32),
        );

        let geo = frame.into_geometry();
        <Renderer as graphics::geometry::Renderer>::draw_geometry(renderer, geo);
    }

    #[test]
    fn choose_render_format_matches_gamma_correction_flag() {
        assert_eq!(
            choose_render_format(wgpu::TextureFormat::Bgra8Unorm, false),
            wgpu::TextureFormat::Bgra8Unorm
        );
        assert_eq!(
            choose_render_format(wgpu::TextureFormat::Bgra8UnormSrgb, true),
            wgpu::TextureFormat::Bgra8UnormSrgb
        );
        assert_eq!(
            choose_render_format(wgpu::TextureFormat::Bgra8UnormSrgb, false),
            wgpu::TextureFormat::Rgba8Unorm
        );
        assert_eq!(
            choose_render_format(wgpu::TextureFormat::Bgra8Unorm, true),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(
            choose_blit_mode(
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureFormat::Bgra8UnormSrgb
            ),
            FormatBlitMode::SrgbToLinear
        );
        assert_eq!(
            choose_blit_mode(
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Bgra8Unorm
            ),
            FormatBlitMode::LinearToSrgb
        );
        assert_eq!(
            choose_blit_mode(
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureFormat::Bgra8Unorm
            ),
            FormatBlitMode::Passthrough
        );
        assert_eq!(
            choose_alpha_mode(&[
                wgpu::CompositeAlphaMode::Opaque,
                wgpu::CompositeAlphaMode::Inherit,
            ]),
            wgpu::CompositeAlphaMode::Inherit
        );
        assert_eq!(
            choose_alpha_mode(&[
                wgpu::CompositeAlphaMode::Opaque,
                wgpu::CompositeAlphaMode::PostMultiplied,
                wgpu::CompositeAlphaMode::PreMultiplied,
            ]),
            wgpu::CompositeAlphaMode::PreMultiplied
        );
        assert_eq!(
            choose_alpha_mode(&[wgpu::CompositeAlphaMode::Opaque]),
            wgpu::CompositeAlphaMode::Auto
        );
    }

    #[test]
    fn wipe_gradient_and_format_blit_match_unorm_across_backends() {
        let backends = if cfg!(windows) {
            wgpu::Backends::DX12 | wgpu::Backends::VULKAN
        } else {
            wgpu::Backends::VULKAN | wgpu::Backends::GL
        };
        let Some((adapter, device, queue)) = create_test_device(backends) else {
            return;
        };

        let w = 240u32;
        let h = 84u32;
        let viewport = Viewport::with_physical_size(Size::new(w, h), 1.0);
        let bg = Color::from_rgb8(134, 83, 73);

        // 1. Direct Unorm baseline (matches Windows DX12 Bgra8Unorm).
        let unorm_engine = Engine::new(
            &adapter,
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8Unorm,
            None,
            Shell::headless(),
        );
        let mut unorm_renderer = Renderer::new(unorm_engine, Font::DEFAULT, Pixels(16.0));
        <Renderer as core::Renderer>::reset(
            &mut unorm_renderer,
            Rectangle::with_size(Size::new(w as f32, h as f32)),
        );
        draw_wipe_and_glow(&mut unorm_renderer, w as f32, h as f32);
        let unorm_px = unorm_renderer.screenshot(&viewport, bg);

        let sample = |buf: &[u8], x: u32, y: u32| -> [u8; 4] {
            let i = ((y * w + x) * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };

        // Check strictly non-increasing monotonic ramp across both wipe gradients (y=20 & y=50)
        // and confirm glow sprite visibly brightens background (y=70, x=110).
        for row_y in [20u32, 50u32] {
            let mut prev = 255u8;
            for x in (30..=210).step_by(10) {
                let r = sample(&unorm_px, x, row_y)[0];
                assert!(
                    r <= prev.saturating_add(1) && r >= 150,
                    "gradient dip/dark edge at ({x},{row_y}): r={r}, prev={prev}"
                );
                prev = r;
            }
        }
        let bg_px = sample(&unorm_px, 5, 5);
        let glow_px = sample(&unorm_px, 110, 70);
        assert!(
            glow_px[0] >= bg_px[0] + 25 && glow_px[1] >= bg_px[1] + 35,
            "glow sprite should brighten background: bg={bg_px:?}, glow={glow_px:?}"
        );

        // 2. Render into Rgba8Unorm offscreen and FormatBlit -> Rgba8UnormSrgb swapchain texture,
        // verifying raw swapchain bytes match Unorm baseline without sRGB double-brightening.
        let mut blit_engine = Engine::new(
            &adapter,
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8Unorm,
            None,
            Shell::headless(),
        );
        let mut format_blit = FormatBlit::new(
            &device,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let mut blit_renderer = Renderer::new(blit_engine.clone(), Font::DEFAULT, Pixels(16.0));
        let _ = &mut blit_engine;
        <Renderer as core::Renderer>::reset(
            &mut blit_renderer,
            Rectangle::with_size(Size::new(w as f32, h as f32)),
        );
        draw_wipe_and_glow(&mut blit_renderer, w as f32, h as f32);

        let srgb_target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("iced_wgpu.test_srgb_swapchain"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let srgb_view = srgb_target.create_view(&wgpu::TextureViewDescriptor::default());
        let sub = format_blit.render_to_view(&mut blit_renderer, bg, &srgb_view, w, h, &viewport);
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: Some(sub),
            timeout: None,
        });
        let srgb_raw = read_raw_texture_rgba(&device, &queue, &srgb_target, w, h);

        for (lx, ly) in [(5, 5), (30, 20), (90, 20), (130, 20), (190, 20), (110, 70)] {
            let a = sample(&unorm_px, lx, ly);
            let b = sample(&srgb_raw, lx, ly);
            for c in 0..4 {
                assert!(
                    (a[c] as i16 - b[c] as i16).abs() <= 2,
                    "FormatBlit mismatch at ({lx},{ly}) ch={c}: unorm={a:?} srgb_raw={b:?}"
                );
            }
        }

        // 3. Semi-transparent background + overlay (PiP window case): unpremultiply/repremultiply
        // avoids gamma-darkening of semi-transparent shadows and cards.
        let semi_bg = Color::TRANSPARENT;
        <Renderer as core::Renderer>::reset(
            &mut unorm_renderer,
            Rectangle::with_size(Size::new(w as f32, h as f32)),
        );
        draw_wipe_and_glow(&mut unorm_renderer, w as f32, h as f32);
        let semi_unorm = unorm_renderer.screenshot(&viewport, semi_bg);

        <Renderer as core::Renderer>::reset(
            &mut blit_renderer,
            Rectangle::with_size(Size::new(w as f32, h as f32)),
        );
        draw_wipe_and_glow(&mut blit_renderer, w as f32, h as f32);
        let sub_semi = format_blit.render_to_view(&mut blit_renderer, semi_bg, &srgb_view, w, h, &viewport);
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: Some(sub_semi),
            timeout: None,
        });
        let semi_srgb_raw = read_raw_texture_rgba(&device, &queue, &srgb_target, w, h);
        for (lx, ly) in [(5, 5), (110, 70), (130, 20)] {
            let a = sample(&semi_unorm, lx, ly);
            let b = sample(&semi_srgb_raw, lx, ly);
            for c in 0..4 {
                assert!(
                    (a[c] as i16 - b[c] as i16).abs() <= 2,
                    "Semi-transparent FormatBlit mismatch at ({lx},{ly}) ch={c}: unorm={a:?} srgb={b:?}"
                );
            }
        }
    }
}
