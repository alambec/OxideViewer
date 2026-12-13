//! Regular volumes built from image stacks, and orthogonal reslicing (MPR).

use crate::geometry::{ImagePlane, Vec3};
use crate::image::ModalityLut;
use crate::mpr::{PlaneGrid, RowFolds, Slab, combine_frames, lattice_slab_images, slab_offsets};
use crate::seg::{Labelmap, VoxelChange};
use crate::stack::ImageStack;
use crate::study::{InstanceMeta, PixelModule};

/// Displayed planes, in patient terms: `Axial` (normal head/feet), `Coronal`
/// (anterior/posterior) and `Sagittal` (left/right), whatever the acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MprPlane {
    Axial,
    Coronal,
    Sagittal,
}

impl MprPlane {
    /// The three planes, in display order.
    pub const ALL: [MprPlane; 3] = [MprPlane::Axial, MprPlane::Coronal, MprPlane::Sagittal];

    /// The plane named `Axial`, `Coronal` or `Sagittal` (its `Debug` name, as in the
    /// synthetic SOP Instance UIDs and `MprPlaneRef::plane_name`).
    pub fn from_name(name: &str) -> Option<MprPlane> {
        MprPlane::ALL.into_iter().find(|p| format!("{p:?}") == name)
    }

    /// Patient direction of the plane normal, and the patient directions
    /// shown to the right of and down the screen (radiological convention:
    /// left on the right, head up, anterior on the left in sagittal).
    fn directions(self) -> (Vec3, Vec3, Vec3) {
        let (x, y, z) = (
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        );
        match self {
            MprPlane::Axial => (z, x, y),
            MprPlane::Coronal => (y, x, -z),
            MprPlane::Sagittal => (x, y, -z),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VolumeError {
    #[error("série non volumique : {0}")]
    Irregular(String),
    #[error("volume trop grand ({bytes} octets)")]
    TooLarge { bytes: usize },
    #[error("images pas encore toutes chargées")]
    Incomplete,
}

/// Relative tolerance on slice spacing and in-plane drift.
const SPACING_TOLERANCE: f64 = 0.01;
/// Fewer slices do not make a useful volume (scouts, localisers).
const MIN_SLICES: usize = 3;

/// A regular grid of modality values: `cols × rows × slices`, indexed
/// `(slice × rows + row) × cols + col`.
#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    pub cols: usize,
    pub rows: usize,
    pub slices: usize,
    /// Centre of voxel (0, 0, 0).
    pub origin: Vec3,
    pub row_cosines: Vec3,
    pub col_cosines: Vec3,
    /// Unit vector from slice 0 towards the last slice.
    pub normal: Vec3,
    pub col_spacing: f64,
    pub row_spacing: f64,
    pub slice_spacing: f64,
    data: Vec<f32>,
    /// Smallest finite voxel value (0 without one): the background of oblique MPR planes,
    /// kept by the builder slice by slice so that nothing walks the whole volume for it.
    minimum: f32,
}

/// Geometry checked from the metadata alone.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    pub(crate) cols: usize,
    pub(crate) rows: usize,
    pub(crate) slices: usize,
    pub(crate) first: ImagePlane,
    pub(crate) normal: Vec3,
    pub(crate) slice_spacing: f64,
}

/// How a displayed plane maps onto the volume axes (0: columns, 1: rows,
/// 2: slices): image `index` is voxel `index` of axis `fixed` (counted from
/// the far end with `flip_fixed`), its pixel `(x, y)` voxel `x` of axis
/// `right` and `y` of axis `down` (from the far end when flipped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaneAxes {
    pub fixed: usize,
    pub right: usize,
    pub down: usize,
    pub flip_fixed: bool,
    pub flip_right: bool,
    pub flip_down: bool,
}

/// Size in bytes of the `f32` voxels of a `cols × rows × slices` volume,
/// `None` when it does not fit the address space of this build (32 bits on
/// wasm). Computed in `u64`: a `usize` product would wrap in a release
/// build (2048 × 2048 × 256 × 4 is exactly 2³²).
fn voxel_bytes(cols: usize, rows: usize, slices: usize) -> Option<usize> {
    let bytes = (cols as u64)
        .checked_mul(rows as u64)?
        .checked_mul(slices as u64)?
        .checked_mul(4)?;
    usize::try_from(bytes).ok()
}

fn layout(stack: &ImageStack, budget_bytes: usize) -> Result<Layout, VolumeError> {
    layout_of(stack, 0..stack.len(), budget_bytes)
}

/// Layout of frames `frames` of `stack` (all of it, or one instance); also the native grid
/// of the 3D surfaces' masks (`vrt::mask::native_grid`).
pub(crate) fn layout_of(
    stack: &ImageStack,
    frames: std::ops::Range<usize>,
    budget_bytes: usize,
) -> Result<Layout, VolumeError> {
    let irregular = |why: &str| VolumeError::Irregular(why.to_owned());
    if frames.end > stack.len() || frames.len() < MIN_SLICES {
        return Err(irregular("trop peu de coupes"));
    }
    let first = stack.meta(frames.start);
    let pixel = first
        .pixel
        .as_ref()
        .ok_or_else(|| irregular("pas de module pixel"))?;
    // Palette indices are no values either.
    if pixel.is_color() {
        return Err(irregular("images couleur"));
    }
    let (cols, rows, slices) = (
        usize::from(pixel.columns),
        usize::from(pixel.rows),
        frames.len(),
    );
    let mut planes = Vec::with_capacity(slices);
    for k in frames {
        let meta = stack.meta(k);
        let p = meta
            .pixel
            .as_ref()
            .ok_or_else(|| irregular("pas de module pixel"))?;
        if (usize::from(p.columns), usize::from(p.rows)) != (cols, rows) {
            return Err(irregular("tailles d'images différentes"));
        }
        planes.push(
            stack
                .plane(k)
                .ok_or_else(|| irregular("images sans géométrie patient"))?,
        );
    }
    let p0 = planes[0];
    if planes
        .windows(2)
        .any(|w| (w[1].position - w[0].position).norm() < 1e-6)
        && stack
            .instances
            .iter()
            .any(|m| m.pixel.as_ref().is_some_and(|p| p.number_of_frames > 1))
    {
        return Err(irregular("images multiframes sans géométrie par image"));
    }
    let same = |a: Vec3, b: Vec3| (a - b).norm() < 1e-3;
    if planes
        .iter()
        .any(|p| !same(p.row_cosines, p0.row_cosines) || !same(p.col_cosines, p0.col_cosines))
    {
        return Err(irregular("orientations différentes"));
    }
    let bytes = voxel_bytes(cols, rows, slices).unwrap_or(usize::MAX);
    if bytes > budget_bytes {
        return Err(VolumeError::TooLarge { bytes });
    }
    let steps: Vec<Vec3> = planes
        .windows(2)
        .map(|w| w[1].position - w[0].position)
        .collect();
    let mean = steps.iter().map(|d| d.norm()).sum::<f64>() / steps.len() as f64;
    let normal = (planes[slices - 1].position - p0.position).normalized();
    if mean <= 0.0 || normal.dot(p0.normal()).abs() < 1.0 - 1e-4 {
        return Err(irregular("coupes inclinées (gantry tilt) ou superposées"));
    }
    let tolerance = SPACING_TOLERANCE * mean;
    for d in &steps {
        let along = d.dot(normal);
        if (along - mean).abs() > tolerance || (*d - normal.scale(along)).norm() > tolerance {
            return Err(irregular("espacement entre coupes irrégulier"));
        }
    }
    Ok(Layout {
        cols,
        rows,
        slices,
        first: p0,
        normal,
        slice_spacing: mean,
    })
}

impl Volume {
    /// Checks from the metadata alone that `stack` makes a volume within
    /// `budget_bytes`, before any frame is downloaded.
    pub fn validate(stack: &ImageStack, budget_bytes: usize) -> Result<(), VolumeError> {
        layout(stack, budget_bytes).map(|_| ())
    }

    /// As `validate`, for frames `frames` only (one instance of an RT Dose
    /// series).
    pub fn validate_frames(
        stack: &ImageStack,
        frames: std::ops::Range<usize>,
        budget_bytes: usize,
    ) -> Result<(), VolumeError> {
        layout_of(stack, frames, budget_bytes).map(|_| ())
    }

    /// Builds the volume of a fully loaded stack; `frames[k]` are the
    /// modality values of slice `k`.
    pub fn from_stack(
        stack: &ImageStack,
        frames: &[&[f32]],
        budget_bytes: usize,
    ) -> Result<Volume, VolumeError> {
        let mut builder = VolumeBuilder::new(stack, budget_bytes)?;
        if frames.len() != builder.layout.slices {
            return Err(VolumeError::Incomplete);
        }
        for (k, values) in frames.iter().enumerate() {
            if !builder.insert(k, values) {
                return Err(VolumeError::Incomplete);
            }
        }
        builder.finish()
    }

    /// All voxel values, indexed `(slice × rows + row) × cols + col`.
    pub fn values(&self) -> &[f32] {
        &self.data
    }

    /// Smallest of the three voxel spacings, in mm.
    pub fn min_spacing(&self) -> f64 {
        self.col_spacing
            .min(self.row_spacing)
            .min(self.slice_spacing)
    }

