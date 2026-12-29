// Per-pixel VR video projection.
//
// Every fragment builds its view ray from the eye's inverse view-projection,
// maps the ray to a video coordinate for the active projection, picks the
// eye's half of a stereo frame, converts YUV to RGB, applies HDR tone mapping
// and picture adjustments, lays styled subtitles over a flat picture, and
// writes linear colour to an sRGB target.

struct Params {
    inv_view_proj: array<mat4x4<f32>, 2>,
    // Rotation applied to rays in the room frame before projection
    // (inverse of the video's yaw/pitch/roll correction).
    correction: mat4x4<f32>,
    // World -> the room frame the video was centred in (inverse of the
    // recentering anchor's rotation).
    anchor_inv: mat4x4<f32>,
    // World -> screen-local transform for flat screens.
    screen_inv: mat4x4<f32>,
    // x: projection kind (0 flat, 1 equirect, 2 fisheye, 3 eac)
    // y: stereo (0 mono, 1 sbs, 2 tb), z: swap eyes, w: plane layout (0 I420, 1 NV12/P010)
    mode: vec4<u32>,
    // x: h_fov, y: v_fov (radians), z: zoom, w: ipd offset (radians)
    proj: vec4<f32>,
    // x: lens k1, y: lens k2, z: vertical align, w: rotation align (radians)
    lens: vec4<f32>,
    // Fisheye: xy the image circle's diameter in eye-image units
    circle: vec4<f32>,
    // Fisheye: each image circle's centre offset in eye-image units, the
    // left or top image's in xy, the other's in zw
    centres: vec4<f32>,
    // x: screen width, y: screen height, z: curvature arc (radians), w: has video
    screen: vec4<f32>,
    // YUV -> RGB: rgb = m * (yuv * scale - offset)
    yuv_r: vec4<f32>,
    yuv_g: vec4<f32>,
    yuv_b: vec4<f32>,
    // xyz: offsets, w: sample scale (10-bit-in-16 = 65535/1023)
    yuv_offset: vec4<f32>,
    // x brightness, y contrast, z saturation, w gamma
    picture: vec4<f32>,
    // x sharpen, y transfer (0 sdr, 1 pq, 2 hlg), z wide gamut, w background alpha
    extra: vec4<f32>,
    // x width, y height, z 1/width, w 1/height (luma texels)
    tex_size: vec4<f32>,
    // Premultiplied; alpha 0 lets passthrough show through.
    bg_color: vec4<f32>,
    // Chroma key: x, y the key colour's Cb, Cr; z similarity; w smoothness
    key: vec4<f32>,
    // x spill, y on, z alpha-packed mask scale (0 off), w its second layer on
    key2: vec4<f32>,
    // xyz: the viewer's offset (height, forward) in the room frame, metres,
    // for spherical video; w: radius of the sphere it is drawn on when offset
    viewer: vec4<f32>,
    // x: clockwise quarter turns that show the frame upright; y: 1 in a
    // cinema; z: 1 shows both eyes one picture, a 3D video in 2D
    display: vec4<u32>,
    // The tone curve, as PQ codes: x the brightest the picture gets, an HDR
    // scene's peak or SDR's white with `light` on it; y the screen's white
    hdr: vec4<f32>,
    // A Q10C picture's overlapping bands (planes_tp10.wgsl), luma then
    // chroma: x first-row step, y rows, z the plane's rows, w count
    tp10: vec4<f32>,
    tp10_uv: vec4<f32>,
    // Comfort focus (src/focus.rs): x, y the aim's angles about the cameras'
    // baseline, as fs_focus lays its lattice out; z the eyes' turn apart
    // about the head's up, which fs_focus leaves out; w the distance in
    // focus, metres (0: none)
    focus: vec4<f32>,
    // Each eye's offset from its camera, in the video's frame, for
    // re-projecting at the distance in focus
    eyes: array<vec4<f32>, 2>,
    // Each eye's turn apart about the head's up, as a quaternion
    relief: array<vec4<f32>, 2>,
    // xy: the picture's share of the screen's width and height; black fills
    // the rest (a cinema's screen); zw: in a cinema, the depth each eye draws
    // it at, so the room in front of the screen hides it
    fill: vec4<f32>,
    // Screen glow (src/glow.rs): x its brightness beside the edge, as a share
    // of the edge's light; y how far it reaches, metres; z, w the black bars
    // found at the sides and at the top and bottom, shares of the picture
    glow: vec4<f32>,
    // The picture's edge colours clockwise from its top left corner, each a
    // u32 of 8-bit square roots of linear red, green and blue (`glow_colour`):
    // GLOW_ZONES softened a little, as the light is beside the screen; then
    // spread further over their neighbours as it is halfway out, half as
    // many; then as at the edge of its reach, a quarter as many. Spread light
    // holds little detail. On the Frame, with the glow on, 10-bit 4K video
    // took 1.6 ms more GPU time a frame with 192 vec4s here, about 1 ms with
    // 112, and 0.6 ms packed like this
    glow_colours: array<vec4<u32>, 28>,
    // A flat picture's black bars cropped off (src/crop.rs): x off the left
    // and right, y off the top and bottom, shares of each eye's picture.
    crop: vec4<f32>,
    // Styled subtitles over a flat picture (`subtitles`): where, as shares of
    // each eye's upright picture, left, top, right and bottom; 0 for none.
    overlay: vec4<f32>,
    // The aurora (`surround`): x 1 when it shows; y the floor's height,
    // metres; z how bright it is, a share of lit; w how far the platform it
    // makes reaches, metres, 0 with no floor
    env: vec4<f32>,
    // Where the floor is centred (x, z), and the cosine and sine of its turn
    env_frame: vec4<f32>,
    // Where the eyes look, a world direction (x, y, z); w 1 while foveated
    // rendering (src/foveation.rs) shades blocks of pixels away from there
    fovea: vec4<f32>,
    // The angles from the gaze, radians, past which it shades 2x2 pixels
    // (x), then 4x4 (y)
    fovea_zones: vec4<f32>,
    // Exposure, Warmth and Tint (src/params.rs): xyz what they multiply
    // linear red, green and blue by, w the largest of the three
    light: vec4<f32>,
    // Edge trim: x, y how far in the edge of what the key and the mask keep
    // is pulled, and z, w a pixel's size, all shares of each eye's picture
    trim: vec4<f32>,
    // 3D from a 2D picture (src/depth3d.rs): x how much of `shifts` applies,
    // 0 none; y which shifts they are, to tell them apart
    depth3d: vec4<f32>,
};

struct PushConstants {
    eye: u32,
};

// The video planes and `luma_read` / `chroma_read` come from planes.wgsl, or
// planes_tp10.wgsl for the pipeline sampling Q10C in place (build.rs).
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var samp: sampler;
// Styled subtitles, premultiplied sRGB, past every pipeline's video planes.
@group(0) @binding(14) var subtitles: texture_2d<f32>;
// The aurora's panorama (src/sky.rs), past the subtitles.
@group(0) @binding(15) var sky: texture_2d<f32>;
// How far along the row each eye reads a flat 2D picture shown in 3D, a share
// of its width: the left eye's in red, the right one's in green.
@group(0) @binding(16) var shifts: texture_2d<f32>;
var<immediate> pc: PushConstants;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    // One triangle covering the screen.
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var o: VsOut;
    o.pos = vec4<f32>(xy, select(params.fill.z, params.fill.w, pc.eye == 1u), 1.0);
    o.ndc = xy;
    return o;
}

