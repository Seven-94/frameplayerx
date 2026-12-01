// Dolby Vision IPT-PQ-c2 samples as BT.2020 PQ Y'CbCr (full range), as
// the picture's RPU says (see src/dovi.rs): each component reshaped, then
// IPT to PQ-coded LMS, linear LMS, linear BT.2020 RGB and PQ again. For
// q10c.wgsl and dovi_planes.wgsl, which read and write the samples.

struct Component {
    // The first and last pivots: each sample is clamped to them.
    lo_hi: vec4<f32>,
    // The pivots between pieces, then a sentinel past any sample.
    pivots: array<vec4<f32>, 2>,
    // Per piece: c0, c1, c2 and 0 for a polynomial; for MMR the constant,
    // the first of its rows in `mmr`, unused, and its order.
    coeffs: array<vec4<f32>, 8>,
    // MMR weights, two rows per order: Y, Cb, Cr, then Y·Cb, Y·Cr, Cb·Cr,
    // Y·Cb·Cr.
    mmr: array<vec4<f32>, 48>,
}

struct Params {
    comps: array<Component, 3>,
    ycc_to_lms: array<vec4<f32>, 3>,
    offset: vec4<f32>,
    lms_to_rgb: array<vec4<f32>, 3>,
}

@group(0) @binding(4) var<uniform> params: Params;

// A 10-bit sample read as code / 1023 to code / 1024, as the RPU's
// reshaping takes it.
const DOVI_IN: f32 = 1023.0 / 1024.0;
const CHROMA_MID: f32 = 512.0 / 1023.0;

fn pivot(c: u32, i: u32) -> f32 {
    return params.comps[c].pivots[i / 4u][i % 4u];
}

fn reshape(c: u32, sig: vec3<f32>) -> f32 {
    var s = sig[c];
    var piece = 0u;
    for (var i = 0u; i < 7u; i++) {
        piece += select(0u, 1u, s >= pivot(c, i));
    }
    let k = params.comps[c].coeffs[piece];
    if (k.w == 0.0) {
        s = (k.z * s + k.y) * s + k.x;
    } else {
        let row = u32(k.y);
        let order = u32(k.w);
        var x = vec4<f32>(sig.x * sig.y, sig.x * sig.z, sig.y * sig.z, sig.x * sig.y * sig.z);
        var p = sig;
        let x1 = x;
        s = k.x;
        for (var o = 0u; o < order; o++) {
            s += dot(params.comps[c].mmr[row + 2u * o].xyz, p);
            s += dot(params.comps[c].mmr[row + 2u * o + 1u], x);
            p *= sig;
            x *= x1;
        }
    }
    return clamp(s, 0.0, 1.0);
}

const M1: f32 = 2610.0 / 16384.0;
const M2: f32 = 2523.0 / 4096.0 * 128.0;
const C1: f32 = 3424.0 / 4096.0;
const C2: f32 = 2413.0 / 4096.0 * 32.0;
const C3: f32 = 2392.0 / 4096.0 * 32.0;

fn pq_eotf(e: vec3<f32>) -> vec3<f32> {
    let p = pow(max(e, vec3<f32>(0.0)), vec3<f32>(1.0 / M2));
    return pow(max(p - C1, vec3<f32>(0.0)) / (C2 - C3 * p), vec3<f32>(1.0 / M1));
}

fn pq_oetf(l: vec3<f32>) -> vec3<f32> {
    let y = pow(max(l, vec3<f32>(0.0)), vec3<f32>(M1));
    return pow((C1 + C2 * y) / (1.0 + C3 * y), vec3<f32>(M2));
}

fn rows(m: array<vec4<f32>, 3>, v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(m[0].xyz, v), dot(m[1].xyz, v), dot(m[2].xyz, v));
}

fn clamped(s: vec3<f32>) -> vec3<f32> {
    let lo = vec3<f32>(params.comps[0].lo_hi.x, params.comps[1].lo_hi.x, params.comps[2].lo_hi.x);
    let hi = vec3<f32>(params.comps[0].lo_hi.y, params.comps[1].lo_hi.y, params.comps[2].lo_hi.y);
    return clamp(s, lo, hi);
}

// One pixel's reshaped IPT as BT.2020 Y'CbCr (full range, chroma about 0).
fn pixel(ipt: vec3<f32>) -> vec3<f32> {
    let lms = pq_eotf(rows(params.ycc_to_lms, ipt - params.offset.xyz));
    let rgb = pq_oetf(rows(params.lms_to_rgb, lms));
    let luma = dot(rgb, vec3<f32>(0.2627, 0.6780, 0.0593));
    return vec3<f32>(luma, (rgb.b - luma) / 1.8814, (rgb.r - luma) / 1.4746);
}

// The reshaped P and T of a chroma sample `uv`, with the luma `y` of its
// pixels (as the planes are 4:2:0), all as code / 1023.
fn dovi_chroma(y: f32, uv: vec2<f32>) -> vec2<f32> {
    let sig = clamped(vec3<f32>(y, uv) * DOVI_IN);
    return vec2<f32>(reshape(1u, sig), reshape(2u, sig));
}

// A pixel of luma `y` and chroma `uv` (code / 1023), its chroma reshaped
// as `pt`, as Y'CbCr with chroma about CHROMA_MID, unclamped.
fn dovi_pixel(y: f32, uv: vec2<f32>, pt: vec2<f32>) -> vec3<f32> {
    let i = reshape(0u, clamped(vec3<f32>(y, uv) * DOVI_IN));
    return pixel(vec3<f32>(i, pt)) + vec3<f32>(0.0, CHROMA_MID, CHROMA_MID);
}

// A chroma sample's four pixels after the RPU: their Y' and the sample's
// Cb Cr (code / 1023, chroma about CHROMA_MID), the mean of its pixels'.
struct DoviBlock {
    y: vec4<f32>,
    uv: vec2<f32>,
}

// The block of chroma sample `uv` and the luma `ys` of its pixels (code /
// 1023), of which `valid` are in the picture.
fn dovi_block(ys: vec4<f32>, valid: vec4<bool>, uv: vec2<f32>) -> DoviBlock {
    // Chroma is reshaped once, with the mean luma of its pixels.
    let pt = dovi_chroma(dot(ys, vec4<f32>(0.25)), uv);
    var out: DoviBlock;
    var chroma = vec2<f32>(0.0);
    var n = 0.0;
    for (var i = 0u; i < 4u; i++) {
        if (!valid[i]) {
            continue;
        }
        let ycc = dovi_pixel(ys[i], uv, pt);
        out.y[i] = clamp(ycc.x, 0.0, 1.0);
        chroma += ycc.yz;
        n += 1.0;
    }
    out.uv = clamp(chroma / max(n, 1.0), vec2<f32>(0.0), vec2<f32>(1.0));
    return out;
}
