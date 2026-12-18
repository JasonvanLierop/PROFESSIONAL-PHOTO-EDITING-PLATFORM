// Noise reduction: translation of cpu/noise_reduction.rs (bilateral filter on luma, edge-stopped
// chroma average), encoded image in, encoded image out. Neighbours are clamped to the window,
// which is the image's edge wherever the window reaches it.

@compute @workgroup_size(16, 16, 1)
fn noise_reduction(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= pass_args.region.z || id.y >= pass_args.region.w) { return; }
    let pixel = pass_args.region.xy + id.xy;
    let first = vec2<i32>(params.window.xy);
    let last = first + vec2<i32>(params.window.zw) - vec2<i32>(1);
    let r = i32(params.nr.w);
    let spatial = 2.0 * pow2(f32(r) * 0.6 + 0.5);
    let color_spatial = 2.0 * pow2(f32(r) * params.nr.z + 0.5);
    let luma_range = 2.0 * params.nr.x * params.nr.x;
    let color_range = 2.0 * params.nr.y * params.nr.y;

    let i = image_index(pixel);
    let c = img_in[i].rgb;
    let yc = luma(c);
    var sum_y = 0.0;
    var weight_y = 0.0;
    var sum_c = vec3<f32>(0.0);
    var weight_c = 0.0;
    for (var dy = -r; dy <= r; dy++) {
        let yy = clamp(i32(pixel.y) + dy, first.y, last.y);
        for (var dx = -r; dx <= r; dx++) {
            let xx = clamp(i32(pixel.x) + dx, first.x, last.x);
            let n = img_in[image_index(vec2<u32>(u32(xx), u32(yy)))].rgb;
            let yn = luma(n);
            let d2 = f32(dx * dx + dy * dy);
            let diff2 = (yn - yc) * (yn - yc);
            let wl = exp(-d2 / spatial) * exp(-diff2 / luma_range);
            let wc = exp(-d2 / color_spatial) * exp(-diff2 / color_range);
            sum_y += yn * wl;
            weight_y += wl;
            sum_c += (n - vec3<f32>(yn)) * wc;
            weight_c += wc;
        }
    }
    let y_out = yc + (sum_y / weight_y - yc) * params.local.x;
    let chroma = c - vec3<f32>(yc);
    img_out[i] = vec4<f32>(vec3<f32>(y_out) + chroma + (sum_c / weight_c - chroma) * params.local.y, 1.0);
}

fn pow2(v: f32) -> f32 {
    return v * v;
}
