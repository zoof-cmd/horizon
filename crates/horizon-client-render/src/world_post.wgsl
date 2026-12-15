// Horizon's world post pass: the world, rendered at the resolution scale,
// copied (bilinear) or anti-aliased with FXAA onto the screen before the
// hand and HUD. Only used when a non-vanilla setting asks for it.
@group(0) @binding(0) var world: texture_2d<f32>;
@group(0) @binding(1) var world_sampler: sampler;

struct PostOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex fn vs_post(@builtin(vertex_index) i: u32) -> PostOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: PostOut;
    out.clip = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2(p.x, 1.0 - p.y);
    return out;
}

@fragment fn fs_copy(in: PostOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(world, world_sampler, in.uv, 0.0);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.299, 0.587, 0.114));
}

// FXAA 3.11 (console quality): blend along the local edge direction.
@fragment fn fs_fxaa(in: PostOut) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(world));
    let centre = textureSampleLevel(world, world_sampler, in.uv, 0.0);
    let rgb_m = centre.rgb;
    let nw = luma(textureSampleLevel(world, world_sampler, in.uv + vec2(-0.5, -0.5) * texel, 0.0).rgb);
    let ne = luma(textureSampleLevel(world, world_sampler, in.uv + vec2(0.5, -0.5) * texel, 0.0).rgb);
    let sw = luma(textureSampleLevel(world, world_sampler, in.uv + vec2(-0.5, 0.5) * texel, 0.0).rgb);
    let se = luma(textureSampleLevel(world, world_sampler, in.uv + vec2(0.5, 0.5) * texel, 0.0).rgb);
    let m = luma(rgb_m);
    let lo = min(m, min(min(nw, ne), min(sw, se)));
    let hi = max(m, max(max(nw, ne), max(sw, se)));
    if hi - lo < max(0.0312, hi * 0.125) {
        return centre;
    }
    var dir = vec2(-((nw + ne) - (sw + se)), (nw + sw) - (ne + se));
    let reduce = max((nw + ne + sw + se) * 0.25 * 0.125, 1.0 / 128.0);
    let scale = 1.0 / (min(abs(dir.x), abs(dir.y)) + reduce);
    dir = clamp(dir * scale, vec2(-8.0), vec2(8.0)) * texel;
    let a = 0.5 * (textureSampleLevel(world, world_sampler, in.uv + dir * (1.0 / 3.0 - 0.5), 0.0).rgb
        + textureSampleLevel(world, world_sampler, in.uv + dir * (2.0 / 3.0 - 0.5), 0.0).rgb);
    let b = a * 0.5 + 0.25 * (textureSampleLevel(world, world_sampler, in.uv - dir * 0.5, 0.0).rgb
        + textureSampleLevel(world, world_sampler, in.uv + dir * 0.5, 0.0).rgb);
    let lb = luma(b);
    if lb < lo || lb > hi {
        return vec4(a, centre.a);
    }
    return vec4(b, centre.a);
}

// AMD's RCAS (FidelityFX SDK, MIT): the centre pixel pushed away from its four
// neighbours, as far as the ring's range allows without clipping it. The
// Upscaling Sharpness setting, 0..1, as the share of the sharpening kept: 0
// none, 1 all.
override sharpness: f32 = 0.85;
// The top of the range the sharpening keeps to: 1 for SDR's white, 2 for HDR's,
// where the sharpening eases off above paper white and stops at twice it.
override rcas_peak: f32 = 1.0;

// AMD's luma, times two.
fn luma2(c: vec3<f32>) -> f32 {
    return dot(c, vec3(1.0, 2.0, 0.5));
}

