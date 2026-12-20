//! Content-aware fill of a disc (Remove spots): port of pipeline/inpaint.ts. The disc is filled
//! with texture copied from its surroundings, chosen so that the result continues the structure
//! around it.
//!
//! Method (after Wexler, Shechtman & Irani, "Space-Time Completion of Video", 2007, with the
//! PatchMatch search of Barnes et al., 2009):
//! - A window of WINDOW radii around the disc is resampled so the disc is at most WORK_RADIUS
//!   working pixels across its radius, in perceptual (encoded) values, and halved into a pyramid.
//! - On the coarsest level the hole starts as a smooth fill from its border. On every level, each
//!   7 × 7 patch that overlaps the hole is matched to the most similar patch entirely outside it
//!   (propagation from neighbours plus random search), and each hole pixel becomes the average of
//!   what the overlapping patches' matches say it should be. The matches are carried up to the
//!   next level and refined there.
//! - The pyramid is solved on a grid no finer than 1/REFERENCE_SIZE of the photo's long side, so
//!   a preview and the full-size photo choose the same texture. On larger photos the matches are
//!   carried up to finer grids (each at most twice as fine), where the hole is refilled from its
//!   border inwards near the carried matches and refined with a small search.
//! - The result is a field of offsets: for every working pixel of the hole, where in the image
//!   its texture comes from. Drawing copies original pixels along them (spot.rs).
//!
//! Everything comes from the original pixels and a seed taken from the spot, so the same spot on
//! the same image always gets the same fill. Indices and offsets are integers, as in the web app;
//! level images are f32 like its Float32Arrays, sums f64.

use crate::color::encode;
use crate::js_math::{js_hypot, js_round};
use crate::LinearImage;

/// Largest hole radius (working pixels) that is solved directly; larger spots are scaled down.
const WORK_RADIUS: f64 = 40.0;
/// Image size (long side) whose pixels are the finest working pixels of the pyramid.
const REFERENCE_SIZE: f64 = 1024.0;
/// Patch radius: patches are 7 × 7.
const PATCH: i64 = 3;
/// Source window around the disc, in radii (texture is copied from within it).
const WINDOW: f64 = 3.0;
/// The coarsest level keeps the hole at least this big (working pixels of radius).
const MIN_LEVEL_RADIUS: f64 = 4.0;
/// A coarser level is used only with at least this many patches to copy from.
const MIN_SOURCES: usize = 64;
/// Fill/match rounds per level (the coarsest level gets twice as many).
const ROUNDS: usize = 4;
/// Random search radius (working pixels) on the grids finer than the reference grid: the carried
/// matches are right to within a coarser pixel.
const FINE_SEARCH: i64 = 2;
/// Finer grids are used only when the finest is at least this many times finer than the
/// reference grid.
const MIN_REFINE: f64 = 1.5;

/// Where the fill of a disc comes from: an offset per working pixel of the hole.
#[derive(Debug, PartialEq)]
pub struct InpaintField {
    /// Working grid size.
    pub width: usize,
    pub height: usize,
    /// Image position of the grid's top-left corner, and working pixels per image pixel.
    pub x0: f64,
    pub y0: f64,
    pub scale: f64,
    /// Offset to the source (working pixels, x and y) of each working pixel; None outside the hole.
    pub offsets: Vec<Option<[i32; 2]>>,
}

/// A small deterministic random generator (LCG), seeded from the spot.
struct Random(u32);

impl Random {
    fn new(seed: u32) -> Self {
        Random(if seed == 0 { 1 } else { seed })
    }

    /// 0..1
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 as f64 / 4_294_967_296.0
    }

    /// A random element of a non-empty list.
    fn pick(&mut self, list: &[usize]) -> usize {
        list[(self.next() * list.len() as f64) as usize]
    }
}

