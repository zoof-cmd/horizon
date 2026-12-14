//! Frame generation (a Horizon setting, off by default): FSR 3.1's frame interpolation
//! makes a frame halfway between each two real ones. The world, without the hand and
//! HUD, is kept at the screen's size each frame; optical flow and the interpolation run
//! on it, the hand and HUD are drawn over the made frame as over the real one, and a
//! present thread shows the made frame, then the real one half a real frame later.
//!
//! The renderer draws into frames of its own while this is on; the present thread
//! copies each to the swapchain, which it alone acquires and presents.
//!
//! With HDR output (the float frame with the HUD's layer) the world kept is light, as the
//! frame holds it before the tone curve; the made frame's light goes through the frame's
//! own passes, the tone curve, the HUD's layer and `Hdr::present`, as the real frame's
//! does (`Renderer::draw_generated`).

#[cfg(test)]
mod hdr_tests;
mod interpolation;
pub(in crate::gfx) mod motion;
mod optical_flow;

use super::external;
use glam::{DMat4, DVec3, Mat4};

use super::world_warp::{WarpedMotion, WorldWarp};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Frames to draw into: a pair being drawn, a pair waiting and a pair being shown.
const FRAMES: usize = 6;

/// `HORIZON_FRAMEGEN_DEBUG=generated`: show only made frames (AMD's debug view), so a
/// screenshot or an offscreen frame is the made one; `motion`: the same, each made frame
/// showing what moved on its own in blue (its motion vectors in red and green).
pub(super) fn generated_only() -> bool {
    debug().is_some()
}

/// `HORIZON_FRAMEGEN_LIGHT=1`: the optical flow at half size from the start; `0`: never
/// (`FrameGen::light`). Unset, it goes to half size when made frames cost too much.
fn light_override() -> Option<bool> {
    match std::env::var("HORIZON_FRAMEGEN_LIGHT").as_deref() {
        Ok("1") => Some(true),
        Ok("0") => Some(false),
        _ => None,
    }
}

fn debug() -> Option<&'static str> {
    static DEBUG: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    DEBUG
        .get_or_init(|| {
            std::env::var("HORIZON_FRAMEGEN_DEBUG")
                .ok()
                .filter(|v| v == "generated" || v == "motion")
        })
        .as_deref()
}

/// Frame generation with a native shader pack, unless `HORIZON_FRAMEGEN_NATIVE_PACK=0`.
/// Read once: the frame's gate asks every frame.
pub(super) fn native_pack_allowed() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED
        .get_or_init(|| std::env::var("HORIZON_FRAMEGEN_NATIVE_PACK").map_or(true, |v| v != "0"))
}

/// Frame generation with a `shaders/` pack, unless `HORIZON_FRAMEGEN_PACK=0`. Read once.
pub(super) fn classic_pack_allowed() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED.get_or_init(|| std::env::var("HORIZON_FRAMEGEN_PACK").map_or(true, |v| v != "0"))
}

pub struct FrameGen {
    pub on: bool,
    pub supported: bool,
    /// The refusal reason last logged, so a standing one logs once, not per frame.
    pub logged_refusal: Option<String>,
    /// The present thread failed to show a frame (or died): until the renderer has
    /// acquired a frame itself, the normal path runs and handles the surface.
    pub paused: bool,
    /// The surface refused its last configuration (HDR's colour space, once the window is on
    /// a display without it) and kept its old swapchain, while wgpu describes its frames by
    /// the new size: the present thread's copy would overrun, a validation error that is
    /// fatal there. Frame generation stays off until the next attempt (`stop_to_configure`).
    pub refused: bool,
    /// Its frames or targets had no room (#13624): off until the surface is configured again
    /// (`stop_to_configure`).
    pub no_room: bool,
    gpu: Option<Gpu>,
    presenter: Option<Presenter>,
    /// When the last real frame was handed over, and the time between real frames.
    last: Option<Instant>,
    interval: Duration,
    /// The last frame's unjittered `view_proj` and camera.
    previous: Option<(DMat4, DVec3, Option<WorldWarp>)>,
    /// The last frame's hand vertices and the bob and view they were drawn with.
    hand: Vec<crate::mesher::Vertex>,
    hand_view: Mat4,
    /// Offscreen, the frame the made frame is drawn into.
    offscreen_generated: Option<wgpu::Texture>,
    /// Motion vectors for what moves on its own, made on the first frame.
    motion: Option<motion::ObjectMotion>,
    /// Real frames and made ones handed to the screen since `shown_since`, and the share
    /// of real frames that had a made frame over the last half second (the F3 screen's),
    /// `None` while off.
    real: u32,
    made: u32,
    shown_since: Instant,
    pub made_share: Option<f32>,
    /// Whether made frames fit on the screen at this frame rate (`Worth`).
    worth: Worth,
    /// How long this frame's renderer waited on the present thread (for its frames and to
    /// hand its pair over), and the last frame's.
    blocked: Duration,
    last_blocked: Duration,
    /// The GPU time of the made frame's passes (optical flow and interpolation), from
    /// timestamps read back a few frames late; `None` until one arrives or without
    /// timestamp queries. `cost_timer` is made on the first made frame.
    cost: Option<Duration>,
    /// The whole frame's GPU time (the renderer's `gpu_times`), the last that arrived.
    frame_gpu: Option<Duration>,
    cost_timer: Option<super::timing::GpuTimer>,
    cost_timer_tried: bool,
    /// The optical flow runs at half the display's size on a side (`OpticalFlow::new`'s
    /// `half`): about a quarter less GPU time for each made frame (an RX 580 at 1080p,
    /// 5.1 ms to 4.0), the flow's vectors coarser. Made frames that cost more than they
    /// give (`Worth::too_costly`) go light first and stop only if they still do.
    light: bool,
    /// The flow is to be made again at half size, in the next `generate`.
    go_light: bool,
    /// Timings still on their way back from before the flow went light, to be ignored.
    stale_samples: u32,
}

