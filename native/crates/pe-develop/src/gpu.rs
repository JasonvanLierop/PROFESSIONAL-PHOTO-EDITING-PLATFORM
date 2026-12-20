//! GPU renderer (wgpu: Metal on macOS/iOS, Vulkan on Linux/Android, DirectX 12 on Windows).
//! Runs the shaders in shaders/, which must match the CPU reference renderer in cpu/.
//!
//! The source image is uploaded once ([`GpuRenderer::set_source`]); each render only uploads the
//! parameters and the tone LUT. Without blur-based settings a render is one dispatch plus the
//! read-back; each blur pass (noise reduction, dehaze, clarity, texture, mask clarity, the light
//! buffers of the creative looks, sharpening, the background estimates) adds its own dispatches,
//! in the order of pipeline.rs. Mask planes (brush strokes, AI selections) are uploaded when they
//! change.
//!
//! Retouch spots are drawn on the CPU, as in the web app: the first render with spots reads the
//! source back once, and every render uploads only the patches around the spots that changed
//! (see retouch/). The source on the GPU is then the retouched one.
//!
//! Images of any size render: a render whose buffers would exceed the GPU's binding limit is done
//! in tiles (gpu/tiles.rs) with the same result, and a source larger than one buffer is kept in
//! bands of rows.

mod planes;
mod tiles;

use std::sync::mpsc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::background::Replacement;
use crate::color::{conversion_matrix, ColorSpace, Mat3, Vec3};
use crate::cpu::dehaze::{estimate_atmosphere, stats_proxy, NO_ATMOSPHERE, STATS_PROXY_SIZE};
use crate::cpu::filters::{gaussian_kernel, MAX_KERNEL_RADIUS};
use crate::masks::settings::{MAX_COMPONENTS, MAX_MASKS};
use crate::params::{GradeParams, RenderParams, MAX_POINT_COLORS};
use crate::pipeline::{Segment, Stage};
use crate::retouch::{RetouchPatcher, RetouchSpot};
use crate::tone_lut::LUT_SIZE;
use crate::LinearImage;
use planes::{PlaneInfo, PlaneLayout, PlanePass, PlaneSlot, Reduce};
use tiles::{owned_blocks, source_rect, Rect, TilePlan, MIN_TILE_EDGE, ONE_PIECE_PIXELS, SHARED_FACTOR, TILE_EDGE};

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
    include_str!("shaders/background.wgsl"),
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
/// Floats per pixel of the float output: encoded working RGB, output RGB and alpha.
const FLOAT_OUTPUT_FLOATS: usize = 7;
const FLOAT_OUTPUT_BYTES_PER_PIXEL: u64 = FLOAT_OUTPUT_FLOATS as u64 * 4;
/// Largest piece of the source read back at once for retouching.
const READBACK_CHUNK: u64 = 64 << 20;

/// `PassArgs` in develop.wgsl: the arguments of one dispatch.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PassArgs {
    mode: [u32; 4],
    plane: [u32; 4],
    region: [u32; 4],
    kernel: [[f32; 4]; KERNEL_VECTORS],
}

const KERNEL_VECTORS: usize = (2 * MAX_KERNEL_RADIUS + 1).div_ceil(4);

impl PassArgs {
    /// A develop or noise reduction pass computing the image pixels `region`.
    fn pixels(mode: [u32; 4], region: Rect) -> Self {
        PassArgs { mode, region: region.to_array(), ..Zeroable::zeroed() }
    }