const PI: f32 = 3.14159265358979;
const INVALID: vec2<f32> = vec2<f32>(-1.0, -1.0);
// On the screen, beside or above the picture.
const BAR: vec2<f32> = vec2<f32>(-2.0, -2.0);
// Pixels a flat picture's edge fades over, so its outline doesn't step and
// crawl as the head moves.
const EDGE_PIXELS: f32 = 1.5;

fn rot_y(a: f32) -> mat3x3<f32> {
    let c = cos(a); let s = sin(a);
    return mat3x3<f32>(vec3<f32>(c, 0.0, -s), vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(s, 0.0, c));
}
fn rot_x(a: f32) -> mat3x3<f32> {
    let c = cos(a); let s = sin(a);
    return mat3x3<f32>(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, c, s), vec3<f32>(0.0, -s, c));
}
fn rot_z(a: f32) -> mat3x3<f32> {
    let c = cos(a); let s = sin(a);
    return mat3x3<f32>(vec3<f32>(c, s, 0.0), vec3<f32>(-s, c, 0.0), vec3<f32>(0.0, 0.0, 1.0));
}
// `v` turned by the unit quaternion `q` (xyz, w).
fn quat_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

// Angle-preserving zoom: scales the angle from the forward axis.
fn zoom_dir(d: vec3<f32>, zoom: f32) -> vec3<f32> {
    if (abs(zoom - 1.0) < 1e-4) { return d; }
    let theta = acos(clamp(-d.z, -1.0, 1.0));
    let r = length(d.xy);
    if (r < 1e-6) { return d; }
    let t2 = min(theta / zoom, PI);
    let phi = d.xy / r;
    return vec3<f32>(phi * sin(t2), -cos(t2));
}

// The direction from the sphere's centre to where a ray from `p` (inside a
// sphere of radius `r`) along `d` meets it: seen from off the centre, near
// parts of the picture grow and slide against far ones. Both eyes use the
// same `p`, so the video's own stereo depth is kept.
fn off_centre(d: vec3<f32>, p: vec3<f32>, r: f32) -> vec3<f32> {
    if (dot(p, p) < 1e-8) { return d; }
    let q = p * min(1.0, 0.95 * r / length(p));
    let b = dot(q, d);
    let t = -b + sqrt(b * b - dot(q, q) + r * r);
    return normalize(q + t * d);
}

// Ray (forward = -Z, right = +X, up = +Y) to normalised video coordinates
// (0..1, origin top-left) for spherical projections.
fn equirect_uv(d: vec3<f32>, h_fov: f32, v_fov: f32) -> vec2<f32> {
    let lon = atan2(d.x, -d.z);
    let lat = asin(clamp(d.y, -1.0, 1.0));
    var u = 0.5 + lon / h_fov;
    let v = 0.5 - lat / v_fov;
    if (h_fov >= 2.0 * PI - 1e-3) {
        u = fract(u);
    } else if (u < 0.0 || u > 1.0) {
        return INVALID;
    }
    if (v < 0.0 || v > 1.0) { return INVALID; }
    return vec2<f32>(u, v);
}

fn fisheye_uv(d: vec3<f32>, fov: f32, k1: f32, k2: f32, size: vec2<f32>, centre: vec2<f32>) -> vec2<f32> {
    let theta = acos(clamp(-d.z, -1.0, 1.0));
    var r = theta / fov; // 0.5 at the edge of the image circle
    if (r > 0.5) { return INVALID; }
    let r2 = r * r * 4.0;
    r = r * (1.0 + k1 * r2 + k2 * r2 * r2);
    let len = length(d.xy);
    var dir = vec2<f32>(0.0, 0.0);
    if (len > 1e-6) { dir = d.xy / len; }
    let uv = centre + vec2<f32>(dir.x, -dir.y) * r * size;
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) { return INVALID; }
    return uv;
}

// YouTube equi-angular cubemap, 3x2 layout as FFmpeg's v360 "eac" output:
// top row left|front|right, bottom row down|back|up, bottom faces rotated.
fn eac_face_uv(a: f32, b: f32) -> vec2<f32> {
    // Equi-angular warp of cube-face coordinates in [-1, 1].
    return vec2<f32>(atan(a) * 4.0 / PI, atan(b) * 4.0 / PI) * 0.5 + 0.5;
}

fn eac_uv(d: vec3<f32>, h_fov: f32) -> vec2<f32> {
    let ax = abs(d.x); let ay = abs(d.y); let az = abs(d.z);
    var face: i32;
    var a: f32; var b: f32; // face-local: a right, b down
    if (az >= ax && az >= ay) {
        if (d.z < 0.0) { face = 1; a = d.x / az; b = -d.y / az; }      // front
        else { face = 4; a = -d.x / az; b = -d.y / az; }               // back
    } else if (ax >= ay) {
        if (d.x > 0.0) { face = 2; a = d.z / ax; b = -d.y / ax; }      // right
        else { face = 0; a = -d.z / ax; b = -d.y / ax; }               // left
    } else {
        if (d.y > 0.0) { face = 5; a = d.x / ay; b = d.z / ay; }       // up
        else { face = 3; a = d.x / ay; b = -d.z / ay; }                // down
    }
    var f = eac_face_uv(a, b);
    var col: f32; var row: f32;
    switch face {
        case 0: { col = 0.0; row = 0.0; }
        case 1: { col = 1.0; row = 0.0; }
        case 2: { col = 2.0; row = 0.0; }
        // Orientations verified against FFmpeg's v360 EAC output
        // (tests/projections.rs): down and up are anti-transposed, back is
        // rotated 90 degrees.
        case 3: { col = 0.0; row = 1.0; f = vec2<f32>(1.0 - f.y, 1.0 - f.x); }
        case 4: { col = 1.0; row = 1.0; f = vec2<f32>(1.0 - f.y, f.x); }
        default: { col = 2.0; row = 1.0; f = vec2<f32>(1.0 - f.y, 1.0 - f.x); }
    }
    let uv = vec2<f32>((col + f.x) / 3.0, (row + f.y) / 2.0);
    if (h_fov < 2.0 * PI - 1e-3) {
        // EAC 180: only the front half of the layout is stored (columns
        // mapped onto the full width).
        if (d.z > 0.0) { return INVALID; }
    }
    return uv;
}