/// Whether made frames are worth their cost: each real frame shows two, so a real frame
/// has to last two of the display's refreshes. A faster one would have its made frame
/// take the real one's refresh — with VSync the present thread then falls behind and the
/// renderer waits on it, without it the made frame is replaced unseen — so real frames
/// show on their own, with no made frame's GPU time and no half a frame's delay.
///
/// Decided every `WINDOW` from the mean real frame time. While made frames show, with
/// VSync a real frame lasts at least two refreshes whatever it costs, so the renderer's own
/// time (without its waits on the present thread) tells it; a GPU-bound frame waits there
/// too and looks cheap, so when that turns made frames off wrongly the renderer's time is
/// not trusted for a while, longer each time.
///
/// Made frames also have to be cheap next to the real one: on a GPU that is already the
/// bottleneck (integrated graphics) their passes take the real frames' time, so fewer
/// real frames are drawn and each waits longer, more lag for no more motion. With their
/// GPU time known (`cost`), while the GPU is the bottleneck (the frame's GPU time is
/// `GPU_BOUND` of the time between real frames or more), they stop when it exceeds
/// `COST_OFF` of the real frame's own GPU time. They come back when they would fit in
/// the GPU's idle time, or cost under `COST_ON` of a real frame without them. A frame
/// held back by the CPU or a frame cap has the GPU idle: made frames cost it nothing.
#[derive(Clone, Copy, Debug)]
struct Worth {
    making: bool,
    /// Made frames cost more than they give (`COST_OFF`), since `costly_since`.
    too_costly: bool,
    costly_since: Option<Instant>,
    since: Option<Instant>,
    frames: u32,
    interval: Duration,
    busy: Duration,
    /// Made frames went off on the renderer's own time, not yet confirmed.
    off_by_busy: bool,
    distrust_until: Option<Instant>,
    backoff: Duration,
}

impl Worth {
    const WINDOW: Duration = Duration::from_millis(500);
    const FIRST_BACKOFF: Duration = Duration::from_secs(5);
    /// Made frames stop when their passes take more than this share of the real frame's
    /// own time: the real frame rate would fall by a third or more.
    const COST_OFF: f32 = 0.5;
    /// And come back when they would take less than this share of a real frame.
    const COST_ON: f32 = 0.35;
    /// The least time they stay off, so that a frame time near the line does not flicker.
    const COST_HOLD: Duration = Duration::from_secs(2);
    /// The GPU is the bottleneck when the frame's GPU time is this share of the time
    /// between real frames or more.
    const GPU_BOUND: f32 = 0.85;

    fn new() -> Self {
        Self {
            making: false,
            too_costly: false,
            costly_since: None,
            since: None,
            frames: 0,
            interval: Duration::ZERO,
            busy: Duration::ZERO,
            off_by_busy: false,
            distrust_until: None,
            backoff: Self::FIRST_BACKOFF,
        }
    }

    /// One real frame: its `interval` from the last, the renderer's `busy` part of it, the
    /// display's `refresh` period (`None`: unknown, made frames unless too costly), and the
    /// GPU's time: the whole frame's (`gpu`) and the made frame's passes' (`cost`), `None`
    /// when unknown. Returns whether to make one.
    fn frame(
        &mut self,
        now: Instant,
        interval: Duration,
        busy: Duration,
        refresh: Option<Duration>,
        (gpu, cost): (Option<Duration>, Option<Duration>),
    ) -> bool {
        let refresh = refresh.filter(|r| !r.is_zero());
        let since = *self.since.get_or_insert(now);
        self.frames += 1;
        self.interval += interval;
        self.busy += busy;
        if now - since >= Self::WINDOW {
            let interval = self.interval / self.frames;
            let busy = self.busy / self.frames;
            (self.since, self.frames) = (Some(now), 0);
            (self.interval, self.busy) = (Duration::ZERO, Duration::ZERO);
            self.weigh_cost(now, interval, gpu, cost);
            if let Some(refresh) = refresh {
                self.fit(now, interval, busy, refresh);
            }
        }
        if refresh.is_none() {
            self.making = true;
        }
        self.wants()
    }

    /// Whether made frames are wanted now.
    fn wants(&self) -> bool {
        self.making && !self.too_costly
    }

    /// `too_costly` from the mean real frame `interval`, the frame's `gpu` time (with made
    /// frames, their passes are part of both) and the made frame's GPU `cost`. Without the
    /// frame's GPU time the interval stands for it.
    fn weigh_cost(
        &mut self,
        now: Instant,
        interval: Duration,
        gpu: Option<Duration>,
        cost: Option<Duration>,
    ) {
        let Some(cost) = cost else {
            return;
        };
        let gpu = gpu.unwrap_or(interval);
        let bound = gpu >= interval.mul_f32(Self::GPU_BOUND);
        if !self.too_costly {
            let own = gpu.saturating_sub(cost);
            if bound && cost > own.mul_f32(Self::COST_OFF) {
                self.too_costly = true;
                self.costly_since = Some(now);
            }
        } else if self
            .costly_since
            .is_none_or(|since| now - since >= Self::COST_HOLD)
        {
            let idle = gpu + cost <= interval.mul_f32(Self::GPU_BOUND);
            if idle || cost <= interval.mul_f32(Self::COST_ON) {
                self.too_costly = false;
            }
        }
    }

    /// `making` from whether two frames fit in a real one at the display's `refresh`.
    fn fit(&mut self, now: Instant, interval: Duration, busy: Duration, refresh: Duration) {
        let pair = refresh * 2;
        if self.making {
            let trusted = self.distrust_until.is_none_or(|until| now >= until);
            if interval < pair.mul_f32(0.9) {
                (self.making, self.off_by_busy) = (false, false);
            } else if trusted && busy < pair.mul_f32(0.8) {
                (self.making, self.off_by_busy) = (false, true);
            }
        } else if interval >= pair.mul_f32(0.95) {
            self.making = true;
            if self.off_by_busy {
                // The renderer's time said fast, the real frames say slow: it was the GPU.
                self.distrust_until = Some(now + self.backoff);
                self.backoff = (self.backoff * 2).min(Duration::from_secs(60));
            }
            self.off_by_busy = false;
        } else if self.off_by_busy {
            self.off_by_busy = false;
            self.backoff = Self::FIRST_BACKOFF;
        }
    }
}

