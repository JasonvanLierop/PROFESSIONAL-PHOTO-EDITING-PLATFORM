//! GPU renderer (wgpu: Metal on macOS/iOS, Vulkan on Linux/Android, DirectX 12 on Windows).
//! Runs the shaders in shaders/, which must match the CPU reference renderer in cpu/.
//!
//! The source image is uploaded once ([`GpuRenderer::set_source`]); each render only uploads the
//! parameters and the tone LUT. Without blur-based settings a render is one dispatch plus the
//! read-back; each blur pass (noise reduction, dehaze, clarity, texture, mask clarity, the light
//! buffers of the creative looks, sharpening) adds its own dispatches, in the order of
//! pipeline.rs. Mask planes (brush strokes, AI selections) are uploaded when they change.

use std::sync::{mpsc, Arc};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::color::{conversion_matrix, ColorSpace, Mat3, Vec3};
use crate::cpu::dehaze::{dark_channel_factor, estimate_atmosphere, stats_proxy, DARK_CHANNEL_SIGMA, NO_ATMOSPHERE, STATS_PROXY_SIZE};
use crate::cpu::filters::{blur_plan, gaussian_kernel, reduced_size, MAX_KERNEL_RADIUS};
use crate::creative::{LightSet, LightSpec};
use crate::masks::settings::{MAX_COMPONENTS, MAX_MASKS};
use crate::masks::MaskPlane;
use crate::params::{GradeParams, RenderParams, MAX_POINT_COLORS};
use crate::pipeline::Stage;
use crate::tone_lut::LUT_SIZE;
use crate::LinearImage;

/// The shader modules, concatenated (WGSL has no includes; declaration order does not matter).
const SHADER: &str = concat!(
    include_str!("shaders/develop.wgsl"),
    include_str!("shaders/geometry.wgsl"),
    include_str!("shaders/color.wgsl"),
    include_str!("shaders/color_stage.wgsl"),
    include_str!("shaders/final_stage.wgsl"),
    include_str!("shaders/dehaze.wgsl"),
    include_str!("shaders/filters.wgsl"),
    include_str!("shaders/noise_reduction.wgsl"),
    include_str!("shaders/masks.wgsl"),
    include_str!("shaders/creative.wgsl"),
);

/// Binding numbers of group 0 (see develop.wgsl). Each entry point uses a subset of them.
mod binding {
    pub const PARAMS: u32 = 0;
    pub const PASS_ARGS: u32 = 1;
    pub const IMG_IN: u32 = 2;
    pub const LUT: u32 = 3;
    pub const OUT_RGBA8: u32 = 4;
    pub const OUT_F32: u32 = 5;
    pub const IMG_OUT: u32 = 6;
    pub const PLANES: u32 = 7;
    pub const PLANE_IN: u32 = 8;
    pub const PLANE_OUT: u32 = 9;
    pub const MASKS: u32 = 10;
}

/// Storage buffers used by one entry point at most (develop_to_output). More than wgpu's
/// downlevel default of 4, which every Metal, Vulkan and DirectX 12 GPU offers.
const MAX_STORAGE_BUFFERS: u32 = 5;
/// Bytes per pixel of an encoded image between passes (vec4<f32>, as the source).
const IMAGE_BYTES_PER_PIXEL: u64 = 16;

/// `PlaneInfo` in filters.wgsl: where a blurred plane lives in the planes buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct PlaneInfo {
    /// In floats.
    offset: u32,
    width: u32,
    height: u32,
    /// Downsample factor relative to the image.
    factor: u32,
}

