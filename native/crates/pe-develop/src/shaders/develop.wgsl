// GPU version of the develop pipeline: a line-by-line translation of the CPU reference renderer
// in cpu/ (itself a port of cpuRenderer.ts and pixelOps.ts). gpu.rs concatenates this file with
// the other shader files. Keep them in step with cpu/; tests/gpu_matches_cpu.rs fails when they
// drift.
//
// The first pass resamples the source through crop, perspective and lens corrections
// (geometry.wgsl); the other passes read the image of the pass before, at the output size.
//
// Tiled renders (gpu/tiles.rs): the image buffers hold a window of the image (params.window) and
// the first pass reads only the part of the source that window needs (params.src_window).
// Positions in the whole image count wherever the maths uses them (geometry, masks, vignette,
// grain, creative looks), and downsampled planes are cut into blocks counted from the image's
// corner, so a window computes the same values as the whole image. A whole render is one
// window.
//
// Entry points (one compute pipeline each, see pipeline.rs for the pass order):
//   develop_to_image / develop_to_output  per-pixel stages pass_args.mode.x ..= pass_args.mode.y (this file;
//                                         masks stage in masks.wgsl, creative stage in creative.wgsl)
//   noise_reduction                       noise_reduction.wgsl
//   dark_downsample                       dehaze.wgsl
//   luma_downsample, blur                 filters.wgsl
//   light_downsample                      creative.wgsl
//   background_downsample                 background.wgsl

const MAX_POINT_COLORS: u32 = 8u;

struct PointColor {
    // Picked colour: hue (degrees), saturation, value; w: range (0..100).
    pick: vec4<f32>,
    // Hue, saturation and luminance shift (-100..100); w unused.
    shift: vec4<f32>,
};

// Filled by GpuParams in gpu.rs (same layout).
struct Params {
    // Rows of the linear matrix (white balance × exposure × calibration), xyz used.
    lin0: vec4<f32>,
    lin1: vec4<f32>,
    lin2: vec4<f32>,
    // Rows of the working → output space matrix.
    out0: vec4<f32>,
    out1: vec4<f32>,
    out2: vec4<f32>,
    // x: width, y: height (of the output, i.e. the crop), z: 1 when float results are written too.
    dims: vec4<u32>,
    // Geometry, see geometry.wgsl. xy: source width and height; z: 1 when every output pixel
    // maps onto its own source pixel (GeometryParams::is_identity).
    src_dims: vec4<u32>,
    // Crop rectangle in source pixels: xy centre, zw size.
    geo_crop: vec4<f32>,
    // x: cos, y: sin of the straighten angle; z: distortion coefficient; w: lens vignetting.
    geo_lens: vec4<f32>,
    // Rows of the inverse perspective homography, xyz used.
    geo_h0: vec4<f32>,
    geo_h1: vec4<f32>,
    geo_h2: vec4<f32>,
    // x: red, y: blue CA scale; z: half-diagonal of the source; w: 1 when the CA scales are not 1.
    geo_ca: vec4<f32>,
    // x: colour mixer active, y: black & white, z: colour grading active, w: point colour count.
    flags: vec4<u32>,
    // x: saturation, y: vibrance, z: calibration shadow tint.
    color: vec4<f32>,
    // Per colour band (bands 0–3, 4–7): hue shift, saturation and luminance factors, B&W mix.
    hsl_hue: array<vec4<f32>, 2>,
    hsl_sat: array<vec4<f32>, 2>,
    hsl_lum: array<vec4<f32>, 2>,
    bw_mix: array<vec4<f32>, 2>,
    // Colour-grading wheels: xyz tint, w luminance offset.
    grade_shadows: vec4<f32>,
    grade_midtones: vec4<f32>,
    grade_highlights: vec4<f32>,
    grade_global: vec4<f32>,
    // x: pivot, y: width of the tonal ranges.
    grade: vec4<f32>,
    // Vignette: x amount, y midpoint, z roundness, w feather.
    vignette: vec4<f32>,
    // x: vignette highlights, y: grain amount, z: grain size, w: grain roughness.
    finish: vec4<f32>,
    points: array<PointColor, MAX_POINT_COLORS>,
    // Noise reduction: x luma sigma, y colour sigma, z colour spread, w radius.
    nr: vec4<f32>,
    // x: noise reduction luma mix, y: colour mix; z: clarity, w: texture.
    local: vec4<f32>,
    // x: dehaze, y: sharpen amount, z: sharpen detail, w: sharpen masking.
    detail: vec4<f32>,
    // Dehaze atmospheric light (xyz).
    atmosphere: vec4<f32>,
    // Blurred planes in `planes` (unused ones are zero), see filters.wgsl.
    dark_plane: PlaneInfo,
    clarity_plane: PlaneInfo,
    texture_plane: PlaneInfo,
    sharpen_plane: PlaneInfo,
    // Blurred luma of the colour-stage image for masks with Clarity (zero when unused).
    mask_clarity_plane: PlaneInfo,
    // Creative looks (creative.wgsl). x: 1 when any look is on, y: 1 when tilt-shift is on.
    creative_flags: vec4<u32>,
    // Amounts 0..1: x glow, y halation, z soft focus, w light leak.
    creative_amounts: vec4<f32>,
    // x: flare amount, y: duotone amount, z: glow threshold (linear luma), w: half the tilt-shift
    // band (fraction of the long side).
    creative_extra: vec4<f32>,
    // Light leak colour (xyz, linear).
    leak_color: vec4<f32>,
    // xy: direction the light leak comes from, zw: flare centre (fraction of the frame).
    light_dirs: vec4<f32>,
    // Tilt-shift band: xy a point on its centre line (fraction of the frame), zw its unit normal.
    tilt: vec4<f32>,
    // Duotone: chroma of the shadow and highlight hues (xyz, encoded).
    duo_shadow: vec4<f32>,
    duo_highlight: vec4<f32>,
    // Light buffers (three planes each, see creative.wgsl; zero when unused).
    glow_plane: PlaneInfo,
    halation_plane: PlaneInfo,
    soft_plane: PlaneInfo,
    tilt_near_plane: PlaneInfo,
    tilt_far_plane: PlaneInfo,
    // Background replacement (background.wgsl). x: mode (0 keep, 1 remove, 2 colour, 3 blur),
    // y: offset of the subject's AI plane in `planes`, zw: its size.
    background: vec4<u32>,
    // The colour of mode 2 (xyz, linear).
    background_color: vec4<f32>,
    // Background estimates (four planes each, see background.wgsl; zero when unused).
    background_edge_plane: PlaneInfo,
    background_blur_plane: PlaneInfo,
    // The image pixels the image buffers hold (img_in after the first pass, img_out): xy first
    // pixel, zw size.
    window: vec4<u32>,
    // The source pixels img_in holds in the first pass: xy first pixel, zw size.
    src_window: vec4<u32>,
};

