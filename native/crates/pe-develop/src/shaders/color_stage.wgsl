// Stage Colour: translation of cpu/color_stage.rs and cpu/point_color.rs.

var<private> BAND_HUES: array<f32, 8> = array<f32, 8>(0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 270.0, 300.0);

// Weights of the eight colour bands for a hue, as two vec4s (bands 0–3 and 4–7): the band the
// hue falls in and the next one share the weight linearly. Written without a loop that indexes a
// local array, because Direct3D's FXC compiler cannot compile that ("forced to unroll loop").
fn band_weights(hue: f32) -> array<vec4<f32>, 2> {
    var out: array<vec4<f32>, 2>;
    if (!(hue >= 0.0 && hue < 360.0)) {
        out[0].x = 1.0;
        return out;
    }
    let lo = vec4<f32>(BAND_HUES[0], BAND_HUES[1], BAND_HUES[2], BAND_HUES[3]);
    let hi = vec4<f32>(BAND_HUES[4], BAND_HUES[5], BAND_HUES[6], BAND_HUES[7]);
    let h = vec4<f32>(hue);
    let i = count_true(h >= lo) + count_true(h >= hi) - 1u;
    let a = BAND_HUES[i];
    var b = 360.0;
    if (i < 7u) { b = BAND_HUES[i + 1u]; }
    let t = (hue - a) / (b - a);
    let j = (i + 1u) % 8u;
    let lanes = vec4<u32>(0u, 1u, 2u, 3u);
    out[0] = select(vec4<f32>(0.0), vec4<f32>(1.0 - t), lanes == vec4<u32>(i)) + select(vec4<f32>(0.0), vec4<f32>(t), lanes == vec4<u32>(j));
    out[1] = select(vec4<f32>(0.0), vec4<f32>(1.0 - t), lanes + 4u == vec4<u32>(i)) + select(vec4<f32>(0.0), vec4<f32>(t), lanes + 4u == vec4<u32>(j));
    return out;
}

fn count_true(v: vec4<bool>) -> u32 {
    return dot(select(vec4<u32>(0u), vec4<u32>(1u), v), vec4<u32>(1u));
}

// Σ weights[i] · values[i] over the eight bands.
fn weighted(w: array<vec4<f32>, 2>, values: array<vec4<f32>, 2>) -> f32 {
    return dot(w[0], values[0]) + dot(w[1], values[1]);
}

fn point_color_weight(hsv: vec3<f32>, p: PointColor) -> f32 {
    let r = clamp(p.pick.w, 0.0, 100.0) / 100.0;
    let widths = vec3<f32>(10.0 + r * 50.0, 0.15 + r * 0.6, 0.25 + r * 0.75);
    let dh = abs(((hsv.x - p.pick.x + 540.0) % 360.0) - 180.0);
    let wh = 1.0 - smoothstep(widths.x * 0.5, widths.x, dh);
    let ws = 1.0 - smoothstep(widths.y * 0.5, widths.y, abs(hsv.y - p.pick.y));
    let wv = 1.0 - smoothstep(widths.z * 0.5, widths.z, abs(hsv.z - p.pick.z));
    return wh * ws * wv * smoothstep(0.03, 0.1, hsv.y);
}

fn apply_point_colors(start: vec3<f32>) -> vec3<f32> {
    var hsv = start;
    let count = min(params.flags.w, MAX_POINT_COLORS);
    for (var i = 0u; i < count; i++) {
        let p = params.points[i];
        let w = point_color_weight(hsv, p);
        if (w <= 0.0) { continue; }
        hsv.x = (((hsv.x + w * (p.shift.x / 100.0) * 30.0) % 360.0) + 360.0) % 360.0;
        hsv.y = clamp(hsv.y * (1.0 + w * (p.shift.y / 100.0)), 0.0, 1.0);
        hsv.z = max(0.0, hsv.z * (1.0 + w * (p.shift.z / 100.0) * 0.6));
    }
    return hsv;
}

fn add_grade(rgb: vec3<f32>, g: vec4<f32>, w: f32) -> vec3<f32> {
    return rgb + (g.xyz + vec3<f32>(g.w)) * w;
}