struct Level {
    w: usize,
    h: usize,
    /// Encoded RGB, 3 values a pixel; hole pixels hold the current estimate.
    img: Vec<f32>,
    hole: Vec<bool>,
    /// Pixels whose patch overlaps the hole: the patches that are matched.
    targets: Vec<usize>,
    in_target: Vec<bool>,
    /// Patch centres that may be copied from (patch entirely inside the level and outside the hole).
    valid: Vec<bool>,
    valid_list: Vec<usize>,
}

impl Level {
    fn new(w: usize, h: usize, img: Vec<f32>, hole: Vec<bool>) -> Self {
        let p = PATCH as usize;
        // Dilate the hole by the patch radius (square): every patch centred there overlaps the hole.
        let mut rows = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                rows[y * w + x] = (x.saturating_sub(p)..=(x + p).min(w - 1)).any(|k| hole[y * w + k]);
            }
        }
        let (mut targets, mut in_target) = (Vec::new(), vec![false; w * h]);
        let (mut valid_list, mut valid) = (Vec::new(), vec![false; w * h]);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if (y.saturating_sub(p)..=(y + p).min(h - 1)).any(|k| rows[k * w + x]) {
                    in_target[i] = true;
                    targets.push(i);
                } else if x >= p && y >= p && x + p < w && y + p < h {
                    valid[i] = true;
                    valid_list.push(i);
                }
            }
        }
        Level { w, h, img, hole, targets, in_target, valid, valid_list }
    }

    /// The level at half the size: 2 × 2 blocks averaged; a coarse pixel is in the hole when any of
    /// its children is.
    fn halved(&self) -> Level {
        let (w, h) = (self.w.div_ceil(2), self.h.div_ceil(2));
        let mut img = vec![0f32; w * h * 3];
        let mut hole = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let o = (y * w + x) * 3;
                let mut n = 0;
                for j in 2 * y..(2 * y + 2).min(self.h) {
                    for i in 2 * x..(2 * x + 2).min(self.w) {
                        let s = j * self.w + i;
                        hole[y * w + x] |= self.hole[s];
                        // Summed in f32, as in the web app's Float32Array.
                        for c in 0..3 {
                            img[o + c] += self.img[s * 3 + c];
                        }
                        n += 1;
                    }
                }
                for c in 0..3 {
                    img[o + c] /= n as f32;
                }
            }
        }
        Level::new(w, h, img, hole)
    }

    /// Splits a pixel index into x and y.
    fn xy(&self, p: usize) -> (i64, i64) {
        ((p % self.w) as i64, (p / self.w) as i64)
    }

    /// The pixel index of (x, y) when it lies in the level.
    fn index(&self, x: i64, y: i64) -> Option<usize> {
        (x >= 0 && y >= 0 && x < self.w as i64 && y < self.h as i64).then(|| y as usize * self.w + x as usize)
    }

    /// Squared difference of the patches at p (target, may reach outside the level) and q (valid
    /// source), over the pixels of p's patch that `counts`; stops past `limit` (checked after each
    /// row inside the level).
    fn distance(&self, p: usize, q: usize, limit: f64, counts: impl Fn(usize) -> bool) -> f64 {
        let (px, py) = self.xy(p);
        let dq = q as i64 - p as i64;
        let mut sum = 0.0;
        for y in py - PATCH..=py + PATCH {
            if y < 0 || y >= self.h as i64 {
                continue;
            }
            for x in px - PATCH..=px + PATCH {
                let Some(a) = self.index(x, y).filter(|&a| counts(a)) else { continue };
                let b = (a as i64 + dq) as usize;
                let d: [f64; 3] = std::array::from_fn(|c| self.img[a * 3 + c] as f64 - self.img[b * 3 + c] as f64);
                sum += d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            }
            if sum > limit {
                return sum;
            }
        }
        sum
    }

    /// Squared difference of the whole patches at p and q (`patchDistance`).
    fn patch_distance(&self, p: usize, q: usize, limit: f64) -> f64 {
        self.distance(p, q, limit, |_| true)
    }

    /// One PatchMatch pass over the targets: propagation from the previous neighbours, then random
    /// search in shrinking windows around the current match.
    fn patch_match(&self, nnf: &mut [usize], dist: &mut [f64], rand: &mut Random, reverse: bool, max_radius: i64) {
        let (w, n) = (self.w as i64, (self.w * self.h) as i64);
        let step: i64 = if reverse { -1 } else { 1 };
        let mut try_match = |p: usize, q: i64, nnf: &mut [usize]| {
            if q < 0 || q >= n || !self.valid[q as usize] {
                return;
            }
            let d = self.patch_distance(p, q as usize, dist[p]);
            if d < dist[p] {
                dist[p] = d;
                nnf[p] = q as usize;
            }
        };
        let count = self.targets.len();
        for t in 0..count {
            let p = self.targets[if reverse { count - 1 - t } else { t }];
            let (x, _) = self.xy(p);
            let pi = p as i64;
            // Propagation: the neighbour's match, shifted by one pixel (not wrapped into another row).
            let nx = x - step;
            if nx >= 0 && nx < w && self.in_target[(pi - step) as usize] {
                let neighbour = nnf[(pi - step) as usize] as i64;
                let q = neighbour + step;
                if q % w == neighbour % w + step {
                    try_match(p, q, nnf);
                }
            }
            let ny = pi - step * w;
            if ny >= 0 && ny < n && self.in_target[ny as usize] {
                try_match(p, nnf[ny as usize] as i64 + step * w, nnf);
            }
            let mut radius = max_radius;
            while radius >= 1 {
                let (q0x, q0y) = self.xy(nnf[p]);
                let qx = q0x + js_round((rand.next() * 2.0 - 1.0) * radius as f64) as i64;
                let qy = q0y + js_round((rand.next() * 2.0 - 1.0) * radius as f64) as i64;
                if let Some(q) = self.index(qx, qy) {
                    try_match(p, q as i64, nnf);
                }
                radius >>= 1;
            }
        }
    }

    /// Sets every hole pixel to the mean of what the patches overlapping it propose (their matches).
    fn vote(&mut self, nnf: &[usize]) {
        let mut next = self.img.clone();
        for p in (0..self.w * self.h).filter(|&p| self.hole[p]) {
            let (px, py) = self.xy(p);
            let (mut n, mut sum) = (0, [0.0f64; 3]);
            for dy in -PATCH..=PATCH {
                for dx in -PATCH..=PATCH {
                    let Some(c) = self.index(px - dx, py - dy).filter(|&c| self.in_target[c]) else { continue };
                    let s = (nnf[c] as i64 + dy * self.w as i64 + dx) as usize * 3;
                    add_rgb(&mut sum, &self.img[s..s + 3]);
                    n += 1;
                }
            }
            if n > 0 {
                write_mean(&mut next[p * 3..p * 3 + 3], sum, n);
            }
        }
        self.img = next;
    }

    /// Initial fill of the coarsest hole: repeatedly averages the known 8-neighbours, inwards
    /// from the border.
    fn fill_from_border(&mut self) {
        let mut known: Vec<bool> = self.hole.iter().map(|&h| !h).collect();
        loop {
            let mut done = Vec::new();
            for p in (0..self.w * self.h).filter(|&p| !known[p]) {
                let (n, sum) = self.neighbours(p).filter(|&q| known[q]).fold((0, [0.0f64; 3]), |(n, mut sum), q| {
                    add_rgb(&mut sum, &self.img[q * 3..q * 3 + 3]);
                    (n + 1, sum)
                });
                if n > 0 {
                    write_mean(&mut self.img[p * 3..p * 3 + 3], sum, n);
                    done.push(p);
                }
            }
            if done.is_empty() {
                return;
            }
            for p in done {
                known[p] = true;
            }
        }
    }

    /// The pixels of the 3 × 3 block around p (p included) inside the level, row by row.
    fn neighbours(&self, p: usize) -> impl Iterator<Item = usize> + '_ {
        let (x, y) = (p % self.w, p / self.w);
        let xs = x.saturating_sub(1)..=(x + 1).min(self.w - 1);
        (y.saturating_sub(1)..=(y + 1).min(self.h - 1)).flat_map(move |j| xs.clone().map(move |i| j * self.w + i))
    }

    /// Rounds of matching and voting; the random search looks at most `max_radius` pixels away.
    fn refine(&mut self, nnf: &mut [usize], rounds: usize, rand: &mut Random, max_radius: i64) {
        let mut dist = vec![0.0; self.w * self.h];
        for _ in 0..rounds {
            for &p in &self.targets {
                dist[p] = self.patch_distance(p, nnf[p], f64::INFINITY);
            }
            self.patch_match(nnf, &mut dist, rand, false, max_radius);
            self.patch_match(nnf, &mut dist, rand, true, max_radius);
            self.vote(nnf);
        }
    }

    /// Refills the hole of a finer grid from its border inwards, ring by ring, copying each hole
    /// pixel's chosen source value into it (`fillInwards`). The carried matches say where the
    /// copied regions lie, not how texture finer than the coarser grid lines up inside them, so
    /// that is decided from the surroundings inwards. Candidates for a pixel are its carried match
    /// shifted by up to FINE_SEARCH pixels, and the matches of its filled neighbours while they
    /// stay that close to the carried match of some target within one coarser pixel (`cell`). The
    /// candidate whose patch best fits the pixels decided so far wins.
    fn fill_inwards(&mut self, nnf: &mut [usize], cell: i64) {
        let (w, h) = (self.w as i64, self.h as i64);
        let carried = nnf.to_vec();
        let mut decided: Vec<bool> = self.hole.iter().map(|&h| !h).collect();
        let mut ring: Vec<usize> = (0..self.w * self.h).filter(|&p| self.hole[p] && self.neighbours(p).any(|q| decided[q])).collect();
        let mut queued = vec![false; self.w * self.h];
        for &p in &ring {
            queued[p] = true;
        }
        while !ring.is_empty() {
            for &p in &ring {
                let (x, y) = self.xy(p);
                let (qx, qy) = self.xy(carried[p]);
                let mut best = nnf[p];
                let mut best_dist = if self.valid[best] { self.distance(p, best, f64::INFINITY, |a| decided[a]) } else { f64::INFINITY };
                let consider = |q: i64, best: &mut usize, best_dist: &mut f64| {
                    if q < 0 || q >= w * h || q as usize == *best || !self.valid[q as usize] {
                        return;
                    }
                    let d = self.distance(p, q as usize, *best_dist, |a| decided[a]);
                    if d < *best_dist {
                        *best_dist = d;
                        *best = q as usize;
                    }
                };
                for j in -FINE_SEARCH..=FINE_SEARCH {
                    for i in -FINE_SEARCH..=FINE_SEARCH {
                        if qx + i >= 0 && qx + i < w {
                            consider((qy + j) * w + qx + i, &mut best, &mut best_dist);
                        }
                    }
                }
                // The filled neighbours' matches, shifted to p.
                for n in self.neighbours(p).filter(|&n| self.hole[n] && decided[n]) {
                    let (i, _) = self.xy(n);
                    let sx = (nnf[n] % self.w) as i64 + (x - i);
                    let q = nnf[n] as i64 + (p as i64 - n as i64);
                    // A q outside the level is no candidate (and nothing else depends on the check).
                    if sx >= 0 && sx < w && q >= 0 && q < w * h && self.near_carried(&carried, cell, q as usize, x, y) {
                        consider(q, &mut best, &mut best_dist);
                    }
                }
                nnf[p] = best;
                for c in 0..3 {
                    self.img[p * 3 + c] = self.img[best * 3 + c];
                }
                decided[p] = true;
            }
            let mut next = Vec::new();
            for &p in &ring {
                for n in self.neighbours(p) {
                    if self.hole[n] && !queued[n] {
                        queued[n] = true;
                        next.push(n);
                    }
                }
            }
            ring = next;
        }
    }

    /// Whether source q for pixel (x, y) lies near the carried match of a target within `cell`
    /// pixels of it (`nearCarried`).
    fn near_carried(&self, carried: &[usize], cell: i64, q: usize, x: i64, y: i64) -> bool {
        let (w, h) = (self.w as i64, self.h as i64);
        let (ox, oy) = ((q % self.w) as i64 - x, (q / self.w) as i64 - y);
        for j in (y - cell).max(0)..=(y + cell).min(h - 1) {
            for i in (x - cell).max(0)..=(x + cell).min(w - 1) {
                let m = (j * w + i) as usize;
                if !self.in_target[m] {
                    continue;
                }
                let (cx, cy) = self.xy(carried[m]);
                if (cx - i - ox).abs() <= FINE_SEARCH && (cy - j - oy).abs() <= FINE_SEARCH {
                    return true;
                }
            }
        }
        false
    }
}

