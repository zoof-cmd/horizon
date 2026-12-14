//! FSR's full per-pixel motion texture at the world's render size.
//!
//! A vector points from the current pixel to where it was in the previous frame,
//! in rendered pixels with y down. The FSR dispatch therefore passes
//! `FfxFloatCoords2D { x: 1.0, y: 1.0 }` as `motion_vector_scale`: its host divides
//! that scale by the render size, so the shader converts these pixels to UV-scaled
//! motion exactly once. Camera motion comes from depth and the same reprojection
//! TAA uses; marked object motion replaces it so independently moving geometry
//! does not inherit the camera's vector.

use super::TaaUniform;
use sp_fidelity::{fsr3upscaler::*, types::*};
use std::{cell::RefCell, rc::Rc};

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
            source: wgpu::ShaderSource::Wgsl(
                super::super::world_warp::with_warp(include_str!("fsr_motion.wgsl")).into(),
            ),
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
        warped_motion: super::WarpedMotion,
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
            motion: warped_motion,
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

/// What turns a shader pack's depthtex0 into the engine's depth convention
/// (`fsr_pack_depth.wgsl`), what copies the engine's own depth where the pack wrote none,
/// and the layout of their one binding, the depth read.
pub(super) struct PackDepthPipelines {
    pub(super) convert: wgpu::RenderPipeline,
    pub(super) copy: wgpu::RenderPipeline,
    pub(super) layout: wgpu::BindGroupLayout,
}

pub(super) fn pack_depth_pipeline(device: &wgpu::Device) -> PackDepthPipelines {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Horizon shader pack depth for FSR"),
        source: wgpu::ShaderSource::Wgsl(include_str!("fsr_pack_depth.wgsl").into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Horizon shader pack depth for FSR"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Horizon shader pack depth for FSR"),
        bind_group_layouts: &[Some(&layout)],
        ..Default::default()
    });
    let pipeline = |entry: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Horizon shader pack depth for FSR"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    PackDepthPipelines {
        convert: pipeline("fs_depth"),
        copy: pipeline("fs_copy"),
        layout,
    }
}

/// An FSR 3.1.4 context and the caller-owned shared textures its dispatch needs.
/// The context is created for the largest render size and one output size, so a
/// resize can start a fresh history instead of reusing incompatible allocations.
pub(super) struct FsrUpscaler {
    device: wgpu::Device,
    backend: Rc<RefCell<sp_fidelity_wgpu::FfxWgpuBackend>>,
    context: RefCell<FfxFsr3UpscalerContext>,
    shared: Vec<(wgpu::Texture, FfxCreateResourceDescription<'static>)>,
    output_size: [u32; 2],
    format: wgpu::TextureFormat,
}

impl FsrUpscaler {
    pub fn new(
        device: &wgpu::Device,
        max_render_size: [u32; 2],
        output_size: [u32; 2],
        format: wgpu::TextureFormat,
    ) -> Result<Self, String> {
        let (backend, interface) = sp_fidelity_wgpu::ffx_get_interface_wgpu(device);
        let dimensions = |size: [u32; 2]| FfxDimensions2D {
            width: size[0],
            height: size[1],
        };
        let mut context = FfxFsr3UpscalerContext::default();
        ffx_fsr3_upscaler_context_create(
            &mut context,
            &FfxFsr3UpscalerContextDescription {
                // Horizon's finite depth is reversed. The 8-bit LDR input needs
                // FSR's exposure estimate, but none of its HDR input handling.
                flags: FFX_FSR3UPSCALER_ENABLE_DEPTH_INVERTED
                    | FFX_FSR3UPSCALER_ENABLE_AUTO_EXPOSURE,
                max_render_size: dimensions(max_render_size),
                max_upscale_size: dimensions(output_size),
                fp_message: None,
                backend_interface: interface,
            },
        )
        .map_err(|error| format!("creating FSR 3.1 upscaler: {error:?}"))?;
        let descriptions = match ffx_fsr3_upscaler_get_shared_resource_descriptions(&context) {
            Ok(descriptions) => descriptions,
            Err(error) => {
                let _ = ffx_fsr3_upscaler_context_destroy(&mut context);
                return Err(format!("describing FSR 3.1 shared textures: {error:?}"));
            }
        };
        let descriptions = [
            descriptions.dilated_depth,
            descriptions.dilated_motion_vectors,
            descriptions.reconstructed_prev_nearest_depth,
        ];
        let mut shared = Vec::new();
        for description in descriptions {
            match backend
                .borrow()
                .ffx_create_texture_wgpu(FfxEffect::Fsr3Upscaler, &description)
            {
                Ok(texture) => shared.push((texture, description)),
                Err(error) => {
                    let _ = ffx_fsr3_upscaler_context_destroy(&mut context);
                    return Err(format!("creating FSR 3.1 shared texture: {error:?}"));
                }
            }
        }
        Ok(Self {
            device: device.clone(),
            backend,
            context: RefCell::new(context),
            shared,
            output_size,
            format,
        })
    }