impl PlaneInfo {
    fn len(&self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// The planes of one render, packed into one buffer (unused ones stay zero).
#[derive(Default)]
struct PlaneLayout {
    /// Mask planes (brush strokes, AI selections) uploaded from the CPU, each once. They come
    /// first, so their offsets do not depend on the other settings and an unchanged set of planes
    /// is not uploaded again.
    uploaded: Vec<(Arc<MaskPlane>, PlaneInfo)>,
    dark: PlaneInfo,
    clarity: PlaneInfo,
    texture: PlaneInfo,
    mask_clarity: PlaneInfo,
    /// Light buffers of the creative looks: three planes (red, green, blue) each.
    light: LightSet<PlaneInfo>,
    sharpen: PlaneInfo,
    /// Total size in floats.
    len: u64,
}

impl PlaneLayout {
    fn new(p: &RenderParams, width: u32, height: u32) -> Self {
        let mut layout = PlaneLayout::default();
        for plane in p.masks.iter().flat_map(|m| &m.components).filter_map(|c| c.plane.as_ref()) {
            if layout.uploaded.iter().all(|(known, _)| known.id() != plane.id()) {
                let info = PlaneInfo { offset: layout.len as u32, width: plane.width(), height: plane.height(), factor: 1 };
                layout.len += info.len();
                layout.uploaded.push((plane.clone(), info));
            }
        }
        // `channels` planes of the same size one after another, described by one PlaneInfo.
        let mut place = |needed: bool, factor: u32, channels: u64| {
            if !needed {
                return PlaneInfo::default();
            }
            let (w, h) = reduced_size(width, height, factor);
            let info = PlaneInfo { offset: layout.len as u32, width: w, height: h, factor };
            layout.len += info.len() * channels;
            info
        };
        let dark = place(p.dark_channel_needed(), dark_channel_factor(width, height), 1);
        let clarity = place(p.clarity != 0.0, blur_plan(p.clarity_sigma).0, 1);
        let texture = place(p.texture != 0.0, blur_plan(p.texture_sigma).0, 1);
        let mask_clarity = place(p.mask_clarity_needed(), blur_plan(p.clarity_sigma).0, 1);
        let light = p.creative.light_specs().map(|spec| spec.map_or(PlaneInfo::default(), |s| place(true, blur_plan(s.sigma).0, 3)));
        let sharpen = place(p.sharpening_active(), blur_plan(p.sharpen_sigma).0, 1);
        PlaneLayout { dark, clarity, texture, mask_clarity, light, sharpen, ..layout }
    }

    /// The size (in floats) of the blur passes' work buffers: the largest downsampled plane, or
    /// the three planes of the largest light buffer.
    fn largest_blurred(&self) -> u64 {
        let planes = [self.dark, self.clarity, self.texture, self.mask_clarity, self.sharpen].map(|p| p.len());
        let light = self.light.as_array().map(|p| p.len() * 3);
        planes.into_iter().chain(light).max().unwrap_or(0)
    }

    /// Identity of the uploaded planes and their places.
    fn upload_key(&self) -> Vec<(u64, u32)> {
        self.uploaded.iter().map(|(plane, info)| (plane.id(), info.offset)).collect()
    }

    fn offset_of(&self, plane: &MaskPlane) -> u32 {
        self.uploaded.iter().find(|(known, _)| known.id() == plane.id()).expect("every mask plane is placed").1.offset
    }
}

/// `PassArgs` in develop.wgsl: the arguments of one dispatch.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PassArgs {
    mode: [u32; 4],
    plane: [u32; 4],
    kernel: [[f32; 4]; KERNEL_VECTORS],
}

const KERNEL_VECTORS: usize = (2 * MAX_KERNEL_RADIUS + 1).div_ceil(4);

impl PassArgs {
    fn new(mode: [u32; 4]) -> Self {
        PassArgs { mode, plane: [0; 4], kernel: [[0.0; 4]; KERNEL_VECTORS] }
    }

    /// A pass over a plane of `width` × `height`, reading at `input` and writing at `output`.
    fn plane(mode: [u32; 4], input: u64, output: u64, width: u32, height: u32) -> Self {
        PassArgs { plane: [input as u32, output as u32, width, height], ..Self::new(mode) }
    }
}

/// `PointColor` in develop.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct GpuPointColor {
    pick: [f32; 4],
    shift: [f32; 4],
}

/// `Params` in develop.wgsl: the same fields in the same order. Only 16-byte vectors, so the
/// Rust and WGSL layouts agree without padding.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuParams {
    lin: [[f32; 4]; 3],
    out: [[f32; 4]; 3],
    dims: [u32; 4],
    src_dims: [u32; 4],
    geo_crop: [f32; 4],
    geo_lens: [f32; 4],
    geo_inv_h: [[f32; 4]; 3],
    geo_ca: [f32; 4],
    flags: [u32; 4],
    color: [f32; 4],
    hsl_hue: [[f32; 4]; 2],
    hsl_sat: [[f32; 4]; 2],
    hsl_lum: [[f32; 4]; 2],
    bw_mix: [[f32; 4]; 2],
    grade_shadows: [f32; 4],
    grade_midtones: [f32; 4],
    grade_highlights: [f32; 4],
    grade_global: [f32; 4],
    grade: [f32; 4],
    vignette: [f32; 4],
    finish: [f32; 4],
    points: [GpuPointColor; MAX_POINT_COLORS],
    nr: [f32; 4],
    local: [f32; 4],
    detail: [f32; 4],
    atmosphere: [f32; 4],
    dark_plane: PlaneInfo,
    clarity_plane: PlaneInfo,
    texture_plane: PlaneInfo,
    sharpen_plane: PlaneInfo,
    mask_clarity_plane: PlaneInfo,
    creative_flags: [u32; 4],
    creative_amounts: [f32; 4],
    creative_extra: [f32; 4],
    leak_color: [f32; 4],
    light_dirs: [f32; 4],
    tilt: [f32; 4],
    duo_shadow: [f32; 4],
    duo_highlight: [f32; 4],
    glow_plane: PlaneInfo,
    halation_plane: PlaneInfo,
    soft_plane: PlaneInfo,
    tilt_near_plane: PlaneInfo,
    tilt_far_plane: PlaneInfo,
}

