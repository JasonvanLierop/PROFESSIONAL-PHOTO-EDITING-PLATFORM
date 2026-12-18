//! Tiled rendering: how a render too large for the GPU's buffers in one piece is split.
//!
//! The output is cut into tiles, and each tile is rendered as a window of the image with a margin
//! around it. The shaders count positions and downsampling blocks from the image's corner (see
//! develop.wgsl), so a window computes the same values as the whole image wherever its passes see
//! every neighbour they read. The whole-image passes are handled in one of two ways:
//!
//! - A plane downsampled by [`SHARED_FACTOR`] or more (a large blur: dehaze's dark channel,
//!   clarity at full size, most light buffers) holds 1/16 of the image's pixels or fewer. It is
//!   made once for the whole image and shared by every tile: a sweep over the tiles renders the
//!   stages before it, each tile reducing the blocks that start in it, and the plane is then
//!   blurred whole.
//! - Noise reduction and the other planes (sharpening, smaller blurs) reach a few dozen pixels:
//!   each tile makes them from its own window, whose margin covers that reach (as the web app's
//!   `windowPadding` in window.ts).
//!
//! Either way a tile computes exactly the values of a render in one piece.

use super::planes::{PlaneLayout, PlanePass};
use crate::geometry::GeometryParams;
use crate::params::RenderParams;
use crate::pipeline::Stage;

/// Edge of a tile before its margin, as the web app's export tiles. Smaller when a tile's
/// buffers would not fit the GPU's binding limit.
pub const TILE_EDGE: u32 = 2048;
/// When tiling, planes downsampled by at least this factor are made once for the whole image.
pub const SHARED_FACTOR: u32 = 4;
/// Renders of at most this many output pixels are done in one piece when the GPU's limits allow
/// (the web app's ONE_PIECE_PIXELS); larger ones are tiled, which bounds a render's GPU memory.
pub const ONE_PIECE_PIXELS: u64 = 16_000_000;
/// Tiles are not made smaller than this.
pub const MIN_TILE_EDGE: u32 = 16;

/// A rectangle of pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    pub fn right(&self) -> u32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> u32 {
        self.y + self.height
    }

    /// Grown by `margin` on every side, within an image of `width` × `height`.
    pub fn padded(&self, margin: u32, width: u32, height: u32) -> Rect {
        let (x, y) = (self.x.saturating_sub(margin), self.y.saturating_sub(margin));
        let (right, bottom) = (self.right().saturating_add(margin).min(width), self.bottom().saturating_add(margin).min(height));
        Rect { x, y, width: right - x, height: bottom - y }
    }

    /// x, y, width, height, as the shaders take it.
    pub fn to_array(self) -> [u32; 4] {
        [self.x, self.y, self.width, self.height]
    }
}

/// How a render is split into tiles, and the largest buffers that needs.
pub(super) struct TilePlan {
    /// Output size.
    pub width: u32,
    pub height: u32,
    /// The tiles, row by row; a single tile covering the image renders it in one piece.
    pub tiles: Vec<Rect>,
    /// The whole-image passes of the render, `shared` as this plan makes them.
    pub passes: Vec<PlanePass>,
    /// Noise reduction's radius, 0 when it is off.
    nr_radius: u32,
    /// The largest window of any pass over a tile, in pixels.
    pub max_window: u64,
    /// The largest tile, in pixels.
    pub max_tile: u64,
    /// Where the planes live: each pass's place holds the whole plane when it is shared, else
    /// the largest window's.
    pub layout: PlaneLayout,
    /// The largest plane (one channel), in floats: the size of the blur's work buffer.
    pub max_plane: u64,
}

impl TilePlan {
    /// The render of `p` in one piece.
    pub fn one_piece(p: &RenderParams) -> Self {
        let (w, h) = p.output_size();
        Self::new(p, w.max(h), u32::MAX)
    }

    /// The render of `p` in tiles of at most `edge` × `edge` pixels; with more than one, planes
    /// downsampled by `shared_factor` or more are shared.
    pub fn new(p: &RenderParams, edge: u32, shared_factor: u32) -> Self {
        let (width, height) = p.output_size();
        let tiles = tile_grid(width, height, edge.max(1));
        let mut passes = PlanePass::list(p, width, height);
        for pass in &mut passes {
            pass.shared = tiles.len() > 1 && pass.factor >= shared_factor;
        }
        let nr_radius = if p.noise_reduction_active() { p.nr_radius } else { 0 };
        let max_tile = tiles.iter().map(Rect::area).max().unwrap_or(0);
        let mut plan = TilePlan { width, height, tiles, passes, nr_radius, max_window: 0, max_tile, layout: PlaneLayout::new(p, &[], &[]), max_plane: 0 };
        let windows = plan.windows();
        plan.max_window = windows.iter().map(Rect::area).max().unwrap_or(0);
        let capacity: Vec<u64> = plan.passes.iter().map(|pass| windows.iter().map(|&w| pass.info(0, w, width, height).len()).max().unwrap_or(0)).collect();
        plan.max_plane = capacity.iter().copied().max().unwrap_or(0);
        plan.layout = PlaneLayout::new(p, &plan.passes, &capacity);
        plan
    }

