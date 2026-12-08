//! Refinement tools on one segment of a labelmap (BF-30, EF-30.5): islands
//! (keep the largest, remove those under a volume), holes (per slice or in
//! 3D), margin (grow or shrink by a distance in millimetres) and smoothing
//! (closing then opening). Connectivity is 6 (by faces) everywhere: 4 in a
//! slice.
//!
//! Every operation works on the box of the segment grown by its reach
//! ([`work_box`]) and nothing beyond: [`BoxLabels::crop`] copies the box's
//! labels, [`run`] computes the operation on them alone (on the main thread
//! or in a worker: every input and output is serialisable) and returns one
//! [`MultiSliceEdit`], applied to the labelmap then recorded in `History`
//! as one entry. [`apply`] does the whole on the main thread.
//!
//! What the active segment may take follows the painting rules
//! ([`MorphRules`], as `PaintContext`): background, and other segments only
//! when overwriting is allowed, never a locked or hidden one. Removing
//! voxels (islands, shrinking) gives them to the background.
//!
//! Distances are exact Euclidean distances between voxel centres in
//! millimetres, with the real steps of the grid (pixel spacing, slice
//! positions: [`GridSpacing`]), compared with the radius squared in `f64`
//! ([`squared_distances`]); outside the grid is neither segment nor
//! background (as `scipy.ndimage.distance_transform_edt`): a segment
//! touching the grid's border does not shrink from it.

use serde::{Deserialize, Serialize};

use crate::geometry::ImagePlane;

use super::compare::{Volume, voxel_volumes};
use super::history::MultiSliceEdit;
use super::metrics::slice_thicknesses;
use super::model::Labelmap;

/// Largest radius of a margin or a smoothing, in mm.
pub const MAX_RADIUS_MM: f64 = 50.0;

/// Steps of a labelmap's grid: pixel spacing, position of each slice along
/// the normal (increasing) and volume of one voxel of each slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridSpacing {
    /// Distance between adjacent columns (mm).
    pub col: f64,
    /// Distance between adjacent rows (mm).
    pub row: f64,
    /// Position of each slice along the normal (mm), strictly increasing.
    pub positions: Vec<f64>,
    /// Volume of one voxel of each slice (mm³): pixel area × slice
    /// thickness ([`voxel_volumes`]).
    pub volumes: Vec<f64>,
}

impl GridSpacing {
    /// A regular grid.
    pub fn uniform(col: f64, row: f64, slice: f64, slices: usize) -> GridSpacing {
        GridSpacing {
            col,
            row,
            positions: (0..slices).map(|k| k as f64 * slice).collect(),
            volumes: vec![col * row * slice; slices],
        }
    }

    /// The grid of a stack, from the plane of each slice: pixel spacing of
    /// the first plane, distances along the normal between neighbouring
    /// slices (a missing plane or a repeated position steps by the mean of
    /// the two slices' thicknesses), voxel volumes as `seg::compare`.
    /// Without geometry, 1 mm everywhere.
    pub fn from_planes(planes: &[Option<ImagePlane>]) -> GridSpacing {
        let first = planes.iter().flatten().next();
        let pick = |v: Option<f64>| v.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0);
        let thicknesses = slice_thicknesses(planes);
        let mut positions = Vec::with_capacity(planes.len());
        let mut z = 0.0;
        for k in 0..planes.len() {
            if k > 0 {
                let step = match (&planes[k - 1], &planes[k]) {
                    (Some(a), Some(b)) => (b.position - a.position).dot(a.normal()).abs(),
                    _ => 0.0,
                };
                z += if step.is_finite() && step > 0.0 {
                    step
                } else {
                    (thicknesses[k - 1] + thicknesses[k]) / 2.0
                };
            }
            positions.push(z);
        }
        GridSpacing {
            col: pick(first.map(|p| p.col_spacing)),
            row: pick(first.map(|p| p.row_spacing)),
            positions,
            volumes: voxel_volumes(planes),
        }
    }

    /// The steps of the box's slices.
    pub fn crop(&self, region: &VoxelBox) -> GridSpacing {
        let slices = region.start[2]..region.start[2] + region.size[2];
        GridSpacing {
            col: self.col,
            row: self.row,
            positions: self
                .positions
                .get(slices.clone())
                .unwrap_or_default()
                .to_vec(),
            volumes: self.volumes.get(slices).unwrap_or_default().to_vec(),
        }
    }

    /// Whether it describes `slices` slices with usable steps.
    fn fits(&self, slices: usize) -> bool {
        let step = |v: f64| v.is_finite() && v > 0.0;
        step(self.col)
            && step(self.row)
            && self.positions.len() == slices
            && self.volumes.len() == slices
            && self.positions.iter().all(|p| p.is_finite())
            && self.positions.windows(2).all(|w| w[1] > w[0])
            && self.volumes.iter().all(|v| v.is_finite() && *v >= 0.0)
    }
}

/// A box of voxels of a labelmap's grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoxelBox {
    /// Columns, rows and slices of the labelmap.
    pub grid: [usize; 3],
    /// First column, row and slice of the box.
    pub start: [usize; 3],
    /// Columns, rows and slices of the box.
    pub size: [usize; 3],
}

impl VoxelBox {
    /// Number of voxels.
    pub fn len(&self) -> usize {
        self.size.iter().product()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether it lies inside its grid.
    fn inside(&self) -> bool {
        (0..3).all(|a| self.start[a] + self.size[a] <= self.grid[a])
    }
}

/// The labels of a box, row-major, slice after slice: what a worker needs
/// of the labelmap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxLabels {
    pub region: VoxelBox,
    pub labels: Vec<u8>,
}

impl BoxLabels {
    /// Copies the labels of `region` (which must lie in `map`).
    pub fn crop(map: &Labelmap, region: VoxelBox) -> BoxLabels {
        let [c0, r0, k0] = region.start;
        let [cols, rows, slices] = region.size;
        let mut labels = Vec::with_capacity(region.len());
        for k in k0..k0 + slices {
            let data = map.slice(k);
            for r in r0..r0 + rows {
                let at = r * map.cols + c0;
                labels.extend_from_slice(&data[at..at + cols]);
            }
        }
        BoxLabels { region, labels }
    }
}

/// What the active segment may do to the other labels (the painting rules
/// of `PaintContext`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MorphRules {
    pub active: u8,
    /// Labels never taken: locked or hidden segments (one bit a label).
    protected: [u64; 4],
    /// Whether other (unprotected) segments may be taken, not only the
    /// background.
    pub overwrite: bool,
}

impl MorphRules {
    /// `locked`: the protection flags of `PaintContext` (locked or hidden
    /// segments, by label).
    pub fn new(active: u8, locked: &[bool; 256], overwrite: bool) -> MorphRules {
        let mut protected = [0u64; 4];
        for (label, _) in locked.iter().enumerate().filter(|(_, l)| **l) {
            protected[label / 64] |= 1 << (label % 64);
        }
        MorphRules {
            active,
            protected,
            overwrite,
        }
    }

    fn is_protected(&self, label: u8) -> bool {
        let label = usize::from(label);
        self.protected[label / 64] & (1 << (label % 64)) != 0
    }

    /// Whether the active segment may take a voxel of `label`.
    pub fn takes(&self, label: u8) -> bool {
        label != self.active && !self.is_protected(label) && (label == 0 || self.overwrite)
    }

    /// Whether a voxel of `label` may be in the active segment after the
    /// operation (it is, or it may be taken).
    fn allows(&self, label: u8) -> bool {
        label == self.active || self.takes(label)
    }
}

/// Holes filled per slice or in the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HoleMode {
    /// Regions enclosed in their slice, not touching the slice's border
    /// (4-connected).
    PerSlice,
    /// Closed cavities of the volume, not touching the box's border
    /// (6-connected).
    Volume,
}

/// A refinement of the active segment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MorphOp {
    /// Keeps the 6-connected component of largest volume (the first in
    /// scan order on a tie).
    KeepLargestIsland,
    /// Removes the components of less than `mm3` (all of them if all are).
    RemoveIslandsUnder { mm3: f64 },
    /// Fills the regions of other labels the segment encloses, where it
    /// may take them.
    FillHoles(HoleMode),
    /// Takes every voxel within `mm` of the segment it may take.
    Grow { mm: f64 },
    /// Removes every voxel of the segment within `mm` of a voxel outside
    /// it.
    Shrink { mm: f64 },
    /// Closing then opening of radius `mm` of the bare segment (grow,
    /// shrink, shrink, grow, as if nothing else were there); then the
    /// segment takes only what it may, and loses what the opening removed.
    Smooth { mm: f64 },
}