// Where the ray meets the flat screen: xy where in the frame (or INVALID,
// BAR), z how far the picture's nearest edge is from it, as an angle seen
// from the eye.
fn flat_uv(origin: vec3<f32>, d: vec3<f32>) -> vec3<f32> {
    let o = (params.screen_inv * vec4<f32>(origin, 1.0)).xyz;
    let dir = normalize((params.screen_inv * vec4<f32>(d, 0.0)).xyz);
    let w = params.screen.x; let h = params.screen.y; let arc = params.screen.z;
    var p: vec3<f32>;
    var u: f32;
    var t: f32;
    if (arc < 1e-3) {
        if (dir.z >= -1e-6) { return vec3<f32>(INVALID, 0.0); }
        t = -o.z / dir.z;
        if (t <= 0.0) { return vec3<f32>(INVALID, 0.0); }
        p = o + t * dir;
        u = p.x / w + 0.5;
    } else {
        // Concave cylinder of radius R centred at (0, 0, R), screen centre at origin.
        let r = w / arc;
        let oc = vec2<f32>(o.x, o.z - r);
        let dd = vec2<f32>(dir.x, dir.z);
        let qa = dot(dd, dd);
        let qb = 2.0 * dot(oc, dd);
        let qc = dot(oc, oc) - r * r;
        let disc = qb * qb - 4.0 * qa * qc;
        if (disc < 0.0) { return vec3<f32>(INVALID, 0.0); }
        t = (-qb + sqrt(disc)) / (2.0 * qa);
        if (t <= 0.0) { return vec3<f32>(INVALID, 0.0); }
        p = o + t * dir;
        let phi = atan2(p.x, r - p.z);
        u = 0.5 + phi * r / w;
    }
    let v = 0.5 - p.y / h;
    if (u < 0.0 || u > 1.0 || v < 0.0 || v > 1.0) { return vec3<f32>(INVALID, 0.0); }
    let picture = (vec2<f32>(u, v) - 0.5) / params.fill.xy + 0.5;
    if (any(picture < vec2<f32>(0.0)) || any(picture > vec2<f32>(1.0))) { return vec3<f32>(BAR, 0.0); }
    let edge = min(picture, 1.0 - picture) * vec2<f32>(w, h) * params.fill.xy;
    return vec3<f32>(params.crop.xy + picture * (1.0 - 2.0 * params.crop.xy), min(edge.x, edge.y) / t);
}

// Where the ray meets the flat screen's surface, which runs on past its
// edges, for screen glow: xy across the screen from 0 to 1 (beyond that,
// off it), z 1 where the ray meets it at all and 0 where it doesn't. It
// repeats `flat_uv`'s sums rather than sharing them: with `flat_uv` built
// on it, 10-bit flat video took about a quarter more GPU time on the Frame.
fn flat_surface(origin: vec3<f32>, d: vec3<f32>) -> vec3<f32> {
    let o = (params.screen_inv * vec4<f32>(origin, 1.0)).xyz;
    let dir = normalize((params.screen_inv * vec4<f32>(d, 0.0)).xyz);
    let w = params.screen.x; let h = params.screen.y; let arc = params.screen.z;
    var p: vec3<f32>;
    var u: f32;
    if (arc < 1e-3) {
        if (dir.z >= -1e-6) { return vec3<f32>(0.0); }
        let t = -o.z / dir.z;
        if (t <= 0.0) { return vec3<f32>(0.0); }
        p = o + t * dir;
        u = p.x / w + 0.5;
    } else {
        // Concave cylinder of radius R centred at (0, 0, R), screen centre at origin.
        let r = w / arc;
        let oc = vec2<f32>(o.x, o.z - r);
        let dd = vec2<f32>(dir.x, dir.z);
        let qa = dot(dd, dd);
        let qb = 2.0 * dot(oc, dd);
        let qc = dot(oc, oc) - r * r;
        let disc = qb * qb - 4.0 * qa * qc;
        if (disc < 0.0) { return vec3<f32>(0.0); }
        let t = (-qb + sqrt(disc)) / (2.0 * qa);
        if (t <= 0.0) { return vec3<f32>(0.0); }
        p = o + t * dir;
        let phi = atan2(p.x, r - p.z);
        u = 0.5 + phi * r / w;
    }
    return vec3<f32>(u, 0.5 - p.y / h, 1.0);
}

// Which of a 3D frame's two pictures `eye` is shown: 0 the left or top one.
fn picture_slot(eye: u32) -> u32 {
    return select(eye, 0u, params.display.z != 0u) ^ params.mode.z;
}

fn to_eye_rect(uv: vec2<f32>, eye: u32) -> vec2<f32> {
    let slot = f32(picture_slot(eye));
    switch params.mode.y {
        case 1u: { return vec2<f32>(uv.x * 0.5 + slot * 0.5, uv.y); }
        case 2u: { return vec2<f32>(uv.x, uv.y * 0.5 + slot * 0.5); }
        default: { return uv; }
    }
}

// Where a point of the upright picture is in the stored frame.
fn stored_uv(uv: vec2<f32>) -> vec2<f32> {
    switch params.display.x {
        case 1u: { return vec2<f32>(uv.y, 1.0 - uv.x); }
        case 2u: { return 1.0 - uv; }
        case 3u: { return vec2<f32>(1.0 - uv.y, uv.x); }
        default: { return uv; }
    }
}

// Where `eye` sees the spherical video along `dir`, a ray in the room frame
// the video was centred in: the projection's coordinates, or INVALID. In
// that frame, so per-eye stereo corrections stay the eyes' own; then the
// picture's rotation. `comfort` is the eye passes' view with comfort focus;
// fs_focus and the eye passes without it read the video as filmed. Callers
// pass it as a constant, so each pipeline compiles only its own case.
fn video_uv(dir: vec3<f32>, eye: u32, comfort: bool) -> vec2<f32> {
    let s = select(-0.5, 0.5, eye == 1u);
    var d = rot_y(params.proj.w * s) * dir;
    // Comfort focus eases along the eyes' baseline, whichever way the head is.
    if (comfort) {
        d = quat_rotate(params.relief[eye], d);
    }
    d = rot_x(params.lens.z * s) * d;
    d = rot_z(params.lens.w * s) * d;
    d = normalize((params.correction * vec4<f32>(d, 0.0)).xyz);
    // Comfort focus: the ray starts at this eye's offset from its camera
    // (params.eyes) and meets a sphere of radius focus.w round the camera;
    // the hit is looked up from the camera. Points at that radius line up
    // for any head pose, and zero offsets leave the picture unchanged.
    if (comfort) {
        d = off_centre(d, params.eyes[eye].xyz, params.focus.w);
    }
    d = off_centre(d, (params.correction * vec4<f32>(params.viewer.xyz, 0.0)).xyz,
                   params.viewer.w);
    d = zoom_dir(d, params.proj.z);
    let kind = params.mode.x;
    if (kind == 1u) {
        return equirect_uv(d, params.proj.x, params.proj.y);
    }
    if (kind == 2u) {
        // The centres belong to the images, so they follow a swap.
        let slot = select(0u, picture_slot(eye), params.mode.y != 0u);
        let centre = 0.5 + select(params.centres.xy, params.centres.zw, slot == 1u);
        return fisheye_uv(d, params.proj.x, params.lens.x, params.lens.y, params.circle.xy, centre);
    }
    return eac_uv(d, params.proj.x);
}

// BT.2390's EETF on PQ code `e`, for a source peaking at PQ `src` and a
// display peaking at PQ `dst`: unchanged below the knee, a Hermite spline
// above it.
fn eetf(e: f32, src: f32, dst: f32) -> f32 {
    if (src <= dst) { return e; }
    let e1 = e / src;
    let max_lum = dst / src;
    let ks = max(1.5 * max_lum - 0.5, 0.0);
    if (e1 < ks) { return e; }
    let t = (min(e1, 1.0) - ks) / (1.0 - ks);
    let t2 = t * t;
    let t3 = t2 * t;
    let p = (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks)
        + (-2.0 * t3 + 3.0 * t2) * max_lum;
    return p * src;
}

// Nits, tone mapped through the brightest channel so hue is kept; 1.0 is
// the screen's white.
fn tone_map(c: vec3<f32>) -> vec3<f32> {
    let m = max3(c);
    if (m <= 0.0) { return vec3<f32>(0.0); }
    let mapped = pq_eotf1(eetf(pq_oetf1(m), params.hdr.x, params.hdr.y));
    return c * (mapped / (m * 203.0));
}