    /// A pass over a plane of `width` × `height`, reading at `input` and writing at `output`.
    fn plane(mode: [u32; 4], input: u64, output: u64, width: u32, height: u32) -> Self {
        PassArgs { mode, plane: [input as u32, output as u32, width, height], ..Zeroable::zeroed() }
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
    background: [u32; 4],
    background_color: [f32; 4],
    background_edge_plane: PlaneInfo,
    background_blur_plane: PlaneInfo,
    window: [u32; 4],
    src_window: [u32; 4],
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
    /// The parameters of a render; each window fills in its windows and planes.
    fn new(p: &RenderParams, layout: &PlaneLayout, to_output: &Mat3, with_floats: bool, atmosphere: Vec3) -> Self {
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
            dark_plane: PlaneInfo::default(),
            clarity_plane: PlaneInfo::default(),
            texture_plane: PlaneInfo::default(),
            sharpen_plane: PlaneInfo::default(),
            mask_clarity_plane: PlaneInfo::default(),
            creative_flags: [cr.is_active() as u32, (cr.tilt_sigma > 0.0) as u32, 0, 0],
            creative_amounts: [cr.glow_amount as f32, cr.halation_amount as f32, cr.soft_amount as f32, cr.leak_amount as f32],
            creative_extra: [cr.flare_amount as f32, cr.duo_amount as f32, cr.glow_threshold as f32, cr.tilt_half as f32],
            leak_color: vec3(cr.leak_color, 0.0),
            light_dirs: [cr.leak_dir[0] as f32, cr.leak_dir[1] as f32, cr.flare_center[0] as f32, cr.flare_center[1] as f32],
            tilt: [cr.tilt_center[0] as f32, cr.tilt_center[1] as f32, cr.tilt_normal[0] as f32, cr.tilt_normal[1] as f32],
            duo_shadow: vec3(cr.duo_shadow, 0.0),
            duo_highlight: vec3(cr.duo_highlight, 0.0),
            glow_plane: PlaneInfo::default(),
            halation_plane: PlaneInfo::default(),
            soft_plane: PlaneInfo::default(),
            tilt_near_plane: PlaneInfo::default(),
            tilt_far_plane: PlaneInfo::default(),
            background: p.background.as_ref().map_or([0; 4], |bg| {
                let subject = &bg.subject;
                [bg.replacement as u32, layout.offset_of(subject), subject.width(), subject.height()]
            }),
            background_color: p.background.as_ref().map_or([0.0; 4], |bg| vec3(bg.color, 0.0)),
            background_edge_plane: PlaneInfo::default(),
            background_blur_plane: PlaneInfo::default(),
            window: [0; 4],
            src_window: [0; 4],
        }
    }