@fragment fn fs_rcas(in: PostOut) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(world));
    let p = clamp(vec2<i32>(in.uv * vec2<f32>(size)), vec2(0), size - 1);
    let b = textureLoad(world, clamp(p + vec2(0, -1), vec2(0), size - 1), 0).rgb;
    let d = textureLoad(world, clamp(p + vec2(-1, 0), vec2(0), size - 1), 0).rgb;
    let e = textureLoad(world, p, 0).rgb;
    let f = textureLoad(world, clamp(p + vec2(1, 0), vec2(0), size - 1), 0).rgb;
    let h = textureLoad(world, clamp(p + vec2(0, 1), vec2(0), size - 1), 0).rgb;
    let bL = luma2(b);
    let dL = luma2(d);
    let eL = luma2(e);
    let fL = luma2(f);
    let hL = luma2(h);
    // Noise: the ring's mean against the centre. The more the centre stands out,
    // the less the picture is sharpened there.
    var nz = 0.25 * (bL + dL + fL + hL) - eL;
    let lmax = max(max(max(bL, dL), max(eL, fL)), hL);
    let lmin = min(min(min(bL, dL), min(eL, fL)), hL);
    nz = clamp(abs(nz) / max(lmax - lmin, 1e-6), 0.0, 1.0);
    nz = 1.0 - 0.5 * nz;
    // The ring's range, per channel: the centre may not leave it.
    let mn4 = min(min(min(b, d), f), h);
    let mx4 = max(max(max(b, d), f), h);
    // The lower limit: a centre much brighter than the ring may not be pulled down
    // as much (AMD's lower limiter).
    let limiter = clamp(eL / max(min(min(bL, dL), min(fL, hL)), 1e-6), 0.0, 1.0);
    let hit_min = mn4 / max(4.0 * mx4, vec3<f32>(1e-6)) * limiter;
    // The upper limit: the centre may not rise above the peak. A ring as bright as
    // the peak leaves no room: the denominator is near zero.
    let denominator = 4.0 * mn4 - 4.0;
    let hit_max = (rcas_peak - mx4) * select(1.0 / denominator, vec3<f32>(0.0), abs(denominator) < vec3<f32>(1e-6));
    // The most the ring's range allows, in each channel: the least of the three.
    let lobe_r = max(-hit_min.r, hit_max.r);
    let lobe_g = max(-hit_min.g, hit_max.g);
    let lobe_b = max(-hit_min.b, hit_max.b);
    var lobe = max(-0.1875, min(max(max(lobe_r, lobe_g), lobe_b), 0.0));
    lobe *= nz;
    // The setting's share of the most sharpening: none at 0, all at 1.
    lobe *= sharpness * exp2(-(1.0 - sharpness) * 2.0);
    let sharp = (lobe * (b + d + h + f) + e) / (1.0 + 4.0 * lobe);
    return vec4(max(sharp, vec3(0.0)), 1.0);
}

// TAA (`world_post.rs`): the temporal upscaler. It jitters the world's projection
// by a sub-pixel offset each frame, so that over a sequence of jitters the
// low-resolution samples land all over each output pixel, and gathers them into
// a history at the output size reprojected through the depth buffer and through
// the motion of what moves on its own. Each frame, an output pixel takes the
// sample nearest it, weighted by how near (AMD's FSR 2 mechanics); the history
// is clipped to the neighbourhood of the low-resolution grid, so that what moved
// or appeared does not ghost.
//
// Three passes: the upsample rebuilds this frame's picture, the accumulation
// blends it into the history, and RCAS sharpens the result.
struct Taa {
    // This frame's unjittered clip space to the previous frame's.
    reproject: mat4x4<f32>,
    // xy: this frame's jitter in clip space; z: 1 when the history is unusable.
    jitter: vec4<f32>,
    // The camera motion through a world warp (gfx/world_warp.rs `WarpedMotion`), when either
    // frame is bent: `reproject` is a flat world's.
    unproject: mat4x4<f32>,
    previous: mat4x4<f32>,
    offset: vec4<f32>,
    warp: array<vec4<f32>, 2>,
    previous_warp: array<vec4<f32>, 2>,
    // The render size (xy) and the output size (zw).
    sizes: vec4<f32>,
};
@group(0) @binding(2) var history: texture_2d<f32>;
// The world's depth as an unfilterable float texture: naga's GLSL backend
// cannot emit `textureLoad` from a depth texture, and a depth view bound as
// `TextureSampleType::Float { filterable: false }` gives the same texel on
// every backend.
@group(0) @binding(3) var depth: texture_2d<f32>;
@group(0) @binding(4) var<uniform> taa: Taa;
// This frame's upsampled picture, at the output size: rgb the colour, a the
// weight of the frame's sample.
@group(0) @binding(6) var upsampled: texture_2d<f32>;
// The motion of what moves on its own (mobs, dropped items), at the render size:
// xy the UV of where the pixel was last frame, z 1 when it has one. Its own
// group: it changes every frame, the history's bindings do not.
@group(1) @binding(0) var motion: texture_2d<f32>;

// Where last frame drew the point this frame draws at `ndc` and `depth` (`WarpedMotion::
// reproject`): unbent from this frame, moved to the previous camera, bent as it drew it.
fn taa_warped_reproject(ndc: vec2<f32>, depth: f32) -> vec4<f32> {
    let q = taa.unproject * vec4(ndc, depth, 1.0);
    let flat = horizon_unwarp(q.xyz / q.w, taa.warp) + taa.offset.xyz;
    return taa.previous * vec4(horizon_warp(flat, taa.previous_warp), 1.0);
}