// The ACES reference gamut compression, sized for BT.2020 in BT.709 (see
// src/hdr.rs): each channel's distance below the brightest one is
// compressed past 0.8, bringing the most saturated BT.2020 colours to
// BT.709's edge and leaving most colours alone.
const GAMUT_THRESHOLD: f32 = 0.8;
const GAMUT_LIMIT: vec3<f32> = vec3<f32>(1.60, 1.09, 1.12);
const GAMUT_POWER: f32 = 1.2;

fn compress_distance(d: f32, limit: f32) -> f32 {
    if (d < GAMUT_THRESHOLD) { return d; }
    let s = (limit - GAMUT_THRESHOLD)
        / pow(pow((1.0 - GAMUT_THRESHOLD) / (limit - GAMUT_THRESHOLD), -GAMUT_POWER) - 1.0, 1.0 / GAMUT_POWER);
    let x = (d - GAMUT_THRESHOLD) / s;
    return GAMUT_THRESHOLD + s * x / pow(1.0 + pow(x, GAMUT_POWER), 1.0 / GAMUT_POWER);
}

fn gamut_compress(c: vec3<f32>) -> vec3<f32> {
    let ach = max3(c);
    if (ach <= 0.0) { return vec3<f32>(0.0); }
    let d = (ach - c) / ach;
    let cd = vec3<f32>(
        compress_distance(d.r, GAMUT_LIMIT.r),
        compress_distance(d.g, GAMUT_LIMIT.g),
        compress_distance(d.b, GAMUT_LIMIT.b));
    return ach - cd * ach;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// How far a colour's chroma is from the key's, past Similarity.
fn from_key(rgb: vec3<f32>) -> f32 {
    let cbcr = vec2<f32>(dot(rgb, vec3<f32>(-0.1146, -0.3854, 0.5)), dot(rgb, vec3<f32>(0.5, -0.4542, -0.0458)));
    return distance(cbcr, params.key.xy) - params.key.z;
}

fn key_keeps(d: f32) -> f32 {
    return pow(clamp(d / max(params.key.w, 1e-4), 0.0, 1.0), 1.5);
}

// Alpha-packed passthrough video (`_alpha` names): each eye's mask, scaled
// down, sits in the red channel outside the fisheye circles, centred on the
// frame's top middle for the left half and on its corner for the right half,
// wrapping round the frame's edges.
fn mask_keeps(uv: vec2<f32>, eye: u32) -> f32 {
    let slot = f32(picture_slot(eye));
    let k = params.key2.z;
    let m = fract(vec2<f32>((1.0 - slot) * 0.5 + (uv.x - 0.5) * k * 0.5, (uv.y - 0.5) * k));
    let mask = sample_yuv(stored_uv(m));
    var kept = mask.r;
    // The second layer is blue. Counting only what is clearly more than green
    // leaves the soft edges of a red or grey mask as they are, and closes the
    // seam between the layers, where both are half as strong.
    if (params.key2.w > 0.5) {
        kept += clamp((mask.b - mask.g - 0.2) / 0.6, 0.0, 1.0);
    }
    return clamp((kept - 0.08) / 0.84, 0.0, 1.0);
}

// Edge trim: the least the key and the mask keep at eight points round `uv`,
// inside this eye's picture. Near the cut-out's edge some are past it.
fn least_kept_round(uv: vec2<f32>, eye: u32) -> f32 {
    let inside = params.crop.xy + params.trim.zw;
    var toward = vec2<f32>(1.0, 0.0);
    var d = 8.0;
    var kept = 1.0;
    for (var i = 0; i < 8; i++) {
        let at = clamp(uv + toward * params.trim.xy, inside, 1.0 - inside);
        if (params.key2.y > 0.5) {
            // The key goes by chroma alone, which brightness has no part in.
            d = min(d, from_key(yuv_to_rgb(0.0, chroma_read(stored_uv(to_eye_rect(at, eye))))));
        }
        if (params.key2.z > 0.0) {
            kept = min(kept, mask_keeps(at, eye));
        }
        // An eighth of a turn.
        toward = vec2<f32>(toward.x - toward.y, toward.x + toward.y) * 0.70710678;
    }
    return min(key_keeps(d), kept);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return shade(in, false, false, false);
}

// The eye passes for a flat picture with anti-shimmer.
@fragment
fn fs_main_anti_shimmer(in: VsOut) -> @location(0) vec4<f32> {
    return shade(in, true, false, false);
}

// The eye passes with comfort focus (src/focus.rs).
@fragment
fn fs_main_comfort(in: VsOut) -> @location(0) vec4<f32> {
    return shade(in, false, true, false);
}

// The eye passes with screen glow round a flat screen (src/glow.rs).
@fragment
fn fs_main_glow(in: VsOut) -> @location(0) vec4<f32> {
    return shade(in, false, false, true);
}

// The same with anti-shimmer.
@fragment
fn fs_main_glow_anti_shimmer(in: VsOut) -> @location(0) vec4<f32> {
    return shade(in, true, false, true);
}

// `anti_shimmer`, `comfort` and `glow` are constants in each caller, so each
// pipeline compiles only its own case. Anti-shimmer is only for a flat picture.
fn shade(in: VsOut, anti_shimmer: bool, comfort: bool, glow: bool) -> vec4<f32> {
    let eye = pc.eye;
    let flat = anti_shimmer || params.mode.x == 0u;
    let near = params.inv_view_proj[eye] * vec4<f32>(in.ndc, 0.0, 1.0);
    let far = params.inv_view_proj[eye] * vec4<f32>(in.ndc, 1.0, 1.0);
    let origin = near.xyz / near.w;
    let world_dir = normalize(far.xyz / far.w - origin);
    // The pixel's angle, taken while every pixel is on the same path, as
    // derivatives need: across what is shaded as one, a block of pixels
    // where foveated rendering coarsens it; and across one pixel, which
    // doesn't jump where the blocks change size.
    let pixel = max(length(dpdx(world_dir)), length(dpdy(world_dir)));
    let one_pixel = max(
        length(dpdx(world_dir)) / max(abs(dpdx(in.pos.x)), 1.0),
        length(dpdy(world_dir)) / max(abs(dpdy(in.pos.y)), 1.0),
    );

    if (params.screen.w < 0.5) {
        return surround(origin, world_dir, one_pixel, pixel);
    }

    var uv: vec2<f32>;
    // How much of the pixel the picture covers: less within EDGE_PIXELS of
    // its edge on a flat screen.
    var cover = 1.0;
    // How far a flat picture's place in the stored frame moves to the next
    // pixel right and down.
    var right = vec2<f32>(0.0);
    var down = vec2<f32>(0.0);
    if (flat) {
        let hit = flat_uv(origin, world_dir);
        uv = hit.xy;
        if (anti_shimmer) {
            let at = stored_uv(to_eye_rect(uv, eye));
            right = dpdx(at);
            down = dpdy(at);
        }
        cover = clamp(hit.z / (pixel * EDGE_PIXELS), 0.0, 1.0);
        if (glow && uv.x == INVALID.x) {
            let s = flat_surface(origin, world_dir);
            if (s.z > 0.0) {
                return glow_round(s.xy, surround(origin, world_dir, one_pixel, pixel));
            }
        }
    } else {
        let dir = (params.anchor_inv * vec4<f32>(world_dir, 0.0)).xyz;
        uv = video_uv(dir, eye, comfort);
    }
    if (uv.x < -1.5) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    if (uv.x < 0.0) {
        return surround(origin, world_dir, one_pixel, pixel);
    }
    var at = uv;
    if (flat && params.depth3d.x > 0.0) {
        at.x = in_depth(uv, eye);
    }
    let tuv = stored_uv(to_eye_rect(at, eye));
    // The most of the video's pixels this one averages either way.
    var span = 1.0;
    var rgb: vec3<f32>;
    if (anti_shimmer) {
        let spans = vec2<f32>(length(right * params.tex_size.xy), length(down * params.tex_size.xy));
        span = max(max(spans.x, spans.y), 1.0);
        rgb = averaged_yuv(tuv, right, down, spans, eye);
    } else {
        rgb = sample_yuv(tuv);
    }

    // Chroma key (as OBS does it): pixels whose chroma is near the key
    // colour's turn see-through, with a soft edge, and the key colour's
    // fringe is desaturated out of what stays.
    var alpha = 1.0;
    if (params.key2.y > 0.5) {
        let c = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let d = from_key(c);
        alpha = key_keeps(d);
        let spill = pow(clamp(d / max(params.key2.x, 1e-4), 0.0, 1.0), 1.5);
        rgb = mix(vec3<f32>(dot(c, vec3<f32>(0.2126, 0.7152, 0.0722))), rgb, spill);
    }

    if (params.key2.z > 0.0) {
        alpha *= mask_keeps(uv, eye);
    }
    if (params.trim.x > 0.0 && alpha > 0.0) {
        alpha = min(alpha, least_kept_round(uv, eye));
    }

    // Sharpen: unsharp mask on luma, fading with anti-shimmer as the picture
    // shrinks, where the detail it lifts is finer than a pixel and would sparkle.
    if (params.extra.x > 0.0) {
        let dx = vec2<f32>(params.tex_size.z, 0.0);
        let dy = vec2<f32>(0.0, params.tex_size.w);
        let yc = luma_at(tuv);
        let blur = (luma_at(tuv + dx) + luma_at(tuv - dx) + luma_at(tuv + dy) + luma_at(tuv - dy)) * 0.25;
        rgb += vec3<f32>((yc - blur) * params.extra.x * 2.0 / (span * span));
    }

    let col = dithered(shown(rgb), in.pos.xy);
    // Over the (premultiplied) background: keyed-out pixels show it.
    var out = vec4<f32>(col * alpha + params.bg_color.rgb * (1.0 - alpha), alpha + params.bg_color.a * (1.0 - alpha));
    if (flat && params.overlay.z > params.overlay.x) {
        out = over_subtitles(out, uv);
    }
    if (cover >= 1.0) {
        return out;
    }
    // The edge fades into what is round the picture: black in a cinema,
    // whose own screen must not show through, else the background or its
    // glow.
    var around = surround(origin, world_dir, one_pixel, pixel);
    if (params.display.y != 0u) {
        around = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    } else if (glow) {
        around = glow_round(flat_surface(origin, world_dir).xy, around);
    }
    return mix(around, out, cover);
}

// Where across a 2D picture `eye` reads the point `uv` of it in 3D.
fn in_depth(uv: vec2<f32>, eye: u32) -> f32 {
    let by = textureSampleLevel(shifts, samp, uv, 0.0).rg;
    let x = uv.x + select(by.x, by.y, eye == 1u) * params.depth3d.x;
    return clamp(x, params.crop.x, 1.0 - params.crop.x);
}

fn yuv_to_rgb(y: f32, c: vec2<f32>) -> vec3<f32> {
    let yuv = vec3<f32>(y, c) * params.yuv_offset.w - params.yuv_offset.xyz;
    return vec3<f32>(dot(params.yuv_r.xyz, yuv), dot(params.yuv_g.xyz, yuv), dot(params.yuv_b.xyz, yuv));
}

fn sample_yuv(uv: vec2<f32>) -> vec3<f32> {
    return yuv_to_rgb(luma_read(uv), chroma_read(uv));
}

fn luma_at(uv: vec2<f32>) -> f32 {
    return luma_read(uv) * params.yuv_offset.w;
}

// A span this many texels long crosses the picture's edge.
const SPAN_MAX: f32 = 32.0;

// The video at `tuv` in the stored frame, averaged over the pixel, whose
// neighbours are `right` and `down` away and `span` texels apart. A 4K film on
// the usual screen puts nearly two of its pixels under each of an eye's, and
// a cinema's back row four. One read shows a point of them, which moves with
// the head, so fine detail would sparkle. Averaged any wider than the pixel,
// thin lines would pulse, counted twice where two pixels overlap.
fn averaged_yuv(tuv: vec2<f32>, right: vec2<f32>, down: vec2<f32>, span: vec2<f32>, eye: u32) -> vec3<f32> {
    if (max(span.x, span.y) <= 1.0 || max(span.x, span.y) > SPAN_MAX) {
        return sample_yuv(tuv);
    }
    let more = span > vec2<f32>(FEW_READS);
    let apart = read_step(span, select(vec2<f32>(2.0), vec2<f32>(4.0), more));
    let dx = right * apart.x;
    let dy = down * apart.y;
    // Kept inside this eye's picture, off the other eye's and the black bars
    // cropped away.
    let a = stored_uv(to_eye_rect(params.crop.xy, eye));
    let b = stored_uv(to_eye_rect(1.0 - params.crop.xy, eye));
    let reach = 0.5 * (abs(right) + abs(down) + params.tex_size.zw);
    let middle = clamp(tuv, min(a, b) + reach, max(a, b) - reach);
    var y: f32;
    if (any(more)) {
        let gx = select(vec2<f32>(0.0), dx, more.x);
        let gy = select(vec2<f32>(0.0), dy, more.y);
        y = 0.25 * (luma_four(middle - gx - gy, dx * 0.5, dy * 0.5) + luma_four(middle + gx - gy, dx * 0.5, dy * 0.5)
            + luma_four(middle - gx + gy, dx * 0.5, dy * 0.5) + luma_four(middle + gx + gy, dx * 0.5, dy * 0.5));
    } else {
        y = luma_four(middle, dx * 0.5, dy * 0.5);
    }
    // Chroma has half the resolution, so half the span.
    if (max(span.x, span.y) <= 2.0) {
        return yuv_to_rgb(y, chroma_read(middle));
    }
    let apart_c = 0.5 * min(read_step(span * 0.5, vec2<f32>(2.0)), vec2<f32>(0.5));
    return yuv_to_rgb(y, chroma_four(middle, right * apart_c.x, down * apart_c.y));
}

// The widest span, in texels, two reads each way average: farther apart, a
// line one texel wide would slip between them. A wider one takes four.
const FEW_READS: f32 = 2.5;

// How far apart, in pixels, the `n` reads each way that average a pixel
// spanning `span` texels are. A bilinear read already blends about a texel, so
// they spread over the rest, as variances add.
fn read_step(span: vec2<f32>, n: vec2<f32>) -> vec2<f32> {
    let rest = max(span * span - 1.0, vec2<f32>(0.0));
    return sqrt(rest / (n * n - 1.0)) / max(span, vec2<f32>(1e-6));
}

// Four reads round `uv`, `dx` and `dy` either side of it, averaged.
fn four(t: texture_2d<f32>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec2<f32> {
    return 0.25 * (textureSampleLevel(t, samp, uv - dx - dy, 0.0).rg + textureSampleLevel(t, samp, uv + dx - dy, 0.0).rg
        + textureSampleLevel(t, samp, uv - dx + dy, 0.0).rg + textureSampleLevel(t, samp, uv + dx + dy, 0.0).rg);
}

// `c`, linear, nudged by up to half a step of the eye picture's 8 bits, in a
// pattern too fine to see (interleaved gradient noise), so a dark gradient
// doesn't show its steps as bands. A colour on a step, as black is, stays
// put.
fn dithered(c: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {
    let n = fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
    // How much light a step is there: sRGB's slope, near enough in the dark,
    // where bands show, and less than it in bright parts.
    let level = max(vec3<f32>(1.0 / 12.92), 1.38 * sqrt(c)) / 255.0;
    // Black is left alone: some GPUs round up to the first step early.
    return select(max(c + (n - 0.5) * level, vec3<f32>(0.0)), c, c <= vec3<f32>(0.0));
}

// What is round a flat screen (and the menus) where nothing else is drawn:
// the background colour, or the aurora (src/sky.rs) in a starry sky all
// round. With a floor, you stand on a tiled platform at the play space's
// floor, floating in that sky, which shows the eyes how far away the screen
// is; past its edge the aurora goes on down below the horizon. `pixel` is
// the angle one pixel spans, `block` the angle what is shaded as one spans
// (see `shade`).
fn surround(origin: vec3<f32>, world_dir: vec3<f32>, pixel: f32, block: f32) -> vec4<f32> {
    if (params.env.x < 0.5) {
        return params.bg_color;
    }
    let dir = normalize(env_turn(world_dir));
    // Dimmed as a cinema's house lights while a video plays.
    let light = params.env.z;
    let shaded = pixel * fovea_block(world_dir);
    var covered = 0.0;
    var ground = vec3<f32>(0.0);
    if (params.env.w > 0.0 && dir.y < 0.0) {
        // The eye from the platform's middle, up from it.
        let o = env_turn(origin - vec3<f32>(params.env_frame.x, params.env.y, params.env_frame.y));
        let t = -o.y / dir.y;
        let at = o + dir * t;
        // How much of a pixel the platform covers: at its rim, which runs
        // across the way you look, it blends into the sky over a pixel's
        // span rather than stepping.
        let rim = (params.env.w - length(at.xz)) / floor_footprint(dir, t, shaded);
        covered = clamp(rim + 0.5, 0.0, 1.0);
        if (covered >= 1.0) {
            return vec4<f32>(floor_at(at, dir, t, shaded) * light, 1.0);
        }
        if (covered > 0.0) {
            ground = floor_at(at, dir, t, shaded);
        }
    }
    let sky = sky_at(dir) + stars(dir, pixel, max(block, shaded));
    return vec4<f32>(mix(sky, ground, covered) * light, 1.0);
}

// Away from the gaze, foveated rendering shades blocks of pixels as one, and
// detail finer than a block turns to squares that crawl as the head moves.
// How many pixels a side to draw detail for along `world_dir`, rising
// smoothly to each block size (1 round the gaze, then 2, then 4) over the
// 5° before it begins, so detail changes nowhere at once.
fn fovea_block(world_dir: vec3<f32>) -> f32 {
    if (params.fovea.w < 0.5) {
        return 1.0;
    }
    let a = acos(clamp(dot(normalize(world_dir), params.fovea.xyz), -1.0, 1.0));
    let inner = params.fovea_zones.x;
    let outer = params.fovea_zones.y;
    let ramp = radians(5.0);
    return 1.0 + smoothstep(inner - ramp, inner, a) + 2.0 * smoothstep(outer - ramp, outer, a);
}

// A world direction or offset in the surroundings' own frame: turned to
// face where you faced at the last recenter.
fn env_turn(v: vec3<f32>) -> vec3<f32> {
    let c = params.env_frame.z;
    let s = params.env_frame.w;
    return vec3<f32>(c * v.x - s * v.z, v.y, s * v.x + c * v.z);
}

// The aurora's panorama seen along `dir`, a unit direction in the
// surroundings' frame.
fn sky_at(d: vec3<f32>) -> vec3<f32> {
    let u = atan2(d.x, -d.z) / (2.0 * PI) + 0.5;
    let v = acos(clamp(d.y, -1.0, 1.0)) / PI;
    return textureSampleLevel(sky, samp, vec2<f32>(u, v), 0.0).rgb;
}

// The platform at `p` (from its middle, in the surroundings' frame), seen
// along `dir` from `t` metres: plain dark tiles with thin seams, evenly lit,
// the aurora being far off. The seams fade where a pixel (as shaded, see
// `fovea_blocks`) spans too much of them to show without shimmering.
fn floor_at(p: vec3<f32>, dir: vec3<f32>, t: f32, pixel: f32) -> vec3<f32> {
    // Metres of floor a pixel spans here: across the way you look, and
    // further along it, stretched as the floor is seen more edge on.
    let across = t * pixel;
    let footprint = floor_footprint(dir, t, pixel);
    // How far it spans along each way the seams are measured.
    let level = length(dir.xz);
    let heading = select(vec2<f32>(1.0, 0.0), dir.xz / level, level > 1e-4);
    let spans = sqrt(heading * heading * footprint * footprint
        + heading.yx * heading.yx * across * across);
    let tile = 1.5;
    let to_seam = (vec2<f32>(0.5) - abs(fract(p.xz / tile) - 0.5)) * tile;
    // A seam drawn as much as it covers of each pixel: far off, where it
    // is thinner than a pixel, it goes faint rather than flickering as the
    // head moves.
    let cover = line_cover(to_seam, 0.012, spans);
    let seam = max(cover.x, cover.y);
    let face = 0.09 * (1.0 - 0.75 * seam);
    return face * vec3<f32>(0.06, 0.18, 0.24) + vec3<f32>(0.004, 0.005, 0.008);
}

// Metres of floor a pixel `pixel` radians across spans along the way you
// look, `t` metres away along `dir`.
fn floor_footprint(dir: vec3<f32>, t: f32, pixel: f32) -> f32 {
    return t * pixel / max(clamp(-dir.y, 0.0, 1.0), 0.05);
}

// How much of a pixel `span` metres wide, its middle `d` metres from the
// middle of a line `half` metres either side of it, the line covers; for
// two lines at once.
fn line_cover(d: vec2<f32>, half: f32, span: vec2<f32>) -> vec2<f32> {
    let lo = max(d - span * 0.5, vec2<f32>(-half));
    let hi = min(d + span * 0.5, vec2<f32>(half));
    return max(hi - lo, vec2<f32>(0.0)) / max(span, vec2<f32>(1e-6));
}

// Styled subtitles laid over `c`, the linear colour at `uv` in the picture.
fn over_subtitles(c: vec4<f32>, uv: vec2<f32>) -> vec4<f32> {
    let at = (uv - params.overlay.xy) / (params.overlay.zw - params.overlay.xy);
    if (any(at < vec2<f32>(0.0)) || any(at > vec2<f32>(1.0))) { return c; }
    let s = textureSampleLevel(subtitles, samp, at, 0.0);
    if (s.a <= 0.0) { return c; }
    let rgb = srgb_to_linear(s.rgb / s.a) * s.a;
    return vec4<f32>(rgb + c.rgb * (1.0 - s.a), s.a + c.a * (1.0 - s.a));
}

// The video's colour `rgb` as the screen shows it, linear.
fn shown(rgb: vec3<f32>) -> vec3<f32> {
    // HDR: to BT.709 nits, into its gamut, then the tone curve, which also
    // keeps every channel within the screen's white.
    var lin: vec3<f32>;
    let transfer = u32(params.extra.y + 0.5);
    let wide = params.extra.z > 0.5;
    if (transfer == 1u || transfer == 2u) {
        var nits = hdr_nits(rgb, transfer, wide);
        if (wide) { nits = gamut_compress(nits); }
        lin = tone_map(nits * params.light.rgb);
    } else {
        lin = srgb_to_linear(rgb);
        if (wide) {
            lin = gamut_compress(bt2020_to_709(lin));
            lin = lin / max(max3(lin), 1.0);
        }
        lin *= params.light.rgb;
        // Lit past the screen's white, it takes HDR's tone curve, so the
        // bright parts keep their detail and hue.
        if (params.light.w > 1.0) { lin = tone_map(lin * 203.0); }
    }

    // Picture adjustments, applied in a perceptual (gamma) space.
    var g = pow(max(lin, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    g = (g - 0.5) * params.picture.y + 0.5 + params.picture.x;
    let luma = dot(g, vec3<f32>(0.2126, 0.7152, 0.0722));
    g = mix(vec3<f32>(luma), g, params.picture.z);
    g = pow(max(g, vec3<f32>(0.0)), vec3<f32>(1.0 / max(params.picture.w, 0.05)));
    return srgb_to_linear(clamp(g, vec3<f32>(0.0), vec3<f32>(1.0)));
}

// Screen glow (src/glow.rs), laid out as an LED strip behind a television
// is for HyperHDR: GLOW_ACROSS colours along the top and the bottom and
// GLOW_DOWN down each side, going round the picture clockwise from its top
// left corner.
const GLOW_ACROSS: u32 = 20u;
const GLOW_DOWN: u32 = 12u;
const GLOW_ZONES: u32 = 64u;
// The deepest bar the black border search looks for, a share of the picture.
const GLOW_BAR_MAX: f32 = 0.25;

// The background `bg` at `uv`, off the flat screen on its surface: lit by
// the picture's edge colours where the edge is nearest, mixing with its
// neighbours' further out as the light spreads, and fading out over
// params.glow.y metres.
fn glow_round(uv: vec2<f32>, bg: vec4<f32>) -> vec4<f32> {
    let edge = clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let off = length((uv - edge) * params.screen.xy);
    let reach = max(params.glow.y, 1e-4);
    let fade = 1.0 - smoothstep(0.0, reach, off);
    let across = f32(GLOW_ACROSS);
    let down = f32(GLOW_DOWN);
    // How far round the edge `edge` is, in zones.
    var pos: f32;
    if (edge.y <= 0.0) {
        pos = edge.x * across;
    } else if (edge.x >= 1.0) {
        pos = across + edge.y * down;
    } else if (edge.y >= 1.0) {
        pos = across + down + (1.0 - edge.x) * across;
    } else {
        pos = 2.0 * across + down + (1.0 - edge.y) * down;
    }
    // Between the colours as measured, at the edge, and as spread at the
    // edge of the reach.
    let out = clamp(off / reach, 0.0, 1.0) * 2.0;
    let level = u32(min(floor(out), 1.0));
    let light = mix(glow_line(level, pos), glow_line(level + 1u, pos), out - f32(level));
    return vec4<f32>(min(bg.rgb + light * (params.glow.x * fade), vec3<f32>(bg.a)), bg.a);
}

// The colour `pos` zones round the edge in `level` of params.glow_colours,
// whose colours each cover 2^level zones: between the two either side of
// it, each at its middle. The colours come softened over their neighbours
// (src/glow.rs), so the light changes gently from one to the next.
fn glow_line(level: u32, pos: f32) -> vec3<f32> {
    let count = GLOW_ZONES >> level;
    let base = 2u * (GLOW_ZONES - count);
    let at = pos / f32(1u << level) - 0.5;
    let i = floor(at);
    let a = u32(i + f32(count)) & (count - 1u);
    let b = (a + 1u) & (count - 1u);
    return mix(glow_colour(base + a), glow_colour(base + b), at - i);
}

// Colour `n` of params.glow_colours, linear.
fn glow_colour(n: u32) -> vec3<f32> {
    let c = unpack4x8unorm(params.glow_colours[n / 4u][n % 4u]).rgb;
    return c * c;
}

// Where in zone `zone`'s strip a sample goes: `along` (0 to 1) along the
// edge, `inset` in from it, in the picture's coordinates.
fn glow_zone_point(zone: u32, along: f32, inset: f32) -> vec2<f32> {
    let a = f32(GLOW_ACROSS);
    let d = f32(GLOW_DOWN);
    let z = f32(zone);
    if (zone < GLOW_ACROSS) {
        return vec2<f32>((z + along) / a, inset);
    }
    if (zone < GLOW_ACROSS + GLOW_DOWN) {
        return vec2<f32>(1.0 - inset, (z - a + along) / d);
    }
    if (zone < 2u * GLOW_ACROSS + GLOW_DOWN) {
        return vec2<f32>(1.0 - (z - a - d + along) / a, 1.0 - inset);
    }
    return vec2<f32>(inset, 1.0 - (z - 2.0 * a - d + along) / d);
}

// Whether the row or column `depth` in from `side` (top, bottom, left,
// right) has a sample brighter than 5%, HyperHDR's black border threshold.
fn glow_lit(side: u32, depth: f32) -> bool {
    for (var j = 0u; j < 8u; j++) {
        let along = (f32(j) + 0.5) / 8.0;
        var uv: vec2<f32>;
        switch side {
            case 0u: { uv = vec2<f32>(along, depth); }
            case 1u: { uv = vec2<f32>(along, 1.0 - depth); }
            case 2u: { uv = vec2<f32>(depth, along); }
            default: { uv = vec2<f32>(1.0 - depth, along); }
        }
        if (max3(sample_yuv(stored_uv(to_eye_rect(uv, 0u)))) > 0.05) {
            return true;
        }
    }
    return false;
}

// How deep the black bar is along `side`, a share of the picture: rows or
// columns in from that edge until one is lit, up to GLOW_BAR_MAX, then back
// in eighths of a step to the first lit one, so a crop (src/crop.rs) leaves
// no line of the bar.
fn glow_bar(side: u32) -> f32 {
    let step = GLOW_BAR_MAX / 50.0;
    for (var i = 0u; i < 50u; i++) {
        let depth = (f32(i) + 0.5) * step;
        if (glow_lit(side, depth)) {
            var edge = depth;
            for (var k = 1u; k <= 8u; k++) {
                let d = depth - f32(k) * step / 8.0;
                if (d < 0.0 || !glow_lit(side, d)) {
                    break;
                }
                edge = d;
            }
            return edge;
        }
    }
    return GLOW_BAR_MAX;
}

// Film light's parts of a cinema's screen (src/film.rs).
const FILM_ACROSS: u32 = 3u;
const FILM_DOWN: u32 = 2u;

// The square root of the mean colour of `part` of the screen, black where the
// picture doesn't reach: 16 x 12 samples of each eye of a 3D video.
fn film_part(part: u32) -> vec3<f32> {
    let corner = vec2<f32>(f32(part % FILM_ACROSS), f32(part / FILM_ACROSS));
    let parts = vec2<f32>(f32(FILM_ACROSS), f32(FILM_DOWN));
    let eyes = select(1u, 2u, params.mode.y != 0u);
    var sum = vec3<f32>(0.0);
    for (var j = 0u; j < 12u; j++) {
        for (var i = 0u; i < 16u; i++) {
            let at = (corner + (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(16.0, 12.0)) / parts;
            let picture = (at - 0.5) / params.fill.xy + 0.5;
            if (any(picture < vec2<f32>(0.0)) || any(picture > vec2<f32>(1.0))) {
                continue;
            }
            let uv = params.crop.xy + picture * (1.0 - 2.0 * params.crop.xy);
            for (var e = 0u; e < eyes; e++) {
                sum += shown(sample_yuv(stored_uv(to_eye_rect(uv, e))));
            }
        }
    }
    return sqrt(sum / f32(192u * eyes));
}

// Screen glow's measurements, drawn with the eye passes' bindings into a
// (GLOW_ZONES + 4 + 6) x 1 target. First each zone's colour as the eye passes
// show it, linear: the mean of 6 x 4 samples over its strip from 1% to 10%
// in from the edge, inside the black bars found before (params.glow.zw), of
// both eyes of a 3D video. Then the bars now, top, bottom, left and right,
// in red as shares of GLOW_BAR_MAX, and in a cinema film light's parts.
@fragment
fn fs_glow_colours(in: VsOut) -> @location(0) vec4<f32> {
    let texel = u32(in.pos.x);
    if (texel >= GLOW_ZONES + 4u) {
        if (params.display.y == 0u) {
            return vec4<f32>(0.0, 0.0, 0.0, 1.0);
        }
        return vec4<f32>(film_part(texel - GLOW_ZONES - 4u), 1.0);
    }
    if (texel >= GLOW_ZONES) {
        return vec4<f32>(glow_bar(texel - GLOW_ZONES) / GLOW_BAR_MAX, 0.0, 0.0, 1.0);
    }
    let bars = params.glow.zw;
    let eyes = select(1u, 2u, params.mode.y != 0u);
    var sum = vec3<f32>(0.0);
    for (var j = 0u; j < 6u; j++) {
        for (var i = 0u; i < 4u; i++) {
            let at = glow_zone_point(texel, (f32(j) + 0.5) / 6.0, 0.01 + f32(i) * 0.03);
            let uv = bars + at * (1.0 - 2.0 * bars);
            for (var e = 0u; e < eyes; e++) {
                sum += shown(sample_yuv(stored_uv(to_eye_rect(uv, e))));
            }
        }
    }
    return vec4<f32>(sum / f32(24u * eyes), 1.0);
}

// What the depth model sees (src/depth3d.rs): the whole picture as the eye
// passes show it, gamma coded, each pixel the mean of the 4 x 4 samples over it.
@fragment
fn fs_depth_input(in: VsOut) -> @location(0) vec4<f32> {
    let pixel = vec2<f32>(dpdx(in.ndc.x), dpdy(in.ndc.y)) * 0.5;
    let middle = in.ndc * 0.5 + 0.5;
    var sum = vec3<f32>(0.0);
    for (var j = 0u; j < 4u; j++) {
        for (var i = 0u; i < 4u; i++) {
            let off = (vec2<f32>(f32(i), f32(j)) - 1.5) * 0.25 * pixel;
            sum += sample_yuv(stored_uv(middle + off));
        }
    }
    let c = shown(sum / 16.0);
    return vec4<f32>(pow(c, vec3<f32>(1.0 / 2.2)), 1.0);
}

// Comfort focus's samples (src/focus.rs, matched by focus.wgsl), drawn into a
// small float target with the eye passes' own bindings, so any frame they
// can read is measured too. For each patch of a 3 x 3 cluster round the aim,
// a strip of each eye's luma on a lattice of angles about the cameras'
// baseline FOCUS_STEP apart (`lattice`): along a row, a disparity is a
// shift by its own angle, wherever the aim is. Each sample is the mean of
// 2 x 2 taps over its cell, a box filter so the comparison sees the same
// detail in both pictures. Rows: patch
// after patch, FOCUS_ROWS each; columns: the left eye's strip, then the
// right's, FOCUS_COLS each. A sample off the picture is -1.
const FOCUS_STEP: f32 = 0.0035;
const FOCUS_COLS: u32 = 117u;
const FOCUS_ROWS: u32 = 19u;
// The lattice column each strip starts at: its shifts reach these.
const FOCUS_LEFT0: i32 = -12;
const FOCUS_RIGHT0: i32 = -103;
const FOCUS_GRID_X: f32 = 0.06;
const FOCUS_GRID_Y: f32 = 0.05;

// A lattice direction in the video's own frame, where its cameras sit on
// the x axis, turned back by its Position corrections into the frame
// `video_uv` takes. A point and the two cameras span a plane through that
// axis: `tilt` is the plane's turn about it (0 straight ahead, up
// positive) and `along` the angle within the plane from straight ahead
// towards +x. Both cameras see a point at the same tilt, so each row is
// the line both pictures show it on, and they differ only along it, by
// the angle the cameras' baseline spans at the point
// (`focus::nearness`).
fn lattice(along: f32, tilt: f32) -> vec3<f32> {
    let v = vec3<f32>(sin(along), cos(along) * sin(tilt), -cos(along) * cos(tilt));
    let c = params.correction;
    return transpose(mat3x3<f32>(c[0].xyz, c[1].xyz, c[2].xyz)) * v;
}

@fragment
fn fs_focus(in: VsOut) -> @location(0) vec4<f32> {
    let px = vec2<u32>(in.pos.xy);
    let eye = px.x / FOCUS_COLS;
    let cell = px.y / FOCUS_ROWS;
    if (eye > 1u || cell > 8u) {
        return vec4<f32>(-1.0, 0.0, 0.0, 0.0);
    }
    let col = i32(px.x % FOCUS_COLS) + select(FOCUS_LEFT0, FOCUS_RIGHT0, eye == 1u);
    let row = i32(px.y % FOCUS_ROWS) - i32(FOCUS_ROWS / 2u);
    // Row 0 of the cluster is on top.
    let along = params.focus.x + (f32(cell % 3u) - 1.0) * FOCUS_GRID_X + f32(col) * FOCUS_STEP;
    let tilt = params.focus.y + (1.0 - f32(cell / 3u)) * FOCUS_GRID_Y - f32(row) * FOCUS_STEP;
    var sum = 0.0;
    for (var t = 0u; t < 4u; t++) {
        let o = (vec2<f32>(f32(t % 2u), f32(t / 2u)) - 0.5) * (0.5 * FOCUS_STEP);
        let uv = video_uv(lattice(along + o.x, tilt - o.y), eye, false);
        if (uv.x < 0.0) {
            return vec4<f32>(-1.0, 0.0, 0.0, 0.0);
        }
        sum += luma_at(stored_uv(to_eye_rect(uv, eye)));
    }
    return vec4<f32>(0.25 * sum, 0.0, 0.0, 0.0);
}
