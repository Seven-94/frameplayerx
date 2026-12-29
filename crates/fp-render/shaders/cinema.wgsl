// A cinema room's meshes with their textures, darkened as the house lights go
// down.

struct PushConstants {
    view_proj_model: mat4x4<f32>,
    lights: f32,
    // What bends with the screen bends round a circle this curved, 1 over
    // its radius, centred on the seats' side of the screen's centre.
    curvature: f32,
    screen_x: f32,
    // How much of the dimmed light stays on with the lights down, 0 to 1.
    lights_down: f32,
    // The screen's centre (height, depth) and its width and height, room
    // metres.
    screen: vec4<f32>,
    // How much of the room's light stays with the lights down, before
    // lights_down.
    dimmed: f32,
    // How much more of it does low down by the screen, for the screen's light;
    // 0 with film light, which has its own.
    spill: f32,
    // Film light (src/film.rs): each part of the screen's colour, `film_colour`
    // says how. All 0 without it.
    film: array<u32, 6>,
};

@group(0) @binding(0) var samp: sampler;
// Its light and, as the square root of its brightness, the surfaces' own colour.
@group(0) @binding(1) var atlas: texture_2d<f32>;
// Tiling patterns about mid-grey, one a channel (cinema_mesh::Vertex).
@group(1) @binding(0) var tiling: sampler;
@group(1) @binding(1) var detail: texture_2d<f32>;
var<immediate> pc: PushConstants;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    // The atlas's coordinates, then the detail texture's.
    @location(0) uv: vec4<f32>,
    // The film's light on it in its own colour, but for how bright that is,
    // then the exposure of its baked light.
    @location(1) shade: vec4<f32>,
    // The pattern, then bit 6 for plain white.
    @location(2) @interpolate(flat) pattern: u32,
    // Where it is, room metres: only the sky's, seen from the seat at the
    // origin.
    @location(3) at: vec3<f32>,
    // How strongly the pattern shows.
    @location(4) strength: f32,
};

// How much of a white screen's light reaches a corner, from a byte of
// film.bin: a power of two, 24 steps to a doubling, 255 being all of it.
fn film_share(b: u32) -> f32 {
    return select(exp2((f32(b) - 255.0) / 24.0), 0.0, b == 0u);
}

// A colour of up to 24 (src/film.rs: MOST), packed as its square roots in 10 bits each.
fn film_colour(c: u32) -> vec3<f32> {
    let v = vec3<f32>((vec3<u32>(c) >> vec3<u32>(0u, 10u, 20u)) & vec3<u32>(1023u)) / 1023.0;
    return 24.0 * v * v;
}

// A surface's own colour, however bright it is, from its red and its blue
// against its brightness.
fn own_colour(red: u32, blue: u32) -> vec3<f32> {
    let r = f32(red) / 51.0;
    let b = f32(blue) / 51.0;
    return vec3<f32>(r, max(1.0 - 0.2126 * r - 0.0722 * b, 0.0) / 0.7152, b);
}

