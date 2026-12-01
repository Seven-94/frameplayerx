// Turns a Dolby Vision picture the CPU uploaded (a software decoder's) into
// BT.2020 PQ in place, its planes I420 with 10 bits in the low bits of 16
// (`i420`) or P010 (`p010`), with dovi.wgsl. One invocation per chroma
// sample, with its four luma samples.

@group(0) @binding(0) var luma_in: texture_2d<f32>;
// U, or UV for P010.
@group(0) @binding(1) var chroma_in: texture_2d<f32>;
@group(0) @binding(2) var v_in: texture_2d<f32>;
@group(0) @binding(3) var luma_out: texture_storage_2d<r16unorm, write>;
@group(0) @binding(5) var uv_out: texture_storage_2d<rg16unorm, write>;
@group(0) @binding(6) var u_out: texture_storage_2d<r16unorm, write>;
@group(0) @binding(7) var v_out: texture_storage_2d<r16unorm, write>;

// A sample as read, times this, is code / 1023.
const LOW10: f32 = 65535.0 / 1023.0;
const HIGH10: f32 = 65535.0 / 65472.0;

// The block of chroma sample `c`, its luma read as `scale` says.
fn block(c: vec2<u32>, uv: vec2<f32>, scale: f32) -> DoviBlock {
    let size = textureDimensions(luma_in);
    var ys: vec4<f32>;
    var valid: vec4<bool>;
    for (var i = 0u; i < 4u; i++) {
        let p = c * 2u + vec2<u32>(i % 2u, i / 2u);
        valid[i] = all(p < size);
        ys[i] = textureLoad(luma_in, vec2<i32>(min(p, size - 1u)), 0).r * scale;
    }
    return dovi_block(ys, valid, uv);
}

fn store_luma(c: vec2<u32>, b: DoviBlock, scale: f32) {
    let size = textureDimensions(luma_in);
    for (var i = 0u; i < 4u; i++) {
        let p = c * 2u + vec2<u32>(i % 2u, i / 2u);
        if (all(p < size)) {
            textureStore(luma_out, p, vec4<f32>(b.y[i] / scale, 0.0, 0.0, 1.0));
        }
    }
}

@compute @workgroup_size(8, 8)
fn i420(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = id.xy;
    if (any(c >= textureDimensions(chroma_in))) {
        return;
    }
    let u = textureLoad(chroma_in, vec2<i32>(c), 0).r;
    let v = textureLoad(v_in, vec2<i32>(c), 0).r;
    let b = block(c, vec2<f32>(u, v) * LOW10, LOW10);
    store_luma(c, b, LOW10);
    textureStore(u_out, c, vec4<f32>(b.uv.x / LOW10, 0.0, 0.0, 1.0));
    textureStore(v_out, c, vec4<f32>(b.uv.y / LOW10, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(8, 8)
fn p010(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = id.xy;
    if (any(c >= textureDimensions(chroma_in))) {
        return;
    }
    let uv = textureLoad(chroma_in, vec2<i32>(c), 0).rg;
    let b = block(c, uv * HIGH10, HIGH10);
    store_luma(c, b, HIGH10);
    textureStore(uv_out, c, vec4<f32>(b.uv / HIGH10, 0.0, 1.0));
}
