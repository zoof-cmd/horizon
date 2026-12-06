// FidelityFX Super Resolution 1 (FSR 1) — Edge Adaptive Spatial Upsampling (EASU) +
// Robust Contrast Adaptive Sharpening (RCAS). FP32 port of AMD's ffx_fsr1.h (MIT licence).
//
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files(the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and / or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions :
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.
//
// Port notes. FP32 path only (no packed FP16). AMD's EASU fetches its 12 taps with
// four gather4s per channel at texel-corner UVs from `con1`..`con3`; a gather returns
// four whole texels, unfiltered, so this port loads the same 12 texels by integer
// position instead (`textureLoad`, clamped to the edge as a clamping sampler would),
// and needs only `con0`. The CPU still computes all four constants as AMD's
// `FsrEasuCon` does, so the uniform keeps AMD's layout. AMD's HLSL relies on its
// saturate and max to drop a 0 * inf or 0 / 0 on flat or black-and-white areas;
// WGSL promises nothing for NaN, so the few places where one can arise keep their
// denominators off zero (each says so). Both filters expect perceptual (gamma-
// encoded) values: the caller hands them non-sRGB views (`Fsr1::upscale`).

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;
@group(0) @binding(2) var<uniform> easu_const: EasuConstants;
@group(0) @binding(3) var<uniform> rcas_const: RcasConstants;

struct EasuConstants {
    // xy: input viewport over output size; zw: half of that minus a half (the
    // output pixel centre in input pixels, relative to the texel corner).
    con0: vec4<f32>,
    // AMD's gather positions; unused by this port (see above).
    con1: vec4<f32>,
    con2: vec4<f32>,
    con3: vec4<f32>,
}

struct RcasConstants {
    // x: the sharpening amount, exp2(-stops) (`FsrRcasCon`): 1 the sharpest. y: 1 where
    // the output is an sRGB view (`fs_rcas`).
    con: vec4<f32>,
}

// Fullscreen triangle.
@vertex
fn vs_screen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
}

// The texel at `p`, clamped to the edge.
fn load(p: vec2<i32>) -> vec3<f32> {
    let last = vec2<i32>(textureDimensions(source)) - 1;
    return textureLoad(source, clamp(p, vec2<i32>(0), last), 0).rgb;
}

// Luma times 2, AMD's cheapest: 0.5 b + 0.5 r + g.
fn luma2(c: vec3<f32>) -> f32 {
    return c.b * 0.5 + (c.r * 0.5 + c.g);
}

// `FsrEasuTapF`: one tap of the anisotropic Lanczos-2 approximation.
fn easu_tap(
    aC: ptr<function, vec3<f32>>,
    aW: ptr<function, f32>,
    off: vec2<f32>,
    dir: vec2<f32>,
    len: vec2<f32>,
    lob: f32,
    clp: f32,
    c: vec3<f32>,
) {
    // Rotate the offset by the direction, then stretch it.
    var v = vec2<f32>(off.x * dir.x + off.y * dir.y, off.x * -dir.y + off.y * dir.x);
    v *= len;
    // Distance squared, limited to the window (at a corner two taps fall outside).
    let d2 = min(v.x * v.x + v.y * v.y, clp);
    // (25/16 * (2/5 * x^2 - 1)^2 - (25/16 - 1)) * (lob * x^2 - 1)^2
    var wB = (2.0 / 5.0) * d2 - 1.0;
    var wA = lob * d2 - 1.0;
    wB *= wB;
    wA *= wA;
    wB = (25.0 / 16.0) * wB - (25.0 / 16.0 - 1.0);
    let w = wB * wA;
    *aC += c * w;
    *aW += w;
}

