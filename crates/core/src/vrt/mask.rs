//! Coverage masks of the 3D surfaces (spec « vrt-rt-seg-dose » §2, §3): each object (a
//! segment, a closed RT structure) is an 8-bit coverage channel of an `RGBA8` 3D texture, four
//! objects per texture, at most four textures, each with its own grid laid on the **native**
//! grid of the CT (that of the labelmap and of the contours, never the 3D volume, which may be
//! reduced) and reduced by whole factors to share a budget of texels (`plan_masks`). The
//! coverage of a texel is the share of its block that the object fills: segments averaged over
//! the native voxels of the block (`seg_coverage_slice`), structures as the union of the slabs
//! of their contoured planes, scanned exactly along the rows (`RoiRaster`).

use std::array;
use std::cmp::Reverse;
use std::ops::Range;

use crate::geometry::Vec3;
use crate::rtstruct::geometry::{PLANAR_SNAP_MM, SAME_NORMAL_DEG};
use crate::rtstruct::{ContourPlane, RoiGeometry};
use crate::scanline::scan_rings;
use crate::seg::{FULL_FRACTION, Labelmap};
use crate::stack::ImageStack;
use crate::volume::{VolumeError, choose_reduction, layout_of};
use crate::zone::Point;

/// Texels of all the mask textures together: 64 MiB of `RGBA8`.
pub const MASK_BUDGET_TEXELS: u64 = 16 << 20;
/// Two objects share a texture when the smaller one is at most `GROUP_RATIO` times smaller
/// than the largest of the texture and their joined box at most `GROUP_RATIO` times the sum
/// of their sizes.
pub const GROUP_RATIO: f64 = 8.0;
/// Objects of one 3D view: four channels of four textures.
pub const MAX_SURFACES: usize = 16;
/// Mask textures of one 3D view.
pub const MASK_TEXTURES: usize = 4;
/// Objects of one texture: the channels of an `RGBA8` texel (channel = rank in the texture).
pub const MASK_CHANNELS: usize = 4;
/// Rounds of `mask_reduction` re-running `choose_reduction` with the margins' excess taken off.
const REDUCTION_ROUNDS: usize = 8;

/// The native grid of the CT, before any reduction: that of its stack (`Volume` geometry).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeGrid {
    /// Columns, rows, slices.
    pub dims: [usize; 3],
    /// Centre of voxel (0, 0, 0).
    pub origin: Vec3,
    /// Row cosines, column cosines and normal (from slice 0 towards the last one).
    pub axes: [Vec3; 3],
    /// Column, row and slice spacings, in mm.
    pub spacing: [f64; 3],
}

impl NativeGrid {
    /// The box of the whole CT; `None` for an empty grid.
    pub fn whole(&self) -> Option<IndexBox> {
        self.dims.iter().all(|&n| n > 0).then(|| IndexBox {
            lo: [0; 3],
            hi: self.dims.map(|n| n - 1),
        })
    }
}

/// Native voxel indices (column, row, slice), both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexBox {
    pub lo: [usize; 3],
    pub hi: [usize; 3],
}

impl IndexBox {
    /// The smallest box holding both.
    pub fn union(&self, other: &IndexBox) -> IndexBox {
        IndexBox {
            lo: array::from_fn(|a| self.lo[a].min(other.lo[a])),
            hi: array::from_fn(|a| self.hi[a].max(other.hi[a])),
        }
    }

    /// Voxels along each axis (0 along an inverted one).
    pub fn dims(&self) -> [usize; 3] {
        array::from_fn(|a| {
            self.hi[a]
                .checked_sub(self.lo[a])
                .map_or(0, |d| d.saturating_add(1))
        })
    }

    /// Whether `other` lies entirely inside this box (never inside an inverted one).
    pub fn contains(&self, other: &IndexBox) -> bool {
        (0..3).all(|a| {
            self.lo[a] <= other.lo[a] && other.lo[a] <= other.hi[a] && other.hi[a] <= self.hi[a]
        })
    }

    /// This box within a grid of `dims` voxels (its upper ends clamped to the last ones);
    /// `None` when it holds none of them.
    pub fn within(&self, dims: [usize; 3]) -> Option<IndexBox> {
        let mut clamped = *self;
        for (a, &dim) in dims.iter().enumerate() {
            if dim == 0 || self.lo[a] > self.hi[a] || self.lo[a] >= dim {
                return None;
            }
            clamped.hi[a] = self.hi[a].min(dim - 1);
        }
        Some(clamped)
    }
}

/// The grid of one mask texture: a box of the native grid with its margins, reduced by blocks
/// of `factors` native voxels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaskGrid {
    /// First native voxel of the grid (column, row, slice): mask voxel `i` along axis `a` is the
    /// block of native voxels `start[a] + i × factors[a]` onwards (`native_block`).
    pub start: [usize; 3],
    /// Native voxels per mask voxel along each axis.
    pub factors: [u32; 3],
    /// Mask voxels (texels) along each axis.
    pub dims: [usize; 3],
    /// Native voxels of the CT along each axis: a block of its edge stops there (the mean of
    /// its present voxels, as `VolumeBuilder::with_reduction`).
    pub native_dims: [usize; 3],
    /// Centre of mask voxel (0, 0, 0): the middle of its block.
    pub origin: Vec3,
    /// Those of the native grid.
    pub axes: [Vec3; 3],
    /// Native spacings × factors, in mm.
    pub spacing: [f64; 3],
}

impl MaskGrid {
    /// The grid of `bounds` (clamped to the CT) reduced by `factors` (a zero taken as 1), one
    /// reduced voxel of margin on each side bounded to the CT: `start = max(0, lo − f)`,
    /// `end = min(N − 1, hi + f)`, `dims = ⌈(end − start + 1) / f⌉`. Without the margin an
    /// object touching the edge of its grid would get a false flat face there; where the CT
    /// bounds it, the object touches the CT and stays open on that face. The centre of mask
    /// voxel 0 is the middle of its block, `(f − 1) / 2` native voxels after `start` (the rule
    /// of `Volume::reduced_grid`).
    pub fn new(native: &NativeGrid, bounds: &IndexBox, factors: [u32; 3]) -> MaskGrid {
        let factors = factors.map(|f| f.max(1));
        let mut start = [0; 3];
        let mut dims = [0; 3];
        for a in 0..3 {
            let n = native.dims[a];
            if n == 0 {
                continue;
            }
            let f = factors[a] as usize;
            let hi = bounds.hi[a].min(n - 1);
            let lo = bounds.lo[a].min(hi);
            start[a] = lo.saturating_sub(f);
            let end = hi.saturating_add(f).min(n - 1);
            dims[a] = (end - start[a] + 1).div_ceil(f);
        }
        let offset =
            |a: usize| (start[a] as f64 + f64::from(factors[a] - 1) / 2.0) * native.spacing[a];
        MaskGrid {
            start,
            factors,
            dims,
            native_dims: native.dims,
            origin: native.origin
                + native.axes[0].scale(offset(0))
                + native.axes[1].scale(offset(1))
                + native.axes[2].scale(offset(2)),
            axes: native.axes,
            spacing: array::from_fn(|a| native.spacing[a] * f64::from(factors[a])),
        }
    }

    /// The native voxels an object may fill without reaching the margin of the grid, the
    /// converse of the margin rule of `new`: along each axis, from the second block (the first
    /// one where the grid starts at the CT's first voxel) to the one before the last (the last
    /// one where the grid reaches the CT's last voxel). The box given to `new` always fits; an
    /// object grown beyond it (a stroke outside a tight grid) would be clipped or flattened
    /// against the grid's edge: it needs a new grid. Inverted along an axis when no block is
    /// left (nothing fits, `IndexBox::contains`).
    pub fn room(&self) -> IndexBox {
        let mut room = IndexBox {
            lo: [0; 3],
            hi: [0; 3],
        };
        for a in 0..3 {
            let f = self.factors[a].max(1) as usize;
            let (n, start, dims) = (self.native_dims[a], self.start[a], self.dims[a]);
            let end = start.saturating_add(dims.saturating_mul(f)).min(n);
            room.lo[a] = if start == 0 {
                0
            } else {
                start.saturating_add(f)
            };
            room.hi[a] = if end >= n {
                n.saturating_sub(1)
            } else {
                start
                    .saturating_add(dims.saturating_sub(1).saturating_mul(f))
                    .saturating_sub(1)
            };
            if dims == 0 {
                (room.lo[a], room.hi[a]) = (1, 0);
            }
        }
        room
    }

    /// Texels of the grid (saturated, never wrapped).
    pub fn texels(&self) -> u64 {
        self.dims
            .iter()
            .try_fold(1u64, |n, &d| n.checked_mul(d as u64))
            .unwrap_or(u64::MAX)
    }

    /// Continuous mask indices (column, row, slice) of a patient point: mask voxel centres at
    /// whole numbers, the grid's footprint from −0.5 to `dims − 0.5`.
    pub fn world_to_index(&self, p: Vec3) -> [f64; 3] {
        let d = p - self.origin;
        array::from_fn(|a| d.dot(self.axes[a]) / self.spacing[a])
    }

    /// Native voxels along `axis` of mask voxel `i` (< `dims[axis]`): its block, stopped at the
    /// edge of the CT.
    pub fn native_block(&self, axis: usize, i: usize) -> Range<usize> {
        let f = self.factors[axis].max(1) as usize;
        let n = self.native_dims[axis];
        let first = self.start[axis].saturating_add(i.saturating_mul(f)).min(n);
        first..first.saturating_add(f).min(n)
    }

    /// `223x223x64@1,1,1`: texels then factors (one entry of `data-vrt-mask-grids`).
    pub fn attr(&self) -> String {
        let [c, r, k] = self.dims;
        let [fc, fr, fk] = self.factors;
        format!("{c}x{r}x{k}@{fc},{fr},{fk}")
    }
}

/// One mask texture of a plan: its grid and its objects (indices into the planned boxes), the
/// channel of each being its rank.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedTexture {
    pub grid: MaskGrid,
    pub objects: Vec<usize>,
}

/// The mask textures of a 3D view.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MaskPlan {
    /// The texture of the edited layer first (when it has one), then the others in the order
    /// they were opened.
    pub textures: Vec<PlannedTexture>,
    /// Objects with something to draw that found no channel.
    pub dropped: usize,
    /// The texture of the edited layer (`Some(0)`), if any.
    pub edited: Option<usize>,
}

impl MaskPlan {
    /// `data-vrt-mask-grids`: the grids' `attr`, joined by `;` in plan order.
    pub fn grids_attr(&self) -> String {
        let grids: Vec<String> = self.textures.iter().map(|t| t.grid.attr()).collect();
        grids.join(";")
    }

    /// Texels of all the textures (saturated).
    pub fn texels(&self) -> u64 {
        self.textures
            .iter()
            .fold(0u64, |n, t| n.saturating_add(t.grid.texels()))
    }
}

/// The native grid of frames `frames` of `stack` (the CT of a 3D view), checked as a volume
/// (`Volume::validate_frames`) but whatever its size.
pub fn native_grid(stack: &ImageStack, frames: Range<usize>) -> Result<NativeGrid, VolumeError> {
    let layout = layout_of(stack, frames, usize::MAX)?;
    let first = layout.first;
    Ok(NativeGrid {
        dims: [layout.cols, layout.rows, layout.slices],
        origin: first.position,
        axes: [first.row_cosines, first.col_cosines, layout.normal],
        spacing: [first.col_spacing, first.row_spacing, layout.slice_spacing],
    })
}

/// Texels of the grid of `bounds` with its margins, unreduced: the size by which objects and
/// textures are compared.
fn native_texels(native: &NativeGrid, bounds: &IndexBox) -> u64 {
    MaskGrid::new(native, bounds, [1, 1, 1]).texels()
}