    /// Smallest and largest voxel values.
    pub fn value_range(&self) -> (f32, f32) {
        self.data
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(v), hi.max(v))
            })
    }

    /// Continuous voxel indices `(col, row, slice)` of a patient point:
    /// voxel centres are at whole numbers.
    pub fn world_to_voxel(&self, p: Vec3) -> (f64, f64, f64) {
        let d = p - self.origin;
        (
            d.dot(self.row_cosines) / self.col_spacing,
            d.dot(self.col_cosines) / self.row_spacing,
            d.dot(self.normal) / self.slice_spacing,
        )
    }

    /// Patient point of continuous voxel indices.
    pub fn voxel_to_world(&self, (c, r, k): (f64, f64, f64)) -> Vec3 {
        self.origin
            + self.row_cosines.scale(c * self.col_spacing)
            + self.col_cosines.scale(r * self.row_spacing)
            + self.normal.scale(k * self.slice_spacing)
    }

    /// Whether continuous indices fall within the footprint of the voxels
    /// (half a voxel beyond the outer centres).
    fn inside(&self, (c, r, k): (f64, f64, f64)) -> bool {
        let within = |x: f64, n: usize| x >= -0.5 && x <= n as f64 - 0.5;
        within(c, self.cols) && within(r, self.rows) && within(k, self.slices)
    }

    /// Whether a patient point lies within the footprint of the voxels.
    pub fn contains(&self, p: Vec3) -> bool {
        self.inside(self.world_to_voxel(p))
    }

    fn at(&self, c: usize, r: usize, k: usize) -> f32 {
        self.data[(k * self.rows + r) * self.cols + c]
    }

    /// Trilinear value at a patient point; `None` outside the voxels'
    /// footprint (within it, indices are clamped to the outer centres).
    pub fn sample_linear(&self, p: Vec3) -> Option<f32> {
        let v = self.world_to_voxel(p);
        if !self.inside(v) {
            return None;
        }
        Some(self.sample_index(v))
    }

    /// Trilinear value at continuous voxel indices `(col, row, slice)`, clamped to the outer
    /// centres on every axis (a `LINEAR`, `CLAMP_TO_EDGE` 3D texture).
    pub fn sample_index(&self, v: (f64, f64, f64)) -> f32 {
        let axis = |x: f64, n: usize| {
            let x = x.clamp(0.0, (n - 1) as f64);
            let i = (x.floor() as usize).min(n.saturating_sub(2));
            let i1 = (i + 1).min(n - 1);
            (i, i1, (x - i as f64) as f32)
        };
        let (c0, c1, fc) = axis(v.0, self.cols);
        let (r0, r1, fr) = axis(v.1, self.rows);
        let (k0, k1, fk) = axis(v.2, self.slices);
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let plane = |k: usize| {
            lerp(
                lerp(self.at(c0, r0, k), self.at(c1, r0, k), fc),
                lerp(self.at(c0, r1, k), self.at(c1, r1, k), fc),
                fr,
            )
        };
        lerp(plane(k0), plane(k1), fk)
    }

    /// Linear index and value of the voxel nearest a patient point (halves
    /// round up); `None` outside the voxels' footprint.
    pub fn sample_nearest(&self, p: Vec3) -> Option<(usize, f32)> {
        let [c, r, k] = self.nearest_voxel(p)?;
        let index = (k * self.rows + r) * self.cols + c;
        Some((index, *self.data.get(index)?))
    }

    /// Volume index (column, row, slice) of the voxel nearest a patient point, as
    /// `sample_nearest` (halves round up); `None` outside the voxels' footprint.
    pub fn nearest_voxel(&self, p: Vec3) -> Option<[usize; 3]> {
        let v = self.world_to_voxel(p);
        if !self.inside(v) {
            return None;
        }
        let round = |x: f64, n: usize| ((x + 0.5).floor().max(0.0) as usize).min(n - 1);
        Some([
            round(v.0, self.cols),
            round(v.1, self.rows),
            round(v.2, self.slices),
        ])
    }

    /// Smallest finite voxel value (0 without one): what an oblique MPR plane shows outside
    /// the volume (the background, black in a CT window).
    pub fn minimum(&self) -> f32 {
        self.minimum
    }

    /// Corners of the voxels' footprint, in patient space.
    pub fn corners(&self) -> [Vec3; 8] {
        let ends = |n: usize| [-0.5, n as f64 - 0.5];
        let mut corners = [Vec3::new(0.0, 0.0, 0.0); 8];
        for (i, corner) in corners.iter_mut().enumerate() {
            *corner = self.voxel_to_world((
                ends(self.cols)[i & 1],
                ends(self.rows)[(i >> 1) & 1],
                ends(self.slices)[(i >> 2) & 1],
            ));
        }
        corners
    }

    /// Direction, length and spacing of the column, row and slice axes.
    pub fn axes(&self) -> [(Vec3, usize, f64); 3] {
        [
            (self.row_cosines, self.cols, self.col_spacing),
            (self.col_cosines, self.rows, self.row_spacing),
            (self.normal, self.slices, self.slice_spacing),
        ]
    }

    /// The volume axes of `plane` in the volume's grid (the axis best aligned with its patient
    /// normal, then with its patient rows): what every MPR plane shows at the identity
    /// orientation (`mpr::MprOrientation::IDENTITY`).
    pub fn plane_axes(&self, plane: MprPlane) -> PlaneAxes {
        let axes = self.axes();
        let (normal, right, down) = plane.directions();
        let alignment = |i: usize, d: Vec3| axes[i].0.dot(d).abs();
        let fixed = (0..3)
            .max_by(|&a, &b| alignment(a, normal).total_cmp(&alignment(b, normal)))
            .unwrap_or(2);
        let others: Vec<usize> = (0..3).filter(|&i| i != fixed).collect();
        let (r, d) = if alignment(others[0], right) >= alignment(others[1], right) {
            (others[0], others[1])
        } else {
            (others[1], others[0])
        };
        PlaneAxes {
            fixed,
            right: r,
            down: d,
            flip_fixed: false,
            flip_right: axes[r].0.dot(right) < 0.0,
            flip_down: axes[d].0.dot(down) < 0.0,
        }
    }

    pub fn slice_count(&self, plane: MprPlane) -> usize {
        self.axes()[self.plane_axes(plane).fixed].1
    }

    /// Volume index (column, row, slice) of image pixel `(x, y)` of `plane` number `index`.
    fn voxel(&self, a: &PlaneAxes, index: usize, x: usize, y: usize) -> [usize; 3] {
        let len = |i: usize| self.axes()[i].1;
        let mut v = [0; 3];
        v[a.fixed] = if a.flip_fixed {
            len(a.fixed).saturating_sub(1 + index)
        } else {
            index
        };
        v[a.right] = if a.flip_right {
            len(a.right) - 1 - x
        } else {
            x
        };
        v[a.down] = if a.flip_down { len(a.down) - 1 - y } else { y };
        v
    }

    /// Image of `plane` number `index`, as `(values, width, height)`, using
    /// `get(col, row, slice)` to read the volume.
    fn sample<T>(
        &self,
        plane: MprPlane,
        index: usize,
        get: impl Fn(usize, usize, usize) -> T,
    ) -> (Vec<T>, u32, u32) {
        self.sample_axes(&self.plane_axes(plane), index, get)
    }

    /// `sample` for the planes of axes `a`.
    fn sample_axes<T>(
        &self,
        a: &PlaneAxes,
        index: usize,
        get: impl Fn(usize, usize, usize) -> T,
    ) -> (Vec<T>, u32, u32) {
        let a = *a;
        let axes = self.axes();
        let (w, h) = (axes[a.right].1, axes[a.down].1);
        let values = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let [c, r, k] = self.voxel(&a, index, x, y);
                get(c, r, k)
            })
            .collect();
        (values, w as u32, h as u32)
    }

    /// Modality values of a reconstructed image: `(values, width, height)`.
    pub fn reslice(&self, plane: MprPlane, index: usize) -> (Vec<f32>, u32, u32) {
        self.sample(plane, index, |c, r, k| {
            self.data[(k * self.rows + r) * self.cols + c]
        })
    }

    /// Patient geometry of a reconstructed image.
    pub fn plane_geometry(&self, plane: MprPlane, index: usize) -> ImagePlane {
        self.plane_geometry_axes(&self.plane_axes(plane), index)
    }

    /// `plane_geometry` of image `index` of the planes of axes `a` (an index past the last
    /// image extrapolates, never panics).
    pub(crate) fn plane_geometry_axes(&self, a: &PlaneAxes, index: usize) -> ImagePlane {
        let axes = self.axes();
        let last = |i: usize| axes[i].1 as f64 - 1.0;
        let mut corner = [0.0; 3];
        corner[a.fixed] = if a.flip_fixed {
            last(a.fixed) - index as f64
        } else {
            index as f64
        };
        corner[a.right] = if a.flip_right { last(a.right) } else { 0.0 };
        corner[a.down] = if a.flip_down { last(a.down) } else { 0.0 };
        let position = (0..3).fold(self.origin, |p, i| {
            p + axes[i].0.scale(corner[i] * axes[i].2)
        });
        let sign = |flip: bool| if flip { -1.0 } else { 1.0 };
        ImagePlane {
            position,
            row_cosines: axes[a.right].0.scale(sign(a.flip_right)),
            col_cosines: axes[a.down].0.scale(sign(a.flip_down)),
            row_spacing: axes[a.down].2,
            col_spacing: axes[a.right].2,
            slice_thickness: Some(axes[a.fixed].2),
        }
    }

    /// Continuous position of `world` along the fixed axis of `a`, in images.
    fn position_along(&self, a: &PlaneAxes, world: Vec3) -> (f64, usize) {
        let (dir, len, spacing) = self.axes()[a.fixed];
        let t = (world - self.origin).dot(dir) / spacing;
        (
            if a.flip_fixed {
                len as f64 - 1.0 - t
            } else {
                t
            },
            len,
        )
    }

    /// Index of the `plane` image passing closest to `world`, if inside the volume.
    pub fn index_of(&self, plane: MprPlane, world: Vec3) -> Option<usize> {
        self.index_of_axes(&self.plane_axes(plane), world)
    }

    /// `index_of` for the planes of axes `a`.
    pub(crate) fn index_of_axes(&self, a: &PlaneAxes, world: Vec3) -> Option<usize> {
        let (t, len) = self.position_along(a, world);
        let i = t.round();
        (i >= 0.0 && i < len as f64).then_some(i as usize)
    }

    /// `point` moved along the normal of `plane` onto image `index`.
    pub fn move_to_index(&self, plane: MprPlane, point: Vec3, index: usize) -> Vec3 {
        self.move_to_index_axes(&self.plane_axes(plane), point, index)
    }

    /// `move_to_index` for the planes of axes `a`.
    pub(crate) fn move_to_index_axes(&self, a: &PlaneAxes, point: Vec3, index: usize) -> Vec3 {
        let (dir, _, spacing) = self.axes()[a.fixed];
        let (t, _) = self.position_along(a, point);
        let steps = index as f64 - t;
        point + dir.scale(if a.flip_fixed { -steps } else { steps } * spacing)
    }

    /// Number of images of the planes of axes `a`.
    pub(crate) fn slice_count_axes(&self, a: &PlaneAxes) -> usize {
        self.axes()[a.fixed].1
    }

    /// Width and height of the images of the planes of axes `a`.
    pub(crate) fn plane_size_axes(&self, a: &PlaneAxes) -> (usize, usize) {
        let axes = self.axes();
        (axes[a.right].1, axes[a.down].1)
    }
}

/// Reduction factors (columns, rows, slices) that bring a series within
/// `budget_voxels` voxels and `max_dim` voxels along each axis, by block
/// averaging. `[1, 1, 1]` when it already fits.
///
/// Axes longer than `max_dim` are halved first (the texture size); then,
/// while the volume is over budget, either the plane (columns and rows
/// together, never one alone) or the slices are doubled, whichever has the
/// finest reduced voxel (the plane on a tie). A flat axis is never
/// doubled. Products are computed in `u64`.
pub fn choose_reduction(
    dims: [usize; 3],
    spacings: [f64; 3],
    budget_voxels: u64,
    max_dim: usize,
) -> [u32; 3] {
    let mut f = [1u64; 3];
    let reduced = |f: &[u64; 3], a: usize| (dims[a] as u64).div_ceil(f[a]);
    for a in 0..3 {
        while reduced(&f, a) > max_dim.max(1) as u64 && f[a] < u64::from(u32::MAX) / 2 {
            f[a] *= 2;
        }
    }
    let voxels = |f: &[u64; 3]| -> u128 { (0..3).map(|a| u128::from(reduced(f, a))).product() };
    while voxels(&f) > u128::from(budget_voxels) {
        let plane_open = reduced(&f, 0) > 1 || reduced(&f, 1) > 1;
        let slices_open = reduced(&f, 2) > 1;
        let plane_voxel = (spacings[0] * f[0] as f64).max(spacings[1] * f[1] as f64);
        let slices_voxel = spacings[2] * f[2] as f64;
        let plane = match (plane_open, slices_open) {
            (false, false) => break,
            (true, false) => true,
            (false, true) => false,
            (true, true) => plane_voxel <= slices_voxel,
        };
        if f.iter().any(|&x| x >= u64::from(u32::MAX) / 2) {
            break;
        }
        if plane {
            f[0] *= 2;
            f[1] *= 2;
        } else {
            f[2] *= 2;
        }
    }
    [f[0] as u32, f[1] as u32, f[2] as u32]
}

/// A volume filled slice by slice, as frames arrive, so that it never
/// needs all of them in memory at once. With a reduction, each voxel of
/// the volume is the mean of a block of native voxels.
#[derive(Debug, Clone)]
pub struct VolumeBuilder {
    layout: Layout,
    budget_bytes: usize,
    /// Block size in native voxels (columns, rows, slices).
    factors: [u32; 3],
    /// Voxel values, or block sums until `finish` divides them; empty until
    /// the first `insert`.
    data: Vec<f32>,
    /// Native slices received.
    filled: Vec<bool>,
    /// Smallest value of each slice of the volume being built (`INFINITY` until known).
    slice_min: Vec<f32>,
}

/// Smallest value of `values`, NaN ignored (`INFINITY` when none).
fn smallest(values: &[f32]) -> f32 {
    values.iter().fold(f32::INFINITY, |m, &v| m.min(v))
}

impl VolumeBuilder {
    /// Checks the geometry of `stack` (as `Volume::validate`) and reserves
    /// its voxels.
    pub fn new(stack: &ImageStack, budget_bytes: usize) -> Result<VolumeBuilder, VolumeError> {
        VolumeBuilder::with_layout(layout(stack, budget_bytes)?, budget_bytes, [1, 1, 1])
    }

    /// A builder of `stack` reduced by `factors`: the budget bounds the
    /// reduced volume, not the native series.
    pub fn reduced(
        stack: &ImageStack,
        budget_bytes: usize,
        factors: [u32; 3],
    ) -> Result<VolumeBuilder, VolumeError> {
        VolumeBuilder::for_frames_reduced(stack, 0..stack.len(), factors, budget_bytes)
    }

    /// A builder of frames `frames` of `stack` reduced by `factors`: the
    /// budget bounds the reduced volume only, whatever the native size.
    pub fn for_frames_reduced(
        stack: &ImageStack,
        frames: std::ops::Range<usize>,
        factors: [u32; 3],
        budget_bytes: usize,
    ) -> Result<VolumeBuilder, VolumeError> {
        VolumeBuilder::with_layout(layout_of(stack, frames, usize::MAX)?, budget_bytes, factors)
    }

    /// A builder of frames `frames` of `stack` only (one instance of an RT
    /// Dose series): `insert` indices are relative to `frames.start`.
    pub fn for_frames(
        stack: &ImageStack,
        frames: std::ops::Range<usize>,
        budget_bytes: usize,
    ) -> Result<VolumeBuilder, VolumeError> {
        VolumeBuilder::with_layout(
            layout_of(stack, frames, budget_bytes)?,
            budget_bytes,
            [1, 1, 1],
        )
    }

