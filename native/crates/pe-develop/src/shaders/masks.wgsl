// Masks stage (local adjustments): translation of cpu/masks.rs.

const MAX_MASKS: u32 = 16u;
// MAX_MASKS × MAX_COMPONENTS in masks/settings.rs.
const MAX_MASK_COMPONENTS: u32 = 256u;
const OVERLAY_COLOR: vec3<f32> = vec3<f32>(0.95, 0.15, 0.2);
const OVERLAY_STRENGTH: f32 = 0.55;

// Filled by GpuMaskInfo in gpu.rs.
struct MaskInfo {
    // x: first component, y: component count, z: 1 when inverted, w: 1 for the overlay.
    range: vec4<u32>,
    // xyz: white balance gains, w: exposure (EV).
    light: vec4<f32>,
    // Contrast, highlights, shadows, whites (sliders / 100).
    tone: vec4<f32>,
    // x: blacks, y: clarity, z: saturation (sliders / 100); w: opacity 0..1.
    extra: vec4<f32>,
};

// Filled by GpuMaskComponent in gpu.rs.
struct MaskComponent {
    // x: type (0 linear, 1 radial, 2 plane, 3 colour, 4 luminance), y: combine mode (0 replace,
    // 1 add, 2 subtract, 3 intersect), z: 1 when inverted, w: plane offset in `planes`.
    head: vec4<u32>,
    // Type-specific parameters (masks/mod.rs component_params). Plane components: p1.xy is the
    // plane's width and height (whole numbers ≤ 16384, exact in f32).
    p0: vec4<f32>,
    p1: vec4<f32>,
};

struct Masks {
    // x: mask count.
    header: vec4<u32>,
    // xy: source width and height divided by its long side.
    aspect: vec4<f32>,
    masks: array<MaskInfo, MAX_MASKS>,
    components: array<MaskComponent, MAX_MASK_COMPONENTS>,
};

@group(0) @binding(10) var<uniform> masks: Masks;

// Normalised colour (chroma relative to brightness) used by colour-range masks.
fn mask_chroma(c: vec3<f32>) -> vec3<f32> {
    let l = luma(c);
    return (c - vec3<f32>(l)) * (1.0 / (l + 0.1));
}

// Weight of one component. xy: position in aspect space, uv: normalised source position.
// If/else rather than `switch`: Direct3D's FXC compiler fails on a switch inside these loops.
fn component_weight(c: MaskComponent, xy: vec2<f32>, uv: vec2<f32>, rgb: vec3<f32>) -> f32 {
    let p = c.p0;
    let kind = c.head.x;
    var w = 0.0;
    if (kind == 0u) {
        let d = p.zw - p.xy;
        let t = dot(xy - p.xy, d) / max(dot(d, d), 1e-8);
        w = 1.0 - smoothstep(0.0, 1.0, t);
    } else if (kind == 1u) {
        let q = xy - p.xy;
        let r = vec2<f32>((c.p1.x * q.x + c.p1.y * q.y) / p.z, (-c.p1.y * q.x + c.p1.x * q.y) / p.w);
        w = 1.0 - smoothstep(1.0 - c.p1.z, 1.0, length(r));
    } else if (kind == 2u) {
        if (all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0))) {
            let plane = PlaneInfo(c.head.w, u32(c.p1.x), u32(c.p1.y), 1u, vec2<u32>(0u), vec2<u32>(0u));
            w = plane_sample(plane, uv.x * c.p1.x, uv.y * c.p1.y);
        }
    } else if (kind == 3u) {
        let d = length(mask_chroma(rgb) - mask_chroma(p.xyz)) + 0.5 * abs(luma(rgb) - luma(p.xyz));
        w = 1.0 - smoothstep(p.w * 0.4, p.w * 0.4 + 0.05 + p.w * 0.25, d);
    } else {
        let l = clamp(luma(rgb), 0.0, 1.0);
        w = smoothstep(p.x - p.z, p.x, l) * (1.0 - smoothstep(p.y, p.y + p.z, l));
    }
    return select(w, 1.0 - w, c.head.z == 1u);
}

fn combine_weight(previous: f32, weight: f32, mode: u32) -> f32 {
    var w = weight;
    if (mode == 1u) {
        w = max(previous, weight);
    } else if (mode == 2u) {
        w = previous * (1.0 - weight);
    } else if (mode == 3u) {
        w = previous * weight;
    }
    return w;
}

// A mask's local adjustment with weight w; `blur`: the mask clarity plane at this pixel.
fn local_adjust(input: vec3<f32>, w: f32, m: MaskInfo, blur: f32) -> vec3<f32> {
    if (w <= 0.0) { return input; }
    // White balance and exposure in linear light.
    let ev = pow(2.0, m.light.w * w);
    let gains = vec3<f32>(pow(m.light.x, w), pow(m.light.y, w), pow(m.light.z, w));
    let lin = vec3<f32>(decode1(input.r), decode1(input.g), decode1(input.b)) * gains * ev;
    var c = vec3<f32>(encode1(max(lin.r, 0.0)), encode1(max(lin.g, 0.0)), encode1(max(lin.b, 0.0)));
    // Tone: one luminance offset from the tonal sliders, contrast and clarity.
    let l = luma(c);
    var delta = m.tone.y * 0.25 * smoothstep(0.45, 1.0, l)
        + m.tone.z * 0.25 * (1.0 - smoothstep(0.0, 0.55, l))
        + m.tone.w * 0.15 * smoothstep(0.7, 1.0, l)
        + m.extra.x * 0.12 * (1.0 - smoothstep(0.0, 0.3, l))
        + (l - 0.5) * m.tone.x * 0.5;
    if (m.extra.y != 0.0) { delta += (l - blur) * m.extra.y * 1.2 * (0.3 + 2.8 * l * (1.0 - l)); }
    c = c + vec3<f32>(delta * w);
    if (m.extra.z != 0.0) {
        let l2 = luma(c);
        c = vec3<f32>(l2) + (c - vec3<f32>(l2)) * max(0.0, 1.0 + m.extra.z * w);
    }
    if (m.range.w == 1u) { c = c + (OVERLAY_COLOR - c) * (OVERLAY_STRENGTH * w); }
    return c;
}

// Every mask in order. Mask positions are in image space: the pixel is mapped back to the source.
fn masks_stage(rgb: vec3<f32>, pixel: vec2<u32>) -> vec3<f32> {
    let count = min(masks.header.x, MAX_MASKS);
    if (count == 0u) { return rgb; }
    let uv = source_position(pixel).green / vec2<f32>(params.src_dims.xy);
    let xy = uv * masks.aspect.xy;
    var blur = 0.0;
    if (params.mask_clarity_plane.width > 0u) { blur = plane_at(params.mask_clarity_plane, f32(pixel.x), f32(pixel.y)); }
    var out = rgb;
    for (var m = 0u; m < count; m++) {
        let info = masks.masks[m];
        let end = min(info.range.x + info.range.y, MAX_MASK_COMPONENTS);
        var combined = 0.0;
        for (var i = info.range.x; i < end; i++) {
            let c = masks.components[i];
            combined = combine_weight(combined, component_weight(c, xy, uv, rgb), c.head.y);
        }
        let w = select(combined, 1.0 - combined, info.range.z == 1u) * info.extra.w;
        out = local_adjust(out, w, info, blur);
    }
    return out;
}