    fn set_plane(&mut self, slot: PlaneSlot, info: PlaneInfo) {
        let field = match slot {
            PlaneSlot::Dark => &mut self.dark_plane,
            PlaneSlot::Clarity => &mut self.clarity_plane,
            PlaneSlot::Texture => &mut self.texture_plane,
            PlaneSlot::MaskClarity => &mut self.mask_clarity_plane,
            PlaneSlot::Glow => &mut self.glow_plane,
            PlaneSlot::Halation => &mut self.halation_plane,
            PlaneSlot::Soft => &mut self.soft_plane,
            PlaneSlot::TiltNear => &mut self.tilt_near_plane,
            PlaneSlot::TiltFar => &mut self.tilt_far_plane,
            PlaneSlot::Sharpen => &mut self.sharpen_plane,
            PlaneSlot::BackgroundEdge => &mut self.background_edge_plane,
            PlaneSlot::BackgroundBlur => &mut self.background_blur_plane,
        };
        *field = info;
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
    /// Even in the smallest tiles, a buffer of this render would exceed the GPU's binding limit
    /// (`limit`, in bytes).
    TooLarge { width: u32, height: u32, limit: u64 },
    NoSource,
    Readback(String),
}

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GpuError::NoAdapter(e) => write!(f, "no GPU adapter: {e}"),
            GpuError::Device(e) => write!(f, "GPU device: {e}"),
            GpuError::TooLarge { width, height, limit } => {
                write!(f, "an image of {width} × {height} pixels does not fit this GPU's buffer limit ({} MiB), even in tiles", limit >> 20)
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
    /// The pixels in bands of `rows_per_band` rows, each within the binding limit: one band
    /// unless the source is larger than one buffer may be.
    bands: Vec<wgpu::Buffer>,
    rows_per_band: u32,
    /// Small CPU copy for image statistics (dehaze atmosphere), as in the web app: of the
    /// original, also when the source is retouched.
    proxy: LinearImage,
    /// While the source is retouched: the original and the spots drawn.
    retouch: Option<SourceRetouch>,
}

struct SourceRetouch {
    original: LinearImage,
    patcher: RetouchPatcher,
}

/// One compute pipeline per entry point of the shaders.
struct Pipelines {
    develop_to_image: wgpu::ComputePipeline,
    develop_to_output: wgpu::ComputePipeline,
    noise_reduction: wgpu::ComputePipeline,
    dark_downsample: wgpu::ComputePipeline,
    luma_downsample: wgpu::ComputePipeline,
    light_downsample: wgpu::ComputePipeline,
    background_downsample: wgpu::ComputePipeline,
    blur: wgpu::ComputePipeline,
}

/// Work buffers, kept between renders and grown when a render needs more.
#[derive(Default)]
struct Scratch {
    /// Encoded images between passes (ping-pong), one window each.
    images: [Option<wgpu::Buffer>; 2],
    /// The part of a source in bands that a window reads.
    source: Option<wgpu::Buffer>,
    /// One channel of a plane between the horizontal and the vertical blur.
    tmp_plane: Option<wgpu::Buffer>,
    /// The planes the stages read (see [`PlaneLayout`]), reduced and blurred in place.
    planes: Option<wgpu::Buffer>,
}

/// How renders are tiled when a test forces it (see [`GpuRenderer::force_tiles`]).
#[derive(Clone, Copy)]
struct Tiling {
    edge: u32,
    shared_factor: u32,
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
    forced_tiling: Option<Tiling>,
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
    /// With `with_floats`, where the background is removed: straight alpha per pixel (RGBA8
    /// always carries it).
    pub alpha: Option<Vec<f32>>,
    pub timings: GpuTimings,
    /// The number of tiles the render was split into (1: in one piece).
    pub tiles: usize,
}

/// What every window of one render shares.
struct Job<'a> {
    p: &'a RenderParams,
    plan: &'a TilePlan,
    segments: Vec<Segment>,
    /// Scratch images the passes cycle through.
    image_count: usize,
    /// The render's parameters; each window fills in its windows and planes.
    params: GpuParams,
    lut: wgpu::Buffer,
    masks: wgpu::Buffer,
    /// The results of one tile.
    out_rgba: wgpu::Buffer,
    out_f32: wgpu::Buffer,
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
            background_downsample: pipeline("background_downsample"),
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
            forced_tiling: None,
        })
    }

    /// Name and backend of the GPU, e.g. "Apple M1 (Metal)".
    pub fn adapter_name(&self) -> String {
        format!("{} ({:?})", self.adapter_info.name, self.adapter_info.backend)
    }

    /// Tests only: renders in tiles of at most `edge` × `edge` pixels, even an image that fits in
    /// one piece, and makes the planes downsampled by `shared_factor` or more once for the whole
    /// image (the others per tile). Sources set afterwards are kept in bands of `edge` rows.
    #[doc(hidden)]
    pub fn force_tiles(&mut self, edge: u32, shared_factor: u32) {
        self.forced_tiling = Some(Tiling { edge: edge.max(MIN_TILE_EDGE), shared_factor: shared_factor.max(1) });
    }

    /// Uploads the linear source image, in bands of rows when it is larger than one buffer may
    /// be. Kept on the GPU until replaced.
    pub fn set_source(&mut self, image: &LinearImage) -> Result<(), GpuError> {
        if image.width == 0 || image.height == 0 {
            return Err(GpuError::NoSource);
        }
        let row_bytes = image.width as u64 * IMAGE_BYTES_PER_PIXEL;
        if row_bytes > self.max_binding {
            return Err(GpuError::TooLarge { width: image.width, height: image.height, limit: self.max_binding });
        }
        let max_rows = self.forced_tiling.map_or(u64::MAX, |t| t.edge as u64);
        let rows_per_band = (self.max_binding / row_bytes).min(max_rows).min(image.height as u64) as u32;
        let bands = image
            .data
            .chunks(rows_per_band as usize * image.width as usize * 4)
            .map(|band| {
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("source"),
                    contents: bytemuck::cast_slice(band),
                    // Copied from when read back, written to by retouch patches.
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                })
            })
            .collect();
        let proxy = stats_proxy(image, STATS_PROXY_SIZE).into_owned();
        self.source = Some(Source { width: image.width, height: image.height, bands, rows_per_band, proxy, retouch: None });
        Ok(())
    }

    /// Draws `spots` on the source (validated, see [`RenderParams::retouch`]): uploads the
    /// patches around the spots that changed since the last render. The first spots read the
    /// original back; once no spot is left, the source is the original again and the CPU copy is
    /// dropped.
    fn update_retouch(&mut self, spots: &[RetouchSpot]) -> Result<(), GpuError> {
        let src = self.source.as_mut().ok_or(GpuError::NoSource)?;
        if src.retouch.is_none() {
            if spots.is_empty() {
                return Ok(());
            }
            let original = read_source(&self.device, &self.queue, src)?;
            src.retouch = Some(SourceRetouch { original, patcher: RetouchPatcher::default() });
        }
        let retouch = src.retouch.as_mut().expect("set above");
        for patch in retouch.patcher.update(&retouch.original, spots) {
            for (y, row) in patch.rows() {
                let (band, row_in_band) = (y as u32 / src.rows_per_band, y as u32 % src.rows_per_band);
                let offset = (row_in_band as u64 * src.width as u64 + patch.rect.x0 as u64) * IMAGE_BYTES_PER_PIXEL;
                self.queue.write_buffer(&src.bands[band as usize], offset, bytemuck::cast_slice(row));
            }
        }
        if spots.is_empty() {
            src.retouch = None;
        }
        Ok(())
    }

    /// Renders the uploaded source. `with_floats` also returns the float results. A render too
    /// large for the GPU's buffers in one piece is done in tiles, with the same result.
    pub fn render(&mut self, p: &RenderParams, output_space: ColorSpace, with_floats: bool) -> Result<GpuOutput, GpuError> {
        let src = self.source.as_ref().ok_or(GpuError::NoSource)?;
        p.assert_source_size(src.width, src.height);
        let start = Instant::now();
        self.update_retouch(&p.retouch)?;
        let src = self.source.as_ref().ok_or(GpuError::NoSource)?;
        let atmosphere = if p.dehaze != 0.0 { estimate_atmosphere(&src.proxy, &p.linear_matrix) } else { NO_ATMOSPHERE };
        let plan = self.plan(p, with_floats)?;
        self.prepare_buffers(p, &plan);
        let job = self.job(p, &plan, output_space, with_floats, atmosphere);
        for stage in plan.sweeps() {
            self.make_shared_planes(&job, stage);
        }

        let readback = |label, size| {
            let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
            self.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
        };
        let read_rgba = readback("rgba8 read", plan.max_tile * 4);
        let read_f32 = with_floats.then(|| readback("floats read", plan.max_tile * FLOAT_OUTPUT_BYTES_PER_PIXEL));
        let removed = p.background.as_ref().is_some_and(|bg| bg.replacement == Replacement::Remove);
        let mut results = Results::new(plan.width, plan.height, with_floats, removed);
        let mut readback_ms = 0.0;
        for &tile in &plan.tiles {
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("develop") });
            self.encode_tile(&mut encoder, &job, tile, None);
            let reads: Vec<(&wgpu::Buffer, &wgpu::Buffer, u64)> =
                [(&job.out_rgba, &read_rgba, 4)].into_iter().chain(read_f32.as_ref().map(|rf| (&job.out_f32, rf, FLOAT_OUTPUT_BYTES_PER_PIXEL))).map(|(from, to, bpp)| (from, to, tile.area() * bpp)).collect();
            for &(from, to, bytes) in &reads {
                encoder.copy_buffer_to_buffer(from, 0, to, 0, bytes);
            }
            self.queue.submit([encoder.finish()]);
            map_for_reading(&self.device, reads.iter().map(|&(_, to, bytes)| (to, bytes)))?;

            let t = Instant::now();
            let view = |buffer: &wgpu::Buffer, bytes| buffer.slice(..bytes).get_mapped_range().map_err(|e| GpuError::Readback(e.to_string()));
            {
                let rgba = view(&read_rgba, tile.area() * 4)?;
                let floats = read_f32.as_ref().map(|rf| view(rf, tile.area() * FLOAT_OUTPUT_BYTES_PER_PIXEL)).transpose()?;
                results.add(tile, &rgba, floats.as_ref().map(|f| bytemuck::cast_slice(f)));
            }
            for &(_, to, _) in &reads {
                to.unmap();
            }
            readback_ms += t.elapsed().as_secs_f64() * 1e3;
        }
        let compute_ms = start.elapsed().as_secs_f64() * 1e3 - readback_ms;
        let Results { rgba8, encoded, output, alpha, .. } = results;
        Ok(GpuOutput { width: plan.width, height: plan.height, rgba8, encoded, output, alpha, timings: GpuTimings { compute_ms, readback_ms }, tiles: plan.tiles.len() })
    }

    /// How to split a render of `p`: in one piece when its output has at most
    /// [`ONE_PIECE_PIXELS`] and its buffers fit the binding limit, else in tiles of
    /// [`TILE_EDGE`] pixels, made smaller until their buffers fit.
    fn plan(&self, p: &RenderParams, with_floats: bool) -> Result<TilePlan, GpuError> {
        let (width, height) = p.output_size();
        if self.forced_tiling.is_none() && width as u64 * height as u64 <= ONE_PIECE_PIXELS {
            let plan = TilePlan::one_piece(p);
            if self.fits(p, &plan, with_floats) {
                return Ok(plan);
            }
        }
        let Tiling { mut edge, shared_factor } = self.forced_tiling.unwrap_or(Tiling { edge: TILE_EDGE, shared_factor: SHARED_FACTOR });
        loop {
            let plan = TilePlan::new(p, edge, shared_factor);
            if self.fits(p, &plan, with_floats) {
                return Ok(plan);
            }
            if edge <= MIN_TILE_EDGE {
                return Err(GpuError::TooLarge { width, height, limit: self.max_binding });
            }
            edge = (edge * 3 / 4).max(MIN_TILE_EDGE);
        }
    }

    /// Whether every buffer a render with `plan` binds fits the binding limit.
    fn fits(&self, p: &RenderParams, plan: &TilePlan, with_floats: bool) -> bool {
        let output = if with_floats { FLOAT_OUTPUT_BYTES_PER_PIXEL } else { 4 };
        let source = if self.banded_source() { plan.max_source(&p.geometry) * IMAGE_BYTES_PER_PIXEL } else { 0 };
        let buffers = [plan.max_window * IMAGE_BYTES_PER_PIXEL, source, plan.max_tile * output, plan.layout.len * 4, plan.max_plane * 4];
        buffers.into_iter().all(|bytes| bytes <= self.max_binding)
    }

    /// Whether the source is in more than one band (then each window copies the part it reads).
    fn banded_source(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.bands.len() > 1)
    }

    /// Makes the work buffers large enough for `plan` and uploads the mask planes if they changed.
    fn prepare_buffers(&mut self, p: &RenderParams, plan: &TilePlan) {
        let source_bytes = if self.banded_source() { plan.max_source(&p.geometry) * IMAGE_BYTES_PER_PIXEL } else { 0 };
        let d = &self.device;
        let scratch = &mut self.scratch;
        for slot in &mut scratch.images[..image_count(p)] {
            ensure_buffer(d, slot, "image", plan.max_window * IMAGE_BYTES_PER_PIXEL);
        }
        if source_bytes > 0 {
            ensure_buffer(d, &mut scratch.source, "source window", source_bytes);
        }
        // Even unused, a binding needs a buffer: planes never drop below 16 bytes.
        ensure_buffer(d, &mut scratch.tmp_plane, "plane", (plan.max_plane * 4).max(16));
        if ensure_buffer(d, &mut scratch.planes, "planes", (plan.layout.len * 4).max(16)) {
            self.uploaded_planes.clear();
        }
        let planes = scratch.planes.as_ref().expect("allocated above");
        let upload_key = plan.layout.upload_key();
        if upload_key != self.uploaded_planes {
            for (plane, info) in &plan.layout.uploaded {
                self.queue.write_buffer(planes, info.offset as u64 * 4, bytemuck::cast_slice(plane.data()));
            }
            self.uploaded_planes = upload_key;
        }
    }

    fn job<'a>(&self, p: &'a RenderParams, plan: &'a TilePlan, output_space: ColorSpace, with_floats: bool, atmosphere: Vec3) -> Job<'a> {
        debug_assert_eq!(p.tone_lut.len(), LUT_SIZE * 4);
        let to_output = conversion_matrix(ColorSpace::Rec2020, output_space);
        let output = |label, size| {
            let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
            self.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
        };
        let float_bytes = if with_floats { plan.max_tile * FLOAT_OUTPUT_BYTES_PER_PIXEL } else { 16 };
        Job {
            p,
            plan,
            segments: p.segments(),
            image_count: image_count(p),
            params: GpuParams::new(p, &plan.layout, &to_output, with_floats, atmosphere),
            lut: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tone lut"),
                contents: bytemuck::cast_slice(&p.tone_lut),
                usage: wgpu::BufferUsages::STORAGE,
            }),
            masks: self.uniform("masks", bytemuck::bytes_of(&*GpuMasks::new(p, &plan.layout))),
            out_rgba: output("rgba8", plan.max_tile * 4),
            out_f32: output("floats", float_bytes),
        }
    }

    /// Makes the shared planes reduced before `stage`: each tile renders the stages before it and
    /// reduces the blocks that start in it, then each plane is blurred whole.
    fn make_shared_planes(&self, job: &Job, stage: Stage) {
        for &tile in &job.plan.tiles {
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("shared planes") });
            self.encode_tile(&mut encoder, job, tile, Some(stage));
            self.queue.submit([encoder.finish()]);
        }
        let plan = job.plan;
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("shared planes blur") });
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("shared planes blur"), timestamp_writes: None });
            for (pass, &offset) in plan.passes.iter().zip(&plan.layout.offsets).filter(|(pass, _)| pass.shared && pass.stage == stage) {
                self.blur_plane(&mut cpass, pass, pass.whole(offset, plan.width, plan.height));
            }
        }
        self.queue.submit([encoder.finish()]);
    }

    /// Encodes one window of a render around `tile`: every segment, writing the tile's results
    /// (`until` None); or, in a sweep, the segments before `until`, then the tile's blocks of the
    /// shared planes made there.
    fn encode_tile(&self, encoder: &mut wgpu::CommandEncoder, job: &Job, tile: Rect, until: Option<Stage>) {
        let (p, plan) = (job.p, job.plan);
        let window = plan.window(tile, until);
        let (source, src_window) = self.source_window(encoder, p, window);
        let planes: Vec<(&PlanePass, PlaneInfo)> = plan.passes.iter().zip(&plan.layout.offsets).map(|(pass, &offset)| (pass, pass.info(offset, window, plan.width, plan.height))).collect();
        let mut gp = job.params;
        gp.window = window.to_array();
        gp.src_window = src_window.to_array();
        for &(pass, info) in &planes {
            gp.set_plane(pass.slot, info);
        }
        let params = self.uniform("params", bytemuck::bytes_of(&gp));
        let scratch = &self.scratch;
        let planes_buffer = scratch.planes.as_ref().expect("allocated by prepare_buffers");
        let images: Vec<&wgpu::Buffer> = scratch.images[..job.image_count].iter().map(|b| b.as_ref().expect("allocated by prepare_buffers")).collect();

        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("develop"), timestamp_writes: None });
        // The image the next pass reads: the source, then the scratch images in turn.
        let mut input = source;
        let mut next_image = images.iter().copied().cycle();
        for (k, segment) in job.segments.iter().enumerate() {
            let stage = segment.first;
            if k > 0 {
                if stage == Stage::Tone && p.noise_reduction_active() {
                    let out = next_image.next().expect("noise reduction has a scratch image");
                    let args = self.uniform("pass args", bytemuck::bytes_of(&PassArgs::pixels([0; 4], window)));
                    let b = [(binding::PARAMS, &params), (binding::PASS_ARGS, &args), (binding::IMG_IN, input), (binding::IMG_OUT, out)];
                    self.dispatch(&mut cpass, &self.pipelines.noise_reduction, &b, (window.width, window.height));
                    input = out;
                }
                // A sweep reduces its shared planes; the other windows make the planes that are
                // not shared, and read the shared ones.
                let sweep_ends = until == Some(stage);
                for &(pass, info) in planes.iter().filter(|(pass, _)| pass.stage == stage) {
                    match (sweep_ends, pass.shared) {
                        (true, true) => {
                            let blocks = owned_blocks(tile, pass.factor);
                            if blocks[2] > 0 && blocks[3] > 0 {
                                self.downsample(&mut cpass, &params, pass.reduce, input, info, blocks);
                            }
                        }
                        (false, false) => self.window_plane(&mut cpass, &params, pass, info, input),
                        _ => {}
                    }
                }
                if sweep_ends {
                    return;
                }
            }
            let mode = [segment.first as u32, segment.last as u32, 0, 0];
            let common = [(binding::PARAMS, &params), (binding::IMG_IN, input), (binding::LUT, &job.lut), (binding::PLANES, planes_buffer), (binding::MASKS, &job.masks)];
            if k + 1 == job.segments.len() && until.is_none() {
                let args = self.uniform("pass args", bytemuck::bytes_of(&PassArgs::pixels(mode, tile)));
                let b = [&common[..], &[(binding::PASS_ARGS, &args), (binding::OUT_RGBA8, &job.out_rgba), (binding::OUT_F32, &job.out_f32)]].concat();
                self.dispatch(&mut cpass, &self.pipelines.develop_to_output, &b, (tile.width, tile.height));
            } else {
                let out = next_image.next().expect("a pass before the last has a scratch image");
                let args = self.uniform("pass args", bytemuck::bytes_of(&PassArgs::pixels(mode, window)));
                let b = [&common[..], &[(binding::PASS_ARGS, &args), (binding::IMG_OUT, out)]].concat();
                self.dispatch(&mut cpass, &self.pipelines.develop_to_image, &b, (window.width, window.height));
                input = out;
            }
        }
    }

    /// The buffer the first pass of `window` reads, and the source pixels it holds. A source in
    /// one band is read where it is; from a source in bands, the rows of the part the window
    /// reads are copied into the scratch source buffer.
    fn source_window(&self, encoder: &mut wgpu::CommandEncoder, p: &RenderParams, window: Rect) -> (&wgpu::Buffer, Rect) {
        let src = self.source.as_ref().expect("render checked the source");
        if let [band] = src.bands.as_slice() {
            return (band, Rect { x: 0, y: 0, width: src.width, height: src.height });
        }
        let part = source_rect(&p.geometry, window);
        let buffer = self.scratch.source.as_ref().expect("allocated by prepare_buffers");
        let row_bytes = part.width as u64 * IMAGE_BYTES_PER_PIXEL;
        for (i, y) in (part.y..part.bottom()).enumerate() {
            let (band, row) = (y / src.rows_per_band, y % src.rows_per_band);
            let offset = (row as u64 * src.width as u64 + part.x as u64) * IMAGE_BYTES_PER_PIXEL;
            encoder.copy_buffer_to_buffer(&src.bands[band as usize], offset, buffer, i as u64 * row_bytes, row_bytes);
        }
        (buffer, part)
    }

    fn uniform(&self, label: &str, contents: &[u8]) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage: wgpu::BufferUsages::UNIFORM })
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

    /// Makes a plane from the window's image: its blocks reduced into the plane's place, then
    /// blurred there.
    fn window_plane(&self, cpass: &mut wgpu::ComputePass<'_>, params: &wgpu::Buffer, pass: &PlanePass, info: PlaneInfo, input: &wgpu::Buffer) {
        let blocks = [info.origin[0], info.origin[1], info.width, info.height];
        self.downsample(cpass, params, pass.reduce, input, info, blocks);
        self.blur_plane(cpass, pass, info);
    }

    /// Reduces `blocks` (first block x, y; blocks across, down) of the image in `input` into the
    /// plane `info` of the planes buffer.
    fn downsample(&self, cpass: &mut wgpu::ComputePass<'_>, params: &wgpu::Buffer, reduce: Reduce, input: &wgpu::Buffer, info: PlaneInfo, blocks: [u32; 4]) {
        let (pipeline, spread) = match reduce {
            Reduce::Luma => (&self.pipelines.luma_downsample, 0),
            Reduce::DarkChannel => (&self.pipelines.dark_downsample, 0),
            Reduce::Light(spread) => (&self.pipelines.light_downsample, spread as u32),
            Reduce::Background => (&self.pipelines.background_downsample, 0),
        };
        let planes = self.scratch.planes.as_ref().expect("allocated by prepare_buffers");
        let mode = [info.factor, spread, info.origin[0], info.origin[1]];
        let args = PassArgs { region: blocks, ..PassArgs::plane(mode, 0, info.offset as u64, info.width, info.height) };
        let args = self.uniform("pass args", bytemuck::bytes_of(&args));
        let b = [(binding::PARAMS, params), (binding::PASS_ARGS, &args), (binding::IMG_IN, input), (binding::PLANE_OUT, planes)];
        self.dispatch(cpass, pipeline, &b, (blocks[2], blocks[3]));
    }

    /// Separable Gaussian blur, in place, of each channel of the plane `info` of the planes
    /// buffer, through the work buffer.
    fn blur_plane(&self, cpass: &mut wgpu::ComputePass<'_>, pass: &PlanePass, info: PlaneInfo) {
        let tmp = self.scratch.tmp_plane.as_ref().expect("allocated by prepare_buffers");
        let planes = self.scratch.planes.as_ref().expect("allocated by prepare_buffers");
        let weights = gaussian_kernel(pass.sigma);
        let mut kernel = [[0.0f32; 4]; KERNEL_VECTORS];
        for (i, &wt) in weights.iter().enumerate() {
            kernel[i / 4][i % 4] = wt;
        }
        let radius = (weights.len() / 2) as u32;
        for channel in 0..pass.channels() {
            let at = info.offset as u64 + channel * info.len();
            let horizontal = PassArgs { kernel, ..PassArgs::plane([radius, 0, 0, 0], at, 0, info.width, info.height) };
            let vertical = PassArgs { kernel, ..PassArgs::plane([radius, 1, 0, 0], 0, at, info.width, info.height) };
            let horizontal = self.uniform("pass args", bytemuck::bytes_of(&horizontal));
            let vertical = self.uniform("pass args", bytemuck::bytes_of(&vertical));
            let b = [(binding::PASS_ARGS, &horizontal), (binding::PLANE_IN, planes), (binding::PLANE_OUT, tmp)];
            self.dispatch(cpass, &self.pipelines.blur, &b, (info.width, info.height));
            let b = [(binding::PASS_ARGS, &vertical), (binding::PLANE_IN, tmp), (binding::PLANE_OUT, planes)];
            self.dispatch(cpass, &self.pipelines.blur, &b, (info.width, info.height));
        }
    }
}