/// `MaskInfo` in masks.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct GpuMaskInfo {
    range: [u32; 4],
    light: [f32; 4],
    tone: [f32; 4],
    extra: [f32; 4],
}

/// `MaskComponent` in masks.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct GpuMaskComponent {
    head: [u32; 4],
    p0: [f32; 4],
    p1: [f32; 4],
}

const MAX_GPU_COMPONENTS: usize = MAX_MASKS * MAX_COMPONENTS;

/// `Masks` in masks.wgsl: 13 KB, within the 16 KB every GPU offers for a uniform buffer.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuMasks {
    header: [u32; 4],
    aspect: [f32; 4],
    masks: [GpuMaskInfo; MAX_MASKS],
    components: [GpuMaskComponent; MAX_GPU_COMPONENTS],
}

impl GpuMasks {
    fn new(p: &RenderParams, planes: &PlaneLayout) -> Box<Self> {
        let mut out: Box<GpuMasks> = bytemuck::zeroed_box();
        out.aspect = [p.mask_aspect[0] as f32, p.mask_aspect[1] as f32, 0.0, 0.0];
        let mut next = 0;
        // Validation keeps at most MAX_MASKS masks of MAX_COMPONENTS components.
        for (slot, m) in out.masks.iter_mut().zip(&p.masks) {
            let first = next;
            for c in m.components.iter().take(MAX_GPU_COMPONENTS - first) {
                let f32s = |v: [f64; 4]| v.map(|x| x as f32);
                // Plane components have no p1: it carries the plane's size.
                let (offset, p1) = match &c.plane {
                    Some(plane) => (planes.offset_of(plane), [plane.width() as f32, plane.height() as f32, 0.0, 0.0]),
                    None => (0, f32s(c.p1)),
                };
                out.components[next] = GpuMaskComponent { head: [c.kind as u32, c.mode as u32, c.invert as u32, offset], p0: f32s(c.p0), p1 };
                next += 1;
            }
            let a = &m.adjust;
            *slot = GpuMaskInfo {
                range: [first as u32, (next - first) as u32, m.invert as u32, m.overlay as u32],
                light: [a.wb_gains[0] as f32, a.wb_gains[1] as f32, a.wb_gains[2] as f32, a.exposure as f32],
                tone: [a.contrast as f32, a.highlights as f32, a.shadows as f32, a.whites as f32],
                extra: [a.blacks as f32, a.clarity as f32, a.saturation as f32, m.opacity as f32],
            };
        }
        out.header = [p.masks.len().min(MAX_MASKS) as u32, 0, 0, 0];
        out
    }
}

