// Creative looks: translation of cpu/creative.rs (itself a port of creative.ts).
//
// A light buffer is three planes (red, green, blue) one after another in `planes`, described by
// one PlaneInfo: light_downsample fills them, the `blur` passes of filters.wgsl blur each.

const HALATION_COLOR: vec3<f32> = vec3<f32>(1.0, 0.35, 0.12);
const FLARE_COLOR: vec3<f32> = vec3<f32>(1.0, 0.92, 0.8);
const TILT_RAMP: f32 = 0.25;

// The part of a linear pixel that a light buffer spreads. spread: 0 highlights above the glow
// threshold, 1 bright areas (halation), 2 everything.
fn spread_source(lin: vec3<f32>, spread: u32) -> vec3<f32> {
    if (spread == 2u) { return lin; }
    let l = luma(lin);
    let threshold = params.creative_extra.z;
    var k: f32;
    if (spread == 0u) { k = smoothstep(threshold * 0.8, threshold * 1.25 + 0.01, l); } else { k = smoothstep(0.45, 0.9, l); }
    return lin * k;
}

// Light buffer, step 1: the spread part of each pixel (linear light), averaged over blocks of
// pass_args.mode.x pixels; pass_args.mode.y is the spread. Writes the three planes from
// pass_args.plane.y on (see the downsample passes in filters.wgsl).
@compute @workgroup_size(16, 16, 1)
fn light_downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= pass_args.region.z || id.y >= pass_args.region.w) { return; }
    let block = pass_args.region.xy + id.xy;
    let b = block_bounds(block);
    var sum = vec3<f32>(0.0);
    for (var y = b.y; y < b.w; y++) {
        for (var x = b.x; x < b.z; x++) {
            let e = img_in[image_index(vec2<u32>(x, y))].rgb;
            sum += spread_source(vec3<f32>(decode1(e.r), decode1(e.g), decode1(e.b)), pass_args.mode.y);
        }
    }
    let average = sum / f32((b.z - b.x) * (b.w - b.y));
    let n = pass_args.plane.z * pass_args.plane.w;
    let i = plane_index(block);
    plane_out[i] = average.r;
    plane_out[i + n] = average.g;
    plane_out[i + 2u * n] = average.b;
}

// Bilinear RGB read of a light buffer at image pixel `pixel`.
fn light_at(d: PlaneInfo, pixel: vec2<u32>) -> vec3<f32> {
    let p = vec2<f32>(pixel);
    let n = d.width * d.height;
    var g = d;
    g.offset = d.offset + n;
    var b = d;
    b.offset = d.offset + 2u * n;
    return vec3<f32>(plane_at(d, p.x, p.y), plane_at(g, p.x, p.y), plane_at(b, p.x, p.y));
}

fn creative_stage(input: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    if (params.creative_flags.x == 0u) { return input; }
    let size = vec2<f32>(params.dims.xy);
    let long_side = max(size.x, size.y);
    let pos = vec2<f32>(pixel) + vec2<f32>(0.5);
    let amounts = params.creative_amounts;
    var lin = vec3<f32>(decode1(input.r), decode1(input.g), decode1(input.b));
    if (params.creative_flags.y == 1u) {
        // Sharp → weaker blur over the first half of the ramp, weaker → strongest over the second.
        let half_band = params.creative_extra.w;
        let d = (pos - params.tilt.xy * size) / long_side;
        let w = smoothstep(half_band, half_band + TILT_RAMP, abs(d.x * params.tilt.z + d.y * params.tilt.w));
        let near = light_at(params.tilt_near_plane, pixel);
        let far = light_at(params.tilt_far_plane, pixel);
        if (w < 0.5) { lin = lin + (near - lin) * (2.0 * w); } else { lin = near + (far - near) * (2.0 * w - 1.0); }
    }
    if (amounts.x > 0.0) {
        lin += 2.0 * amounts.x * light_at(params.glow_plane, pixel);
    }
    if (amounts.y > 0.0) {
        lin += 2.0 * amounts.y * luma(light_at(params.halation_plane, pixel)) * HALATION_COLOR;
    }
    if (amounts.z > 0.0) {
        let s = light_at(params.soft_plane, pixel);
        lin += 0.8 * amounts.z * (max(lin, s) - lin);
    }
    let uv = pos / size - vec2<f32>(0.5);
    if (amounts.w > 0.0) {
        // 0 at the far side, rising towards the edge the light comes from; screen blending.
        let e = uv.x * params.light_dirs.x + uv.y * params.light_dirs.y + 0.5;
        let w = amounts.w * smoothstep(0.35, 1.15, e);
        let screened = vec3<f32>(1.0) - (vec3<f32>(1.0) - lin) * (vec3<f32>(1.0) - w * params.leak_color.rgb);
        lin = select(lin, screened, lin < vec3<f32>(1.0));
    }
    let flare = params.creative_extra.x;
    if (flare > 0.0) {
        // A bright core, a wide halo and a thin ring.
        let d = (pos - params.light_dirs.zw * size) / long_side;
        let r2 = d.x * d.x + d.y * d.y;
        let ring = (sqrt(r2) - 0.22) / 0.012;
        let f = 1.6 * exp(-r2 / (2.0 * 0.015 * 0.015)) + 0.35 * exp(-r2 / (2.0 * 0.12 * 0.12)) + 0.12 * exp(-ring * ring);
        lin += flare * f * FLARE_COLOR;
    }
    var out = vec3<f32>(encode1(lin.r), encode1(lin.g), encode1(lin.b));
    let duo = params.creative_extra.y;
    if (duo > 0.0) {
        let t = clamp(luma(out), 0.0, 1.0);
        let k = 3.6 * t * (1.0 - t);
        let tone = vec3<f32>(t) + k * (params.duo_shadow.rgb + (params.duo_highlight.rgb - params.duo_shadow.rgb) * t);
        out += (tone - out) * duo;
    }
    return out;
}