    /// The same builder reducing the volume by blocks of `factors` native
    /// voxels (columns, rows, slices), checked against the budget on the
    /// reduced size. Only before any slice is inserted.
    pub fn with_reduction(self, factors: [u32; 3]) -> Result<VolumeBuilder, VolumeError> {
        if self.filled.iter().any(|f| *f) {
            return Err(VolumeError::Irregular("volume déjà commencé".to_owned()));
        }
        VolumeBuilder::with_layout(self.layout, self.budget_bytes, factors)
    }

    /// Block size in native voxels (columns, rows, slices).
    pub fn reduction(&self) -> [u32; 3] {
        self.factors
    }

    fn with_layout(
        layout: Layout,
        budget_bytes: usize,
        factors: [u32; 3],
    ) -> Result<VolumeBuilder, VolumeError> {
        if factors.contains(&0) {
            return Err(VolumeError::Irregular(
                "facteur de réduction nul".to_owned(),
            ));
        }
        let (cols, rows, slices) = reduced_dims(&layout, factors);
        // The address space is checked where the voxels are allocated.
        let bytes =
            voxel_bytes(cols, rows, slices).ok_or(VolumeError::TooLarge { bytes: usize::MAX })?;
        if bytes > budget_bytes {
            return Err(VolumeError::TooLarge { bytes });
        }
        Ok(VolumeBuilder {
            // Allocated by the first `insert`, once the reduction is final.
            data: Vec::new(),
            filled: vec![false; layout.slices],
            slice_min: vec![f32::INFINITY; reduced_dims(&layout, factors).2],
            budget_bytes,
            factors,
            layout,
        })
    }

    /// Copies the modality values of slice `slice` (a native one); `false`
    /// (and nothing copied) if the slice or the size is wrong. Inserting
    /// again replaces, except with a reduction, where the slice is already
    /// in its block's sum and the repeat is ignored. With a reduction, a
    /// plane of blocks is divided into means as soon as its last native
    /// slice is in: `finish` has nothing left to compute, and no call
    /// holds the main thread for the whole volume.
    pub fn insert(&mut self, slice: usize, values: &[f32]) -> bool {
        let l = &self.layout;
        let size = l.cols * l.rows;
        if slice >= l.slices || values.len() != size {
            return false;
        }
        if self.data.is_empty() {
            let (c, r, k) = reduced_dims(l, self.factors);
            self.data = vec![0.0; c * r * k];
        }
        let l = &self.layout;
        if self.factors == [1, 1, 1] {
            self.data[slice * size..(slice + 1) * size].copy_from_slice(values);
            self.slice_min[slice] = smallest(values);
        } else if !self.filled[slice] {
            let [fc, fr, fk] = self.factors.map(|f| f as usize);
            let (rc, rr, _) = reduced_dims(l, self.factors);
            let plane = (slice / fk) * rc * rr;
            for (r, row) in values.chunks_exact(l.cols).enumerate() {
                let out = &mut self.data[plane + (r / fr) * rc..][..rc];
                for (block, chunk) in out.iter_mut().zip(row.chunks(fc)) {
                    *block += chunk.iter().sum::<f32>();
                }
            }
            self.filled[slice] = true;
            let k = slice / fk;
            let first = k * fk;
            if self.filled[first..(first + fk).min(l.slices)]
                .iter()
                .all(|f| *f)
            {
                self.divide_plane(k);
            }
        }
        self.filled[slice] = true;
        true
    }

    /// Turns the block sums of plane `k` of the reduced volume into means:
    /// each sum divided by the native voxels its block holds (the last
    /// block of an axis may be incomplete).
    fn divide_plane(&mut self, k: usize) {
        let l = &self.layout;
        let [fc, fr, fk] = self.factors.map(|f| f as usize);
        let (rc, rr, _) = reduced_dims(l, self.factors);
        let held = |i: usize, f: usize, native: usize| f.min(native - i * f);
        let depth = held(k, fk, l.slices);
        let plane = &mut self.data[k * rr * rc..(k + 1) * rr * rc];
        for (r, row) in plane.chunks_exact_mut(rc).enumerate() {
            let height = held(r, fr, l.rows) * depth;
            // Whole blocks share one count; only the last one may differ.
            let whole = (fc * height) as f32;
            let (body, edge) = row.split_at_mut(rc - 1);
            for v in body {
                *v /= whole;
            }
            edge[0] /= (held(rc - 1, fc, l.cols) * height) as f32;
        }
        self.slice_min[k] = smallest(plane);
    }

    pub fn has(&self, slice: usize) -> bool {
        self.filled.get(slice).copied().unwrap_or(false)
    }

    /// Columns, rows and slices of the volume being built (reduced).
    pub fn dims(&self) -> [usize; 3] {
        let (c, r, k) = reduced_dims(&self.layout, self.factors);
        [c, r, k]
    }

    /// Slice of the volume being built that native slice `slice` falls in.
    pub fn plane_of(&self, slice: usize) -> usize {
        slice / self.factors[2].max(1) as usize
    }

    /// The final values of slice `k` of the volume being built (`cols × rows`,
    /// block means of a reduced volume) once every native slice of its block is
    /// in; `None` before, or out of the volume.
    pub fn complete_plane(&self, k: usize) -> Option<&[f32]> {
        let fk = self.factors[2] as usize;
        let first = k.checked_mul(fk)?;
        if self.data.is_empty() || first >= self.layout.slices {
            return None;
        }
        let end = (first + fk).min(self.layout.slices);
        if !self.filled[first..end].iter().all(|f| *f) {
            return None;
        }
        let [c, r, _] = self.dims();
        self.data.get(k * c * r..(k + 1) * c * r)
    }

    /// Number of native slices still to insert.
    pub fn missing(&self) -> usize {
        self.filled.iter().filter(|f| !**f).count()
    }

    /// Number of native slices to insert.
    pub fn slices(&self) -> usize {
        self.layout.slices
    }

    pub fn is_complete(&self) -> bool {
        self.missing() == 0
    }

    /// The volume, once every slice is in.
    pub fn finish(self) -> Result<Volume, VolumeError> {
        if !self.is_complete() {
            return Err(VolumeError::Incomplete);
        }
        // Every plane of blocks was divided by `insert` with its last slice.
        let l = self.layout;
        let grid = reduced_geometry(
            [l.cols, l.rows, l.slices],
            l.first.position,
            [l.first.row_cosines, l.first.col_cosines, l.normal],
            [l.first.col_spacing, l.first.row_spacing, l.slice_spacing],
            self.factors,
        );
        let [cols, rows, slices] = grid.dims;
        let minimum = self.slice_min.iter().fold(f32::INFINITY, |m, &v| m.min(v));
        Ok(Volume {
            cols,
            rows,
            slices,
            origin: grid.origin,
            row_cosines: l.first.row_cosines,
            col_cosines: l.first.col_cosines,
            normal: l.normal,
            col_spacing: grid.spacing[0],
            row_spacing: grid.spacing[1],
            slice_spacing: grid.spacing[2],
            data: self.data,
            minimum: if minimum.is_finite() { minimum } else { 0.0 },
        })
    }
}

/// The grid of a volume reduced by blocks of native voxels: its size, the
/// centre of its voxel (0, 0, 0) and its spacings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReducedGrid {
    /// Columns, rows, slices.
    pub dims: [usize; 3],
    pub origin: Vec3,
    /// Column, row and slice spacings, in mm.
    pub spacing: [f64; 3],
}

/// The reduced grid of `dims` (columns, rows, slices) native voxels, the
/// first at `origin`, along `axes` (row cosines, column cosines, normal)
/// with native `spacing`: the one rule of the builder and of
/// `Volume::reduced_grid`. A reduced voxel stands at the middle of its
/// block, (f − 1) / 2 native voxels from the first one. `factors` are
/// non-zero.
fn reduced_geometry(
    dims: [usize; 3],
    origin: Vec3,
    axes: [Vec3; 3],
    spacing: [f64; 3],
    factors: [u32; 3],
) -> ReducedGrid {
    let [fc, fr, fk] = factors.map(|f| f as usize);
    let [kc, kr, kk] = factors.map(|f| (f - 1) as f64 / 2.0);
    ReducedGrid {
        dims: [
            dims[0].div_ceil(fc),
            dims[1].div_ceil(fr),
            dims[2].div_ceil(fk),
        ],
        origin: origin
            + axes[0].scale(kc * spacing[0])
            + axes[1].scale(kr * spacing[1])
            + axes[2].scale(kk * spacing[2]),
        spacing: [
            spacing[0] * f64::from(factors[0]),
            spacing[1] * f64::from(factors[1]),
            spacing[2] * f64::from(factors[2]),
        ],
    }
}

impl Volume {
    /// The grid of this volume reduced by blocks of `factors` voxels
    /// (columns, rows, slices), as `VolumeBuilder::with_reduction` builds
    /// it; `None` for a zero factor or a size that overflows.
    pub fn reduced_grid(&self, factors: [u32; 3]) -> Option<ReducedGrid> {
        if factors.contains(&0) {
            return None;
        }
        let grid = reduced_geometry(
            [self.cols, self.rows, self.slices],
            self.origin,
            [self.row_cosines, self.col_cosines, self.normal],
            [self.col_spacing, self.row_spacing, self.slice_spacing],
            factors,
        );
        let [c, r, k] = grid.dims.map(|d| d as u64);
        let voxels = c.checked_mul(r)?.checked_mul(k)?;
        usize::try_from(voxels).ok()?;
        Some(grid)
    }

    /// The reduced slices `slices` (reduced indices) of this volume reduced
    /// by `factors`, columns fastest, then rows, then slices: the mean of the
    /// voxels each block holds (an edge block may be incomplete), as the
    /// builder computes them, without holding the reduced volume. Empty for
    /// a zero factor, an overflowing size or slices outside the grid.
    pub fn reduced_slices(&self, factors: [u32; 3], slices: std::ops::Range<usize>) -> Vec<f32> {
        let Some(grid) = self.reduced_grid(factors) else {
            return Vec::new();
        };
        let [rc, rr, rk] = grid.dims;
        if slices.start >= slices.end || slices.end > rk {
            return Vec::new();
        }
        let [fc, fr, fk] = factors.map(|f| f as usize);
        let mut out = Vec::with_capacity(rc * rr * (slices.end - slices.start));
        for k in slices {
            let (k0, k1) = (k * fk, ((k + 1) * fk).min(self.slices));
            for r in 0..rr {
                let (r0, r1) = (r * fr, ((r + 1) * fr).min(self.rows));
                for c in 0..rc {
                    let (c0, c1) = (c * fc, ((c + 1) * fc).min(self.cols));
                    let mut sum = 0.0f64;
                    for kk in k0..k1 {
                        for rr_ in r0..r1 {
                            let row = (kk * self.rows + rr_) * self.cols;
                            sum += self.data[row + c0..row + c1]
                                .iter()
                                .map(|v| f64::from(*v))
                                .sum::<f64>();
                        }
                    }
                    let count = (k1 - k0) * (r1 - r0) * (c1 - c0);
                    out.push((sum / count as f64) as f32);
                }
            }
        }
        out
    }
}

/// Size of the volume of `layout` reduced by `factors`: whole blocks, the
/// last one incomplete when the factor does not divide the size.
fn reduced_dims(layout: &Layout, factors: [u32; 3]) -> (usize, usize, usize) {
    let [fc, fr, fk] = factors.map(|f| f as usize);
    (
        layout.cols.div_ceil(fc),
        layout.rows.div_ceil(fr),
        layout.slices.div_ceil(fk),
    )
}

/// A stack describing the reconstructed images of `plane`: one synthetic
/// single-frame instance per image, with its geometry, copying the patient
/// and study attributes of `template`. Values are already modality values.
pub fn reslice_stack(volume: &Volume, plane: MprPlane, template: &InstanceMeta) -> ImageStack {
    let pixel = template.pixel.clone();
    let instances = (0..volume.slice_count(plane))
        .map(|i| {
            let a = volume.plane_axes(plane);
            let axes = volume.axes();
            let (w, h) = (axes[a.right].1, axes[a.down].1);
            InstanceMeta {
                sop_instance_uid: format!("{}.mpr.{plane:?}.{i}", template.sop_instance_uid),
                instance_number: Some(i as i32 + 1),
                pixel: pixel.clone().map(|p| PixelModule {
                    rows: h as u16,
                    columns: w as u16,
                    number_of_frames: 1,
                    ..p
                }),
                plane: Some(volume.plane_geometry(plane, i)),
                modality_lut: ModalityLut::default(),
                ..template.clone()
            }
        })
        .collect();
    ImageStack::from_series(instances)
}