    /// The largest part of the source any window reads, in pixels.
    pub fn max_source(&self, geometry: &GeometryParams) -> u64 {
        self.windows().into_iter().map(|w| source_rect(geometry, w).area()).max().unwrap_or(0)
    }

    /// The stages before which shared planes are made, in order: one sweep over the tiles each.
    pub fn sweeps(&self) -> Vec<Stage> {
        let mut stages: Vec<Stage> = self.passes.iter().filter(|pass| pass.shared).map(|pass| pass.stage).collect();
        stages.dedup();
        stages
    }

    /// The pixels a tile computes: in a sweep for the shared planes made before `until`, the
    /// blocks that start in the tile (they may end beyond it); else (`until` None) the tile.
    pub fn target(&self, tile: Rect, until: Option<Stage>) -> Rect {
        let Some(stage) = until else { return tile };
        let block_end = |end: u32, size: u32, f: u32| end.div_ceil(f).saturating_mul(f).min(size);
        let mut target = tile;
        for pass in self.passes.iter().filter(|pass| pass.shared && pass.stage == stage) {
            target.width = target.width.max(block_end(tile.right(), self.width, pass.factor) - tile.x);
            target.height = target.height.max(block_end(tile.bottom(), self.height, pass.factor) - tile.y);
        }
        target
    }

    /// The window a tile renders: its target with the margin the passes before `until` (all
    /// passes for None) need.
    pub fn window(&self, tile: Rect, until: Option<Stage>) -> Rect {
        self.target(tile, until).padded(self.margin(until), self.width, self.height)
    }

    /// Every window of the render: each tile in each sweep, then each tile of the final pass.
    pub fn windows(&self) -> Vec<Rect> {
        let untils = self.sweeps().into_iter().map(Some).chain([None]);
        untils.flat_map(|until| self.tiles.iter().map(move |&tile| self.window(tile, until))).collect()
    }

    /// How far around its target a window must reach for the passes before `until`: the sum,
    /// over the stages, of noise reduction and the largest reach of the planes each tile makes
    /// there. Shared planes made before `until` come from the noise-reduced image, so noise
    /// reduction there counts too.
    fn margin(&self, until: Option<Stage>) -> u32 {
        let noise_reduction = |stage: Stage| if stage == Stage::Tone { self.nr_radius } else { 0 };
        let reach = |stage: Stage| self.passes.iter().filter(|pass| pass.stage == stage && !pass.shared).map(PlanePass::reach).max().unwrap_or(0);
        Stage::ALL
            .into_iter()
            .map(|stage| match until {
                Some(until) if stage > until => 0,
                Some(until) if stage == until => noise_reduction(stage),
                _ => noise_reduction(stage) + reach(stage),
            })
            .sum()
    }
}

/// The blocks of a plane downsampled by `factor` that start in `tile`: first block x, y and the
/// number of blocks across and down (either may be 0).
pub(super) fn owned_blocks(tile: Rect, factor: u32) -> [u32; 4] {
    let (x, y) = (tile.x.div_ceil(factor), tile.y.div_ceil(factor));
    [x, y, tile.right().div_ceil(factor) - x, tile.bottom().div_ceil(factor) - y]
}

/// The output split into tiles of at most `edge` × `edge` pixels, row by row.
fn tile_grid(width: u32, height: u32, edge: u32) -> Vec<Rect> {
    let mut tiles = Vec::new();
    for y in (0..height).step_by(edge as usize) {
        for x in (0..width).step_by(edge as usize) {
            tiles.push(Rect { x, y, width: edge.min(width - x), height: edge.min(height - y) });
        }
    }
    tiles
}

