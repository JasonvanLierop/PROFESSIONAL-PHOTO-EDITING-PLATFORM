//! The planes the whole-image passes make (dehaze's dark channel, clarity, texture, mask clarity,
//! the light buffers of the creative looks, sharpening, the background estimates) and where they
//! live in the planes buffer.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use super::tiles::Rect;
use crate::background::Replacement;
use crate::cpu::dehaze::{dark_channel_factor, DARK_CHANNEL_SIGMA};
use crate::cpu::filters::{blur_plan, kernel_radius, reduced_size};
use crate::creative::Spread;
use crate::masks::MaskPlane;
use crate::params::RenderParams;
use crate::pipeline::Stage;

/// `PlaneInfo` in filters.wgsl: where a plane lives in the planes buffer and which blocks of the
/// image it holds.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub(super) struct PlaneInfo {
    /// In floats.
    pub offset: u32,
    pub width: u32,
    pub height: u32,
    /// Downsample factor relative to the image.
    pub factor: u32,
    /// The first block of the image's grid of factor × factor blocks that the plane holds.
    pub origin: [u32; 2],
    pad: [u32; 2],
}

impl PlaneInfo {
    /// A plane of the whole image (origin 0).
    pub fn whole(offset: u64, width: u32, height: u32, factor: u32) -> Self {
        PlaneInfo { offset: offset as u32, width, height, factor, ..Default::default() }
    }

    pub fn len(&self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// The plane fields of `GpuParams`, one per whole-image pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlaneSlot {
    Dark,
    Clarity,
    Texture,
    MaskClarity,
    Glow,
    Halation,
    Soft,
    TiltNear,
    TiltFar,
    Sharpen,
    BackgroundEdge,
    BackgroundBlur,
}

/// How a plane is made from the image before it is blurred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reduce {
    /// Average luma of each block (clarity, texture, mask clarity, sharpening).
    Luma,
    /// Minimum of each block's channels over the atmosphere (dehaze).
    DarkChannel,
    /// Average of the light a creative look spreads: three planes (red, green, blue).
    Light(Spread),
    /// Average of the linear colour weighted by how surely it is background, and of the weight:
    /// four planes (see background.rs).
    Background,
}

/// A whole-image pass: the image entering `stage` is reduced in blocks of `factor` × `factor`
/// pixels, then blurred with `sigma` (in plane pixels).
#[derive(Clone, Copy, Debug)]
pub(super) struct PlanePass {
    pub slot: PlaneSlot,
    pub stage: Stage,
    pub reduce: Reduce,
    pub factor: u32,
    pub sigma: f64,
    /// Made once for the whole image and shared by every tile; otherwise each tile makes it from
    /// its own window (see tiles.rs).
    pub shared: bool,
}

impl PlanePass {
    /// The whole-image passes of a render of `width` × `height` pixels, in pipeline order, none
    /// shared.
    pub fn list(p: &RenderParams, width: u32, height: u32) -> Vec<PlanePass> {
        use PlaneSlot::*;
        let blurred = |slot, stage, reduce, sigma: f64| {
            let (factor, sigma) = blur_plan(sigma);
            PlanePass { slot, stage, reduce, factor, sigma, shared: false }
        };
        let mut passes = Vec::new();
        if p.dark_channel_needed() {
            let factor = dark_channel_factor(width, height);
            passes.push(PlanePass { slot: Dark, stage: Stage::Tone, reduce: Reduce::DarkChannel, factor, sigma: DARK_CHANNEL_SIGMA, shared: false });
        }
        if p.clarity != 0.0 {
            passes.push(blurred(Clarity, Stage::Color, Reduce::Luma, p.clarity_sigma));
        }
        if p.texture != 0.0 {
            passes.push(blurred(Texture, Stage::Color, Reduce::Luma, p.texture_sigma));
        }
        if p.mask_clarity_needed() {
            passes.push(blurred(MaskClarity, Stage::Masks, Reduce::Luma, p.clarity_sigma));
        }
        let lights = p.creative.light_specs();
        for (slot, spec) in [Glow, Halation, Soft, TiltNear, TiltFar].into_iter().zip(lights.as_array()) {
            if let Some(spec) = spec {
                passes.push(blurred(slot, Stage::Creative, Reduce::Light(spec.spread), spec.sigma));
            }
        }
        if p.sharpening_active() {
            passes.push(blurred(Sharpen, Stage::Final, Reduce::Luma, p.sharpen_sigma));
        }
        if let Some(bg) = &p.background {
            passes.push(blurred(BackgroundEdge, Stage::Background, Reduce::Background, bg.edge_sigma));
            if bg.replacement == Replacement::Blur {
                passes.push(blurred(BackgroundBlur, Stage::Background, Reduce::Background, bg.blur_sigma));
            }
        }
        passes
    }