// Clarity and texture: local contrast on luminance only.
fn local_contrast(rgb: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    let clarity = params.local.z;
    let texture = params.local.w;
    let px = vec2<f32>(pixel);
    var clarity_blur = 0.0;
    var texture_blur = 0.0;
    if (clarity != 0.0) { clarity_blur = plane_at(params.clarity_plane, px.x, px.y); }
    if (texture != 0.0) { texture_blur = plane_at(params.texture_plane, px.x, px.y); }
    let y = luma(rgb);
    // Clarity acts on the midtones.
    let mid = 1.0 - (2.0 * y - 1.0) * (2.0 * y - 1.0);
    let y2 = max(0.0, y + clarity * (y - clarity_blur) * 1.5 * mid + texture * (y - texture_blur) * 1.2);
    if (y > 1e-4) { return rgb * (y2 / y); }
    return vec3<f32>(y2);
}

fn color_stage(input: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    var rgb = input;
    if (params.local.z != 0.0 || params.local.w != 0.0) { rgb = local_contrast(rgb, pixel); }
    let saturation = params.color.x;
    let vibrance = params.color.y;
    // HSV and band weights are only needed by the mixer, B&W and vibrance/saturation.
    var hsv = vec3<f32>(0.0);
    var weights: array<vec4<f32>, 2>;
    if (params.flags.x == 1u || params.flags.y == 1u || saturation != 0.0 || vibrance != 0.0) {
        hsv = rgb_to_hsv(rgb);
        weights = band_weights(hsv.x);
    }
    let sat_weight = smoothstep(0.0, 0.25, hsv.y);

    if (params.flags.y == 1u) {
        let gray = max(0.0, luma(rgb) * (1.0 + weighted(weights, params.bw_mix) * hsv.y * 0.8));
        rgb = vec3<f32>(gray);
    } else {
        if (params.flags.x == 1u) {
            let dh = weighted(weights, params.hsl_hue);
            let sf = 1.0 + weighted(weights, params.hsl_sat);
            let lf = weighted(weights, params.hsl_lum);
            let s2 = clamp(hsv.y * sf, 0.0, 1.0);
            let v2 = max(0.0, hsv.z * (1.0 + lf * 0.6 * sat_weight * min(1.0, hsv.y * 2.0)));
            rgb = hsv_to_rgb(vec3<f32>(hsv.x + dh * sat_weight, s2, v2));
        }
        if (params.flags.w > 0u) {
            rgb = hsv_to_rgb(apply_point_colors(rgb_to_hsv(rgb)));
        }
        if (saturation != 0.0 || vibrance != 0.0) {
            let y = luma(rgb);
            let sat = max(rgb.r, max(rgb.g, rgb.b)) - min(rgb.r, min(rgb.g, rgb.b));
            let skin = weights[0].y + weights[0].x * 0.5;
            var vib: f32;
            if (vibrance > 0.0) { vib = vibrance * (1.0 - min(1.0, sat)) * (1.0 - 0.5 * skin); }
            else { vib = vibrance * (1.0 - 0.5 * min(1.0, sat)); }
            let k = max(0.0, (1.0 + saturation) * (1.0 + vib));
            rgb = vec3<f32>(y) + (rgb - vec3<f32>(y)) * k;
        }
    }

    let grade_active = params.flags.z == 1u;
    let shadow_tint = params.color.z;
    if (grade_active || shadow_tint != 0.0) {
        let y = luma(rgb);
        let pivot = params.grade.x;
        let width = params.grade.y;
        let hi = smoothstep(pivot - width, pivot + width, y);
        let mid = 1.0 - abs(2.0 * smoothstep(pivot - width * 1.6, pivot + width * 1.6, y) - 1.0);
        if (grade_active) {
            rgb = add_grade(rgb, params.grade_shadows, (1.0 - hi) * (1.0 - mid * 0.5));
            rgb = add_grade(rgb, params.grade_midtones, mid);
            rgb = add_grade(rgb, params.grade_highlights, hi * (1.0 - mid * 0.5));
            rgb = add_grade(rgb, params.grade_global, 1.0);
        }
        if (shadow_tint != 0.0) { rgb.g = rgb.g * (1.0 - shadow_tint * 0.12 * (1.0 - hi)); }
    }

    return clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}