/// What runs on the GPU for one screen size.
struct Gpu {
    /// The frame-generation frames' own post: its pipelines write their surface
    /// format, where the renderer's `Post` writes the frame's (a pack's float
    /// one). The groups it binds sample the same float textures.
    present: super::world_post::Post,
    present_world: wgpu::BindGroup,
    present_output: wgpu::BindGroup,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    flow: optical_flow::OpticalFlow,
    interpolation: interpolation::Interpolation,
    /// This frame's world at the screen's size, and bindings that copy it or the
    /// interpolation's output (`Post::finish_with`).
    world: wgpu::TextureView,
    /// The next interpolation has no previous frame.
    reset: bool,
}

/// This frame's camera, for the interpolation.
pub struct Camera {
    pub depth: wgpu::TextureView,
    pub render_size: [u32; 2],
    pub jitter: [f32; 2],
    /// This frame's unjittered clip space to the previous frame's, `None` without one, and the
    /// same through a world warp when either frame is bent (`camera_motion`).
    pub reproject: Option<(Mat4, WarpedMotion)>,
    pub near: f32,
    pub far: f32,
    pub fov_y: f32,
    /// `WorldWarp::uniform` of the frame's warp, which moving things are drawn with.
    pub world_warp: super::world_warp::WarpUniform,
}

