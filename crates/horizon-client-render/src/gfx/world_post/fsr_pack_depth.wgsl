// A shader pack's depthtex0 into the engine's convention for FSR 3.1 and frame generation
// (world_post.rs, `convert_pack_depth`): pack buffers keep GL's rows (row 0 at the bottom) and
// GL's window depth, the engine the screen's rows and reversed depth, 1 - d for the same near
// and far planes (pack_post.wgsl's `fs_blit` the other way round).

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// A depth view read as an unfilterable float, as pack_post.wgsl reads the world's.
@group(0) @binding(0) var pack_depth: texture_2d<f32>;

@fragment
fn fs_depth(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {
    let size = vec2<i32>(textureDimensions(pack_depth));
    let at = vec2<i32>(i32(p.x), size.y - 1 - i32(p.y));
    return 1.0 - textureLoad(pack_depth, at, 0).r;
}

// The engine's own depth as it is, where the pack wrote no depthtex0 of its own.
@fragment
fn fs_copy(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {
    return textureLoad(pack_depth, vec2<i32>(p.xy), 0).r;
}