impl GpuParams {
    fn new(p: &RenderParams, to_output: &Mat3, with_floats: bool, atmosphere: Vec3, planes: &PlaneLayout) -> Self {
        let bands = |v: &[f64; 8]| -> [[f32; 4]; 2] { std::array::from_fn(|half| std::array::from_fn(|i| v[half * 4 + i] as f32)) };
        let grade = |g: &GradeParams| [g.tint[0] as f32, g.tint[1] as f32, g.tint[2] as f32, g.lum as f32];
        let geo = &p.geometry;
        let cr = &p.creative;
        let vec3 = |v: Vec3, w: f64| [v[0] as f32, v[1] as f32, v[2] as f32, w as f32];
        let mut points = [GpuPointColor::default(); MAX_POINT_COLORS];
        let count = p.point_colors.len().min(MAX_POINT_COLORS);
        for (slot, pc) in points.iter_mut().zip(&p.point_colors) {
            *slot = GpuPointColor {
                pick: [pc.hue as f32, pc.saturation as f32, pc.value as f32, pc.range as f32],
                shift: [pc.hue_shift as f32, pc.saturation_shift as f32, pc.luminance_shift as f32, 0.0],
            };
        }
        GpuParams {
            lin: rows(&p.linear_matrix),
            out: rows(to_output),
            dims: [geo.out_width, geo.out_height, with_floats as u32, 0],
            src_dims: [geo.src_width, geo.src_height, geo.is_identity() as u32, 0],
            geo_crop: [geo.crop_center[0] as f32, geo.crop_center[1] as f32, geo.crop_size[0] as f32, geo.crop_size[1] as f32],
            // sin/cos on the CPU: GPU trigonometry can be imprecise.
            geo_lens: [geo.crop_angle.cos() as f32, geo.crop_angle.sin() as f32, geo.distortion_k as f32, geo.lens_vignette as f32],
            geo_inv_h: rows(&geo.inverse_homography),
            geo_ca: [
                geo.ca_scale_red as f32,
                geo.ca_scale_blue as f32,
                geo.radius as f32,
                geo.has_ca() as u32 as f32,
            ],
            flags: [p.hsl_active as u32, p.bw_enabled as u32, p.grade_active as u32, count as u32],
            color: [p.saturation as f32, p.vibrance as f32, p.shadow_tint as f32, 0.0],
            hsl_hue: bands(&p.hsl_hue),
            hsl_sat: bands(&p.hsl_sat),
            hsl_lum: bands(&p.hsl_lum),
            bw_mix: bands(&p.bw_mix),
            grade_shadows: grade(&p.grade_shadows),
            grade_midtones: grade(&p.grade_midtones),
            grade_highlights: grade(&p.grade_highlights),
            grade_global: grade(&p.grade_global),
            grade: [p.grade_pivot as f32, p.grade_width as f32, 0.0, 0.0],
            vignette: [p.vignette_amount as f32, p.vignette_midpoint as f32, p.vignette_roundness as f32, p.vignette_feather as f32],
            finish: [p.vignette_highlights as f32, p.grain_amount as f32, p.grain_size as f32, p.grain_roughness as f32],
            points,
            nr: [p.nr_luma_sigma as f32, p.nr_color_sigma as f32, p.nr_color_spread as f32, p.nr_radius as f32],
            local: [(p.nr_luma * 1.5).min(1.0) as f32, (p.nr_color * 1.5).min(1.0) as f32, p.clarity as f32, p.texture as f32],
            detail: [p.dehaze as f32, p.sharpen_amount as f32, p.sharpen_detail as f32, p.sharpen_masking as f32],
            atmosphere: [atmosphere[0] as f32, atmosphere[1] as f32, atmosphere[2] as f32, 0.0],
            dark_plane: planes.dark,
            clarity_plane: planes.clarity,
            texture_plane: planes.texture,
            sharpen_plane: planes.sharpen,
            mask_clarity_plane: planes.mask_clarity,
            creative_flags: [cr.is_active() as u32, (cr.tilt_sigma > 0.0) as u32, 0, 0],
            creative_amounts: [cr.glow_amount as f32, cr.halation_amount as f32, cr.soft_amount as f32, cr.leak_amount as f32],
            creative_extra: [cr.flare_amount as f32, cr.duo_amount as f32, cr.glow_threshold as f32, cr.tilt_half as f32],
            leak_color: vec3(cr.leak_color, 0.0),
            light_dirs: [cr.leak_dir[0] as f32, cr.leak_dir[1] as f32, cr.flare_center[0] as f32, cr.flare_center[1] as f32],
            tilt: [cr.tilt_center[0] as f32, cr.tilt_center[1] as f32, cr.tilt_normal[0] as f32, cr.tilt_normal[1] as f32],
            duo_shadow: vec3(cr.duo_shadow, 0.0),
            duo_highlight: vec3(cr.duo_highlight, 0.0),
            glow_plane: planes.light.glow,
            halation_plane: planes.light.halation,
            soft_plane: planes.light.soft,
            tilt_near_plane: planes.light.tilt_near,
            tilt_far_plane: planes.light.tilt_far,
        }
    }
}

fn rows(m: &Mat3) -> [[f32; 4]; 3] {
    [
        [m[0] as f32, m[1] as f32, m[2] as f32, 0.0],
        [m[3] as f32, m[4] as f32, m[5] as f32, 0.0],
        [m[6] as f32, m[7] as f32, m[8] as f32, 0.0],
    ]
}

#[derive(Debug)]
pub enum GpuError {
    NoAdapter(String),
    Device(String),
    TooLarge { pixels: u64, max_pixels: u64 },
    NoSource,
    Readback(String),
}

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GpuError::NoAdapter(e) => write!(f, "no GPU adapter: {e}"),
            GpuError::Device(e) => write!(f, "GPU device: {e}"),
            GpuError::TooLarge { pixels, max_pixels } => {
                write!(f, "image of {pixels} pixels exceeds this GPU's buffer limit ({max_pixels} pixels); render a smaller preview")
            }
            GpuError::NoSource => write!(f, "no source image uploaded"),
            GpuError::Readback(e) => write!(f, "GPU read-back failed: {e}"),
        }
    }
}

impl std::error::Error for GpuError {}

/// Timings of one render, in milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuTimings {
    /// Parameter/LUT upload, dispatch and wait for the GPU.
    pub compute_ms: f64,
    /// Copying the result back to the CPU.
    pub readback_ms: f64,
}