impl MorphOp {
    /// How far (mm) beyond the segment it may read or write.
    pub fn reach(&self) -> f64 {
        match *self {
            MorphOp::Grow { mm } | MorphOp::Shrink { mm } => mm,
            // Every site the shrinks need lies within the box grown by r
            // and one voxel; the result within r of the segment.
            MorphOp::Smooth { mm } => mm,
            _ => 0.0,
        }
    }

    fn check(&self) -> Result<(), MorphError> {
        match *self {
            MorphOp::Grow { mm } | MorphOp::Shrink { mm } | MorphOp::Smooth { mm }
                if !(mm.is_finite() && mm > 0.0 && mm <= MAX_RADIUS_MM) =>
            {
                Err(MorphError::Radius)
            }
            MorphOp::RemoveIslandsUnder { mm3 } if !(mm3.is_finite() && mm3 >= 0.0) => {
                Err(MorphError::Volume)
            }
            _ => Ok(()),
        }
    }
}

/// Why an operation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphError {
    /// The active label is the background.
    Background,
    /// The active segment is locked or hidden.
    Protected,
    /// A radius not in `(0, MAX_RADIUS_MM]`.
    Radius,
    /// A negative or non-finite volume.
    Volume,
    /// Steps that do not fit the grid (count, non-positive or unordered).
    Spacing,
    /// A box outside its grid, or labels that do not fill it.
    Box,
}

/// What an operation did.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct MorphSummary {
    /// Voxels the segment took.
    pub added: Volume,
    /// Voxels the segment lost.
    pub removed: Volume,
    /// Islands removed, or holes filled (0 for a margin or a smoothing).
    pub regions: usize,
}

/// The result of an operation: one edit and what it did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MorphOutcome {
    pub edit: MultiSliceEdit,
    pub summary: MorphSummary,
}

impl MorphOutcome {
    fn nothing(grid: [usize; 3]) -> MorphOutcome {
        MorphOutcome {
            edit: MultiSliceEdit::new(grid[0], grid[1], grid[2]),
            summary: MorphSummary::default(),
        }
    }
}

/// The smallest box holding every voxel of `label` (never for 0).
pub fn segment_bounds(map: &Labelmap, label: u8) -> Option<VoxelBox> {
    if label == 0 {
        return None;
    }
    let (cols, rows) = (map.cols, map.rows);
    let mut lo = [usize::MAX; 3];
    let mut hi = [0usize; 3];
    for k in (0..map.slices).filter(|&k| map.is_allocated(k)) {
        let data = map.slice(k);
        if !data.contains(&label) {
            continue;
        }
        for r in 0..rows {
            let row = &data[r * cols..(r + 1) * cols];
            if !row.contains(&label) {
                continue;
            }
            let first = row.iter().position(|&v| v == label).unwrap_or(0);
            let last = row.iter().rposition(|&v| v == label).unwrap_or(0);
            for (axis, (a, b)) in [(first, last), (r, r), (k, k)].into_iter().enumerate() {
                lo[axis] = lo[axis].min(a);
                hi[axis] = hi[axis].max(b);
            }
        }
    }
    (lo[0] != usize::MAX).then(|| VoxelBox {
        grid: [map.cols, map.rows, map.slices],
        start: lo,
        size: [hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1],
    })
}

/// Voxels of a step `step` within `reach` (squared comparison, as the
/// distances), plus one.
fn margin_voxels(step: f64, reach: f64) -> usize {
    if reach <= 0.0 {
        return 0;
    }
    let reach2 = reach * reach;
    let mut n = (reach / step).floor() as usize;
    while ((n + 1) as f64 * step).powi(2) <= reach2 {
        n += 1;
    }
    n + 1
}

/// The box an operation works on: the segment's box grown by the
/// operation's reach (and one voxel), clipped to the grid; `None` when the
/// segment is empty.
pub fn work_box(
    map: &Labelmap,
    active: u8,
    op: &MorphOp,
    spacing: &GridSpacing,
) -> Option<VoxelBox> {
    let mut region = segment_bounds(map, active)?;
    let reach = op.reach();
    for (axis, step) in [(0, spacing.col), (1, spacing.row)] {
        let n = margin_voxels(step, reach);
        let start = region.start[axis].saturating_sub(n);
        let end = (region.start[axis] + region.size[axis] + n).min(region.grid[axis]);
        region.start[axis] = start;
        region.size[axis] = end - start;
    }
    if reach > 0.0 && spacing.positions.len() == map.slices {
        let pos = &spacing.positions;
        let reach2 = reach * reach;
        let within = |a: usize, b: usize| (pos[a] - pos[b]).powi(2) <= reach2;
        let (first, last) = (region.start[2], region.start[2] + region.size[2] - 1);
        let mut start = first;
        while start > 0 && within(start - 1, first) {
            start -= 1;
        }
        let mut end = last;
        while end + 1 < map.slices && within(end + 1, last) {
            end += 1;
        }
        let start = start.saturating_sub(1);
        let end = (end + 1).min(map.slices - 1);
        region.start[2] = start;
        region.size[2] = end - start + 1;
    }
    Some(region)
}

/// Runs `op` on the labels of a box. `spacing` gives the steps of the
/// box's slices ([`GridSpacing::crop`]). The edit is in the coordinates of
/// the whole labelmap; nothing is written.
pub fn run(
    input: &BoxLabels,
    spacing: &GridSpacing,
    rules: &MorphRules,
    op: &MorphOp,
) -> Result<MorphOutcome, MorphError> {
    check(rules, op)?;
    let region = input.region;
    if !region.inside() || input.labels.len() != region.len() {
        return Err(MorphError::Box);
    }
    if !spacing.fits(region.size[2]) {
        return Err(MorphError::Spacing);
    }
    let size = region.size;
    let labels = &input.labels;
    let mut mask: Vec<bool> = labels.iter().map(|&l| l == rules.active).collect();
    let mut regions = 0;
    match *op {
        MorphOp::KeepLargestIsland | MorphOp::RemoveIslandsUnder { .. } => {
            regions = islands(&mut mask, size, &spacing.volumes, op);
        }
        MorphOp::FillHoles(mode) => {
            regions = holes(&mut mask, labels, rules, size, mode);
        }
        MorphOp::Grow { mm } | MorphOp::Shrink { mm } | MorphOp::Smooth { mm } => {
            // (grow, restricted to what the rules allow); `diff` applies
            // the rules to what the smoothing adds, once, at the end.
            let steps: &[(bool, bool)] = match op {
                MorphOp::Grow { .. } => &[(true, true)],
                MorphOp::Shrink { .. } => &[(false, true)],
                _ => &[(true, false), (false, false), (false, false), (true, false)],
            };
            let mut distances = vec![0.0; mask.len()];
            for &(grow, restricted) in steps {
                margin(
                    &mut mask,
                    labels,
                    rules,
                    size,
                    spacing,
                    mm,
                    grow,
                    restricted,
                    &mut distances,
                );
            }
        }
    }
    let (edit, added, removed) = diff(input, &mask, rules, spacing);
    Ok(MorphOutcome {
        edit,
        summary: MorphSummary {
            added,
            removed,
            regions,
        },
    })
}