/// Adds an RGB pixel to a sum.
fn add_rgb(sum: &mut [f64; 3], rgb: &[f32]) {
    for (total, &v) in sum.iter_mut().zip(rgb) {
        *total += v as f64;
    }
}

/// Writes the mean of `n` pixels whose sum is `sum` into an RGB pixel.
fn write_mean(rgb: &mut [f32], sum: [f64; 3], n: u32) {
    for (out, total) in rgb.iter_mut().zip(sum) {
        *out = (total / n as f64) as f32;
    }
}

/// The window around a disc, resampled onto a working grid.
struct Grid {
    /// Image position of the top-left corner, and working pixels per image pixel.
    x0: f64,
    y0: f64,
    scale: f64,
    level: Level,
}

impl Grid {
    /// Resamples the window around the disc at (cx, cy), radius r, onto a grid of `scale` working
    /// pixels per image pixel (`buildGrid`). The grid is aligned on the disc's centre and clipped
    /// to whole working pixels inside the image. None when nothing can be copied from.
    fn new(orig: &LinearImage, cx: f64, cy: f64, r: f64, scale: f64) -> Option<Grid> {
        let (full_w, full_h) = (orig.width as f64, orig.height as f64);
        let step = 1.0 / scale;
        let half = WINDOW * r + (PATCH + 2) as f64 * step;
        let reach_out = (half * scale).ceil();
        let left = reach_out.min((cx * scale).floor());
        let above = reach_out.min((cy * scale).floor());
        let w = left + reach_out.min(((full_w - cx) * scale).floor());
        let h = above + reach_out.min(((full_h - cy) * scale).floor());
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let (w, h) = (w as usize, h as usize);
        let x0 = cx - left * step;
        let y0 = cy - above * step;

        // Area-average the window onto the working grid (linear light), then encode. Every working
        // pixel lies inside the image and holds at least one pixel centre (step >= 1).
        let mut sum = vec![0.0f64; w * h * 3];
        let mut count = vec![0.0f64; w * h];
        let cells = |first: f64, size: usize, full: f64| (first.floor().max(0.0) as usize)..((first + size as f64 * step).ceil().min(full) as usize);
        for y in cells(y0, h, full_h) {
            let j = ((y as f64 + 0.5 - y0) * scale).floor();
            if j < 0.0 || j >= h as f64 {
                continue;
            }
            for x in cells(x0, w, full_w) {
                let i = ((x as f64 + 0.5 - x0) * scale).floor();
                if i < 0.0 || i >= w as f64 {
                    continue;
                }
                let s = (y * orig.width as usize + x) * 4;
                let o = j as usize * w + i as usize;
                for c in 0..3 {
                    sum[o * 3 + c] += orig.data[s + c] as f64;
                }
                count[o] += 1.0;
            }
        }
        let mut img = vec![0f32; w * h * 3];
        let mut hole = vec![false; w * h];
        // A working pixel is in the hole when its area reaches into the disc (with a pixel to spare).
        let reach = r + 1.5 * step;
        for j in 0..h {
            for i in 0..w {
                let o = j * w + i;
                let n = count[o].max(1.0);
                for c in 0..3 {
                    img[o * 3 + c] = encode((sum[o * 3 + c] / n).max(0.0)) as f32;
                }
                hole[o] = js_hypot(&[x0 + (i as f64 + 0.5) * step - cx, y0 + (j as f64 + 0.5) * step - cy]) <= reach;
            }
        }
        let level = Level::new(w, h, img, hole);
        (!level.valid_list.is_empty()).then_some(Grid { x0, y0, scale, level })
    }