    /// Upscales one jittered LDR frame, retaining the caller's earlier commands
    /// in the same encoder. `near` and `far` are the camera's physical planes;
    /// FSR's inverted-depth convention receives them in the opposite order.
    pub fn dispatch(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        motion: &MotionTexture,
        output: &wgpu::TextureView,
        jitter_offset: [f32; 2],
        render_size: [u32; 2],
        frame_time_delta: f32,
        reset: bool,
        sharpness: f32,
        near: f32,
        far: f32,
        fov_y: f32,
    ) -> Result<(), String> {
        assert_eq!(
            output.texture().format(),
            self.format,
            "FSR output format differs from its context"
        );
        assert_eq!(
            [output.texture().width(), output.texture().height()],
            self.output_size,
            "FSR output size differs from its context"
        );
        let dimensions = |size: [u32; 2]| FfxDimensions2D {
            width: size[0],
            height: size[1],
        };
        // The backend owns the encoder only while it records FSR's jobs. Swap in
        // an empty one so a failure can still return every earlier command.
        let previous = std::mem::replace(
            encoder,
            self.device.create_command_encoder(&Default::default()),
        );
        let mut backend = self.backend.borrow_mut();
        let command_list = backend.ffx_get_command_list_wgpu(previous);
        let read = FFX_RESOURCE_STATE_COMPUTE_READ;
        let write = FFX_RESOURCE_STATE_UNORDERED_ACCESS;
        let color = backend.ffx_get_resource_wgpu(color.texture(), "Horizon color", read);
        let depth = backend.ffx_get_resource_wgpu(depth.texture(), "Horizon depth", read);
        let motion_vectors =
            backend.ffx_get_resource_wgpu(&motion.texture, "Horizon motion vectors", read);
        let output = backend.ffx_get_resource_wgpu(output.texture(), "Horizon FSR output", write);
        let shared: [FfxResource; 3] = std::array::from_fn(|index| {
            let (texture, description) = &self.shared[index];
            backend.ffx_get_described_resource_wgpu(
                texture,
                description.resource_description,
                description.name,
                write,
            )
        });
        drop(backend);
        let result = ffx_fsr3_upscaler_context_dispatch(
            &mut self.context.borrow_mut(),
            &FfxFsr3UpscalerDispatchDescription {
                command_list,
                color,
                depth,
                motion_vectors,
                output,
                dilated_depth: shared[0].clone(),
                dilated_motion_vectors: shared[1].clone(),
                reconstructed_prev_nearest_depth: shared[2].clone(),
                jitter_offset: FfxFloatCoords2D {
                    x: jitter_offset[0],
                    y: jitter_offset[1],
                },
                // The motion texture is already in rendered pixels. FSR divides
                // this scale by that size before sampling it, hence one, not size.
                motion_vector_scale: FfxFloatCoords2D { x: 1.0, y: 1.0 },
                render_size: dimensions(render_size),
                upscale_size: dimensions(self.output_size),
                enable_sharpening: true,
                sharpness: sharpness.clamp(0.0, 1.0),
                frame_time_delta,
                pre_exposure: 1.0,
                reset,
                camera_near: far,
                camera_far: near,
                camera_fov_angle_vertical: fov_y,
                view_space_to_meters_factor: 1.0,
                ..Default::default()
            },
        );
        let mut backend = self.backend.borrow_mut();
        let recorded = backend
            .ffx_take_command_list_wgpu(command_list)
            .expect("FSR returned the command list it was given");
        *encoder = recorded;
        result.map_err(|error| format!("dispatching FSR 3.1: {error:?}"))?;
        if let Some(error) = backend.take_job_error() {
            return Err(format!("dispatching FSR 3.1 GPU jobs: {error}"));
        }
        Ok(())
    }
}

impl Drop for FsrUpscaler {
    fn drop(&mut self) {
        if let Err(error) = ffx_fsr3_upscaler_context_destroy(self.context.get_mut()) {
            log::warn!("Horizon renderer: destroying FSR 3.1 upscaler failed ({error:?})");
        }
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
            bytemuck::Zeroable::zeroed(),
            size,
            &object_group,
            &target,
        );
        uploads.finish(&encoder);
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

    /// naga's SPIR-V writer takes a pointer into an array as a function's argument (patched in
    /// `third_party/naga`, `Statement::Call`): FSR 3.1's shaders pass them.
    #[test]
    fn naga_writes_a_pointer_into_an_array_as_an_argument() {
        let module = naga::front::wgsl::parse_str(
            "fn bump(p: ptr<function, f32>) { *p += 1.0; }
             @compute @workgroup_size(1) fn main() {
                 var a = array<f32, 4>();
                 var i = 2u;
                 bump(&a[i]);
                 bump(&a[1]);
             }",
        )
        .unwrap();
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        naga::back::spv::write_vec(&module, &info, &Default::default(), None).unwrap();
    }