/// The edit turning the box's labels into `mask` for the active segment:
/// voxels entering it take its label, voxels leaving it become background.
fn diff(
    input: &BoxLabels,
    mask: &[bool],
    rules: &MorphRules,
    spacing: &GridSpacing,
) -> (MultiSliceEdit, Volume, Volume) {
    let region = input.region;
    let [grid_cols, grid_rows, grid_slices] = region.grid;
    let [c0, r0, k0] = region.start;
    let [cols, rows, slices] = region.size;
    let mut edit = MultiSliceEdit::new(grid_cols, grid_rows, grid_slices);
    let (mut added, mut removed) = (Volume::default(), Volume::default());
    let mut changes: Vec<(u32, u8, u8)> = Vec::new();
    for k in 0..slices {
        changes.clear();
        for r in 0..rows {
            let at = (k * rows + r) * cols;
            for c in 0..cols {
                let before = input.labels[at + c];
                let inside = mask[at + c];
                let after = match (inside, before == rules.active) {
                    (true, false) if rules.takes(before) => rules.active,
                    (false, true) => 0,
                    _ => before,
                };
                if after != before {
                    changes.push((((r0 + r) * grid_cols + c0 + c) as u32, before, after));
                }
            }
        }
        let voxel = spacing.volumes[k];
        for &(_, before, _) in &changes {
            if before == rules.active {
                removed.voxels += 1;
                removed.mm3 += voxel;
            } else {
                added.voxels += 1;
                added.mm3 += voxel;
            }
        }
        edit.push_slice(k0 + k, &changes);
    }
    (edit, added, removed)
}

/// The 6-connected neighbours of voxel `i` in a box of `size`.
fn neighbours(i: usize, size: [usize; 3]) -> impl Iterator<Item = usize> {
    let [cols, rows, slices] = size;
    let plane = cols * rows;
    let (c, r, k) = (i % cols, i / cols % rows, i / plane);
    [
        (c > 0).then(|| i - 1),
        (c + 1 < cols).then(|| i + 1),
        (r > 0).then(|| i - cols),
        (r + 1 < rows).then(|| i + cols),
        (k > 0).then(|| i - plane),
        (k + 1 < slices).then(|| i + plane),
    ]
    .into_iter()
    .flatten()
}

/// Removes the islands `op` names from `mask`; returns how many.
fn islands(mask: &mut [bool], size: [usize; 3], volumes: &[f64], op: &MorphOp) -> usize {
    let plane = size[0] * size[1];
    // Component of each voxel, from 1 (0: none).
    let mut component = vec![0u32; mask.len()];
    let mut component_volumes: Vec<f64> = Vec::new();
    let mut stack = Vec::new();
    for start in 0..mask.len() {
        if !mask[start] || component[start] != 0 {
            continue;
        }
        let id = component_volumes.len() as u32 + 1;
        let mut volume = 0.0;
        component[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            volume += volumes[i / plane];
            for j in neighbours(i, size) {
                if mask[j] && component[j] == 0 {
                    component[j] = id;
                    stack.push(j);
                }
            }
        }
        component_volumes.push(volume);
    }
    let removed: Vec<bool> = match *op {
        MorphOp::KeepLargestIsland => {
            let mut largest = 0;
            for (n, v) in component_volumes.iter().enumerate() {
                if *v > component_volumes[largest] {
                    largest = n;
                }
            }
            (0..component_volumes.len()).map(|n| n != largest).collect()
        }
        MorphOp::RemoveIslandsUnder { mm3 } => component_volumes.iter().map(|v| *v < mm3).collect(),
        _ => return 0,
    };
    for (m, &id) in mask.iter_mut().zip(&component) {
        if id != 0 && removed[id as usize - 1] {
            *m = false;
        }
    }
    removed.iter().filter(|r| **r).count()
}

/// Fills the holes of `mask` (regions outside it that do not reach the
/// border of the slice, or of the box) where the active segment may take
/// them; returns how many holes took at least one voxel.
fn holes(
    mask: &mut [bool],
    labels: &[u8],
    rules: &MorphRules,
    size: [usize; 3],
    mode: HoleMode,
) -> usize {
    match mode {
        HoleMode::Volume => fill_enclosed(mask, labels, rules, size, true),
        HoleMode::PerSlice => {
            let plane = size[0] * size[1];
            let slice_size = [size[0], size[1], 1];
            (0..size[2])
                .map(|k| {
                    let at = k * plane..(k + 1) * plane;
                    fill_enclosed(&mut mask[at.clone()], &labels[at], rules, slice_size, false)
                })
                .sum()
        }
    }
}

