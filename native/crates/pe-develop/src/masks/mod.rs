//! Masks (local adjustments): port of `src/modules/develop/masks.ts` and the parameter part of
//! `pipeline/maskOps.ts`. The per-pixel maths lives in cpu/masks.rs and shaders/masks.wgsl.
//!
//! A mask is a list of components that decide *where* its adjustment applies (weight 0..1 per
//! pixel), combined in order: the first one is the base; each next one is added (maximum),
//! subtracted (base × (1 − c)) or intersected (base × c). Masks are evaluated on the image that
//! leaves the colour stage and applied before sharpening, vignette and grain (see pipeline.rs).
//!
//! AI selections (subject, sky, …) are computed by models outside this crate. The caller passes
//! their coverage planes in [`AiPlanes`]; a mask whose plane is missing is left out of the render,
//! as in the web app, and reported by `unsupported_settings`.

pub mod brush;
pub mod settings;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::color::{white_balance_gains, Vec3};
use crate::cpu::filters::Plane;
use settings::{ComponentMode, ComponentShape, LocalAdjustments, Mask, MaskComponent};

/// Largest side of a mask plane the renderers accept.
pub const MAX_PLANE_SIDE: u32 = 16384;

/// A coverage plane (0..1) over the whole uncropped source, row-major. Any resolution: it is
/// sampled bilinearly at normalised source positions, so a plane at preview, model or source
/// resolution covers the same content.
pub struct MaskPlane {
    plane: Plane,
    /// Unique per plane: the GPU renderer re-uploads a plane only when this changes.
    id: u64,
}

impl std::fmt::Debug for MaskPlane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MaskPlane({} × {}, #{})", self.plane.width, self.plane.height, self.id)
    }
}

impl MaskPlane {
    /// Checks the size: 1..=[`MAX_PLANE_SIDE`] on each side and `width × height` values.
    pub fn new(width: u32, height: u32, data: Vec<f32>) -> Result<Self, String> {
        if !(1..=MAX_PLANE_SIDE).contains(&width) || !(1..=MAX_PLANE_SIDE).contains(&height) {
            return Err(format!("mask plane of {width} × {height}: each side must be 1..={MAX_PLANE_SIDE}"));
        }
        if data.len() != width as usize * height as usize {
            return Err(format!("mask plane of {width} × {height} needs {} values, got {}", width as usize * height as usize, data.len()));
        }
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Ok(MaskPlane { plane: Plane { width, height, data }, id: NEXT_ID.fetch_add(1, Ordering::Relaxed) })
    }

    pub fn width(&self) -> u32 {
        self.plane.width
    }

    pub fn height(&self) -> u32 {
        self.plane.height
    }

    pub fn data(&self) -> &[f32] {
        &self.plane.data
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Value at normalised source position (u, v); 0 outside the source (the brush branch of
    /// `componentWeight`).
    pub fn sample_uv(&self, u: f64, v: f64) -> f64 {
        if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
            self.plane.sample(u * self.plane.width as f64, v * self.plane.height as f64)
        } else {
            0.0
        }
    }
}

/// The AI selection planes computed for a photo, by target (`subject`, `sky`, … as in the web
/// app's `AiTarget`). The web app computes them at 1024 px on the long side.
#[derive(Clone, Debug, Default)]
pub struct AiPlanes(BTreeMap<String, Arc<MaskPlane>>);

impl AiPlanes {
    pub fn insert(&mut self, target: impl Into<String>, plane: Arc<MaskPlane>) {
        self.0.insert(target.into(), plane);
    }

    pub fn get(&self, target: &str) -> Option<&Arc<MaskPlane>> {
        self.0.get(target)
    }
}

/// What a component measures. The values are the type ids of the shaders (`COMPONENT_TYPE_IDS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ComponentKind {
    Linear = 0,
    Radial = 1,
    /// A coverage plane: brush strokes or an AI selection.
    Plane = 2,
    Color = 3,
    Luminance = 4,
}

/// How a component's weight combines with the weight so far (`COMPONENT_MODE_IDS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CombineMode {
    /// The first component of a mask.
    Replace = 0,
    Add = 1,
    Subtract = 2,
    Intersect = 3,
}

/// Renderer parameters of one component (`ComponentParams`).
#[derive(Clone, Debug)]
pub struct ComponentParams {
    pub kind: ComponentKind,
    pub mode: CombineMode,
    pub invert: bool,
    /// Type-specific parameters (see [`component_params`]).
    pub p0: [f64; 4],
    pub p1: [f64; 4],
    /// Coverage of a `Plane` component.
    pub plane: Option<Arc<MaskPlane>>,
}

