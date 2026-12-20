//! Drawing a spot list onto an image, whole (`applyRetouch`) or as the patches that bring a
//! retouched copy up to date (`RetouchPatcher`), with the fill cache of inpaint.ts.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use super::inpaint::{inpaint_field, InpaintField};
use super::spot::{centre_px, radius_px, spot_area, spot_rect, spot_seed, CorrectionGrid, Patch, Rect, SpotWork};
use super::{RetouchSpot, SpotKind};
use crate::LinearImage;

/// Edge of the tiles patches are cut into, so a patch never grows much beyond what changed.
const PATCH_TILE: usize = 256;
/// Fills remembered per image: more than the remove spots a photo can have (see REMOVE_MIN_COST).
const FILL_CACHE_SIZE: usize = 48;

/// `orig` with every spot drawn (the CPU pipeline); `orig` itself when there are none.
pub fn apply_retouch<'a>(orig: &'a LinearImage, spots: &[RetouchSpot]) -> Cow<'a, LinearImage> {
    if spots.is_empty() {
        return Cow::Borrowed(orig);
    }
    let all = Rect { x0: 0, y0: 0, x1: orig.width as usize, y1: orig.height as usize };
    let (patches, _) = draw_patches(orig, spots, vec![all], &mut FillCache::default());
    let data = patches.into_iter().next().expect("one patch per rectangle").data;
    Cow::Owned(LinearImage { width: orig.width, height: orig.height, data })
}

/// What an update computed besides copying and blending pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetouchWork {
    pub patches: usize,
    /// Heal corrections computed (each spot once per update, when its area is redrawn).
    pub heal_corrections: usize,
    /// Removal fills computed (the others came from the cache).
    pub fills: usize,
}

/// Tracks which spots a renderer's copy of an image shows, and makes the patches that bring it up
/// to date: the areas of the spots that changed, restored from the original and redrawn with
/// every spot that touches them. One patcher per original image: it remembers that image's fills.
#[derive(Default)]
pub struct RetouchPatcher {
    /// The spots the copy shows.
    applied: Vec<RetouchSpot>,
    fills: FillCache,
    last_work: RetouchWork,
}

impl RetouchPatcher {
    /// The patches to write over the copy of `original` so that it shows `spots` (none when
    /// nothing changed). Spots that only moved in the list's middle are found by comparing the
    /// longest common start and end, as the web app does: a slider step redraws nothing.
    pub fn update(&mut self, original: &LinearImage, spots: &[RetouchSpot]) -> Vec<Patch> {
        let old = &self.applied;
        let same = |a: &RetouchSpot, b: &RetouchSpot| a.draws_like(b);
        let start = old.iter().zip(spots).take_while(|(a, b)| same(a, b)).count();
        if start == old.len() && start == spots.len() {
            self.last_work = RetouchWork::default();
            return Vec::new();
        }
        let end = old[start..].iter().rev().zip(spots[start..].iter().rev()).take_while(|(a, b)| same(a, b)).count();
        let (width, height) = (original.width, original.height);
        let dirty: Vec<Rect> =
            old[start..old.len() - end].iter().chain(&spots[start..spots.len() - end]).map(|s| spot_rect(s, width, height)).filter(|r| !r.is_empty()).collect();
        self.applied = spots.to_vec();
        let (patches, work) = draw_patches(original, spots, tile_patches(&dirty), &mut self.fills);
        self.last_work = work;
        patches
    }

    /// What the last update computed.
    pub fn last_work(&self) -> RetouchWork {
        self.last_work
    }
}

/// Cuts dirty rectangles into PATCH_TILE tiles: one patch per touched tile, covering the dirty
/// parts inside it. A chain of overlapping spots (a wire across the frame) then yields tiles
/// along the chain, not one rectangle spanning the photo.
fn tile_patches(rects: &[Rect]) -> Vec<Rect> {
    let mut tiles: BTreeMap<(usize, usize), Rect> = BTreeMap::new();
    for r in rects {
        for ty in r.y0 / PATCH_TILE..r.y1.div_ceil(PATCH_TILE) {
            for tx in r.x0 / PATCH_TILE..r.x1.div_ceil(PATCH_TILE) {
                let tile = Rect { x0: tx * PATCH_TILE, y0: ty * PATCH_TILE, x1: (tx + 1) * PATCH_TILE, y1: (ty + 1) * PATCH_TILE };
                if let Some(part) = r.intersect(&tile) {
                    tiles.entry((ty, tx)).and_modify(|t| *t = t.union(&part)).or_insert(part);
                }
            }
        }
    }
    tiles.into_values().collect()
}