// The Lanczos-2 weight (AMD's approximation of it), for the squared distance.
fn lanczos2(square: f32) -> f32 {
    let x2 = min(square, 4.0);
    let a = 0.4 * x2 - 1.0;
    let b = 0.25 * x2 - 1.0;
    return (1.5625 * a * a - 0.5625) * b * b;
}

// The jitter in the low-resolution frame's pixels, y down: the clip-space jitter
// is half a pixel per unit of clip space.
fn jitter_pixels() -> vec2<f32> {
    return taa.jitter.xy * taa.sizes.xy * vec2(0.5, -0.5);
}

// This frame's picture at the output size: for each output pixel, the frame's
// sample nearest it, and the weight that goes with it (how near it was).
// Gathering the nearest samples over the jitters converges on the scene
// averaged over the pixel; a filter over several samples (Lanczos) measured
// softer and noisier on the blocky textures, its ringing never averaging out.
@fragment fn fs_upsample(in: PostOut) -> @location(0) vec4<f32> {
    let render_size = taa.sizes.xy;
    let output_size = taa.sizes.zw;
    let last = vec2<i32>(render_size) - 1;
    // The output pixel's place in the low-resolution frame, in its pixels.
    let src = in.clip.xy * render_size / output_size;
    let base = floor(src);
    let jitter = jitter_pixels();
    // Where the samples of the frame really are: the sample at `base` shows the
    // scene half a pixel off the centre, less the jitter. The 2x2 window shifts
    // a whole sample when that lands past the pixel, so that it holds the
    // nearest sample.
    let unjittered = base + 0.5 - jitter;
    let offset_tl = vec2<f32>(
        select(0.0, -1.0, unjittered.x > src.x),
        select(0.0, -1.0, unjittered.y > src.y));
    var colour = vec3(0.0);
    var nearest = 1e30;
    for (var row = 0; row < 2; row = row + 1) {
        for (var col = 0; col < 2; col = col + 1) {
            let at = base + offset_tl + vec2<f32>(f32(col), f32(row));
            let on_screen = all(at >= vec2(0.0)) && all(at <= render_size - 1.0);
            // The sample shows the scene at `at + 0.5 - jitter`.
            let offset = (at + 0.5 - jitter) - src;
            let square = dot(offset, offset);
            if (on_screen && square < nearest) {
                colour = textureLoad(world, clamp(vec2<i32>(at), vec2(0), last), 0).rgb;
                nearest = square;
            }
        }
    }
    // The frame's weight at this pixel: the Lanczos weight of the nearest
    // sample's distance in output pixels, so a sample right on the pixel counts
    // fully and one between pixels less.
    let scale = output_size.x / render_size.x;
    let confidence = lanczos2(nearest * scale * scale);
    return vec4(colour, clamp(confidence, 0.1, 1.0));
}

// The history, sampled where the pixel was last frame: Catmull-Rom over 5
// bilinear taps: sharper than one under motion.
fn sample_history(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(history));
    let pos = uv * size;
    let centre = floor(pos - 0.5) + 0.5;
    let f = pos - centre;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (centre - 1.0) / size;
    let t3 = (centre + 2.0) / size;
    let t12 = (centre + w2 / w12) / size;
    let c = textureSampleLevel(history, world_sampler, vec2(t12.x, t0.y), 0.0).rgb * (w12.x * w0.y)
        + textureSampleLevel(history, world_sampler, vec2(t0.x, t12.y), 0.0).rgb * (w0.x * w12.y)
        + textureSampleLevel(history, world_sampler, t12, 0.0).rgb * (w12.x * w12.y)
        + textureSampleLevel(history, world_sampler, vec2(t3.x, t12.y), 0.0).rgb * (w3.x * w12.y)
        + textureSampleLevel(history, world_sampler, vec2(t12.x, t3.y), 0.0).rgb * (w12.x * w3.y);
    let weight = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(c / weight, vec3(0.0));
}

fn to_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3(0.25 * (c.r + 2.0 * c.g + c.b), 0.5 * (c.r - c.b), 0.25 * (2.0 * c.g - c.r - c.b));
}

fn from_ycocg(c: vec3<f32>) -> vec3<f32> {
    return max(vec3(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z), vec3(0.0));
}

// Moves `c` toward the box's centre until it lies inside (clipping keeps the
// colour's hue where a per-channel clamp would shift it).
fn clip_box(c: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>) -> vec3<f32> {
    let mid = 0.5 * (hi + lo);
    let half_size = max(0.5 * (hi - lo), vec3(0.0001));
    let d = c - mid;
    let unit = abs(d / half_size);
    let far = max(unit.x, max(unit.y, unit.z));
    if far > 1.0 {
        return mid + d / far;
    }
    return c;
}