    /// Four FSR frames at twice the render size preserve a constant LDR colour
    /// everywhere, including through exposure estimation and RCAS sharpening.
    #[test]
    fn constant_colour_survives_four_upscaled_frames() {
        let _gpu = crate::gfx::test_gpu::lock();
        let instance = crate::gfx::test_gpu::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default())).ok()
        else {
            eprintln!("FSR upscaler GPU skipped: no test device");
            return;
        };
        // The features the game's device asks for (`surface_setup.rs`).
        let Some(features) = sp_fidelity_wgpu::features_for(adapter.features()) else {
            eprintln!("FSR upscaler GPU skipped: adapter lacks FSR features");
            return;
        };
        let storage = sp_fidelity_wgpu::storage_textures_per_stage(FfxEffect::Fsr3Upscaler)
            .expect("FSR3 states its storage texture requirement");
        if adapter.limits().max_storage_textures_per_shader_stage < storage {
            eprintln!("FSR upscaler GPU skipped: adapter lacks storage texture slots");
            return;
        }
        let Some((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                required_limits: adapter.limits(),
                ..Default::default()
            }))
            .ok()
        else {
            eprintln!("FSR upscaler GPU skipped: no FSR test device");
            return;
        };
        let render_size = [8, 8];
        let output_size = [16, 16];
        let texture = |label, size: [u32; 2], format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = texture(
            "FSR test constant color",
            render_size,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let color_bytes: Vec<u8> = (0..render_size[0] * render_size[1])
            .flat_map(|_| [64, 128, 191, 255])
            .collect();
        queue.write_texture(
            color.as_image_copy(),
            &color_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(render_size[0] * 4),
                rows_per_image: Some(render_size[1]),
            },
            color.size(),
        );
        let depth = texture(
            "FSR test constant depth",
            render_size,
            wgpu::TextureFormat::R32Float,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let depths = [0.5f32; 64];
        queue.write_texture(
            depth.as_image_copy(),
            bytemuck::cast_slice(&depths),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(render_size[0] * 4),
                rows_per_image: Some(render_size[1]),
            },
            depth.size(),
        );
        let output = texture(
            "FSR test output",
            output_size,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let output_view = output.create_view(&Default::default());
        let color_view = color.create_view(&Default::default());
        let depth_view = depth.create_view(&Default::default());
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("FSR upscaler test object bindings"),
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
        let motion_pass = MotionPass::new(&device, &object_layout);
        let motion = motion_pass.texture(&device, render_size, &depth_view);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("FSR upscaler test readback"),
            size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT * output_size[1]),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let upscaler = FsrUpscaler::new(
            &device,
            render_size,
            output_size,
            wgpu::TextureFormat::Rgba16Float,
        )
        .unwrap();
        let phases =
            ffx_fsr3_upscaler_get_jitter_phase_count(render_size[0] as i32, output_size[0] as i32);
        for frame in 0..4 {
            let mut encoder = device.create_command_encoder(&Default::default());
            if frame == 0 {
                // Zero motion remains in the texture for all four frames.
                let attachments = [Some(wgpu::RenderPassColorAttachment {
                    view: &motion.view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })];
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("FSR test zero motion"),
                    color_attachments: &attachments,
                    ..Default::default()
                });
            }
            let jitter = ffx_fsr3_upscaler_get_jitter_offset(frame, phases).unwrap();
            upscaler
                .dispatch(
                    &mut encoder,
                    &color_view,
                    &depth_view,
                    &motion,
                    &output_view,
                    [jitter.0, jitter.1],
                    render_size,
                    16.67,
                    frame == 0,
                    0.85,
                    0.1,
                    100.0,
                    1.0,
                )
                .unwrap();
            if frame == 3 {
                encoder.copy_texture_to_buffer(
                    output.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &readback,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                            rows_per_image: Some(output_size[1]),
                        },
                    },
                    output.size(),
                );
            }
            queue.submit([encoder.finish()]);
        }
        assert_eq!([output.width(), output.height()], output_size);
        readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.get_mapped_range(..).unwrap();
        let expected = [64.0 / 255.0, 128.0 / 255.0, 191.0 / 255.0];
        for row in 0..output_size[1] as usize {
            let start = row * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
            for col in 0..output_size[0] as usize {
                let at = start + col * 8;
                for channel in 0..3 {
                    let byte = at + channel * 2;
                    let actual = half::f16::from_le_bytes([bytes[byte], bytes[byte + 1]]).to_f32();
                    assert!(
                        (actual - expected[channel]).abs() <= 0.02,
                        "pixel ({col}, {row}) channel {channel}: {actual}, expected {}",
                        expected[channel]
                    );
                }
            }
        }
        drop(upscaler);
    }
}