    /// Carries matches from this grid to a finer one over the same disc (`carryUp`): every target
    /// of the fine grid takes the offset of the coarse working pixel it lies in, scaled to fine
    /// pixels; one whose carried match cannot be copied from gets a random source.
    fn carry_up(&self, nnf: &[usize], fine: &Grid, rand: &mut Random) -> Vec<usize> {
        let ratio = fine.scale / self.scale;
        let (coarse, level) = (&self.level, &fine.level);
        let (cw, ch) = (coarse.w as f64, coarse.h as f64);
        let mut next = vec![0; level.w * level.h];
        for &p in &level.targets {
            let (i, j) = level.xy(p);
            let ic = ((fine.x0 + (i as f64 + 0.5) / fine.scale - self.x0) * self.scale).floor().max(0.0).min(cw - 1.0) as i64;
            let jc = ((fine.y0 + (j as f64 + 0.5) / fine.scale - self.y0) * self.scale).floor().max(0.0).min(ch - 1.0) as i64;
            let c = (jc * coarse.w as i64 + ic) as usize;
            let carried = coarse.in_target[c].then(|| {
                let (mx, my) = coarse.xy(nnf[c]);
                level.index(i + js_round((mx - ic) as f64 * ratio) as i64, j + js_round((my - jc) as f64 * ratio) as i64)
            });
            next[p] = match carried.flatten() {
                Some(q) if level.valid[q] => q,
                _ => rand.pick(&level.valid_list),
            };
        }
        next
    }
}

