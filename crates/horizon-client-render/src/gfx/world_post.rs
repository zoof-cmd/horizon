//! Resolution scale, FXAA and TAA (Horizon settings): the world renders into its
//! own target at the scaled size, then one full-screen pass copies or
//! anti-aliases it onto the screen, under the hand and HUD. With none on,
//! the world renders straight to the screen.
//!
//! TAA jitters the world's projection by a sub-pixel offset each frame and blends
//! the frame into a history reprojected through the depth buffer: its motion
//! vectors are the camera's, so what moves on its own leans on the neighbourhood
//! clamp alone.

mod fsr;

use std::cell::Cell;

use glam::{DMat4, DVec3, Mat4, Vec2, Vec4};
use sp_fidelity::fsr3upscaler::{
    ffx_fsr3_upscaler_get_jitter_offset, ffx_fsr3_upscaler_get_jitter_phase_count,
};

use super::world_warp::{WarpedMotion, WorldWarp};

/// The least a world is scaled to when memory runs out.
const MIN_SCALE: f32 = 0.25;
/// The TAA history format: 8 bits would band as frames accumulate.
const HISTORY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The motion texture's format (`frame_gen/motion.rs`): the picture's light in
/// four halves, the vector of what moves on its own in the first two.
const MOTION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// What FSR 3.1 writes its picture to, as storage: a format every GPU can.
const FSR_OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Which temporal upscaler rebuilds the world while TAA is on (`Post::set_upscaler`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpscalerKind {
    /// Horizon's own TAA (`world_post.wgsl`).
    #[default]
    Taa,
    /// AMD FidelityFX Super Resolution 3.1's upscaler (`fsr.rs`).
    Fsr,
}

/// `HORIZON_UPSCALER=taa|fsr`: the upscaler whatever the setting, to compare them.
fn upscaler_override() -> Option<UpscalerKind> {
    match std::env::var("HORIZON_UPSCALER")
        .ok()?
        .to_ascii_lowercase()
        .as_str()
    {
        "taa" => Some(UpscalerKind::Taa),
        "fsr" => Some(UpscalerKind::Fsr),
        _ => None,
    }
}

/// FSR 3.1 for one world size and output size: its context, the motion texture at the world's
/// size, and the picture it writes at the output's, with the bindings that show it.
struct FsrPath {
    render: [u32; 2],
    output: [u32; 2],
    upscaler: fsr::FsrUpscaler,
    motion: fsr::MotionTexture,
    picture: wgpu::TextureView,
    show: wgpu::BindGroup,
    /// No frame went through it yet: the first starts FSR's history over.
    fresh: Cell<bool>,
    /// Made for a `shaders/` pack's picture (`finish_pack_fsr`): its motion reads the pack's
    /// depth, turned into the engine's (`pack_depth`).
    pack: bool,
}

/// A `shaders/` pack's depthtex0 in the engine's convention, for FSR 3.1 and frame generation:
/// the screen's rows and reversed depth (`fsr_pack_depth.wgsl`), at the pack's render size.
struct PackDepth {
    size: [u32; 2],
    view: wgpu::TextureView,
}

struct WorldTarget {
    size: [u32; 2],
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    group: wgpu::BindGroup,
    /// `group` with a nearest-filtering sampler (`crisp_scale`).
    crisp: wgpu::BindGroup,
    taa: Option<History>,
    /// The world resolved, at `resolved_size`, made on first use (`resolved`); `Some(None)`
    /// where there was no video memory for it, until the target is made again.
    resolved: Option<Option<wgpu::TextureView>>,
}

/// TAA's two history textures at the output size (the world's, times the upscale), written
/// in turn: `accumulate[i]` writes `history[i]` from the world and `history[1 - i]`; `show[i]`
/// copies `history[i]` to the screen.
struct History {
    size: [u32; 2],
    history: [wgpu::TextureView; 2],
    /// This frame's picture, rebuilt at the output size (`fs_upsample`).
    upsampled: wgpu::TextureView,
    /// The upsample's bindings: the world and the uniform.
    upsample: wgpu::BindGroup,
    /// The accumulation's bindings, one per history slot.
    accumulate: [wgpu::BindGroup; 2],
    show: [wgpu::BindGroup; 2],
}

/// `world_post.wgsl`'s `Taa`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TaaUniform {
    /// This frame's unjittered clip space to the previous frame's.
    reproject: [[f32; 4]; 4],
    /// xy: this frame's jitter in clip space; z: 1 when the history is unusable.
    jitter: [f32; 4],
    /// The render size (xy) and the output size (zw).
    sizes: [f32; 4],
    /// The camera motion when a world warp bends either frame (`WarpedMotion`), which
    /// `reproject` cannot carry; zero otherwise.
    motion: WarpedMotion,
}

/// TAA's GPU resources, absent when the device cannot compile the shader.
struct TaaResources {
    upsample_layout: wgpu::BindGroupLayout,
    accumulate_layout: wgpu::BindGroupLayout,
    upsample: wgpu::RenderPipeline,
    accumulate: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
}

/// One frame handed to an upscaler backend: the jittered world at `render_size` and what
/// it needs to rebuild it at `output_size`. The motion is the camera's alone (`reproject`),
/// and what moves on its own carries its own (`motion`).
// Only TAA reads it so far; a vendor backend reads the rest (#12918).
#[allow(dead_code)]
pub(super) struct UpscaleFrame<'a> {
    /// The world's colour, rendered with this frame's jitter.
    pub color: &'a wgpu::TextureView,
    /// The world's depth, at `render_size`.
    pub depth: &'a wgpu::TextureView,
    /// The motion of what moves on its own, at `render_size` (`motion.wgsl`).
    pub motion: &'a wgpu::BindGroup,
    pub render_size: [u32; 2],
    pub output_size: [u32; 2],
    /// The jitter in clip space, as added to the projection.
    pub jitter_clip: [f32; 2],
    /// The same jitter in rendered pixels, y down.
    pub jitter_pixels: [f32; 2],
    /// This frame's unjittered clip space to the previous frame's.
    pub reproject: [[f32; 4]; 4],
    /// The same through a world warp, when either frame is bent (`WarpedMotion::is_warped`).
    pub warped_motion: WarpedMotion,
    /// The history is unusable: a cut, a resize, a frame without the upscaler.
    pub reset: bool,
    /// Frames jittered so far.
    pub index: u32,
}

/// Something that turns the jittered low-resolution world into the output picture.
/// TAA (`TaaResources`) is the only backend; `Target` is the per-size state a backend
/// keeps beside the world target (TAA's history textures).
pub(super) trait UpscalerBackend {
    type Target;
    /// The name its GPU timing is shown under.
    fn name(&self) -> &'static str;
    /// Write this frame's output and return the bind group that shows it (`draw_onto`).
    fn resolve<'t>(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &UpscaleFrame<'_>,
        target: &'t Self::Target,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> &'t wgpu::BindGroup;
}

impl UpscalerBackend for TaaResources {
    type Target = History;

    fn name(&self) -> &'static str {
        "TAA"
    }

    fn resolve<'t>(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &UpscaleFrame<'_>,
        taa: &'t History,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> &'t wgpu::BindGroup {
        let i = (frame.index % 2) as usize;
        let uniform = TaaUniform {
            reproject: frame.reproject,
            jitter: [
                frame.jitter_clip[0],
                frame.jitter_clip[1],
                if frame.reset { 1.0 } else { 0.0 },
                0.0,
            ],
            sizes: [
                frame.render_size[0] as f32,
                frame.render_size[1] as f32,
                frame.output_size[0] as f32,
                frame.output_size[1] as f32,
            ],
            motion: frame.warped_motion,
        };
        uploads.buffer(encoder, &self.uniform, 0, bytemuck::bytes_of(&uniform));
        let mut timing = timing;
        // The upsample: this frame's picture at the output size, each pixel the
        // jittered world's sample nearest it and how near it was.
        {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: &taa.upsampled,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Horizon TAA upsample"),
                timestamp_writes: timing.as_deref_mut().and_then(|t| t.writes("TAA upsample")),
                color_attachments: &attachments,
                ..Default::default()
            });
            pass.set_pipeline(&self.upsample);
            pass.set_bind_group(0, &taa.upsample, &[]);
            pass.draw(0..3, 0..1);
        }
        // The accumulation: this frame's picture blended into the history.
        {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: &taa.history[i],
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Horizon TAA"),
                timestamp_writes: timing.and_then(|t| t.writes(self.name())),
                color_attachments: &attachments,
                ..Default::default()
            });
            pass.set_pipeline(&self.accumulate);
            pass.set_bind_group(0, &taa.accumulate[i], &[]);
            pass.set_bind_group(1, frame.motion, &[]);
            pass.draw(0..3, 0..1);
        }
        &taa.show[i]
    }
}