// `FsrEasuSetF`: the edge direction and length from one of the four nearest
// texels' '+' neighbourhoods (a above, b c d across, e below), weighted
// bilinearly by `w`.
fn easu_set(
    dir: ptr<function, vec2<f32>>,
    len: ptr<function, f32>,
    w: f32,
    lA: f32,
    lB: f32,
    lC: f32,
    lD: f32,
    lE: f32,
) {
    // AMD's approximate reciprocal of 0 is a huge number, and |dirX| is 0 then
    // too: saturate takes the 0 * huge to 0. A 0 * inf here would be NaN, so
    // the denominator is kept off 0, which gives the same 0.
    let lenX = a_sat(abs(lD - lB) / max(max(abs(lD - lC), abs(lC - lB)), 1e-20));
    (*dir).x += (lD - lB) * w;
    *len += lenX * lenX * w;
    let lenY = a_sat(abs(lE - lA) / max(max(abs(lE - lC), abs(lC - lA)), 1e-20));
    (*dir).y += (lE - lA) * w;
    *len += lenY * lenY * w;
}

fn a_sat(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}

// `FsrEasuF`: edge-adaptive spatial upsampling, one output pixel.
@fragment
fn fs_easu(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    // The output pixel's integer position, in input pixels; `f` is the texel up
    // and left of it, `pp` where the pixel falls between f, g, j and k.
    let ip = floor(pos.xy);
    var pp = ip * easu_const.con0.xy + easu_const.con0.zw;
    let fp = floor(pp);
    pp -= fp;
    let q = vec2<i32>(fp);
    // The 12-tap kernel:
    //    b c
    //  e f g h
    //  i j k l
    //    n o
    let b = load(q + vec2<i32>(0, -1));
    let c = load(q + vec2<i32>(1, -1));
    let e = load(q + vec2<i32>(-1, 0));
    let f = load(q);
    let g = load(q + vec2<i32>(1, 0));
    let h = load(q + vec2<i32>(2, 0));
    let i = load(q + vec2<i32>(-1, 1));
    let j = load(q + vec2<i32>(0, 1));
    let k = load(q + vec2<i32>(1, 1));
    let l = load(q + vec2<i32>(2, 1));
    let n = load(q + vec2<i32>(0, 2));
    let o = load(q + vec2<i32>(1, 2));
    let bL = luma2(b);
    let cL = luma2(c);
    let eL = luma2(e);
    let fL = luma2(f);
    let gL = luma2(g);
    let hL = luma2(h);
    let iL = luma2(i);
    let jL = luma2(j);
    let kL = luma2(k);
    let lL = luma2(l);
    let nL = luma2(n);
    let oL = luma2(o);

    // Direction and length, bilinearly from the four nearest (s t / u v).
    var dir = vec2<f32>(0.0);
    var len = 0.0;
    easu_set(&dir, &len, (1.0 - pp.x) * (1.0 - pp.y), bL, eL, fL, gL, jL);
    easu_set(&dir, &len, pp.x * (1.0 - pp.y), cL, fL, gL, hL, kL);
    easu_set(&dir, &len, (1.0 - pp.x) * pp.y, fL, iL, jL, kL, nL);
    easu_set(&dir, &len, pp.x * pp.y, gL, jL, kL, lL, oL);

    // Normalise the direction; with next to none, any direction does.
    let dirR = dir.x * dir.x + dir.y * dir.y;
    let zro = dirR < 1.0 / 32768.0;
    if zro {
        dir = vec2<f32>(1.0, dir.y);
    } else {
        dir *= inverseSqrt(dirR);
    }
    // From {0 to 2} to {0 to 1}, shaped with a square.
    len *= 0.5;
    len *= len;
    // Stretch the kernel: 1 along an axis, sqrt(2) on a diagonal.
    let stretch = (dir.x * dir.x + dir.y * dir.y) / max(abs(dir.x), abs(dir.y));
    // Anisotropic length after rotation: x from 1 to `stretch` on edges, y from
    // 1 to a half.
    let len2 = vec2<f32>(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    // The negative lobe: the window goes from sqrt(2) to just past 2 on edges.
    let lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    // The distance squared clipping point, the window's end.
    let clp = 1.0 / lob;

    // Deringing: the result stays within the four nearest texels.
    let min4 = min(min(f, g), min(j, k));
    let max4 = max(max(f, g), max(j, k));
    var aC = vec3<f32>(0.0);
    var aW = 0.0;
    easu_tap(&aC, &aW, vec2<f32>(0.0, -1.0) - pp, dir, len2, lob, clp, b);
    easu_tap(&aC, &aW, vec2<f32>(1.0, -1.0) - pp, dir, len2, lob, clp, c);
    easu_tap(&aC, &aW, vec2<f32>(-1.0, 1.0) - pp, dir, len2, lob, clp, i);
    easu_tap(&aC, &aW, vec2<f32>(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    easu_tap(&aC, &aW, vec2<f32>(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    easu_tap(&aC, &aW, vec2<f32>(-1.0, 0.0) - pp, dir, len2, lob, clp, e);
    easu_tap(&aC, &aW, vec2<f32>(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    easu_tap(&aC, &aW, vec2<f32>(2.0, 1.0) - pp, dir, len2, lob, clp, l);
    easu_tap(&aC, &aW, vec2<f32>(2.0, 0.0) - pp, dir, len2, lob, clp, h);
    easu_tap(&aC, &aW, vec2<f32>(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    easu_tap(&aC, &aW, vec2<f32>(1.0, 2.0) - pp, dir, len2, lob, clp, o);
    easu_tap(&aC, &aW, vec2<f32>(0.0, 2.0) - pp, dir, len2, lob, clp, n);
    return vec4<f32>(min(max4, max(min4, aC / aW)), 1.0);
}

// The sRGB transfer function's inverse.
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

// AMD's limit on RCAS's negative lobe: 0.25 - 1/16.
const RCAS_LIMIT: f32 = 0.25 - 1.0 / 16.0;

// `FsrRcasF` with `FSR_RCAS_DENOISE`: sharpening of the upscaled picture, from
// the pixel and its four neighbours (b above, d e f across, h below).
@fragment
fn fs_rcas(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let sp = vec2<i32>(floor(pos.xy));
    let b = load(sp + vec2<i32>(0, -1));
    let d = load(sp + vec2<i32>(-1, 0));
    let e = load(sp);
    let f = load(sp + vec2<i32>(1, 0));
    let h = load(sp + vec2<i32>(0, 1));
    let bL = luma2(b);
    let dL = luma2(d);
    let eL = luma2(e);
    let fL = luma2(f);
    let hL = luma2(h);
    // Noise: how far the pixel stands out from its ring, against the ring's
    // range; noisy pixels are sharpened half as much. A flat ring (range 0) is
    // not noise, which AMD's saturate of 0 * inf also gives.
    let range = max(max(max(bL, dL), max(eL, fL)), hL) - min(min(min(bL, dL), min(eL, fL)), hL);
    var nz = 0.25 * (bL + dL + fL + hL) - eL;
    nz = select(a_sat(abs(nz) / range), 0.0, range <= 0.0);
    nz = -0.5 * nz + 1.0;
    // The ring's minimum and maximum.
    let mn4 = min(min(b, d), min(f, h));
    let mx4 = max(max(b, d), max(f, h));
    // The lobe that neither clips below 0 nor above 1. A black ring (max 0) or a
    // white one (min 1) would make 0 / 0; AMD's max() drops that NaN, here the
    // denominators are kept off 0, which gives the same lobe.
    let hitMin = min(mn4, e) / max(4.0 * mx4, vec3<f32>(1e-20));
    let hitMax = (1.0 - max(mx4, e)) / min(4.0 * mn4 - 4.0, vec3<f32>(-1e-20));
    let lobeRGB = max(-hitMin, hitMax);
    var lobe = max(-RCAS_LIMIT, min(max(max(lobeRGB.r, lobeRGB.g), lobeRGB.b), 0.0)) * rcas_const.con.x;
    lobe *= nz;
    // Resolve.
    let pix = (lobe * (b + d + h + f) + e) / (4.0 * lobe + 1.0);
    // Onto an sRGB view, the hardware encodes what is written: the perceptual result is
    // decoded so it lands as computed.
    if rcas_const.con.y > 0.5 {
        return vec4<f32>(srgb_to_linear(clamp(pix, vec3<f32>(0.0), vec3<f32>(1.0))), 1.0);
    }
    return vec4<f32>(pix, 1.0);
}
