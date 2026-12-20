//! Retouching: spot healing, cloning, content-aware removal and red-eye correction. Port of
//! src/modules/develop/retouch.ts (the spots and their validation), pipeline/retouchOps.ts and
//! pipeline/inpaint.ts (drawing them).
//!
//! Spots live in image space (positions normalised 0..1 over the uncropped source, radii as
//! fractions of its long side), so they stay on the same content when the crop or rotation
//! changes, and at every preview scale. They are drawn on the linear source before every other
//! stage, each from the original pixels only, blended in list order (spot.rs). That keeps the
//! spots independent: a renderer keeps a retouched copy of its source up to date with
//! [`RetouchPatcher`], which redraws only around the spots that changed and remembers removal
//! fills, the expensive part (inpaint.rs).

mod inpaint;
mod patcher;
mod spot;

use serde::{Deserialize, Serialize};

use crate::settings::num;
pub use patcher::{apply_retouch, RetouchPatcher, RetouchWork};
pub use spot::{Patch, Rect};

/// What a spot does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpotKind {
    /// Copies the source area, then matches its tone to the spot's surroundings.
    Heal,
    /// Copies the source area.
    Clone,
    /// Fills the spot with texture from around it (content-aware fill).
    Remove,
    /// Pulls the red of strongly red pixels down to the other channels and darkens them.
    RedEye,
    /// A kind this port does not know: validation drops the spot, as the web app does.
    #[default]
    #[serde(other)]
    Unknown,
}

/// One retouch spot (`RetouchSpot` in retouch.ts).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetouchSpot {
    pub id: String,
    pub kind: SpotKind,
    /// Centre of the spot (target area), 0..1.
    pub x: f64,
    pub y: f64,
    /// Radius as a fraction of the source's long side, 0.001..0.25.
    pub radius: f64,
    /// 0..100: width of the soft edge as a share of the radius.
    pub feather: f64,
    /// 0..100
    pub opacity: f64,
    /// Centre of the area copied from (heal and clone). Missing (NaN), validation puts it on the
    /// spot's own centre.
    pub sx: f64,
    pub sy: f64,
    /// 0..100: how much a red-eye correction darkens the pupil.
    pub darken: f64,
}

impl Default for RetouchSpot {
    /// The fallbacks of `sanitizeRetouch`.
    fn default() -> Self {
        RetouchSpot { id: String::new(), kind: SpotKind::Unknown, x: 0.5, y: 0.5, radius: 0.02, feather: 30.0, opacity: 100.0, sx: f64::NAN, sy: f64::NAN, darken: 50.0 }
    }
}

impl RetouchSpot {
    /// True when both spots draw the same pixels: the same kind and numbers, whatever their ids
    /// (`spotKey` in retouchOps.ts).
    pub fn draws_like(&self, other: &RetouchSpot) -> bool {
        let numbers = |s: &RetouchSpot| [s.x, s.y, s.radius, s.feather, s.opacity, s.sx, s.sy, s.darken];
        self.kind == other.kind && numbers(self) == numbers(other)
    }
}

pub const MAX_SPOTS: usize = 500;
/// Budget for the summed area of all spots (π·radius², in units of the long side squared): it
/// bounds the rendering work of a crafted or runaway edit.
pub const MAX_RETOUCH_AREA: f64 = 1.0;
/// Least budget a remove spot takes, however small: its fill costs a few tenths of a second at
/// most, whatever its size, so at most 40 of them fit.
pub const REMOVE_MIN_COST: f64 = MAX_RETOUCH_AREA / 40.0;

/// A spot's share of the budget: its area, at least REMOVE_MIN_COST for remove spots.
fn spot_cost(kind: SpotKind, radius: f64) -> f64 {
    let area = std::f64::consts::PI * radius * radius;
    if kind == SpotKind::Remove {
        area.max(REMOVE_MIN_COST)
    } else {
        area
    }
}

/// Validates a spot list from untrusted data like the web app does on load (`sanitizeRetouch`):
/// spots of unknown kinds are dropped, numbers clamped (missing ones take the defaults), and
/// the list ends where the budget runs out. Ids are kept as they are: rendering does not read
/// them.
pub fn sanitize_retouch(spots: &[RetouchSpot]) -> Vec<RetouchSpot> {
    let mut out = Vec::new();
    let mut area = 0.0;
    for s in spots.iter().take(MAX_SPOTS).filter(|s| s.kind != SpotKind::Unknown) {
        let x = num(s.x, 0.0, 1.0, 0.5);
        let y = num(s.y, 0.0, 1.0, 0.5);
        let radius = num(s.radius, 0.001, 0.25, 0.02);
        area += spot_cost(s.kind, radius);
        // With room for rounding: 40 minimal remove spots fit.
        if area > MAX_RETOUCH_AREA + 1e-9 {
            break;
        }
        out.push(RetouchSpot {
            id: s.id.clone(),
            kind: s.kind,
            x,
            y,
            radius,
            feather: num(s.feather, 0.0, 100.0, 30.0),
            opacity: num(s.opacity, 0.0, 100.0, 100.0),
            sx: num(s.sx, 0.0, 1.0, x),
            sy: num(s.sy, 0.0, 1.0, y),
            darken: num(s.darken, 0.0, 100.0, 50.0),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_follows_the_web_app() {
        let spots: Vec<RetouchSpot> = serde_json::from_value(serde_json::json!([
            { "kind": "heal", "x": 1.5, "radius": 0.5, "sy": 0.2 },
            { "kind": "hologram", "x": 0.1 },
            { "kind": "redEye", "x": 0.3, "y": 0.4, "opacity": -5, "darken": 120 },
        ]))
        .unwrap();
        let clean = sanitize_retouch(&spots);
        assert_eq!(clean.len(), 2);
        let heal = &clean[0];
        assert_eq!((heal.kind, heal.x, heal.y, heal.radius, heal.feather, heal.sx, heal.sy), (SpotKind::Heal, 1.0, 0.5, 0.25, 30.0, 1.0, 0.2));
        let red = &clean[1];
        assert_eq!((red.kind, red.opacity, red.darken, red.sx, red.sy), (SpotKind::RedEye, 0.0, 100.0, 0.3, 0.4));
    }

    #[test]
    fn the_budget_ends_the_list() {
        let remove = RetouchSpot { kind: SpotKind::Remove, radius: 0.001, sx: 0.5, sy: 0.5, ..Default::default() };
        assert_eq!(sanitize_retouch(&vec![remove.clone(); 41]).len(), 40);
        let large = RetouchSpot { kind: SpotKind::Clone, radius: 0.25, ..Default::default() };
        // π/16 each: five fit in the budget of 1.
        assert_eq!(sanitize_retouch(&vec![large; 7]).len(), 5);
        assert!(remove.draws_like(&RetouchSpot { id: "other".into(), ..remove.clone() }));
    }
}