/// Reduction factors (columns, rows, slices) of the mask grid of `bounds` (with its margins,
/// `MaskGrid::new`) within `share` texels and `max_side` texels along each axis:
/// `choose_reduction` on the box, then again with its budget (and its side) diminished by the
/// excess of the grid with its margins, while that grid exceeds the share or `max_side`, at
/// most `REDUCTION_ROUNDS` times; past them (or when the share cannot hold the margins at
/// all), factors doubled as `choose_reduction` does on the grid itself, until it fits or is one
/// texel along each axis. `[1, 1, 1]` for a box outside the CT.
pub fn mask_reduction(
    native: &NativeGrid,
    bounds: &IndexBox,
    share: u64,
    max_side: usize,
) -> [u32; 3] {
    let Some(bounds) = bounds.within(native.dims) else {
        return [1, 1, 1];
    };
    let dims = bounds.dims();
    let max_side = max_side.max(1);
    let (mut budget, mut side) = (share, max_side);
    let mut factors = choose_reduction(dims, native.spacing, budget, side);
    for _ in 0..REDUCTION_ROUNDS {
        let grid = MaskGrid::new(native, &bounds, factors);
        let over = grid.texels().saturating_sub(share);
        let wide = grid
            .dims
            .into_iter()
            .max()
            .unwrap_or(0)
            .saturating_sub(max_side);
        if over == 0 && wide == 0 {
            return factors;
        }
        budget = budget.saturating_sub(over);
        side = side.saturating_sub(wide).max(1);
        factors = choose_reduction(dims, native.spacing, budget, side);
    }
    coarsen(native, &bounds, factors, share, max_side)
}

/// `factors` doubled, by the rule of `choose_reduction` (axes wider than `max_side` first, then
/// the plane or the slices, whichever has the finer reduced voxel), on the grid of `bounds`
/// with its margins until it holds within `share` texels and `max_side` along each axis, or
/// cannot shrink any more.
fn coarsen(
    native: &NativeGrid,
    bounds: &IndexBox,
    mut factors: [u32; 3],
    share: u64,
    max_side: usize,
) -> [u32; 3] {
    const CAP: u32 = u32::MAX / 2;
    loop {
        let grid = MaskGrid::new(native, bounds, factors);
        let open = |a: usize| grid.dims[a] > 1 && factors[a] < CAP;
        let mut next = factors;
        for (a, f) in next.iter_mut().enumerate() {
            if grid.dims[a] > max_side && open(a) {
                *f *= 2;
            }
        }
        if next == factors && grid.texels() > share {
            let voxel = |a: usize| native.spacing[a] * f64::from(factors[a]);
            let plane = match (open(0) || open(1), open(2)) {
                (false, false) => return factors,
                (true, false) => true,
                (false, true) => false,
                (true, true) => voxel(0).max(voxel(1)) <= voxel(2),
            };
            if plane {
                for f in &mut next[..2] {
                    if *f < CAP {
                        *f *= 2;
                    }
                }
            } else {
                next[2] *= 2;
            }
        }
        if next == factors {
            return factors;
        }
        factors = next;
    }
}

/// The objects gathered in one texture (other than the edited layer's) while planning.
struct Group {
    /// Joined box of the objects.
    bounds: IndexBox,
    objects: Vec<usize>,
    /// Size (`native_texels`) of the first, largest object.
    largest: u64,
    /// Sizes of the objects together.
    sum: u64,
}

impl Group {
    fn new(object: usize, bounds: IndexBox, size: u64) -> Group {
        Group {
            bounds,
            objects: vec![object],
            largest: size,
            sum: size,
        }
    }

    /// Whether an object of box `bounds` and size `size` (no larger than those already in) is
    /// grouped here: a free channel, a neighbouring size, and a joined box that stays compact.
    fn accepts(&self, native: &NativeGrid, bounds: &IndexBox, size: u64) -> bool {
        self.objects.len() < MASK_CHANNELS
            && size as f64 * GROUP_RATIO >= self.largest as f64
            && native_texels(native, &self.bounds.union(bounds)) as f64
                <= GROUP_RATIO * self.sum.saturating_add(size) as f64
    }

    fn push(&mut self, object: usize, bounds: &IndexBox, size: u64) {
        self.bounds = self.bounds.union(bounds);
        self.objects.push(object);
        self.sum = self.sum.saturating_add(size);
    }
}

/// Factors of the textures of joined boxes `bounds` sharing `left` texels: by increasing size
/// (ties in their order), each gets `mask_reduction` of an equal share of what is left, which
/// loses what it takes. The small textures stay native, the largest gets the rest.
fn fill(native: &NativeGrid, bounds: &[IndexBox], left: u64, max_side: usize) -> Vec<[u32; 3]> {
    let mut order: Vec<usize> = (0..bounds.len()).collect();
    order.sort_by_key(|&t| native_texels(native, &bounds[t]));
    let mut factors = vec![[1; 3]; bounds.len()];
    let mut left = left;
    for (k, &t) in order.iter().enumerate() {
        let share = left / (order.len() - k) as u64;
        let f = mask_reduction(native, &bounds[t], share, max_side);
        left = left.saturating_sub(MaskGrid::new(native, &bounds[t], f).texels());
        factors[t] = f;
    }
    factors
}

/// The texture an object of box `bounds` joins when it is grouped nowhere and no texture is
/// left to open: among those with a free channel, the one whose grid **after** the addition is
/// the finest (the smallest reduced voxel, the budget filled as `fill` does), on a tie the one
/// whose joined box grows the least in proportion, then the first. The body's texture, the most
/// reduced, is only taken as a last resort. `None` when every texture is full.
fn fallback(
    native: &NativeGrid,
    groups: &[Group],
    bounds: &IndexBox,
    left: u64,
    max_side: usize,
) -> Option<usize> {
    let mut joined: Vec<IndexBox> = groups.iter().map(|g| g.bounds).collect();
    // (texture, reduced voxel in native voxels, size after, size before).
    let mut best: Option<(usize, u128, u64, u64)> = None;
    for (t, group) in groups.iter().enumerate() {
        if group.objects.len() >= MASK_CHANNELS {
            continue;
        }
        joined[t] = group.bounds.union(bounds);
        let factors = fill(native, &joined, left, max_side)[t];
        let voxel: u128 = factors.iter().map(|&f| u128::from(f)).product();
        let (after, before) = (
            native_texels(native, &joined[t]),
            native_texels(native, &group.bounds),
        );
        joined[t] = group.bounds;
        let better = best.is_none_or(|(_, best_voxel, best_after, best_before)| {
            voxel < best_voxel
                || (voxel == best_voxel
                    && u128::from(after) * u128::from(best_before)
                        < u128::from(best_after) * u128::from(before))
        });
        if better {
            best = Some((t, voxel, after, before));
        }
    }
    best.map(|(t, ..)| t)
}

/// The mask textures of objects of native boxes `boxes` (`None`: nothing to draw, not an
/// object), `edited` being the shown segments of the edited layer, within `budget` texels and
/// `max_side` texels along each axis (`MAX_3D_TEXTURE_SIZE`).
///
/// - **The edited layer** (planned first, only when one of its segments is painted): its first
///   four painted segments share a texture over the **whole CT**, whatever their boxes (a stroke
///   never leaves the grid), whose share of the budget is set beforehand,
///   `min(native texels, budget / 2)`, then `mask_reduction`; the following ones are grouped
///   as the other objects. No other object takes its free channels (kept for the segments
///   painted next), so with it the others have three textures.
/// - **The other objects**, by decreasing size (texels of their box with its margins, ties in
///   their order), each joins the first texture with a free channel where its size neighbours
///   the largest (`size × GROUP_RATIO ≥ largest`) and the joined box stays compact
///   (`≤ GROUP_RATIO × ` the sum of the sizes), else opens a texture while there are fewer
///   than `MASK_TEXTURES`, else falls back on the texture whose grid stays the finest after
///   its addition (`fallback`), else is dropped (`dropped`). Without an edited layer,
///   `MAX_SURFACES` objects always fit.
/// - **The budget**: what the edited layer leaves is shared by the other textures by
///   increasing size (`fill`).
///
/// Every size is computed in `u64`, saturated, never wrapped.
pub fn plan_masks(
    native: &NativeGrid,
    boxes: &[Option<IndexBox>],
    edited: &[usize],
    budget: u64,
    max_side: usize,
) -> MaskPlan {
    let boxes: Vec<Option<IndexBox>> = boxes
        .iter()
        .map(|b| b.and_then(|b| b.within(native.dims)))
        .collect();
    let mut plan = MaskPlan::default();
    let Some(whole) = native.whole() else {
        return plan;
    };
    let mut taken = vec![false; boxes.len()];
    let mut edited_objects = Vec::new();
    for &i in edited {
        if edited_objects.len() < MASK_CHANNELS
            && boxes.get(i).is_some_and(Option::is_some)
            && !taken[i]
        {
            taken[i] = true;
            edited_objects.push(i);
        }
    }
    let mut left = budget;
    if !edited_objects.is_empty() {
        let share = native_texels(native, &whole).min(budget / 2);
        let grid = MaskGrid::new(
            native,
            &whole,
            mask_reduction(native, &whole, share, max_side),
        );
        left = budget.saturating_sub(grid.texels());
        plan.edited = Some(0);
        plan.textures.push(PlannedTexture {
            grid,
            objects: edited_objects,
        });
    }
    let open = MASK_TEXTURES - plan.textures.len();
    let mut order: Vec<(usize, IndexBox, u64)> = boxes
        .iter()
        .enumerate()
        .filter(|(i, _)| !taken[*i])
        .filter_map(|(i, b)| b.map(|b| (i, b, native_texels(native, &b))))
        .collect();
    order.sort_by_key(|&(_, _, size)| Reverse(size));
    let mut groups: Vec<Group> = Vec::new();
    for (i, bounds, size) in order {
        if let Some(group) = groups.iter_mut().find(|g| g.accepts(native, &bounds, size)) {
            group.push(i, &bounds, size);
        } else if groups.len() < open {
            groups.push(Group::new(i, bounds, size));
        } else if let Some(t) = fallback(native, &groups, &bounds, left, max_side) {
            groups[t].push(i, &bounds, size);
        } else {
            plan.dropped += 1;
        }
    }
    let joined: Vec<IndexBox> = groups.iter().map(|g| g.bounds).collect();
    let factors = fill(native, &joined, left, max_side);
    for (group, f) in groups.into_iter().zip(factors) {
        plan.textures.push(PlannedTexture {
            grid: MaskGrid::new(native, &group.bounds, f),
            objects: group.objects,
        });
    }
    plan
}

// ---------------------------------------------------------------------------
// Coverage of the objects (spec §3)
// ---------------------------------------------------------------------------

/// Sub-rows of a mask voxel across which the region of a contoured plane is scanned: the
/// coverage is exact along the rows and sampled at `v = j + (s + ½) / MASK_SUBROWS` across
/// them, which puts the iso-level of any edge within ⅛ of a voxel.
pub const MASK_SUBROWS: usize = 4;

/// Native boxes of the segments `numbers` of a layer, in their order (`None`: a segment
/// without any voxel, or the background 0), in one pass over the slices of the labelmap
/// (those without any labelled voxel, among them the unallocated ones, skipped).
pub fn layer_bounds(map: &Labelmap, numbers: &[u8]) -> Vec<Option<IndexBox>> {
    let mut boxes: Vec<Option<IndexBox>> = vec![None; numbers.len()];
    extend_layer_bounds(map, numbers, 0..map.slices, &mut boxes);
    boxes
}