// This frame's picture blended into the history: the history is reprojected
// through the camera's motion (and through the motion of what moves on its own),
// clipped to the neighbourhood of the low-resolution grid, and this frame's share
// of the pixel grows with the weight its sample took.
@fragment fn fs_accumulate(in: PostOut) -> @location(0) vec4<f32> {
    let out_size = taa.sizes.zw;
    let render_size = taa.sizes.xy;
    let out_last = vec2<i32>(out_size) - 1;
    let render_last = vec2<i32>(render_size) - 1;
    let p = clamp(vec2<i32>(in.clip.xy), vec2(0), out_last);
    let uv = (vec2<f32>(p) + 0.5) / out_size;
    // This frame's picture at this pixel, and the weight of its sample.
    let current = textureLoad(upsampled, p, 0);
    let w = current.a;
    // The low-resolution pixel that shows this output pixel's place: the jitter
    // moved the scene by `jitter_pixels` in the frame.
    let low = floor(uv * render_size + jitter_pixels());
    // The neighbourhood of the low-resolution grid around it: the history is
    // clipped to it.
    var lo = vec3(1e30);
    var hi = vec3(-1e30);
    var m1 = vec3(0.0);
    var m2 = vec3(0.0);
    // Reversed depth: the nearest of the 3x3 is the largest, and its motion keeps
    // the edges of what is in front from trailing.
    var near = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let q = clamp(vec2<i32>(low) + vec2(x, y), vec2(0), render_last);
            let c = to_ycocg(textureLoad(world, q, 0).rgb);
            lo = min(lo, c);
            hi = max(hi, c);
            m1 += c;
            m2 += c * c;
            near = max(near, textureLoad(depth, q, 0).r);
        }
    }
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    var previous = taa.reproject * vec4(ndc, near, 1.0);
    if taa.warp[0].x != 0.0 || taa.previous_warp[0].x != 0.0 {
        previous = taa_warped_reproject(ndc, near);
    }
    var prev_uv = vec2(0.5, -0.5) * previous.xy / previous.w + 0.5;
    // What moves on its own carries its own motion: the pixel was last frame
    // where the object was, not where the camera left it.
    let mv_last = vec2<i32>(textureDimensions(motion)) - 1;
    let mv = textureLoad(motion, clamp(vec2<i32>(low), vec2(0), mv_last), 0);
    if (mv.z > 0.5 && mv.w < 0.5) {
        prev_uv = uv + mv.xy;
    }
    if (taa.jitter.z > 0.5 || any(prev_uv < vec2(0.0)) || any(prev_uv > vec2(1.0))) {
        // The history is unusable: this frame's picture alone.
        return vec4(current.rgb, w);
    }
    let past = to_ycocg(sample_history(prev_uv));
    // How far the pixel moved since the last frame, in output pixels.
    let speed = length((prev_uv - uv) * out_size);
    let moving = clamp(speed / 8.0, 0.0, 1.0);
    // The clip box: the neighbourhood's range, and a box around its mean. The
    // narrower under motion, where the history is resampled every frame.
    let mean = m1 / 9.0;
    let sigma = sqrt(max(m2 / 9.0 - mean * mean, vec3(0.0)));
    let gamma = mix(1.25, 0.75, moving);
    let box_lo = max(lo, mean - gamma * sigma);
    let box_hi = min(hi, mean + gamma * sigma);
    let clipped = from_ycocg(clip_box(past, box_lo, box_hi));
    // How far the history is outside the box, in the box's own widths: what is
    // gone counts less the further it is out. The floor keeps a flat
    // neighbourhood's rounding from counting as a change.
    let half = max(0.5 * (box_hi - box_lo), vec3<f32>(0.002));
    let excess = max(max((box_lo - past) / half, (past - box_hi) / half), vec3(0.0));
    let far = max(excess.x, max(excess.y, excess.z));
    // The weight the picture has gathered, and this frame's share of the pixel.
    let past_pixel = clamp(vec2<i32>(prev_uv * out_size), vec2(0), out_last);
    var held = textureLoad(history, past_pixel, 0).a * mix(1.0, 0.5, moving);
    held *= clamp(1.0 - far, 0.05, 1.0);
    let alpha = w / max(held + w, 1e-6);
    // The weight grows until the frames of one jitter sequence have added up
    // (eight per output pixel, times the upscale's share).
    return vec4(mix(clipped, current.rgb, alpha), min(held + w, 16.0));
}
