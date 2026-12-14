// FSR takes current-to-previous motion in rendered pixels. Its dispatch uses a
// motion_vector_scale of one, which the host divides by the render dimensions,
// while TAA consumes the same motion as a previous-minus-current UV offset.
struct Motion {
    // This frame's unjittered clip space to the previous frame's, exactly TAA's.
    reproject: mat4x4<f32>,
    // TAA's jitter fields are unused here: FSR's input vectors are unjittered.
    jitter: vec4<f32>,
    // The render size in xy; zw only pads the shared uniform's output size.
    sizes: vec4<f32>,
    unproject: mat4x4<f32>,
    previous: mat4x4<f32>,
    offset: vec4<f32>,
    warp: array<vec4<f32>, 2>,
    previous_warp: array<vec4<f32>, 2>,
};

// Depth uses the same unfilterable float binding as TAA for GLSL compatibility.
@group(0) @binding(3) var depth: texture_2d<f32>;
@group(0) @binding(4) var<uniform> motion: Motion;
// xy is where the pixel was last frame in UV, z marks valid object motion, and
// w rejects the same samples TAA rejects.
@group(1) @binding(0) var object_motion: texture_2d<f32>;

struct MotionOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex fn vs_motion(@builtin(vertex_index) i: u32) -> MotionOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: MotionOut;
    out.clip = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

@fragment fn fs_motion(in: MotionOut) -> @location(0) vec2<f32> {
    let size = motion.sizes.xy;
    let last = vec2<i32>(size) - 1;
    let p = clamp(vec2<i32>(in.clip.xy), vec2(0), last);
    let uv = (vec2<f32>(p) + 0.5) / size;
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let z = textureLoad(depth, p, 0).r;
    var previous = motion.reproject * vec4(ndc, z, 1.0);
    if motion.warp[0].x != 0.0 || motion.previous_warp[0].x != 0.0 {
        let q = motion.unproject * vec4(ndc, z, 1.0);
        let flat = horizon_unwarp(q.xyz / q.w, motion.warp) + motion.offset.xyz;
        previous = motion.previous * vec4(horizon_warp(flat, motion.previous_warp), 1.0);
    }
    let prev_uv = vec2(0.5, -0.5) * previous.xy / previous.w + 0.5;
    var vector = (prev_uv - uv) * size;
    let object = textureLoad(object_motion, p, 0);
    if (object.z > 0.5 && object.w < 0.5) {
        vector = object.xy * size;
    }
    return vector;
}
