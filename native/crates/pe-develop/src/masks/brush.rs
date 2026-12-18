//! Rasterises brush mask components into an image-space coverage plane (port of
//! `src/modules/develop/pipeline/brushRaster.ts`).
//!
//! Each stroke is a chain of capsules (segments with the brush radius); within one stroke the
//! coverage is the maximum over its segments, so painting over the same spot in one stroke does
//! not build up. A finished stroke is composited onto the plane with its flow (paint: towards the
//! stroke's density, erase: towards 0). Planes are f32 like the TypeScript Float32Arrays.
//!
//! Rendered planes are cached by value, so dragging a slider does not draw every stroke again.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use super::settings::BrushStroke;
use super::MaskPlane;
use crate::color::smoothstep;

/// Plane size along the source's long side.
pub const BRUSH_RESOLUTION: f64 = 1024.0;
/// Memory the cache may keep beyond the planes of the current frame.
const CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Pixel rectangle; `x1` and `y1` are exclusive.
#[derive(Clone, Copy)]
struct Box2 {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

/// Max-accumulates the capsules of a whole stroke into `alpha` (`drawSegments` from point 0);
/// returns the pixels touched.
fn draw_stroke(alpha: &mut [f32], width: usize, height: usize, stroke: &BrushStroke) -> Option<Box2> {
    let long = width.max(height) as f64;
    let r = (stroke.size * long).max(0.5);
    let r2 = r * r;
    let inner = r * (1.0 - stroke.feather);
    let inner2 = inner * inner;
    let pts = &stroke.points;
    let n = pts.len() / 2;
    let mut touched: Option<Box2> = None;
    for k in 0..n {
        let (ax, ay) = (pts[k * 2] * width as f64, pts[k * 2 + 1] * height as f64);
        // The last point is drawn as a dot.
        let next = if k + 1 < n { k + 1 } else { k };
        let (bx, by) = (pts[next * 2] * width as f64, pts[next * 2 + 1] * height as f64);
        let x0 = (ax.min(bx) - r).floor().max(0.0);
        let x1 = (ax.max(bx) + r).ceil().min(width as f64 - 1.0);
        let y0 = (ay.min(by) - r).floor().max(0.0);
        let y1 = (ay.max(by) + r).ceil().min(height as f64 - 1.0);
        if x0 > x1 || y0 > y1 {
            continue;
        }
        let (x0, x1, y0, y1) = (x0 as usize, x1 as usize, y0 as usize, y1 as usize);
        touched = Some(match touched {
            None => Box2 { x0, y0, x1: x1 + 1, y1: y1 + 1 },
            Some(b) => Box2 { x0: b.x0.min(x0), y0: b.y0.min(y0), x1: b.x1.max(x1 + 1), y1: b.y1.max(y1 + 1) },
        });
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = dx * dx + dy * dy;
        for y in y0..=y1 {
            let py = y as f64 + 0.5;
            for x in x0..=x1 {
                let i = y * width + x;
                if alpha[i] >= 1.0 {
                    continue; // already fully covered by an earlier segment
                }
                let px = x as f64 + 0.5;
                let t = if len2 > 0.0 { (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (ex, ey) = (px - (ax + dx * t), py - (ay + dy * t));
                let d2 = ex * ex + ey * ey;
                if d2 >= r2 {
                    continue;
                }
                let a = if d2 <= inner2 { 1.0 } else { 1.0 - smoothstep(inner, r, d2.sqrt()) };
                if a > alpha[i] as f64 {
                    alpha[i] = a as f32;
                }
            }
        }
    }
    touched
}

/// Composites a stroke's coverage onto `plane` within `b` (`composite`).
fn composite(plane: &mut [f32], alpha: &[f32], stroke: &BrushStroke, b: Box2, width: usize) {
    for y in b.y0..b.y1 {
        for i in y * width + b.x0..y * width + b.x1 {
            let a = alpha[i] as f64 * stroke.flow;
            let base = plane[i] as f64;
            // Painting moves the weight towards the density (never lowering it); erasing towards 0.
            plane[i] = if stroke.erase { base * (1.0 - a) } else { base + (stroke.density - base).max(0.0) * a } as f32;
        }
    }
}

/// Size of the brush plane of a source with `aspect` = size / long side.
pub fn plane_size(aspect: [f64; 2]) -> (u32, u32) {
    ((BRUSH_RESOLUTION * aspect[0]).round().max(1.0) as u32, (BRUSH_RESOLUTION * aspect[1]).round().max(1.0) as u32)
}

/// Draws the strokes of a brush component, without the cache.
pub fn rasterize(strokes: &[BrushStroke], width: u32, height: u32) -> Vec<f32> {
    let (w, h) = (width as usize, height as usize);
    let mut plane = vec![0f32; w * h];
    let mut alpha = vec![0f32; w * h];
    for stroke in strokes {
        if let Some(b) = draw_stroke(&mut alpha, w, h, stroke) {
            composite(&mut plane, &alpha, stroke, b, w);
            for y in b.y0..b.y1 {
                alpha[y * w + b.x0..y * w + b.x1].fill(0.0);
            }
        }
    }
    plane
}

struct CacheEntry {
    hash: u64,
    width: u32,
    height: u32,
    strokes: Vec<BrushStroke>,
    plane: Arc<MaskPlane>,
    /// The frame (see [`BrushCache::begin_frame`]) in which the entry was last used.
    frame: u64,
}

/// Brush planes by value, least recently used first.
#[derive(Default)]
struct BrushCache {
    entries: Vec<CacheEntry>,
    frame: u64,
}

static CACHE: Mutex<BrushCache> = Mutex::new(BrushCache { entries: Vec::new(), frame: 0 });

fn strokes_hash(strokes: &[BrushStroke], width: u32, height: u32) -> u64 {
    let mut h = DefaultHasher::new();
    (width, height, strokes.len()).hash(&mut h);
    for s in strokes {
        for v in [s.size, s.feather, s.flow, s.density] {
            v.to_bits().hash(&mut h);
        }
        s.erase.hash(&mut h);
        s.points.len().hash(&mut h);
        for p in &s.points {
            p.to_bits().hash(&mut h);
        }
    }
    h.finish()
}

/// Starts a new frame: the planes used from now on are kept even beyond the memory budget, so a
/// frame never evicts its own planes.
pub fn begin_frame() {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).frame += 1;
}

/// Coverage plane of a brush component, from the cache when the same strokes were drawn before.
pub fn brush_plane(strokes: &[BrushStroke], aspect: [f64; 2]) -> Arc<MaskPlane> {
    let (width, height) = plane_size(aspect);
    let hash = strokes_hash(strokes, width, height);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let frame = cache.frame;
    let found = cache.entries.iter().position(|e| e.hash == hash && (e.width, e.height) == (width, height) && e.strokes == strokes);
    let mut entry = match found {
        Some(i) => cache.entries.remove(i),
        None => {
            let data = rasterize(strokes, width, height);
            let plane = Arc::new(MaskPlane::new(width, height, data).expect("brush plane size is valid"));
            CacheEntry { hash, width, height, strokes: strokes.to_vec(), plane, frame }
        }
    };
    entry.frame = frame;
    let plane = entry.plane.clone();
    cache.entries.push(entry);
    // Drop the least recently used planes beyond the budget, except those of this frame.
    let mut total: usize = cache.entries.iter().map(|e| e.plane.data().len() * 4).sum();
    cache.entries.retain(|e| {
        if total <= CACHE_BYTES || e.frame == frame {
            return true;
        }
        total -= e.plane.data().len() * 4;
        false
    });
    plane
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(points: Vec<f64>) -> BrushStroke {
        BrushStroke { size: 0.1, feather: 0.5, flow: 1.0, density: 1.0, erase: false, points }
    }

    #[test]
    fn a_stroke_covers_its_path_and_erasing_removes_it() {
        let paint = stroke(vec![0.2, 0.5, 0.8, 0.5]);
        let plane = rasterize(std::slice::from_ref(&paint), 100, 50);
        let at = |p: &[f32], x: usize, y: usize| p[y * 100 + x];
        assert_eq!(at(&plane, 50, 25), 1.0);
        assert_eq!(at(&plane, 50, 2), 0.0);
        assert!(at(&plane, 50, 18) > 0.0 && at(&plane, 50, 18) < 1.0, "feathered edge");
        let erase = BrushStroke { erase: true, flow: 0.5, ..stroke(vec![0.5, 0.5]) };
        let plane = rasterize(&[paint, erase], 100, 50);
        assert_eq!(at(&plane, 50, 25), 0.5);
        assert_eq!(at(&plane, 25, 25), 1.0);
    }

    #[test]
    fn density_caps_repeated_strokes() {
        let s = BrushStroke { density: 0.6, flow: 0.5, ..stroke(vec![0.5, 0.5]) };
        let plane = rasterize(&[s.clone(), s.clone(), s], 20, 20);
        let centre = plane[10 * 20 + 10];
        assert!((centre - 0.525).abs() < 1e-6, "0.3, then 0.45, then 0.525: {centre}");
    }

    #[test]
    fn the_cache_returns_the_same_plane_for_the_same_strokes() {
        begin_frame();
        let strokes = vec![stroke(vec![0.1, 0.1, 0.4, 0.3])];
        let a = brush_plane(&strokes, [1.0, 0.5]);
        let b = brush_plane(&strokes.clone(), [1.0, 0.5]);
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!((a.width(), a.height()), (1024, 512));
        let c = brush_plane(&[stroke(vec![0.1, 0.1, 0.4, 0.31])], [1.0, 0.5]);
        assert!(!Arc::ptr_eq(&a, &c));
    }
}
