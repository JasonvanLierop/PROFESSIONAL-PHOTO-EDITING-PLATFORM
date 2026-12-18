// Dehaze: translation of cpu/dehaze.rs (dark channel and the per-pixel transform).

// Dark channel: per-block minimum of min(rgb) / atmosphere in linear light (blurred afterwards).
@compute @workgroup_size(16, 16, 1)
fn dark_downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= pass_args.region.z || id.y >= pass_args.region.w) { return; }
    let block = pass_args.region.xy + id.xy;
    let b = block_bounds(block);
    let a = params.atmosphere.xyz;
    var m = 3.4e38;
    for (var y = b.y; y < b.w; y++) {
        for (var x = b.x; x < b.z; x++) {
            let c = img_in[image_index(vec2<u32>(x, y))].rgb;
            let v = vec3<f32>(decode1(c.r), decode1(c.g), decode1(c.b)) / a;
            m = min(m, min(v.r, min(v.g, v.b)));
        }
    }
    plane_out[plane_index(block)] = clamp(m, 0.0, 1.0);
}

// Dehaze of one encoded pixel (called by the tone stage when the amount is not 0).
fn dehaze(enc: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    let amount = params.detail.x;
    let a = params.atmosphere.xyz;
    let lin = vec3<f32>(decode1(enc.r), decode1(enc.g), decode1(enc.b));
    var out: vec3<f32>;
    if (amount > 0.0) {
        let dark = plane_at(params.dark_plane, f32(pixel.x), f32(pixel.y));
        let t = max(0.15, 1.0 - 0.95 * amount * dark);
        out = (lin - a) / t + a;
    } else {
        out = lin + (a - lin) * (-amount * 0.6);
    }
    out = max(out, vec3<f32>(0.0));
    return vec3<f32>(encode1(out.r), encode1(out.g), encode1(out.b));
}
