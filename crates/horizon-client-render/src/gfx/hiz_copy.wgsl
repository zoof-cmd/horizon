// Use the same unfilterable float depth binding as world_post/fsr_motion.wgsl:
// Naga's GLSL backend cannot translate textureLoad on texture_depth_2d.
@group(0) @binding(0) var source_depth: texture_2d<f32>;

@vertex
fn vs_copy(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_copy(@builtin(position) position: vec4<f32>) -> @location(0) f32 {
    let last = vec2<i32>(textureDimensions(source_depth)) - vec2<i32>(1);
    return textureLoad(source_depth, clamp(vec2<i32>(position.xy), vec2<i32>(0), last), 0).r;
}
