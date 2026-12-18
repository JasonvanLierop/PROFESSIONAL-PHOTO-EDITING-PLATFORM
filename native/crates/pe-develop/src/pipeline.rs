//! Pass structure shared by the CPU and GPU renderers (the order of `renderCpu` in
//! `src/modules/develop/pipeline/cpuRenderer.ts`).
//!
//! The per-pixel stages run back to back in one pass where possible. A blur-based pass needs the
//! whole image of the stage before it, so it splits the stages into segments:
//!
//! ```text
//! linear ─┬─ NR, dehaze dark channel ─┬─ tone ─┬─ clarity/texture blur ─┬─ colour ─┬─ mask clarity blur ─┬─ masks
//!         ─┬─ light buffers ─┬─ creative ─┬─ sharpening blur ─┬─ final
//! ```
//!
//! With none of those settings in use, the whole pipeline is a single pass. Without masks the
//! masks stage does nothing, without creative looks the creative stage.

use crate::params::RenderParams;

/// The per-pixel stages, in pipeline order. The values are the stage numbers of the shaders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Stage {
    /// Geometry resampling (crop, perspective, lens corrections), then white balance, exposure
    /// and calibration (linear → encoded). Every later pass works at the output (crop) size.
    Linear = 0,
    /// Dehaze and the tone LUT.
    Tone = 1,
    /// Clarity, texture and the colour adjustments.
    Color = 2,
    /// Masks (local adjustments).
    Masks = 3,
    /// Creative looks (glow, halation, soft focus, light leak, flare, duotone, tilt-shift).
    Creative = 4,
    /// Sharpening, vignette and grain.
    Final = 5,
}

impl Stage {
    pub const ALL: [Stage; 6] = [Stage::Linear, Stage::Tone, Stage::Color, Stage::Masks, Stage::Creative, Stage::Final];
}

/// A run of consecutive stages rendered in one pass, `first..=last`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub first: Stage,
    pub last: Stage,
}

impl Segment {
    #[inline]
    pub fn contains(self, stage: Stage) -> bool {
        self.first <= stage && stage <= self.last
    }
}

impl RenderParams {
    pub fn noise_reduction_active(&self) -> bool {
        self.nr_luma > 0.0 || self.nr_color > 0.0
    }

    /// Positive dehaze needs the dark channel of the image; negative dehaze only the atmosphere.
    pub fn dark_channel_needed(&self) -> bool {
        self.dehaze > 0.0
    }

    pub fn sharpening_active(&self) -> bool {
        self.sharpen_amount > 0.0
    }

    /// Whether the image must be complete (a pass boundary) before `stage` runs.
    fn needs_whole_image_before(&self, stage: Stage) -> bool {
        match stage {
            Stage::Linear => false,
            Stage::Tone => self.noise_reduction_active() || self.dark_channel_needed(),
            Stage::Color => self.clarity != 0.0 || self.texture != 0.0,
            Stage::Masks => self.mask_clarity_needed(),
            Stage::Creative => self.creative.needs_light_buffers(),
            Stage::Final => self.sharpening_active(),
        }
    }

    /// The stage segments of a render, in order; they cover every stage exactly once.
    pub fn segments(&self) -> Vec<Segment> {
        let mut out: Vec<Segment> = Vec::new();
        for stage in Stage::ALL {
            match out.last_mut() {
                Some(seg) if !self.needs_whole_image_before(stage) => seg.last = stage,
                _ => out.push(Segment { first: stage, last: stage }),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use crate::masks::settings::{ComponentMode, ComponentShape, LinearShape, LocalAdjustments, Mask, MaskComponent};
    use crate::params::{build_render_params, RenderContext};
    use crate::settings::DevelopSettings;

    use super::*;

    fn segments(edit: impl FnOnce(&mut DevelopSettings)) -> Vec<(Stage, Stage)> {
        let mut s = DevelopSettings::default();
        edit(&mut s);
        build_render_params(&s, &RenderContext::new(false, 64, 48)).segments().iter().map(|seg| (seg.first, seg.last)).collect()
    }

    #[test]
    fn blur_passes_split_the_stages() {
        use Stage::*;
        assert_eq!(segments(|_| {}), [(Linear, Final)]);
        // Negative dehaze needs no dark channel.
        assert_eq!(segments(|s| s.effects.dehaze = -50.0), [(Linear, Final)]);
        assert_eq!(segments(|s| s.effects.dehaze = 50.0), [(Linear, Linear), (Tone, Final)]);
        assert_eq!(segments(|s| s.detail.noise_reduction.color = 10.0), [(Linear, Linear), (Tone, Final)]);
        assert_eq!(segments(|s| s.effects.texture = -10.0), [(Linear, Tone), (Color, Final)]);
        assert_eq!(segments(|s| s.detail.sharpening.amount = 40.0), [(Linear, Creative), (Final, Final)]);
        let local_clarity = Mask {
            components: vec![MaskComponent { id: "c".into(), mode: ComponentMode::Add, invert: false, shape: ComponentShape::Linear(LinearShape::default()) }],
            adjust: LocalAdjustments { clarity: 30.0, ..Default::default() },
            ..Mask::default()
        };
        assert_eq!(segments(|s| s.masks = vec![local_clarity.clone()]), [(Linear, Color), (Masks, Final)]);
        // Looks that spread light need the whole masked image; the others are per pixel.
        assert_eq!(segments(|s| s.creative.glow.amount = 30.0), [(Linear, Masks), (Creative, Final)]);
        assert_eq!(segments(|s| s.creative.tilt_shift.amount = 30.0), [(Linear, Masks), (Creative, Final)]);
        assert_eq!(
            segments(|s| {
                s.creative.light_leak.amount = 30.0;
                s.creative.flare.amount = 30.0;
                s.creative.duotone.amount = 30.0;
            }),
            [(Linear, Final)]
        );
        let mut exposure_only = local_clarity.clone();
        exposure_only.adjust = LocalAdjustments { exposure: 1.0, ..Default::default() };
        assert_eq!(segments(|s| s.masks = vec![exposure_only]), [(Linear, Final)]);
        assert_eq!(
            segments(|s| {
                s.effects.clarity = 20.0;
                s.detail.noise_reduction.luminance = 20.0;
                s.detail.sharpening.amount = 40.0;
            }),
            [(Linear, Linear), (Tone, Tone), (Color, Creative), (Final, Final)]
        );
        assert_eq!(
            segments(|s| {
                s.creative.soft_focus.amount = 50.0;
                s.detail.sharpening.amount = 40.0;
            }),
            [(Linear, Masks), (Creative, Creative), (Final, Final)]
        );
    }
}
