// Geometry resampling of the first pass: crop, straighten, perspective and lens corrections.
// Translation of cpu/geometry.rs and GeometryParams::map_output_to_source in geometry.rs.

// Source pixel (x, y). img_in holds the part params.src_window of the source, which covers every
// pixel this pass reads; the clamp only keeps a read inside the buffer.
fn source_texel(x: u32, y: u32) -> vec3<f32> {
    let w = params.src_window;
    let q = clamp(vec2<u32>(x, y), w.xy, w.xy + w.zw - vec2<u32>(1u)) - w.xy;
    return img_in[q.y * w.z + q.x].rgb;
}

// Edge-clamped bilinear sample of the source at continuous pixel coordinates (centres at i + 0.5).
fn sample_source(pos: vec2<f32>) -> vec3<f32> {
    let last = params.src_dims.xy - vec2<u32>(1u);
    let p = clamp(pos - 0.5, vec2<f32>(0.0), vec2<f32>(last));
    let i0 = vec2<u32>(floor(p));
    let i1 = min(i0 + vec2<u32>(1u), last);
    let f = p - vec2<f32>(i0);
    let a = source_texel(i0.x, i0.y);
    let b = source_texel(i1.x, i0.y);
    let d = source_texel(i0.x, i1.y);
    let e = source_texel(i1.x, i1.y);
    return (a + (b - a) * f.x) * (1.0 - f.y) + (d + (e - d) * f.x) * f.y;
}

// Where output pixel `pixel` samples the source (green channel), in continuous source pixel
// coordinates, and that position relative to the source centre, normalised by the half-diagonal.
struct SourcePosition {
    green: vec2<f32>,
    normalised: vec2<f32>,
};

fn source_position(pixel: vec2<u32>) -> SourcePosition {
    let out_size = vec2<f32>(params.dims.xy);
    let centre = vec2<f32>(params.src_dims.xy) * 0.5;
    let radius = params.geo_ca.z;
    if (params.src_dims.z == 1u) {
        // Exactly the pixel's own centre (the f32 mapping below would be off by its rounding).
        let g = vec2<f32>(pixel) + 0.5;
        return SourcePosition(g, (g - centre) / radius);
    }
    // Output pixel centre relative to the crop centre, rotated by the straighten angle,
    // normalised, then through the inverse perspective and the lens distortion.
    let l = (vec2<f32>(pixel) + 0.5 - out_size * 0.5) * (params.geo_crop.zw / out_size);
    let cs = params.geo_lens.x;
    let sn = params.geo_lens.y;
    let t = vec3<f32>((params.geo_crop.xy + vec2<f32>(cs * l.x - sn * l.y, sn * l.x + cs * l.y) - centre) / radius, 1.0);
    let u = vec2<f32>(dot(params.geo_h0.xyz, t), dot(params.geo_h1.xyz, t)) / dot(params.geo_h2.xyz, t);
    let d = u * (1.0 + params.geo_lens.z * dot(u, u));
    return SourcePosition(d * radius + centre, d);
}

// Linear RGB of output pixel `pixel`, lens vignetting corrected; black where a rotation or
// perspective leaves no photo.
fn geometry_sample(pixel: vec2<u32>) -> vec3<f32> {
    let src_size = vec2<f32>(params.src_dims.xy);
    let centre = src_size * 0.5;
    let radius = params.geo_ca.z;
    let pos = source_position(pixel);
    let g = pos.green;
    let d = pos.normalised;

    // Green decides whether the pixel shows the photo; red and blue (shifted by the CA
    // correction) are clamped to the edge.
    if (g.x < -0.5 || g.y < -0.5 || g.x > src_size.x + 0.5 || g.y > src_size.y + 0.5) {
        return vec3<f32>(0.0);
    }
    var rgb = sample_source(g);
    if (params.geo_ca.w != 0.0) {
        rgb.r = sample_source(d * params.geo_ca.x * radius + centre).r;
        rgb.b = sample_source(d * params.geo_ca.y * radius + centre).b;
    }
    return rgb * max(0.0, 1.0 + params.geo_lens.w * dot(d, d) * 0.8);
}