impl Volume {
    /// Width and height of the images of `plane`.
    pub fn plane_size(&self, plane: MprPlane) -> (usize, usize) {
        self.plane_size_axes(&self.plane_axes(plane))
    }
}

/// Writes the labels of image `index` of `plane` (as from `reslice_labels`)
/// back into the labelmap; returns the voxels that changed.
pub fn write_plane_labels(
    map: &mut Labelmap,
    volume: &Volume,
    plane: MprPlane,
    index: usize,
    labels: &[u8],
) -> Vec<VoxelChange> {
    let a = volume.plane_axes(plane);
    let (w, h) = volume.plane_size(plane);
    if labels.len() != w * h
        || (map.cols, map.rows, map.slices) != (volume.cols, volume.rows, volume.slices)
    {
        return Vec::new();
    }
    let mut changes = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let [c, r, k] = volume.voxel(&a, index, x, y);
            let (before, after) = (map.get(c, r, k), labels[y * w + x]);
            if before != after {
                map.set(c, r, k, after);
                changes.push(VoxelChange {
                    col: c,
                    row: r,
                    slice: k,
                    before,
                    after,
                });
            }
        }
    }
    changes
}

/// Segment labels of a reconstructed image, aligned with `Volume::reslice`.
pub fn reslice_labels(map: &Labelmap, volume: &Volume, plane: MprPlane, index: usize) -> Vec<u8> {
    volume.sample(plane, index, |c, r, k| map.get(c, r, k)).0
}

/// Number of pixels of a `w × h` image, if it fits the address space.
fn pixel_count(w: u32, h: u32) -> Option<usize> {
    usize::try_from(u64::from(w) * u64::from(h)).ok()
}

/// Clamped lower index, offset of its neighbour (0 or 1) and fraction along one axis of `n`
/// voxels, exactly as `Volume::sample_index` computes them.
#[inline(always)]
fn trilinear_axis(x: f64, n: usize) -> (usize, usize, f32) {
    let x = x.clamp(0.0, (n - 1) as f64);
    let i = (x.floor() as usize).min(n.saturating_sub(2));
    let next = usize::from(i + 1 < n);
    (i, next, (x - i as f64) as f32)
}

impl Volume {
    /// Whether the voxels match the dimensions (never sampled otherwise).
    fn has_voxels(&self) -> bool {
        self.cols > 0
            && self.rows > 0
            && self.slices > 0
            && self
                .cols
                .checked_mul(self.rows)
                .and_then(|n| n.checked_mul(self.slices))
                == Some(self.data.len())
    }

    /// Continuous voxel index change of a patient displacement `d`.
    fn voxel_step(&self, d: Vec3) -> [f64; 3] {
        [
            d.dot(self.row_cosines) / self.col_spacing,
            d.dot(self.col_cosines) / self.row_spacing,
            d.dot(self.normal) / self.slice_spacing,
        ]
    }

    /// Pixels `lo..hi` of a row of `cols` pixels, starting at voxel indices `v0` and moving by
    /// `s` per pixel, that lie within the voxels' footprint (`inside`).
    fn row_span(&self, v0: [f64; 3], s: [f64; 3], cols: usize) -> (usize, usize) {
        if cols == 0 || !v0.iter().chain(&s).all(|x| x.is_finite()) {
            return (0, 0);
        }
        let n = [self.cols, self.rows, self.slices];
        let (mut lo, mut hi) = (0.0f64, cols as f64 - 1.0);
        for a in 0..3 {
            let (min, max) = (-0.5, n[a] as f64 - 0.5);
            if s[a].abs() < 1e-12 {
                if v0[a] < min || v0[a] > max {
                    return (0, 0);
                }
                continue;
            }
            let (t0, t1) = ((min - v0[a]) / s[a], (max - v0[a]) / s[a]);
            lo = lo.max(t0.min(t1));
            hi = hi.min(t0.max(t1));
        }
        if hi < lo {
            return (0, 0);
        }
        let lo = lo.ceil().max(0.0) as usize;
        let hi = ((hi.floor().max(-1.0) + 1.0) as usize).min(cols);
        (lo.min(hi), hi)
    }

    /// Trilinear values (as `sample_index`) of the pixels of a row starting at patient point
    /// `start`, `step` apart, that lie within the voxels' footprint: written to `out[lo..hi]`,
    /// `(lo, hi)` returned; the other pixels are left as they are. The incremental loop of
    /// task 0 of BF-04: voxel indices of the first pixel, a constant step, the span solved once.
    pub(crate) fn sample_row(&self, start: Vec3, step: Vec3, out: &mut [f32]) -> (usize, usize) {
        if !self.has_voxels() {
            return (0, 0);
        }
        let data = &self.data[..];
        let (nc, nr, nk) = (self.cols, self.rows, self.slices);
        let plane_stride = nc * nr;
        let v = self.world_to_voxel(start);
        let v0 = [v.0, v.1, v.2];
        let s = self.voxel_step(step);
        let (lo, hi) = self.row_span(v0, s, out.len());
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        for (i, o) in out[lo..hi].iter_mut().enumerate() {
            let x = (lo + i) as f64;
            let (c, dc, fc) = trilinear_axis(v0[0] + x * s[0], nc);
            let (r, dr, fr) = trilinear_axis(v0[1] + x * s[1], nr);
            let (k, dk, fk) = trilinear_axis(v0[2] + x * s[2], nk);
            let base = (k * nr + r) * nc + c;
            let (dr, dk) = (dr * nc, dk * plane_stride);
            let at = |o: usize| data[base + o];
            let p0 = lerp(lerp(at(0), at(dc), fc), lerp(at(dr), at(dr + dc), fc), fr);
            let p1 = lerp(
                lerp(at(dk), at(dk + dc), fc),
                lerp(at(dk + dr), at(dk + dr + dc), fc),
                fr,
            );
            *o = lerp(p0, p1, fk);
        }
        (lo, hi)
    }

    /// Linear voxel index of pixel (0, 0) of image `index` of the planes of axes `a`, and the
    /// signed index steps of one pixel right and one pixel down; `None` past the last image.
    fn lattice_walk(&self, a: &PlaneAxes, index: usize) -> Option<(usize, isize, isize)> {
        let axes = self.axes();
        let len = |i: usize| axes[i].1;
        if index >= len(a.fixed) || len(a.right) == 0 || len(a.down) == 0 {
            return None;
        }
        let stride = [1, self.cols, self.cols * self.rows];
        let first = |axis: usize, flip: bool| if flip { len(axis) - 1 } else { 0 };
        let fixed = if a.flip_fixed {
            len(a.fixed) - 1 - index
        } else {
            index
        };
        let base = fixed * stride[a.fixed]
            + first(a.right, a.flip_right) * stride[a.right]
            + first(a.down, a.flip_down) * stride[a.down];
        let signed = |axis: usize, flip: bool| {
            let s = stride[axis] as isize;
            if flip { -s } else { s }
        };
        Some((
            base,
            signed(a.right, a.flip_right),
            signed(a.down, a.flip_down),
        ))
    }

    /// Image `index` of `grid` as `(values, width, height)`: on `PlaneGrid::Lattice` the
    /// voxels as they are (exactly `reslice` at the identity), on `PlaneGrid::Oblique`
    /// trilinear samples (`sample_linear`, by the incremental loop), the volume's `minimum`
    /// outside it. Empty when the image does not fit the address space.
    pub fn reslice_grid(&self, grid: &PlaneGrid, index: usize) -> (Vec<f32>, u32, u32) {
        let (w, h) = grid.size(self);
        let Some(n) = pixel_count(w, h) else {
            return (Vec::new(), 0, 0);
        };
        let mut out = vec![0.0; n];
        self.reslice_grid_rows(grid, index, 0..h, &mut out);
        (out, w, h)
    }

    /// Rows `rows` of `reslice_grid(grid, index)` into `out` (`rows.len() × width` values),
    /// for work split in steps (`max(1, 2¹⁷ / width)` rows per step, task 0 of BF-04);
    /// `false`, and nothing written, when the rows pass the image or `out` has another size.
    pub fn reslice_grid_rows(
        &self,
        grid: &PlaneGrid,
        index: usize,
        rows: std::ops::Range<u32>,
        out: &mut [f32],
    ) -> bool {
        let (w, h) = grid.size(self);
        let wide = w as usize;
        if rows.start > rows.end
            || rows.end > h
            || pixel_count(w, rows.end - rows.start) != Some(out.len())
        {
            return false;
        }
        let fill = self.minimum;
        match *grid {
            PlaneGrid::Lattice { axes, .. } => {
                let walk = self
                    .lattice_walk(&axes, index)
                    .filter(|_| self.has_voxels());
                let Some((base, dx, dy)) = walk else {
                    out.fill(fill);
                    return true;
                };
                for (row, y) in out.chunks_exact_mut(wide.max(1)).zip(rows) {
                    let start = base as isize + y as isize * dy;
                    for (x, o) in row.iter_mut().enumerate() {
                        *o = self.data[(start + x as isize * dx) as usize];
                    }
                }
            }
            PlaneGrid::Oblique {
                origin,
                right,
                down,
                normal,
                spacing,
                step,
                ..
            } => {
                let plane = origin + normal.scale(index as f64 * step);
                let along = right.scale(spacing);
                for (row, y) in out.chunks_exact_mut(wide.max(1)).zip(rows) {
                    let start = plane + down.scale(f64::from(y) * spacing);
                    let (lo, hi) = self.sample_row(start, along, row);
                    row[..lo].fill(fill);
                    row[hi..].fill(fill);
                }
            }
        }
        true
    }
}

impl Volume {
    /// Image `index` of `grid` projected through `slab` (the oracle of the slabs of BF-04):
    /// modality values combined by `slab.mode` within `±thickness / 2` along the normal,
    /// bounds included (`mpr::SLAB_TOLERANCE_MM`). On `PlaneGrid::Lattice`, the whole images
    /// of the grid within the slab (`mpr::lattice_slab_images`: one in `k` past
    /// `MAX_SLAB_HALF_SAMPLES` per side), as they are (no interpolation; images past the
    /// volume's ends do not count); on `PlaneGrid::Oblique`, trilinear planes at
    /// `mpr::slab_offsets(thickness, step)` (the grid's step), samples outside the volume
    /// left out, the volume's `minimum` where none is inside. A slab no thicker than the step
    /// gives `reslice_grid` exactly. Empty when the image does not fit the address space.
    pub fn slab_plane(&self, grid: &PlaneGrid, index: usize, slab: Slab) -> Vec<f32> {
        let (w, h) = grid.size(self);
        let Some(n) = pixel_count(w, h) else {
            return Vec::new();
        };
        let mut out = vec![0.0; n];
        self.slab_plane_rows(grid, index, slab, 0..h, &mut out);
        out
    }

    /// Rows `rows` of `slab_plane(grid, index, slab)` into `out` (`rows.len() × width`
    /// values), for work split in steps (`max(1, 2¹⁸ / (width × planes))` rows per step, task
    /// 0 of BF-04); `false`, and nothing written, when the rows pass the image or `out` has
    /// another size.
    pub fn slab_plane_rows(
        &self,
        grid: &PlaneGrid,
        index: usize,
        slab: Slab,
        rows: std::ops::Range<u32>,
        out: &mut [f32],
    ) -> bool {
        let step = grid.step(self);
        let offsets = slab_offsets(slab.thickness_mm, step);
        if !slab.is_active(step) || offsets.len() < 2 {
            return self.reslice_grid_rows(grid, index, rows, out);
        }
        let (w, h) = grid.size(self);
        if rows.start > rows.end
            || rows.end > h
            || pixel_count(w, rows.end - rows.start) != Some(out.len())
        {
            return false;
        }
        let wide = w as usize;
        match *grid {
            PlaneGrid::Lattice { .. } => {
                let count = grid.count(self);
                if index >= count {
                    out.fill(self.minimum);
                    return true;
                }
                let images: Vec<Vec<f32>> =
                    lattice_slab_images(index, count, step, slab.thickness_mm)
                        .into_iter()
                        .map(|j| {
                            let mut image = vec![0.0; out.len()];
                            self.reslice_grid_rows(grid, j, rows.clone(), &mut image);
                            image
                        })
                        .collect();
                let refs: Vec<&[f32]> = images.iter().map(Vec::as_slice).collect();
                combine_frames(&refs, slab.mode, out);
            }
            PlaneGrid::Oblique {
                origin,
                right,
                down,
                normal,
                spacing,
                step,
                ..
            } => {
                let along = right.scale(spacing);
                let mut row = vec![0.0; wide];
                let mut folds = RowFolds::new(slab.mode, out.len());
                for (r, y) in rows.clone().enumerate() {
                    let start = origin
                        + normal.scale(index as f64 * step)
                        + down.scale(f64::from(y) * spacing);
                    for &d in &offsets {
                        let (lo, hi) = self.sample_row(start + normal.scale(d), along, &mut row);
                        folds.push(r * wide + lo, &row[lo..hi]);
                    }
                }
                folds.finish(out, self.minimum);
            }
        }
        true
    }
}