/// Copies of `rects` of `orig` with every spot drawn that touches them, in list order. Each
/// spot's heal correction or fill is computed once, however many patches it is drawn into; the
/// fills that are not remembered yet are computed first, in parallel.
fn draw_patches(orig: &LinearImage, spots: &[RetouchSpot], rects: Vec<Rect>, fills: &mut FillCache) -> (Vec<Patch>, RetouchWork) {
    let (width, height) = (orig.width, orig.height);
    let drawn = |spot: &RetouchSpot| rects.iter().any(|rect| spot_area(spot, width, height, rect).is_some());
    let jobs = spots.iter().filter(|s| s.kind == SpotKind::Remove && drawn(s)).map(|s| FillJob::of(s, width, height));
    let mut work = RetouchWork { patches: rects.len(), fills: fills.compute_missing(orig, jobs.collect()), ..Default::default() };
    let mut prepared: Vec<Option<SpotWork>> = spots.iter().map(|_| None).collect();
    let patches = rects
        .into_iter()
        .map(|rect| {
            let mut patch = Patch::copy_of(orig, rect);
            for (spot, prepared) in spots.iter().zip(&mut prepared) {
                let Some(area) = spot_area(spot, width, height, &rect) else { continue };
                let spot_work = prepared.get_or_insert_with(|| match spot.kind {
                    SpotKind::Heal => {
                        work.heal_corrections += 1;
                        SpotWork::Heal(CorrectionGrid::new(orig, spot))
                    }
                    SpotKind::Remove => {
                        let job = FillJob::of(spot, width, height);
                        // Computed above, unless more fills were needed than the cache holds.
                        SpotWork::Fill(fills.get(&job).unwrap_or_else(|| {
                            work.fills += 1;
                            fills.compute(orig, job)
                        }))
                    }
                    SpotKind::Clone | SpotKind::RedEye | SpotKind::Unknown => SpotWork::Nothing,
                });
                patch.draw(orig, spot, area, spot_work);
            }
            patch
        })
        .collect();
    (patches, work)
}

/// A remove spot's fill as inpaint_field computes it: the disc in pixels of the image, and the seed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FillJob {
    cx: f64,
    cy: f64,
    r: f64,
    seed: u32,
}

impl FillJob {
    fn of(spot: &RetouchSpot, width: u32, height: u32) -> Self {
        let (cx, cy) = centre_px(spot, width, height);
        FillJob { cx, cy, r: radius_px(spot, width, height), seed: spot_seed(spot) }
    }
}

/// Fills of one image, most recently used last. None: nothing around the spot to copy from.
#[derive(Default)]
struct FillCache {
    entries: Vec<(FillJob, Option<Arc<InpaintField>>)>,
}

impl FillCache {
    /// The remembered fill of `job`, now the most recently used.
    fn get(&mut self, job: &FillJob) -> Option<Option<Arc<InpaintField>>> {
        let i = self.entries.iter().position(|(known, _)| known == job)?;
        let entry = self.entries.remove(i);
        let field = entry.1.clone();
        self.entries.push(entry);
        Some(field)
    }

    fn insert(&mut self, job: FillJob, field: Option<Arc<InpaintField>>) {
        self.entries.retain(|(known, _)| *known != job);
        self.entries.push((job, field));
        if self.entries.len() > FILL_CACHE_SIZE {
            self.entries.remove(0);
        }
    }

    /// Computes and remembers the fill of `job`.
    fn compute(&mut self, orig: &LinearImage, job: FillJob) -> Option<Arc<InpaintField>> {
        let field = inpaint_field(orig, job.cx, job.cy, job.r, job.seed).map(Arc::new);
        self.insert(job, field.clone());
        field
    }

    /// Computes and remembers the fills of `jobs` that are not remembered yet, as many at once as
    /// there are cores. Returns how many it computed.
    fn compute_missing(&mut self, orig: &LinearImage, jobs: Vec<FillJob>) -> usize {
        let mut missing: Vec<FillJob> = Vec::new();
        for job in jobs {
            if !missing.contains(&job) && self.get(&job).is_none() {
                missing.push(job);
            }
        }
        let jobs = missing;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        for chunk in jobs.chunks(threads) {
            let fields: Vec<Option<InpaintField>> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk.iter().map(|job| scope.spawn(move || inpaint_field(orig, job.cx, job.cy, job.r, job.seed))).collect();
                handles.into_iter().map(|h| h.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
            });
            for (job, field) in chunk.iter().zip(fields) {
                self.insert(*job, field.map(Arc::new));
            }
        }
        jobs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A textured image: smooth gradients and a fine pattern.
    fn image(width: u32, height: u32) -> LinearImage {
        let data = (0..width * height)
            .flat_map(|i| {
                let (x, y) = ((i % width) as f32, (i / width) as f32);
                let pattern = if (x as u32 / 3 + y as u32 / 5).is_multiple_of(2) { 0.2 } else { 0.0 };
                [0.1 + x / width as f32 * 0.6 + pattern, 0.3 + y / height as f32 * 0.3, 0.25 + pattern, 1.0]
            })
            .collect();
        LinearImage { width, height, data }
    }

