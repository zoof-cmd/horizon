# Half-resolution compute example

This API 0.2 pack writes a half-resolution depth image and displays it. It
requires a device with compute and a writable `r32float` texture. Depth is
reversed: zero is sky. This is not a Hi-Z pyramid or temporal reprojection.

`horizon-shaders.toml`:

```toml
schema = 1
id = "half_depth"
name = "Half depth"
version = "1"
api = "0.2"

[[resource]]
name = "depth_half"
format = "r32float"
scale = 0.5
keep = "view"

[[post]]
file = "depth.wgsl"
compute = true
dispatch = "pixels_half"
workgroup = [8, 8, 1]
writes = ["depth_half"]

[[post]]
file = "show.wgsl"
reads = ["depth_half"]
```

`depth.wgsl`:

```wgsl
fn compute(input: ComputeInput) {
    if input.in_bounds {
        let uv = (vec2<f32>(input.cell.xy) + 0.5) / vec2<f32>(input.size.xy);
        textureStore(depth_half, vec2<i32>(input.cell.xy), vec4<f32>(depth_at(uv)));
    }
}
```

`show.wgsl`:

```wgsl
fn post(input: PostInput) -> vec4<f32> {
    let size = textureDimensions(depth_half);
    let texel = min(vec2<u32>(input.uv * vec2<f32>(size)), size - vec2<u32>(1u));
    let depth = textureLoad(depth_half, vec2<i32>(texel), 0).r;
    return vec4<f32>(vec3<f32>(depth), 1.0);
}
```

`depth_half_previous` is available to a later pass that lists it in `reads`,
but the pack must handle history invalidation and reprojection itself. On
GL/GLES, depth reads can be unsupported by the shader translator; use a
compatible fallback pack rather than assuming this example works everywhere.
