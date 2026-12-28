// planes.wgsl for a PC, whose decoder's images have columns and rows to spare
// at the right and bottom (build.rs joins it to scene.wgsl instead there).
// Params.tp10 has the picture's share of the planes and, of the picture, the
// middle of luma's last texel; Params.tp10_uv that of chroma's. Reads stop
// there, as they would at the edge of a texture.

@group(0) @binding(2) var plane0: texture_2d<f32>;
@group(0) @binding(3) var plane1: texture_2d<f32>;
@group(0) @binding(4) var plane2: texture_2d<f32>;

fn luma_read(uv: vec2<f32>) -> f32 {
    let at = min(uv, params.tp10.zw) * params.tp10.xy;
    return textureSampleLevel(plane0, samp, at, 0.0).r;
}

fn chroma_read(uv: vec2<f32>) -> vec2<f32> {
    let at = min(uv, params.tp10_uv.xy) * params.tp10.xy;
    if (params.mode.w == 0u) {
        return vec2<f32>(textureSampleLevel(plane1, samp, at, 0.0).r, textureSampleLevel(plane2, samp, at, 0.0).r);
    }
    return textureSampleLevel(plane1, samp, at, 0.0).rg;
}

// The average of four reads round `uv`, `dx` and `dy` either side of it.
fn luma_four(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> f32 {
    return 0.25 * (luma_read(uv - dx - dy) + luma_read(uv + dx - dy) + luma_read(uv - dx + dy) + luma_read(uv + dx + dy));
}

fn chroma_four(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec2<f32> {
    return 0.25 * (chroma_read(uv - dx - dy) + chroma_read(uv + dx - dy) + chroma_read(uv - dx + dy) + chroma_read(uv + dx + dy));
}
