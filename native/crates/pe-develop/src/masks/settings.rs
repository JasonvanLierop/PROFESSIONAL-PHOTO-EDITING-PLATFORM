//! The `masks` part of the develop settings: same JSON shape as `Mask` in
//! src/modules/develop/masks.ts, and the same validation of untrusted data (`sanitizeMasks`).
//!
//! Positions (x, y) are normalised to the uncropped source (0..1 across its width and height);
//! sizes (radii, brush size) are fractions of the source's long side. So a mask stays on the same
//! content when the crop, rotation or geometry change, and at every preview scale.

use serde::{Deserialize, Serialize};

use crate::settings::clamp_or_zero;

pub const MAX_MASKS: usize = 16;
pub const MAX_COMPONENTS: usize = 16;
pub const MAX_STROKES: usize = 2000;
pub const MAX_STROKE_POINTS: usize = 20_000;
/// Largest brush radius (fraction of the long side).
pub const MAX_BRUSH_SIZE: f64 = 0.3;
/// Budget for the rasterisation work of all brush strokes of one photo (see [`BrushStroke::cost`]).
pub const MAX_BRUSH_COST: f64 = 250.0;
/// Total brush points of one photo.
pub const MAX_TOTAL_POINTS: usize = 500_000;

/// How a component combines with the components before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentMode {
    /// Maximum of both.
    #[default]
    Add,
    /// Weight so far × (1 − this one).
    Subtract,
    /// Weight so far × this one.
    Intersect,
    /// An unknown mode; validation turns it into `Add`, as the web app does.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrushStroke {
    /// Brush radius as a fraction of the long side.
    pub size: f64,
    /// 0..1: share of the radius that fades out.
    pub feather: f64,
    /// 0..1: strength of the stroke.
    pub flow: f64,
    /// 0..1: highest weight a painting stroke builds up to.
    pub density: f64,
    /// Erasing strokes remove weight instead of adding it.
    pub erase: bool,
    /// Flat list of image-space points: x0, y0, x1, y1, …
    pub points: Vec<f64>,
}

impl Default for BrushStroke {
    fn default() -> Self {
        BrushStroke { size: 0.05, feather: 0.5, flow: 1.0, density: 1.0, erase: false, points: Vec::new() }
    }
}

impl BrushStroke {
    /// Rough rasterisation work: the summed bounding boxes of the segments, in units of the image
    /// area (`strokeCost`).
    pub fn cost(&self) -> f64 {
        let pad = 2.0 * self.size;
        let n = self.points.len() / 2;
        if n == 1 {
            return pad * pad;
        }
        (0..n.saturating_sub(1))
            .map(|k| {
                let dx = (self.points[(k + 1) * 2] - self.points[k * 2]).abs();
                let dy = (self.points[(k + 1) * 2 + 1] - self.points[k * 2 + 1]).abs();
                (dx + pad) * (dy + pad)
            })
            .sum()
    }
}

