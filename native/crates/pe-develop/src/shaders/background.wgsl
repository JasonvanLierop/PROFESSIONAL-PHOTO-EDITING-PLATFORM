// Background removal and replacement: translation of cpu/background.rs (itself a port of
// background.ts; see background.rs for the method).
//
// A background estimate is four planes (linear RGB × weight, then the weight) one after another
// in `planes`, described by one PlaneInfo: background_downsample fills them, the `blur` passes of
// filters.wgsl blur each.
//
// The stage always starts a pass of its own (its estimates need the whole image before it). The
// pass before it reads the subject's coverage from its AI plane, at the source position of green
// like the masks, and leaves it in the alpha channel of its image: the downsample pass, which
// writes to the planes buffer and so cannot read it, and the stage read it there.

const BACKGROUND_OWN_WEIGHT: f32 = 0.02;
const BACKGROUND_MIN_COVERAGE: f32 = 1e-3;

// Subject coverage at image pixel `pixel` (`subject_coverage`).
fn subject_coverage(pixel: vec2<u32>) -> f32 {
    let uv = source_position(pixel).green / vec2<f32>(params.src_dims.xy);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) { return 0.0; }
    let b = params.background;
    let plane = PlaneInfo(b.y, b.z, b.w, 1u, vec2<u32>(0u), vec2<u32>(0u));
    return plane_sample(plane, uv.x * f32(b.z), uv.y * f32(b.w));
}

// Alpha of the image a develop pass writes: the subject's coverage for the background stage after
// the pass that ends with the final stage (5), else 1.
fn image_alpha(pixel: vec2<u32>) -> f32 {
    if (params.background.x != 0u && runs(5u)) { return subject_coverage(pixel); }
    return 1.0;
}

// The coverage the pass before left in the image this pass reads.
fn coverage_in(pixel: vec2<u32>) -> f32 {
    return img_in[image_index(pixel)].a;
}

// Background estimate, step 1: linear colour × weight and the weight, (1 − coverage)^4, averaged
// over blocks of pass_args.mode.x pixels of the image entering the stage. Writes the four planes
// from pass_args.plane.y on (see the downsample passes in filters.wgsl).
@compute @workgroup_size(16, 16, 1)
fn background_downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= pass_args.region.z || id.y >= pass_args.region.w) { return; }
    let block = pass_args.region.xy + id.xy;
    let b = block_bounds(block);
    var sum = vec4<f32>(0.0);
    for (var y = b.y; y < b.w; y++) {
        for (var x = b.x; x < b.z; x++) {
            let pixel = vec2<u32>(x, y);
            let t = 1.0 - coverage_in(pixel);
            let weight = (t * t) * (t * t);
            let e = img_in[image_index(pixel)].rgb;
            sum += vec4<f32>(vec3<f32>(decode1(e.r), decode1(e.g), decode1(e.b)) * weight, weight);
        }
    }
    let average = sum / f32((b.z - b.x) * (b.w - b.y));
    let n = pass_args.plane.z * pass_args.plane.w;
    let i = plane_index(block);
    plane_out[i] = average.r;
    plane_out[i + n] = average.g;
    plane_out[i + 2u * n] = average.b;
    plane_out[i + 3u * n] = average.a;
}

// Linear colour of a background estimate at image pixel `pixel`, whose own colour is `own`.
fn background_color(d: PlaneInfo, pixel: vec2<u32>, own: vec3<f32>) -> vec3<f32> {
    let p = vec2<f32>(pixel);
    let v = vec4<f32>(plane_at(d, p.x, p.y), plane_at(plane_channel(d, 1u), p.x, p.y), plane_at(plane_channel(d, 2u), p.x, p.y), plane_at(plane_channel(d, 3u), p.x, p.y));
    return (v.rgb + BACKGROUND_OWN_WEIGHT * own) / (v.a + BACKGROUND_OWN_WEIGHT);
}

fn background_stage(input: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    let mode = params.background.x;
    if (mode == 0u) { return input; }
    let a = coverage_in(pixel);
    if (a >= 1.0) { return input; }
    let lin = vec3<f32>(decode1(input.r), decode1(input.g), decode1(input.b));
    let old = background_color(params.background_edge_plane, pixel, lin);
    let subject = min(vec3<f32>(a), max(vec3<f32>(0.0), lin - (1.0 - a) * old));
    if (mode == 1u) {
        if (a < BACKGROUND_MIN_COVERAGE) { return vec3<f32>(0.0); }
        let own = subject / a;
        return vec3<f32>(encode1(own.r), encode1(own.g), encode1(own.b));
    }
    var back = params.background_color.rgb;
    if (mode == 3u) { back = background_color(params.background_blur_plane, pixel, lin); }
    let out = clamp(subject + (1.0 - a) * back, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec3<f32>(encode1(out.r), encode1(out.g), encode1(out.b));
}

// Straight alpha of an output pixel: the coverage where the background is removed, else opaque.
fn output_alpha(pixel: vec2<u32>) -> f32 {
    if (params.background.x != 1u) { return 1.0; }
    return clamp(coverage_in(pixel), 0.0, 1.0);
}