/// Patient point of the centre of pixel `(x, y)` of image `index` of an oblique grid.
fn oblique_pixel(grid: &PlaneGrid, index: usize, x: usize, y: usize) -> Option<Vec3> {
    match *grid {
        PlaneGrid::Oblique {
            origin,
            right,
            down,
            normal,
            spacing,
            step,
            ..
        } => Some(
            origin
                + right.scale(x as f64 * spacing)
                + down.scale(y as f64 * spacing)
                + normal.scale(index as f64 * step),
        ),
        PlaneGrid::Lattice { .. } => None,
    }
}

/// Segment labels of image `index` of `grid`, aligned with `Volume::reslice_grid`: the voxels
/// as they are on a lattice grid (`reslice_labels` at the identity), the nearest voxel's label
/// on an oblique one (`Volume::nearest_voxel`), 0 outside the volume, past the last image or
/// when the labelmap does not match the volume.
pub fn reslice_labels_grid(
    map: &Labelmap,
    volume: &Volume,
    grid: &PlaneGrid,
    index: usize,
) -> Vec<u8> {
    let (w, h) = grid.size(volume);
    let Some(n) = pixel_count(w, h) else {
        return Vec::new();
    };
    if (map.cols, map.rows, map.slices) != (volume.cols, volume.rows, volume.slices)
        || index >= grid.count(volume)
    {
        return vec![0; n];
    }
    match grid {
        PlaneGrid::Lattice { axes, .. } => {
            volume
                .sample_axes(axes, index, |c, r, k| map.get(c, r, k))
                .0
        }
        PlaneGrid::Oblique { .. } => {
            let (w, h) = (w as usize, h as usize);
            let mut labels = vec![0; n];
            for y in 0..h {
                for x in 0..w {
                    if let Some([c, r, k]) =
                        oblique_pixel(grid, index, x, y).and_then(|p| volume.nearest_voxel(p))
                    {
                        labels[y * w + x] = map.get(c, r, k);
                    }
                }
            }
            labels
        }
    }
}

/// Writes the labels of image `index` of `grid` (as from `reslice_labels_grid`) back into the
/// labelmap; returns the voxels that changed, each once (`before` the label it had, `after` the
/// one it has now). On a lattice grid each pixel is its voxel (`write_plane_labels` at the
/// identity). On an oblique grid a pixel writes its nearest voxel only when its label differs
/// from that voxel's label before the call (a pixel left as it was never undoes a painted
/// neighbour that shares its voxel), the last such pixel winning; pixels outside the volume
/// write nothing. Nothing is written for labels of another size, an image past the last one or
/// a labelmap that does not match the volume.
pub fn write_plane_labels_grid(
    map: &mut Labelmap,
    volume: &Volume,
    grid: &PlaneGrid,
    index: usize,
    labels: &[u8],
) -> Vec<VoxelChange> {
    let (w, h) = grid.size(volume);
    if pixel_count(w, h) != Some(labels.len())
        || (map.cols, map.rows, map.slices) != (volume.cols, volume.rows, volume.slices)
        || index >= grid.count(volume)
    {
        return Vec::new();
    }
    let (w, h) = (w as usize, h as usize);
    match grid {
        PlaneGrid::Lattice { axes, .. } => {
            let mut changes = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let [c, r, k] = volume.voxel(axes, index, x, y);
                    let (before, after) = (map.get(c, r, k), labels[y * w + x]);
                    if before != after {
                        map.set(c, r, k, after);
                        changes.push(VoxelChange {
                            col: c,
                            row: r,
                            slice: k,
                            before,
                            after,
                        });
                    }
                }
            }
            changes
        }
        PlaneGrid::Oblique { .. } => {
            let mut changes: Vec<VoxelChange> = Vec::new();
            let mut seen = std::collections::HashMap::new();
            for y in 0..h {
                for x in 0..w {
                    let after = labels[y * w + x];
                    let Some([c, r, k]) =
                        oblique_pixel(grid, index, x, y).and_then(|p| volume.nearest_voxel(p))
                    else {
                        continue;
                    };
                    // The map is only written below: `get` is the label before the call.
                    let before = map.get(c, r, k);
                    if before == after {
                        continue;
                    }
                    match seen.entry((c, r, k)) {
                        std::collections::hash_map::Entry::Occupied(e) => {
                            let change: &mut VoxelChange = &mut changes[*e.get()];
                            change.after = after;
                        }
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(changes.len());
                            changes.push(VoxelChange {
                                col: c,
                                row: r,
                                slice: k,
                                before,
                                after,
                            });
                        }
                    }
                }
            }
            changes.retain(|c| c.before != c.after);
            for c in &changes {
                map.set(c.col, c.row, c.slice, c.after);
            }
            changes
        }
    }
}

/// A stack describing the images of `grid` (as `reslice_stack`): one synthetic single-frame
/// instance per image, its geometry by `mpr::plane_geometry`, modality values (identity
/// modality LUT). The identity's grid of a plane gives exactly `reslice_stack` (same SOP
/// Instance UIDs `<sop>.mpr.<Plane>.<i>`); any other grid names its images
/// `<sop>.mpr.<Plane>.g<generation>.<i>` (decision 2 of BF-04), so that an orientation's images
/// never take the identity's or another generation's names.
pub fn reslice_stack_grid(
    volume: &Volume,
    grid: &PlaneGrid,
    template: &InstanceMeta,
    generation: u64,
) -> ImageStack {
    let plane = grid.plane();
    let identity = PlaneGrid::Lattice {
        plane,
        axes: volume.plane_axes(plane),
    };
    if *grid == identity {
        return reslice_stack(volume, plane, template);
    }
    let (w, h) = grid.size(volume);
    let side = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
    let pixel = template.pixel.clone().map(|p| PixelModule {
        rows: side(h),
        columns: side(w),
        number_of_frames: 1,
        ..p
    });
    let instances = (0..grid.count(volume))
        .map(|i| InstanceMeta {
            sop_instance_uid: format!(
                "{}.mpr.{plane:?}.g{generation}.{i}",
                template.sop_instance_uid
            ),
            instance_number: Some(i32::try_from(i + 1).unwrap_or(i32::MAX)),
            pixel: pixel.clone(),
            plane: Some(crate::mpr::plane_geometry(volume, grid, i, None)),
            modality_lut: ModalityLut::default(),
            ..template.clone()
        })
        .collect();
    ImageStack::from_series(instances)
}

#[cfg(test)]
impl Volume {
    /// A volume of this geometry without voxels, for geometry tests only (never sampled):
    /// `dims` and `spacings` are (columns, rows, slices).
    pub(crate) fn geometry_only(
        dims: [usize; 3],
        origin: Vec3,
        [row_cosines, col_cosines, normal]: [Vec3; 3],
        spacings: [f64; 3],
    ) -> Volume {
        Volume {
            cols: dims[0],
            rows: dims[1],
            slices: dims[2],
            origin,
            row_cosines,
            col_cosines,
            normal,
            col_spacing: spacings[0],
            row_spacing: spacings[1],
            slice_spacing: spacings[2],
            data: Vec::new(),
            minimum: 0.0,
        }
    }