/// A mask's local adjustment in renderer units (`LocalParams`).
#[derive(Clone, Debug, PartialEq)]
pub struct LocalParams {
    /// Linear-light channel gains from temperature/tint.
    pub wb_gains: Vec3,
    pub exposure: f64,
    /// The sliders divided by 100.
    pub contrast: f64,
    pub highlights: f64,
    pub shadows: f64,
    pub whites: f64,
    pub blacks: f64,
    pub clarity: f64,
    pub saturation: f64,
}

impl LocalParams {
    pub fn new(a: &LocalAdjustments) -> Self {
        LocalParams {
            wb_gains: white_balance_gains(a.temperature, a.tint),
            exposure: a.exposure,
            contrast: a.contrast / 100.0,
            highlights: a.highlights / 100.0,
            shadows: a.shadows / 100.0,
            whites: a.whites / 100.0,
            blacks: a.blacks / 100.0,
            clarity: a.clarity / 100.0,
            saturation: a.saturation / 100.0,
        }
    }
}

/// Renderer parameters of one mask (`MaskRenderParams`).
#[derive(Clone, Debug)]
pub struct MaskParams {
    pub components: Vec<ComponentParams>,
    pub invert: bool,
    /// 0..1
    pub opacity: f64,
    pub adjust: LocalParams,
    /// Shown as a coloured overlay (Develop preview only).
    pub overlay: bool,
}

/// Overlay colour shown over the selected mask in Develop (encoded working RGB).
pub const OVERLAY_COLOR: Vec3 = [0.95, 0.15, 0.2];
pub const OVERLAY_STRENGTH: f64 = 0.55;

/// Converts one stored component into renderer parameters (`componentParams`). `aspect` = source
/// size / long side. Returns None for an AI selection whose plane `ai` does not have.
pub fn component_params(c: &MaskComponent, aspect: [f64; 2], first: bool, ai: &AiPlanes) -> Option<ComponentParams> {
    let mode = match (first, c.mode) {
        (true, _) => CombineMode::Replace,
        (false, ComponentMode::Subtract) => CombineMode::Subtract,
        (false, ComponentMode::Intersect) => CombineMode::Intersect,
        (false, ComponentMode::Add | ComponentMode::Unknown) => CombineMode::Add,
    };
    let params = |kind, p0, p1, plane| Some(ComponentParams { kind, mode, invert: c.invert, p0, p1, plane });
    match &c.shape {
        ComponentShape::Linear(l) => params(ComponentKind::Linear, [l.x0 * aspect[0], l.y0 * aspect[1], l.x1 * aspect[0], l.y1 * aspect[1]], [0.0; 4], None),
        ComponentShape::Radial(r) => {
            let a = r.angle * std::f64::consts::PI / 180.0;
            params(ComponentKind::Radial, [r.cx * aspect[0], r.cy * aspect[1], r.rx, r.ry], [a.cos(), a.sin(), (r.feather / 100.0).max(0.001), 0.0], None)
        }
        ComponentShape::Brush(b) => {
            // A brush part without strokes covers nothing: one tiny empty plane instead of a full one.
            let plane = if b.strokes.is_empty() { empty_plane() } else { brush::brush_plane(&b.strokes, aspect) };
            params(ComponentKind::Plane, [0.0; 4], [0.0; 4], Some(plane))
        }
        ComponentShape::Color(cr) => params(ComponentKind::Color, [cr.sample[0], cr.sample[1], cr.sample[2], cr.range / 100.0], [0.0; 4], None),
        ComponentShape::Luminance(l) => params(ComponentKind::Luminance, [l.low / 100.0, l.high / 100.0, (l.smoothness / 100.0) * 0.3 + 0.001, 0.0], [0.0; 4], None),
        ComponentShape::Ai(sel) => params(ComponentKind::Plane, [0.0; 4], [0.0; 4], Some(ai.get(&sel.target)?.clone())),
        // Validation drops unknown components; should one get here, it covers nothing.
        ComponentShape::Unknown => params(ComponentKind::Plane, [0.0; 4], [0.0; 4], Some(empty_plane())),
    }
}

fn empty_plane() -> Arc<MaskPlane> {
    static EMPTY: std::sync::OnceLock<Arc<MaskPlane>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| Arc::new(MaskPlane::new(1, 1, vec![0.0]).expect("valid size"))).clone()
}

/// The masks a render applies.
#[derive(Clone, Debug, Default)]
pub struct MaskSet {
    pub masks: Vec<MaskParams>,
    /// AI targets that active masks need but the caller did not supply; those masks are left out.
    pub ai_pending: Vec<String>,
}