impl FrameGen {
    pub fn supported(adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
        let info = adapter.get_info();
        if info.backend == wgpu::Backend::Gl {
            return false;
        }
        let flags = adapter.get_downlevel_capabilities().flags;
        if !flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS) {
            return false;
        }
        let limits = device.limits();
        if limits.max_compute_invocations_per_workgroup < 256
            || limits.max_storage_textures_per_shader_stage < 2
        {
            return false;
        }
        let has_storage = |fmt: wgpu::TextureFormat| {
            adapter
                .get_texture_format_features(fmt)
                .allowed_usages
                .contains(wgpu::TextureUsages::STORAGE_BINDING)
        };
        has_storage(wgpu::TextureFormat::Rgba16Float) && has_storage(wgpu::TextureFormat::R32Float)
    }

    pub fn new(supported: bool) -> Self {
        Self {
            on: false,
            supported,
            logged_refusal: None,
            paused: false,
            refused: false,
            no_room: false,
            gpu: None,
            presenter: None,
            last: None,
            interval: Duration::from_millis(16),
            previous: None,
            hand: Vec::new(),
            hand_view: Mat4::IDENTITY,
            offscreen_generated: None,
            motion: None,
            real: 0,
            made: 0,
            shown_since: Instant::now(),
            made_share: None,
            worth: Worth::new(),
            blocked: Duration::ZERO,
            last_blocked: Duration::ZERO,
            cost: None,
            frame_gpu: None,
            cost_timer: None,
            cost_timer_tried: false,
            light: light_override() == Some(true),
            go_light: false,
            stale_samples: 0,
        }
    }

    /// `stop`, before the surface is configured again: what it `refused` no longer counts.
    pub fn stop_to_configure(&mut self) {
        self.refused = false;
        self.no_room = false;
        self.stop();
    }

    /// There was no room for its frames or targets: stopped, nothing it made is kept, and it
    /// is off until the surface is configured again.
    pub(super) fn out_of_room(&mut self) {
        self.stop();
        self.gpu = None;
        self.offscreen_generated = None;
        self.motion = None;
        self.no_room = true;
    }

    /// Ends frame generation's frames and present thread: before the surface is
    /// reconfigured or the renderer acquires from it itself.
    pub fn stop(&mut self) {
        self.presenter = None;
        self.made_share = None;
        (self.real, self.made) = (0, 0);
        self.last = None;
        self.worth = Worth::new();
        (self.blocked, self.last_blocked) = (Duration::ZERO, Duration::ZERO);
        self.previous = None;
        self.hand.clear();
        if let Some(motion) = &mut self.motion {
            motion.reset();
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.reset = true;
        }
    }

    /// The hand for the made frame, appended to `out`: each vertex halfway between where
    /// it was on screen last frame and where it is now (the hand swings and bobs on its
    /// own, so the world's interpolation can't move it), in this frame's space
    /// (`view`: this frame's bob and view). This frame's hand where the two differ in
    /// shape (another item, the first frame).
    pub fn halfway_hand(
        &mut self,
        hand: &[crate::mesher::Vertex],
        view: Mat4,
        out: &mut Vec<crate::mesher::Vertex>,
    ) {
        let same = self.hand.len() == hand.len()
            && self
                .hand
                .iter()
                .zip(hand)
                .all(|(a, b)| a.layer == b.layer && a.uv == b.uv);
        if same {
            let back = view.inverse();
            out.extend(self.hand.iter().zip(hand).map(|(before, now)| {
                let then = self.hand_view.transform_point3(before.pos.into());
                let mid = (then + view.transform_point3(now.pos.into())) * 0.5;
                crate::mesher::Vertex {
                    pos: back.transform_point3(mid).into(),
                    ..*now
                }
            }));
        } else {
            out.extend_from_slice(hand);
        }
        self.hand.clear();
        self.hand.extend_from_slice(hand);
        self.hand_view = view;
    }

    /// This frame's entity vertices (relative to `camera`) and the entity ids of their
    /// spans (`Frame::entity_motion`), for their own motion vectors; `atlas`: the
    /// entities' textures. Before `generate`, every frame.
    pub fn track_entities(
        &mut self,
        device: &wgpu::Device,
        atlas: &wgpu::TextureView,
        entities: &[crate::mesher::Vertex],
        spans: &[(u32, u64)],
        camera: DVec3,
    ) {
        self.motion
            .get_or_insert_with(|| motion::ObjectMotion::new(device, Some(atlas.clone()), false))
            .track(entities, spans, camera);
    }

    /// Draw the motion of what moves on its own, at the world's render size (`size`),
    /// for the passes that reproject through it: TAA and frame generation. The
    /// texture, or `None` without tracked entities (`track_entities` did not run).
    /// `jittered`: the world's projection this frame, `current`: the same without
    /// the jitter, `previous`: last frame's from this frame's camera.
    #[allow(clippy::too_many_arguments)]
    pub fn object_motion(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        jittered: Mat4,
        current: Mat4,
        previous: Mat4,
        world_warp: super::world_warp::WarpUniform,
        warped: WarpedMotion,
        depth: &wgpu::TextureView,
    ) -> Option<wgpu::TextureView> {
        let motion = self.motion.as_mut()?;
        motion.prepare(
            device, queue, size, jittered, current, previous, world_warp, warped,
        );
        Some(motion.draw(device, encoder, depth))
    }

    /// `object_motion`'s vectors drawn again this frame where another `depth` shows them
    /// (a `shaders/` pack's, in the engine's convention), at the same size.
    pub fn redraw_object_motion(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
    ) -> Option<wgpu::TextureView> {
        Some(self.motion.as_mut()?.draw(device, encoder, depth))
    }

    /// This frame's unjittered clip space to the last frame's, from their `view_proj`s
    /// (relative to `camera`); `None` on the first frame.
    pub fn camera_motion(
        &mut self,
        view_proj: Mat4,
        camera: DVec3,
        warp: Option<WorldWarp>,
    ) -> Option<(Mat4, WarpedMotion)> {
        let current = view_proj.as_dmat4();
        let warp = warp.filter(WorldWarp::is_valid);
        let previous = self.previous.replace((current, camera, warp));
        previous.map(|(p, pc, pw)| {
            (
                super::world_post::reprojection(p, pc, current, camera).as_mat4(),
                WarpedMotion::new((p, pc, pw), (current, camera, warp)),
            )
        })
    }

    /// Frames to draw the real and the made frame into, from the present thread's
    /// (started for this `config`'s surface) or, offscreen, the offscreen target and
    /// one of its own. `None` once the present thread failed or died: it is stopped and
    /// frame generation `paused`.
    pub fn frames(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: Option<&Arc<wgpu::Surface<'static>>>,
        offscreen: Option<&wgpu::Texture>,
        window: &Arc<winit::window::Window>,
        config: &wgpu::SurfaceConfiguration,
    ) -> Option<(wgpu::Texture, wgpu::Texture)> {
        let Some(surface) = surface else {
            let real = offscreen.cloned().unwrap_or_else(|| frame(device, config));
            if self
                .offscreen_generated
                .as_ref()
                .is_none_or(|t| t.size() != real.size())
            {
                self.offscreen_generated = Some(frame(device, config));
            }
            let generated = self.offscreen_generated.clone().expect("made above");
            return Some((real, generated));
        };
        if self.presenter.as_ref().is_some_and(|p| p.config != *config) {
            self.presenter = None;
        }
        let presenter = self.presenter.get_or_insert_with(|| {
            Presenter::start(device, queue, surface.clone(), window.clone(), config)
        });
        // A closed channel: the thread died.
        let pair = if presenter.failed() {
            None
        } else {
            let waited = Instant::now();
            let pair = presenter.free.recv().ok().zip(presenter.free.recv().ok());
            self.blocked += waited.elapsed();
            pair
        };
        if pair.is_none() {
            self.stop();
            self.paused = true;
        }
        pair
    }

    /// The world's target at the screen's size this frame, where `Post::finish` draws, in
    /// the frame's `format`.
    pub fn world(
        &mut self,
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
        format: wgpu::TextureFormat,
    ) -> wgpu::TextureView {
        let size = [config.width, config.height];
        if self
            .gpu
            .as_ref()
            .is_none_or(|g| g.size != size || g.format != format)
        {
            let world = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Frame generation world"),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    // COPY_SRC: the interpolation keeps it as the previous frame.
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let interpolation = interpolation::Interpolation::new(device, size);
            // The made frame's cost goes with the screen's size.
            self.cost = None;
            let present = super::world_post::Post::new(device, config.format);
            let present_world = present.bind(device, &world);
            let present_output = present.bind(device, interpolation.output());
            self.gpu = Some(Gpu {
                size,
                format,
                flow: optical_flow::OpticalFlow::new(device, size, self.light),
                present,
                present_world,
                present_output,
                interpolation,
                world,
                reset: true,
            });
        }
        self.gpu.as_ref().expect("made above").world.clone()
    }

    /// Copy this frame's world onto `screen` for the real frame, or the made frame's
    /// (`made`, after `generate`).
    pub fn show_world(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        made: bool,
    ) {
        let gpu = self.gpu.as_ref().expect("world() ran this frame");
        let group = if made {
            &gpu.present_output
        } else {
            &gpu.present_world
        };
        gpu.present.finish_with(encoder, screen, group, None);
    }

    /// Draw the made frame's world onto `generated`. `peak`: on the float frame, the
    /// display's peak in paper whites (`OpticalFlow::dispatch`). Returns false when there is
    /// no made frame (the first after a reset): `generated` then holds this frame's world.
    /// `object_motion`: the motion of what moves on its own, drawn this frame
    /// (`object_motion`).
    #[allow(clippy::too_many_arguments)]
    pub fn generate(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        generated: &wgpu::TextureView,
        camera: &Camera,
        peak: Option<f32>,
        object_motion: &wgpu::TextureView,
    ) -> bool {
        // The made frames' GPU time, as it arrives.
        if let Some(timer) = &mut self.cost_timer {
            let mut samples = Vec::new();
            timer.collect(device, &mut samples);
            if self.stale_samples > 0 {
                self.stale_samples -= 1;
                samples.clear();
            }
            for ms in samples {
                let sample = Duration::from_secs_f32(ms.max(0.0) / 1000.0);
                self.cost = Some(match self.cost {
                    Some(cost) => cost.mul_f32(0.8) + sample.mul_f32(0.2),
                    None => sample,
                });
            }
        }
        let gpu = self.gpu.as_mut().expect("world() ran this frame");
        if std::mem::take(&mut self.go_light) {
            gpu.flow = optical_flow::OpticalFlow::new(device, gpu.size, true);
            gpu.reset = true;
        }
        // Real frames too fast for a made one each, or made frames too costly (`Worth`):
        // none, and the next one made starts again, its history stale.
        let refresh = self.presenter.as_ref().and_then(|p| p.refresh);
        let wanted = if refresh.is_some() {
            self.worth.wants()
        } else {
            !self.worth.too_costly
        };
        if !wanted && !generated_only() {
            gpu.reset = true;
            return false;
        }
        // The made frame's passes are timed: the object motion, the optical flow and the
        // interpolation.
        if !self.cost_timer_tried {
            self.cost_timer_tried = true;
            self.cost_timer = super::timing::GpuTimer::new(device, queue);
        }
        if let Some(timer) = &mut self.cost_timer {
            timer.begin(encoder);
        }
        let reset = gpu.reset || camera.reproject.is_none();
        let (reproject, warped) = camera
            .reproject
            .unwrap_or((Mat4::IDENTITY, bytemuck::Zeroable::zeroed()));
        gpu.flow
            .dispatch(device, queue, encoder, &gpu.world, peak, reset);
        gpu.interpolation.dispatch(
            device,
            queue,
            encoder,
            &interpolation::Inputs {
                color: &gpu.world,
                depth: &camera.depth,
                render_size: camera.render_size,
                jitter: camera.jitter,
                reproject,
                object_motion,
                motion: warped,
                near: camera.near,
                far: camera.far,
                fov_y: camera.fov_y,
                reset,
                flow_vectors: gpu.flow.vectors(),
                flow_size: gpu.flow.size(),
                scene_change: gpu.flow.scene_change(),
            },
        );
        if let Some(timer) = &mut self.cost_timer {
            timer.end(device, encoder, (&gpu.world, gpu.format));
        }
        gpu.reset = false;
        if debug() == Some("motion") {
            let group = gpu.present.bind(device, object_motion);
            gpu.present.finish_with(encoder, generated, &group, None);
            return true;
        }
        if reset {
            gpu.present
                .finish_with(encoder, generated, &gpu.present_world, None);
        } else {
            gpu.present
                .finish_with(encoder, generated, &gpu.present_output, None);
        }
        !reset
    }

    /// The present thread presented a frame.
    pub fn shown(&self) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|p| p.shown.load(Ordering::Relaxed))
    }

    /// Hand this frame's pair to the present thread, after the frame's submission: the
    /// made frame (when `made`) goes first.
    /// `frame_gpu`: the GPU time of a recent frame, in ms, when one arrived.
    pub fn present(
        &mut self,
        queue: &wgpu::Queue,
        (real, generated): (wgpu::Texture, wgpu::Texture),
        made: bool,
        frame_gpu: Option<f32>,
    ) {
        if let Some(ms) = frame_gpu {
            self.frame_gpu = Some(Duration::from_secs_f32(ms.max(0.0) / 1000.0));
        }
        // Its timestamps start on their way back once the frame is submitted.
        if let Some(timer) = &mut self.cost_timer {
            timer.submitted(queue);
        }
        let now = Instant::now();
        // This frame's waits on the present thread: for its frames, and the last frame's
        // hand-over.
        let blocked = std::mem::take(&mut self.blocked) + self.last_blocked;
        if let Some(last) = self.last {
            // A real frame's time, smoothed: the made frame shows for half of it.
            let dt = (now - last).min(Duration::from_millis(250));
            self.interval = self.interval.mul_f32(0.9) + dt.mul_f32(0.1);
            let refresh = self.presenter.as_ref().and_then(|p| p.refresh);
            let was_costly = self.worth.too_costly;
            self.worth.frame(
                now,
                dt,
                dt.saturating_sub(blocked),
                refresh,
                (self.frame_gpu, self.cost),
            );
            let cost = self.cost.unwrap_or_default().as_secs_f32() * 1000.0;
            let real = self.interval.as_secs_f32() * 1000.0;
            if self.worth.too_costly && !was_costly && !self.light && light_override().is_none() {
                // Lighter made frames first: they stay while the half-size flow is timed.
                (self.worth.too_costly, self.worth.costly_since) = (false, None);
                (self.light, self.go_light) = (true, true);
                // Its timings start over; those of frames already sent are the full flow's.
                self.cost = None;
                self.stale_samples = 8;
                log::info!(
                    "Horizon renderer: frame generation's made frames cost more than they \
                     give ({cost:.1} ms of GPU each, real frames {real:.1} ms apart): the \
                     optical flow goes to half size"
                );
            } else if self.worth.too_costly != was_costly {
                log::info!(
                    "Horizon renderer: frame generation's made frames {} ({cost:.1} ms of GPU \
                     each, real frames {real:.1} ms apart)",
                    if self.worth.too_costly {
                        "stop: they cost more than they give"
                    } else {
                        "are back"
                    }
                );
            }
        }
        self.last = Some(now);
        self.real += 1;
        self.made += u32::from(made && !generated_only());
        if now - self.shown_since >= Duration::from_millis(500) {
            self.made_share = Some(self.made as f32 / self.real as f32);
            (self.real, self.made, self.shown_since) = (0, 0, now);
        }
        let Some(send) = self.presenter.as_ref().and_then(|p| p.send.as_ref()) else {
            return;
        };
        let pair = if generated_only() {
            Pair {
                first: None,
                second: generated,
                spare: Some(real),
                interval: self.interval,
            }
        } else if made {
            Pair {
                first: Some(generated),
                second: real,
                spare: None,
                interval: self.interval,
            }
        } else {
            Pair {
                first: None,
                second: real,
                spare: Some(generated),
                interval: self.interval,
            }
        };
        let handed = Instant::now();
        let _ = send.send(pair);
        self.last_blocked = handed.elapsed();
    }
}