pub struct Post {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Nearest filtering, for a scale that divides the screen by a whole number (`crisp_scale`).
    crisp_sampler: wgpu::Sampler,
    copy: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    /// AMD's RCAS: the upscaled picture's edges get their crispness back, where
    /// the range around them allows it.
    rcas: wgpu::RenderPipeline,
    /// The strength `rcas` was built with (`set_sharpness`), and what rebuilding it takes.
    sharpness: f32,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    /// World resolution relative to the window (0.25..=2.0).
    pub scale: f32,
    pub antialias: bool,
    pub taa: bool,
    /// Output pixels per rendered pixel while TAA is on (1: native): the world renders
    /// this much smaller and TAA rebuilds it at the resolution scale's size.
    pub upscale: f32,
    /// `upscale` is held at 1 (`hold_upscale`): a native pack's world gets TAA at its own size,
    /// where its `[tonemap]` reads `previous` (`Capabilities::engine_upscale`).
    upscale_held: bool,
    /// TAA runs this frame (`jitter`): not on the title screen, under a `shaders/` pack, or
    /// under a native one the renderer doesn't resolve (`Capabilities::engine_resolve`).
    taa_on: bool,
    /// The world is jittered this frame: with `taa_on`, or for a native pack that resolves its
    /// own (`Capabilities::jitter`), which reads the offset in `frame.jitter`.
    jitter_on: bool,
    /// The layout of the motion's bindings (TAA's second group).
    motion_layout: wgpu::BindGroupLayout,
    /// The motion of what moves on its own this frame, for TAA's reprojection.
    motion: Option<wgpu::BindGroup>,
    /// The bindings for a frame without motion: one texel of nothing.
    no_motion: wgpu::BindGroup,
    target: Option<WorldTarget>,
    taa_resources: Option<TaaResources>,
    /// Frames jittered so far (the Halton index), and which history the next resolve writes.
    taa_frame: u32,
    /// The last TAA frame's unjittered `view_proj` and camera, `None` once a frame ran without it.
    taa_previous: Option<(DMat4, DVec3, Option<WorldWarp>)>,
    taa_this_frame: TaaUniform,
    light_key: Option<LightKey>,
    /// The upscaler the Upscaler setting picks (`set_upscaler`).
    upscaler: UpscalerKind,
    /// FSR's motion pass, where the device has what FSR 3.1 needs; None keeps TAA.
    fsr_motion: Option<fsr::MotionPass>,
    /// FSR at this frame's sizes, made by `prepare` while it runs.
    fsr: Option<FsrPath>,
    /// FSR could not be made or failed a frame: TAA takes over until the game restarts.
    fsr_failed: Cell<bool>,
    /// When FSR last ran, for its frame time.
    fsr_last: Cell<Option<std::time::Instant>>,
    /// The camera's near and far planes' distances and its vertical field of view in
    /// radians, from this frame's projection (`jitter`), for FSR.
    camera_planes: [f32; 3],
    /// This frame is a `shaders/` pack's (`set_pack_frame`).
    pack_frame: bool,
    /// FSR 3.1 rebuilds the pack's picture this frame (`jitter`): it runs with the Upscaler on
    /// FSR while the pack draws smaller than the window.
    pack_fsr: bool,
    /// The pack's unjittered projection and camera last frame, for its motion vectors.
    pack_previous: Option<(DMat4, DVec3, Option<WorldWarp>)>,
    /// The window's size the pack's picture is rebuilt to.
    pack_output: [u32; 2],
    /// The pack's depth in the engine's convention, and what converts it.
    pack_depth: Option<PackDepth>,
    pack_depth_pipeline: Option<fsr::PackDepthPipelines>,
}

/// What the colour TAA's history keeps was drawn under: a change makes the history unusable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LightKey {
    /// No pack: HDR's gain bakes `settings` into the colour (`[0; 4]` without it).
    Engine { gain: bool, settings: [f32; 4] },
    /// A native (API 0.2) pack's frame, lit for the display its `Frame` describes.
    Pack(super::output::DisplayValues),
}

impl LightKey {
    /// A frame without a pack. Without gain the settings don't change the colour: the
    /// history stays through a change of them alone.
    pub(super) fn engine(gain: bool, settings: [f32; 4]) -> Self {
        let settings = if gain { settings } else { [0.0; 4] };
        Self::Engine { gain, settings }
    }
}

/// world_post.wgsl with the world warp's functions, which TAA reprojects through.
fn shader() -> String {
    super::world_warp::with_warp(include_str!("../world_post.wgsl"))
}