/// Renderer parameters of the masks that change something, plus the mask shown as an overlay
/// (`overlay_mask_id`, preview only) even while its sliders are still at zero
/// (`buildMaskParams`). `masks` must be validated (see [`settings::sanitize_masks`]).
pub fn build_mask_params(masks: &[Mask], aspect: [f64; 2], overlay_mask_id: Option<&str>, ai: &AiPlanes) -> MaskSet {
    brush::begin_frame();
    let mut set = MaskSet::default();
    for m in masks {
        let is_overlay = overlay_mask_id == Some(m.id.as_str());
        if !(m.is_active() || (is_overlay && !m.components.is_empty())) {
            continue;
        }
        let mut components = Vec::with_capacity(m.components.len());
        for (i, c) in m.components.iter().enumerate() {
            match component_params(c, aspect, i == 0, ai) {
                Some(p) => components.push(p),
                None => {
                    if let ComponentShape::Ai(sel) = &c.shape {
                        if !set.ai_pending.contains(&sel.target) {
                            set.ai_pending.push(sel.target.clone());
                        }
                    }
                }
            }
        }
        // Drawing the mask without its AI part would show a different selection.
        if components.len() < m.components.len() {
            continue;
        }
        set.masks.push(MaskParams {
            components,
            invert: m.invert,
            // The overlay shows the mask's shape even when it is hidden or at zero opacity.
            opacity: if is_overlay && !(m.visible && m.opacity > 0.0) { 1.0 } else { m.opacity / 100.0 },
            adjust: LocalParams::new(&if m.visible { m.adjust.clone() } else { LocalAdjustments::default() }),
            overlay: is_overlay,
        });
    }
    set
}

/// Dotted paths of the AI components that active masks use but `ai` has no plane for.
pub fn missing_ai_planes(masks: &[Mask], ai: &AiPlanes) -> Vec<String> {
    let mut out = Vec::new();
    for (i, m) in masks.iter().enumerate().filter(|(_, m)| m.is_active()) {
        for (j, c) in m.components.iter().enumerate() {
            if let ComponentShape::Ai(sel) = &c.shape {
                if ai.get(&sel.target).is_none() {
                    out.push(format!("masks.{i}.components.{j}"));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::settings::*;
    use super::*;

    fn mask(id: &str, shape: ComponentShape, exposure: f64) -> Mask {
        Mask {
            id: id.into(),
            components: vec![MaskComponent { id: format!("{id}-c"), mode: ComponentMode::Subtract, invert: false, shape }],
            adjust: LocalAdjustments { exposure, ..Default::default() },
            ..Mask::default()
        }
    }

    #[test]
    fn only_active_masks_and_the_overlay_are_rendered() {
        let linear = ComponentShape::Linear(LinearShape::default());
        let masks = [mask("a", linear.clone(), 1.0), mask("b", linear.clone(), 0.0), Mask { visible: false, ..mask("c", linear, 1.0) }];
        let set = build_mask_params(&masks, [1.0, 0.75], None, &AiPlanes::default());
        assert_eq!(set.masks.len(), 1);
        assert_eq!(set.masks[0].components[0].mode, CombineMode::Replace);
        let set = build_mask_params(&masks, [1.0, 0.75], Some("c"), &AiPlanes::default());
        assert_eq!(set.masks.len(), 2);
        let overlay = &set.masks[1];
        assert!(overlay.overlay && overlay.opacity == 1.0 && overlay.adjust.exposure == 0.0);
    }

    #[test]
    fn a_mask_waits_for_its_ai_plane() {
        let sky = ComponentShape::Ai(AiSelection { target: "sky".into() });
        let masks = [mask("a", sky, 1.0)];
        let none = AiPlanes::default();
        let set = build_mask_params(&masks, [1.0, 1.0], None, &none);
        assert!(set.masks.is_empty());
        assert_eq!(set.ai_pending, ["sky"]);
        assert_eq!(missing_ai_planes(&masks, &none), ["masks.0.components.0"]);
        let mut ai = AiPlanes::default();
        ai.insert("sky", Arc::new(MaskPlane::new(2, 1, vec![0.0, 1.0]).unwrap()));
        let set = build_mask_params(&masks, [1.0, 1.0], None, &ai);
        assert_eq!((set.masks.len(), set.ai_pending.len()), (1, 0));
        assert!(missing_ai_planes(&masks, &ai).is_empty());
    }

    #[test]
    fn planes_are_checked_and_sampled_in_source_coordinates() {
        assert!(MaskPlane::new(2, 2, vec![0.0; 3]).is_err());
        assert!(MaskPlane::new(0, 2, vec![]).is_err());
        let p = MaskPlane::new(2, 1, vec![0.0, 1.0]).unwrap();
        assert_eq!((p.sample_uv(0.25, 0.5), p.sample_uv(0.5, 0.5), p.sample_uv(1.01, 0.5)), (0.0, 0.5, 0.0));
    }
}
