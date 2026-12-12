// Source view contains exactly one mip, bound as a float texture.
// nearest = 1 reduces with max (nearest in reversed Z); zero reduces with min.
struct Reduction {
    nearest: u32,
};
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> reduction: Reduction;

@vertex
fn vs_reduce(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

fn combine(a: f32, b: f32) -> f32 {
    if reduction.nearest != 0u {
        return max(a, b);
    }
    return min(a, b);
}

@fragment
fn fs_reduce(@builtin(position) position: vec4<f32>) -> @location(0) f32 {
    let size = textureDimensions(source);
    let last = vec2<i32>(size) - vec2<i32>(1);
    let base = vec2<i32>(position.xy) * 2;
    let odd_x = size.x > 1u && (size.x & 1u) != 0u;
    let odd_y = size.y > 1u && (size.y & 1u) != 0u;
    var value = textureLoad(source, min(base, last), 0).r;
    // Odd dimensions overlap three source texels, including the final edge.
    for (var y = 0; y < 3; y++) {
        for (var x = 0; x < 3; x++) {
            if (x < 2 || odd_x) && (y < 2 || odd_y) {
                let at = min(base + vec2<i32>(x, y), last);
                value = combine(value, textureLoad(source, at, 0).r);
            }
        }
    }
    return value;
}