// Per-dispatch arguments, filled by PassArgs in gpu.rs.
struct PassArgs {
    // develop: x first stage, y last stage (0 linear, 1 tone, 2 colour, 3 masks, 4 creative,
    // 5 final, 6 background). Downsample: x block factor (light_downsample: y spread), zw the
    // plane's first block. Blur: x kernel radius, y 1 for the vertical direction.
    mode: vec4<u32>,
    // Plane passes: x input offset, y output offset (in floats), z plane width, w plane height.
    plane: vec4<u32>,
    // develop, noise_reduction: the image pixels this dispatch computes (xy first pixel, zw size).
    // Downsample: the blocks it computes (xy first block, zw count).
    region: vec4<u32>,
    // Blur: normalised Gaussian weights for offsets -radius..=radius, four per vector.
    kernel: array<vec4<f32>, 13>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<uniform> pass_args: PassArgs;
// Input image: the linear source (params.src_window) for the first pass, else the encoded result
// of the pass before (params.window).
@group(0) @binding(2) var<storage, read> img_in: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> lut: array<f32>;
// RGBA8 (sRGB-encoded output space), one u32 per pixel of the last pass's region, for display.
@group(0) @binding(4) var<storage, read_write> out_rgba8: array<u32>;
// Optional float results: 7 floats per pixel, encoded working RGB, output RGB, alpha.
@group(0) @binding(5) var<storage, read_write> out_f32: array<f32>;
// Encoded result of a pass that is not the last one. Alpha is 1, except in the image entering
// the background stage: there it carries the subject's coverage (see background.wgsl).
@group(0) @binding(6) var<storage, read_write> img_out: array<vec4<f32>>;
// The planes the stages read: mask planes uploaded from the CPU (brush, AI selections), then the
// blurred planes (dark channel, clarity, texture, mask clarity, light buffers, sharpening,
// background estimates).
@group(0) @binding(7) var<storage, read> planes: array<f32>;
// Plane passes: input and output plane.
@group(0) @binding(8) var<storage, read> plane_in: array<f32>;
@group(0) @binding(9) var<storage, read_write> plane_out: array<f32>;

const LUT_SIZE: u32 = 4096u;
const MASTER_DOMAIN: f32 = 4.0;

fn sample_lut(row: u32, x: f32, domain: f32) -> f32 {
    let pos = clamp(x / domain, 0.0, 1.0) * f32(LUT_SIZE - 1u);
    let i0 = u32(floor(pos));
    let i1 = min(i0 + 1u, LUT_SIZE - 1u);
    let f = pos - f32(i0);
    let base = row * LUT_SIZE;
    return lut[base + i0] + (lut[base + i1] - lut[base + i0]) * f;
}

fn linear_stage(lin: vec3<f32>) -> vec3<f32> {
    let m = vec3<f32>(dot(params.lin0.xyz, lin), dot(params.lin1.xyz, lin), dot(params.lin2.xyz, lin));
    return vec3<f32>(encode1(max(m.r, 0.0)), encode1(max(m.g, 0.0)), encode1(max(m.b, 0.0)));
}

fn tone_stage(input: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    var a = input;
    if (params.detail.x != 0.0) { a = dehaze(a, pixel); }
    let t = vec3<f32>(sample_lut(0u, a.r, MASTER_DOMAIN), sample_lut(0u, a.g, MASTER_DOMAIN), sample_lut(0u, a.b, MASTER_DOMAIN));
    return vec3<f32>(sample_lut(1u, t.r, 1.0), sample_lut(2u, t.g, 1.0), sample_lut(3u, t.b, 1.0));
}

fn to_output(e: vec3<f32>) -> vec3<f32> {
    let l = vec3<f32>(decode1(e.r), decode1(e.g), decode1(e.b));
    let o = vec3<f32>(dot(params.out0.xyz, l), dot(params.out1.xyz, l), dot(params.out2.xyz, l));
    return clamp(vec3<f32>(encode1(o.r), encode1(o.g), encode1(o.b)), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Index in the image buffers of image pixel `pixel`, which lies in params.window.
fn image_index(pixel: vec2<u32>) -> u32 {
    let q = pixel - params.window.xy;
    return q.y * params.window.z + q.x;
}

// Whether this pass runs `stage`.
fn runs(stage: u32) -> bool {
    return pass_args.mode.x <= stage && stage <= pass_args.mode.y;
}

// The stages of this pass on one pixel, in order. The first pass resamples the linear source.
// No loop over a `switch`: Direct3D's FXC compiler fails on switch statements in loops (#23).
fn develop_pixel(pixel: vec2<u32>, i: u32) -> vec3<f32> {
    var c: vec3<f32>;
    if (pass_args.mode.x == 0u) { c = linear_stage(geometry_sample(pixel)); } else { c = img_in[i].rgb; }
    if (runs(1u)) { c = tone_stage(c, pixel); }
    if (runs(2u)) { c = color_stage(c, pixel); }
    if (runs(3u)) { c = masks_stage(c, pixel); }
    if (runs(4u)) { c = creative_stage(c, pixel); }
    if (runs(5u)) { c = final_stage(c, pixel); }
    if (runs(6u)) { c = background_stage(c, pixel); }
    return c;
}

@compute @workgroup_size(16, 16, 1)
fn develop_to_image(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= pass_args.region.z || id.y >= pass_args.region.w) { return; }
    let pixel = pass_args.region.xy + id.xy;
    let i = image_index(pixel);
    img_out[i] = vec4<f32>(develop_pixel(pixel, i), image_alpha(pixel));
}

// The last pass: also converts to the output space. The output buffers hold the region.
@compute @workgroup_size(16, 16, 1)
fn develop_to_output(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= pass_args.region.z || id.y >= pass_args.region.w) { return; }
    let pixel = pass_args.region.xy + id.xy;
    let e = develop_pixel(pixel, image_index(pixel));
    let o = to_output(e);
    let alpha = output_alpha(pixel);
    let q = vec4<u32>(round(vec4<f32>(o, alpha) * 255.0));
    let i = id.y * pass_args.region.z + id.x;
    out_rgba8[i] = q.r | (q.g << 8u) | (q.b << 16u) | (q.a << 24u);
    if (params.dims.z == 1u) {
        let j = i * 7u;
        out_f32[j] = e.r; out_f32[j + 1u] = e.g; out_f32[j + 2u] = e.b;
        out_f32[j + 3u] = o.r; out_f32[j + 4u] = o.g; out_f32[j + 5u] = o.b;
        out_f32[j + 6u] = alpha;
    }
}