/// Fills the regions outside `mask` that do not touch the border of the
/// box `size` (its first and last slices too when `volume`), 6-connected;
/// returns how many took a voxel.
fn fill_enclosed(
    mask: &mut [bool],
    labels: &[u8],
    rules: &MorphRules,
    size: [usize; 3],
    volume: bool,
) -> usize {
    let [cols, rows, slices] = size;
    let on_border = |i: usize| {
        let (c, r, k) = (i % cols, i / cols % rows, i / (cols * rows));
        c == 0
            || r == 0
            || c + 1 == cols
            || r + 1 == rows
            || (volume && (k == 0 || k + 1 == slices))
    };
    // Reached from the border, or already part of a hole.
    let mut seen = vec![false; mask.len()];
    let mut stack: Vec<usize> = (0..mask.len())
        .filter(|&i| !mask[i] && on_border(i))
        .collect();
    for &i in &stack {
        seen[i] = true;
    }
    flood(mask, &mut seen, size, &mut stack, |_| {});
    let mut filled = 0;
    let mut hole = Vec::new();
    for start in 0..mask.len() {
        if mask[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        hole.clear();
        flood(mask, &mut seen, size, &mut stack, |i| hole.push(i));
        let mut took = false;
        for &i in &hole {
            if rules.takes(labels[i]) {
                mask[i] = true;
                took = true;
            }
        }
        filled += usize::from(took);
    }
    filled
}

/// Visits every voxel outside `mask` 6-connected to those on `stack`
/// (already `seen`), marking them `seen`.
fn flood(
    mask: &[bool],
    seen: &mut [bool],
    size: [usize; 3],
    stack: &mut Vec<usize>,
    mut visit: impl FnMut(usize),
) {
    while let Some(i) = stack.pop() {
        visit(i);
        for j in neighbours(i, size) {
            if !mask[j] && !seen[j] {
                seen[j] = true;
                stack.push(j);
            }
        }
    }
}

/// Grows `mask` by `mm` (voxels within `mm` of it, where the active
/// segment may be when `restricted`, anywhere otherwise) or shrinks it
/// (removes its voxels within `mm` of a voxel outside it, in the box).
#[allow(clippy::too_many_arguments)]
fn margin(
    mask: &mut [bool],
    labels: &[u8],
    rules: &MorphRules,
    size: [usize; 3],
    spacing: &GridSpacing,
    mm: f64,
    grow: bool,
    restricted: bool,
    distances: &mut [f64],
) {
    let cap = mm * mm;
    distances_into(distances, |i| mask[i] == grow, size, spacing, cap);
    for ((m, &d), &label) in mask.iter_mut().zip(distances.iter()).zip(labels) {
        if d <= cap {
            if grow {
                if !*m && (!restricted || rules.allows(label)) {
                    *m = true;
                }
            } else {
                *m = false;
            }
        }
    }
}

fn check(rules: &MorphRules, op: &MorphOp) -> Result<(), MorphError> {
    if rules.active == 0 {
        return Err(MorphError::Background);
    }
    if rules.is_protected(rules.active) {
        return Err(MorphError::Protected);
    }
    op.check()
}

/// Runs `op` on the active segment of `map` (its box only) and applies the
/// edit, returned to be recorded in `History`. `spacing` describes the
/// whole grid. An empty segment changes nothing.
pub fn apply(
    map: &mut Labelmap,
    spacing: &GridSpacing,
    rules: &MorphRules,
    op: &MorphOp,
) -> Result<MorphOutcome, MorphError> {
    check(rules, op)?;
    if !spacing.fits(map.slices) {
        return Err(MorphError::Spacing);
    }
    let Some(region) = work_box(map, rules.active, op, spacing) else {
        return Ok(MorphOutcome::nothing([map.cols, map.rows, map.slices]));
    };
    let input = BoxLabels::crop(map, region);
    let outcome = run(&input, &spacing.crop(&region), rules, op)?;
    outcome.edit.apply(map);
    Ok(outcome)
}

/// Squared Euclidean distance (mm²) from each voxel of a box of `size`
/// (columns, rows, slices) to the nearest site, with the steps of
/// `spacing`: exact (the minimum over the sites of
/// `((Δz)² + (Δcol × col)²) + (Δrow × row)²`, summed in that order) where
/// it is at most `cap`, `INFINITY` elsewhere and without any site. Exact
/// separable transform: nearest site along each slice column, then
/// windows of the reachable neighbours (or the lower envelope of
/// Felzenszwalb–Huttenlocher for long windows) along columns then rows.
pub fn squared_distances(
    sites: &[bool],
    size: [usize; 3],
    spacing: &GridSpacing,
    cap: f64,
) -> Vec<f64> {
    let mut out = vec![0.0; size.iter().product()];
    if sites.len() == out.len() && spacing.fits(size[2]) {
        distances_into(&mut out, |i| sites[i], size, spacing, cap);
    } else {
        out.fill(f64::INFINITY);
    }
    out
}

/// Longest window (in voxels) of a separable pass; longer ones take the
/// lower envelope.
const MAX_WINDOW: usize = 16;

/// Largest `n` with `(n × step)² ≤ cap` (`usize::MAX` for an infinite
/// cap), at most `len`.
fn window(step: f64, cap: f64, len: usize) -> usize {
    if !cap.is_finite() {
        return len;
    }
    let mut n = (cap.sqrt() / step).floor().max(0.0) as usize;
    while (n as f64 * step).powi(2) > cap && n > 0 {
        n -= 1;
    }
    while ((n + 1) as f64 * step).powi(2) <= cap && n < len {
        n += 1;
    }
    n.min(len)
}

/// [`squared_distances`] into `g` (one value a voxel of the box).
fn distances_into(
    g: &mut [f64],
    is_site: impl Fn(usize) -> bool,
    size: [usize; 3],
    spacing: &GridSpacing,
    cap: f64,
) {
    let [cols, rows, slices] = size;
    let plane = cols * rows;
    if g.is_empty() {
        return;
    }
    let keep = |v: f64| if v <= cap { v } else { f64::INFINITY };
    // Along the slice normal: the nearest site of each column of voxels,
    // forwards then backwards (positions increase, so the nearest one
    // either way is the closest).
    let pos = &spacing.positions;
    let mut near = vec![f64::NAN; plane];
    for k in 0..slices {
        let p = pos[k];
        let line = &mut g[k * plane..(k + 1) * plane];
        for (i, (v, n)) in line.iter_mut().zip(near.iter_mut()).enumerate() {
            if is_site(k * plane + i) {
                *n = p;
                *v = 0.0;
            } else {
                let d = p - *n;
                *v = keep(d * d);
            }
        }
    }
    near.fill(f64::NAN);
    for k in (0..slices).rev() {
        let p = pos[k];
        let line = &mut g[k * plane..(k + 1) * plane];
        for (i, (v, n)) in line.iter_mut().zip(near.iter_mut()).enumerate() {
            if is_site(k * plane + i) {
                *n = p;
            } else {
                let d = *n - p;
                let d = d * d;
                if d < *v && d <= cap {
                    *v = d;
                }
            }
        }
    }
    drop(near);
    let mut envelope = Envelope::default();
    // Along columns (x), within each row.
    let w = window(spacing.col, cap, cols - 1);
    if w <= MAX_WINDOW {
        let mut source = vec![0.0; cols];
        for line in g.chunks_exact_mut(cols) {
            if line.iter().all(|v| *v == f64::INFINITY) {
                continue;
            }
            source.copy_from_slice(line);
            for d in 1..=w {
                let off = (d as f64 * spacing.col).powi(2);
                lower_shifted(&mut line[d..], &source[..cols - d], off);
                lower_shifted(&mut line[..cols - d], &source[d..], off);
            }
            line.iter_mut().for_each(|v| *v = keep(*v));
        }
    } else {
        for start in (0..g.len()).step_by(cols) {
            envelope.line(g, start, 1, cols, spacing.col, cap);
        }
    }
    // Along rows (y), within each slice: whole rows at once.
    let w = window(spacing.row, cap, rows - 1);
    if w <= MAX_WINDOW {
        let mut source = vec![0.0; plane];
        for slice in g.chunks_exact_mut(plane) {
            if slice.iter().all(|v| *v == f64::INFINITY) {
                continue;
            }
            source.copy_from_slice(slice);
            for d in 1..=w {
                let off = (d as f64 * spacing.row).powi(2);
                lower_shifted(&mut slice[d * cols..], &source[..plane - d * cols], off);
                lower_shifted(&mut slice[..plane - d * cols], &source[d * cols..], off);
            }
            slice.iter_mut().for_each(|v| *v = keep(*v));
        }
    } else {
        for k in 0..slices {
            for c in 0..cols {
                envelope.line(g, k * plane + c, cols, rows, spacing.row, cap);
            }
        }
    }
}

/// `out[i] = min(out[i], source[i] + off)`.
fn lower_shifted(out: &mut [f64], source: &[f64], off: f64) {
    for (o, &s) in out.iter_mut().zip(source) {
        let v = s + off;
        *o = if v < *o { v } else { *o };
    }
}

/// Buffers of the lower envelope of parabolas (Felzenszwalb–Huttenlocher)
/// along one line.
#[derive(Default)]
struct Envelope {
    f: Vec<f64>,
    /// Index of each parabola of the envelope.
    v: Vec<usize>,
    /// Where each parabola starts being the lowest (mm).
    z: Vec<f64>,
}

impl Envelope {
    /// Replaces the `len` values of `g` from `start` by `stride` with
    /// `min_q g[q] + ((i − q) × step)²`, capped as [`squared_distances`].
    fn line(
        &mut self,
        g: &mut [f64],
        start: usize,
        stride: usize,
        len: usize,
        step: f64,
        cap: f64,
    ) {
        self.f.clear();
        self.f.extend((0..len).map(|i| g[start + i * stride]));
        let f = &self.f;
        if f.iter().all(|v| *v == f64::INFINITY) {
            return;
        }
        self.v.clear();
        self.z.clear();
        let at = |q: usize| q as f64 * step;
        for q in (0..len).filter(|&q| f[q].is_finite()) {
            let (fq, xq) = (f[q], at(q));
            loop {
                let Some(&p) = self.v.last() else {
                    self.v.push(q);
                    self.z.push(f64::NEG_INFINITY);
                    break;
                };
                let xp = at(p);
                let s = ((fq + xq * xq) - (f[p] + xp * xp)) / (2.0 * (xq - xp));
                if s <= *self.z.last().unwrap_or(&f64::NEG_INFINITY) && self.v.len() > 1 {
                    self.v.pop();
                    self.z.pop();
                    continue;
                }
                self.v.push(q);
                self.z.push(s);
                break;
            }
        }
        let value = |q: usize, i: usize| {
            let d = (i.abs_diff(q)) as f64 * step;
            f[q] + d * d
        };
        let mut j = 0;
        for i in 0..len {
            let x = at(i);
            while j + 1 < self.v.len() && self.z[j + 1] < x {
                j += 1;
            }
            // The neighbours of the chosen parabola too: a boundary
            // rounded off by one ulp never costs exactness.
            let mut best = value(self.v[j], i);
            if j > 0 {
                best = best.min(value(self.v[j - 1], i));
            }
            if j + 1 < self.v.len() {
                best = best.min(value(self.v[j + 1], i));
            }
            g[start + i * stride] = if best <= cap { best } else { f64::INFINITY };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ops::Range;

    use super::*;
    use crate::seg::history::History;

    type Voxel = (usize, usize, usize);

    const INF: f64 = f64::INFINITY;

    fn open(active: u8) -> MorphRules {
        MorphRules::new(active, &[false; 256], true)
    }

    fn fill(
        map: &mut Labelmap,
        cols: Range<usize>,
        rows: Range<usize>,
        slices: Range<usize>,
        label: u8,
    ) {
        for k in slices {
            for r in rows.clone() {
                for c in cols.clone() {
                    map.set(c, r, k, label);
                }
            }
        }
    }

    fn block(cols: Range<usize>, rows: Range<usize>, slices: Range<usize>) -> BTreeSet<Voxel> {
        let mut set = BTreeSet::new();
        for k in slices {
            for r in rows.clone() {
                for c in cols.clone() {
                    set.insert((c, r, k));
                }
            }
        }
        set
    }

    fn voxels(map: &Labelmap, label: u8) -> BTreeSet<Voxel> {
        let mut set = BTreeSet::new();
        for k in 0..map.slices {
            for r in 0..map.rows {
                for c in 0..map.cols {
                    if map.get(c, r, k) == label {
                        set.insert((c, r, k));
                    }
                }
            }
        }
        set
    }

    fn run_on(
        map: &mut Labelmap,
        spacing: &GridSpacing,
        rules: &MorphRules,
        op: MorphOp,
    ) -> MorphSummary {
        apply(map, spacing, rules, &op).unwrap().summary
    }

    /// A fixed-seed linear congruential generator (Knuth's MMIX constants).
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.next() % 100 < percent
        }
    }

    fn coords(i: usize, size: [usize; 3]) -> Voxel {
        (i % size[0], i / size[0] % size[1], i / (size[0] * size[1]))
    }

    /// Smallest `((Δz)² + (Δcol × col)²) + (Δrow × row)²` over the sites.
    fn brute_distance(v: Voxel, sites: &[Voxel], spacing: &GridSpacing) -> f64 {
        sites
            .iter()
            .map(|s| {
                let dz = spacing.positions[v.2] - spacing.positions[s.2];
                let dx = (v.0 as f64 - s.0 as f64) * spacing.col;
                let dy = (v.1 as f64 - s.1 as f64) * spacing.row;
                dz * dz + dx * dx + dy * dy
            })
            .fold(INF, f64::min)
    }

    /// Grows (sites: the mask, takes what `allowed` lets) or shrinks
    /// (sites: outside the mask) by brute force over a whole grid.
    fn brute_margin(
        mask: &[bool],
        size: [usize; 3],
        spacing: &GridSpacing,
        mm: f64,
        grow: bool,
        allowed: &[bool],
    ) -> Vec<bool> {
        let sites: Vec<Voxel> = (0..mask.len())
            .filter(|&i| mask[i] == grow)
            .map(|i| coords(i, size))
            .collect();
        (0..mask.len())
            .map(|i| {
                let near = brute_distance(coords(i, size), &sites, spacing) <= mm * mm;
                if grow {
                    mask[i] || (allowed[i] && near)
                } else {
                    mask[i] && !near
                }
            })
            .collect()
    }

    fn mask_of(map: &Labelmap, label: u8) -> Vec<bool> {
        let mut mask = Vec::new();
        for k in 0..map.slices {
            mask.extend(map.slice(k).iter().map(|&v| v == label));
        }
        mask
    }

    fn set_of(mask: &[bool], size: [usize; 3]) -> BTreeSet<Voxel> {
        (0..mask.len())
            .filter(|&i| mask[i])
            .map(|i| coords(i, size))
            .collect()
    }

    fn size_of(map: &Labelmap) -> [usize; 3] {
        [map.cols, map.rows, map.slices]
    }

    // Islands.

    fn plane(x: f64, z: f64) -> Option<ImagePlane> {
        use crate::geometry::Vec3;
        Some(ImagePlane {
            position: Vec3::new(x, 0.0, z),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 0.5,
            col_spacing: 0.8,
            slice_thickness: None,
        })
    }

    #[test]
    fn grid_spacing_from_planes() {
        // Positions along the normal, not between the origins.
        let spacing =
            GridSpacing::from_planes(&[plane(0.0, 0.0), plane(3.0, 2.5), plane(6.0, 5.0)]);
        assert_eq!((spacing.col, spacing.row), (0.8, 0.5));
        assert_eq!(spacing.positions, vec![0.0, 2.5, 5.0]);
        assert_eq!(spacing.volumes, vec![0.8 * 0.5 * 2.5; 3]);
        assert!(spacing.fits(3));

        // A repeated position and a missing plane step by the mean of the
        // thicknesses (2, 1 and 1 mm: no usable neighbour gives 1 mm).
        let spacing =
            GridSpacing::from_planes(&[plane(0.0, 0.0), plane(0.0, 2.0), plane(0.0, 2.0), None]);
        assert_eq!(spacing.positions, vec![0.0, 2.0, 3.5, 4.5]);
        assert_eq!(spacing.volumes, vec![0.8, 0.8, 0.4, 1.0]);
        assert!(spacing.fits(4));

        // No geometry at all: 1 mm everywhere.
        let spacing = GridSpacing::from_planes(&[None, None]);
        assert_eq!(
            (spacing.col, spacing.row, spacing.positions.clone()),
            (1.0, 1.0, vec![0.0, 1.0])
        );
    }

    #[test]
    fn keeps_the_largest_island() {
        let mut map = Labelmap::new(12, 12, 6);
        fill(&mut map, 0..3, 0..3, 0..2, 1);
        fill(&mut map, 6..8, 6..8, 3..4, 1);
        fill(&mut map, 10..11, 0..1, 5..6, 1);
        fill(&mut map, 4..5, 4..5, 0..1, 2);
        let spacing = GridSpacing::uniform(1.0, 1.0, 2.0, 6);
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::KeepLargestIsland);
        assert_eq!(voxels(&map, 1), block(0..3, 0..3, 0..2));
        assert_eq!((s.regions, s.removed.voxels, s.added.voxels), (2, 5, 0));
        assert_eq!(s.removed.mm3, 10.0);
        assert_eq!(
            voxels(&map, 2),
            block(4..5, 4..5, 0..1),
            "other segments untouched"
        );

        // By volume, not by voxels: a slice three times as thick weighs more.
        let mut map = Labelmap::new(8, 8, 4);
        fill(&mut map, 0..3, 0..2, 0..1, 1);
        fill(&mut map, 5..7, 5..7, 3..4, 1);
        let spacing = GridSpacing {
            col: 1.0,
            row: 1.0,
            positions: vec![0.0, 1.0, 2.0, 5.0],
            volumes: vec![1.0, 1.0, 1.0, 3.0],
        };
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::KeepLargestIsland);
        assert_eq!(voxels(&map, 1), block(5..7, 5..7, 3..4));
        assert_eq!((s.regions, s.removed.mm3), (1, 6.0));
    }

    #[test]
    fn removes_islands_under_a_volume() {
        let make = || {
            let mut map = Labelmap::new(12, 12, 4);
            fill(&mut map, 0..5, 0..4, 0..1, 1); // 20 voxels, 10 mm³
            fill(&mut map, 8..10, 0..2, 0..2, 1); // 8 voxels, 4 mm³
            fill(&mut map, 0..2, 8..9, 3..4, 1); // 2 voxels, 1 mm³
            map
        };
        let spacing = GridSpacing::uniform(0.5, 0.5, 2.0, 4);
        let mut map = make();
        let s = run_on(
            &mut map,
            &spacing,
            &open(1),
            MorphOp::RemoveIslandsUnder { mm3: 4.0 },
        );
        assert_eq!((s.regions, s.removed.voxels, s.removed.mm3), (1, 2, 1.0));
        let kept: BTreeSet<_> = block(0..5, 0..4, 0..1)
            .union(&block(8..10, 0..2, 0..2))
            .copied()
            .collect();
        assert_eq!(voxels(&map, 1), kept, "4 mm³ is not under 4 mm³");

        let mut map = make();
        let s = run_on(
            &mut map,
            &spacing,
            &open(1),
            MorphOp::RemoveIslandsUnder { mm3: 4.5 },
        );
        assert_eq!((s.regions, s.removed.mm3), (2, 5.0));
        assert_eq!(voxels(&map, 1), block(0..5, 0..4, 0..1));

        let mut map = make();
        let outcome = apply(
            &mut map,
            &spacing,
            &open(1),
            &MorphOp::RemoveIslandsUnder { mm3: 0.0 },
        )
        .unwrap();
        assert!(outcome.edit.is_empty());
        assert_eq!(map, make());
        assert_eq!(
            apply(
                &mut map,
                &spacing,
                &open(1),
                &MorphOp::RemoveIslandsUnder { mm3: -1.0 }
            ),
            Err(MorphError::Volume)
        );
    }

    #[test]
    fn six_connectivity_splits_diagonal_neighbours() {
        let mut map = Labelmap::new(6, 6, 3);
        fill(&mut map, 1..4, 1..4, 1..2, 1);
        map.set(4, 2, 1, 1); // a face neighbour: same island
        map.set(0, 0, 0, 1); // a corner only, with (1, 1, 1)
        map.set(4, 4, 1, 1); // an edge in the slice, with (3, 3, 1)
        map.set(2, 0, 2, 1); // an edge across slices, with (2, 1, 1)
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 3);
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::KeepLargestIsland);
        let mut kept = block(1..4, 1..4, 1..2);
        kept.insert((4, 2, 1));
        assert_eq!(voxels(&map, 1), kept);
        assert_eq!((s.regions, s.removed.voxels), (3, 3));
    }

    // Holes.

    /// A square ring of `label`, columns and rows 1..8, on `slice`.
    fn ring(map: &mut Labelmap, slice: usize, label: u8) {
        let k = slice..slice + 1;
        fill(map, 1..8, 1..2, k.clone(), label);
        fill(map, 1..8, 7..8, k.clone(), label);
        fill(map, 1..2, 1..8, k.clone(), label);
        fill(map, 7..8, 1..8, k, label);
    }

    #[test]
    fn fills_holes_per_slice() {
        let make = || {
            let mut map = Labelmap::new(9, 9, 3);
            for k in 0..3 {
                ring(&mut map, k, 1);
            }
            map.set(4, 4, 1, 2); // unlocked: taken
            map.set(3, 3, 1, 3); // locked: kept
            map
        };
        let mut locked = [false; 256];
        locked[3] = true;
        let rules = MorphRules::new(1, &locked, true);
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 3);
        let mut map = make();
        let s = run_on(
            &mut map,
            &spacing,
            &rules,
            MorphOp::FillHoles(HoleMode::PerSlice),
        );
        assert_eq!((s.regions, s.added.voxels, s.removed.voxels), (3, 74, 0));
        let mut filled = block(1..8, 1..8, 0..3);
        filled.remove(&(3, 3, 1));
        assert_eq!(voxels(&map, 1), filled);
        assert_eq!(voxels(&map, 3), BTreeSet::from([(3, 3, 1)]));
        assert!(voxels(&map, 2).is_empty());

        // In 3D the tube is open at both ends: no cavity.
        let mut map = make();
        let outcome = apply(
            &mut map,
            &spacing,
            &rules,
            &MorphOp::FillHoles(HoleMode::Volume),
        )
        .unwrap();
        assert!(outcome.edit.is_empty());
        assert_eq!(outcome.summary.regions, 0);
    }

    #[test]
    fn fills_closed_cavities_in_3d() {
        let shell = || {
            let mut map = Labelmap::new(7, 7, 7);
            fill(&mut map, 1..6, 1..6, 1..6, 1);
            fill(&mut map, 2..5, 2..5, 2..5, 0);
            map
        };
        let mut locked = [false; 256];
        locked[4] = true;
        let rules = MorphRules::new(1, &locked, true);
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 7);
        let mut map = shell();
        map.set(3, 3, 3, 2);
        map.set(2, 2, 2, 4);
        let s = run_on(
            &mut map,
            &spacing,
            &rules,
            MorphOp::FillHoles(HoleMode::Volume),
        );
        assert_eq!((s.regions, s.added.voxels), (1, 26));
        let mut full = block(1..6, 1..6, 1..6);
        full.remove(&(2, 2, 2));
        assert_eq!(voxels(&map, 1), full);
        assert_eq!(voxels(&map, 4), BTreeSet::from([(2, 2, 2)]));

        // A cavity drilled open is no longer closed in 3D, but each slice
        // still encloses its part.
        let mut map = shell();
        map.set(3, 3, 1, 0);
        let outcome = apply(
            &mut map,
            &spacing,
            &rules,
            &MorphOp::FillHoles(HoleMode::Volume),
        )
        .unwrap();
        assert!(outcome.edit.is_empty());
        let s = run_on(
            &mut map,
            &spacing,
            &rules,
            MorphOp::FillHoles(HoleMode::PerSlice),
        );
        assert_eq!((s.regions, s.added.voxels), (4, 28));
        assert_eq!(voxels(&map, 1), block(1..6, 1..6, 1..6));
    }

    #[test]
    fn a_notch_open_to_the_border_is_not_a_hole() {
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 2);
        let mut map = Labelmap::new(10, 10, 2);
        for k in 0..2 {
            ring(&mut map, k, 1);
            map.set(7, 4, k, 0); // the notch
        }
        let before = map.clone();
        for mode in [HoleMode::PerSlice, HoleMode::Volume] {
            let outcome = apply(&mut map, &spacing, &open(1), &MorphOp::FillHoles(mode)).unwrap();
            assert!(outcome.edit.is_empty(), "{mode:?}");
            assert_eq!(map, before);
        }

        // A U against the grid's border: its inside touches the border.
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 1);
        let mut map = Labelmap::new(8, 8, 1);
        fill(&mut map, 2..3, 0..5, 0..1, 1);
        fill(&mut map, 6..7, 0..5, 0..1, 1);
        fill(&mut map, 2..7, 5..6, 0..1, 1);
        let before = map.clone();
        for mode in [HoleMode::PerSlice, HoleMode::Volume] {
            let outcome = apply(&mut map, &spacing, &open(1), &MorphOp::FillHoles(mode)).unwrap();
            assert!(outcome.edit.is_empty(), "{mode:?}");
            assert_eq!(map, before);
        }
    }

    // Margin.

    #[test]
    fn edt_matches_brute_force_on_small_grids() {
        let mut rng = Lcg(0x0b5e_55ed);
        let shapes = [
            (1, 1, 1),
            (7, 5, 4),
            (13, 9, 6),
            (20, 3, 2),
            (4, 17, 5),
            (31, 2, 3),
            (3, 25, 3),
        ];
        let mut checked = 0;
        for &(cols, rows, slices) in &shapes {
            let size = [cols, rows, slices];
            let irregular = {
                let mut z = 0.0;
                let positions: Vec<f64> = (0..slices)
                    .map(|_| {
                        z += 0.5 + (rng.next() % 40) as f64 / 10.0;
                        z
                    })
                    .collect();
                GridSpacing {
                    col: 0.7,
                    row: 0.9,
                    positions,
                    volumes: vec![1.0; slices],
                }
            };
            for spacing in [GridSpacing::uniform(0.7, 0.7, 2.5, slices), irregular] {
                for density in [0, 3, 15, 50] {
                    let sites: Vec<bool> = (0..cols * rows * slices)
                        .map(|_| rng.chance(density))
                        .collect();
                    let listed: Vec<Voxel> = (0..sites.len())
                        .filter(|&i| sites[i])
                        .map(|i| coords(i, size))
                        .collect();
                    let exact: Vec<f64> = (0..sites.len())
                        .map(|i| brute_distance(coords(i, size), &listed, &spacing))
                        .collect();
                    // INFINITY and 400 mm² take Felzenszwalb–Huttenlocher
                    // along columns and rows, the others the windows.
                    for cap in [INF, 400.0, 30.0, 6.25, 1.0, 0.0] {
                        let got = squared_distances(&sites, size, &spacing, cap);
                        assert_eq!(got.len(), sites.len());
                        for i in 0..sites.len() {
                            if exact[i] <= cap {
                                assert_eq!(
                                    got[i],
                                    exact[i],
                                    "{size:?} cap {cap} at {:?}",
                                    coords(i, size)
                                );
                            } else {
                                assert_eq!(
                                    got[i],
                                    INF,
                                    "{size:?} cap {cap} at {:?}",
                                    coords(i, size)
                                );
                            }
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 10_000);
    }

    #[test]
    fn grow_and_shrink_by_mm() {
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, 8);
        let make = || {
            let mut map = Labelmap::new(20, 20, 8);
            fill(&mut map, 3..15, 3..15, 1..7, 1);
            map
        };
        let voxel = 0.7 * 0.7 * 2.5;
        // 1 mm: one layer in the slice (diagonals at 0.99 mm too), none
        // across slices 2.5 mm apart.
        let mut map = make();
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::Grow { mm: 1.0 });
        assert_eq!(voxels(&map, 1), block(2..16, 2..16, 1..7));
        assert_eq!(s.added.voxels, (14 * 14 - 12 * 12) * 6);
        assert!((s.added.mm3 - s.added.voxels as f64 * voxel).abs() < 1e-9);
        let mut map = make();
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::Shrink { mm: 1.0 });
        assert_eq!(voxels(&map, 1), block(4..14, 4..14, 1..7));
        assert_eq!(
            (s.removed.voxels, s.added.voxels),
            ((12 * 12 - 10 * 10) * 6, 0)
        );

        // 2.5 mm: exactly one slice, three pixels (2.1 mm), against brute
        // force.
        let size = [20, 20, 8];
        let all = vec![true; 20 * 20 * 8];
        let mut map = make();
        let expected = brute_margin(&mask_of(&map, 1), size, &spacing, 2.5, true, &all);
        run_on(&mut map, &spacing, &open(1), MorphOp::Grow { mm: 2.5 });
        assert_eq!(voxels(&map, 1), set_of(&expected, size));
        assert!(
            voxels(&map, 1).contains(&(3, 3, 0)),
            "one slice away: 2.5 mm"
        );
        assert!(
            voxels(&map, 1).contains(&(0, 3, 1)),
            "three pixels away: 2.1 mm"
        );
        assert!(!voxels(&map, 1).contains(&(2, 3, 0)), "2.6 mm away");
        let mut map = make();
        let expected = brute_margin(&mask_of(&map, 1), size, &spacing, 2.5, false, &all);
        run_on(&mut map, &spacing, &open(1), MorphOp::Shrink { mm: 2.5 });
        assert_eq!(voxels(&map, 1), block(6..12, 6..12, 2..6));
        assert_eq!(voxels(&map, 1), set_of(&expected, size));
    }

    #[test]
    fn margin_respects_locked_segments() {
        let make = || {
            let mut map = Labelmap::new(20, 10, 3);
            fill(&mut map, 5..8, 2..8, 0..3, 1);
            fill(&mut map, 8..10, 2..8, 0..3, 2); // locked
            fill(&mut map, 3..5, 2..8, 0..3, 3); // free
            fill(&mut map, 5..8, 0..2, 0..3, 4); // hidden
            map
        };
        let mut locked = [false; 256];
        locked[2] = true;
        locked[4] = true;
        let rules = MorphRules::new(1, &locked, true);
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 3);
        let original = make();
        let mut map = make();
        run_on(&mut map, &spacing, &rules, MorphOp::Grow { mm: 2.0 });
        assert_eq!(voxels(&map, 2), voxels(&original, 2));
        assert_eq!(voxels(&map, 4), voxels(&original, 4));
        assert!(voxels(&map, 3).is_empty(), "an unlocked segment is taken");
        assert!(voxels(&map, 1).contains(&(3, 5, 1)));

        let mut map = make();
        run_on(&mut map, &spacing, &rules, MorphOp::Shrink { mm: 1.0 });
        for label in [2, 3, 4] {
            assert_eq!(voxels(&map, label), voxels(&original, label));
        }
        assert_eq!(voxels(&map, 1), block(6..7, 3..7, 0..3));

        let mut map = make();
        let op = MorphOp::Grow { mm: 2.0 };
        assert_eq!(
            apply(&mut map, &spacing, &MorphRules::new(2, &locked, true), &op),
            Err(MorphError::Protected)
        );
        assert_eq!(
            apply(&mut map, &spacing, &MorphRules::new(4, &locked, true), &op),
            Err(MorphError::Protected)
        );
        assert_eq!(
            apply(&mut map, &spacing, &open(0), &op),
            Err(MorphError::Background)
        );
        for mm in [0.0, -1.0, 50.5, f64::NAN] {
            assert_eq!(
                apply(&mut map, &spacing, &rules, &MorphOp::Grow { mm }),
                Err(MorphError::Radius)
            );
            assert_eq!(
                apply(&mut map, &spacing, &rules, &MorphOp::Smooth { mm }),
                Err(MorphError::Radius)
            );
        }
        let short = GridSpacing::uniform(1.0, 1.0, 1.0, 2);
        assert_eq!(
            apply(&mut map, &short, &rules, &op),
            Err(MorphError::Spacing)
        );
        assert_eq!(map, original);
    }

    #[test]
    fn margin_never_leaves_the_grid() {
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 3);
        let size = [6, 5, 3];
        let all = vec![true; 6 * 5 * 3];
        for (cols, rows, slices) in [(0..2, 0..2, 0..1), (4..6, 3..5, 2..3)] {
            let mut map = Labelmap::new(6, 5, 3);
            fill(&mut map, cols, rows, slices, 1);
            let region = work_box(&map, 1, &MorphOp::Grow { mm: 4.0 }, &spacing).unwrap();
            assert!(region.inside());
            let expected = brute_margin(&mask_of(&map, 1), size, &spacing, 4.0, true, &all);
            run_on(&mut map, &spacing, &open(1), MorphOp::Grow { mm: 4.0 });
            assert_eq!(voxels(&map, 1), set_of(&expected, size));
        }

        // Outside the grid is not background: a full grid neither shrinks
        // nor grows.
        let mut map = Labelmap::new(6, 5, 3);
        fill(&mut map, 0..6, 0..5, 0..3, 1);
        for op in [
            MorphOp::Shrink { mm: 1.0 },
            MorphOp::Grow { mm: 50.0 },
            MorphOp::Smooth { mm: 2.0 },
        ] {
            let outcome = apply(&mut map, &spacing, &open(1), &op).unwrap();
            assert!(outcome.edit.is_empty(), "{op:?}");
        }
    }

    #[test]
    fn overwrite_off_takes_background_only() {
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 1);
        let rules = MorphRules::new(1, &[false; 256], false);
        let mut map = Labelmap::new(12, 6, 1);
        fill(&mut map, 4..6, 0..6, 0..1, 1);
        fill(&mut map, 6..8, 0..6, 0..1, 3);
        run_on(&mut map, &spacing, &rules, MorphOp::Grow { mm: 2.0 });
        assert_eq!(voxels(&map, 3), block(6..8, 0..6, 0..1));
        assert_eq!(voxels(&map, 1), block(2..6, 0..6, 0..1));

        let mut map = Labelmap::new(9, 9, 1);
        ring(&mut map, 0, 1);
        map.set(4, 4, 0, 3);
        let s = run_on(
            &mut map,
            &spacing,
            &rules,
            MorphOp::FillHoles(HoleMode::PerSlice),
        );
        assert_eq!((s.regions, s.added.voxels), (1, 24));
        assert_eq!(voxels(&map, 3), BTreeSet::from([(4, 4, 0)]));
    }

    // Smoothing.

    /// Closing then opening by brute force.
    /// Closing then opening of the bare mask by brute force, then the
    /// rules: a voxel outside the segment enters it only where `allowed`.
    fn brute_smooth(
        map: &Labelmap,
        spacing: &GridSpacing,
        mm: f64,
        allowed: &[bool],
    ) -> BTreeSet<Voxel> {
        let size = size_of(map);
        let original = mask_of(map, 1);
        let free = vec![true; original.len()];
        let mut mask = original.clone();
        for grow in [true, false, false, true] {
            mask = brute_margin(&mask, size, spacing, mm, grow, &free);
        }
        for i in 0..mask.len() {
            mask[i] = mask[i] && (original[i] || allowed[i]);
        }
        set_of(&mask, size)
    }

    #[test]
    fn smoothing_keeps_a_face_against_a_locked_segment() {
        // A slab across the whole grid (no corner to round) flat against a
        // neighbour, with a groove the neighbour fills: the closing would
        // fill the groove, but may not take it.
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, 4);
        let make = || {
            let mut map = Labelmap::new(40, 15, 4);
            fill(&mut map, 5..20, 0..15, 0..4, 1);
            fill(&mut map, 20..35, 0..15, 0..4, 2);
            fill(&mut map, 12..13, 5..9, 0..4, 3); // a groove
            map
        };
        let original = make();
        let mut locked = [false; 256];
        locked[2] = true;
        locked[3] = true;
        let cases = [
            ("overwrite off", MorphRules::new(1, &[false; 256], false)),
            ("locked neighbours", MorphRules::new(1, &locked, true)),
        ];
        for (case, rules) in cases {
            let mut map = make();
            let size = size_of(&map);
            let allowed: Vec<bool> = (0..size.iter().product::<usize>())
                .map(|i| {
                    let (c, r, k) = coords(i, size);
                    rules.takes(original.get(c, r, k))
                })
                .collect();
            let expected = brute_smooth(&map, &spacing, 3.0, &allowed);
            let outcome = apply(&mut map, &spacing, &rules, &MorphOp::Smooth { mm: 3.0 }).unwrap();
            assert_eq!(voxels(&map, 1), expected, "{case}");
            assert!(outcome.edit.is_empty(), "{case}: {:?}", outcome.summary);
            assert_eq!(map, original, "{case}");
        }
        // Free neighbours: the groove is taken, the face stays.
        let mut map = make();
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::Smooth { mm: 3.0 });
        assert_eq!((s.added.voxels, s.removed.voxels), (16, 0));
        assert_eq!(voxels(&map, 2), voxels(&original, 2));
    }

    #[test]
    fn smoothing_removes_a_leak_narrower_than_2r() {
        let spacing = GridSpacing::uniform(1.0, 1.0, 1.0, 18);
        let mut map = Labelmap::new(14, 14, 18);
        fill(&mut map, 2..12, 2..12, 2..12, 1);
        fill(&mut map, 6..8, 6..8, 12..16, 1); // a leak 2 mm wide
        let expected = brute_smooth(&map, &spacing, 2.0, &vec![true; 14 * 14 * 18]);
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::Smooth { mm: 2.0 });
        let kept = voxels(&map, 1);
        assert_eq!(kept, expected);
        // The leak is gone; at its foot, the closing leaves a fillet of
        // radius r that the opening does not take away.
        assert!(kept.iter().all(|v| v.2 < 14), "the leak is gone");
        assert!(block(4..10, 4..10, 4..10).is_subset(&kept));
        assert!(s.removed.voxels >= 16);
    }

    #[test]
    fn smoothing_keeps_a_sphere() {
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, 14);
        let mut map = Labelmap::new(40, 40, 14);
        for k in 0..14 {
            for r in 0..40 {
                for c in 0..40 {
                    let (x, y, z) = (
                        (c as f64 - 20.0) * 0.7,
                        (r as f64 - 20.0) * 0.7,
                        (k as f64 - 7.0) * 2.5,
                    );
                    if x * x + y * y + z * z <= 100.0 {
                        map.set(c, r, k, 1);
                    }
                }
            }
        }
        let before = voxels(&map, 1).len() as f64;
        let s = run_on(&mut map, &spacing, &open(1), MorphOp::Smooth { mm: 2.0 });
        let changed = (s.added.voxels + s.removed.voxels) as f64;
        assert!(
            changed / before < 0.02,
            "{changed} of {before} voxels changed"
        );
        assert!(map.get(20, 20, 7) == 1);
    }

    // History.

    #[test]
    fn one_history_entry_per_operation() {
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, 8);
        let mut map = Labelmap::new(20, 20, 8);
        fill(&mut map, 3..15, 3..15, 2..6, 1);
        let original = map.clone();
        let mut history = History::default();
        let outcome = apply(&mut map, &spacing, &open(1), &MorphOp::Grow { mm: 2.5 }).unwrap();
        assert_eq!(
            outcome.edit.slices().collect::<Vec<_>>(),
            (1..7).collect::<Vec<_>>()
        );
        assert_eq!(outcome.edit.voxels() as u64, outcome.summary.added.voxels);
        history.record(outcome.edit);
        assert!(history.can_undo());
        assert_eq!(history.undo(&mut map), Some(1));
        assert!(!history.can_undo(), "one entry for six slices");
        assert_eq!(map, original);
        assert_eq!(history.redo(&mut map), Some(1));
        assert_ne!(map, original);
    }

    #[test]
    fn undo_restores_exactly() {
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, 10);
        let mut map = Labelmap::new(40, 40, 10);
        fill(&mut map, 5..20, 5..20, 2..8, 1);
        fill(&mut map, 9..13, 9..13, 4..6, 0); // a cavity
        fill(&mut map, 30..32, 2..4, 9..10, 1); // an island of 4.9 mm³
        fill(&mut map, 33..36, 33..36, 0..2, 1); // an island of 22 mm³
        fill(&mut map, 20..23, 5..20, 2..8, 2); // a neighbour
        let mut history = History::default();
        let mut states = vec![map.clone()];
        let ops = [
            MorphOp::FillHoles(HoleMode::Volume),
            MorphOp::RemoveIslandsUnder { mm3: 10.0 },
            MorphOp::Grow { mm: 3.0 },
            MorphOp::Shrink { mm: 1.5 },
            MorphOp::Smooth { mm: 2.0 },
            MorphOp::KeepLargestIsland,
        ];
        for op in &ops {
            let since = next_stamp_for_test();
            let outcome = apply(&mut map, &spacing, &open(1), op).unwrap();
            assert!(!outcome.edit.is_empty(), "{op:?} changes something");
            for k in outcome.edit.slices() {
                assert!(
                    map.stamped_since(since).contains(&k),
                    "{op:?}: slice {k} stamped"
                );
            }
            history.record(outcome.edit);
            states.push(map.clone());
        }
        assert_ne!(states[0], states[ops.len()]);
        for state in states.iter().rev().skip(1) {
            history.undo(&mut map);
            assert_eq!(&map, state);
        }
        for state in states.iter().skip(1) {
            history.redo(&mut map);
            assert_eq!(&map, state);
        }
    }

    fn next_stamp_for_test() -> u64 {
        crate::seg::model::next_stamp()
    }

    #[test]
    fn a_box_computed_apart_applies_as_one_edit() {
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, 10);
        let mut map = Labelmap::new(30, 30, 10);
        fill(&mut map, 5..20, 5..20, 2..8, 1);
        let op = MorphOp::Grow { mm: 3.0 };
        let rules = open(1);
        let region = work_box(&map, 1, &op, &spacing).unwrap();
        assert!(region.len() < 30 * 30 * 10);
        let input = BoxLabels::crop(&map, region);
        assert_eq!(input.labels.len(), region.len());
        // As a worker gets it: through serde.
        let input: BoxLabels =
            serde_json::from_str(&serde_json::to_string(&input).unwrap()).unwrap();
        let outcome = run(&input, &spacing.crop(&region), &rules, &op).unwrap();
        let outcome: MorphOutcome =
            serde_json::from_str(&serde_json::to_string(&outcome).unwrap()).unwrap();
        let mut direct = map.clone();
        let expected = apply(&mut direct, &spacing, &rules, &op).unwrap();
        assert_eq!(outcome, expected);
        assert!(outcome.edit.applies_to(&map));
        let mut stale = map.clone();
        stale.set(4, 10, 5, 3); // written meanwhile, where the edit takes
        assert!(!outcome.edit.applies_to(&stale));
        outcome.edit.apply(&mut map);
        assert_eq!(map, direct);
    }

    /// `cargo test --release -p oxideviewer-core margin_on_a_liver_box -- --ignored --nocapture`
    #[test]
    #[ignore = "timing, in release"]
    fn margin_on_a_liver_box() {
        // A liver-sized ellipsoid whose box grown by 5 mm is about 200 ×
        // 200 × 120 voxels of 0.7 × 0.7 × 2.5 mm.
        let (cols, rows, slices) = (240, 240, 140);
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, slices);
        let mut map = Labelmap::new(cols, rows, slices);
        let (a, b, c) = (92.0 * 0.7, 92.0 * 0.7, 57.0 * 2.5);
        for k in 0..slices {
            for r in 0..rows {
                for col in 0..cols {
                    let x = (col as f64 - 120.0) * 0.7 / a;
                    let y = (r as f64 - 120.0) * 0.7 / b;
                    let z = (k as f64 - 70.0) * 2.5 / c;
                    if x * x + y * y + z * z <= 1.0 {
                        map.set(col, r, k, 1);
                    }
                }
            }
        }
        for op in [
            MorphOp::Grow { mm: 5.0 },
            MorphOp::Shrink { mm: 5.0 },
            MorphOp::Smooth { mm: 5.0 },
        ] {
            let region = work_box(&map, 1, &op, &spacing).unwrap();
            let mut best = f64::INFINITY;
            for _ in 0..5 {
                let mut copy = map.clone();
                let start = std::time::Instant::now();
                let outcome = apply(&mut copy, &spacing, &open(1), &op).unwrap();
                best = best.min(start.elapsed().as_secs_f64() * 1e3);
                assert!(!outcome.edit.is_empty());
            }
            println!(
                "{op:?}: box {:?} ({} voxels), best of 5 {best:.1} ms",
                region.size,
                region.len()
            );
            let bound = if matches!(op, MorphOp::Smooth { .. }) {
                600.0
            } else {
                300.0
            };
            assert!(best < bound, "{op:?}: {best:.1} ms");
        }
    }
}