/// The finer grids' scales after the reference grid's (`base`), ending at `fine`: halving down
/// from `fine` while still finer than `base`. None when `fine` is less than MIN_REFINE times
/// `base`.
fn finer_scales(base: f64, fine: f64) -> Vec<f64> {
    let mut scales = Vec::new();
    if fine < base * MIN_REFINE {
        return scales;
    }
    let mut s = fine;
    while s > base {
        scales.insert(0, s);
        s /= 2.0;
    }
    scales
}

/// Working pixels per image pixel of the reference grid (the coarsest grid inpaint_field builds).
fn base_scale(width: u32, height: u32, r: f64) -> f64 {
    1f64.min(WORK_RADIUS / r).min(REFERENCE_SIZE / width.max(height) as f64)
}

/// The fill of the disc at (cx, cy) with radius r (image pixels) of `orig` (`inpaintField`).
/// None when there is not enough image around the disc to copy from.
pub fn inpaint_field(orig: &LinearImage, cx: f64, cy: f64, r: f64, seed: u32) -> Option<InpaintField> {
    // The hole is at most WORK_RADIUS working pixels across its radius, and the pyramid is solved
    // with working pixels no finer than 1/REFERENCE_SIZE of the long side.
    let fine_scale = 1f64.min(WORK_RADIUS / r);
    let Grid { x0, y0, scale, level } = Grid::new(orig, cx, cy, r, base_scale(orig.width, orig.height, r))?;

    let mut levels = vec![level];
    let mut level_radius = r * scale;
    // Coarser levels while the hole stays a few pixels wide and there is still something to copy
    // from (a spot covering most of the photo's height runs out of whole patches beside it).
    while level_radius / 2.0 >= MIN_LEVEL_RADIUS {
        let coarser = levels.last().expect("starts with the base level").halved();
        if coarser.valid_list.len() < MIN_SOURCES {
            break;
        }
        levels.push(coarser);
        level_radius /= 2.0;
    }

    let mut rand = Random::new(seed);
    let mut nnf: Vec<usize> = Vec::new();
    let coarsest = levels.len() - 1;
    for k in (0..=coarsest).rev() {
        let (finer, coarser) = levels.split_at_mut(k + 1);
        let level = &mut finer[k];
        let mut next = vec![0; level.w * level.h];
        match coarser.first() {
            None => {
                level.fill_from_border();
                for &p in &level.targets {
                    next[p] = rand.pick(&level.valid_list);
                }
            }
            Some(coarse) => {
                // Carry the coarser matches up: same relative position, doubled.
                for &p in &level.targets {
                    let (x, y) = (p % level.w, p / level.w);
                    let c = (y >> 1) * coarse.w + (x >> 1);
                    let carried = coarse.in_target[c].then(|| {
                        let (qx, qy) = ((nnf[c] % coarse.w) * 2 + (x & 1), (nnf[c] / coarse.w) * 2 + (y & 1));
                        (qx < level.w && qy < level.h).then(|| qy * level.w + qx)
                    });
                    next[p] = match carried.flatten() {
                        Some(q) if level.valid[q] => q,
                        _ => rand.pick(&level.valid_list),
                    };
                }
                level.vote(&next);
            }
        }
        nnf = next;
        let rounds = if k == coarsest { 2 * ROUNDS } else { ROUNDS };
        let max_radius = level.w.max(level.h) as i64;
        level.refine(&mut nnf, rounds, &mut rand, max_radius);
    }

    // Finer grids (photos larger than REFERENCE_SIZE), each starting from the previous grid's
    // matches and searching only near them, so the copied regions stay the same.
    let mut grid = Grid { x0, y0, scale, level: levels.swap_remove(0) };
    for fine_scale in finer_scales(scale, fine_scale) {
        let Some(mut fine) = Grid::new(orig, cx, cy, r, fine_scale) else { break };
        nnf = grid.carry_up(&nnf, &fine, &mut rand);
        fine.level.fill_inwards(&mut nnf, (fine.scale / grid.scale).ceil() as i64);
        fine.level.refine(&mut nnf, ROUNDS, &mut rand, FINE_SEARCH);
        grid = fine;
    }

    let top = &grid.level;
    let offsets = (0..top.w * top.h)
        .map(|p| {
            top.hole[p].then(|| {
                let ((sx, sy), (x, y)) = (top.xy(nnf[p]), top.xy(p));
                [(sx - x) as i32, (sy - y) as i32]
            })
        })
        .collect();
    Some(InpaintField { width: top.w, height: top.h, x0: grid.x0, y0: grid.y0, scale: grid.scale, offsets })
}