/// Scratch images a render of `p` cycles through: one per pass result that is not the last, at
/// most two alive at a time.
fn image_count(p: &RenderParams) -> usize {
    (p.segments().len() - 1 + p.noise_reduction_active() as usize).min(2)
}

/// A render's results, assembled from its tiles.
struct Results {
    width: usize,
    rgba8: Vec<u8>,
    encoded: Vec<f32>,
    output: Vec<f32>,
    alpha: Option<Vec<f32>>,
}

impl Results {
    /// `with_alpha`: keep the float alpha (renders whose background is removed).
    fn new(width: u32, height: u32, with_floats: bool, with_alpha: bool) -> Self {
        let pixels = width as usize * height as usize;
        let floats = if with_floats { pixels * 3 } else { 0 };
        let alpha = (with_floats && with_alpha).then(|| vec![0.0; pixels]);
        Results { width: width as usize, rgba8: vec![0; pixels * 4], encoded: vec![0.0; floats], output: vec![0.0; floats], alpha }
    }

    /// Copies a tile's results into place: RGBA8, and the floats (FLOAT_OUTPUT_FLOATS per pixel:
    /// encoded working RGB, output RGB, alpha) when the render has them.
    fn add(&mut self, tile: Rect, rgba8: &[u8], floats: Option<&[f32]>) {
        const N: usize = FLOAT_OUTPUT_FLOATS;
        let tw = tile.width as usize;
        for row in 0..tile.height as usize {
            let start = (tile.y as usize + row) * self.width + tile.x as usize;
            self.rgba8[start * 4..(start + tw) * 4].copy_from_slice(&rgba8[row * tw * 4..(row + 1) * tw * 4]);
            let Some(floats) = floats else { continue };
            for (i, px) in floats[row * tw * N..(row + 1) * tw * N].chunks_exact(N).enumerate() {
                let j = (start + i) * 3;
                self.encoded[j..j + 3].copy_from_slice(&px[..3]);
                self.output[j..j + 3].copy_from_slice(&px[3..6]);
                if let Some(alpha) = &mut self.alpha {
                    alpha[start + i] = px[6];
                }
            }
        }
    }
}

