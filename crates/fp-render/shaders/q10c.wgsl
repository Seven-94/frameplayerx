// Copies one band of a Q10C plane, read through a TP10 texture (see
// src/q10c.rs), into a P010 plane; or (`dovi`, with dovi.wgsl) turns a band
// of a Dolby Vision picture into BT.2020 PQ on the way.

struct Band {
    // Output row of the band's first row, and column of its first column
    // (a picture put beside another).
    row0: u32,
    col0: u32,
    // For `dovi`: the row of `tp10_uv` with the band's first chroma row.
    uv_row: u32,
}
var<immediate> band: Band;

@group(0) @binding(0) var tp10: texture_2d<f32>;
@group(0) @binding(1) var luma_out: texture_storage_2d<r16unorm, write>;
@group(0) @binding(2) var chroma_out: texture_storage_2d<rg16unorm, write>;
// For `dovi`: the chroma band holding the chroma of the luma band in `tp10`.
@group(0) @binding(3) var tp10_uv: texture_2d<f32>;

// P010 keeps the 10 bits at the top of 16: v * 1023 * 64 / 65535.
const P010: f32 = 65472.0 / 65535.0;

@compute @workgroup_size(8, 8)
fn luma(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id.xy >= textureDimensions(tp10))) {
        return;
    }
    let y = textureLoad(tp10, vec2<i32>(id.xy), 0).r;
    textureStore(luma_out, vec2<u32>(band.col0 + id.x, band.row0 + id.y), vec4<f32>(y * P010, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(8, 8)
fn chroma(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id.xy >= textureDimensions(tp10))) {
        return;
    }
    let uv = textureLoad(tp10, vec2<i32>(id.xy), 0).rg;
    textureStore(chroma_out, vec2<u32>(band.col0 + id.x, band.row0 + id.y), vec4<f32>(uv * P010, 0.0, 1.0));
}

// One chroma sample of a luma band and its four luma samples, read once
// and written once: the planes don't make a trip through memory between
// the copy and the colours.
@compute @workgroup_size(8, 8)
fn dovi(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(tp10);
    let c = id.xy;
    if (any(c * 2u >= size)) {
        return;
    }
    let uv = textureLoad(tp10_uv, vec2<i32>(vec2<u32>(c.x, band.uv_row + c.y)), 0).rg;
    var ys: vec4<f32>;
    var valid: vec4<bool>;
    for (var i = 0u; i < 4u; i++) {
        let p = c * 2u + vec2<u32>(i % 2u, i / 2u);
        valid[i] = all(p < size);
        ys[i] = textureLoad(tp10, vec2<i32>(min(p, size - 1u)), 0).r;
    }
    let b = dovi_block(ys, valid, uv);
    for (var i = 0u; i < 4u; i++) {
        let p = c * 2u + vec2<u32>(i % 2u, i / 2u);
        if (valid[i]) {
            let at = vec2<u32>(band.col0 + p.x, band.row0 + p.y);
            textureStore(luma_out, at, vec4<f32>(b.y[i] * P010, 0.0, 0.0, 1.0));
        }
    }
    let at = vec2<u32>(band.col0 / 2u + c.x, band.row0 / 2u + c.y);
    textureStore(chroma_out, at, vec4<f32>(b.uv * P010, 0.0, 1.0));
}