// `packed` is cinema_mesh::Vertex's flags, strength, tile and lamp; `film_a` and
// `film_b` its film light; `place` is where this copy of the mesh stands, room
// metres, and its turn about the vertical, and `place_film` the film's light on
// it, a colour, or all ones for what each part of the screen lights.
@vertex
fn vs_main(
    @location(0) local: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) packed: vec4<u32>,
    @location(3) place: vec4<f32>,
    @location(4) film_a: vec4<u32>,
    @location(5) film_b: vec4<u32>,
    @location(6) place_film: u32,
) -> VsOut {
    let c = cos(place.w);
    let s = sin(place.w);
    var pos = vec3<f32>(c * local.x + s * local.z, local.y, c * local.z - s * local.x) + place.xyz;
    let flags = packed.x;
    let k = pc.curvature;
    if ((flags & 128u) != 0u && k > 1e-5) {
        // Along the screen stays along the curve; nearer the seats, nearer
        // its centre.
        let r = 1.0 / k;
        let a = (pos.x - pc.screen_x) * k;
        let d = r - (pos.z - pc.screen.y);
        pos.x = pc.screen_x + d * sin(a);
        pos.z = pc.screen.y + r - d * cos(a);
    }
    var out: VsOut;
    out.pos = pc.view_proj_model * vec4<f32>(pos, 1.0);
    out.at = pos;
    // The pattern lies across the axis the face mostly faces, in the mesh's
    // own metres.
    let axis = (flags >> 3u) & 3u;
    let across = select(select(local.xy, local.xz, axis == 1u), local.yz, axis == 0u);
    out.uv = vec4<f32>(uv, across * (100.0 / max(f32(packed.z), 1.0)));
    out.pattern = ((flags >> 1u) & 3u) | (flags & 64u);
    // With the lights down, the screen's light still reaches what is low and
    // near it. Step lights and the exit signs at the back stay lit; lights by
    // the screen go out. All of it keeps only lights_down of that.
    let sc = pc.screen;
    let spill = (1.0 - smoothstep(sc.x - 0.39 * sc.w, sc.x + 0.53 * sc.w, pos.y))
        * (1.0 - smoothstep(sc.y + 0.18 * sc.z, sc.y + 1.43 * sc.z, pos.z));
    let glow = f32(flags & 1u) * mix(pc.lights_down, 1.0, pc.lights);
    let dimmed = pc.lights_down * (1.0 - f32(packed.w) / 255.0) * select(pc.dimmed + pc.spill * spill, 0.0, (flags & 32u) != 0u);
    let exposure = max(mix(dimmed, 0.95, pc.lights), 0.95 * glow);
    var film = film_share(film_a.x) * film_colour(place_film);
    if (place_film == 0xffffffffu) {
        film = film_share(film_b.x) * film_colour(pc.film[4])
            + film_share(film_b.y) * film_colour(pc.film[5]);
        for (var i = 0u; i < 4u; i++) {
            film += film_share(film_a[i]) * film_colour(pc.film[i]);
        }
    }
    out.shade = vec4<f32>(film * own_colour(film_b.z, film_b.w), exposure);
    out.strength = f32(packed.y) / 255.0;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Lettering is finer than the atlas's texels, so it is white by its shape.
    let base = select(textureSample(atlas, samp, in.uv.xy), vec4<f32>(1.0),
        (in.pattern & 64u) != 0u);
    let patterns = textureSample(detail, tiling, in.uv.zw) - vec4<f32>(0.5);
    let pick = select(vec4<f32>(0.0), vec4<f32>(1.0),
        vec4<u32>(0u, 1u, 2u, 3u) == vec4<u32>(in.pattern & 3u));
    let grain = max(1.0 + 2.0 * in.strength * dot(patterns, pick), 0.0);
    return vec4<f32>(grain * (base.rgb * in.shade.w + base.a * base.a * in.shade.rgb), 1.0);
}

// The open sky over a room: dark blue, paler at the horizon, with the
// aurora's stars. Its texture is what stands against it far off: red, how
// much of the sky shows (trees being dark), and green, lights among them.
@fragment
fn fs_sky(in: VsOut) -> @location(0) vec4<f32> {
    let d = normalize(in.at);
    let step = max(abs(dpdx(d)), abs(dpdy(d)));
    // Where foveated rendering shades a block of pixels as one, a block's.
    let block = max(length(step), 1e-5);
    let far = textureSample(atlas, samp, in.uv.xy).rgb;
    let rise = clamp(d.y, 0.0, 1.0);
    let sky = mix(vec3<f32>(0.0110, 0.0135, 0.0250), vec3<f32>(0.0007, 0.0010, 0.0028),
        smoothstep(0.0, 0.70, pow(rise, 0.65)));
    // Twice the aurora's, the same sky turned a little: far from a town
    // there are more. None low down, where the trees are and the air is
    // thick.
    let turned = vec3<f32>(0.8 * d.x + 0.6 * d.z, d.y, 0.8 * d.z - 0.6 * d.x);
    let pixel = min(block, 0.0006);
    let star = 1.5 * (stars(d, pixel, block) + stars(turned, pixel, block))
        * smoothstep(0.12, 0.32, d.y);
    let c = ((sky + star) * far.r + vec3<f32>(1.0, 0.72, 0.42) * far.g) * in.shade.w;
    // So dark a gradient has only a few steps in 8 bits: grain as fine as a
    // step keeps them from showing as bands. Black is left alone: some GPUs
    // round up to the first step early.
    let grain = fract(52.9829189 * fract(dot(in.pos.xy, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
    let one = max(vec3<f32>(0.0003035), 0.0089 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(0.583)));
    return vec4<f32>(select(max(c + grain * one, vec3<f32>(0.0)), vec3<f32>(0.0), c <= vec3<f32>(0.0)), 1.0);
}