/// `layer_bounds` over the slices `slices` of the labelmap only: the boxes `boxes` (aligned on
/// `numbers`) are widened by the voxels of those slices. Over consecutive ranges covering every
/// slice, the result is that of `layer_bounds`: a pass over a large labelmap can be cut into
/// steps (the 3D view builds its masks a few milliseconds at a time).
pub fn extend_layer_bounds(
    map: &Labelmap,
    numbers: &[u8],
    slices: Range<usize>,
    boxes: &mut [Option<IndexBox>],
) {
    const NONE: usize = usize::MAX;
    // Rank in `numbers` of each label (the first one for a number given twice).
    let mut rank = [NONE; 256];
    for (i, &number) in numbers.iter().enumerate().rev() {
        if number != 0 && i < boxes.len() {
            rank[usize::from(number)] = i;
        }
    }
    if map.cols == 0 || map.rows == 0 {
        return;
    }
    for s in slices.start..slices.end.min(map.slices) {
        if map.slice_labelled(s) == 0 {
            continue;
        }
        for (r, line) in map.slice(s).chunks_exact(map.cols).enumerate() {
            for (c, &label) in line.iter().enumerate() {
                let i = rank[usize::from(label)];
                if label == 0 || i == NONE {
                    continue;
                }
                let p = [c, r, s];
                match &mut boxes[i] {
                    Some(b) => {
                        for (a, &v) in p.iter().enumerate() {
                            b.lo[a] = b.lo[a].min(v);
                            b.hi[a] = b.hi[a].max(v);
                        }
                    }
                    None => boxes[i] = Some(IndexBox { lo: p, hi: p }),
                }
            }
        }
    }
    for (i, &number) in numbers.iter().enumerate().take(boxes.len()) {
        let first = rank[usize::from(number)];
        if number != 0 && first != i && first != NONE {
            boxes[i] = boxes[first];
        }
    }
}

/// Slice `k` of the coverage of segments of one layer in a mask texture of grid `grid`: `out`
/// holds the slice's texels (`RGBA`, row-major, `dims[0] × dims[1] × 4` bytes) and each
/// `(number, channel)` of `objects` sets that channel of every texel, all in one pass (the other
/// channels are left as they are). A texel is the mean, over the native voxels of its block
/// present in the CT (`MaskGrid::native_block`), of 255 for a voxel of the segment of a binary
/// layer, of its stored fraction for a fractional one (`fractions`, aligned on `map`; 0 — painted
/// since it was loaded — counts as 255), of 0 elsewhere, rounded. Unreduced, the labelmap is
/// copied: the iso-level ½ passes halfway between voxel centres, on the edges of the pixels the
/// 2D shows. The labelmap is aligned on the native grid of the CT (voxels beyond it count as 0).
pub fn seg_coverage_slice(
    map: &Labelmap,
    fractions: Option<&Labelmap>,
    objects: &[(u8, usize)],
    grid: &MaskGrid,
    k: usize,
    out: &mut [u8],
) {
    let [cols, rows, slices] = grid.dims;
    let texels = cols.saturating_mul(rows);
    if k >= slices || texels == 0 || out.len() < texels.saturating_mul(MASK_CHANNELS) {
        return;
    }
    // Channels of each label, as bits.
    let mut bits = [0u8; 256];
    for &(number, channel) in objects {
        if number != 0 && channel < MASK_CHANNELS {
            bits[usize::from(number)] |= 1 << channel;
        }
    }
    let channels = bits.iter().fold(0u8, |all, b| all | b);
    if channels == 0 {
        return;
    }
    let same = |m: &&Labelmap| (m.cols, m.rows, m.slices) == (map.cols, map.rows, map.slices);
    let fractions = fractions.filter(same);
    let f = grid.factors[0].max(1) as usize;
    let block_slices = grid.native_block(2, k);
    let first_col = grid.start[0].min(map.cols);
    let last_col = grid.native_block(0, cols - 1).end.min(map.cols);
    // Sums of each texel of a row, per channel.
    let mut sums = vec![0u64; cols * MASK_CHANNELS];
    for j in 0..rows {
        sums.fill(0);
        let block_rows = grid.native_block(1, j);
        for s in block_slices.clone().filter(|&s| s < map.slices) {
            let labels = map.slice(s);
            let stored = fractions.map(|m| m.slice(s));
            for r in block_rows.clone().filter(|&r| r < map.rows) {
                let line = r * map.cols;
                for c in first_col..last_col {
                    let label = labels[line + c];
                    let set = bits[usize::from(label)];
                    if label == 0 || set == 0 {
                        continue;
                    }
                    let value = match stored.map(|m| m[line + c]) {
                        Some(0) | None => FULL_FRACTION,
                        Some(fraction) => fraction,
                    };
                    let texel = (c - grid.start[0]) / f * MASK_CHANNELS;
                    for (channel, sum) in sums[texel..texel + MASK_CHANNELS].iter_mut().enumerate()
                    {
                        if set & (1 << channel) != 0 {
                            *sum += u64::from(value);
                        }
                    }
                }
            }
        }
        let depth = block_rows.len() * block_slices.len();
        for i in 0..cols {
            let n = (grid.native_block(0, i).len() * depth).max(1) as u64;
            let texel = (j * cols + i) * MASK_CHANNELS;
            for channel in (0..MASK_CHANNELS).filter(|&c| channels & (1 << c) != 0) {
                let sum = sums[i * MASK_CHANNELS + channel];
                out[texel + channel] = ((2 * sum + n) / (2 * n)).min(255) as u8;
            }
        }
    }
}

/// Iso-level of the surface of a fractional layer shown from the stored fraction
/// `lowest_stored` (`FractionDisplay::lowest_stored`): halfway between the highest stored
/// fraction the 2D hides and the lowest it shows, `(lowest_stored − ½) / 255` (a window at 50 %:
/// 0.5; at 0: 0.5 / 255). A window changed only changes this uniform.
pub fn fraction_iso(lowest_stored: u8) -> f32 {
    (f32::from(lowest_stored.max(1)) - 0.5) / f32::from(FULL_FRACTION)
}

/// Whether a contoured plane of normal `normal` is parallel to the slices of normal `slices`
/// (`|n · n_CT| ≥ cos SAME_NORMAL_DEG`, the planes `fit_plane` gives the series' normal): the
/// planes `RoiRaster` voxelises, the others being counted (`oblique_planes`).
pub fn parallel_to_slices(normal: Vec3, slices: Vec3) -> bool {
    normal.dot(slices).abs() >= SAME_NORMAL_DEG.to_radians().cos()
}

/// A contoured plane in the continuous indices of a grid (voxel centres at whole numbers).
struct IndexPlane {
    /// The rings of its region (exteriors and holes: even-odd across them), in `(u, v)`.
    rings: Vec<Vec<Point>>,
    /// Its position along the slices.
    w: f64,
    /// Half the thickness of its slab, in voxels of the grid.
    half: f64,
}