    /// Planes per pass: three for a light buffer, four for a background estimate, else one.
    pub fn channels(&self) -> u64 {
        match self.reduce {
            Reduce::Light(_) => 3,
            Reduce::Background => 4,
            Reduce::Luma | Reduce::DarkChannel => 1,
        }
    }

    /// How far (in image pixels) a value read from the plane depends on the image around it: the
    /// block, the blur kernel on the plane and one block of bilinear reading (`blurReach` in the
    /// web app's window.ts). Sharpening's masking reads the plane one pixel further.
    pub fn reach(&self) -> u32 {
        self.factor * (kernel_radius(self.sigma) as u32 + 2) + (self.slot == PlaneSlot::Sharpen) as u32
    }

    /// The plane of the whole `width` × `height` image.
    pub fn whole(&self, offset: u64, width: u32, height: u32) -> PlaneInfo {
        let (w, h) = reduced_size(width, height, self.factor);
        PlaneInfo::whole(offset, w, h, self.factor)
    }

    /// The plane a window of a `width` × `height` image reads: the whole image's plane when it is
    /// shared, else the blocks the window touches.
    pub fn info(&self, offset: u64, window: Rect, width: u32, height: u32) -> PlaneInfo {
        if self.shared {
            return self.whole(offset, width, height);
        }
        let f = self.factor;
        let blocks = |start: u32, size: u32| (start + size - 1) / f - start / f + 1;
        PlaneInfo {
            origin: [window.x / f, window.y / f],
            width: blocks(window.x, window.width),
            height: blocks(window.y, window.height),
            ..PlaneInfo::whole(offset, 0, 0, f)
        }
    }
}

/// Where the planes of a render live in the planes buffer.
pub(super) struct PlaneLayout {
    /// Mask planes (brush strokes, AI selections, the background's subject) uploaded from the CPU,
    /// each once. They come first, so their offsets do not depend on the other settings and an
    /// unchanged set of planes is not uploaded again.
    pub uploaded: Vec<(Arc<MaskPlane>, PlaneInfo)>,
    /// Offset (in floats) of each pass's planes, in the order of the passes.
    pub offsets: Vec<u64>,
    /// Total size in floats.
    pub len: u64,
}

impl PlaneLayout {
    /// `capacity[i]`: floats per plane that pass `i` needs.
    pub fn new(p: &RenderParams, passes: &[PlanePass], capacity: &[u64]) -> Self {
        let mut uploaded: Vec<(Arc<MaskPlane>, PlaneInfo)> = Vec::new();
        let mut len = 0;
        let mask_planes = p.masks.iter().flat_map(|m| &m.components).filter_map(|c| c.plane.as_ref());
        for plane in mask_planes.chain(p.background.as_ref().map(|bg| &bg.subject)) {
            if uploaded.iter().all(|(known, _)| known.id() != plane.id()) {
                let info = PlaneInfo::whole(len, plane.width(), plane.height(), 1);
                len += info.len();
                uploaded.push((plane.clone(), info));
            }
        }
        let offsets = passes
            .iter()
            .zip(capacity)
            .map(|(pass, &floats)| {
                let offset = len;
                len += floats * pass.channels();
                offset
            })
            .collect();
        PlaneLayout { uploaded, offsets, len }
    }

    /// Identity of the uploaded planes and their places.
    pub fn upload_key(&self) -> Vec<(u64, u32)> {
        self.uploaded.iter().map(|(plane, info)| (plane.id(), info.offset)).collect()
    }

    pub fn offset_of(&self, plane: &MaskPlane) -> u32 {
        self.uploaded.iter().find(|(known, _)| known.id() == plane.id()).expect("every mask plane is placed").1.offset
    }
}
