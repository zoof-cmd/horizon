// This file is part of the FidelityFX SDK.
//
// Copyright (C) 2021 Advanced Micro Devices, Inc.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files(the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and /or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions :
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.
//
//! AMD FidelityFX Super Resolution 1 (FSR 1) — Edge Adaptive Spatial Upsampling (EASU)
//! + Robust Contrast Adaptive Sharpening (RCAS). FP32 port of `ffx_fsr1.h` (MIT).
//!
//! As in `ffx_fsr1.h`, `FsrEasuCon` and `FsrRcasCon` compute the constants on the CPU
//! (`easu_constants`, `rcas_constant`), and `fsr1.wgsl` runs `FsrEasuF` and `FsrRcasF` as two
//! fullscreen passes. What differs from AMD's code, and why, is at the top of `fsr1.wgsl`.

use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};

/// EASU constants (con0..con3), matching `FsrEasuCon` output layout.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EasuConstants {
    con0: [f32; 4],
    con1: [f32; 4],
    con2: [f32; 4],
    con3: [f32; 4],
}

/// RCAS constants (sharpness in .x).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RcasConstants {
    con: [f32; 4],
}

/// Pipeline pair for EASU and RCAS.
struct Pipelines {
    easu: wgpu::RenderPipeline,
    rcas: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    easu_constants_buffer: wgpu::Buffer,
    rcas_constants_buffer: wgpu::Buffer,
    intermediate_texture: Option<wgpu::Texture>,
    intermediate_size: [u32; 2],
}