struct Source {
    width: u32,
    height: u32,
    buffer: wgpu::Buffer,
    /// Small CPU copy for image statistics (dehaze atmosphere), as in the web app.
    proxy: LinearImage,
}

/// One compute pipeline per entry point of the shaders.
struct Pipelines {
    develop_to_image: wgpu::ComputePipeline,
    develop_to_output: wgpu::ComputePipeline,
    noise_reduction: wgpu::ComputePipeline,
    dark_downsample: wgpu::ComputePipeline,
    luma_downsample: wgpu::ComputePipeline,
    light_downsample: wgpu::ComputePipeline,
    blur: wgpu::ComputePipeline,
}

/// Work buffers of the blur passes, kept between renders and grown when a render needs more.
#[derive(Default)]
struct Scratch {
    /// Encoded images between passes (ping-pong).
    images: [Option<wgpu::Buffer>; 2],
    /// Planes being downsampled and blurred.
    tmp_planes: [Option<wgpu::Buffer>; 2],
    /// The finished planes the stages read (see [`PlaneLayout`]).
    planes: Option<wgpu::Buffer>,
}

pub struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipelines: Pipelines,
    adapter_info: wgpu::AdapterInfo,
    max_binding: u64,
    source: Option<Source>,
    scratch: Scratch,
    /// The mask planes in the planes buffer (see [`PlaneLayout::upload_key`]).
    uploaded_planes: Vec<(u64, u32)>,
}

pub struct GpuOutput {
    pub width: u32,
    pub height: u32,
    /// RGBA8, output space with the sRGB transfer curve, 4 bytes per pixel.
    pub rgba8: Vec<u8>,
    /// With `with_floats`: encoded working RGB (3 floats per pixel).
    pub encoded: Vec<f32>,
    /// With `with_floats`: encoded output-space RGB (3 floats per pixel).
    pub output: Vec<f32>,
    pub timings: GpuTimings,
}

/// The buffers one render binds besides the scratch buffers.
struct Frame<'a> {
    params: wgpu::Buffer,
    lut: wgpu::Buffer,
    tmp_planes: [&'a wgpu::Buffer; 2],
    planes: &'a wgpu::Buffer,
    masks: wgpu::Buffer,
}

