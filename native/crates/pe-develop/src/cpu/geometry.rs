//! Resampling of `geometryAndLinearPass` (cpuRenderer.ts): the linear source colour an output
//! pixel shows after crop, perspective and lens corrections (see geometry.rs for the mapping).

use crate::geometry::GeometryParams;
use crate::LinearImage;

/// The resampling function of a render: linear RGB of output pixel (x, y), lens vignetting
/// corrected.
///
/// Without crop, perspective and lens distortion every pixel maps onto its own source pixel, and
/// the source is read directly. The web app computes the same mapping there, which lands within
/// ~1e-13 px of the pixel centre, so both give the same f32 values (the golden tests confirm it);
/// the direct read saves about 15 % of a default CPU render (2560 px preview).
pub fn resampler<'a>(src: &'a LinearImage, g: &'a GeometryParams) -> impl Fn(u32, u32) -> [f64; 3] + Sync + 'a {
    let identity = g.is_identity();
    move |x, y| if identity { source_pixel(src, g, x, y) } else { geometry_sample(src, g, x, y) }
}

/// Source pixel (x, y) with the lens vignetting gain of the identity mapping.
#[inline]
fn source_pixel(src: &LinearImage, g: &GeometryParams, x: u32, y: u32) -> [f64; 3] {
    let i = (y as usize * src.width as usize + x as usize) * 4;
    let rgb = [src.data[i] as f64, src.data[i + 1] as f64, src.data[i + 2] as f64];
    if g.lens_vignette == 0.0 {
        return rgb;
    }
    // As in map_output_to_source, whose chain reduces to these operations here.
    let dx = (x as f64 + 0.5 - src.width as f64 / 2.0) / g.radius;
    let dy = (y as f64 + 0.5 - src.height as f64 / 2.0) / g.radius;
    let gain = g.lens_vignette_gain(dx * dx + dy * dy);
    rgb.map(|c| c * gain)
}

/// Linear RGB of output pixel (x, y) through the full mapping; black where a rotation or
/// perspective leaves no photo.
#[inline]
fn geometry_sample(src: &LinearImage, g: &GeometryParams, x: u32, y: u32) -> [f64; 3] {
    let s = g.map_output_to_source(x as f64, y as f64);
    // Green decides whether the pixel shows the photo. Red and blue, shifted by the CA
    // correction, are clamped to the edge instead, so the photo's own border gets no coloured line.
    if outside(src, s.green) {
        return [0.0; 3];
    }
    let gain = g.lens_vignette_gain(s.r2);
    let green = bilinear(src, s.green);
    let rgb = if g.has_ca() { [bilinear(src, s.red)[0], green[1], bilinear(src, s.blue)[2]] } else { green };
    rgb.map(|c| c * gain)
}

/// True when a continuous pixel position lies outside the image (beyond half a pixel).
fn outside(src: &LinearImage, [px, py]: [f64; 2]) -> bool {
    px < -0.5 || py < -0.5 || px > src.width as f64 + 0.5 || py > src.height as f64 + 0.5
}

/// Edge-clamped bilinear sample of RGB at continuous pixel coordinates (centres at i + 0.5).
fn bilinear(src: &LinearImage, [px, py]: [f64; 2]) -> [f64; 3] {
    let (w, h) = (src.width as usize, src.height as usize);
    let x = (px - 0.5).max(0.0).min((w - 1) as f64);
    let y = (py - 0.5).max(0.0).min((h - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let texel = |xx: usize, yy: usize, c: usize| src.data[(yy * w + xx) * 4 + c] as f64;
    std::array::from_fn(|c| {
        let (a, b) = (texel(x0, y0, c), texel(x1, y0, c));
        let (d, e) = (texel(x0, y1, c), texel(x1, y1, c));
        (a + (b - a) * fx) * (1.0 - fy) + (d + (e - d) * fx) * fy
    })
}