impl super::Renderer {
    /// Frame generation's part of a frame once the world is drawn (`scaled`): the world at the
    /// screen's size becomes the real frame's on `view_target` (`target`'s), and the made
    /// frame is drawn onto `generated`, the hand and HUD over it (`overlay`) as over the real
    /// one. Returns whether there is a made frame.
    ///
    /// With HDR output the made frame's world is light, as the real one's: it takes the frame
    /// first and goes through the same passes, the tone curve, the HUD's layer and the last
    /// pass into `generated`, so the two match in brightness, tone curve and HUD; then this
    /// frame's world takes the frame. Under `HORIZON_FRAMEGEN_DEBUG` it is the made frame's
    /// world again, so screenshots, drawn from HDR's targets, show the made frame too.
    ///
    /// `composed`: a `shaders/` pack already drew its picture onto the frame's world
    /// (`FrameGen::world`), so the engine's resolve does not.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_generated(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &super::Frame,
        camera: &Camera,
        overlay: &super::Overlay,
        (view_target, target, generated): (&wgpu::TextureView, &wgpu::Texture, &wgpu::Texture),
        object_motion: &wgpu::TextureView,
        composed: bool,
    ) -> bool {
        let format = self.output.frame.format;
        let world = self.frame_gen.world(&self.device, &self.config, format);
        // A native pack composes the picture itself: its post chain ran in the
        // frame (`run_post` on the scaled world), and its output pass replaces
        // the engine's resolve wherever the picture lands — the frame's world
        // (what optical flow and the interpolation see, at the frame's format)
        // and the real frame — so no vanilla picture leaks into the made ones.
        let native_tonemap = self.executor.is_some() && self.external.is_some() && !frame.title;
        // A pack without post passes reads the engine's resolve of the world.
        let engine_resolve = self.executor.as_ref().is_some_and(|c| c.engine_resolve);
        let resolved = (native_tonemap && engine_resolve)
            .then(|| {
                (self.world_post).resolve_taa_staged(
                    &self.device,
                    &mut self.uploads,
                    encoder,
                    self.own_timing.as_mut(),
                )
            })
            .flatten()
            .or_else(|| {
                let fxaa = (native_tonemap && engine_resolve && self.world_post.antialias)
                    .then(|| self.world_post.resolved(&self.device))
                    .flatten()?;
                self.world_post
                    .finish(&mut self.uploads, encoder, &fxaa, self.own_timing.as_mut());
                Some(fxaa)
            });
        if composed {
            // The pack's picture is there already.
        } else if !native_tonemap {
            let timing = self.own_timing.as_mut();
            self.world_post
                .finish(&mut self.uploads, encoder, &world, timing);
        } else {
            let native = self.external.as_mut().expect("checked above");
            native.run_output(external::WorldOutput {
                device: &self.device,
                encoder,
                screen: &world,
                resolved: resolved.as_ref(),
            });
        }
        let peak = self
            .hdr
            .as_ref()
            .map(|h| (h.peak / h.paper_white.max(1.0)).max(1.0));
        let generated_view = generated.create_view(&wgpu::TextureViewDescriptor {
            format: Some(generated.format().remove_srgb_suffix()),
            ..Default::default()
        });
        let made_onto = match peak {
            Some(_) => (view_target, target),
            None => {
                if native_tonemap {
                    let native = self.external.as_mut().expect("checked above");
                    native.run_output(external::WorldOutput {
                        device: &self.device,
                        encoder,
                        screen: view_target,
                        resolved: resolved.as_ref(),
                    });
                } else {
                    self.frame_gen.show_world(encoder, view_target, false);
                }
                (&generated_view, generated)
            }
        };
        let (device, queue) = (&self.device, &self.queue);
        let made = self.frame_gen.generate(
            device,
            queue,
            encoder,
            made_onto.0,
            camera,
            peak,
            object_motion,
        );
        // With HDR output, a reset's world too under the debug view, which shows `generated`.
        if made || peak.is_some() && generated_only() {
            self.draw_overlay(encoder, frame, made_onto.0, made_onto.1, overlay);
            if let Some(hdr) = &self.hdr {
                hdr.present_staged(&mut self.uploads, encoder, generated, None);
            }
        }
        if peak.is_some() {
            let debug = made && generated_only();
            if native_tonemap && !debug {
                let native = self.external.as_mut().expect("checked above");
                native.run_output(external::WorldOutput {
                    device: &self.device,
                    encoder,
                    screen: view_target,
                    resolved: None,
                });
            } else {
                self.frame_gen.show_world(encoder, view_target, debug);
            }
        }
        made
    }

    /// Hands this frame's pair to the present thread (`FrameGen::present`); once it has
    /// presented, HDR output has shown a frame (`hdr_start`).
    pub(super) fn present_generated(
        &mut self,
        real: wgpu::Texture,
        generated: wgpu::Texture,
        made: bool,
    ) {
        let frame_gpu = self.gpu_times.last().copied();
        self.frame_gen
            .present(&self.queue, (real, generated), made, frame_gpu);
        if self.frame_gen.shown() {
            self.drop_hdr_marker();
        }
    }
}