    /// A volume of this geometry whose voxel at patient point `p` is `value(p)`.
    pub(crate) fn from_fn(
        dims: [usize; 3],
        origin: Vec3,
        axes: [Vec3; 3],
        spacings: [f64; 3],
        value: impl Fn(Vec3) -> f32,
    ) -> Volume {
        let mut v = Volume::geometry_only(dims, origin, axes, spacings);
        let [cols, rows, slices] = dims;
        v.data = (0..cols * rows * slices)
            .map(|i| {
                let (c, r, k) = (i % cols, (i / cols) % rows, i / (cols * rows));
                value(v.voxel_to_world((c as f64, r as f64, k as f64)))
            })
            .collect();
        let m = smallest(&v.data);
        v.minimum = if m.is_finite() { m } else { 0.0 };
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::seg::Labelmap;
    use crate::stack::ImageStack;
    use crate::study::{InstanceMeta, sort_instances};
    use serde_json::json;

    /// 4 columns × 3 rows, PixelSpacing 0.5 (rows) \ 0.8 (columns), slices at `z`.
    /// One multi-frame RT Dose-like instance of `offsets.len()` frames of
    /// 3 × 2 pixels of 2 mm, from z = 4, with grid offsets `offsets`.
    fn dose_instance(sop: &str, offsets: &[f64]) -> InstanceMeta {
        InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": [sop]},
                "00280008": {"vr": "IS", "Value": [offsets.len()]},
                "00280009": {"vr": "AT", "Value": ["3004000C"]},
                "3004000C": {"vr": "DS", "Value": offsets},
                "00280010": {"vr": "US", "Value": [2]},
                "00280011": {"vr": "US", "Value": [3]},
                "00280100": {"vr": "US", "Value": [32]},
                "00200032": {"vr": "DS", "Value": [0.0, 0.0, 4.0]},
                "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                "00280030": {"vr": "DS", "Value": [2.0, 2.0]}
            }))
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn multiframe_dose_makes_a_volume() {
        let s = ImageStack::from_series(vec![dose_instance("d", &[0.0, 3.0, 6.0, 9.0, 12.0])]);
        let frames: Vec<Vec<f32>> = (0..5).map(|k| vec![k as f32; 6]).collect();
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        let v = Volume::from_stack(&s, &refs, 1 << 20).unwrap();
        assert_eq!((v.cols, v.rows, v.slices), (3, 2, 5));
        assert!((v.slice_spacing - 3.0).abs() < 1e-9);
        assert_eq!(v.sample_linear(Vec3::new(2.0, 0.0, 10.0)), Some(2.0));
        assert_eq!(v.sample_linear(Vec3::new(2.0, 0.0, 11.5)), Some(2.5));
    }

    #[test]
    fn volume_of_one_instance_ignores_the_others() {
        let s = ImageStack::from_series(vec![
            dose_instance("a", &[0.0, 3.0, 6.0]),
            dose_instance("b", &[0.0, 3.0, 6.0]),
        ]);
        assert!(Volume::validate(&s, 1 << 20).is_err());
        let range = s.frames_of(1);
        assert_eq!(range, 3..6);
        Volume::validate_frames(&s, range.clone(), 1 << 20).unwrap();
        let mut b = VolumeBuilder::for_frames(&s, range, 1 << 20).unwrap();
        for k in 0..3 {
            assert!(b.insert(k, &[10.0 + k as f32; 6]));
        }
        assert!(!b.insert(3, &[0.0; 6]));
        let v = b.finish().unwrap();
        assert_eq!(v.slices, 3);
        assert_eq!(v.value_range(), (10.0, 12.0));
    }

    #[test]
    fn volume_refuses_palette_color() {
        let mut s = stack(&[0.0, 1.0, 2.0, 3.0], 1.0, None);
        for m in &mut s.instances {
            if let Some(p) = m.pixel.as_mut() {
                p.photometric = crate::study::Photometric::PaletteColor;
            }
        }
        assert_eq!(
            Volume::validate(&s, 1 << 20),
            Err(VolumeError::Irregular("images couleur".into()))
        );
    }

    #[test]
    fn irregular_grid_offsets_are_refused() {
        let s = ImageStack::from_series(vec![dose_instance("d", &[0.0, 3.0, 7.0])]);
        assert!(matches!(
            Volume::validate(&s, 1 << 20),
            Err(VolumeError::Irregular(_))
        ));
    }

    #[test]
    fn multiframe_without_frame_geometry_is_refused() {
        let mut m = dose_instance("d", &[0.0, 3.0, 6.0]);
        m.raw = DicomJson::from_value(json!({})).unwrap();
        let s = ImageStack::from_series(vec![m]);
        assert_eq!(
            Volume::validate(&s, 1 << 20),
            Err(VolumeError::Irregular(
                "images multiframes sans géométrie par image".into()
            ))
        );
    }

    fn stack(
        z: &[f64],
        col_cos_y: f64,
        orientation_override: Option<(usize, [f64; 6])>,
    ) -> ImageStack {
        let mut instances: Vec<InstanceMeta> = z
            .iter()
            .enumerate()
            .map(|(k, &z)| {
                let iop = match orientation_override {
                    Some((i, o)) if i == k => o.to_vec(),
                    _ => vec![1.0, 0.0, 0.0, 0.0, col_cos_y, 0.0],
                };
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00280010": {"vr": "US", "Value": [3]},
                        "00280011": {"vr": "US", "Value": [4]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [0.0, 0.0, z]},
                        "00200037": {"vr": "DS", "Value": iop},
                        "00280030": {"vr": "DS", "Value": [0.5, 0.8]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    /// Frame values encoding the source position: `c + 10 r + 100 × z-index`.
    fn frames(stack: &ImageStack) -> Vec<Vec<f32>> {
        (0..stack.len())
            .map(|k| {
                let z_index = (stack.meta(k).plane.unwrap().position.z / 2.0).round() as f32;
                (0..12)
                    .map(|i| (i % 4) as f32 + 10.0 * (i / 4) as f32 + 100.0 * z_index)
                    .collect()
            })
            .collect()
    }

    fn volume(stack: &ImageStack) -> Result<Volume, VolumeError> {
        let frames = frames(stack);
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        Volume::from_stack(stack, &refs, 1 << 20)
    }

    const Z: [f64; 5] = [0.0, 2.0, 4.0, 6.0, 8.0];

    #[test]
    fn axial_reslice_is_the_native_slice() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        assert_eq!(v.slice_count(MprPlane::Axial), 5);
        let (values, w, h) = v.reslice(MprPlane::Axial, 3);
        assert_eq!((w, h), (4, 3));
        assert_eq!(values, frames(&s)[3]);
    }

    #[test]
    fn reslice_planes_have_physical_spacing() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let coronal = v.plane_geometry(MprPlane::Coronal, 1);
        assert_eq!((coronal.col_spacing, coronal.row_spacing), (0.8, 2.0));
        let sagittal = v.plane_geometry(MprPlane::Sagittal, 2);
        assert_eq!((sagittal.col_spacing, sagittal.row_spacing), (0.5, 2.0));
        assert_eq!(v.reslice(MprPlane::Coronal, 1).1, 4);
        assert_eq!(v.reslice(MprPlane::Sagittal, 2).1, 3);
        // Each reconstructed pixel sits where its source voxel is.
        let (values, _, _) = v.reslice(MprPlane::Sagittal, 2);
        let world = sagittal.pixel_to_world(1.0, 0.0);
        let z_index = (world.z / 2.0).round();
        assert_eq!(values[1], 2.0 + 10.0 * 1.0 + 100.0 * z_index as f32);
        assert!((world.x - 2.0 * 0.8).abs() < 1e-9 && (world.y - 0.5).abs() < 1e-9);
    }

    #[test]
    fn coronal_head_up_whatever_stack_order() {
        for col_cos_y in [1.0, -1.0] {
            let s = stack(&Z, col_cos_y, None);
            let v = volume(&s).unwrap();
            let plane = v.plane_geometry(MprPlane::Coronal, 0);
            // Image rows go towards the feet: the first row is the highest slice.
            assert!(plane.col_cosines.z < 0.0, "{col_cos_y}");
            let (values, _, _) = v.reslice(MprPlane::Coronal, 0);
            assert_eq!(values[1] as i32 % 10, 1);
            assert_eq!(
                values[1] as i32 / 100,
                4,
                "row 0 shows z = 8 mm ({col_cos_y})"
            );
        }
    }

    #[test]
    fn rejects_irregular_spacing() {
        let s = stack(&[0.0, 2.0, 4.0, 7.0, 8.0], 1.0, None);
        assert!(matches!(volume(&s), Err(VolumeError::Irregular(_))));
    }

    #[test]
    fn rejects_mixed_orientation() {
        let s = stack(&Z, 1.0, Some((2, [1.0, 0.0, 0.0, 0.0, 0.0, -1.0])));
        assert!(matches!(volume(&s), Err(VolumeError::Irregular(_))));
    }

    #[test]
    fn volume_over_budget_is_refused() {
        let s = stack(&Z, 1.0, None);
        let f = frames(&s);
        let refs: Vec<&[f32]> = f.iter().map(Vec::as_slice).collect();
        assert_eq!(
            Volume::from_stack(&s, &refs, 100).unwrap_err(),
            VolumeError::TooLarge { bytes: 240 }
        );
        assert_eq!(
            Volume::from_stack(&s, &refs[..4], 1 << 20).unwrap_err(),
            VolumeError::Incomplete
        );
    }

    #[test]
    fn huge_volume_is_refused_without_wrapping() {
        // 2048 × 2048 × 256 × 4 bytes is exactly 2³²: a 32-bit product
        // would wrap to 0 and pass a 512 MiB budget.
        let instances: Vec<InstanceMeta> = (0..256)
            .map(|k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00280010": {"vr": "US", "Value": [2048]},
                        "00280011": {"vr": "US", "Value": [2048]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [0.0, 0.0, 2.0 * f64::from(k)]},
                        "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]},
                        "00280030": {"vr": "DS", "Value": [0.5, 0.5]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        let s = ImageStack::from_series(instances);
        assert!(matches!(
            Volume::validate(&s, 512 << 20),
            Err(VolumeError::TooLarge { .. })
        ));
        assert!(matches!(
            VolumeBuilder::new(&s, 512 << 20),
            Err(VolumeError::TooLarge { .. })
        ));
        assert_eq!(
            voxel_bytes(2048, 2048, 256),
            usize::try_from(4u64 << 30).ok()
        );
        assert_eq!(voxel_bytes(4, 3, 5), Some(240));
    }

    #[test]
    fn index_of_world_point() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let world = s.meta(3).plane.unwrap().pixel_to_world(2.0, 1.0);
        assert_eq!(v.index_of(MprPlane::Axial, world), Some(3));
        assert_eq!(v.index_of(MprPlane::Coronal, world), Some(1));
        assert_eq!(v.index_of(MprPlane::Sagittal, world), Some(2));
        assert_eq!(
            v.index_of(
                MprPlane::Axial,
                world + crate::geometry::Vec3::new(0.0, 0.0, 100.0)
            ),
            None
        );
    }

    #[test]
    fn reslice_stack_describes_reconstructed_images() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let r = reslice_stack(&v, MprPlane::Sagittal, s.meta(0));
        assert_eq!(r.len(), 4);
        let m = r.meta(2);
        let pixel = m.pixel.as_ref().unwrap();
        assert_eq!(
            (pixel.columns, pixel.rows, pixel.number_of_frames),
            (3, 5, 1)
        );
        assert_eq!(m.plane, Some(v.plane_geometry(MprPlane::Sagittal, 2)));
        assert_eq!(m.modality_lut, crate::image::ModalityLut::default());
        assert_ne!(m.sop_instance_uid, r.meta(1).sop_instance_uid);
        assert_eq!(m.study_uid, s.meta(0).study_uid);
    }

    /// Sagittal acquisition: rows run head→feet, columns anterior→posterior,
    /// slices along x. 4 columns × 3 rows, 5 slices 2 mm apart.
    fn sagittal_stack() -> ImageStack {
        let mut instances: Vec<InstanceMeta> = (0..5)
            .map(|k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00280010": {"vr": "US", "Value": [3]},
                        "00280011": {"vr": "US", "Value": [4]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [2.0 * k as f64, 0.0, 0.0]},
                        "00200037": {"vr": "DS", "Value": [0, 1, 0, 0, 0, -1]},
                        "00280030": {"vr": "DS", "Value": [0.5, 0.8]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    /// Frame values encoding the voxel's patient position, rounded.
    fn position_frames(stack: &ImageStack) -> Vec<Vec<f32>> {
        (0..stack.len())
            .map(|k| {
                let p = stack.meta(k).plane.unwrap();
                (0..12)
                    .map(|i| {
                        let w = p.pixel_to_world((i % 4) as f64, (i / 4) as f64);
                        (w.x * 10.0).round() as f32 * 1e6
                            + (w.y * 10.0).round() as f32 * 1e3
                            + (w.z * 10.0).round() as f32
                    })
                    .collect()
            })
            .collect()
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).norm() < 1e-9
    }

    #[test]
    fn planes_follow_patient_axes_for_any_acquisition() {
        for s in [
            stack(&Z, 1.0, None),
            stack(&Z, -1.0, None),
            sagittal_stack(),
        ] {
            let f = position_frames(&s);
            let refs: Vec<&[f32]> = f.iter().map(Vec::as_slice).collect();
            let v = Volume::from_stack(&s, &refs, 1 << 20).unwrap();
            let expect = [
                (
                    MprPlane::Axial,
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                ),
                (
                    MprPlane::Coronal,
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(0.0, 0.0, -1.0),
                ),
                (
                    MprPlane::Sagittal,
                    Vec3::new(0.0, 1.0, 0.0),
                    Vec3::new(0.0, 0.0, -1.0),
                ),
            ];
            for (plane, right, down) in expect {
                for index in [0, v.slice_count(plane) - 1] {
                    let g = v.plane_geometry(plane, index);
                    assert!(
                        close(g.row_cosines, right) && close(g.col_cosines, down),
                        "{plane:?}"
                    );
                    // Every reconstructed pixel shows the voxel at its geometric position.
                    let (values, w, h) = v.reslice(plane, index);
                    for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                        let p = g.pixel_to_world(f64::from(x), f64::from(y));
                        let code = (p.x * 10.0).round() as f32 * 1e6
                            + (p.y * 10.0).round() as f32 * 1e3
                            + (p.z * 10.0).round() as f32;
                        assert_eq!(
                            values[(y * w + x) as usize],
                            code,
                            "{plane:?} {index} ({x},{y})"
                        );
                    }
                    assert_eq!(v.index_of(plane, g.pixel_to_world(0.0, 0.0)), Some(index));
                }
            }
        }
    }

    #[test]
    fn validate_checks_metadata_before_frames_arrive() {
        let s = stack(&Z, 1.0, None);
        assert_eq!(Volume::validate(&s, 1 << 20), Ok(()));
        assert_eq!(
            Volume::validate(&s, 100),
            Err(VolumeError::TooLarge { bytes: 240 })
        );
        let irregular = stack(&[0.0, 2.0, 4.0, 7.0, 8.0], 1.0, None);
        assert!(matches!(
            Volume::validate(&irregular, 1 << 20),
            Err(VolumeError::Irregular(_))
        ));
        let two = stack(&[0.0, 2.0], 1.0, None);
        assert!(matches!(
            Volume::validate(&two, 1 << 20),
            Err(VolumeError::Irregular(_))
        ));
    }

    #[test]
    fn moving_a_point_to_another_image_keeps_the_other_coordinates() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let p = s.meta(1).plane.unwrap().pixel_to_world(2.0, 1.0);
        let q = v.move_to_index(MprPlane::Axial, p, 4);
        assert_eq!(v.index_of(MprPlane::Axial, q), Some(4));
        assert_eq!(
            v.index_of(MprPlane::Coronal, q),
            v.index_of(MprPlane::Coronal, p)
        );
        assert_eq!(
            v.index_of(MprPlane::Sagittal, q),
            v.index_of(MprPlane::Sagittal, p)
        );
    }

    #[test]
    fn labelmap_reslice_matches_image_reslice() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let mut map = Labelmap::new(4, 3, 5);
        map.set(1, 2, 4, 7);
        let labels = reslice_labels(&map, &v, MprPlane::Coronal, 2);
        let (values, w, _) = v.reslice(MprPlane::Coronal, 2);
        let i = labels.iter().position(|&l| l == 7).unwrap();
        assert_eq!(values[i], 1.0 + 20.0 + 400.0);
        assert_eq!(i % w as usize, 1);
    }

    #[test]
    fn labels_painted_on_a_plane_go_back_to_their_voxels() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let mut map = Labelmap::new(v.cols, v.rows, v.slices);
        for plane in [MprPlane::Axial, MprPlane::Coronal, MprPlane::Sagittal] {
            let (w, h) = v.plane_size(plane);
            let mut labels = reslice_labels(&map, &v, plane, 1);
            assert_eq!(labels.len(), w * h);
            labels[w + 1] = 7;
            let changes = write_plane_labels(&mut map, &v, plane, 1, &labels);
            assert_eq!(changes.len(), 1, "{plane:?}");
            assert_eq!(reslice_labels(&map, &v, plane, 1), labels);
            let c = changes[0];
            assert_eq!(
                (c.before, c.after, map.get(c.col, c.row, c.slice)),
                (0, 7, 7)
            );
            map.set(c.col, c.row, c.slice, 0);
        }
        assert!(write_plane_labels(&mut map, &v, MprPlane::Axial, 0, &[1]).is_empty());
    }

    /// Value of the test frames at continuous voxel indices (linear in each axis).
    fn linear_value(c: f64, r: f64, k: f64) -> f32 {
        (c + 10.0 * r + 100.0 * k) as f32
    }

    #[test]
    fn builder_completes_whatever_the_insertion_order() {
        let s = stack(&Z, 1.0, None);
        let f = frames(&s);
        let mut b = VolumeBuilder::new(&s, 1 << 20).unwrap();
        for k in [4, 0, 2, 2, 1] {
            assert!(b.insert(k, &f[k]));
        }
        assert_eq!((b.missing(), b.is_complete(), b.has(3)), (1, false, false));
        assert!(b.insert(3, &f[3]));
        assert!(b.is_complete());
        assert_eq!(b.finish().unwrap(), volume(&s).unwrap());
    }

    #[test]
    fn builder_keeps_the_smallest_value() {
        let s = grid_stack(4, 3, 4, 1.0);
        let frame = |k: usize, low: f32| -> Vec<f32> {
            (0..12)
                .map(|i| if i == 5 { low } else { (k * 10 + i) as f32 })
                .collect()
        };
        let mut b = VolumeBuilder::new(&s, 1 << 20).unwrap();
        // A slice inserted again replaces its values, its minimum too.
        assert!(b.insert(2, &frame(2, -50.0)));
        assert!(b.insert(2, &frame(2, 3.0)));
        for k in [0, 1, 3] {
            assert!(b.insert(k, &frame(k, f32::NAN)));
        }
        let v = b.finish().unwrap();
        assert_eq!(v.minimum(), 0.0);
        assert_eq!(v.minimum(), v.value_range().0);
        // Reduced: the smallest block mean.
        let mut b = VolumeBuilder::reduced(&s, 1 << 20, [2, 1, 2]).unwrap();
        for k in 0..4 {
            assert!(b.insert(k, &frame(k, -40.0)));
        }
        let v = b.finish().unwrap();
        assert_eq!(v.minimum(), v.value_range().0);
        assert!(v.minimum() < 0.0);
    }

    #[test]
    fn builder_refuses_a_frame_of_the_wrong_size() {
        let s = stack(&Z, 1.0, None);
        let mut b = VolumeBuilder::new(&s, 1 << 20).unwrap();
        assert!(!b.insert(0, &[0.0; 5]));
        assert!(!b.insert(9, &[0.0; 12]));
        assert_eq!(b.missing(), 5);
    }

    #[test]
    fn unfinished_builder_is_incomplete() {
        let s = stack(&Z, 1.0, None);
        let mut b = VolumeBuilder::new(&s, 1 << 20).unwrap();
        b.insert(0, &frames(&s)[0]);
        assert_eq!(b.finish().unwrap_err(), VolumeError::Incomplete);
    }

    #[test]
    fn sample_at_voxel_centres_is_the_voxel_value() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let world = s.meta(3).plane.unwrap().pixel_to_world(1.0, 2.0);
        assert_eq!(v.sample_linear(world), Some(linear_value(1.0, 2.0, 3.0)));
        let (c, r, k) = v.world_to_voxel(world);
        assert!((c - 1.0).abs() < 1e-9 && (r - 2.0).abs() < 1e-9 && (k - 3.0).abs() < 1e-9);
    }

    #[test]
    fn sample_halfway_is_the_mean_of_neighbours() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let plane = s.meta(1).plane.unwrap();
        // Halfway between columns 1 and 2 and rows 0 and 1, and between slices 1 and 2.
        let world = plane.pixel_to_world(1.5, 0.5) + Vec3::new(0.0, 0.0, 1.0);
        let value = v.sample_linear(world).unwrap();
        assert!(
            (value - linear_value(1.5, 0.5, 1.5)).abs() < 1e-4,
            "{value}"
        );
    }

    #[test]
    fn sample_within_half_a_voxel_of_the_border_is_clamped() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let plane = s.meta(0).plane.unwrap();
        // 0.4 and 0.6 column before the first centre (columns are 0.8 mm).
        let near = plane.pixel_to_world(-0.4, 0.0);
        let far = plane.pixel_to_world(-0.6, 0.0);
        assert_eq!(v.sample_linear(near), Some(linear_value(0.0, 0.0, 0.0)));
        assert_eq!(v.sample_linear(far), None);
        assert_eq!(v.sample_nearest(far), None);
        // Slices: 0.4 slice (0.8 mm) below the first.
        assert_eq!(
            v.sample_linear(plane.pixel_to_world(0.0, 0.0) + Vec3::new(0.0, 0.0, -0.8)),
            Some(linear_value(0.0, 0.0, 0.0))
        );
    }

    #[test]
    fn sample_follows_oblique_axes() {
        let s = sagittal_stack();
        let f = position_frames(&s);
        let refs: Vec<&[f32]> = f.iter().map(Vec::as_slice).collect();
        let v = Volume::from_stack(&s, &refs, 1 << 20).unwrap();
        for k in 0..s.len() {
            let plane = s.meta(k).plane.unwrap();
            for (c, r) in [(0.0, 0.0), (3.0, 1.0), (2.0, 2.0)] {
                let (vc, vr, vk) = v.world_to_voxel(plane.pixel_to_world(c, r));
                assert!(
                    (vc - c).abs() < 1e-9 && (vr - r).abs() < 1e-9 && (vk - k as f64).abs() < 1e-9
                );
                let i = (k * 3 + r as usize) * 4 + c as usize;
                // Values reach 10⁷: f32 rounding of a near-zero weight shows.
                let sampled = v.sample_linear(plane.pixel_to_world(c, r)).unwrap();
                assert!((sampled - v.values()[i]).abs() <= 4.0, "{sampled}");
                assert_eq!(
                    v.sample_nearest(plane.pixel_to_world(c, r)),
                    Some((i, v.values()[i]))
                );
            }
        }
    }

    #[test]
    fn nearest_voxel_rounds_half_up() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let world = s.meta(2).plane.unwrap().pixel_to_world(1.5, 0.2);
        let (index, value) = v.sample_nearest(world).unwrap();
        assert_eq!(index, (2 * 3) * 4 + 2);
        assert_eq!(value, linear_value(2.0, 0.0, 2.0));
    }

    #[test]
    fn corners_enclose_the_voxel_footprint() {
        let s = stack(&Z, 1.0, None);
        let v = volume(&s).unwrap();
        let corners = v.corners();
        let (lo, hi) = corners.iter().fold(
            (
                Vec3::new(f64::MAX, f64::MAX, f64::MAX),
                Vec3::new(f64::MIN, f64::MIN, f64::MIN),
            ),
            |(lo, hi), p| {
                (
                    Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z)),
                    Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z)),
                )
            },
        );
        // Columns 0.8 mm × 4, rows 0.5 mm × 3, slices 2 mm × 5, centres from 0.
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(lo.x, -0.4) && close(hi.x, 2.8), "{lo:?} {hi:?}");
        assert!(close(lo.y, -0.25) && close(hi.y, 1.25));
        assert!(close(lo.z, -1.0) && close(hi.z, 9.0));
        assert_eq!(v.value_range(), (0.0, linear_value(3.0, 2.0, 4.0)));
        assert!((v.min_spacing() - 0.5).abs() < 1e-12);
    }

    #[test]
    fn choose_reduction_keeps_a_series_that_fits() {
        assert_eq!(
            choose_reduction([256, 256, 64], [1.0, 1.0, 2.0], 64 << 20, 2048),
            [1, 1, 1]
        );
    }

    #[test]
    fn choose_reduction_of_a_thin_chest_ct() {
        // 200 Mi voxels: the slices (0.625) halved first (100 Mi), then the
        // plane (0.7 < 1.25): 25 Mi.
        assert_eq!(
            choose_reduction([512, 512, 800], [0.7, 0.7, 0.625], 64 << 20, 2048),
            [2, 2, 2]
        );
    }

    #[test]
    fn choose_reduction_respects_the_texture_size() {
        assert_eq!(
            choose_reduction([512, 512, 3000], [0.5, 0.5, 0.5], u64::MAX, 2048),
            [1, 1, 2]
        );
    }

    #[test]
    fn choose_reduction_never_overflows_or_loops() {
        let f = choose_reduction([usize::MAX / 2; 3], [1.0; 3], 1, 2048);
        assert!(f.iter().all(|&f| f >= 1));
        // Flat axes cannot be reduced: nothing to halve once all are 1 voxel.
        assert_eq!(choose_reduction([1, 1, 1], [1.0; 3], 0, 2048), [1, 1, 1]);
    }

    /// `cols × rows × slices` unit-pixel stack, `dz` mm between slices.
    fn grid_stack(cols: u16, rows: u16, slices: usize, dz: f64) -> ImageStack {
        let mut instances: Vec<InstanceMeta> = (0..slices)
            .map(|k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00280010": {"vr": "US", "Value": [rows]},
                        "00280011": {"vr": "US", "Value": [cols]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [0.0, 0.0, k as f64 * dz]},
                        "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                        "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    #[test]
    fn reduced_builder_averages_blocks_and_keeps_the_geometry() {
        let s = grid_stack(4, 4, 4, 2.0);
        let native = |c: usize, r: usize, k: usize| (c + 10 * r + 100 * k) as f32;
        let frame = |k: usize| -> Vec<f32> { (0..16).map(|i| native(i % 4, i / 4, k)).collect() };
        let mut b = VolumeBuilder::new(&s, 1 << 20)
            .unwrap()
            .with_reduction([2, 2, 2])
            .unwrap();
        assert_eq!(b.reduction(), [2, 2, 2]);
        for k in 0..4 {
            assert!(b.insert(k, &frame(k)));
        }
        let v = b.finish().unwrap();
        assert_eq!((v.cols, v.rows, v.slices), (2, 2, 2));
        assert_eq!(
            (v.col_spacing, v.row_spacing, v.slice_spacing),
            (2.0, 2.0, 4.0)
        );
        assert!((v.origin - Vec3::new(0.5, 0.5, 1.0)).norm() < 1e-9);
        // Block (1, 0, 1), voxel 5: columns 2..4, rows 0..2, slices 2..4.
        let mean = (0..8)
            .map(|i| native(2 + i % 2, (i / 2) % 2, 2 + i / 4))
            .sum::<f32>()
            / 8.0;
        assert_eq!(v.values()[5], mean);
        // The block centre sits at the mean position of its voxels.
        let centre = Vec3::new(2.5, 0.5, 6.0);
        assert_eq!(v.sample_linear(centre), Some(mean));
        // A linear field is preserved by block averaging.
        let native_v = {
            let f: Vec<Vec<f32>> = (0..4).map(frame).collect();
            let refs: Vec<&[f32]> = f.iter().map(Vec::as_slice).collect();
            Volume::from_stack(&s, &refs, 1 << 20).unwrap()
        };
        let p = Vec3::new(1.5, 1.5, 3.0);
        let (a, n) = (
            v.sample_linear(p).unwrap(),
            native_v.sample_linear(p).unwrap(),
        );
        assert!((a - n).abs() < 1e-3, "{a} vs {n}");
    }

    #[test]
    fn reduced_builder_handles_an_incomplete_edge_block() {
        let s = grid_stack(5, 1, 3, 1.0);
        let mut b = VolumeBuilder::new(&s, 1 << 20)
            .unwrap()
            .with_reduction([2, 1, 1])
            .unwrap();
        for k in 0..3 {
            let row: Vec<f32> = (0..5).map(|c| (c + 10 * k) as f32).collect();
            assert!(b.insert(k, &row));
        }
        let v = b.finish().unwrap();
        assert_eq!((v.cols, v.rows, v.slices), (3, 1, 3));
        // Columns (0, 1), (2, 3), then column 4 alone.
        assert_eq!(&v.values()[..3], &[0.5, 2.5, 4.0]);
        assert_eq!(&v.values()[6..], &[20.5, 22.5, 24.0]);
    }

    #[test]
    fn reduced_builder_completes_in_any_order() {
        let s = grid_stack(2, 2, 8, 1.0);
        let mut b = VolumeBuilder::new(&s, 1 << 20)
            .unwrap()
            .with_reduction([1, 1, 2])
            .unwrap();
        for (n, k) in [7, 0, 3, 5, 1, 2, 4].into_iter().enumerate() {
            assert!(b.insert(k, &[k as f32; 4]));
            assert_eq!((b.missing(), b.is_complete()), (7 - n, false));
        }
        assert_eq!(b.missing(), 1);
        assert!(b.insert(6, &[6.0; 4]));
        assert!(b.is_complete());
        let v = b.finish().unwrap();
        assert_eq!(v.slices, 4);
        assert_eq!(v.values()[0], 0.5);
        assert_eq!(v.values()[12], 6.5);
    }

    #[test]
    fn complete_planes_are_final_as_soon_as_their_block_is_in() {
        let s = grid_stack(2, 2, 5, 1.0);
        let mut b = VolumeBuilder::new(&s, 1 << 20)
            .unwrap()
            .with_reduction([1, 1, 2])
            .unwrap();
        assert_eq!(b.dims(), [2, 2, 3]);
        assert_eq!((b.plane_of(3), b.plane_of(4)), (1, 2));
        assert_eq!(b.complete_plane(0), None);
        assert!(b.insert(3, &[3.0; 4]));
        assert_eq!(b.complete_plane(1), None);
        assert!(b.insert(2, &[2.0; 4]));
        assert_eq!(b.complete_plane(1), Some(&[2.5; 4][..]));
        // The last plane holds one native slice.
        assert!(b.insert(4, &[4.0; 4]));
        assert_eq!(b.complete_plane(2), Some(&[4.0; 4][..]));
        assert_eq!(b.complete_plane(3), None);
        for k in [0, 1] {
            assert!(b.insert(k, &[k as f32; 4]));
        }
        assert_eq!(b.complete_plane(0), Some(&[0.5; 4][..]));
        let v = b.finish().unwrap();
        assert_eq!(&v.values()[4..8], &[2.5; 4]);
        // Natively, each slice is a plane.
        let mut native = VolumeBuilder::new(&s, 1 << 20).unwrap();
        assert!(native.insert(1, &[1.0; 4]));
        assert_eq!(native.plane_of(1), 1);
        assert_eq!(native.complete_plane(1), Some(&[1.0; 4][..]));
        assert_eq!(native.complete_plane(0), None);
    }

    #[test]
    fn reduction_is_checked_against_the_budget_and_the_factors() {
        let s = grid_stack(4, 4, 4, 1.0);
        let b = VolumeBuilder::new(&s, 1 << 20).unwrap();
        assert!(matches!(
            b.clone().with_reduction([0, 1, 1]),
            Err(VolumeError::Irregular(_))
        ));
        // 4 × 4 × 4 f32 = 256 bytes natively, 32 reduced by [2, 2, 2].
        assert!(matches!(
            VolumeBuilder::reduced(&s, 31, [2, 2, 2]),
            Err(VolumeError::TooLarge { bytes: 32 })
        ));
        assert!(VolumeBuilder::reduced(&s, 32, [2, 2, 2]).is_ok());
        let mut started = b;
        started.insert(0, &[0.0; 16]);
        assert!(started.with_reduction([2, 2, 2]).is_err());
    }

    /// Builds `cols × rows × slices` reduced by `factors`, inserting the
    /// slices in `order` (with one repeat), and checks every reduced voxel
    /// against the mean of the native voxels of its block, computed by brute
    /// force: incomplete last blocks along any axis included.
    fn check_reduced_build(
        cols: u16,
        rows: u16,
        slices: usize,
        factors: [u32; 3],
        order: &[usize],
    ) {
        let s = grid_stack(cols, rows, slices, 1.0);
        let (nc, nr) = (usize::from(cols), usize::from(rows));
        let native = |c: usize, r: usize, k: usize| (c + 10 * r + 100 * k) as f32;
        let frame =
            |k: usize| -> Vec<f32> { (0..nc * nr).map(|i| native(i % nc, i / nc, k)).collect() };
        let mut b = VolumeBuilder::reduced(&s, 1 << 20, factors).unwrap();
        assert_eq!(order.len(), slices);
        for (n, &k) in order.iter().enumerate() {
            assert!(!b.is_complete(), "complete before slice {k}");
            assert!(matches!(b.clone().finish(), Err(VolumeError::Incomplete)));
            assert!(b.insert(k, &frame(k)));
            if n == 0 {
                // A repeat is ignored, never summed twice.
                assert!(b.insert(k, &frame(k)));
            }
            assert_eq!(b.missing(), slices - n - 1);
        }
        assert!(b.is_complete());
        let v = b.finish().unwrap();
        let [fc, fr, fk] = factors.map(|f| f as usize);
        assert_eq!(
            (v.cols, v.rows, v.slices),
            (nc.div_ceil(fc), nr.div_ceil(fr), slices.div_ceil(fk))
        );
        for k in 0..v.slices {
            for r in 0..v.rows {
                for c in 0..v.cols {
                    let mut sum = 0.0f64;
                    let mut count = 0usize;
                    for kk in k * fk..((k + 1) * fk).min(slices) {
                        for rr in r * fr..((r + 1) * fr).min(nr) {
                            for cc in c * fc..((c + 1) * fc).min(nc) {
                                sum += f64::from(native(cc, rr, kk));
                                count += 1;
                            }
                        }
                    }
                    let expected = (sum / count as f64) as f32;
                    let got = v.values()[(k * v.rows + r) * v.cols + c];
                    assert!(
                        (got - expected).abs() < 1e-3,
                        "{factors:?} voxel ({c}, {r}, {k}): {got} vs {expected}"
                    );
                }
            }
        }
    }

    /// Native volume and the builder-reduced one of a 5 × 4 × 7 stack
    /// (spacings 1, 1, 2), the reference of the `reduced_*` tests.
    fn reduced_pair(factors: [u32; 3]) -> (Volume, Volume) {
        let s = grid_stack(5, 4, 7, 2.0);
        let native = |c: usize, r: usize, k: usize| (c * c + 10 * r + 100 * k) as f32 / 3.0;
        let f: Vec<Vec<f32>> = (0..7)
            .map(|k| (0..20).map(|i| native(i % 5, i / 5, k)).collect())
            .collect();
        let refs: Vec<&[f32]> = f.iter().map(Vec::as_slice).collect();
        let volume = Volume::from_stack(&s, &refs, 1 << 20).unwrap();
        let mut b = VolumeBuilder::reduced(&s, 1 << 20, factors).unwrap();
        for (k, fr) in f.iter().enumerate() {
            assert!(b.insert(k, fr));
        }
        (volume, b.finish().unwrap())
    }

    #[test]
    fn reduced_grid_matches_the_reduced_builder() {
        let factors = [2, 2, 3];
        let (volume, expected) = reduced_pair(factors);
        let g = volume.reduced_grid(factors).unwrap();
        assert_eq!(g.dims, [expected.cols, expected.rows, expected.slices]);
        assert_eq!(g.dims, [3, 2, 3]);
        assert!((g.origin - expected.origin).norm() < 1e-12);
        assert_eq!(
            g.spacing,
            [
                expected.col_spacing,
                expected.row_spacing,
                expected.slice_spacing
            ]
        );
    }

    #[test]
    fn reduced_slices_are_the_builders_block_means() {
        let factors = [2, 2, 3];
        let (volume, expected) = reduced_pair(factors);
        let all = volume.reduced_slices(factors, 0..3);
        assert_eq!(all.len(), expected.values().len());
        for (i, (a, b)) in all.iter().zip(expected.values()).enumerate() {
            assert!((a - b).abs() < 1e-4, "voxel {i}: {a} vs {b}");
        }
        let plane = 3 * 2;
        let mut chunks = volume.reduced_slices(factors, 0..1);
        chunks.extend(volume.reduced_slices(factors, 1..3));
        assert_eq!(chunks.len(), 3 * plane);
        for (a, b) in chunks.iter().zip(&all) {
            assert_eq!(a, b);
        }
        assert!(volume.reduced_slices(factors, 2..4).is_empty());
        assert!(volume.reduced_slices(factors, 1..1).is_empty());
    }

    #[test]
    fn no_reduction_is_the_volume() {
        let (volume, _) = reduced_pair([1, 1, 1]);
        let g = volume.reduced_grid([1, 1, 1]).unwrap();
        assert_eq!(g.dims, [5, 4, 7]);
        assert_eq!(g.origin, volume.origin);
        assert_eq!(g.spacing, [1.0, 1.0, 2.0]);
        assert_eq!(volume.reduced_slices([1, 1, 1], 0..7), volume.values());
    }

    #[test]
    fn zero_factor_is_refused() {
        let (volume, _) = reduced_pair([1, 1, 1]);
        assert!(volume.reduced_grid([1, 0, 1]).is_none());
        assert!(volume.reduced_slices([0, 1, 1], 0..1).is_empty());
    }

    #[test]
    fn reduced_build_divides_an_incomplete_last_block_of_slices() {
        // 5 slices by 2: blocks of 2, 2 and 1 slices, filled in any order.
        check_reduced_build(4, 3, 5, [1, 1, 2], &[3, 0, 4, 1, 2]);
        // 7 slices by 4 (blocks of 4 and 3), 5 × 3 pixels by 2: an
        // incomplete last block along every axis.
        check_reduced_build(5, 3, 7, [2, 2, 4], &[6, 2, 0, 5, 3, 1, 4]);
        // The last block complete first, the first one last.
        check_reduced_build(5, 3, 7, [2, 2, 4], &[4, 5, 6, 3, 2, 1, 0]);
    }

    #[test]
    fn reduced_frame_range_builds_whatever_the_native_size() {
        let s = grid_stack(64, 64, 16, 1.0);
        let budget = 64 * 64 * 16 * 4 - 1;
        assert!(matches!(
            VolumeBuilder::for_frames(&s, 0..16, budget),
            Err(VolumeError::TooLarge { .. })
        ));
        let mut b = VolumeBuilder::for_frames_reduced(&s, 0..16, [2, 2, 2], budget).unwrap();
        for k in 0..16 {
            assert!(b.insert(k, &vec![k as f32; 64 * 64]));
        }
        let v = b.finish().unwrap();
        assert_eq!((v.cols, v.rows, v.slices), (32, 32, 8));
        assert_eq!(v.values()[0], 0.5);
        assert!(matches!(
            VolumeBuilder::for_frames_reduced(&s, 0..16, [2, 2, 2], 32 * 32 * 8 * 4 - 1),
            Err(VolumeError::TooLarge { .. })
        ));
    }

    /// Main-thread cost of the 3D volume of the large seeded study
    /// (`--rows 512 --slices 800`): 800 slices of 512 × 512 summed into
    /// blocks of [2, 2, 1] (and each plane divided) as they arrive, then
    /// `finish` (the viewer runs both on the main thread,
    /// `overlay_volumes.rs`), then the f16 conversion of one 2 MiB upload
    /// slab (16 slices). Native release times: wasm is slower.
    #[test]
    #[ignore = "timing: cargo test -p oxideviewer-core --release reduced_finish_timing -- --ignored --nocapture"]
    fn reduced_finish_timing() {
        use crate::vrt::VRT_BUDGET_VOXELS;
        use crate::vrt::half::slab_f16;
        use std::time::Instant;
        let (cols, rows, slices) = (512u16, 512u16, 800usize);
        let s = grid_stack(cols, rows, slices, 2.0);
        let factors = choose_reduction(
            [cols.into(), rows.into(), slices],
            [0.5, 0.5, 2.0],
            VRT_BUDGET_VOXELS,
            2048,
        );
        // Unit pixels here: the factors are those of 0.5 mm pixels, 2 mm slices.
        assert_eq!(factors, [2, 2, 1]);
        let budget = (VRT_BUDGET_VOXELS * 4) as usize;
        let mut b = VolumeBuilder::for_frames_reduced(&s, 0..slices, factors, budget).unwrap();
        let size = usize::from(cols) * usize::from(rows);
        let frame: Vec<f32> = (0..size).map(|i| (i % 2000) as f32 - 1000.0).collect();
        let mut worst_insert = 0.0f64;
        let start = Instant::now();
        for k in 0..slices {
            let t = Instant::now();
            assert!(b.insert(k, &frame));
            worst_insert = worst_insert.max(t.elapsed().as_secs_f64() * 1e3);
        }
        let inserts = start.elapsed().as_secs_f64() * 1e3;
        let t = Instant::now();
        let v = b.finish().unwrap();
        let finish = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!((v.cols, v.rows, v.slices), (256, 256, 800));
        let t = Instant::now();
        let slab = slab_f16(&v, 0..16);
        let convert = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(slab.len(), 256 * 256 * 16);
        eprintln!(
            "reduced build 512x512x800 -> 256x256x800: inserts {inserts:.1} ms \
             ({:.3} ms/slice, worst {worst_insert:.3}), finish {finish:.1} ms, \
             f16 slab of 2 MiB {convert:.1} ms",
            inserts / slices as f64
        );
    }
}