pub struct Fsr1 {
    /// EASU's output: the window's format without sRGB encoding, so RCAS reads the values EASU
    /// wrote, perceptual ones.
    format: wgpu::TextureFormat,
    /// RCAS writes an sRGB view: it turns its perceptual result linear for the hardware to
    /// encode again.
    decode: bool,
    pipelines: Pipelines,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl Fsr1 {
    /// Whether FSR 1 can upscale onto a target of `format`: 8 and 10 bits a channel, where the
    /// values are a picture's 0..1 (sRGB encoded or not). A float target holds light beyond 1,
    /// which RCAS's limiter does not expect.
    pub fn supports(format: wgpu::TextureFormat) -> bool {
        use wgpu::TextureFormat as F;
        matches!(
            format.remove_srgb_suffix(),
            F::Rgba8Unorm | F::Bgra8Unorm | F::Rgb10a2Unorm
        )
    }

    /// The FSR 1 upscaler onto `output`, the format of the target RCAS draws: the input is
    /// read, and EASU's result kept, in it without sRGB encoding (`upscale`).
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, output: wgpu::TextureFormat) -> Self {
        let format = output.remove_srgb_suffix();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("FSR 1"),
            source: wgpu::ShaderSource::Wgsl(include_str!("fsr1.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("FSR 1 bind group"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<EasuConstants>() as u64
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<RcasConstants>() as u64
                        ),
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("FSR 1 pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let easu = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("FSR 1 EASU"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_screen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_easu"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let rcas = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("FSR 1 RCAS"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_screen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_rcas"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: output,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let easu_constants_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("FSR 1 EASU constants"),
            size: std::mem::size_of::<EasuConstants>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let rcas_constants_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("FSR 1 RCAS constants"),
            size: std::mem::size_of::<RcasConstants>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            format,
            decode: output.is_srgb(),
            pipelines: Pipelines {
                easu,
                rcas,
                bind_group_layout,
                easu_constants_buffer,
                rcas_constants_buffer,
                intermediate_texture: None,
                intermediate_size: [0, 0],
            },
            device: device.clone(),
            queue: queue.clone(),
        }
    }

    /// Computes the four EASU constant vec4s (con0..con3) from input/output sizes.
    /// Port of `FsrEasuCon` (FP32). `input_viewport` is the rendered image resolution being
    /// upscaled (typically == `input_size` unless dynamic resolution uses a sub-rect).
    /// `input_size` is the resource size containing the input image.
    /// `output_size` is the display resolution to upscale to.
    pub fn easu_constants(
        input_viewport: [u32; 2],
        input_size: [u32; 2],
        output_size: [u32; 2],
    ) -> [[f32; 4]; 4] {
        let ivx = input_viewport[0] as f32;
        let ivy = input_viewport[1] as f32;
        let isx = input_size[0] as f32;
        let isy = input_size[1] as f32;
        let osx = output_size[0] as f32;
        let osy = output_size[1] as f32;

        // con0: output integer position to viewport pixel position
        let con0 = [
            ivx / osx,
            ivy / osy,
            0.5 * ivx / osx - 0.5,
            0.5 * ivy / osy - 0.5,
        ];

        // con1: viewport pixel to normalized image space, gather offsets
        let con1 = [1.0 / isx, 1.0 / isy, 1.0 / isx, -1.0 / isy];

        // con2: gather offsets from (0)
        let con2 = [-1.0 / isx, 2.0 / isy, 1.0 / isx, 2.0 / isy];

        // con3: gather offsets from (0)
        let con3 = [0.0, 4.0 / isy, 0.0, 0.0];

        [con0, con1, con2, con3]
    }

    /// RCAS's constant for Upscaling Sharpness `sharpness` (0..=1, the setting's
    /// 0..100). AMD's `FsrRcasCon` takes stops, 0 the sharpest and each one halving
    /// it: the setting's whole range spans two stops, `stops = (1 - s) * 2`, so 100
    /// is RCAS's sharpest and 0 a quarter of it, never none (the upscaled picture
    /// always wants some), and `con = exp2(-stops)`.
    pub fn rcas_constant(sharpness: f32) -> f32 {
        let stops = (1.0 - sharpness.clamp(0.0, 1.0)) * 2.0;
        2.0_f32.powf(-stops)
    }

    /// Upscales `input` (at `input_size`) to `output` (at `output_size`) using EASU then RCAS.
    /// `sharpness` is Upscaling Sharpness, 0..=1 (`rcas_constant`).
    /// The intermediate texture (EASU output) is recreated when `output_size` changes.
    ///
    /// Both filters work on perceptual (sRGB-encoded) values, as AMD asks: `input` must be a
    /// view without sRGB decoding (of an sRGB texture: its `remove_srgb_suffix` view), and
    /// `output` a view of the format `new` was given.
    pub fn upscale(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        input_size: [u32; 2],
        output: &wgpu::TextureView,
        output_size: [u32; 2],
        sharpness: f32,
    ) {
        // Recreate intermediate texture if output size changed.
        if self.pipelines.intermediate_size != output_size {
            let intermediate = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("FSR 1 intermediate (EASU output)"),
                size: wgpu::Extent3d {
                    width: output_size[0],
                    height: output_size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            self.pipelines.intermediate_texture = Some(intermediate);
            self.pipelines.intermediate_size = output_size;
        }

        let intermediate = self.pipelines.intermediate_texture.as_ref().unwrap();
        let intermediate_view = intermediate.create_view(&Default::default());

        // Sampler for both passes.
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("FSR 1 linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        // EASU constants.
        let easu_const = EasuConstants {
            con0: Self::easu_constants(input_size, input_size, output_size)[0],
            con1: Self::easu_constants(input_size, input_size, output_size)[1],
            con2: Self::easu_constants(input_size, input_size, output_size)[2],
            con3: Self::easu_constants(input_size, input_size, output_size)[3],
        };
        self.queue.write_buffer(
            &self.pipelines.easu_constants_buffer,
            0,
            bytemuck::cast_slice(&[easu_const]),
        );

        // RCAS constant.
        let rcas_const = RcasConstants {
            con: [
                Self::rcas_constant(sharpness),
                if self.decode { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
        };
        self.queue.write_buffer(
            &self.pipelines.rcas_constants_buffer,
            0,
            bytemuck::cast_slice(&[rcas_const]),
        );

        // EASU pass: input -> intermediate.
        {
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("FSR 1 EASU bind group"),
                layout: &self.pipelines.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(input),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.pipelines.easu_constants_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.pipelines.rcas_constants_buffer.as_entire_binding(),
                    },
                ],
            });

            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("FSR 1 EASU"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &intermediate_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            rp.set_pipeline(&self.pipelines.easu);
            rp.set_bind_group(0, &bind_group, &[]);
            rp.draw(0..3, 0..1);
        }

        // RCAS pass: intermediate -> output.
        {
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("FSR 1 RCAS bind group"),
                layout: &self.pipelines.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&intermediate_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.pipelines.easu_constants_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.pipelines.rcas_constants_buffer.as_entire_binding(),
                    },
                ],
            });

            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("FSR 1 RCAS"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            rp.set_pipeline(&self.pipelines.rcas);
            rp.set_bind_group(0, &bind_group, &[]);
            rp.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("fsr1.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn easu_constants_are_amds() {
        // 1920x1080 to 3840x2160, as `FsrEasuCon` gives them.
        let con = Fsr1::easu_constants([1920, 1080], [1920, 1080], [3840, 2160]);
        assert_eq!(con[0], [0.5, 0.5, -0.25, -0.25]);
        assert_eq!(
            con[1],
            [1.0 / 1920.0, 1.0 / 1080.0, 1.0 / 1920.0, -1.0 / 1080.0]
        );
        assert_eq!(
            con[2],
            [-1.0 / 1920.0, 2.0 / 1080.0, 1.0 / 1920.0, 2.0 / 1080.0]
        );
        assert_eq!(con[3], [0.0, 4.0 / 1080.0, 0.0, 0.0]);
    }

    #[test]
    fn upscaling_sharpness_maps_to_rcas_stops() {
        // Sharpness 1 is RCAS's sharpest (0 stops), 0.5 one stop less, 0 two.
        assert_eq!(Fsr1::rcas_constant(1.0), 1.0);
        assert_eq!(Fsr1::rcas_constant(0.5), 0.5);
        assert_eq!(Fsr1::rcas_constant(0.0), 0.25);
        assert_eq!(Fsr1::rcas_constant(-1.0), 0.25);
        assert_eq!(Fsr1::rcas_constant(2.0), 1.0);
    }

    /// Runs EASU and RCAS on an `Rgba8Unorm` picture of `size`, filled per pixel by
    /// `value`, to `out` at `sharpness`; the red channel of the result, row by row.
    /// None without a GPU.
    fn upscale(
        size: [u32; 2],
        out: [u32; 2],
        sharpness: f32,
        value: impl Fn(u32, u32) -> u8,
    ) -> Option<Vec<f32>> {
        let (_, device, queue) = crate::gfx::test_gpu::optional_device()?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = |size: [u32; 2], usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("FSR 1 test"),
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
        let input = texture(
            size,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let data: Vec<u8> = (0..size[1])
            .flat_map(|y| (0..size[0]).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let v = value(x, y);
                [v, v, v, 255]
            })
            .collect();
        queue.write_texture(
            input.as_image_copy(),
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: None,
            },
            input.size(),
        );
        let output = texture(
            out,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let mut fsr1 = Fsr1::new(&device, &queue, format);
        let mut encoder = device.create_command_encoder(&Default::default());
        fsr1.upscale(
            &mut encoder,
            &input.create_view(&Default::default()),
            size,
            &output.create_view(&Default::default()),
            out,
            sharpness,
        );
        let row = (out[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("FSR 1 test readback"),
            size: u64::from(row * out[1]),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            output.size(),
        );
        queue.submit([encoder.finish()]);
        staging.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let mapped = staging.slice(..).get_mapped_range().unwrap();
        let red = mapped
            .chunks(row as usize)
            .flat_map(|r| {
                r[..(out[0] * 4) as usize]
                    .chunks(4)
                    .map(|p| f32::from(p[0]) / 255.0)
            })
            .collect();
        Some(red)
    }

    #[test]
    fn a_flat_picture_stays_flat() {
        let _gpu = crate::gfx::test_gpu::lock();
        // 2x and an uneven 1.5x, at the sharpest; and RCAS alone at 1x.
        for (out, sharpness) in [([512, 288], 1.0), ([384, 216], 1.0), ([256, 144], 1.0)] {
            let Some(red) = upscale([256, 144], out, sharpness, |_, _| 128) else {
                return;
            };
            let worst = red
                .iter()
                .map(|v| (v - 128.0 / 255.0).abs())
                .fold(0.0, f32::max);
            assert!(worst <= 1.0 / 255.0, "{out:?}: off by {worst}");
        }
    }

    #[test]
    fn an_edge_stays_sharper_than_bilinear_and_does_not_ring() {
        let _gpu = crate::gfx::test_gpu::lock();
        // Black on the left half, white on the right, upscaled 2x without RCAS's
        // sharpening's help (sharpness 0, two stops less) and with it (1).
        for sharpness in [0.0, 1.0] {
            let Some(red) = upscale(
                [64, 16],
                [128, 32],
                sharpness,
                |x, _| if x < 32 { 0 } else { 255 },
            ) else {
                return;
            };
            let row = &red[16 * 128..17 * 128];
            // How much grey the edge has: bilinear gives the two pixels either side
            // of it 0.25 and 0.75, a blur of 0.5 in all.
            let blur: f32 = row.iter().map(|v| v.min(1.0 - v)).sum();
            assert!(
                blur < 0.45,
                "sharpness {sharpness}: blur {blur}, row {row:?}"
            );
            // EASU's deringing and RCAS's limiter keep every value within 0..1 and
            // the flat sides flat.
            for (x, v) in row.iter().enumerate() {
                if x < 60 {
                    assert!(*v <= 1.0 / 255.0, "sharpness {sharpness}: {x} is {v}");
                } else if x > 67 {
                    assert!(*v >= 254.0 / 255.0, "sharpness {sharpness}: {x} is {v}");
                }
            }
            // And it goes one way only, from black to white.
            assert!(
                row.windows(2).all(|w| w[1] >= w[0]),
                "sharpness {sharpness}: {row:?}"
            );
        }
    }
}
