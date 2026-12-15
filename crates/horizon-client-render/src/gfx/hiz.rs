//! An isolated raster depth pyramid. The pack renderer does not use it yet.

pub use horizon_shader_api::manifest::HiZReduction as Reduce;
use wgpu::util::DeviceExt;

pub struct HiZ {
    pub texture: wgpu::Texture,
    pub mip_views: Vec<wgpu::TextureView>,
    pub full_view: wgpu::TextureView,
    pub size: [u32; 2],
    pub mips: u32,
}

pub struct HiZPipelines {
    copy_layout: wgpu::BindGroupLayout,
    reduce_layout: wgpu::BindGroupLayout,
    copy: wgpu::RenderPipeline,
    reduce: wgpu::RenderPipeline,
    reduction: wgpu::Buffer,
}

impl HiZ {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        assert!(width > 0 && height > 0);
        let mips = u32::BITS - width.max(height).leading_zeros();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Hi-Z"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let full_view = texture.create_view(&Default::default());
        let mip_views = (0..mips)
            .map(|mip| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self {
            texture,
            mip_views,
            full_view,
            size: [width, height],
            mips,
        }
    }

    pub fn build(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &HiZPipelines,
        depth_view: &wgpu::TextureView,
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Hi-Z depth"),
            layout: &pipelines.copy_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(depth_view),
            }],
        });
        draw(encoder, &self.mip_views[0], &pipelines.copy, &group);
        for mip in 1..self.mips as usize {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Hi-Z reduction"),
                layout: &pipelines.reduce_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&self.mip_views[mip - 1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: pipelines.reduction.as_entire_binding(),
                    },
                ],
            });
            draw(encoder, &self.mip_views[mip], &pipelines.reduce, &group);
        }
    }
}

impl HiZPipelines {
    pub fn new(device: &wgpu::Device, reduce: Reduce) -> Self {
        let texture = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let copy_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Hi-Z copy"),
            entries: &[texture],
        });
        let uniform = wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let reduce_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Hi-Z reduce"),
            entries: &[texture, uniform],
        });
        let copy = pipeline(
            device,
            &copy_layout,
            include_str!("hiz_copy.wgsl"),
            "vs_copy",
            "fs_copy",
        );
        let reduce_pipeline = pipeline(
            device,
            &reduce_layout,
            include_str!("hiz_reduce.wgsl"),
            "vs_reduce",
            "fs_reduce",
        );
        let nearest = u32::from(reduce == Reduce::Max);
        let reduction = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Hi-Z reduction mode"),
            contents: bytemuck::bytes_of(&nearest),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        Self {
            copy_layout,
            reduce_layout,
            copy,
            reduce: reduce_pipeline,
            reduction,
        }
    }
}

fn pipeline(
    device: &wgpu::Device,
    bindings: &wgpu::BindGroupLayout,
    source: &str,
    vertex: &str,
    fragment: &str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Hi-Z"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Hi-Z"),
        bind_group_layouts: &[Some(bindings)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Hi-Z"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::R32Float,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn draw(
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Hi-Z"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiz_odd_depth_readback() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        let (device, queue) = crate::gfx::test_gpu::device(&adapter);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Hi-Z test depth"),
            size: wgpu::Extent3d {
                width: 13,
                height: 7,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&Default::default());
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Hi-Z test depth"),
            source: wgpu::ShaderSource::Wgsl(
                "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
                    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
                }
                @fragment fn fs(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {
                    return (floor(p.x) + floor(p.y) * 13.0) / 128.0;
                }"
                .into(),
            ),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Hi-Z test depth"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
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
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Hi-Z test depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.draw(0..3, 0..1);
        }
        for mode in [Reduce::Max, Reduce::Min] {
            let hiz = HiZ::new(&device, 13, 7);
            assert_eq!(hiz.mips, 4);
            let pipelines = HiZPipelines::new(&device, mode);
            hiz.build(&device, &mut encoder, &pipelines, &depth_view);
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Hi-Z readback"),
                size: 256 * 8,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            for (mip, offset, width, height) in [(0, 0, 13, 7), (3, 256 * 7, 1, 1)] {
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &hiz.texture,
                        mip_level: mip,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &read,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset,
                            bytes_per_row: Some(256),
                            rows_per_image: None,
                        },
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
            }
            queue.submit([encoder.finish()]);
            read.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = read.get_mapped_range(..).unwrap();
            let value =
                |offset: usize| f32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
            for y in 0..7 {
                for x in 0..13 {
                    assert_eq!(value(y * 256 + x * 4), (x + y * 13) as f32 / 128.0);
                }
            }
            let expected = if mode == Reduce::Max {
                90.0 / 128.0
            } else {
                0.0
            };
            assert_eq!(value(256 * 7), expected);
            drop(data);
            read.unmap();
            encoder = device.create_command_encoder(&Default::default());
        }
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }
}