/// A frame to draw into, like the swapchain's. The 8-bit surface format: the pack's
/// output pass and the overlays both draw their picture at it, as on the swapchain.
fn frame(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Frame generation frame"),
        size: wgpu::Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &config.view_formats,
    })
}

/// One real frame's frames for the present thread: `first` (the made frame) now,
/// `second` (the real one) half an `interval` later; `spare` goes straight back.
struct Pair {
    first: Option<wgpu::Texture>,
    second: wgpu::Texture,
    spare: Option<wgpu::Texture>,
    interval: Duration,
}

/// Whether the present thread may call `Window::pre_present_notify`.
///
/// On macOS winit implements that call as `dispatch_sync` onto the main queue,
/// and the callback it runs there is empty. This thread is not the main thread.
/// The main thread is blocked in the pair channel until `show` returns, so the
/// sync never runs and the window stops (spinning cursor). Wayland is the
/// platform that uses the notify.
fn notify_before_present(vsync: bool) -> bool {
    vsync && cfg!(not(target_os = "macos"))
}

/// The thread that copies frames to the swapchain and presents them on time.
struct Presenter {
    config: wgpu::SurfaceConfiguration,
    send: Option<mpsc::SyncSender<Pair>>,
    free: mpsc::Receiver<wgpu::Texture>,
    /// The surface gave something other than a frame: the renderer takes it back.
    failed: Arc<AtomicBool>,
    /// A frame was presented.
    shown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    /// The display's refresh period when the thread started, `None` when unknown.
    refresh: Option<Duration>,
}

