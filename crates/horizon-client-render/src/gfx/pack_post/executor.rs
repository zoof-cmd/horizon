//! Frame points for a shader pack loaded from shaders/ (#14679).

use super::super::external::{ExternalPipeline, FrameState, ShadowView};
use super::{PackPost, pack_uniforms};

/// How far from the camera terrain is drawn into the shadow map, in blocks (None: as far as
/// the shadow's square reaches). As in Iris: a pack's `shadowDistanceRenderMul` above 0 makes
/// it `shadowDistance` times that; Max Shadow Distance (`max_chunks`, in chunks) caps either.
/// The pack's projection is left alone: only the terrain drawn into the map is fewer.
fn shadow_reach(distance: f32, render_mul: f32, max_chunks: u32) -> Option<f32> {
    let cap = max_chunks as f32 * 16.0;
    if render_mul > 0.0 {
        Some((distance * render_mul).min(cap))
    } else {
        (cap < distance).then_some(cap)
    }
}

impl ExternalPipeline for PackPost {
    /// What the shadow camera draws of the terrain this frame, when the pack draws it.
    fn shadow_request(&self, state: &FrameState<'_>) -> Option<ShadowView> {
        if !self.has_shadow() {
            return None;
        }
        let shadow = &self.uniforms.shadow;
        Some(ShadowView {
            cull: pack_uniforms::shadow_culling(state.frame, shadow),
            light: pack_uniforms::shadow_light(state.frame, shadow),
            distance: shadow_reach(
                shadow.distance,
                shadow.render_mul,
                state.frame.max_shadow_distance,
            ),
            unculled: match self.shadow_culling {
                horizon_shaders::ShadowCulling::On => None,
                horizon_shaders::ShadowCulling::Off => Some(f32::INFINITY),
                horizon_shaders::ShadowCulling::Reversed => Some(shadow.voxel_distance),
            },
            every_face: true,
            view_casters: true,
            depth_planes: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::shadow_reach;

    #[test]
    fn max_shadow_distance_caps_the_terrain_in_the_shadow_map() {
        // A render multiplier: shadowDistance times it, capped.
        assert_eq!(shadow_reach(160.0, 1.0, 4), Some(64.0));
        assert_eq!(shadow_reach(160.0, 2.0, 32), Some(320.0));
        // Without one: the shadow's square, unless the cap is nearer.
        assert_eq!(shadow_reach(160.0, -1.0, 32), None);
        assert_eq!(shadow_reach(160.0, -1.0, 8), Some(128.0));
    }
}