/// The source pixels a window of output pixels reads (`windowSourceRect` in window.ts), within
/// the source. The geometry is smooth, so the positions of red, green and blue along the window's
/// edges, plus a grid inside, find its extent; the margin covers bilinear neighbours and the
/// GPU's f32 positions.
pub(super) fn source_rect(g: &GeometryParams, window: Rect) -> Rect {
    const MARGIN: f64 = 3.0;
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut add = |x: u32, y: u32| {
        let s = g.map_output_to_source(x as f64, y as f64);
        for [px, py] in [s.red, s.green, s.blue] {
            (x0, x1, y0, y1) = (x0.min(px), x1.max(px), y0.min(py), y1.max(py));
        }
    };
    let (right, bottom) = (window.right() - 1, window.bottom() - 1);
    for x in window.x..=right {
        add(x, window.y);
        add(x, bottom);
    }
    for y in window.y..=bottom {
        add(window.x, y);
        add(right, y);
    }
    for y in (window.y..=bottom).step_by(16) {
        for x in (window.x..=right).step_by(16) {
            add(x, y);
        }
    }
    let (sw, sh) = (g.src_width as f64, g.src_height as f64);
    // `as u32` saturates: a window entirely outside the source still gives a valid rectangle.
    let left = (x0.floor() - MARGIN).clamp(0.0, sw - 1.0) as u32;
    let top = (y0.floor() - MARGIN).clamp(0.0, sh - 1.0) as u32;
    let right = ((x1.ceil() + MARGIN + 1.0).min(sw) as u32).max(left + 1);
    let bottom = ((y1.ceil() + MARGIN + 1.0).min(sh) as u32).max(top + 1);
    Rect { x: left, y: top, width: right - left, height: bottom - top }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{build_render_params, RenderContext};
    use crate::settings::DevelopSettings;

    fn params(edit: impl FnOnce(&mut DevelopSettings)) -> RenderParams {
        let mut s = DevelopSettings::default();
        edit(&mut s);
        build_render_params(&s, &RenderContext::new(true, 1200, 800))
    }

    #[test]
    fn tiles_cover_the_output_once() {
        let tiles = tile_grid(250, 130, 100);
        assert_eq!(tiles.len(), 6);
        assert_eq!(tiles.iter().map(Rect::area).sum::<u64>(), 250 * 130);
        assert_eq!(tiles[5], Rect { x: 200, y: 100, width: 50, height: 30 });
    }

    #[test]
    fn each_block_belongs_to_one_tile() {
        let tiles = tile_grid(250, 130, 40);
        for factor in [1, 3, 7, 64] {
            let blocks: u32 = tiles.iter().map(|&t| owned_blocks(t, factor)).map(|[_, _, nx, ny]| nx * ny).sum();
            assert_eq!(blocks, 250u32.div_ceil(factor) * 130u32.div_ceil(factor), "factor {factor}");
        }
    }

    #[test]
    fn margins_add_up_the_reach_of_the_windowed_passes() {
        let p = params(|s| {
            s.detail.noise_reduction.luminance = 40.0;
            s.effects.dehaze = 30.0;
            s.effects.texture = 20.0;
            s.detail.sharpening.amount = 40.0;
        });
        let plan = TilePlan::new(&p, 100, SHARED_FACTOR);
        let [dark, texture, sharpen] = [0, 1, 2].map(|i| plan.passes[i]);
        // The dark channel (1/13) is shared, texture and sharpening are made per tile.
        assert!(dark.shared && !texture.shared && !sharpen.shared);
        assert_eq!(plan.sweeps(), [Stage::Tone]);
        let nr = p.nr_radius;
        assert_eq!(plan.margin(Some(Stage::Tone)), nr);
        assert_eq!(plan.margin(None), nr + texture.reach() + sharpen.reach());
        // The sweep's tiles reach to the end of the dark channel's blocks that start in them.
        let tile = plan.tiles[0];
        assert_eq!(plan.target(tile, Some(Stage::Tone)), Rect { width: 104, height: 104, ..tile });
        // In one piece nothing is shared and the window is the image.
        let whole = TilePlan::one_piece(&p);
        assert!(whole.passes.iter().all(|pass| !pass.shared));
        assert_eq!(whole.windows(), [Rect { x: 0, y: 0, width: 1200, height: 800 }]);
    }

    #[test]
    fn the_source_rect_covers_what_a_rotated_window_reads() {
        let p = params(|s| {
            s.crop.angle = 10.0;
            s.crop.left = 0.1;
            s.crop.right = 0.9;
            s.optics.distortion = 30.0;
        });
        let window = Rect { x: 100, y: 50, width: 200, height: 150 };
        let rect = source_rect(&p.geometry, window);
        for y in window.y..window.bottom() {
            for x in window.x..window.right() {
                let [gx, gy] = p.geometry.map_output_to_source(x as f64, y as f64).green;
                assert!(gx - 0.5 >= rect.x as f64 && gx + 0.5 <= rect.right() as f64, "{x}, {y}");
                assert!(gy - 0.5 >= rect.y as f64 && gy + 0.5 <= rect.bottom() as f64, "{x}, {y}");
            }
        }
        // No geometry: exactly the window and a margin.
        let plain = source_rect(&params(|_| {}).geometry, window);
        assert_eq!(plain, Rect { x: 97, y: 47, width: 207, height: 157 });
    }
}
