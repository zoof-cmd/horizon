//! FSR's full per-pixel motion texture at the world's render size.
//!
//! A vector points from the current pixel to where it was in the previous frame,
//! in rendered pixels with y down. The FSR dispatch will therefore pass
//! `FfxFloatCoords2D { x: render_width as f32, y: render_height as f32 }` as
//! `motion_vector_scale`, which converts those pixels to the UV-scaled motion its
//! shaders expect. Camera motion comes from depth and the same reprojection TAA
//! uses; marked object motion replaces it so independently moving geometry does
//! not inherit the camera's vector.

use super::TaaUniform;

/// FSR needs two signed components; half floats keep the texture small without
/// losing useful sub-pixel precision around the screen's motion range.
const VECTOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

/// The device-wide pipeline and uniform, shared by every render-size target.
pub(super) struct MotionPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
}

/// One render-size motion texture and the depth bindings used to fill it.
pub(super) struct MotionTexture {
    pub texture: wgpu::Texture,
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

impl MotionPass {
    pub fn new(device: &wgpu::Device, object_layout: &wgpu::BindGroupLayout) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon FSR motion"),
            source: wgpu::ShaderSource::Wgsl(include_str!("fsr_motion.wgsl").into()),
        });
        let depth = wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                // This is the same unfilterable float view TAA uses so the GLSL
                // backend can load depth as an ordinary texture.
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let uniform = wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Horizon FSR motion bindings"),
            entries: &[depth, uniform],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Horizon FSR motion"),
            bind_group_layouts: &[Some(&layout), Some(object_layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Horizon FSR motion"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_motion"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_motion"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: VECTOR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Horizon FSR motion"),
            size: std::mem::size_of::<TaaUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            layout,
            pipeline,
            uniform,
        }
    }

    /// Allocates the motion texture beside a world target, binding that target's depth.
    pub fn texture(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
        depth: &wgpu::TextureView,
    ) -> MotionTexture {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Horizon FSR motion vectors"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: VECTOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Horizon FSR motion"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.uniform.as_entire_binding(),
                },
            ],
        });
        MotionTexture {
            texture,
            view,
            group,
        }
    }

    /// Writes one frame's vectors before FSR consumes the texture as a sampled input.
    pub fn record(
        &self,
        uploads: &mut super::super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        reproject: [[f32; 4]; 4],
        size: [u32; 2],
        object_motion: &wgpu::BindGroup,
        target: &MotionTexture,
    ) {
        // Sharing TAA's uniform layout keeps both backends on precisely the same
        // camera-relative reprojection rather than maintaining two conversions.
        let uniform = TaaUniform {
            reproject,
            jitter: [0.0; 4],
            sizes: [
                size[0] as f32,
                size[1] as f32,
                size[0] as f32,
                size[1] as f32,
            ],
        };
        uploads.buffer(encoder, &self.uniform, 0, bytemuck::bytes_of(&uniform));
        let attachments = [Some(wgpu::RenderPassColorAttachment {
            view: &target.view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Horizon FSR motion vectors"),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &target.group, &[]);
        pass.set_bind_group(1, object_motion, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};

    /// A translated reprojection moves every pixel by a known amount, and a
    /// marked object's previous-minus-current UV replaces that camera vector.
    #[test]
    fn camera_and_object_motion_have_fsr_s_units_and_direction() {
        let _gpu = crate::gfx::test_gpu::lock();
        let instance = crate::gfx::test_gpu::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default())).ok()
        else {
            eprintln!("FSR motion GPU skipped: no test device");
            return;
        };
        let Some((device, queue)) =
            pollster::block_on(adapter.request_device(&Default::default())).ok()
        else {
            eprintln!("FSR motion GPU skipped: no test device");
            return;
        };
        let size = [4, 2];
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("FSR motion test depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let depths = [0.75f32; 8];
        queue.write_texture(
            depth.as_image_copy(),
            bytemuck::cast_slice(&depths),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: Some(size[1]),
            },
            extent,
        );
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("FSR motion test object bindings"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let object = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("FSR motion test objects"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut objects = [half::f16::ZERO; 32];
        // The first pixel was half a UV left and a quarter UV up last frame.
        objects[0] = half::f16::from_f32(0.5);
        objects[1] = half::f16::from_f32(-0.25);
        objects[2] = half::f16::from_f32(1.0);
        let object_bytes: Vec<u8> = objects.iter().flat_map(|v| v.to_le_bytes()).collect();
        queue.write_texture(
            object.as_image_copy(),
            &object_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 8),
                rows_per_image: Some(size[1]),
            },
            extent,
        );
        let object_view = object.create_view(&Default::default());
        let object_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("FSR motion test objects"),
            layout: &object_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&object_view),
            }],
        });
        let depth_view = depth.create_view(&Default::default());
        let motion = MotionPass::new(&device, &object_layout);
        let target = motion.texture(&device, size, &depth_view);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("FSR motion test readback"),
            size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT * size[1]),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut uploads = super::super::super::upload::Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        let reproject = Mat4::from_translation(Vec3::new(0.5, -0.25, 0.0)).to_cols_array_2d();
        motion.record(
            &mut uploads,
            &mut encoder,
            reproject,
            size,
            &object_group,
            &target,
        );
        uploads.finish(&mut encoder);
        encoder.copy_texture_to_buffer(
            target.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: Some(size[1]),
                },
            },
            extent,
        );
        queue.submit([encoder.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.get_mapped_range(..).unwrap();
        for row in 0..size[1] as usize {
            let start = row * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
            for col in 0..size[0] as usize {
                let at = start + col * 4;
                let vector = [
                    half::f16::from_le_bytes([bytes[at], bytes[at + 1]]).to_f32(),
                    half::f16::from_le_bytes([bytes[at + 2], bytes[at + 3]]).to_f32(),
                ];
                // The clip translation adds (0.25, 0.125) UV. Only the marked
                // first pixel replaces it with its (0.5, -0.25) UV object motion.
                let expected = if row == 0 && col == 0 {
                    [2.0, -0.5]
                } else {
                    [1.0, 0.25]
                };
                assert_eq!(vector, expected, "pixel ({col}, {row})");
            }
        }
    }
}