/// The fill's source positions for image pixel centre (px, py): the offsets of the up to four
/// nearest working pixels in the hole, blended bilinearly, as `[x, y, weight]` (`fillSources`).
/// Empty: no fill here.
pub fn fill_sources(field: &InpaintField, px: f64, py: f64) -> Vec<[f64; 3]> {
    let u = (px - field.x0) * field.scale - 0.5;
    let v = (py - field.y0) * field.scale - 0.5;
    let (i0, j0) = (u.floor(), v.floor());
    let (fu, fv) = (u - i0, v - j0);
    let mut out = Vec::with_capacity(4);
    let mut total = 0.0;
    for k in 0..4 {
        let (right, below) = (k & 1 == 1, k >> 1 == 1);
        let i = (i0 + right as u8 as f64).max(0.0).min((field.width - 1) as f64) as usize;
        let j = (j0 + below as u8 as f64).max(0.0).min((field.height - 1) as f64) as usize;
        let weight = (if right { fu } else { 1.0 - fu }) * (if below { fv } else { 1.0 - fv });
        let Some([dx, dy]) = field.offsets[j * field.width + i].filter(|_| weight > 0.0) else { continue };
        out.push([px + dx as f64 / field.scale, py + dy as f64 / field.scale, weight]);
        total += weight;
    }
    for source in &mut out {
        source[2] /= total;
    }
    out
}