/// The refresh period of the display `window` is on.
fn refresh_period(window: &winit::window::Window) -> Option<Duration> {
    let millihertz = window.current_monitor()?.refresh_rate_millihertz()?;
    (millihertz > 0).then(|| Duration::from_secs_f64(1000.0 / f64::from(millihertz)))
}

/// Waits until `due`: sleeps to a millisecond before it (a sleep may oversleep by about
/// that), then spins, so the made frame shows halfway between the real ones.
fn wait_until(due: Instant) {
    let early = Duration::from_millis(1);
    if let Some(wait) = due.checked_duration_since(Instant::now() + early) {
        thread::sleep(wait);
    }
    while Instant::now() < due {
        std::hint::spin_loop();
    }
}

impl Presenter {
    fn start(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: Arc<wgpu::Surface<'static>>,
        window: Arc<winit::window::Window>,
        config: &wgpu::SurfaceConfiguration,
    ) -> Self {
        // One pair waiting at most: the renderer then waits as for a swapchain image.
        let (send, receive) = mpsc::sync_channel::<Pair>(1);
        let (give, free) = mpsc::channel();
        for _ in 0..FRAMES {
            let _ = give.send(frame(device, config));
        }
        let (device, queue) = (device.clone(), queue.clone());
        let vsync = config.present_mode == wgpu::PresentMode::Fifo;
        let failed = Arc::new(AtomicBool::new(false));
        let failed_here = failed.clone();
        let shown = Arc::new(AtomicBool::new(false));
        let shown_here = shown.clone();
        let refresh = refresh_period(&window);
        let thread = thread::Builder::new()
            .name("Frame generation present".into())
            .spawn(move || {
                let show = |texture: &wgpu::Texture| {
                    if failed_here.load(Ordering::Relaxed) {
                        return;
                    }
                    // Anything but a frame (outdated, lost, occluded...): the renderer
                    // stops this thread and acquires itself, handling it as it does
                    // without frame generation. A suboptimal frame still shows.
                    // This runs off the main thread. On macOS the Metal acquire must
                    // not call into AppKit here, and `nextDrawable` must be able to
                    // time out: the main thread waits on this thread for targets.
                    let target = match surface.get_current_texture() {
                        wgpu::CurrentSurfaceTexture::Success(t) => t,
                        wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                            failed_here.store(true, Ordering::Relaxed);
                            t
                        }
                        _ => {
                            failed_here.store(true, Ordering::Relaxed);
                            return;
                        }
                    };
                    let mut encoder = device.create_command_encoder(&Default::default());
                    encoder.copy_texture_to_texture(
                        texture.as_image_copy(),
                        target.texture.as_image_copy(),
                        target.texture.size(),
                    );
                    queue.submit([encoder.finish()]);
                    if notify_before_present(vsync) {
                        window.pre_present_notify();
                    }
                    queue.present(target);
                    shown_here.store(true, Ordering::Relaxed);
                };
                while let Ok(pair) = receive.recv() {
                    if let Some(first) = pair.first {
                        let shown = Instant::now();
                        show(&first);
                        let _ = give.send(first);
                        wait_until(shown + pair.interval / 2);
                    }
                    show(&pair.second);
                    let _ = give.send(pair.second);
                    if let Some(spare) = pair.spare {
                        let _ = give.send(spare);
                    }
                }
            })
            .expect("spawn the frame generation present thread");
        Self {
            config: config.clone(),
            send: Some(send),
            free,
            failed,
            shown,
            thread: Some(thread),
            refresh,
        }
    }

    /// The surface failed it or the thread died (a panic).
    fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed) || self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.send = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesher::Vertex;
    use glam::Vec3;

    fn vertex(pos: Vec3) -> Vertex {
        Vertex {
            pos: pos.into(),
            ..bytemuck::Zeroable::zeroed()
        }
    }

    /// macOS must not hop to the main queue from the present thread. That hop is
    /// what froze the window with upscaling and frame generation on.
    #[test]
    fn the_present_thread_does_not_wait_on_the_main_queue() {
        assert!(!notify_before_present(false));
        assert_eq!(notify_before_present(true), cfg!(not(target_os = "macos")));
    }

    /// A swing lands halfway; a hand still on screen while the camera turns stays still;
    /// another item shows as it is.
    #[test]
    fn the_made_frame_s_hand_is_halfway_on_screen() {
        let mut fg = FrameGen::new(true);
        let mut out = Vec::new();
        fg.halfway_hand(
            &[vertex(Vec3::new(0.0, 0.0, -1.0))],
            Mat4::IDENTITY,
            &mut out,
        );
        fg.halfway_hand(
            &[vertex(Vec3::new(0.4, 0.0, -1.0))],
            Mat4::IDENTITY,
            &mut out,
        );
        assert!((Vec3::from(out[1].pos) - Vec3::new(0.2, 0.0, -1.0)).length() < 1e-6);
        // The camera turned: the vertex turned with it, the same on screen.
        let turned = Mat4::from_rotation_y(0.3);
        let on_screen = Vec3::new(0.4, 0.0, -1.0);
        let pos = turned.inverse().transform_point3(on_screen);
        fg.halfway_hand(&[vertex(pos)], turned, &mut out);
        assert!((Vec3::from(out[2].pos) - pos).length() < 1e-6);
        let mut other = vertex(Vec3::ZERO);
        other.uv = [0.5, 0.5];
        fg.halfway_hand(&[other], turned, &mut out);
        assert_eq!(out[3].pos, [0.0; 3]);
    }

    /// Feeds `Worth` frames `interval` apart, the renderer busy for `busy` of each, on a
    /// display refreshing every `refresh`, until it decides once; returns whether it makes
    /// frames.
    fn run(
        worth: &mut Worth,
        now: &mut Instant,
        ms: (f32, f32),
        refresh: Option<Duration>,
    ) -> bool {
        let (interval, busy) = (
            Duration::from_secs_f32(ms.0 / 1000.0),
            Duration::from_secs_f32(ms.1 / 1000.0),
        );
        loop {
            *now += interval;
            let making = worth.frame(*now, interval, busy, refresh, (None, None));
            if refresh.is_none() || worth.frames == 0 {
                return making;
            }
        }
    }

    const HZ_144: Option<Duration> = Some(Duration::from_nanos(6_944_444));

    /// Real frames `ms.0` apart, the GPU busy `ms.1` of each (`None`: unknown), for
    /// `seconds`, the made frame costing `cost` ms of GPU: whether made frames are wanted
    /// at the end.
    fn run_for(
        worth: &mut Worth,
        now: &mut Instant,
        ms: (f32, Option<f32>),
        refresh: Option<Duration>,
        cost: f32,
        seconds: f32,
    ) -> bool {
        let d = |ms: f32| Duration::from_secs_f32(ms / 1000.0);
        let interval = d(ms.0);
        let gpu = ms.1.map(d);
        let end = *now + Duration::from_secs_f32(seconds);
        let mut making = false;
        while *now < end {
            *now += interval;
            making = worth.frame(*now, interval, interval, refresh, (gpu, Some(d(cost))));
        }
        making
    }

    #[test]
    fn made_frames_stop_when_they_cost_the_real_ones_their_time() {
        let mut now = Instant::now();
        // Integrated graphics: a real frame takes 20 ms of GPU, a made one 30 ms more.
        // With made frames real ones come 50 ms apart: fewer real frames, more lag.
        let mut worth = Worth::new();
        assert!(!run_for(
            &mut worth,
            &mut now,
            (50.0, Some(50.0)),
            None,
            30.0,
            1.0
        ));
        // Without them real frames are 20 ms apart, the made one would still cost 30: off.
        assert!(!run_for(
            &mut worth,
            &mut now,
            (20.0, Some(20.0)),
            None,
            30.0,
            10.0
        ));
        // The same with a known refresh where two frames would fit, and without the
        // frame's GPU time (the time between frames stands for it).
        let mut worth = Worth::new();
        assert!(!run_for(
            &mut worth,
            &mut now,
            (50.0, None),
            HZ_144,
            30.0,
            1.0
        ));
    }

    #[test]
    fn made_frames_stay_while_the_gpu_has_time_to_spare() {
        let mut now = Instant::now();
        // A frame cap of 120: real frames 8.3 ms apart, the GPU busy 6.7 ms of them with
        // a made frame of 5.4 ms. The GPU idles: made frames cost the real ones nothing.
        let mut worth = Worth::new();
        assert!(run_for(
            &mut worth,
            &mut now,
            (8.3, Some(6.7)),
            None,
            5.4,
            3.0
        ));
    }

    #[test]
    fn cheap_made_frames_stay_and_come_back() {
        let mut now = Instant::now();
        // A CPU-bound frame of 30 ms with a 3 ms made frame: worth it.
        let mut worth = Worth::new();
        assert!(run_for(
            &mut worth,
            &mut now,
            (30.0, Some(30.0)),
            None,
            3.0,
            2.0
        ));
        // Too costly for a while (a heavier screen size)...
        assert!(!run_for(
            &mut worth,
            &mut now,
            (12.0, Some(12.0)),
            None,
            9.0,
            1.0
        ));
        // ...then the real frames slow down (a busier scene) and the cost is a small share
        // of them again: back, once the hold is over.
        assert!(!run_for(
            &mut worth,
            &mut now,
            (40.0, Some(40.0)),
            None,
            9.0,
            0.5
        ));
        assert!(run_for(
            &mut worth,
            &mut now,
            (40.0, Some(40.0)),
            None,
            9.0,
            3.0
        ));
        // Off again on the GPU's time, back when the CPU holds the frames up and the GPU
        // idles more than the made frame needs.
        assert!(!run_for(
            &mut worth,
            &mut now,
            (12.0, Some(12.0)),
            None,
            9.0,
            1.0
        ));
        assert!(run_for(
            &mut worth,
            &mut now,
            (30.0, Some(10.0)),
            None,
            9.0,
            3.0
        ));
    }

    #[test]
    fn made_frames_only_when_two_fit_in_a_real_one() {
        let mut now = Instant::now();
        // 100 real frames a second on 144 Hz: 200 shown would not fit.
        let mut worth = Worth::new();
        assert!(!run(&mut worth, &mut now, (10.0, 10.0), HZ_144));
        // 60 a second: 120 fit.
        assert!(run(&mut worth, &mut now, (16.7, 16.7), HZ_144));
        // Unknown refresh: always, as before.
        let mut worth = Worth::new();
        assert!(run(&mut worth, &mut now, (5.0, 5.0), None));
    }

    #[test]
    fn vsync_pinned_frames_turn_off_by_the_renderers_time() {
        let mut now = Instant::now();
        let mut worth = Worth::new();
        assert!(run(&mut worth, &mut now, (20.0, 20.0), HZ_144));
        // The scene got cheap: with VSync real frames stay two refreshes apart, the renderer
        // itself is busy 8 ms of them.
        assert!(!run(&mut worth, &mut now, (13.9, 8.0), HZ_144));
        assert!(!run(&mut worth, &mut now, (8.0, 8.0), HZ_144));
    }

    #[test]
    fn a_gpu_bound_renderer_is_not_trusted_again_at_once() {
        let mut now = Instant::now();
        let mut worth = Worth::new();
        assert!(run(&mut worth, &mut now, (20.0, 20.0), HZ_144));
        // GPU-bound: the renderer waits on the present thread, looks cheap.
        assert!(!run(&mut worth, &mut now, (20.0, 5.0), HZ_144));
        // Without made frames real ones are still slow: back on, and its time distrusted.
        assert!(run(&mut worth, &mut now, (18.0, 5.0), HZ_144));
        assert!(run(&mut worth, &mut now, (20.0, 5.0), HZ_144));
        assert!(run(&mut worth, &mut now, (20.0, 5.0), HZ_144));
    }
}