/// The plane `plane`, parallel to the slices of `grid`, in its indices: the vertices of its
/// region through the affine map of the plane (computed once), at the middle of their positions
/// along the slices, which is moved onto the centre of the nearest native slice when it lies
/// within `PLANAR_SNAP_MM` of it (DS rounding of the contour points: without it, the slabs of
/// planes a few hundredths of a millimetre off their slices would leave hairlines between them
/// and spill into the slices around). `None` for a plane without region or slab, or an
/// unusable grid.
fn index_plane(plane: &ContourPlane, grid: &MaskGrid) -> Option<IndexPlane> {
    if !grid.spacing.iter().all(|s| s.is_finite() && *s > 0.0) {
        return None;
    }
    let origin = grid.world_to_index(plane.origin);
    let along = |e: Vec3| -> [f64; 3] { array::from_fn(|a| e.dot(grid.axes[a]) / grid.spacing[a]) };
    let (d1, d2) = (along(plane.e1), along(plane.e2));
    let (mut w_lo, mut w_hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut rings = Vec::new();
    for polygon in &plane.region.0 {
        for ring in std::iter::once(&polygon.exterior).chain(&polygon.holes) {
            if ring.len() < 3 {
                continue;
            }
            let ring: Vec<Point> = ring
                .iter()
                .map(|&(x, y)| {
                    let w = origin[2] + d1[2] * x + d2[2] * y;
                    w_lo = w_lo.min(w);
                    w_hi = w_hi.max(w);
                    (
                        origin[0] + d1[0] * x + d2[0] * y,
                        origin[1] + d1[1] * x + d2[1] * y,
                    )
                })
                .collect();
            if ring.iter().any(|p| !(p.0.is_finite() && p.1.is_finite())) {
                return None;
            }
            rings.push(ring);
        }
    }
    let half = plane.half_thickness / grid.spacing[2];
    if rings.is_empty() || !(w_lo.is_finite() && w_hi.is_finite() && half > 0.0) {
        return None;
    }
    // Native slice index of the plane: mask slice `w` is centred `(f − 1) / 2` native slices
    // after the first one of its block.
    let f = f64::from(grid.factors[2].max(1));
    let shift = grid.start[2] as f64 + (f - 1.0) / 2.0;
    let native = (w_lo + w_hi) / 2.0 * f + shift;
    let nearest = native.round();
    let snapped = if ((native - nearest) * grid.spacing[2] / f).abs() <= PLANAR_SNAP_MM {
        nearest
    } else {
        native
    };
    Some(IndexPlane {
        rings,
        w: (snapped - shift) / f,
        half,
    })
}

/// The native box of a structure (spec §2): the vertices of its contoured planes parallel to
/// the slices of the CT, in continuous indices, widened by the half thickness of their slabs
/// along the slices, `lo = ⌊i_min + ½⌋`, `hi = ⌈i_max − ½⌉` (the voxels receiving a non-zero
/// share), bounded to the CT. `None` — nothing to draw — without such a plane or outside the CT.
pub fn roi_bounds(roi: &RoiGeometry, native: &NativeGrid) -> Option<IndexBox> {
    let grid = MaskGrid::new(native, &native.whole()?, [1, 1, 1]);
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for plane in &roi.planes {
        if !parallel_to_slices(plane.normal, grid.axes[2]) {
            continue;
        }
        let Some(plane) = index_plane(plane, &grid) else {
            continue;
        };
        for &(u, v) in plane.rings.iter().flatten() {
            lo[0] = lo[0].min(u);
            hi[0] = hi[0].max(u);
            lo[1] = lo[1].min(v);
            hi[1] = hi[1].max(v);
        }
        lo[2] = lo[2].min(plane.w - plane.half);
        hi[2] = hi[2].max(plane.w + plane.half);
    }
    let mut bounds = IndexBox {
        lo: [0; 3],
        hi: [0; 3],
    };
    for a in 0..3 {
        let (first, last) = ((lo[a] + 0.5).floor(), (hi[a] - 0.5).ceil());
        let n = native.dims[a] as f64;
        if !(first <= last && last >= 0.0 && first <= n - 1.0) {
            return None;
        }
        bounds.lo[a] = first.max(0.0) as usize;
        bounds.hi[a] = last.min(n - 1.0) as usize;
    }
    Some(bounds)
}

/// Present part of mask voxel `i` along `axis`, in mask voxels: 1, or less for a block stopped
/// at the edge of the CT.
fn present(grid: &MaskGrid, axis: usize, i: usize) -> f64 {
    grid.native_block(axis, i).len() as f64 / f64::from(grid.factors[axis].max(1))
}

/// A contoured plane ready to be scanned in the edge coordinates of a grid, where mask voxel
/// `(i, j, k)` spans `[i ; i + 1[ × [j ; j + 1[ × [k ; k + 1[` (continuous indices + ½).
struct RasterPlane {
    rings: Vec<Vec<Point>>,
    /// Its slab along the slices, `[w − h ; w + h[`.
    slab: (f64, f64),
    /// Rows and columns of the grid its region touches.
    rows: Range<usize>,
    cols: Range<usize>,
}

/// A closed RT structure voxelised slice by slice into one channel of a mask texture (spec §3):
/// the union of the slabs of its contoured planes, `[o − h ; o + h[` × the even-odd region of
/// the plane, exactly what `section` draws in 2D, never interpolated between two planes. Only
/// the planes parallel to the slices of the CT are voxelised; the others are counted
/// (`oblique_planes`).
pub struct RoiRaster {
    grid: MaskGrid,
    /// Sorted by the start of their slab.
    planes: Vec<RasterPlane>,
    oblique: usize,
    /// Coverage of the texels of a slice, summed over the planes.
    sum: Vec<f32>,
    /// Difference array of the coverage of a row of mask voxels.
    row: Vec<f64>,
}

impl RoiRaster {
    /// The planes of `roi` in the indices of `grid` (vertices through the affine map of each
    /// plane, once), sorted along the slices.
    pub fn new(roi: &RoiGeometry, grid: &MaskGrid) -> RoiRaster {
        let mut raster = RoiRaster {
            grid: *grid,
            planes: Vec::new(),
            oblique: 0,
            sum: Vec::new(),
            row: Vec::new(),
        };
        let [cols, rows, slices] = grid.dims;
        for plane in &roi.planes {
            if !parallel_to_slices(plane.normal, grid.axes[2]) {
                raster.oblique += 1;
                continue;
            }
            if cols == 0 || rows == 0 || slices == 0 {
                continue;
            }
            let Some(plane) = index_plane(plane, grid) else {
                continue;
            };
            let slab = (plane.w + 0.5 - plane.half, plane.w + 0.5 + plane.half);
            let depth = (slices - 1) as f64 + present(grid, 2, slices - 1);
            let rings: Vec<Vec<Point>> = plane
                .rings
                .into_iter()
                .map(|ring| ring.into_iter().map(|(u, v)| (u + 0.5, v + 0.5)).collect())
                .collect();
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for &(x, y) in rings.iter().flatten() {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
            let span = |lo: f64, hi: f64, n: usize| {
                lo.floor().clamp(0.0, n as f64) as usize..hi.ceil().clamp(0.0, n as f64) as usize
            };
            let (rows, cols) = (span(y0, y1, rows), span(x0, x1, cols));
            if slab.1 <= 0.0 || slab.0 >= depth || rows.is_empty() || cols.is_empty() {
                continue;
            }
            raster.planes.push(RasterPlane {
                rings,
                slab,
                rows,
                cols,
            });
        }
        raster.planes.sort_by(|a, b| a.slab.0.total_cmp(&b.slab.0));
        raster
    }

    /// Contoured planes of the structure not parallel to the slices of the CT: not voxelised.
    pub fn oblique_planes(&self) -> usize {
        self.oblique
    }

    /// Sets channel `channel` of the texels of slice `k` (`out`: `RGBA`, row-major,
    /// `dims[0] × dims[1] × 4` bytes; the other channels are left as they are): for each plane
    /// whose slab overlaps the slice, weight `p = |slab ∩ [k ; k + 1[|` (in mask voxels, of the
    /// part of the slice present in the CT), plane coverage `c(i, j)` (exact along the rows,
    /// by a difference array for the full voxels, over `MASK_SUBROWS` sub-rows across them,
    /// `core::scanline`); texel = `round(min(1, Σ p × c) × 255)` (the slabs of a structure do
    /// not overlap; the bound keeps an abnormal overlap at 1). A block stopped at the edge of
    /// the CT is covered as the mean of its present voxels.
    pub fn slice(&mut self, k: usize, channel: usize, out: &mut [u8]) {
        let grid = self.grid;
        let [cols, rows, slices] = grid.dims;
        let texels = cols.saturating_mul(rows);
        if k >= slices
            || texels == 0
            || channel >= MASK_CHANNELS
            || out.len() < texels.saturating_mul(MASK_CHANNELS)
        {
            return;
        }
        let depth = present(&grid, 2, k);
        let (k0, k1) = (k as f64, k as f64 + depth);
        self.sum.clear();
        self.sum.resize(texels, 0.0);
        self.row.clear();
        self.row.resize(cols + 1, 0.0);
        for plane in &self.planes {
            if plane.slab.0 >= k1 {
                break;
            }
            let overlap = plane.slab.1.min(k1) - plane.slab.0.max(k0);
            if overlap > 0.0 && depth > 0.0 {
                rasterise(plane, overlap / depth, &grid, &mut self.sum, &mut self.row);
            }
        }
        for (t, &c) in self.sum.iter().enumerate() {
            out[t * MASK_CHANNELS + channel] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

/// Adds the coverage of `plane`, times `weight`, to the texels of a slice (`sum`), `row` being a
/// zeroed difference array of `dims[0] + 1` entries (left zeroed).
fn rasterise(plane: &RasterPlane, weight: f64, grid: &MaskGrid, sum: &mut [f32], row: &mut [f64]) {
    let [cols, rows, _] = grid.dims;
    let last_col = present(grid, 0, cols - 1);
    let last_row = present(grid, 1, rows - 1);
    // Right edge of the columns present in the CT.
    let right = (cols - 1) as f64 + last_col;
    let rings: Vec<&[Point]> = plane.rings.iter().map(Vec::as_slice).collect();
    let (c0, c1) = (plane.cols.start, plane.cols.end);
    // The rows of a block stopped at the edge of the CT are scanned on its present part.
    let full_rows = if last_row < 1.0 { rows - 1 } else { rows };
    let mut scan = |first: usize, count: usize, height: f64| {
        let step = height / MASK_SUBROWS as f64;
        scan_rings(
            &rings,
            first as f64,
            step,
            count * MASK_SUBROWS,
            |r, crossings| {
                for span in crossings.as_chunks::<2>().0 {
                    add_span(row, span[0].max(0.0), span[1].min(right));
                }
                if r % MASK_SUBROWS < MASK_SUBROWS - 1 {
                    return;
                }
                // The last sub-row of mask row `j`: its coverage, from the difference array.
                let line = (first + r / MASK_SUBROWS) * cols;
                let mut covered = 0.0;
                for i in c0..c1 {
                    covered += row[i];
                    row[i] = 0.0;
                    let mut c = covered / MASK_SUBROWS as f64;
                    if i == cols - 1 {
                        c /= last_col;
                    }
                    if c > 0.0 {
                        sum[line + i] += (weight * c) as f32;
                    }
                }
                row[c1] = 0.0;
            },
        );
    };
    let (first, last) = (plane.rows.start, plane.rows.end.min(full_rows));
    if last > first {
        scan(first, last - first, 1.0);
    }
    if full_rows < rows && plane.rows.end == rows {
        scan(rows - 1, 1, last_row);
    }
}

/// Adds `|[a ; b] ∩ [i ; i + 1]|` to voxel `i` of a difference array of the coverage of a
/// sub-row, for every voxel (`0 ≤ a`, `b ≤` its last entry).
fn add_span(row: &mut [f64], a: f64, b: f64) {
    if !(a.is_finite() && b.is_finite()) || b <= a {
        return;
    }
    let (ia, ib) = (a.floor() as usize, b.floor() as usize);
    // `x` on voxels `from..to`.
    let mut add = |from: usize, to: usize, x: f64| {
        row[from] += x;
        row[to] -= x;
    };
    if ia == ib {
        add(ia, ia + 1, b - a);
        return;
    }
    add(ia, ia + 1, (ia + 1) as f64 - a);
    if ib > ia + 1 {
        add(ia + 1, ib, 1.0);
    }
    if b > ib as f64 {
        add(ib, ib + 1, b - ib as f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::rtstruct::testing::{
        axial_reference, closed, phantom_geometry, phantom_rtstruct, polygon, square,
    };
    use crate::rtstruct::{
        Contour, GeometryReference, Roi, RtStruct, RtStructContext, StructureGeometry,
        decode_rtstruct, encode_rtstruct,
    };
    use crate::seg::{FULL_FRACTION, HALF_FRACTION};
    use crate::study::InstanceMeta;
    use crate::volume::Volume;
    use serde_json::json;

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    fn axial(dims: [usize; 3], spacing: [f64; 3]) -> NativeGrid {
        NativeGrid {
            dims,
            origin: v(-128.0, -128.0, 0.0),
            axes: [v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)],
            spacing,
        }
    }

    /// The seed's CT: 256 × 256 × 64, 1 mm pixels, 2 mm slices.
    fn seed() -> NativeGrid {
        axial([256, 256, 64], [1.0, 1.0, 2.0])
    }

    /// A chest CT: 512 × 512 × 300, 0.7 mm pixels, 2.5 mm slices.
    fn chest() -> NativeGrid {
        axial([512, 512, 300], [0.7, 0.7, 2.5])
    }

    fn b(lo: [usize; 3], hi: [usize; 3]) -> Option<IndexBox> {
        Some(IndexBox { lo, hi })
    }

    /// Native boxes of the seed's closed structures: `Corps`, `GTV`, `Anneau`, `Lacunaire`.
    fn seed_boxes() -> Vec<Option<IndexBox>> {
        vec![
            b([18, 18, 0], [238, 238, 63]),
            b([98, 98, 18], [158, 158, 46]),
            b([168, 168, 10], [207, 207, 15]),
            b([48, 48, 50], [67, 67, 55]),
        ]
    }

    fn objects(plan: &MaskPlan) -> Vec<Vec<usize>> {
        plan.textures.iter().map(|t| t.objects.clone()).collect()
    }

    fn factors(plan: &MaskPlan) -> Vec<[u32; 3]> {
        plan.textures.iter().map(|t| t.grid.factors).collect()
    }

    /// Sides and budget of a plan.
    fn assert_within(plan: &MaskPlan, budget: u64, max_side: usize) {
        assert!(plan.texels() <= budget, "{} > {budget}", plan.texels());
        for t in &plan.textures {
            assert!(t.grid.dims.iter().all(|&d| (1..=max_side).contains(&d)));
        }
    }

    /// `slices` axial frames of 256 × 256 pixels of 1 mm from (−128, −128), 2 mm apart, in
    /// the given order (no `sort_instances`): descending, the stack keeps its −z normal.
    fn seed_stack(z: impl Iterator<Item = f64>) -> ImageStack {
        let instances = z
            .enumerate()
            .map(|(k, z)| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00280010": {"vr": "US", "Value": [256]},
                        "00280011": {"vr": "US", "Value": [256]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [-128.0, -128.0, z]},
                        "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                        "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        ImageStack::from_series(instances)
    }

    fn assert_close(a: Vec3, b: Vec3) {
        assert!((a - b).norm() < 1e-9, "{a:?} ≠ {b:?}");
    }

    /// The native grid is the geometry of the volume of the same stack.
    fn assert_volume_geometry(stack: &ImageStack, grid: &NativeGrid) {
        let frame = vec![0.0f32; 256 * 256];
        let frames = vec![frame.as_slice(); stack.len()];
        let volume = Volume::from_stack(stack, &frames, usize::MAX).unwrap();
        assert_eq!(grid.dims, [volume.cols, volume.rows, volume.slices]);
        assert_close(grid.origin, volume.origin);
        assert_close(grid.axes[0], volume.row_cosines);
        assert_close(grid.axes[1], volume.col_cosines);
        assert_close(grid.axes[2], volume.normal);
        assert_eq!(
            grid.spacing,
            [volume.col_spacing, volume.row_spacing, volume.slice_spacing]
        );
    }

    #[test]
    fn native_grid_is_the_volume_geometry() {
        let up = seed_stack((0..64).map(|k| 2.0 * k as f64));
        let grid = native_grid(&up, 0..64).unwrap();
        assert_eq!(grid.dims, [256, 256, 64]);
        assert_close(grid.origin, v(-128.0, -128.0, 0.0));
        assert_eq!(grid.spacing, [1.0, 1.0, 2.0]);
        assert_volume_geometry(&up, &grid);
        let down = seed_stack((0..64).rev().map(|k| 2.0 * k as f64));
        let grid = native_grid(&down, 0..64).unwrap();
        assert_close(grid.origin, v(-128.0, -128.0, 126.0));
        assert_close(grid.axes[2], v(0.0, 0.0, -1.0));
        assert_volume_geometry(&down, &grid);
        assert!(native_grid(&up, 0..2).is_err());
    }

    #[test]
    fn seed_structures_get_four_textures() {
        let plan = plan_masks(&seed(), &seed_boxes(), &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(objects(&plan), [[0], [1], [2], [3]]);
        assert_eq!(
            plan.grids_attr(),
            "223x223x64@1,1,1;63x63x31@1,1,1;42x42x8@1,1,1;22x22x8@1,1,1"
        );
        assert_eq!(plan.texels(), 3_323_679);
        assert_eq!(factors(&plan), [[1, 1, 1]; 4]);
        assert_eq!((plan.dropped, plan.edited), (0, None));
        // The GTV's grid: columns 97–159, slices 17–47, voxel 0 at the centre of (97, 97, 17).
        let gtv = &plan.textures[1].grid;
        assert_eq!(gtv.start, [97, 97, 17]);
        assert_close(gtv.origin, v(-31.0, -31.0, 34.0));
        assert_eq!(gtv.world_to_index(v(-31.0, -30.5, 36.0)), [0.0, 0.5, 1.0]);
    }

    #[test]
    fn edited_layer_texture_is_the_whole_ct() {
        // A segment of 3 × 3 × 1 voxels of the edited layer, first, then the structures.
        let mut boxes = vec![b([10, 10, 5], [12, 12, 5])];
        boxes.extend(seed_boxes());
        let plan = plan_masks(&seed(), &boxes, &[0], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan.edited, Some(0));
        assert_eq!(plan.textures[0].grid.start, [0, 0, 0]);
        assert_close(plan.textures[0].grid.origin, seed().origin);
        // `Lacunaire` joins the body by the fallback: every grid is native and the body's box
        // already holds it (no growth); the edited layer's channels stay free.
        assert_eq!(objects(&plan), [vec![0], vec![1, 4], vec![2], vec![3]]);
        assert_eq!(
            plan.grids_attr(),
            "256x256x64@1,1,1;223x223x64@1,1,1;63x63x31@1,1,1;42x42x8@1,1,1"
        );
        assert_eq!(plan.dropped, 0);
        // The edited layer alone.
        let alone = plan_masks(&seed(), &boxes[..1], &[0], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(alone.grids_attr(), "256x256x64@1,1,1");
        // Shown but unpainted: no texture.
        let empty = plan_masks(&seed(), &[None], &[0], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(empty, MaskPlan::default());
        // Beyond four segments, the next ones are grouped as the other objects.
        let segments: Vec<Option<IndexBox>> = (0..5).map(|k| b([k, 0, 0], [k, 0, 0])).collect();
        let five = plan_masks(
            &seed(),
            &segments,
            &[0, 1, 2, 3, 4],
            MASK_BUDGET_TEXELS,
            2048,
        );
        assert_eq!(objects(&five), [vec![0, 1, 2, 3], vec![4]]);
        assert_eq!(five.textures[1].grid.dims, [3, 2, 2]);
    }

    #[test]
    fn edited_share_is_half_the_budget() {
        let boxes = [b([200, 200, 100], [202, 202, 100])];
        let plan = plan_masks(&chest(), &boxes, &[0], MASK_BUDGET_TEXELS, 2048);
        // 78.6 Mi native texels > 8 Mi: [2, 2, 1] holds 19.7 Mi, [4, 4, 1] 4.9 Mi.
        let grid = &plan.textures[0].grid;
        assert_eq!((grid.factors, grid.dims), ([4, 4, 1], [128, 128, 300]));
        assert!(grid.texels() <= MASK_BUDGET_TEXELS / 2);
        assert_eq!(grid.attr(), "128x128x300@4,4,1");
        // Mask voxel 0 at the middle of the block of native voxels 0–3.
        assert_close(grid.origin, v(-128.0 + 1.5 * 0.7, -128.0 + 1.5 * 0.7, 0.0));
        assert!((grid.spacing[0] - 2.8).abs() < 1e-12);
    }

    #[test]
    fn fallback_prefers_the_finest_grid() {
        let ct = chest();
        // The body, then three objects far apart, each about 8.5 times smaller than the one
        // before (texels with margins: 78.6 Mi, 9.39 Mi, 1.11 Mi, 130 Ki): none groups with
        // another, they open the four textures.
        let mut boxes = vec![
            b([0, 0, 0], [511, 511, 299]),
            b([10, 10, 10], [247, 247, 170]),
            b([300, 300, 200], [417, 417, 274]),
            b([400, 50, 20], [457, 107, 53]),
        ];
        let sizes: Vec<u64> = boxes
            .iter()
            .map(|b| native_texels(&ct, &b.unwrap()))
            .collect();
        assert_eq!(sizes, [78_643_200, 9_388_800, 1_108_800, 129_600]);
        // A target of 72 × 72 × 8 voxels (a PTV of 50 × 50 × 20 mm) far from all of them: of a
        // size close to the last one's only, and far from it. The body's box already holds it
        // (no growth) but its grid is the most reduced, [4, 4, 1]; the grid of the third
        // object, joined to it (320 × 174 × 77 texels), stays native.
        boxes.push(b([100, 400, 250], [171, 471, 257]));
        let plan = plan_masks(&ct, &boxes, &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(objects(&plan), [vec![0], vec![1], vec![2, 4], vec![3]]);
        assert_eq!(factors(&plan), [[4, 4, 1], [2, 2, 1], [1, 1, 1], [1, 1, 1]]);
        assert_eq!(plan.textures[2].grid.dims, [320, 174, 77]);
        assert_within(&plan, MASK_BUDGET_TEXELS, 2048);

        // At equal fineness (four native textures), the least relative growth of the joined
        // box: a target of 3 × 3 × 3 voxels between the third and the fourth object grows the
        // third's box by 21 % (13 824 → 16 704 texels, + 2 880) and the fourth's by 55 %
        // (1 452 → 2 244, + 792): it joins the third, neither the first one in order (the
        // second, native too) nor the one of the least absolute growth (the fourth).
        let boxes = [
            b([10, 10, 10], [109, 109, 107]),
            b([300, 10, 10], [347, 57, 57]),
            b([300, 300, 200], [321, 321, 221]),
            b([330, 300, 200], [338, 308, 209]),
            b([324, 300, 200], [326, 302, 202]),
        ];
        let sizes: Vec<u64> = boxes
            .iter()
            .map(|b| native_texels(&ct, &b.unwrap()))
            .collect();
        assert_eq!(sizes, [1_040_400, 125_000, 13_824, 1_452, 125]);
        let plan = plan_masks(&ct, &boxes, &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(objects(&plan), [vec![0], vec![1], vec![2, 4], vec![3]]);
        assert_eq!(factors(&plan), [[1, 1, 1]; 4]);
        assert_eq!(plan.textures[2].grid.dims, [29, 24, 24]);
    }

    #[test]
    fn sixteen_objects_fit() {
        // 4 × 4 voxels × 4 slices, 120 voxels apart: no two of them make a compact box.
        let cubes: Vec<Option<IndexBox>> = (0..17)
            .map(|k| {
                let (c, r, s) = (
                    20 + 120 * (k % 4),
                    20 + 120 * (k / 4 % 4),
                    100 + 50 * (k / 16),
                );
                b([c, r, s], [c + 3, r + 3, s + 3])
            })
            .collect();
        let plan = plan_masks(&chest(), &cubes[..16], &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan.textures.len(), 4);
        assert!(plan.textures.iter().all(|t| t.objects.len() == 4));
        let mut all: Vec<usize> = plan
            .textures
            .iter()
            .flat_map(|t| t.objects.clone())
            .collect();
        all.sort_unstable();
        assert_eq!(all, (0..16).collect::<Vec<_>>());
        assert_eq!(plan.dropped, 0);
        assert_within(&plan, MASK_BUDGET_TEXELS, 2048);
        // The 17th, last of the equal sizes, finds no channel.
        let plan = plan_masks(&chest(), &cubes, &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan.dropped, 1);
        assert!(plan.textures.iter().all(|t| !t.objects.contains(&16)));
        // Nothing to draw is not an object, nor dropped.
        let plan = plan_masks(
            &chest(),
            &[None, cubes[0], None],
            &[],
            MASK_BUDGET_TEXELS,
            2048,
        );
        assert_eq!((objects(&plan), plan.dropped), (vec![vec![1]], 0));
        let outside = b([600, 0, 0], [610, 10, 10]);
        let plan = plan_masks(&chest(), &[outside], &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan, MaskPlan::default());
    }

    #[test]
    fn ties_keep_the_input_order() {
        // Equal sizes, far apart: one texture each, in their order.
        let cubes: Vec<Option<IndexBox>> = (0..4)
            .map(|k| b([20 + 120 * k, 20, 20], [23 + 120 * k, 23, 23]))
            .collect();
        let plan = plan_masks(&chest(), &cubes, &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(objects(&plan), [[0], [1], [2], [3]]);
        // By decreasing size, ties in their order: the larger opens the first texture, the two
        // equal ones (the same box) share the second.
        let small = b([300, 300, 100], [309, 309, 109]);
        let large = b([20, 20, 20], [31, 31, 31]);
        let plan = plan_masks(
            &chest(),
            &[small, large, small],
            &[],
            MASK_BUDGET_TEXELS,
            2048,
        );
        assert_eq!(objects(&plan), [vec![1], vec![0, 2]]);
    }

    #[test]
    fn budget_is_filled_smallest_first() {
        // The body and 15 structures of 30 × 30 × 10 voxels side by side: groups of four
        // compact boxes, the last three by the fallback in the body's texture.
        let mut boxes = vec![b([0, 0, 0], [511, 511, 299])];
        boxes.extend((0..15).map(|k| b([16 + 32 * k, 200, 100], [45 + 32 * k, 229, 109])));
        let plan = plan_masks(&chest(), &boxes, &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(
            objects(&plan),
            [
                vec![0, 13, 14, 15],
                vec![1, 2, 3, 4],
                vec![5, 6, 7, 8],
                vec![9, 10, 11, 12]
            ]
        );
        assert_within(&plan, MASK_BUDGET_TEXELS, 2048);
        // The small textures stay native; the body gets the rest, [4, 4, 1] (served first, a
        // quarter of the budget, it would have had [4, 4, 2]).
        assert_eq!(factors(&plan)[1..], [[1, 1, 1]; 3]);
        assert_eq!(factors(&plan)[0], [4, 4, 1]);
        let whole = boxes[0].unwrap();
        assert_eq!(
            mask_reduction(&chest(), &whole, MASK_BUDGET_TEXELS / 4, 2048),
            [4, 4, 2]
        );
    }

    #[test]
    fn margins_stop_at_the_ct() {
        let ct = seed();
        let whole = ct.whole().unwrap();
        let grid = MaskGrid::new(&ct, &whole, [1, 1, 1]);
        assert_eq!((grid.start, grid.dims), ([0; 3], [256, 256, 64]));
        // Inside: one voxel of margin on each side.
        let inner = IndexBox {
            lo: [10, 30, 5],
            hi: [20, 40, 9],
        };
        let grid = MaskGrid::new(&ct, &inner, [1, 1, 1]);
        assert_eq!((grid.start, grid.dims), ([9, 29, 4], [13, 13, 7]));
        // One reduced voxel of margin: columns 8–22, 15 voxels in 8 blocks of 2 (slices 3–11: 5).
        let grid = MaskGrid::new(&ct, &inner, [2, 2, 2]);
        assert_eq!((grid.start, grid.dims), ([8, 28, 3], [8, 8, 5]));
        assert_close(grid.origin, v(-128.0 + 8.5, -128.0 + 28.5, 2.0 * 3.5));
        assert_eq!(grid.spacing, [2.0, 2.0, 4.0]);
        assert_eq!(grid.native_block(0, 0), 8..10);
        // At the edge: columns 249–255, 7 voxels in 4 blocks, the last one incomplete.
        let edge = IndexBox {
            lo: [251, 0, 62],
            hi: [255, 3, 63],
        };
        let grid = MaskGrid::new(&ct, &edge, [2, 2, 2]);
        assert_eq!((grid.start, grid.dims), ([249, 0, 60], [4, 3, 2]));
        assert_eq!(grid.native_block(0, 3), 255..256);
        assert_eq!(grid.native_block(1, 2), 4..6);
        assert_eq!(grid.native_block(2, 1), 62..64);
        // A box beyond the CT is clamped to it.
        let beyond = IndexBox {
            lo: [250, 250, 60],
            hi: [300, 300, 70],
        };
        let grid = MaskGrid::new(&ct, &beyond, [1, 1, 1]);
        assert_eq!((grid.start, grid.dims), ([249, 249, 59], [7, 7, 5]));
    }

    #[test]
    fn room_stops_before_the_margins() {
        let ct = seed();
        let room =
            |bounds: IndexBox, factors: [u32; 3]| MaskGrid::new(&ct, &bounds, factors).room();
        let inner = IndexBox {
            lo: [10, 30, 5],
            hi: [20, 40, 9],
        };
        // Unreduced: exactly the box.
        assert_eq!(room(inner, [1, 1, 1]), inner);
        // Blocks of 2: columns 8–23 in 8 blocks, the first and last ones the margins.
        assert_eq!(
            room(inner, [2, 2, 2]),
            IndexBox {
                lo: [10, 30, 5],
                hi: [21, 41, 10],
            }
        );
        // Where the grid reaches the CT, so does its room (the object stays open there).
        let edge = IndexBox {
            lo: [251, 0, 62],
            hi: [255, 3, 63],
        };
        assert_eq!(
            room(edge, [2, 2, 2]),
            IndexBox {
                lo: [251, 0, 62],
                hi: [255, 3, 63],
            }
        );
        assert_eq!(room(ct.whole().unwrap(), [4, 4, 1]), ct.whole().unwrap());
        // Every planned box fits in its grid's room; one voxel more along any axis does not.
        let plan = plan_masks(&ct, &seed_boxes(), &[], MASK_BUDGET_TEXELS, 2048);
        for (t, bounds) in plan.textures.iter().zip(seed_boxes()) {
            let (room, bounds) = (t.grid.room(), bounds.unwrap());
            assert!(room.contains(&bounds));
            for a in 0..3 {
                let mut wider = bounds;
                if bounds.hi[a] + 1 < ct.dims[a] {
                    wider.hi[a] += 1;
                    assert!(!room.contains(&wider), "{a}: {wider:?} in {room:?}");
                }
            }
        }
        // `contains`: an inverted box holds nothing and is held by nothing.
        let inverted = IndexBox {
            lo: [1, 0, 0],
            hi: [0, 0, 0],
        };
        assert!(!inverted.contains(&inner) && !inner.contains(&inverted));
        assert!(inner.contains(&inner));
    }

    #[test]
    fn edited_channels_stay_free() {
        // One painted segment of the edited layer and 13 cubes far apart: the edited texture
        // keeps its three free channels (for the segments painted next), the cubes get the
        // twelve channels of the three other textures and the last one is dropped.
        let mut boxes = vec![b([10, 10, 5], [12, 12, 5])];
        boxes.extend((0..13).map(|k| {
            let (c, r, s) = (20 + 120 * (k % 4), 20 + 120 * (k / 4 % 4), 100);
            b([c, r, s], [c + 3, r + 3, s + 3])
        }));
        let plan = plan_masks(&chest(), &boxes, &[0], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan.edited, Some(0));
        assert_eq!(plan.textures.len(), MASK_TEXTURES);
        assert_eq!(plan.textures[0].objects, [0]);
        let others: usize = plan.textures[1..].iter().map(|t| t.objects.len()).sum();
        assert_eq!((others, plan.dropped), (12, 1));
        // Without the edited segment, all 13 fit.
        let plan = plan_masks(&chest(), &boxes[1..], &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan.dropped, 0);
    }

    #[test]
    fn long_ct_respects_max_side() {
        let long = axial([512, 512, 2500], [0.7, 0.7, 1.0]);
        // The body over the whole CT, and a line of 2048 voxels along the slices whose margins
        // would make 2050 texels.
        let line = IndexBox {
            lo: [256, 256, 200],
            hi: [256, 256, 2247],
        };
        assert_eq!(
            mask_reduction(&long, &line, MASK_BUDGET_TEXELS, 2048),
            [1, 1, 2]
        );
        assert_eq!(MaskGrid::new(&long, &line, [1, 1, 2]).dims, [3, 3, 1026]);
        let boxes = [long.whole(), Some(line), b([100, 100, 10], [110, 110, 12])];
        let plan = plan_masks(&long, &boxes, &[2], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(objects(&plan), [vec![2], vec![0], vec![1]]);
        assert_within(&plan, MASK_BUDGET_TEXELS, 2048);
        assert!(plan.textures.iter().all(|t| t.grid.factors[2] >= 2));
        // Said: the grids are reduced.
        assert!(plan.grids_attr().split(';').all(|g| !g.ends_with("@1,1,1")));
    }

    #[test]
    fn huge_sizes_do_not_overflow() {
        let huge = axial([2048; 3], [0.5; 3]);
        let mut boxes = vec![huge.whole(), b([0, 0, 0], [0, 0, 0])];
        boxes.extend((0..14).map(|k| b([100 * k, 50, 50], [100 * k + 80, 130, 130])));
        let plan = plan_masks(&huge, &boxes, &[1], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan.edited, Some(0));
        assert_within(&plan, MASK_BUDGET_TEXELS, 2048);
        assert_eq!(plan.dropped, 16 - 1 - 12);
        // Without a budget worth the name, or past `u64` (2⁷² native voxels): no panic.
        let plan = plan_masks(&huge, &boxes, &[1], u64::MAX, usize::MAX);
        assert_eq!(plan.textures[0].grid.factors, [1, 1, 1]);
        let plan = plan_masks(&huge, &boxes, &[1], 0, 1);
        assert!(plan.textures.iter().all(|t| t.grid.dims == [1, 1, 1]));
        let past = axial([1 << 24; 3], [0.5; 3]);
        assert_eq!(native_texels(&past, &past.whole().unwrap()), u64::MAX);
        let plan = plan_masks(&past, &[past.whole()], &[], MASK_BUDGET_TEXELS, 2048);
        assert_within(&plan, MASK_BUDGET_TEXELS, 2048);
    }

    // -----------------------------------------------------------------------
    // Coverage
    // -----------------------------------------------------------------------

    /// Every slice of a structure rasterised into channel 1 of `grid`, the other channels
    /// (filled with 7) left as they were.
    fn raster(roi: &RoiGeometry, grid: &MaskGrid) -> Vec<Vec<u8>> {
        let mut raster = RoiRaster::new(roi, grid);
        let texels = grid.dims[0] * grid.dims[1];
        (0..grid.dims[2])
            .map(|k| {
                let mut out = vec![7u8; texels * 4];
                raster.slice(k, 1, &mut out);
                assert!(
                    out.as_chunks::<4>()
                        .0
                        .iter()
                        .all(|t| [t[0], t[2], t[3]] == [7; 3])
                );
                out.as_chunks::<4>().0.iter().map(|t| t[1]).collect()
            })
            .collect()
    }

    /// The texel of the mask voxel whose centre is nearest to `p`.
    fn texel(grid: &MaskGrid, slices: &[Vec<u8>], p: Vec3) -> u8 {
        let [i, j, k] = grid.world_to_index(p).map(|x| x.round() as usize);
        slices[k][j * grid.dims[0] + i]
    }

    /// Patient z where the coverage of the column of mask voxels through (x, y) (an axial grid
    /// with voxel centres there) crosses ½, linearly between their centres as the texture
    /// filter reads it; sorted.
    fn z_crossings(grid: &MaskGrid, slices: &[Vec<u8>], x: f64, y: f64) -> Vec<f64> {
        let [u, r, _] = grid.world_to_index(v(x, y, 0.0));
        assert_eq!([u.fract(), r.fract()], [0.0, 0.0]);
        let t = r as usize * grid.dims[0] + u as usize;
        let z = |k: usize| (grid.origin + grid.axes[2].scale(grid.spacing[2] * k as f64)).z;
        let c: Vec<f64> = slices
            .iter()
            .map(|s| f64::from(s[t]) / 255.0 - 0.5)
            .collect();
        let mut out: Vec<f64> = (1..c.len())
            .filter(|&k| (c[k - 1] < 0.0) != (c[k] < 0.0))
            .map(|k| z(k - 1) + c[k - 1] / (c[k - 1] - c[k]) * (z(k) - z(k - 1)))
            .collect();
        out.sort_by(f64::total_cmp);
        out
    }

    fn assert_near(values: &[f64], expected: &[f64], tolerance: f64) {
        assert_eq!(values.len(), expected.len(), "{values:?}");
        for (a, b) in values.iter().zip(expected) {
            assert!(
                (a - b).abs() <= tolerance,
                "{values:?} ≠ {expected:?} ± {tolerance}"
            );
        }
    }

    /// One structure of closed contours drawn on the phantom's CT (frame `F`, +z, 2 mm).
    fn structure(contours: Vec<Contour>) -> RoiGeometry {
        let rt = RtStruct {
            frame_of_reference_uids: vec!["F".into()],
            rois: vec![Roi {
                number: 1,
                name: "Objet".into(),
                frame_of_reference_uid: Some("F".into()),
                interpreted_type: Some("ORGAN".into()),
                contours,
                ..Roi::default()
            }],
            ..RtStruct::default()
        };
        StructureGeometry::build(&rt, &axial_reference())
            .rois
            .remove(0)
    }

    /// The seed's structure `number` (1 `Corps`, 2 `GTV`, 3 `Anneau`, 5 `Lacunaire`).
    fn seed_roi(number: i32) -> RoiGeometry {
        phantom_geometry().roi(number).unwrap().clone()
    }

    /// The grid of a structure's box on `native`, reduced by `factors`.
    fn roi_grid(roi: &RoiGeometry, native: &NativeGrid, factors: [u32; 3]) -> MaskGrid {
        MaskGrid::new(native, &roi_bounds(roi, native).unwrap(), factors)
    }

    #[test]
    fn seg_coverage_copies_the_labelmap() {
        let native = axial([6, 5, 4], [1.0, 1.0, 2.0]);
        let mut map = Labelmap::new(6, 5, 4);
        for (c, r, s, label) in [
            (0, 0, 0, 1),
            (5, 4, 3, 1),
            (2, 3, 1, 2),
            (3, 3, 1, 2),
            (4, 1, 2, 5),
        ] {
            map.set(c, r, s, label);
        }
        let grid = MaskGrid::new(&native, &native.whole().unwrap(), [1, 1, 1]);
        assert_eq!((grid.start, grid.dims), ([0; 3], [6, 5, 4]));
        // Segments 1 and 2 in channels 0 and 3 in one pass; 5 is not asked for; channels 1
        // and 2 keep what they held.
        let covered = |fractions: Option<&Labelmap>| -> Vec<Vec<u8>> {
            (0..4)
                .map(|k| {
                    let mut out = vec![9u8; 6 * 5 * 4];
                    seg_coverage_slice(&map, fractions, &[(1, 0), (2, 3)], &grid, k, &mut out);
                    out
                })
                .collect()
        };
        let slices = covered(None);
        for (s, slice) in slices.iter().enumerate() {
            for r in 0..5 {
                for c in 0..6 {
                    let label = map.get(c, r, s);
                    let full = |n: u8| if label == n { 255 } else { 0 };
                    let t = &slice[(r * 6 + c) * 4..][..4];
                    assert_eq!(t, [full(1), 9, 9, full(2)], "({c}, {r}, {s})");
                }
            }
        }
        // Fractional: the stored fraction, 255 where painted since (fraction 0).
        let mut fractions = Labelmap::new(6, 5, 4);
        fractions.set(0, 0, 0, 100);
        fractions.set(2, 3, 1, 200);
        fractions.set(4, 1, 2, 50);
        let slices = covered(Some(&fractions));
        let at = |c: usize, r: usize, s: usize| slices[s][(r * 6 + c) * 4..][..4].to_vec();
        assert_eq!(at(0, 0, 0), [100, 9, 9, 0]);
        assert_eq!(at(5, 4, 3), [255, 9, 9, 0]);
        assert_eq!(at(2, 3, 1), [0, 9, 9, 200]);
        assert_eq!(at(3, 3, 1), [0, 9, 9, 255]);
        assert_eq!(at(4, 1, 2), [0, 9, 9, 0]);
        assert_eq!(at(1, 1, 1), [0, 9, 9, 0]);
        // A grid within the CT: texel (i, j) of slice k is native voxel start + (i, j, k).
        let inner = IndexBox {
            lo: [2, 3, 1],
            hi: [3, 3, 1],
        };
        let grid = MaskGrid::new(&native, &inner, [1, 1, 1]);
        assert_eq!((grid.start, grid.dims), ([1, 2, 0], [4, 3, 3]));
        let mut out = vec![0u8; 4 * 3 * 4];
        seg_coverage_slice(&map, None, &[(2, 1)], &grid, 1, &mut out);
        let channel: Vec<u8> = out.as_chunks::<4>().0.iter().map(|t| t[1]).collect();
        assert_eq!(channel, [0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn seg_coverage_averages_present_voxels() {
        // 5 × 4 × 3 voxels in blocks of two: columns {0, 1} {2, 3} {4}, rows {0, 1} {2, 3},
        // slices {0, 1} {2}.
        let native = axial([5, 4, 3], [1.0, 1.0, 2.0]);
        let grid = MaskGrid::new(&native, &native.whole().unwrap(), [2, 2, 2]);
        assert_eq!(grid.dims, [3, 2, 2]);
        let mut map = Labelmap::new(5, 4, 3);
        let mut fractions = Labelmap::new(5, 4, 3);
        // Block (0, 0, 0), 8 voxels: 3 of the segment.
        for (c, r, s) in [(0, 0, 0), (1, 1, 0), (1, 0, 1)] {
            map.set(c, r, s, 1);
        }
        // Block (2, 1, 1), 2 voxels (column 4, rows 2–3, slice 2): one of them.
        map.set(4, 2, 2, 1);
        // Block (2, 0, 1), 2 voxels: both.
        map.set(4, 0, 2, 1);
        map.set(4, 1, 2, 1);
        // Block (1, 1, 0), 8 voxels: two, of fractions 100 and 0 (painted since).
        map.set(2, 2, 0, 1);
        map.set(3, 3, 1, 1);
        fractions.set(2, 2, 0, 100);
        let texels = |fractions: Option<&Labelmap>| -> Vec<Vec<u8>> {
            (0..2)
                .map(|k| {
                    let mut out = vec![0u8; 3 * 2 * 4];
                    seg_coverage_slice(&map, fractions, &[(1, 2)], &grid, k, &mut out);
                    out.as_chunks::<4>().0.iter().map(|t| t[2]).collect()
                })
                .collect()
        };
        let at = |s: &[Vec<u8>], [i, j, k]: [usize; 3]| s[k][j * 3 + i];
        let binary = texels(None);
        assert_eq!(at(&binary, [0, 0, 0]), 96); // 3 × 255 / 8 = 95.6
        assert_eq!(at(&binary, [2, 1, 1]), 128); // 255 / 2 = 127.5
        assert_eq!(at(&binary, [2, 0, 1]), 255);
        assert_eq!(at(&binary, [1, 1, 0]), 64); // 2 × 255 / 8 = 63.75
        let fractional = texels(Some(&fractions));
        assert_eq!(at(&fractional, [1, 1, 0]), 44); // (100 + 255) / 8 = 44.4
        assert_eq!(at(&fractional, [0, 0, 0]), 96);
        // Every texel: the mean over the present voxels of its block, rounded.
        for k in 0..2 {
            for j in 0..2 {
                for i in 0..3 {
                    let (mut sum, mut n) = (0.0f64, 0.0f64);
                    for s in 2 * k..(2 * k + 2).min(3) {
                        for r in 2 * j..(2 * j + 2).min(4) {
                            for c in 2 * i..(2 * i + 2).min(5) {
                                n += 1.0;
                                if map.get(c, r, s) == 1 {
                                    sum += 255.0;
                                }
                            }
                        }
                    }
                    let expected = (sum / n).round();
                    assert_eq!(
                        f64::from(at(&binary, [i, j, k])),
                        expected,
                        "({i}, {j}, {k})"
                    );
                }
            }
        }
    }

    #[test]
    fn layer_bounds_of_two_segments() {
        let mut map = Labelmap::new(10, 8, 6);
        for (c, r, s, label) in [(2, 3, 1, 1), (5, 6, 2, 1), (3, 1, 2, 1), (9, 7, 5, 3)] {
            map.set(c, r, s, label);
        }
        // Slice 4 allocated, then emptied: skipped; segment 2 is gone.
        map.set(0, 0, 4, 2);
        map.set(0, 0, 4, 0);
        assert_eq!(map.allocated_slices(), 4);
        assert_eq!(
            layer_bounds(&map, &[1, 2, 3, 0]),
            [b([2, 1, 1], [5, 6, 2]), None, b([9, 7, 5], [9, 7, 5]), None]
        );
        assert_eq!(layer_bounds(&Labelmap::new(10, 8, 6), &[1]), [None]);
    }

    #[test]
    fn layer_bounds_by_steps_equal_one_pass() {
        let mut map = Labelmap::new(10, 8, 6);
        for (c, r, s, label) in [(2, 3, 1, 1), (5, 6, 2, 1), (3, 1, 4, 1), (9, 7, 5, 3)] {
            map.set(c, r, s, label);
        }
        let numbers = [1, 3, 1, 2];
        let whole = layer_bounds(&map, &numbers);
        assert_eq!(whole[0], b([2, 1, 1], [5, 6, 4]));
        assert_eq!(whole[2], whole[0], "a number given twice");
        // One slice at a time, and in uneven ranges (one past the end).
        let mut boxes = vec![None; numbers.len()];
        for s in 0..map.slices {
            extend_layer_bounds(&map, &numbers, s..s + 1, &mut boxes);
        }
        assert_eq!(boxes, whole);
        let mut boxes = vec![None; numbers.len()];
        for range in [0..2, 2..5, 5..9] {
            extend_layer_bounds(&map, &numbers, range, &mut boxes);
        }
        assert_eq!(boxes, whole);
        // Fewer boxes than numbers: the others are left out.
        let mut short = vec![None; 1];
        extend_layer_bounds(&map, &numbers, 0..6, &mut short);
        assert_eq!(short, whole[..1]);
    }

    #[test]
    fn fraction_iso_follows_the_window() {
        // Halfway between the highest stored fraction hidden and the lowest shown.
        assert_eq!(fraction_iso(HALF_FRACTION), 0.5);
        assert_eq!(fraction_iso(64), 63.5 / 255.0);
        assert_eq!(fraction_iso(1), 0.5 / 255.0);
        assert_eq!(fraction_iso(FULL_FRACTION), 254.5 / 255.0);
    }

    #[test]
    fn square_edges_are_exact() {
        // Edges on voxel edges (centres at whole millimetres): 255 inside, 0 outside.
        let roi = structure(vec![closed(square(64.0, -100.5, -90.5))]);
        let grid = roi_grid(&roi, &seed(), [1, 1, 1]);
        assert_eq!((grid.start, grid.dims), ([27, 27, 31], [12, 12, 3]));
        let slices = raster(&roi, &grid);
        assert!(slices[0].iter().chain(&slices[2]).all(|&c| c == 0));
        for j in 0..12 {
            for i in 0..12 {
                let inside = (1..=10).contains(&i) && (1..=10).contains(&j);
                let expected = if inside { 255 } else { 0 };
                assert_eq!(slices[1][j * 12 + i], expected, "({i}, {j})");
            }
        }
        // Edges on voxel centres: half the voxels of the sides, a quarter of the corners.
        let roi = structure(vec![closed(square(64.0, -100.0, -90.0))]);
        let grid = roi_grid(&roi, &seed(), [1, 1, 1]);
        assert_eq!((grid.start, grid.dims), ([27, 27, 31], [13, 13, 3]));
        let slices = raster(&roi, &grid);
        let side = |i: usize| match i {
            1 | 11 => 0.5,
            2..=10 => 1.0,
            _ => 0.0,
        };
        for j in 0..13 {
            for i in 0..13 {
                let expected = (side(i) * side(j) * 255.0f64).round() as u8;
                assert_eq!(slices[1][j * 13 + i], expected, "({i}, {j})");
            }
        }
        assert_eq!([slices[1][13 + 1], slices[1][13 + 5]], [64, 128]);
    }

    #[test]
    fn polygon_area_is_kept() {
        // A 64-gon of radius 30: 32 × 900 × sin(π / 32) = 2822.9 mm².
        let area = 32.0 * 900.0 * (std::f64::consts::PI / 32.0).sin();
        assert!((area - 2822.9).abs() < 0.05);
        let roi = structure(vec![closed(polygon(64, 30.0, 64.0))]);
        for f in [1, 2, 3] {
            let grid = roi_grid(&roi, &seed(), [f, f, 1]);
            let voxel = grid.spacing[0] * grid.spacing[1];
            let covered: f64 = raster(&roi, &grid)
                .iter()
                .flatten()
                .map(|&c| f64::from(c) / 255.0 * voxel)
                .sum();
            assert!(
                (covered / area - 1.0).abs() < 0.005,
                "f = {f}: {covered} mm²"
            );
        }
    }

    #[test]
    fn holes_are_empty() {
        // `Anneau`: the square 39.5–79.5 holed by 49.5–69.5, slices 10–15 (z 20–30).
        let roi = seed_roi(3);
        let grid = roi_grid(&roi, &seed(), [1, 1, 1]);
        assert_eq!(grid.attr(), "42x42x8@1,1,1");
        let slices = raster(&roi, &grid);
        for z in [20.0, 24.0, 30.0] {
            // Around (59.5, 59.5), in the hole, and around (44.5, 59.5), in the ring.
            for (x, y) in [(59.0, 59.0), (60.0, 59.0), (59.0, 60.0), (60.0, 60.0)] {
                assert_eq!(texel(&grid, &slices, v(x, y, z)), 0, "({x}, {y}, {z})");
            }
            for (x, y) in [(44.0, 59.0), (45.0, 59.0), (44.0, 60.0), (45.0, 60.0)] {
                assert_eq!(texel(&grid, &slices, v(x, y, z)), 255, "({x}, {y}, {z})");
            }
        }
        // Edges on voxel edges: 40² − 20² full texels on each contoured slice, nothing else.
        for (k, slice) in slices.iter().enumerate() {
            let native = grid.start[2] + k;
            let full = slice.iter().filter(|&&c| c == 255).count();
            let partial = slice.iter().filter(|&&c| c != 255 && c != 0).count();
            let expected = if (10..=15).contains(&native) { 1200 } else { 0 };
            assert_eq!((full, partial), (expected, 0), "slice {native}");
        }
    }

    #[test]
    fn slabs_weigh_their_overlap() {
        // `Lacunaire` in blocks of two slices from slice 48: each of its plates (slices 50 and
        // 55) fills half of a block.
        let roi = seed_roi(5);
        let grid = roi_grid(&roi, &seed(), [1, 1, 2]);
        assert_eq!((grid.start[2], grid.dims[2]), (48, 5));
        let slices = raster(&roi, &grid);
        let centres: Vec<u8> = (0..5)
            .map(|k| {
                texel(
                    &grid,
                    &slices,
                    v(-70.0, -70.0, grid.origin.z + 4.0 * k as f64),
                )
            })
            .collect();
        assert_eq!(centres, [0, 128, 0, 128, 0]);
        // A plane half a millimetre off its slice (farther than any rounding): three quarters
        // of slice 32, a quarter of slice 33.
        let roi = structure(vec![closed(square(64.5, -10.5, 10.5))]);
        let grid = roi_grid(&roi, &seed(), [1, 1, 1]);
        assert_eq!((grid.start[2], grid.dims[2]), (31, 4));
        let slices = raster(&roi, &grid);
        let at = |z: f64| texel(&grid, &slices, v(0.0, 0.0, z));
        assert_eq!([at(62.0), at(64.0), at(66.0), at(68.0)], [0, 191, 64, 0]);
    }

    #[test]
    fn gtv_spans_35_to_93() {
        // The seed's structures, through a DICOM file as the seed writes them.
        let bytes = encode_rtstruct(&phantom_rtstruct(), &RtStructContext::default()).unwrap();
        let geometry =
            StructureGeometry::build(&decode_rtstruct(&bytes).unwrap(), &axial_reference());
        let gtv = geometry.roi(2).unwrap();
        let grid = roi_grid(gtv, &seed(), [1, 1, 1]);
        assert_eq!(grid.attr(), "63x63x31@1,1,1");
        let crossings = z_crossings(&grid, &raster(gtv, &grid), 0.0, 0.0);
        assert_near(&crossings, &[35.0, 93.0], 0.1);
        // In blocks of two slices.
        let grid = roi_grid(gtv, &seed(), [1, 1, 2]);
        let crossings = z_crossings(&grid, &raster(gtv, &grid), 0.0, 0.0);
        assert_near(&crossings, &[35.0, 93.0], 0.5);
    }

    #[test]
    fn nothing_between_lacunaire_plates() {
        let roi = seed_roi(5);
        let grid = roi_grid(&roi, &seed(), [1, 1, 1]);
        assert_eq!(grid.attr(), "22x22x8@1,1,1");
        let slices = raster(&roi, &grid);
        for (k, slice) in slices.iter().enumerate() {
            let native = grid.start[2] + k;
            let full = slice.iter().filter(|&&c| c == 255).count();
            let empty = slice.iter().filter(|&&c| c == 0).count();
            let expected = if matches!(native, 50 | 55) {
                (400, 84)
            } else {
                (0, 484)
            };
            assert_eq!((full, empty), expected, "slice {native}");
        }
        let crossings = z_crossings(&grid, &slices, -70.0, -70.0);
        assert_eq!(crossings, [99.0, 101.0, 109.0, 111.0]);
    }

    #[test]
    fn roi_bounds_of_the_seed() {
        // Corps, GTV, Anneau, Isocentre (a point), Lacunaire, Trajet (a line), Autre repère.
        let bounds: Vec<Option<IndexBox>> = phantom_geometry()
            .rois
            .iter()
            .map(|roi| roi_bounds(roi, &seed()))
            .collect();
        let boxes = seed_boxes();
        assert_eq!(
            bounds,
            [boxes[0], boxes[1], boxes[2], None, boxes[3], None, None]
        );
        let plan = plan_masks(&seed(), &bounds, &[], MASK_BUDGET_TEXELS, 2048);
        assert_eq!(
            plan.grids_attr(),
            "223x223x64@1,1,1;63x63x31@1,1,1;42x42x8@1,1,1;22x22x8@1,1,1"
        );
        // Outside the CT: nothing to draw.
        let above = structure(vec![closed(square(300.0, -10.5, 10.5))]);
        assert_eq!(roi_bounds(&above, &seed()), None);
        let beside = structure(vec![closed(square(64.0, 140.5, 160.5))]);
        assert_eq!(roi_bounds(&beside, &seed()), None);
        // Across its edge: bounded to the CT.
        let edge = structure(vec![closed(square(126.0, 100.5, 200.5))]);
        assert_eq!(
            roi_bounds(&edge, &seed()),
            b([229, 229, 63], [255, 255, 63])
        );
    }

    #[test]
    fn oblique_planes_are_counted() {
        // A square tilted by `deg` about the x axis, through (0, 0, 64).
        let tilted = |deg: f64| {
            let (s, c) = deg.to_radians().sin_cos();
            let corners = [(-20.0, -20.0), (20.0, -20.0), (20.0, 20.0), (-20.0, 20.0)];
            closed(corners.map(|(x, y)| v(x, y * c, 64.0 + y * s)).to_vec())
        };
        let grid = MaskGrid::new(
            &seed(),
            &IndexBox {
                lo: [100, 100, 15],
                hi: [156, 156, 45],
            },
            [1, 1, 1],
        );
        let roi = structure(vec![tilted(10.0)]);
        assert_eq!(roi.planes.len(), 1);
        assert_eq!(RoiRaster::new(&roi, &grid).oblique_planes(), 1);
        assert!(raster(&roi, &grid).iter().flatten().all(|&c| c == 0));
        assert_eq!(roi_bounds(&roi, &seed()), None);
        // With a plane parallel to the slices: that one drawn, the other counted.
        let roi = structure(vec![tilted(10.0), closed(square(40.0, -10.5, 10.5))]);
        assert_eq!(RoiRaster::new(&roi, &grid).oblique_planes(), 1);
        assert_eq!(roi_bounds(&roi, &seed()), b([118, 118, 20], [138, 138, 20]));
        let full = raster(&roi, &grid)
            .iter()
            .flatten()
            .filter(|&&c| c == 255)
            .count();
        assert_eq!(full, 21 * 21);
        // Within `SAME_NORMAL_DEG` of the slices: parallel.
        let roi = structure(vec![tilted(0.3)]);
        assert!(roi.planes[0].normal.z < 1.0);
        assert_eq!(RoiRaster::new(&roi, &grid).oblique_planes(), 0);
        assert!(roi_bounds(&roi, &seed()).is_some());
    }

    #[test]
    fn descending_stack_keeps_the_gtv() {
        let down = native_grid(&seed_stack((0..64).rev().map(|k| 2.0 * k as f64)), 0..64).unwrap();
        // The series' normal given either way.
        for normal in [v(0.0, 0.0, 1.0), v(0.0, 0.0, -1.0)] {
            let reference = GeometryReference {
                normal: Some(normal),
                ..axial_reference()
            };
            let geometry = StructureGeometry::build(&phantom_rtstruct(), &reference);
            let gtv = geometry.roi(2).unwrap();
            // Slices 18–46 counted from the top.
            assert_eq!(roi_bounds(gtv, &down), b([98, 98, 17], [158, 158, 45]));
            for (f, tolerance) in [(1, 0.1), (2, 0.5)] {
                let grid = roi_grid(gtv, &down, [1, 1, f]);
                let crossings = z_crossings(&grid, &raster(gtv, &grid), 0.0, 0.0);
                assert_near(&crossings, &[35.0, 93.0], tolerance);
            }
            // Neither mirrored along the slices nor across them (the GTV is symmetric).
            let ring = geometry.roi(3).unwrap();
            let grid = roi_grid(ring, &down, [1, 1, 1]);
            let slices = raster(ring, &grid);
            assert_eq!(z_crossings(&grid, &slices, 45.0, 45.0), [19.0, 31.0]);
            assert_eq!(texel(&grid, &slices, v(45.0, 60.0, 24.0)), 255);
            let sparse = geometry.roi(5).unwrap();
            let grid = roi_grid(sparse, &down, [1, 1, 1]);
            let crossings = z_crossings(&grid, &raster(sparse, &grid), -70.0, -70.0);
            assert_eq!(crossings, [99.0, 101.0, 109.0, 111.0]);
        }
    }

    #[test]
    fn planes_off_by_rounding_leave_no_gap() {
        // A cylinder on slices 20–40 whose planes are 0.04 mm off their slices: all the same
        // way, then alternately.
        let shifts: [fn(usize) -> f64; 2] = [|_| 0.04, |k| if k % 2 == 0 { 0.04 } else { -0.04 }];
        for shift in shifts {
            let contours = (20..=40)
                .map(|k| closed(polygon(32, 20.0, 2.0 * k as f64 + shift(k))))
                .collect();
            let roi = structure(contours);
            assert_eq!(roi.planes.len(), 21);
            let bounds = roi_bounds(&roi, &seed()).unwrap();
            assert_eq!((bounds.lo[2], bounds.hi[2]), (20, 40));
            let grid = roi_grid(&roi, &seed(), [1, 1, 1]);
            let slices = raster(&roi, &grid);
            for k in 0..grid.dims[2] {
                let native = grid.start[2] + k;
                let expected = if (20..=40).contains(&native) { 255 } else { 0 };
                let z = 2.0 * native as f64;
                assert_eq!(
                    texel(&grid, &slices, v(0.0, 0.0, z)),
                    expected,
                    "slice {native}"
                );
            }
            assert_eq!(z_crossings(&grid, &slices, 0.0, 0.0), [39.0, 81.0]);
        }
    }

    #[test]
    fn edge_blocks_average_their_present_voxels() {
        // 255 × 255 × 63 voxels in blocks of two: the last block of each axis holds one voxel.
        // A column from the voxel edge 228.5 (x = y = 100.5) beyond the CT, on every slice.
        let native = axial([255, 255, 63], [1.0, 1.0, 2.0]);
        let grid = MaskGrid::new(&native, &native.whole().unwrap(), [2, 2, 2]);
        assert_eq!(grid.dims, [128, 128, 32]);
        let roi = structure(
            (0..63)
                .map(|k| closed(square(2.0 * k as f64, 100.5, 200.5)))
                .collect(),
        );
        let slices = raster(&roi, &grid);
        // The same column painted in a labelmap.
        let mut map = Labelmap::new(255, 255, 63);
        for s in 0..63 {
            for r in 229..255 {
                for c in 229..255 {
                    map.set(c, r, s, 1);
                }
            }
        }
        for (k, slice) in slices.iter().enumerate() {
            let mut out = vec![0u8; 128 * 128 * 4];
            seg_coverage_slice(&map, None, &[(1, 0)], &grid, k, &mut out);
            for (t, &c) in slice.iter().enumerate() {
                let (i, j) = (t % 128, t / 128);
                // Blocks (228, 229) half covered, the next ones full, the last one (254) too.
                let side = |i: usize| match i {
                    114 => 0.5,
                    115.. => 1.0,
                    _ => 0.0,
                };
                let expected = (side(i) * side(j) * 255.0f64).round() as u8;
                assert_eq!(c, expected, "({i}, {j}, {k})");
                assert_eq!(out[t * 4], expected, "segment ({i}, {j}, {k})");
            }
        }
    }
}