impl GpuRenderer {
    /// Opens the default high-performance GPU.
    pub fn new() -> Result<Self, GpuError> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self, GpuError> {
        let instance = wgpu::Instance::default();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })
            .await
            .map_err(|e| GpuError::NoAdapter(e.to_string()))?;
        let adapter_limits = adapter.limits();
        // Ask for the largest storage buffers the adapter offers: a 2560 px preview needs ~70 MB.
        let required_limits = wgpu::Limits {
            max_storage_buffer_binding_size: adapter_limits.max_storage_buffer_binding_size,
            max_buffer_size: adapter_limits.max_buffer_size,
            max_storage_buffers_per_shader_stage: MAX_STORAGE_BUFFERS,
            ..wgpu::Limits::downlevel_defaults()
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor { label: Some("pe-develop"), required_limits, ..Default::default() })
            .await
            .map_err(|e| GpuError::Device(e.to_string()))?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let pipelines = Pipelines {
            develop_to_image: pipeline("develop_to_image"),
            develop_to_output: pipeline("develop_to_output"),
            noise_reduction: pipeline("noise_reduction"),
            dark_downsample: pipeline("dark_downsample"),
            luma_downsample: pipeline("luma_downsample"),
            light_downsample: pipeline("light_downsample"),
            blur: pipeline("blur"),
        };
        let max_binding = (adapter_limits.max_storage_buffer_binding_size as u64).min(adapter_limits.max_buffer_size);
        Ok(GpuRenderer {
            device,
            queue,
            pipelines,
            adapter_info: adapter.get_info(),
            max_binding,
            source: None,
            scratch: Scratch::default(),
            uploaded_planes: Vec::new(),
        })
    }

    /// Name and backend of the GPU, e.g. "Apple M1 (Metal)".
    pub fn adapter_name(&self) -> String {
        format!("{} ({:?})", self.adapter_info.name, self.adapter_info.backend)
    }

    /// Largest image (in pixels) this GPU can render in one piece.
    pub fn max_pixels(&self) -> u64 {
        self.max_binding / 24 // the float output (6 × f32 per pixel) is the largest buffer
    }

    /// Uploads the linear source image. Kept on the GPU until replaced.
    pub fn set_source(&mut self, image: &LinearImage) -> Result<(), GpuError> {
        let pixels = image.width as u64 * image.height as u64;
        let max_pixels = self.max_binding / IMAGE_BYTES_PER_PIXEL;
        if pixels > max_pixels {
            return Err(GpuError::TooLarge { pixels, max_pixels });
        }
        let buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("source"),
            contents: bytemuck::cast_slice(&image.data),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let proxy = stats_proxy(image, STATS_PROXY_SIZE).into_owned();
        self.source = Some(Source { width: image.width, height: image.height, buffer, proxy });
        Ok(())
    }

    /// Renders the uploaded source. `with_floats` also returns the float results (for tests).
    pub fn render(&mut self, p: &RenderParams, output_space: ColorSpace, with_floats: bool) -> Result<GpuOutput, GpuError> {
        let src = self.source.as_ref().ok_or(GpuError::NoSource)?;
        p.assert_source_size(src.width, src.height);
        let (w, h) = p.output_size();
        let pixels = w as u64 * h as u64;
        // The crop is never larger than the source, so only the float output can exceed a limit.
        if with_floats && pixels > self.max_pixels() {
            return Err(GpuError::TooLarge { pixels, max_pixels: self.max_pixels() });
        }
        let start = Instant::now();
        let segments = p.segments();
        let layout = PlaneLayout::new(p, w, h);
        let atmosphere = if p.dehaze != 0.0 { estimate_atmosphere(&src.proxy, &p.linear_matrix) } else { NO_ATMOSPHERE };
        let to_output = conversion_matrix(ColorSpace::Rec2020, output_space);
        let gp = GpuParams::new(p, &to_output, with_floats, atmosphere, &layout);

        // Scratch buffers: one encoded image per pass result that is not the last, at most two
        // alive at a time.
        let intermediates = segments.len() - 1 + p.noise_reduction_active() as usize;
        let image_size = pixels * IMAGE_BYTES_PER_PIXEL;
        let d = &self.device;
        let scratch = &mut self.scratch;
        let image_count = intermediates.min(2);
        for slot in &mut scratch.images[..image_count] {
            ensure_buffer(d, slot, "image", image_size);
        }
        // Even unused, a binding needs a buffer: planes never drop below 16 bytes.
        let plane_bytes = (layout.largest_blurred() * 4).max(16);
        for slot in &mut scratch.tmp_planes {
            ensure_buffer(d, slot, "plane", plane_bytes);
        }
        let planes_bytes = (layout.len * 4).max(16);
        if planes_bytes > self.max_binding {
            return Err(GpuError::TooLarge { pixels: layout.len, max_pixels: self.max_binding / 4 });
        }
        if ensure_buffer(d, &mut scratch.planes, "planes", planes_bytes) {
            self.uploaded_planes.clear();
        }
        let scratch = &self.scratch;
        let planes_buffer = scratch.planes.as_ref().expect("allocated above");
        let upload_key = layout.upload_key();
        if upload_key != self.uploaded_planes {
            for (plane, info) in &layout.uploaded {
                self.queue.write_buffer(planes_buffer, info.offset as u64 * 4, bytemuck::cast_slice(plane.data()));
            }
            self.uploaded_planes = upload_key;
        }
        let masks = GpuMasks::new(p, &layout);
        let images: Vec<&wgpu::Buffer> = scratch.images[..image_count].iter().map(|b| b.as_ref().expect("allocated above")).collect();

        debug_assert_eq!(p.tone_lut.len(), LUT_SIZE * 4);
        let frame = Frame {
            params: d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("params"),
                contents: bytemuck::bytes_of(&gp),
                usage: wgpu::BufferUsages::UNIFORM,
            }),
            lut: d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tone lut"),
                contents: bytemuck::cast_slice(&p.tone_lut),
                usage: wgpu::BufferUsages::STORAGE,
            }),
            tmp_planes: [scratch.tmp_planes[0].as_ref().expect("allocated above"), scratch.tmp_planes[1].as_ref().expect("allocated above")],
            planes: planes_buffer,
            masks: d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("masks"),
                contents: bytemuck::bytes_of(&*masks),
                usage: wgpu::BufferUsages::UNIFORM,
            }),
        };
        let rgba_size = pixels * 4;
        let float_size = if with_floats { pixels * 24 } else { 16 };
        let storage = |label, size| {
            d.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false })
        };
        let readback = |label, size| {
            d.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
        };
        let out_rgba = storage("rgba8", rgba_size);
        let out_f32 = storage("floats", float_size);
        let read_rgba = readback("rgba8 read", rgba_size);
        let read_f32 = if with_floats { Some(readback("floats read", float_size)) } else { None };

        let mut encoder = d.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("develop") });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("develop"), timestamp_writes: None });
            // The image the next pass reads: the source, then the scratch images in turn.
            let mut input = &src.buffer;
            let mut next_image = images.iter().copied().cycle();
            for (k, segment) in segments.iter().enumerate() {
                match segment.first {
                    Stage::Linear => {}
                    Stage::Tone => {
                        if p.noise_reduction_active() {
                            let out = next_image.next().expect("noise reduction has a scratch image");
                            let b = [(binding::PARAMS, &frame.params), (binding::IMG_IN, input), (binding::IMG_OUT, out)];
                            self.dispatch(&mut pass, &self.pipelines.noise_reduction, &b, (w, h));
                            input = out;
                        }
                        if p.dark_channel_needed() {
                            self.reduced_plane(&mut pass, &frame, &self.pipelines.dark_downsample, input, layout.dark, DARK_CHANNEL_SIGMA);
                        }
                    }
                    Stage::Color => {
                        if p.clarity != 0.0 {
                            self.reduced_plane(&mut pass, &frame, &self.pipelines.luma_downsample, input, layout.clarity, blur_plan(p.clarity_sigma).1);
                        }
                        if p.texture != 0.0 {
                            self.reduced_plane(&mut pass, &frame, &self.pipelines.luma_downsample, input, layout.texture, blur_plan(p.texture_sigma).1);
                        }
                    }
                    Stage::Masks => {
                        self.reduced_plane(&mut pass, &frame, &self.pipelines.luma_downsample, input, layout.mask_clarity, blur_plan(p.clarity_sigma).1);
                    }
                    Stage::Creative => {
                        let specs = p.creative.light_specs();
                        for (spec, &info) in specs.as_array().into_iter().zip(layout.light.as_array()) {
                            if let Some(spec) = spec {
                                self.light_buffer(&mut pass, &frame, input, info, *spec);
                            }
                        }
                    }
                    Stage::Final => {
                        self.reduced_plane(&mut pass, &frame, &self.pipelines.luma_downsample, input, layout.sharpen, blur_plan(p.sharpen_sigma).1);
                    }
                }
                let args = self.args_buffer(PassArgs::new([segment.first as u32, segment.last as u32, 0, 0]));
                let common = [(binding::PARAMS, &frame.params), (binding::PASS_ARGS, &args), (binding::IMG_IN, input), (binding::LUT, &frame.lut), (binding::PLANES, frame.planes), (binding::MASKS, &frame.masks)];
                if k + 1 == segments.len() {
                    let b = [&common[..], &[(binding::OUT_RGBA8, &out_rgba), (binding::OUT_F32, &out_f32)]].concat();
                    self.dispatch(&mut pass, &self.pipelines.develop_to_output, &b, (w, h));
                } else {
                    let out = next_image.next().expect("a pass before the last has a scratch image");
                    let b = [&common[..], &[(binding::IMG_OUT, out)]].concat();
                    self.dispatch(&mut pass, &self.pipelines.develop_to_image, &b, (w, h));
                    input = out;
                }
            }
        }
        encoder.copy_buffer_to_buffer(&out_rgba, 0, &read_rgba, 0, rgba_size);
        if let Some(rf) = &read_f32 {
            encoder.copy_buffer_to_buffer(&out_f32, 0, rf, 0, float_size);
        }
        self.queue.submit([encoder.finish()]);

        let (tx, rx) = mpsc::channel();
        let tx2 = tx.clone();
        read_rgba.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let mut waits = 1;
        if let Some(rf) = &read_f32 {
            rf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx2.send(r);
            });
            waits += 1;
        }
        d.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).map_err(|e| GpuError::Readback(e.to_string()))?;
        for _ in 0..waits {
            rx.recv().map_err(|e| GpuError::Readback(e.to_string()))?.map_err(|e| GpuError::Readback(e.to_string()))?;
        }
        let compute_ms = start.elapsed().as_secs_f64() * 1e3;

        let read_start = Instant::now();
        let rgba8 = read_rgba.slice(..).get_mapped_range().map_err(|e| GpuError::Readback(e.to_string()))?.to_vec();
        let (mut encoded, mut output) = (Vec::new(), Vec::new());
        if let Some(rf) = &read_f32 {
            let view = rf.slice(..).get_mapped_range().map_err(|e| GpuError::Readback(e.to_string()))?;
            let floats: &[f32] = bytemuck::cast_slice(&view);
            encoded.reserve(pixels as usize * 3);
            output.reserve(pixels as usize * 3);
            for px in floats.chunks_exact(6) {
                encoded.extend_from_slice(&px[0..3]);
                output.extend_from_slice(&px[3..6]);
            }
        }
        let readback_ms = read_start.elapsed().as_secs_f64() * 1e3;
        Ok(GpuOutput { width: w, height: h, rgba8, encoded, output, timings: GpuTimings { compute_ms, readback_ms } })
    }

    fn args_buffer(&self, args: PassArgs) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("pass args"), contents: bytemuck::bytes_of(&args), usage: wgpu::BufferUsages::UNIFORM })
    }

    /// Runs `pipeline` over a `size.0` × `size.1` grid with exactly the bindings its entry point
    /// uses (the pipelines have automatic layouts).
    fn dispatch(&self, pass: &mut wgpu::ComputePass<'_>, pipeline: &wgpu::ComputePipeline, bindings: &[(u32, &wgpu::Buffer)], size: (u32, u32)) {
        let entries: Vec<wgpu::BindGroupEntry> = bindings.iter().map(|&(binding, buffer)| wgpu::BindGroupEntry { binding, resource: buffer.as_entire_binding() }).collect();
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries: &entries });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(size.0.div_ceil(16), size.1.div_ceil(16), 1);
    }

    /// Downsamples `input` with `downsample` (block luma or dark channel) and blurs the result
    /// with `sigma` (in plane pixels) into its place in the planes buffer.
    fn reduced_plane(&self, pass: &mut wgpu::ComputePass<'_>, frame: &Frame, downsample: &wgpu::ComputePipeline, input: &wgpu::Buffer, info: PlaneInfo, sigma: f64) {
        let args = self.args_buffer(PassArgs::plane([info.factor, 0, 0, 0], 0, 0, info.width, info.height));
        let b = [(binding::PARAMS, &frame.params), (binding::PASS_ARGS, &args), (binding::IMG_IN, input), (binding::PLANE_OUT, frame.tmp_planes[0])];
        self.dispatch(pass, downsample, &b, (info.width, info.height));
        self.blur_plane(pass, frame, 0, info.offset as u64, info, sigma);
    }

    /// Makes a light buffer of the creative looks from `input`: the spread part of each pixel,
    /// block-averaged into three planes, each blurred into its place in the planes buffer.
    fn light_buffer(&self, pass: &mut wgpu::ComputePass<'_>, frame: &Frame, input: &wgpu::Buffer, info: PlaneInfo, spec: LightSpec) {
        let args = self.args_buffer(PassArgs::plane([info.factor, spec.spread as u32, 0, 0], 0, 0, info.width, info.height));
        let b = [(binding::PARAMS, &frame.params), (binding::PASS_ARGS, &args), (binding::IMG_IN, input), (binding::PLANE_OUT, frame.tmp_planes[0])];
        self.dispatch(pass, &self.pipelines.light_downsample, &b, (info.width, info.height));
        let sigma = blur_plan(spec.sigma).1;
        for channel in 0..3 {
            self.blur_plane(pass, frame, channel * info.len(), info.offset as u64 + channel * info.len(), info, sigma);
        }
    }

    /// Separable Gaussian blur of the plane at `input` (in floats) of the first work buffer into
    /// the planes buffer at `output`; `info` gives the plane's size.
    fn blur_plane(&self, pass: &mut wgpu::ComputePass<'_>, frame: &Frame, input: u64, output: u64, info: PlaneInfo, sigma: f64) {
        let size = (info.width, info.height);
        let [tmp_a, tmp_b] = frame.tmp_planes;
        let weights = gaussian_kernel(sigma);
        let mut kernel = [[0.0f32; 4]; KERNEL_VECTORS];
        for (i, &wt) in weights.iter().enumerate() {
            kernel[i / 4][i % 4] = wt;
        }
        let radius = (weights.len() / 2) as u32;
        let horizontal = self.args_buffer(PassArgs { kernel, ..PassArgs::plane([radius, 0, 0, 0], input, 0, info.width, info.height) });
        let vertical = self.args_buffer(PassArgs { kernel, ..PassArgs::plane([radius, 1, 0, 0], 0, output, info.width, info.height) });
        let b = [(binding::PASS_ARGS, &horizontal), (binding::PLANE_IN, tmp_a), (binding::PLANE_OUT, tmp_b)];
        self.dispatch(pass, &self.pipelines.blur, &b, size);
        let b = [(binding::PASS_ARGS, &vertical), (binding::PLANE_IN, tmp_b), (binding::PLANE_OUT, frame.planes)];
        self.dispatch(pass, &self.pipelines.blur, &b, size);
    }
}

/// Makes `slot` a storage buffer of at least `size` bytes, keeping the current one if it fits.
/// Returns whether it made a new one.
fn ensure_buffer(device: &wgpu::Device, slot: &mut Option<wgpu::Buffer>, label: &str, size: u64) -> bool {
    if slot.as_ref().is_some_and(|b| b.size() >= size) {
        return false;
    }
    let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
    *slot = Some(device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false }));
    true
}