    fn spot(kind: SpotKind, x: f64, y: f64, radius: f64) -> RetouchSpot {
        RetouchSpot { kind, x, y, radius, sx: (x + 0.15) % 1.0, sy: y, ..Default::default() }
    }

    fn patched(orig: &LinearImage, copy: &mut LinearImage, patcher: &mut RetouchPatcher, spots: &[RetouchSpot]) {
        for patch in patcher.update(orig, spots) {
            patch.write_into(copy);
        }
    }

    #[test]
    fn patches_redraw_only_what_changed() {
        let orig = image(600, 300);
        let mut spots: Vec<RetouchSpot> = (0..6).map(|i| spot(SpotKind::Heal, 0.1 + i as f64 * 0.15, 0.3, 0.02)).collect();
        spots.push(spot(SpotKind::Remove, 0.4, 0.7, 0.03));
        spots.push(spot(SpotKind::Clone, 0.42, 0.72, 0.03));
        spots.push(RetouchSpot { feather: 0.0, opacity: 60.0, ..spot(SpotKind::RedEye, 0.8, 0.8, 0.05) });
        let mut patcher = RetouchPatcher::default();
        let mut copy = orig.clone();
        patched(&orig, &mut copy, &mut patcher, &spots);
        assert_eq!(copy.data, apply_retouch(&orig, &spots).data);
        assert_eq!((patcher.last_work().heal_corrections, patcher.last_work().fills), (6, 1));

        // Nothing changed (a slider step): no patches, nothing computed.
        assert!(patcher.update(&orig, &spots).is_empty());
        assert_eq!(patcher.last_work(), RetouchWork::default());

        // One heal spot moved: only its correction is computed again, the fill is remembered.
        spots[2].x += 0.01;
        spots[2].id = "renamed".into();
        patched(&orig, &mut copy, &mut patcher, &spots);
        assert_eq!(copy.data, apply_retouch(&orig, &spots).data);
        assert_eq!((patcher.last_work().heal_corrections, patcher.last_work().fills), (1, 0));

        // The overlapping clone spot moved off the removal: the fill is drawn again from the cache.
        spots[7].y = 0.2;
        patched(&orig, &mut copy, &mut patcher, &spots);
        assert_eq!(copy.data, apply_retouch(&orig, &spots).data);
        assert_eq!(patcher.last_work().fills, 0);

        // Spots removed: their areas are restored.
        patched(&orig, &mut copy, &mut patcher, &[]);
        assert_eq!(copy.data, orig.data);
    }

    #[test]
    fn spots_at_the_edge_and_tiny_images_are_safe() {
        let tiny = image(3, 2);
        let spots = [spot(SpotKind::Remove, 0.0, 0.0, 0.25), spot(SpotKind::Heal, 1.0, 1.0, 0.25), spot(SpotKind::Clone, 0.5, 0.5, 0.001)];
        let out = apply_retouch(&tiny, &spots);
        assert!(out.data.iter().all(|v| v.is_finite()));
        let wide = image(700, 40);
        let edge = [spot(SpotKind::Remove, 0.999, 0.5, 0.05), spot(SpotKind::Heal, 0.0, 0.0, 0.25)];
        assert!(apply_retouch(&wide, &edge).data.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn patches_follow_the_tiles() {
        let rects = tile_patches(&[Rect { x0: 250, y0: 10, x1: 270, y1: 20 }, Rect { x0: 100, y0: 15, x1: 110, y1: 300 }]);
        // The first tile holds parts of both rectangles: their bounding box.
        assert_eq!(
            rects,
            [
                Rect { x0: 100, y0: 10, x1: 256, y1: 256 },
                Rect { x0: 256, y0: 10, x1: 270, y1: 20 },
                Rect { x0: 100, y0: 256, x1: 110, y1: 300 },
            ]
        );
    }
}