/// Full effect at (x0, y0), fading to none at (x1, y1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinearShape {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Default for LinearShape {
    fn default() -> Self {
        LinearShape { x0: 0.5, y0: 0.25, x1: 0.5, y1: 0.6 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RadialShape {
    pub cx: f64,
    pub cy: f64,
    /// Radii as fractions of the long side.
    pub rx: f64,
    pub ry: f64,
    /// Rotation in degrees.
    pub angle: f64,
    /// 0..100: width of the soft edge.
    pub feather: f64,
}

impl Default for RadialShape {
    fn default() -> Self {
        RadialShape { cx: 0.5, cy: 0.5, rx: 0.25, ry: 0.18, angle: 0.0, feather: 50.0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrushShape {
    pub strokes: Vec<BrushStroke>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorRange {
    /// Sampled colour (encoded working RGB, 0..1).
    pub sample: [f64; 3],
    /// 0..100: how far from the sample colours still count.
    pub range: f64,
}

impl Default for ColorRange {
    fn default() -> Self {
        ColorRange { sample: [0.5; 3], range: 30.0 }
    }
}

/// All 0..100.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LuminanceRange {
    /// Luminance range that is fully selected.
    pub low: f64,
    pub high: f64,
    /// Soft fall-off outside the range.
    pub smoothness: f64,
}

impl Default for LuminanceRange {
    fn default() -> Self {
        LuminanceRange { low: 60.0, high: 100.0, smoothness: 30.0 }
    }
}

/// A selection computed from the photo by a model (subject, sky, …). Its plane is not stored in
/// the settings: the caller supplies it (see [`super::AiPlanes`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSelection {
    pub target: String,
}

impl Default for AiSelection {
    fn default() -> Self {
        AiSelection { target: "subject".into() }
    }
}

/// The AI targets of the web app (`AI_TARGETS` in modules/ai/targets.ts).
pub const AI_TARGETS: [&str; 8] = ["subject", "background", "person", "hair", "skin", "face", "clothes", "sky"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ComponentShape {
    Linear(LinearShape),
    Radial(RadialShape),
    Brush(BrushShape),
    Color(ColorRange),
    Luminance(LuminanceRange),
    Ai(AiSelection),
    /// A component type this port does not know; validation drops it and
    /// `unsupported_settings` reports it.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskComponent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub mode: ComponentMode,
    #[serde(default)]
    pub invert: bool,
    #[serde(flatten)]
    pub shape: ComponentShape,
}

/// The local adjustment of a mask. Sliders are -100..100 except exposure (-4..4 EV).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalAdjustments {
    pub temperature: f64,
    pub tint: f64,
    pub exposure: f64,
    pub contrast: f64,
    pub highlights: f64,
    pub shadows: f64,
    pub whites: f64,
    pub blacks: f64,
    pub clarity: f64,
    pub saturation: f64,
}

impl LocalAdjustments {
    /// The sliders in the order of LOCAL_SLIDERS, with their ranges.
    fn sliders_mut(&mut self) -> [(&mut f64, f64, f64); 10] {
        [
            (&mut self.temperature, -100.0, 100.0),
            (&mut self.tint, -100.0, 100.0),
            (&mut self.exposure, -4.0, 4.0),
            (&mut self.contrast, -100.0, 100.0),
            (&mut self.highlights, -100.0, 100.0),
            (&mut self.shadows, -100.0, 100.0),
            (&mut self.whites, -100.0, 100.0),
            (&mut self.blacks, -100.0, 100.0),
            (&mut self.clarity, -100.0, 100.0),
            (&mut self.saturation, -100.0, 100.0),
        ]
    }

    pub fn is_zero(&self) -> bool {
        [self.temperature, self.tint, self.exposure, self.contrast, self.highlights, self.shadows, self.whites, self.blacks, self.clarity, self.saturation]
            .iter()
            .all(|&v| v == 0.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mask {
    pub id: String,
    pub name: String,
    /// Hidden masks are kept but not rendered.
    pub visible: bool,
    pub invert: bool,
    /// 0..100: overall strength.
    pub opacity: f64,
    pub components: Vec<MaskComponent>,
    pub adjust: LocalAdjustments,
}

impl Default for Mask {
    fn default() -> Self {
        Mask { id: String::new(), name: String::new(), visible: true, invert: false, opacity: 100.0, components: Vec::new(), adjust: LocalAdjustments::default() }
    }
}

impl Mask {
    /// True when the mask changes something (`isMaskActive`).
    pub fn is_active(&self) -> bool {
        self.visible && self.opacity > 0.0 && !self.components.is_empty() && !self.adjust.is_zero()
    }
}

/// `v` clamped into `min..=max`; `fallback` when it is not finite (`num` in masks.ts).
fn num(v: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        fallback
    }
}

/// What is left of the brush limits while a mask list is validated.
struct Budget {
    cost: f64,
    points: usize,
}

fn sanitize_stroke(s: &BrushStroke, budget: &mut Budget) -> Option<BrushStroke> {
    let limit = MAX_STROKE_POINTS.min(budget.points) * 2;
    let taken = &s.points[..(s.points.len() / 2 * 2).min(limit)];
    if taken.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let points: Vec<f64> = taken.iter().map(|v| v.clamp(-1.0, 2.0)).collect();
    if points.is_empty() {
        return None;
    }
    let stroke = BrushStroke {
        size: num(s.size, 0.001, MAX_BRUSH_SIZE, 0.05),
        feather: num(s.feather, 0.0, 1.0, 0.5),
        flow: num(s.flow, 0.0, 1.0, 1.0),
        density: num(s.density, 0.0, 1.0, 1.0),
        erase: s.erase,
        points,
    };
    let cost = stroke.cost();
    if cost > budget.cost {
        return None;
    }
    budget.cost -= cost;
    budget.points -= stroke.points.len() / 2;
    Some(stroke)
}

fn sanitize_component(c: &MaskComponent, budget: &mut Budget) -> Option<MaskComponent> {
    let shape = match &c.shape {
        ComponentShape::Linear(l) => ComponentShape::Linear(LinearShape {
            x0: num(l.x0, -2.0, 3.0, 0.5),
            y0: num(l.y0, -2.0, 3.0, 0.25),
            x1: num(l.x1, -2.0, 3.0, 0.5),
            y1: num(l.y1, -2.0, 3.0, 0.6),
        }),
        ComponentShape::Radial(r) => ComponentShape::Radial(RadialShape {
            cx: num(r.cx, -2.0, 3.0, 0.5),
            cy: num(r.cy, -2.0, 3.0, 0.5),
            rx: num(r.rx, 0.001, 3.0, 0.25),
            ry: num(r.ry, 0.001, 3.0, 0.18),
            angle: num(r.angle, -360.0, 360.0, 0.0),
            feather: num(r.feather, 0.0, 100.0, 50.0),
        }),
        ComponentShape::Brush(b) => {
            let mut strokes = Vec::new();
            for stroke in b.strokes.iter().take(MAX_STROKES) {
                if budget.points == 0 {
                    break;
                }
                strokes.extend(sanitize_stroke(stroke, budget));
            }
            ComponentShape::Brush(BrushShape { strokes })
        }
        ComponentShape::Color(c) => ComponentShape::Color(ColorRange { sample: c.sample.map(|v| num(v, 0.0, 1.0, 0.5)), range: num(c.range, 0.0, 100.0, 30.0) }),
        ComponentShape::Luminance(l) => {
            let low = num(l.low, 0.0, 100.0, 60.0);
            ComponentShape::Luminance(LuminanceRange { low, high: num(l.high, low, 100.0, 100.0), smoothness: num(l.smoothness, 0.0, 100.0, 30.0) })
        }
        ComponentShape::Ai(a) => {
            let target = if AI_TARGETS.contains(&a.target.as_str()) { a.target.clone() } else { "subject".into() };
            ComponentShape::Ai(AiSelection { target })
        }
        ComponentShape::Unknown => return None,
    };
    let mode = if c.mode == ComponentMode::Unknown { ComponentMode::Add } else { c.mode };
    Some(MaskComponent { id: c.id.clone(), mode, invert: c.invert, shape })
}

/// Validates a mask list from untrusted data like `sanitizeMasks`: at most [`MAX_MASKS`] masks of
/// [`MAX_COMPONENTS`] components, numbers clamped, brush strokes within the photo's budget
/// (which bounds the rasterisation work), unknown component types dropped. Ids are kept as they
/// are: this port keys nothing on them.
pub fn sanitize_masks(masks: &[Mask]) -> Vec<Mask> {
    let mut budget = Budget { cost: MAX_BRUSH_COST, points: MAX_TOTAL_POINTS };
    masks
        .iter()
        .take(MAX_MASKS)
        .map(|m| {
            let components = m.components.iter().take(MAX_COMPONENTS).filter_map(|c| sanitize_component(c, &mut budget)).collect();
            let mut adjust = m.adjust.clone();
            for (v, min, max) in adjust.sliders_mut() {
                *v = num(*v, min, max, 0.0);
            }
            Mask { id: m.id.clone(), name: m.name.clone(), visible: m.visible, invert: m.invert, opacity: clamp_or_zero(m.opacity, 0.0, 100.0), components, adjust }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserialises_the_web_shape() {
        let json = serde_json::json!([{
            "id": "m1", "name": "Sky", "visible": true, "invert": false, "opacity": 80,
            "components": [
                { "id": "c1", "type": "linear", "mode": "add", "invert": false, "x0": 0.5, "y0": 0, "x1": 0.5, "y1": 0.5 },
                { "id": "c2", "type": "ai", "mode": "intersect", "invert": true, "target": "sky" },
                { "id": "c3", "type": "hologram", "mode": "sideways", "invert": false }
            ],
            "adjust": { "exposure": -0.5 }
        }]);
        let masks: Vec<Mask> = serde_json::from_value(json).unwrap();
        let m = &masks[0];
        assert_eq!(m.components[0].shape, ComponentShape::Linear(LinearShape { x0: 0.5, y0: 0.0, x1: 0.5, y1: 0.5 }));
        assert_eq!(m.components[1].shape, ComponentShape::Ai(AiSelection { target: "sky".into() }));
        assert_eq!((m.components[2].shape.clone(), m.components[2].mode), (ComponentShape::Unknown, ComponentMode::Unknown));
        assert!(m.is_active());
        let clean = sanitize_masks(&masks);
        assert_eq!(clean[0].components.len(), 2);
    }

    #[test]
    fn validation_clamps_and_keeps_the_brush_budget() {
        let huge = BrushStroke { size: 5.0, points: vec![-9.0, 0.5, 9.0, 0.5], ..BrushStroke::default() };
        let mask = Mask {
            opacity: 300.0,
            adjust: LocalAdjustments { exposure: 9.0, ..Default::default() },
            components: vec![
                MaskComponent { id: "b".into(), mode: ComponentMode::Unknown, invert: false, shape: ComponentShape::Brush(BrushShape { strokes: vec![huge; 3000] }) },
                MaskComponent {
                    id: "l".into(),
                    mode: ComponentMode::Add,
                    invert: false,
                    shape: ComponentShape::Luminance(LuminanceRange { low: 70.0, high: 20.0, smoothness: f64::NAN }),
                },
            ],
            ..Mask::default()
        };
        let clean = &sanitize_masks(&vec![mask; 20]);
        assert_eq!(clean.len(), MAX_MASKS);
        let m = &clean[0];
        assert_eq!((m.opacity, m.adjust.exposure, m.components[0].mode), (100.0, 4.0, ComponentMode::Add));
        let ComponentShape::Brush(b) = &m.components[0].shape else { panic!() };
        // Each stroke is clamped to size 0.3 and points -1..2 (cost 3.6 × 0.6), so the budget of
        // 250 holds 115 of them; the masks after the first get none.
        assert_eq!(b.strokes.len(), 115);
        assert_eq!((b.strokes[0].size, b.strokes[0].points[0], b.strokes[0].points[2]), (MAX_BRUSH_SIZE, -1.0, 2.0));
        assert!(matches!(&clean[1].components[0].shape, ComponentShape::Brush(b) if b.strokes.is_empty()));
        assert_eq!(m.components[1].shape, ComponentShape::Luminance(LuminanceRange { low: 70.0, high: 70.0, smoothness: 30.0 }));
    }
}