/// Reads the source back from the GPU, in pieces of at most READBACK_CHUNK bytes.
fn read_source(device: &wgpu::Device, queue: &wgpu::Queue, src: &Source) -> Result<LinearImage, GpuError> {
    let total = src.width as u64 * src.height as u64 * IMAGE_BYTES_PER_PIXEL;
    let mut data: Vec<f32> = Vec::with_capacity((total / 4) as usize);
    let staging_size = READBACK_CHUNK.min(total);
    let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
    let staging = device.create_buffer(&wgpu::BufferDescriptor { label: Some("source read"), size: staging_size, usage, mapped_at_creation: false });
    for band in &src.bands {
        let mut offset = 0;
        while offset < band.size() {
            let bytes = (band.size() - offset).min(staging_size);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("source read") });
            encoder.copy_buffer_to_buffer(band, offset, &staging, 0, bytes);
            queue.submit([encoder.finish()]);
            map_for_reading(device, [(&staging, bytes)].into_iter())?;
            data.extend_from_slice(bytemuck::cast_slice(&staging.slice(..bytes).get_mapped_range().map_err(|e| GpuError::Readback(e.to_string()))?));
            staging.unmap();
            offset += bytes;
        }
    }
    Ok(LinearImage { width: src.width, height: src.height, data })
}

/// Maps the first bytes of each buffer for reading and waits until they are.
fn map_for_reading<'b>(device: &wgpu::Device, buffers: impl Iterator<Item = (&'b wgpu::Buffer, u64)>) -> Result<(), GpuError> {
    let (tx, rx) = mpsc::channel();
    let mut waits = 0;
    for (buffer, bytes) in buffers {
        let tx = tx.clone();
        buffer.slice(..bytes).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        waits += 1;
    }
    device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).map_err(|e| GpuError::Readback(e.to_string()))?;
    for _ in 0..waits {
        rx.recv().map_err(|e| GpuError::Readback(e.to_string()))?.map_err(|e| GpuError::Readback(e.to_string()))?;
    }
    Ok(())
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