impl Post {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon post"),
            source: wgpu::ShaderSource::Wgsl(shader().into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Horizon post bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let texture = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Horizon post"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = |entry: &str, layout: &wgpu::PipelineLayout, format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Horizon post"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_post"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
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
        // The motion of what moves on its own: its own group, changed every frame,
        // while the history's bindings stay.
        let motion_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Horizon TAA motion bindings"),
            entries: &[texture(0, float)],
        });
        // A frame without motion: one texel of nothing.
        let blank_motion = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Horizon TAA blank motion"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: MOTION_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let no_motion = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Horizon TAA blank motion"),
            layout: &motion_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&blank_motion),
            }],
        });
        let taa_resources = {
            // The upsample reads the world and the uniform.
            let upsample_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Horizon TAA upsample bindings"),
                    entries: &[
                        texture(0, float),
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                    ],
                });
            // The accumulation reads the world, the history, the depth and the
            // picture the upsample made.
            let accumulate_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Horizon TAA accumulation bindings"),
                    entries: &[
                        texture(0, float),
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                        texture(2, float),
                        // A depth view through an unfilterable float binding: the
                        // texel is the same, and the GLSL backend can read it.
                        texture(3, wgpu::TextureSampleType::Float { filterable: false }),
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        texture(6, float),
                    ],
                });
            let upsample_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon TAA upsample"),
                    bind_group_layouts: &[Some(&upsample_layout)],
                    ..Default::default()
                });
            let accumulate_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon TAA"),
                    bind_group_layouts: &[Some(&accumulate_layout), Some(&motion_layout)],
                    ..Default::default()
                });
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let taa_pipeline = |label, layout, entry| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_post"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: HISTORY_FORMAT,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
            let upsample = taa_pipeline(
                "Horizon TAA upsample",
                &upsample_pipeline_layout,
                "fs_upsample",
            );
            let accumulate =
                taa_pipeline("Horizon TAA", &accumulate_pipeline_layout, "fs_accumulate");
            let internal = pollster::block_on(internal.pop());
            match internal.or(pollster::block_on(validation.pop())) {
                None => {
                    let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Horizon TAA"),
                        size: std::mem::size_of::<TaaUniform>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    Some(TaaResources {
                        upsample_layout,
                        accumulate_layout,
                        upsample,
                        accumulate,
                        uniform,
                    })
                }
                Some(e) => {
                    log::warn!("Horizon renderer: temporal anti-aliasing unavailable ({e})");
                    None
                }
            }
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Horizon post"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let crisp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Horizon post (nearest)"),
            ..Default::default()
        });
        // FSR 3.1 where the device was given the features it asks for (`surface_setup.rs`)
        // and has the storage textures its passes bind.
        let fsr_storage = sp_fidelity_wgpu::storage_textures_per_stage(
            sp_fidelity::types::FfxEffect::Fsr3Upscaler,
        );
        let fsr_motion = (sp_fidelity_wgpu::features_for(device.features()).is_some()
            && fsr_storage
                .is_some_and(|n| device.limits().max_storage_textures_per_shader_stage >= n))
        .then(|| fsr::MotionPass::new(device, &motion_layout));
        Self {
            shader: shader.clone(),
            pipeline_layout: pipeline_layout.clone(),
            copy: pipeline("fs_copy", &pipeline_layout, format),
            fxaa: pipeline("fs_fxaa", &pipeline_layout, format),
            rcas: rcas_pipeline(device, &shader, &pipeline_layout, format, 0.85),
            sharpness: 0.85,
            layout,
            sampler,
            crisp_sampler,
            format,
            scale: 1.0,
            antialias: false,
            taa: false,
            upscale: 1.0,
            upscale_held: false,
            taa_on: false,
            jitter_on: false,
            motion_layout,
            motion: None,
            no_motion,
            target: None,
            taa_resources,
            taa_frame: 0,
            taa_previous: None,
            taa_this_frame: bytemuck::Zeroable::zeroed(),
            light_key: None,
            upscaler: UpscalerKind::Taa,
            fsr_motion,
            fsr: None,
            fsr_failed: Cell::new(false),
            fsr_last: Cell::new(None),
            camera_planes: [0.05, 1000.0, 1.0],
            pack_frame: false,
            pack_fsr: false,
            pack_previous: None,
            pack_output: [1, 1],
            pack_depth: None,
            pack_depth_pipeline: None,
        }
    }

    /// Whether this frame is a `shaders/` pack's, set before `jitter`: with the Upscaler on
    /// FSR, FSR 3.1 then rebuilds the pack's picture (`finish_pack_fsr`) in FSR 1's place.
    pub(super) fn set_pack_frame(&mut self, pack: bool) {
        self.pack_frame = pack;
    }

    /// FSR 3.1 rebuilds a `shaders/` pack's picture this frame: the pack draws jittered
    /// (`pack_jitter_clip`) and leaves its picture to `finish_pack_fsr`.
    pub(super) fn pack_fsr_running(&self) -> bool {
        self.pack_fsr
    }

    /// The jitter a `shaders/` pack's projection takes this frame, in clip space; zero
    /// unless FSR 3.1 rebuilds its picture.
    pub(super) fn pack_jitter_clip(&self) -> [f32; 2] {
        if self.pack_fsr {
            self.jitter_clip()
        } else {
            [0.0; 2]
        }
    }

    /// Whether FSR 3.1 could take a pack's frame: picked, available, and an SDR frame.
    fn pack_fsr_wanted(&self) -> bool {
        self.pack_frame
            && self.upscaler == UpscalerKind::Fsr
            && self.fsr_motion.is_some()
            && !self.fsr_failed.get()
            && self.format != wgpu::TextureFormat::Rgba16Float
    }

    /// A pack frame's jitter for FSR 3.1: its sequence at the pack's render size, and the
    /// reprojection of the pack's camera since the last frame, for the motion vectors.
    fn pack_jitter(
        &mut self,
        size: [u32; 2],
        output: [u32; 2],
        view_proj: Mat4,
        camera: DVec3,
        warp: Option<WorldWarp>,
    ) -> Mat4 {
        self.taa_on = false;
        self.taa_previous = None;
        self.jitter_on = true;
        self.pack_fsr = true;
        self.pack_output = output;
        self.taa_frame = self.taa_frame.wrapping_add(1);
        self.camera_planes = camera_planes(view_proj);
        let phases =
            ffx_fsr3_upscaler_get_jitter_phase_count(size[0] as i32, output[0] as i32).max(1);
        let i = (self.taa_frame % phases as u32) as i32;
        let (x, y) = ffx_fsr3_upscaler_get_jitter_offset(i, phases).unwrap_or((0.0, 0.0));
        let jitter = Vec2::new(x, -y) * 2.0 / Vec2::new(size[0] as f32, size[1] as f32);
        let current = view_proj.as_dmat4();
        let warp = warp.filter(WorldWarp::is_valid);
        let (reproject, motion, reset) = match self.pack_previous {
            Some((previous, previous_camera, previous_warp)) => (
                reprojection(previous, previous_camera, current, camera),
                WarpedMotion::new(
                    (previous, previous_camera, previous_warp),
                    (current, camera, warp),
                ),
                0.0,
            ),
            None => (DMat4::IDENTITY, bytemuck::Zeroable::zeroed(), 1.0),
        };
        self.pack_previous = Some((current, camera, warp));
        self.taa_this_frame = TaaUniform {
            reproject: reproject.as_mat4().to_cols_array_2d(),
            jitter: [jitter.x, jitter.y, reset, 0.0],
            sizes: [
                size[0] as f32,
                size[1] as f32,
                output[0] as f32,
                output[1] as f32,
            ],
            motion,
        };
        Mat4::from_translation(jitter.extend(0.0))
    }

    /// The pack's depth at `size` in the engine's convention, made where missing.
    fn fit_pack_depth(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if self.pack_depth.as_ref().is_some_and(|d| d.size == size) {
            return;
        }
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Shader pack depth for FSR"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        self.pack_depth = Some(PackDepth { size, view });
    }

    /// A `shaders/` pack's depthtex0 (GL's rows and window depth; `from_pack`), or the
    /// engine's own depth where the pack wrote none, into the engine's convention at its size:
    /// what FSR 3.1's motion and depth, and frame generation, read.
    pub(super) fn convert_pack_depth(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pack_depth: &wgpu::TextureView,
        from_pack: bool,
    ) -> wgpu::TextureView {
        let texture = pack_depth.texture();
        let size = [texture.width(), texture.height()];
        self.fit_pack_depth(device, size);
        let pipelines = self
            .pack_depth_pipeline
            .get_or_insert_with(|| fsr::pack_depth_pipeline(device));
        let layout = &pipelines.layout;
        let pipeline = if from_pack {
            &pipelines.convert
        } else {
            &pipelines.copy
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shader pack depth for FSR"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(pack_depth),
            }],
        });
        let target = &self.pack_depth.as_ref().expect("fitted above").view;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Shader pack depth for FSR"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: target,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        target.clone()
    }

    /// FSR 3.1 rebuilds a `shaders/` pack's `picture` (what its `final` drew at the render
    /// size, in the screen's rows) onto `screen`, from the depth `convert_pack_depth` made
    /// this frame (`depth`), which its motion vectors read too.
    /// False where it doesn't run or failed (logged, and FSR 1 from then on): the caller then
    /// upscales the picture itself.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_pack_fsr(
        &mut self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        picture: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> bool {
        let render = [picture.texture().width(), picture.texture().height()];
        let ready = self.pack_fsr
            && self
                .fsr
                .as_ref()
                .is_some_and(|f| f.pack && f.render == render && f.output == self.pack_output);
        if !ready || self.fsr_motion.is_none() {
            return false;
        }
        let (Some(path), Some(motion)) = (&self.fsr, &self.fsr_motion) else {
            return false;
        };
        motion.record(
            uploads,
            encoder,
            self.taa_this_frame.reproject,
            self.taa_this_frame.motion,
            render,
            self.motion.as_ref().unwrap_or(&self.no_motion),
            &path.motion,
        );
        let now = std::time::Instant::now();
        let delta = self
            .fsr_last
            .replace(Some(now))
            .map_or(16.7, |last| (now - last).as_secs_f32() * 1000.0);
        let [near, far, fov_y] = self.camera_planes;
        let j = self.taa_this_frame.jitter;
        let jitter = [
            j[0] * render[0] as f32 * 0.5,
            -j[1] * render[1] as f32 * 0.5,
        ];
        let result = path.upscaler.dispatch(
            encoder,
            picture,
            depth,
            &path.motion,
            &path.picture,
            jitter,
            render,
            delta,
            j[2] > 0.5 || path.fresh.replace(false),
            self.sharpness,
            near,
            far,
            fov_y,
        );
        if let Err(error) = result {
            log::warn!(
                "Horizon renderer: AMD FSR 3.1 failed on a shader pack ({error}); FSR 1 instead"
            );
            self.fsr_failed.set(true);
            return false;
        }
        self.draw_onto(encoder, screen, &path.show, &self.copy, timing);
        true
    }

    /// The Upscaler setting: which temporal upscaler rebuilds the world while TAA is on
    /// (`HORIZON_UPSCALER` overrides it).
    pub fn set_upscaler(&mut self, kind: UpscalerKind) {
        let kind = upscaler_override().unwrap_or(kind);
        if kind != self.upscaler {
            // TAA's history stood still while FSR ran (and the other way round).
            self.taa_previous = None;
            self.upscaler = kind;
        }
    }

    /// Whether FSR 3.1 rebuilds the world this frame in TAA's place: picked, available, TAA on
    /// without a native pack holding its upscaling, and the frame SDR. FSR's LDR input is the
    /// picture's 0..1; an HDR float frame keeps TAA.
    fn fsr_active(&self) -> bool {
        self.upscaler == UpscalerKind::Fsr
            && self.fsr_motion.is_some()
            && !self.fsr_failed.get()
            && self.taa_on
            && !self.upscale_held
            && self.format != wgpu::TextureFormat::Rgba16Float
    }

    /// Makes FSR for this frame's sizes where it runs, and drops it where it doesn't.
    fn fit_fsr(&mut self, device: &wgpu::Device) {
        let pack = self.pack_fsr;
        let sizes = if pack {
            self.target.as_ref().map(|t| (t.size, self.pack_output))
        } else {
            self.target
                .as_ref()
                .and_then(|t| Some((t.size, t.taa.as_ref()?.size)))
                .filter(|_| self.fsr_active())
        };
        let Some((render, output)) = sizes else {
            self.fsr = None;
            return;
        };
        if self
            .fsr
            .as_ref()
            .is_some_and(|f| f.render == render && f.output == output && f.pack == pack)
        {
            return;
        }
        if pack {
            self.fit_pack_depth(device, render);
        }
        // The old context's textures go first, as the world's own target's do.
        self.fsr = None;
        let made = fsr::FsrUpscaler::new(device, render, output, FSR_OUTPUT_FORMAT);
        let upscaler = match made {
            Ok(upscaler) => upscaler,
            Err(error) => {
                log::warn!("Horizon renderer: AMD FSR 3.1 is unavailable ({error}); TAA instead");
                self.fsr_failed.set(true);
                return;
            }
        };
        let (Some(target), Some(motion)) = (&self.target, &self.fsr_motion) else {
            return;
        };
        // A pack's motion reads its own depth, turned into the engine's.
        let depth = match &self.pack_depth {
            Some(d) if pack => &d.view,
            _ => &target.depth,
        };
        let picture = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("FSR 3.1 output"),
                size: wgpu::Extent3d {
                    width: output[0],
                    height: output[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FSR_OUTPUT_FORMAT,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        self.fsr = Some(FsrPath {
            render,
            output,
            motion: motion.texture(device, render, depth),
            show: self.bind(device, &picture),
            picture,
            upscaler,
            fresh: Cell::new(true),
            pack,
        });
    }

    /// FSR 3.1 rebuilds this frame onto `screen`, from `frame`; false where it doesn't run, or
    /// failed (logged, and TAA from then on).
    fn finish_fsr(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        frame: &UpscaleFrame<'_>,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> bool {
        let (Some(path), Some(motion)) = (&self.fsr, &self.fsr_motion) else {
            return false;
        };
        if !self.fsr_active()
            || path.pack
            || path.render != frame.render_size
            || path.output != frame.output_size
        {
            return false;
        }
        motion.record(
            uploads,
            encoder,
            frame.reproject,
            frame.warped_motion,
            frame.render_size,
            frame.motion,
            &path.motion,
        );
        let now = std::time::Instant::now();
        let delta = self
            .fsr_last
            .replace(Some(now))
            .map_or(16.7, |last| (now - last).as_secs_f32() * 1000.0);
        let [near, far, fov_y] = self.camera_planes;
        let result = path.upscaler.dispatch(
            encoder,
            frame.color,
            frame.depth,
            &path.motion,
            &path.picture,
            frame.jitter_pixels,
            frame.render_size,
            delta,
            frame.reset || path.fresh.replace(false),
            self.sharpness,
            near,
            far,
            fov_y,
        );
        if let Err(error) = result {
            log::warn!("Horizon renderer: AMD FSR 3.1 failed ({error}); TAA instead");
            self.fsr_failed.set(true);
            return false;
        }
        // FSR sharpened the picture itself (RCAS, at Upscaling Sharpness): a plain copy.
        self.draw_onto(encoder, screen, &path.show, &self.copy, timing);
        true
    }

    // History stores baked light, so a change must reject it before jitter records the next frame.
    pub(super) fn baked_light(&mut self, key: LightKey) {
        if self.light_key != Some(key) {
            self.taa_previous = None;
            self.light_key = Some(key);
        }
    }

    /// TAA's next frame starts without history: what it kept was drawn by another pipeline.
    pub(super) fn forget_history(&mut self) {
        self.taa_previous = None;
        // FSR 3.1 under a pack starts over too: its next frame has no reprojection.
        self.pack_previous = None;
    }

    /// An export starts a new sequence, including its Halton phase and history slot.
    pub(super) fn reset_temporal_sequence(&mut self) {
        self.forget_history();
        self.taa_frame = 0;
    }

    /// Holds TAA's upscaling at 1 (`held`) or lets the Upscaling setting apply again. Set
    /// before a native pack's first frame, so that its world's size, TAA's history and the
    /// culling agree from it on.
    pub(super) fn hold_upscale(&mut self, held: bool) {
        self.upscale_held = held;
    }

    /// The upscaling TAA applies: `upscale`, or 1 while it is held.
    fn taa_upscale(&self) -> f32 {
        if self.upscale_held { 1.0 } else { self.upscale }
    }

    /// Whether TAA is supported on this GPU/backend.
    pub fn supports_taa(&self) -> bool {
        self.taa_resources.is_some()
    }

    /// Whether TAA runs this frame (`jitter`): the world is jittered, its history
    /// kept, and what moves on its own tracked for the reprojection.
    pub fn taa_running(&self) -> bool {
        self.taa_on
    }

    /// The world's rendered size and the size it is shown at (TAA's history), smaller by the
    /// upscaling ratio `pack` renders it for (`prepare`).
    fn sizes(&self, window: [u32; 2], pack: bool) -> ([u32; 2], [u32; 2]) {
        let upscale = if pack {
            self.upscale
        } else if self.taa_on {
            self.taa_upscale()
        } else {
            1.0
        };
        self.sizes_with_upscale(window, upscale)
    }

    fn sizes_with_upscale(&self, window: [u32; 2], upscale: f32) -> ([u32; 2], [u32; 2]) {
        sizes(window, self.scale, upscale)
    }

    /// The size a native (API 0.2) pack's world draws at: it always has a target (`prepare`'s
    /// `always`) at TAA's sizes, not a `shaders/` pack's. Smaller by the Upscaling ratio only
    /// where TAA upscales it (`upscaled`: `Capabilities::engine_upscale`); `upscale` is 1
    /// while TAA is off.
    pub(super) fn pack_render_size(&self, window: [u32; 2], upscaled: bool) -> [u32; 2] {
        let upscale = if upscaled { self.upscale } else { 1.0 };
        self.sizes_with_upscale(window, upscale).0
    }

    /// The scaled world's depth where it was drawn at `size`, the window's: what post effects
    /// read when 4x MSAA drew the world there.
    pub(super) fn depth_at(&self, size: [u32; 2]) -> Option<&wgpu::TextureView> {
        (self.target.as_ref())
            .filter(|t| t.size == size)
            .map(|t| &t.depth)
    }

    /// The next TAA frame's input size, even before its first jitter or resize.
    pub(super) fn taa_render_size(&self, window: [u32; 2]) -> [u32; 2] {
        self.sizes_with_upscale(window, self.taa_upscale()).0
    }

    /// TAA's sub-pixel jitter this frame, as a clip-space matrix to multiply into the
    /// world's projection (identity while neither `on`, TAA, nor `pack` is); `view_proj` is the
    /// unjittered projection, relative to `camera`, drawn bent by `warp`. `pack`: a native pack
    /// resolves the world itself and asks for the offset alone (`Capabilities::jitter`), at the
    /// world's size, with no resolve or history of TAA's. Call it before `prepare`, once per
    /// frame.
    pub fn jitter(
        &mut self,
        window: [u32; 2],
        on: bool,
        pack: bool,
        view_proj: Mat4,
        camera: DVec3,
        warp: Option<WorldWarp>,
    ) -> Mat4 {
        // A pack's picture goes from its render size to the window (FSR 1's way too),
        // whatever of that is Resolution Scale's and what the Upscaling ratio's.
        if self.pack_fsr_wanted() && !pack {
            let (size, _) = self.sizes(window, true);
            if size != window && size[0] <= window[0] && size[1] <= window[1] {
                return self.pack_jitter(size, window, view_proj, camera, warp);
            }
        }
        self.pack_fsr = false;
        self.pack_previous = None;
        self.taa_on = on && self.taa && self.taa_resources.is_some();
        self.jitter_on = self.taa_on || pack;
        if !self.jitter_on {
            self.taa_previous = None;
            return Mat4::IDENTITY;
        }
        self.taa_frame = self.taa_frame.wrapping_add(1);
        let (size, output) = self.sizes(window, false);
        self.camera_planes = camera_planes(view_proj);
        let offset = if self.fsr_active() {
            // FSR's own sequence, which its upscaler expects: in rendered pixels, y up as
            // the projection's (`jitter_pixels` turns it back).
            let phases =
                ffx_fsr3_upscaler_get_jitter_phase_count(size[0] as i32, output[0] as i32).max(1);
            let i = (self.taa_frame % phases as u32) as i32;
            let (x, y) = ffx_fsr3_upscaler_get_jitter_offset(i, phases).unwrap_or((0.0, 0.0));
            Vec2::new(x, -y)
        } else {
            // Halton (2, 3) over 8 frames per output pixel (FSR's count), in rendered
            // pixels around the centre.
            let upscale = if self.taa_on { self.taa_upscale() } else { 1.0 };
            let phases = (8.0 * upscale * upscale).ceil() as u32;
            let i = self.taa_frame % phases + 1;
            Vec2::new(halton(i, 2), halton(i, 3)) - 0.5
        };
        let jitter = offset * 2.0 / Vec2::new(size[0] as f32, size[1] as f32);
        let sizes = [
            size[0] as f32,
            size[1] as f32,
            output[0] as f32,
            output[1] as f32,
        ];
        if !self.taa_on {
            self.taa_previous = None;
            self.taa_this_frame = TaaUniform {
                reproject: Mat4::IDENTITY.to_cols_array_2d(),
                jitter: [jitter.x, jitter.y, 1.0, 0.0],
                sizes,
                motion: bytemuck::Zeroable::zeroed(),
            };
            return Mat4::from_translation(jitter.extend(0.0));
        }
        let current = view_proj.as_dmat4();
        let warp = warp.filter(WorldWarp::is_valid);
        let (reproject, motion, reset) = match self.taa_previous {
            Some((previous, previous_camera, previous_warp)) => (
                reprojection(previous, previous_camera, current, camera),
                WarpedMotion::new(
                    (previous, previous_camera, previous_warp),
                    (current, camera, warp),
                ),
                0.0,
            ),
            None => (DMat4::IDENTITY, bytemuck::Zeroable::zeroed(), 1.0),
        };
        self.taa_previous = Some((current, camera, warp));
        self.taa_this_frame = TaaUniform {
            reproject: reproject.as_mat4().to_cols_array_2d(),
            jitter: [jitter.x, jitter.y, reset, 0.0],
            sizes,
            motion,
        };
        Mat4::from_translation(jitter.extend(0.0))
    }

    /// This frame's jitter in clip space, the translation `jitter` multiplies into the
    /// projection (`frame.jitter` of a 0.2 pack); zero while the world isn't jittered.
    pub fn jitter_clip(&self) -> [f32; 2] {
        let j = self.taa_this_frame.jitter;
        if self.jitter_on {
            [j[0], j[1]]
        } else {
            [0.0; 2]
        }
    }

    /// This frame's jitter in rendered pixels, y down (FSR's `jitterOffset`); zero
    /// while the world isn't jittered.
    pub fn jitter_pixels(&self) -> [f32; 2] {
        let Some(size) = self.size().filter(|_| self.jitter_on) else {
            return [0.0; 2];
        };
        let j = self.taa_this_frame.jitter;
        [j[0] * size[0] as f32 * 0.5, -j[1] * size[1] as f32 * 0.5]
    }

    /// Whether the next `prepare` call with these inputs will drop or replace
    /// the current scaled target, so callers holding its depth view (such as
    /// occlusion culling's Hi-Z pyramid) can release it before allocation.
    pub(super) fn will_replace_target(&self, window: [u32; 2], always: bool, pack: bool) -> bool {
        let Some(target) = &self.target else {
            return false;
        };
        if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
            return true;
        }
        let (size, output) = self.sizes(window, pack);
        let history_size = self.taa_on.then_some(output);
        target.size != size || target.taa.as_ref().map(|h| h.size) != history_size
    }

    /// The size of the world target the next `prepare` with these inputs
    /// will use: the window itself when `prepare` draws straight to the
    /// screen (no target is created), else the scaled target's size — which
    /// differs from the window even when no target exists yet, e.g. the
    /// resolution scale was just lowered from 1.
    pub(super) fn incoming_size(&self, window: [u32; 2], always: bool, pack: bool) -> [u32; 2] {
        if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
            return window;
        }
        self.sizes(window, pack).0
    }

    /// The world's colour and depth targets this frame, or `None` to draw
    /// it straight to the screen.
    /// `always`: a target even at scale 1 without anti-aliasing (a shader pack reads it).
    /// `pack`: a `shaders/` pack reads the world, so it renders at the Upscaling ratio's share
    /// of the window — the pack's own copy of it stretches the smaller picture back, and TAA,
    /// which would divide for the same reason, never runs under it. Frame generation and a
    /// native (API 0.2) pack also read the world but stretch nothing themselves: `false` keeps
    /// them, and a frame without a pack, at TAA's sizes.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        window: [u32; 2],
        always: bool,
        pack: bool,
    ) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
            self.target = None;
            return None;
        }
        // The old target goes first: a slider drag would otherwise hold the old and the new
        // targets together, and the sum is what runs a small GPU out of memory.
        loop {
            let (size, output) = self.sizes(window, pack);
            let history_size = self.taa_on.then_some(output);
            if self
                .target
                .as_ref()
                .is_some_and(|t| t.size == size && t.taa.as_ref().map(|h| h.size) == history_size)
            {
                break;
            }
            self.target = None;
            // Errors raised are fatal, so catch an out-of-memory one and scale down. A texture
            // that failed is invalid, so its view fails validation too: catch that as well.
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let target = self.build_target(device, size, history_size);
            let error = pollster::block_on(memory.pop()).or(pollster::block_on(validation.pop()));
            if error.is_none() {
                // New textures: no history yet.
                self.taa_this_frame.jitter[2] = 1.0;
                self.target = Some(target);
                break;
            }
            drop(target);
            if self.scale <= MIN_SCALE {
                log::warn!(
                    "Horizon renderer: no video memory for the scaled world at {size:?} ({}); drawing at the window's size",
                    error.map_or_else(String::new, |e| e.to_string())
                );
                self.scale = 1.0;
                self.target = None;
                return None;
            }
            let reduced = (self.scale * 0.75).max(MIN_SCALE);
            log::warn!(
                "Horizon renderer: out of video memory for the scaled world at {size:?}; resolution scale {:.2} -> {reduced:.2} ({})",
                self.scale,
                error.map_or_else(String::new, |e| e.to_string())
            );
            self.scale = reduced;
            if self.scale == 1.0 && !self.antialias && !self.taa_on && !always {
                return None;
            }
        }
        self.fit_fsr(device);
        self.target
            .as_ref()
            .map(|t| (t.color.clone(), t.depth.clone()))
    }

    /// The world's colour and depth targets at `size`, and TAA's history when `history_size`
    /// is set.
    fn build_target(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
        history_size: Option<[u32; 2]>,
    ) -> WorldTarget {
        {
            let make_tex = |label, size: [u32; 2], format, usage| {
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
            // COPY_SRC: a native pack's material stage reads copies of them (`opaque_depth`,
            // `opaque_color`).
            let sampled = wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC;
            let color = make_tex("Scaled world", size, self.format, sampled)
                .create_view(&Default::default());
            // TEXTURE_BINDING: occlusion culling and TAA read it.
            let depth = make_tex(
                "Scaled world depth",
                size,
                wgpu::TextureFormat::Depth32Float,
                sampled | wgpu::TextureUsages::COPY_SRC,
            )
            .create_view(&Default::default());
            let group = self.bind(device, &color);
            let crisp = self.bind_with(device, &color, &self.crisp_sampler);
            let taa = history_size.and_then(|output| {
                let res = self.taa_resources.as_ref()?;
                let history = [0, 1].map(|_| {
                    make_tex("TAA history", output, HISTORY_FORMAT, sampled)
                        .create_view(&Default::default())
                });
                // This frame's picture, rebuilt at the output size.
                let upsampled = make_tex("TAA upsampled", output, HISTORY_FORMAT, sampled)
                    .create_view(&Default::default());
                // The upsample's bindings: the world and the uniform.
                let upsample = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Horizon TAA upsample"),
                    layout: &res.upsample_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&color),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: res.uniform.as_entire_binding(),
                        },
                    ],
                });
                // The accumulation's bindings, one per history slot: each reads the
                // other slot's history.
                let accumulate = [0, 1].map(|i| {
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Horizon TAA"),
                        layout: &res.accumulate_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&color),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(&self.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(&history[1 - i]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&depth),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: res.uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 6,
                                resource: wgpu::BindingResource::TextureView(&upsampled),
                            },
                        ],
                    })
                });
                let show = [0, 1].map(|i| self.bind(device, &history[i]));
                Some(History {
                    size: output,
                    history,
                    upsampled,
                    upsample,
                    accumulate,
                    show,
                })
            });
            WorldTarget {
                size,
                color,
                depth,
                group,
                crisp,
                taa,
                resolved: None,
            }
        }
    }

    /// The Upscaling Sharpness setting, 0..=1 (`set_sharpness`).
    pub fn sharpness(&self) -> f32 {
        self.sharpness
    }

    /// The Upscaling Sharpness setting, 0..=1: rebuilds the sharpening pipeline
    /// when it changed.
    pub fn set_sharpness(&mut self, device: &wgpu::Device, sharpness: f32) {
        let sharpness = sharpness.clamp(0.0, 1.0);
        if sharpness != self.sharpness {
            self.rcas = rcas_pipeline(
                device,
                &self.shader,
                &self.pipeline_layout,
                self.format,
                sharpness,
            );
            self.sharpness = sharpness;
        }
    }

    /// The motion of what moves on its own this frame, for TAA's reprojection:
    /// the texture at the render size (`motion.wgsl`). Without one, the pixels
    /// keep to the camera's motion.
    pub fn set_motion(&mut self, device: &wgpu::Device, motion: Option<&wgpu::TextureView>) {
        self.motion = motion.map(|view| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Horizon TAA motion"),
                layout: &self.motion_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                }],
            })
        });
    }

    /// A target in the world's format for `finish` or the sharpening to draw onto, where
    /// something after it reads the world resolved (a native pack without a post chain,
    /// #16126), at `resolved_size`. Made on first use, and dropped with the world's target.
    /// None where there is no video memory for it: the pack then reads the world without FXAA,
    /// or TAA's history unsharpened.
    pub(super) fn resolved(&mut self, device: &wgpu::Device) -> Option<wgpu::TextureView> {
        let format = self.format;
        let size = self.resolved_size()?;
        let target = self.target.as_mut()?;
        let view = target.resolved.get_or_insert_with(|| {
            // As the world's own target: an error raised is fatal, so catch running out of
            // memory, and the failed texture's view failing validation.
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Resolved world"),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let error = pollster::block_on(memory.pop()).or(pollster::block_on(validation.pop()));
            if let Some(error) = error {
                log::warn!(
                    "Horizon renderer: no video memory for the shader pack's FXAA or sharpening at {size:?}; drawing it without ({error})"
                );
                return None;
            }
            Some(view)
        });
        view.clone()
    }

    /// The size of the world's own target, when it has one.
    pub fn size(&self) -> Option<[u32; 2]> {
        self.target.as_ref().map(|t| t.size)
    }

    /// The size of the world resolved (`resolve_taa`, `resolved`): TAA's history's, which its
    /// upscaling makes larger than the world's, else the world's target's.
    pub(super) fn resolved_size(&self) -> Option<[u32; 2]> {
        let target = self.target.as_ref()?;
        Some(target.taa.as_ref().map_or(target.size, |h| h.size))
    }

    /// Bindings that copy (or anti-alias) `view` onto the screen in `finish_with`.
    pub fn bind(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.bind_with(device, view, &self.sampler)
    }

    fn bind_with(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Horizon post"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Draw the scaled world onto `screen`, through TAA when this frame's `jitter` had it on.
    pub fn finish(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(target) = &self.target else { return };
        let Some((res, frame, taa)) = self.taa_frame() else {
            // FXAA reads between pixels, so it keeps the linear sampler.
            let group = if crisp_scale(self.scale) && !self.antialias {
                &target.crisp
            } else {
                &target.group
            };
            self.finish_with(encoder, screen, group, timing.as_deref_mut());
            return;
        };
        if self.finish_fsr(uploads, encoder, screen, &frame, timing.as_deref_mut()) {
            return;
        }
        let shown = res.resolve(uploads, encoder, &frame, taa, timing.as_deref_mut());
        // The picture TAA rebuilt is softer than the world it came from: RCAS
        // gives its edges their crispness back.
        let pipeline = if self.taa_upscale() > 1.0 {
            &self.rcas
        } else {
            &self.copy
        };
        self.draw_onto(encoder, screen, shown, pipeline, timing);
    }

    /// TAA's resolve of this frame, when `jitter` had it on: the world anti-aliased, for a
    /// native pack's output to read in the world's place (#16126). At the world's size while
    /// the upscaling is held (`hold_upscale`), the history itself. Upscaled, the history
    /// sharpened as without a pack, at its size onto `resolved`, or unsharpened where there is
    /// no video memory for that.
    pub(super) fn resolve_taa_staged(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> Option<wgpu::TextureView> {
        // Made only for a frame TAA resolves.
        let sharpened = (self.taa_frame().is_some() && self.taa_upscale() > 1.0)
            .then(|| self.resolved(device))
            .flatten();
        let (res, frame, taa) = self.taa_frame()?;
        let shown = res.resolve(uploads, encoder, &frame, taa, timing.as_deref_mut());
        let Some(sharpened) = sharpened else {
            return Some(taa.history[(frame.index % 2) as usize].clone());
        };
        self.draw_onto(encoder, &sharpened, shown, &self.rcas, timing);
        Some(sharpened)
    }

    #[cfg(test)]
    pub(super) fn resolve_taa(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> Option<wgpu::TextureView> {
        let mut uploads = super::upload::Uploads::new(device);
        let view = self.resolve_taa_staged(device, &mut uploads, encoder, timing);
        uploads.finish(encoder);
        view
    }

    /// What TAA resolves this frame, when `jitter` had it on and the target has a history.
    fn taa_frame(&self) -> Option<(&TaaResources, UpscaleFrame<'_>, &History)> {
        let target = self.target.as_ref()?;
        let taa = target
            .taa
            .as_ref()
            .filter(|_| self.taa_previous.is_some())?;
        let res = self.taa_resources.as_ref()?;
        let frame = UpscaleFrame {
            color: &target.color,
            depth: &target.depth,
            motion: self.motion.as_ref().unwrap_or(&self.no_motion),
            render_size: target.size,
            output_size: taa.size,
            jitter_clip: [self.taa_this_frame.jitter[0], self.taa_this_frame.jitter[1]],
            jitter_pixels: self.jitter_pixels(),
            reproject: self.taa_this_frame.reproject,
            warped_motion: self.taa_this_frame.motion,
            reset: self.taa_this_frame.jitter[2] > 0.5,
            index: self.taa_frame,
        };
        Some((res, frame, taa))
    }

    /// Draw what `group` binds (`bind`) onto `screen`.
    pub fn finish_with(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        group: &wgpu::BindGroup,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let pipeline = if self.antialias {
            &self.fxaa
        } else {
            &self.copy
        };
        self.draw_onto(encoder, screen, group, pipeline, timing);
    }

    /// Draw what `group` binds onto `screen` through `pipeline`.
    fn draw_onto(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        group: &wgpu::BindGroup,
        pipeline: &wgpu::RenderPipeline,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let attachments = [Some(wgpu::RenderPassColorAttachment {
            view: screen,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Horizon post"),
            timestamp_writes: timing.and_then(|t| t.writes("Post")),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// `fs_rcas` at `sharpness` (its override), drawing onto `format`. The peak: the
/// top of the range the sharpening keeps to, the white of an SDR picture and
/// twice it for HDR's.
fn rcas_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    sharpness: f32,
) -> wgpu::RenderPipeline {
    let peak = if format == wgpu::TextureFormat::Rgba16Float {
        2.0
    } else {
        1.0
    };
    let constants = [("sharpness", f64::from(sharpness)), ("rcas_peak", peak)];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Horizon RCAS"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_post"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_rcas"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// This frame's clip space to the previous frame's, for camera-relative projections:
/// a point `camera - previous_camera` further from the previous camera than from this one.
pub(super) fn reprojection(
    previous: DMat4,
    previous_camera: DVec3,
    current: DMat4,
    camera: DVec3,
) -> DMat4 {
    previous * DMat4::from_translation(camera - previous_camera) * current.inverse()
}

/// Whether the world at resolution scale `scale` divides the screen by a whole number (50%,
/// 33%, 25%): each world pixel then becomes an exact block, and nearest filtering keeps the
/// texture art sharp where linear smears it. Other scales have uneven pixel widths that
/// would shimmer, so they stay linear.
fn crisp_scale(scale: f32) -> bool {
    let ratio = 1.0 / scale;
    ratio >= 1.99 && (ratio - ratio.round()).abs() < 0.035
}

/// The distances to the near and far planes and the vertical field of view (radians) of a
/// camera-relative `view_proj`, as FSR wants them: points on the view's centre line and top and
/// bottom edges, unprojected. A far plane at infinity reads as a very distant one.
fn camera_planes(view_proj: Mat4) -> [f32; 3] {
    let inverse = view_proj.inverse();
    let point = |x: f32, y: f32, z: f32| {
        let p = inverse * Vec4::new(x, y, z, 1.0);
        p.truncate() / p.w
    };
    // Reversed depth: 1 is the near plane, 0 the far one.
    let near = point(0.0, 0.0, 1.0).length();
    let far = point(0.0, 0.0, 0.0).length();
    let far = if far.is_finite() && far > near {
        far
    } else {
        1.0e6
    };
    let fov = point(0.0, 1.0, 1.0).angle_between(point(0.0, -1.0, 1.0));
    [near, far, if fov.is_finite() { fov } else { 1.0 }]
}

/// The radical inverse of `i` in `base`: a low-discrepancy sequence in 0..1.
/// The world's size and the output's for `window` at resolution scale `scale`, the world
/// drawn smaller by TAA's `upscale` (1 without it).
fn sizes(window: [u32; 2], scale: f32, upscale: f32) -> ([u32; 2], [u32; 2]) {
    let output = window.map(|v| ((v as f32 * scale).round() as u32).clamp(1, 8192));
    (
        output.map(|v| ((v as f32 / upscale).round() as u32).max(1)),
        output,
    )
}

fn halton(mut i: u32, base: u32) -> f32 {
    let (mut f, mut r) = (1.0, 0.0);
    while i > 0 {
        f /= base as f32;
        r += f * (i % base) as f32;
        i /= base;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The post's shader (RCAS, the upsample and the accumulation) parses and
    /// validates as naga sees it.
    #[test]
    fn shader_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("../world_post.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn reprojection_finds_where_a_block_was_last_frame() {
        let projection = DMat4::perspective_rh(1.2, 16.0 / 9.0, 1024.0, 0.05);
        let previous = projection * DMat4::from_rotation_y(0.3);
        let current = projection * DMat4::from_rotation_y(0.35);
        let (previous_camera, camera) = (DVec3::new(10.0, 64.0, 5.0), DVec3::new(10.5, 64.2, 4.0));
        let block = DVec3::new(14.0, 66.0, -8.0);
        let clip = |m: DMat4, eye: DVec3| m * (block - eye).extend(1.0);
        let now = clip(current, camera);
        let then = reprojection(previous, previous_camera, current, camera) * (now / now.w);
        let expected = clip(previous, previous_camera);
        assert!((then.truncate() / then.w - expected.truncate() / expected.w).length() < 1e-9);
    }

    /// A native (API 0.2) pack's kept resources are made before its first frame at the size
    /// it draws at: TAA's render size where TAA upscales it, else none of TAA's upscaling
    /// (`hold_upscale`), and the scale applied with or without a target yet.
    #[test]
    fn a_pack_draws_at_the_scaled_window_without_taa_s_upscaling() {
        for (window, scale, upscale, before, pack) in [
            ([1280, 720], 1.0, 2.0, [640, 360], [1280, 720]),
            ([1281, 721], 0.5, 2.0, [321, 181], [641, 361]),
            ([1920, 1080], 0.75, 1.0, [1440, 810], [1440, 810]),
            ([10000, 10000], 2.0, 4.0, [2048, 2048], [8192, 8192]),
        ] {
            assert_eq!(sizes(window, scale, upscale).0, before);
            assert_eq!(sizes(window, scale, 1.0).0, pack);
        }
    }

    /// A `shaders/` pack's own copy of the world stretches the smaller picture back to the
    /// window, so the world renders at the Upscaling ratio's share of it: 1280×720 at
    /// Performance's 2 is 640×360 (#16757). Without the pack the sizes stay what they were.
    #[test]
    fn a_shaders_pack_s_world_renders_at_the_upscaling_ratio() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = test_device() else {
            eprintln!("Upscaling pack GPU skipped: no test device");
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        post.upscale = 2.0;
        let _ = post.prepare(&device, [1280, 720], true, true);
        assert_eq!(post.size(), Some([640, 360]));
        let _ = post.prepare(&device, [1280, 720], true, false);
        assert_eq!(post.size(), Some([1280, 720]));
    }

    #[test]
    fn only_whole_number_ratios_are_crisp() {
        for scale in [0.5, 0.25, 0.33, 1.0 / 3.0] {
            assert!(crisp_scale(scale), "{scale}");
        }
        for scale in [1.0, 0.99, 0.75, 0.6, 0.55, 0.51, 0.45, 0.4, 1.5, 2.0] {
            assert!(!crisp_scale(scale), "{scale}");
        }
    }

    #[test]
    fn jitter_stays_inside_the_pixel() {
        for i in 1..=128 {
            let (x, y) = (halton(i, 2), halton(i, 3));
            assert!((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y));
        }
        assert_eq!(
            [halton(1, 2), halton(2, 2), halton(3, 2)],
            [0.5, 0.25, 0.75]
        );
    }

    #[test]
    fn culling_uses_the_next_taa_size_before_the_first_jitter_or_resize() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = test_device() else {
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        assert!(!post.taa_on);
        assert!(post.size().is_none());
        for (window, scale, upscale, expected) in [
            ([1280, 720], 1.0, 1.0, [1280, 720]),
            ([1281, 721], 0.5, 2.0, [321, 181]),
            ([3840, 2160], 0.25, 4.0, [240, 135]),
            ([10000, 10000], 2.0, 4.0, [2048, 2048]),
            ([0, 0], 0.5, 4.0, [1, 1]),
        ] {
            post.scale = scale;
            post.upscale = upscale;
            post.taa_on = false;
            assert_eq!(post.taa_render_size(window), expected);
            post.taa_on = true;
            assert_eq!(post.sizes(window, false).0, expected);
            // A native pack's frame without TAA: what its kept resources are made for.
            post.taa_on = false;
            assert_eq!(
                post.pack_render_size(window, false),
                post.sizes(window, false).0
            );
            // One TAA upscales: they are made at TAA's render size.
            assert_eq!(post.pack_render_size(window, true), expected);
        }
    }

    /// Under a native pack the renderer resolves, TAA's upscaling is held at 1 from the pack's
    /// install on (#16126): the world draws, TAA's history keeps and the culling widens for
    /// the scaled window, the size the pack's kept resources are made for.
    #[test]
    fn a_resolved_pack_gets_taa_at_its_world_s_size() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = test_device() else {
            eprintln!("TAA upscale hold GPU skipped: no test device");
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
        post.taa = post.supports_taa();
        let (window, scaled) = ([1281, 721], [641, 361]);
        post.scale = 0.5;
        post.upscale = 2.0;
        assert_eq!(post.taa_render_size(window), [321, 181]);
        post.hold_upscale(true);
        assert_eq!(post.taa_render_size(window), scaled);
        assert_eq!(post.pack_render_size(window, false), scaled);
        post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        let _ = post.prepare(&device, window, true, false);
        assert_eq!(post.size(), Some(scaled));
        let history = post.target.as_ref().and_then(|t| t.taa.as_ref());
        assert_eq!(history.map(|h| h.size), post.taa.then_some(scaled));
        // A `shaders/` pack's world keeps the Upscaling ratio's share of the window.
        assert_eq!(post.sizes(window, true).0, [321, 181]);
        post.hold_upscale(false);
        assert_eq!(post.taa_render_size(window), [321, 181]);
    }

    /// Under a native pack TAA may upscale (`Capabilities::engine_upscale`, #16126), the
    /// world draws at TAA's render size, the size the pack's kept resources are made for,
    /// while TAA's history and the sharpened picture it resolves to keep the scaled window's.
    /// At the Upscaling ratio 1 nothing is sharpened: the pack reads the history itself.
    #[test]
    fn an_upscaled_pack_draws_small_and_resolves_sharpened_at_the_scaled_window() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = test_device() else {
            eprintln!("TAA upscaling under a pack GPU skipped: no test device");
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        if !post.supports_taa() {
            eprintln!("TAA upscaling under a pack GPU skipped: TAA unsupported");
            return;
        }
        post.taa = true;
        let (window, scaled, drawn) = ([1281, 721], [641, 361], [321, 181]);
        post.scale = 0.5;
        let resolve = |post: &mut Post, upscale| {
            post.upscale = upscale;
            post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
            let _ = post.prepare(&device, window, true, false);
            let mut encoder = device.create_command_encoder(&Default::default());
            let resolved = post.resolve_taa(&device, &queue, &mut encoder, None);
            queue.submit([encoder.finish()]);
            let view = resolved.expect("TAA resolves the pack's world");
            let texture = view.texture();
            ([texture.width(), texture.height()], texture.format())
        };
        post.upscale = 2.0;
        assert_eq!(post.pack_render_size(window, true), drawn);
        let sharpened = resolve(&mut post, 2.0);
        assert_eq!(post.size(), Some(drawn));
        assert_eq!(post.resolved_size(), Some(scaled));
        // The sharpening's target is in the world's format; the history is `Rgba16Float`.
        assert_eq!(sharpened, (scaled, wgpu::TextureFormat::Rgba8Unorm));
        let history = resolve(&mut post, 1.0);
        assert_eq!(post.size(), Some(scaled));
        assert_eq!(history, (scaled, HISTORY_FORMAT));
    }

    /// A native pack that resolves its own world and asks for the offset (`[frame] jitter`)
    /// gets TAA's Halton offset at the world's size, the player's TAA on or off, and says it in
    /// `frame.jitter`, without TAA's history, upscaling or resolve.
    #[test]
    fn a_pack_that_resolves_its_world_gets_the_jitter_alone() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = test_device() else {
            eprintln!("pack jitter GPU skipped: no test device");
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
        let (window, scaled) = ([1281, 721], [641, 361]);
        post.scale = 0.5;
        post.upscale = 2.0;
        for taa in [false, true] {
            post.taa = taa;
            post.forget_history();
            let mut seen = Vec::new();
            for _ in 0..8 {
                let m = post.jitter(window, false, true, Mat4::IDENTITY, DVec3::ZERO, None);
                let clip = post.jitter_clip();
                assert_eq!(m, Mat4::from_translation(Vec2::from(clip).extend(0.0)));
                // Within half a pixel of the scaled window's, the size the world draws at.
                assert!(clip[0].abs() <= 1.0 / scaled[0] as f32);
                assert!(clip[1].abs() <= 1.0 / scaled[1] as f32);
                assert!(!post.taa_on);
                seen.push(clip);
            }
            seen.dedup();
            assert_eq!(seen.len(), 8, "a new offset every frame");
            let _ = post.prepare(&device, window, true, false);
            assert_eq!(post.size(), Some(scaled));
            assert!(post.target.as_ref().is_some_and(|t| t.taa.is_none()));
            assert!(post.taa_frame().is_none());
            assert_ne!(post.jitter_pixels(), [0.0; 2]);
        }
        // Without the pack's ask the world stands still.
        assert_eq!(
            post.jitter(window, false, false, Mat4::IDENTITY, DVec3::ZERO, None),
            Mat4::IDENTITY
        );
        assert_eq!(post.jitter_clip(), [0.0; 2]);
        assert_eq!(post.jitter_pixels(), [0.0; 2]);
    }

    #[test]
    fn baked_light_changes_and_returning_from_a_pack_reject_taa_history() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = test_device() else {
            eprintln!("TAA baked-light GPU skipped: no test device");
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
        post.taa = true;
        if !post.supports_taa() {
            eprintln!("TAA baked-light GPU skipped: TAA unsupported");
            return;
        }
        let key = [5.0, 4.0, 1.0, 0.0];
        for gain in [true, false, true] {
            post.baked_light(LightKey::engine(gain, key));
            post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
            assert_eq!(post.taa_this_frame.jitter[2], 1.0);
            post.baked_light(LightKey::engine(gain, key));
            post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
            assert_eq!(post.taa_this_frame.jitter[2], 0.0);
        }
        for field in 0..4 {
            let mut changed = key;
            changed[field] += 0.01;
            post.baked_light(LightKey::engine(true, changed));
            post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
            assert_eq!(post.taa_this_frame.jitter[2], 1.0);
        }
        post.baked_light(LightKey::engine(false, key));
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 1.0);
        post.baked_light(LightKey::engine(false, [0.0; 4]));
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 0.0);
        // A pack disables TAA even when the light settings stay the same. Its first
        // world frame after the pack is dropped must not reuse the pre-pack history.
        post.jitter([32, 32], false, false, Mat4::IDENTITY, DVec3::ZERO, None);
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 1.0);
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 0.0);
        // A pack the renderer resolves keeps TAA on: its install, the display's values and
        // the return to no pack each drop the history, and its frames alone keep it.
        let display = super::super::output::DisplayValues::SDR;
        post.forget_history();
        post.baked_light(LightKey::engine(false, [0.0; 4]));
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 1.0);
        for (key, reset) in [
            (LightKey::Pack(display), 1.0),
            (LightKey::Pack(display), 0.0),
            (
                LightKey::Pack(super::super::output::DisplayValues {
                    hdr: true,
                    ..display
                }),
                1.0,
            ),
            (LightKey::engine(false, [0.0; 4]), 1.0),
        ] {
            post.baked_light(key);
            post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
            assert_eq!(post.taa_this_frame.jitter[2], reset, "{key:?}");
        }
        eprintln!(
            "TAA baked-light GPU checked gain, all settings, a pack's display and the first frame after a pack"
        );
    }

    fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::gfx::test_gpu::instance();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        pollster::block_on(adapter.request_device(&Default::default())).ok()
    }

    #[test]
    fn world_post_pipelines_compile_or_fall_back() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = test_device() else {
            return;
        };
        let post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        // Copy and FXAA pipelines always compile; TAA compiles if supported by backend.
        let _ = post.supports_taa();
    }

    #[test]
    fn will_replace_target_tracks_scale_and_target_changes() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = test_device() else {
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let window = [64, 36];
        // No allocated target yet.
        assert!(!post.will_replace_target(window, false, false));
        post.scale = 1.5;
        assert!(!post.will_replace_target(window, false, false));
        assert!(post.prepare(&device, window, false, false).is_some());
        // Unchanged inputs keep the existing target and its Hi-Z depth binding.
        assert!(!post.will_replace_target(window, false, false));
        // Changing resolution scale will drop and recreate the target.
        post.scale = 2.0;
        assert!(post.will_replace_target(window, false, false));
        assert!(post.prepare(&device, window, false, false).is_some());
        assert!(!post.will_replace_target(window, false, false));
        // Turning scaling off drops the existing target.
        post.scale = 1.0;
        assert!(post.will_replace_target(window, false, false));
        assert!(post.prepare(&device, window, false, false).is_none());
        assert!(!post.will_replace_target(window, false, false));
    }

    /// With the Upscaler on FSR, a frame without a pack goes through AMD FSR 3.1: its jitter
    /// is FSR's sequence, and the picture reaches the screen from FSR's output. A device
    /// without FSR's features keeps TAA.
    #[test]
    fn the_fsr_upscaler_rebuilds_the_world_with_its_own_jitter() {
        let _gpu = crate::gfx::test_gpu::lock();
        let instance = crate::gfx::test_gpu::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default())).ok()
        else {
            return;
        };
        let features = sp_fidelity_wgpu::features_for(adapter.features()).unwrap_or_default();
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                required_limits: adapter.limits(),
                ..Default::default()
            }))
        else {
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        if !post.supports_taa() {
            return;
        }
        post.taa = true;
        post.upscale = 2.0;
        post.set_upscaler(UpscalerKind::Fsr);
        if post.fsr_motion.is_none() {
            eprintln!("FSR upscaler skipped: the device lacks FSR's features");
            return;
        }
        let window = [128, 72];
        let projection = Mat4::perspective_rh(1.2, 16.0 / 9.0, 1024.0, 0.05);
        let screen = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("FSR test screen"),
            size: wgpu::Extent3d {
                width: window[0],
                height: window[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let screen = screen.create_view(&Default::default());
        let phases = ffx_fsr3_upscaler_get_jitter_phase_count(64, 128);
        for frame in 0..3 {
            let jitter = post.jitter(window, true, false, projection, DVec3::ZERO, None);
            let (x, y) = ffx_fsr3_upscaler_get_jitter_offset(
                (post.taa_frame % phases as u32) as i32,
                phases,
            )
            .unwrap();
            assert_ne!(jitter, Mat4::IDENTITY);
            let _ = post.prepare(&device, window, false, false);
            // In pixels of the world's target, made by `prepare`.
            let [px, py] = post.jitter_pixels();
            assert!(
                (px - x).abs() < 1e-4 && (py - y).abs() < 1e-4,
                "frame {frame}: ({px}, {py}) for FSR's ({x}, {y})"
            );
            assert!(
                post.fsr.is_some(),
                "frame {frame}: FSR made for the frame's sizes"
            );
            let mut uploads = super::super::upload::Uploads::new(&device);
            let mut encoder = device.create_command_encoder(&Default::default());
            post.finish(&mut uploads, &mut encoder, &screen, None);
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            assert!(!post.fsr_failed.get(), "frame {frame}: FSR ran");
        }
        // The planes FSR gets are the projection's.
        let [near, far, fov] = post.camera_planes;
        assert!((near - 0.05).abs() < 1e-3, "near {near}");
        assert!((far - 1024.0).abs() / 1024.0 < 1e-2, "far {far}");
        assert!((fov - 1.2).abs() < 1e-3, "fov {fov}");
    }

    /// Under a `shaders/` pack drawing smaller than the window, with the Upscaler on FSR,
    /// FSR 3.1 rebuilds the pack's picture onto the window from the pack's own depth: the
    /// projection takes FSR's jitter, and every frame goes through without failing.
    #[test]
    fn fsr_rebuilds_a_shaders_pack_s_picture_from_its_depth() {
        let _gpu = crate::gfx::test_gpu::lock();
        let instance = crate::gfx::test_gpu::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default())).ok()
        else {
            return;
        };
        let features = sp_fidelity_wgpu::features_for(adapter.features()).unwrap_or_default();
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                required_limits: adapter.limits(),
                ..Default::default()
            }))
        else {
            return;
        };
        let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        post.upscale = 2.0;
        post.set_upscaler(UpscalerKind::Fsr);
        if post.fsr_motion.is_none() {
            eprintln!("pack FSR skipped: the device lacks FSR's features");
            return;
        }
        post.set_pack_frame(true);
        let window = [128, 72];
        let render = [64, 36];
        let texture = |size: [u32; 2], format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("pack FSR test"),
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
                .create_view(&Default::default())
        };
        let picture = texture(
            render,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let pack_depth = texture(
            render,
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let screen = texture(
            window,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let projection = Mat4::perspective_rh(1.2, 16.0 / 9.0, 1024.0, 0.05);
        for frame in 0..3 {
            let jitter = post.jitter(window, false, false, projection, DVec3::ZERO, None);
            assert!(post.pack_fsr_running(), "frame {frame}");
            assert_ne!(jitter, Mat4::IDENTITY, "frame {frame}");
            assert_eq!(post.pack_jitter_clip(), post.jitter_clip());
            let _ = post.prepare(&device, window, true, true);
            assert_eq!(post.size(), Some(render));
            assert!(post.fsr.as_ref().is_some_and(|f| f.pack), "frame {frame}");
            let mut uploads = super::super::upload::Uploads::new(&device);
            let mut encoder = device.create_command_encoder(&Default::default());
            assert!(
                {
                    let depth = post.convert_pack_depth(&device, &mut encoder, &pack_depth, true);
                    post.finish_pack_fsr(
                        &mut uploads,
                        &mut encoder,
                        &screen,
                        &picture,
                        &depth,
                        None,
                    )
                },
                "frame {frame}: FSR rebuilt the pack's picture"
            );
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
        }
        // A pack at the window's size keeps its own picture: no FSR, no jitter.
        post.upscale = 1.0;
        assert_eq!(
            post.jitter(window, false, false, projection, DVec3::ZERO, None),
            Mat4::IDENTITY
        );
        assert!(!post.pack_fsr_running());
        assert_eq!(post.pack_jitter_clip(), [0.0; 2]);
    }
}
