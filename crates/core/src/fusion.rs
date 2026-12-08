//! Fusion of a functional volume (PET) over an image: resampling in the
//! image plane, CPU reference of the shader blend, default window and
//! statistics.

use std::collections::BTreeSet;

use crate::geometry::{ImagePlane, Vec3};
use crate::mpr::{RowFolds, Slab, slab_offsets};
use crate::pet::PetScale;
use crate::stack::ImageStack;
use crate::volume::Volume;

/// `(origin, size, width, height)` of a resampled grid.
type Grid = ((f64, f64), (f64, f64), u32, u32);

/// Largest number of samples along one side of a resampled grid.
const MAX_GRID_SIDE: f64 = 1024.0;

/// A volume resampled in the plane of a target image: `width × height`
/// samples covering the rectangle at `origin` of `size`, in the continuous
/// image coordinates of the target (pixel `(c, r)` covers `[c, c+1) × [r, r+1)`).
/// Sample `(i, j)` is the value at `origin + ((i + ½)·size.0 / width, (j + ½)·size.1 / height)`.
#[derive(Debug, Clone, PartialEq)]
pub struct FusedSlice {
    pub values: Vec<f32>,
    pub width: u32,
    pub height: u32,
    pub origin: (f64, f64),
    pub size: (f64, f64),
}

impl FusedSlice {
    pub fn bytes(&self) -> usize {
        self.values.len() * 4
    }
}

/// Continuous target image coordinates and signed distance to the plane of
/// a patient point.
fn project(target: &ImagePlane, p: Vec3) -> (f64, f64, f64) {
    let d = p - target.position;
    (
        d.dot(target.row_cosines) / target.col_spacing + 0.5,
        d.dot(target.col_cosines) / target.row_spacing + 0.5,
        d.dot(target.normal()),
    )
}

/// Patient point of continuous target image coordinates (`pixel_to_world`
/// addresses pixel centres, hence the half pixel).
pub(crate) fn unproject(target: &ImagePlane, (x, y): (f64, f64)) -> Vec3 {
    target.pixel_to_world(x - 0.5, y - 0.5)
}

/// The volume axis a target image axis runs along (`step`: patient
/// displacement of one target pixel), with the voxel index change per
/// target pixel, if it runs along a single one.
fn lattice_axis(volume: &Volume, step: Vec3) -> Option<(usize, f64)> {
    let axes = [
        (volume.row_cosines, volume.col_spacing),
        (volume.col_cosines, volume.row_spacing),
        (volume.normal, volume.slice_spacing),
    ];
    let k: Vec<f64> = axes.iter().map(|(d, s)| step.dot(*d) / s).collect();
    let largest = k.iter().map(|v| v.abs()).fold(0.0, f64::max);
    let main: Vec<usize> = (0..3).filter(|&a| k[a].abs() > largest * 1e-6).collect();
    (main.len() == 1).then(|| (main[0], k[main[0]]))
}

/// Target coordinates of the voxel centres of one axis closer than one
/// voxel to `[0, extent]` (so that every point of the image lies between
/// two samples): `(first centre, spacing in target pixels, count)`,
/// ascending. `origin`: target coordinate of index 0; `k`: index change per
/// target pixel.
fn lattice_samples(origin: f64, k: f64, voxels: usize, extent: f64) -> Option<(f64, f64, u32)> {
    let margin = 1.0 / k.abs();
    let (a, b) = ((-margin - origin) * k, (extent + margin - origin) * k);
    let lo = (a.min(b) + 1e-9).ceil().max(0.0);
    let hi = (a.max(b) - 1e-9).floor().min(voxels as f64 - 1.0);
    if hi < lo {
        return None;
    }
    let count = (hi - lo) as u32 + 1;
    let first = (origin + lo / k).min(origin + hi / k);
    Some((first, 1.0 / k.abs(), count))
}

/// Grid `(origin, size, width, height)` on the voxel lattice when both
/// target axes run along volume axes (parallel planes): bilinear
/// interpolation between such samples is then exactly trilinear.
fn lattice_grid(volume: &Volume, target: &ImagePlane, (cols, rows): (f64, f64)) -> Option<Grid> {
    let ax = lattice_axis(volume, target.row_cosines.scale(target.col_spacing))?;
    let ay = lattice_axis(volume, target.col_cosines.scale(target.row_spacing))?;
    if ax.0 == ay.0 {
        return None;
    }
    let sizes = [volume.cols, volume.rows, volume.slices];
    let (ox, oy, _) = project(target, volume.origin);
    let (x0, sx, w) = lattice_samples(ox, ax.1, sizes[ax.0], cols)?;
    let (y0, sy, h) = lattice_samples(oy, ay.1, sizes[ay.0], rows)?;
    if f64::from(w.max(h)) > MAX_GRID_SIDE {
        return None;
    }
    Some((
        (x0 - sx / 2.0, y0 - sy / 2.0),
        (sx * f64::from(w), sy * f64::from(h)),
        w,
        h,
    ))
}

/// Grid every half of the smallest voxel spacing (at least one target
/// pixel) over the part of the image the volume can cover (oblique planes).
fn half_step_grid(
    volume: &Volume,
    target: &ImagePlane,
    corners: &[(f64, f64, f64)],
    (cols, rows): (f64, f64),
) -> Option<Grid> {
    let x0 = corners
        .iter()
        .map(|c| c.0)
        .fold(f64::INFINITY, f64::min)
        .max(0.0);
    let x1 = corners
        .iter()
        .map(|c| c.0)
        .fold(f64::NEG_INFINITY, f64::max)
        .min(cols);
    let y0 = corners
        .iter()
        .map(|c| c.1)
        .fold(f64::INFINITY, f64::min)
        .max(0.0);
    let y1 = corners
        .iter()
        .map(|c| c.1)
        .fold(f64::NEG_INFINITY, f64::max)
        .min(rows);
    if !(x1 - x0 > 1e-9 && y1 - y0 > 1e-9) {
        return None;
    }
    let half = volume.min_spacing() / 2.0;
    let count = |extent: f64, pixel_mm: f64| {
        let step = (half / pixel_mm).max(1.0).max(extent / MAX_GRID_SIDE);
        (extent / step).ceil().max(1.0) as u32
    };
    Some((
        (x0, y0),
        (x1 - x0, y1 - y0),
        count(x1 - x0, target.col_spacing),
        count(y1 - y0, target.row_spacing),
    ))
}

/// The grid of `fused_slice`: on the voxel lattice for a parallel plane, else every half voxel
/// over the image (`corners`: the volume's corners projected by `project`).
fn fused_grid(
    volume: &Volume,
    target: &ImagePlane,
    corners: &[(f64, f64, f64)],
    target_size: (u32, u32),
) -> Option<Grid> {
    let size = (f64::from(target_size.0), f64::from(target_size.1));
    lattice_grid(volume, target, size).or_else(|| half_step_grid(volume, target, corners, size))
}

/// The volume resampled (trilinear) in the plane of a `target_size` image;
/// `None` if the plane or the image misses the volume. On a plane parallel
/// to the volume axes the samples are the voxel centres projected in the
/// plane, and the grid may pass the image edges by up to 1.5 voxel (the shader
/// clips it to the image); otherwise they are every half voxel over the
/// image. Outside the voxels, samples are 0.
pub fn fused_slice(
    volume: &Volume,
    target: &ImagePlane,
    target_size: (u32, u32),
) -> Option<FusedSlice> {
    let corners = volume.corners().map(|c| project(target, c));
    let (below, above) = (
        corners.iter().any(|c| c.2 <= 1e-9),
        corners.iter().any(|c| c.2 >= -1e-9),
    );
    if !(below && above) {
        return None;
    }
    let (origin, extent, width, height) = fused_grid(volume, target, &corners, target_size)?;
    let (sx, sy) = (extent.0 / f64::from(width), extent.1 / f64::from(height));
    let mut values = Vec::with_capacity(width as usize * height as usize);
    for j in 0..height {
        let y = origin.1 + (f64::from(j) + 0.5) * sy;
        for i in 0..width {
            let x = origin.0 + (f64::from(i) + 0.5) * sx;
            values.push(
                volume
                    .sample_linear(unproject(target, (x, y)))
                    .unwrap_or(0.0),
            );
        }
    }
    Some(FusedSlice {
        values,
        width,
        height,
        origin,
        size: extent,
    })
}

/// The volume projected through `slab` in the plane of a `target_size` image (decision 4 of
/// BF-04: a thick image shows its PET as the same projection): the grid of `fused_slice`,
/// each sample the maximum, minimum or mean (`slab.mode`) of the trilinear values at
/// `mpr::slab_offsets(thickness, volume.min_spacing())` along the target's normal (the PET's
/// own step), samples outside the voxels left out, 0 where none is inside. A slab that holds
/// a single offset gives `fused_slice` exactly. `None` if the slab or the image misses the
/// volume. `fusion_sample` stays the shader's oracle, on the projected values.
pub fn fused_slab(
    volume: &Volume,
    target: &ImagePlane,
    target_size: (u32, u32),
    slab: Slab,
) -> Option<FusedSlice> {
    match fused_slab_grid(volume, target, target_size, slab)? {
        SlabFusion::Thin(slice) => Some(slice),
        SlabFusion::Grid(grid) => {
            let mut values = vec![0.0; grid.width as usize * grid.height as usize];
            grid.fill_rows(volume, 0..grid.height, &mut values);
            Some(grid.into_slice(values))
        }
    }
}

/// What `fused_slab` computes, for work split by rows (the viewer keeps each step of the main
/// thread short): the thin `fused_slice` when the slab holds a single offset, else the grid
/// to fill.
#[derive(Debug, Clone, PartialEq)]
pub enum SlabFusion {
    Thin(FusedSlice),
    Grid(SlabFusionGrid),
}

/// The grid of a projected PET (`fused_slab`) before its samples: `fill_rows` computes some
/// of its rows, `into_slice` makes the slice of them all.
#[derive(Debug, Clone, PartialEq)]
pub struct SlabFusionGrid {
    target: ImagePlane,
    mode: crate::mpr::SlabMode,
    offsets: Vec<f64>,
    origin: (f64, f64),
    size: (f64, f64),
    pub width: u32,
    pub height: u32,
}

impl SlabFusionGrid {
    /// Trilinear samples to take for the whole grid (width × height × offsets).
    pub fn samples(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * self.offsets.len() as u64
    }

    /// Trilinear samples to take for one row.
    pub fn samples_per_row(&self) -> u64 {
        u64::from(self.width) * self.offsets.len() as u64
    }

    /// Rows `rows` of the grid into `out` (their `width` values each, row after row): the
    /// projection of the samples inside the voxels, 0 where none is. Rows past the grid and
    /// a short `out` are left as they are.
    pub fn fill_rows(&self, volume: &Volume, rows: std::ops::Range<u32>, out: &mut [f32]) {
        let width = self.width as usize;
        let (sx, sy) = (
            self.size.0 / f64::from(self.width),
            self.size.1 / f64::from(self.height),
        );
        let normal = self.target.normal();
        let mut folds = RowFolds::new(self.mode, width);
        let rows = rows.start..rows.end.min(self.height);
        for (k, j) in rows.enumerate() {
            let Some(row) = out.get_mut(k * width..(k + 1) * width) else {
                return;
            };
            let y = self.origin.1 + (f64::from(j) + 0.5) * sy;
            folds.reset();
            for &d in &self.offsets {
                for i in 0..width {
                    let x = self.origin.0 + (i as f64 + 0.5) * sx;
                    let p = unproject(&self.target, (x, y)) + normal.scale(d);
                    if let Some(v) = volume.sample_linear(p) {
                        folds.push_one(i, v);
                    }
                }
            }
            folds.finish(row, 0.0);
        }
    }

    /// The slice of the grid, `values` its rows (`width × height`).
    pub fn into_slice(self, values: Vec<f32>) -> FusedSlice {
        FusedSlice {
            values,
            width: self.width,
            height: self.height,
            origin: self.origin,
            size: self.size,
        }
    }
}

/// The grid `fused_slab` fills, or its thin slice (one offset); `None` if the slab or the
/// image misses the volume.
pub fn fused_slab_grid(
    volume: &Volume,
    target: &ImagePlane,
    target_size: (u32, u32),
    slab: Slab,
) -> Option<SlabFusion> {
    let offsets = slab_offsets(slab.thickness_mm, volume.min_spacing());
    if offsets.len() < 2 {
        return fused_slice(volume, target, target_size).map(SlabFusion::Thin);
    }
    let half = offsets.last().copied().unwrap_or(0.0);
    let corners = volume.corners().map(|c| project(target, c));
    let (below, above) = (
        corners.iter().any(|c| c.2 <= half + 1e-9),
        corners.iter().any(|c| c.2 >= -half - 1e-9),
    );
    if !(below && above) {
        return None;
    }
    let (origin, size, width, height) = fused_grid(volume, target, &corners, target_size)?;
    Some(SlabFusion::Grid(SlabFusionGrid {
        target: *target,
        mode: slab.mode,
        offsets,
        origin,
        size,
        width,
        height,
    }))
}

/// Value of a resampled grid at a continuous target image point, as the
/// shader computes it: bilinear between the four nearest samples, clamped
/// at the edges; `None` outside the grid's rectangle.
pub fn fusion_sample(slice: &FusedSlice, (x, y): (f64, f64)) -> Option<f32> {
    let u = (x - slice.origin.0) / slice.size.0;
    let v = (y - slice.origin.1) / slice.size.1;
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return None;
    }
    let (w, h) = (slice.width as i64, slice.height as i64);
    let tx = u * w as f64 - 0.5;
    let ty = v * h as f64 - 0.5;
    let (fx, fy) = (tx.floor(), ty.floor());
    let (ax, ay) = ((tx - fx) as f32, (ty - fy) as f32);
    let at = |i: i64, j: i64| {
        let (i, j) = (i.clamp(0, w - 1), j.clamp(0, h - 1));
        slice.values[(j * w + i) as usize]
    };
    let (i, j) = (fx as i64, fy as i64);
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    Some(lerp(
        lerp(at(i, j), at(i + 1, j), ax),
        lerp(at(i, j + 1), at(i + 1, j + 1), ax),
        ay,
    ))
}

/// Colour of a base pixel under a functional `value` (CPU reference of the
/// fusion pass): transparent at or below `lower`; above, the colour of
/// entry `round(t · 255)` of `lut` (256 RGBA entries), `t` the window
/// output, mixed in at `opacity`.
pub fn blend(
    base: [u8; 3],
    value: f32,
    lut: &[u8],
    lower: f64,
    upper: f64,
    opacity: f64,
) -> [u8; 3] {
    let v = f64::from(value);
    if v.is_nan() || v <= lower || lut.len() < 1024 {
        return base;
    }
    let t = ((v - lower) / (upper - lower).max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
    let i = (t * 255.0).round() as usize * 4;
    let alpha = opacity.clamp(0.0, 1.0) * f64::from(lut[i + 3]) / 255.0;
    std::array::from_fn(|k| {
        (f64::from(base[k]) * (1.0 - alpha) + f64::from(lut[i + k]) * alpha).round() as u8
    })
}

/// Colour of a base pixel under a signed `value` (a dose error; CPU
/// reference of the fusion pass with a band): transparent where
/// `|value| ≤ band` (or NaN); elsewhere the colour of entry `round(t · 255)`
/// of `lut`, `t = (value − lower) / (upper − lower)` clamped to `[0, 1]` —
/// values beyond the window take its end colours instead of vanishing —
/// mixed in at `opacity`.
pub fn blend_signed(
    base: [u8; 3],
    value: f32,
    lut: &[u8],
    (lower, upper): (f64, f64),
    band: f64,
    opacity: f64,
) -> [u8; 3] {
    let v = f64::from(value);
    if v.is_nan() || v.abs() <= band || lut.len() < 1024 {
        return base;
    }
    let t = ((v - lower) / (upper - lower).max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
    let i = (t * 255.0).round() as usize * 4;
    let alpha = opacity.clamp(0.0, 1.0) * f64::from(lut[i + 3]) / 255.0;
    std::array::from_fn(|k| {
        (f64::from(base[k]) * (1.0 - alpha) + f64::from(lut[i + k]) * alpha).round() as u8
    })
}

/// Default window, in modality values: 0–5 SUV when the SUV is known,
/// else from 0 to the 99.5th percentile of the positive voxels.
pub fn default_window(volume: &Volume, scale: &PetScale, suv: bool) -> (f64, f64) {
    if suv {
        return (0.0, scale.from_display(5.0));
    }
    let mut positive: Vec<f32> = volume
        .values()
        .iter()
        .copied()
        .filter(|v| *v > 0.0)
        .collect();
    if positive.is_empty() {
        return (0.0, 1.0);
    }
    let k = ((positive.len() as f64 - 1.0) * 0.995).round() as usize;
    let (_, upper, _) = positive.select_nth_unstable_by(k, f32::total_cmp);
    (0.0, f64::from(*upper))
}

/// Functional values over a region of a target image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeStats {
    /// Smallest value (the largest underdose of a dose error).
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    /// Population standard deviation (as `annotation::RoiStats`).
    pub std_dev: f64,
    /// Distinct voxels counted.
    pub voxels: usize,
}

/// Statistics of the voxels nearest the centres of `pixels` of the target
/// image (each voxel counted once, so that the maximum is a real voxel
/// value); `None` if none falls in the volume.
pub fn volume_stats(
    volume: &Volume,
    target: &ImagePlane,
    pixels: impl IntoIterator<Item = (u32, u32)>,
) -> Option<VolumeStats> {
    let voxels: BTreeSet<usize> = pixels
        .into_iter()
        .filter_map(|(c, r)| {
            volume
                .sample_nearest(target.pixel_to_world(f64::from(c), f64::from(r)))
                .map(|(i, _)| i)
        })
        .collect();
    if voxels.is_empty() {
        return None;
    }
    let values: Vec<f64> = voxels
        .iter()
        .map(|&i| f64::from(volume.values()[i]))
        .collect();
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64;
    Some(VolumeStats {
        min: values.iter().copied().fold(f64::INFINITY, f64::min),
        max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        mean,
        std_dev: variance.sqrt(),
        voxels: values.len(),
    })
}

/// Value of the voxel nearest a patient point (probe, pointer readout).
pub fn value_at(volume: &Volume, world: Vec3) -> Option<f32> {
    volume.sample_nearest(world).map(|(_, v)| v)
}

/// A series of the study a PET could fuse onto.
#[derive(Debug, Clone, Copy)]
pub struct BaseCandidate<'a> {
    pub series_uid: &'a str,
    pub modality: &'a str,
    pub series_number: Option<i32>,
    pub stack: &'a ImageStack,
}

/// Why a PET series has no anatomical series to fuse onto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoBase {
    #[error("La TEP n'a pas de repère patient")]
    NoFrameOfReference,
    #[error("Aucune série anatomique dans le repère de la TEP")]
    NoCandidate,
}

/// Modalities that are never an anatomical base.
const NOT_BASES: [&str; 4] = ["PT", "NM", "SM", "RTDOSE"];

/// Smallest number of images of a base (scouts and localisers have fewer).
const MIN_BASE_IMAGES: usize = 3;

/// Interval covered by `stack` along `normal` from `origin`: the four
/// corners of every image, in mm.
fn extent_along(stack: &ImageStack, origin: Vec3, normal: Vec3) -> Option<(f64, f64)> {
    let mut range: Option<(f64, f64)> = None;
    for k in 0..stack.len() {
        let (Some(plane), Some(pixel)) = (stack.plane(k), stack.meta(k).pixel.as_ref()) else {
            continue;
        };
        let (c, r) = (f64::from(pixel.columns), f64::from(pixel.rows));
        for (x, y) in [
            (-0.5, -0.5),
            (c - 0.5, -0.5),
            (-0.5, r - 0.5),
            (c - 0.5, r - 0.5),
        ] {
            let t = (plane.pixel_to_world(x, y) - origin).dot(normal);
            range = Some(range.map_or((t, t), |(lo, hi)| (lo.min(t), hi.max(t))));
        }
    }
    range
}

/// Length, in mm, along the normal of the PET slices, over which `other`
/// and the PET slabs (half a slice beyond the outer ones) overlap.
pub fn overlap_mm(pet: &ImageStack, other: &ImageStack) -> f64 {
    let Some(first) = (0..pet.len()).find_map(|k| pet.plane(k)) else {
        return 0.0;
    };
    let normal = first.normal();
    let positions: Vec<f64> = (0..pet.len())
        .filter_map(|k| pet.plane(k))
        .map(|p| (p.position - first.position).dot(normal))
        .collect();
    let (lo, hi) = positions
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &t| {
            (lo.min(t), hi.max(t))
        });
    let half = if positions.len() > 1 {
        (hi - lo) / (positions.len() - 1) as f64 / 2.0
    } else {
        first.slice_thickness.unwrap_or(0.0) / 2.0
    };
    let Some((a, b)) = extent_along(other, first.position, normal) else {
        return 0.0;
    };
    ((hi + half).min(b) - (lo - half).max(a)).max(0.0)
}

/// Whether the stack shows localizers: a series of localizers only (those
/// of a series that holds other images stand apart from its stack,
/// `ImageStack::localizers`).
fn is_localizer(stack: &ImageStack) -> bool {
    stack.instances.iter().any(crate::study::is_localizer)
}

/// Rank of a modality as a base: CT, then MR, then the rest (trimmed, case
/// ignored, as `vrt::Modality3d::from_dicom`).
fn modality_rank(modality: &str) -> u8 {
    let m = modality.trim();
    if m.eq_ignore_ascii_case("CT") {
        0
    } else if m.eq_ignore_ascii_case("MR") {
        1
    } else {
        2
    }
}

/// The series a PET (or a dose) fuses onto: a series of the same frame of
/// reference, neither functional, nor a dose, nor a slide, with at least 3
/// images with geometry, no localiser, overlapping the overlay. The first
/// of `preferred` that qualifies wins (the series of the target cell, then
/// the reference series of loaded structure sets); else CT before MR
/// before the rest, then the largest overlap, the most images and the
/// lowest series number.
pub fn choose_base(
    pet: &ImageStack,
    candidates: &[BaseCandidate],
    preferred: &[&str],
) -> Result<String, NoBase> {
    let frame = pet
        .instances
        .first()
        .and_then(|m| m.frame_of_reference_uid.as_deref())
        .filter(|f| !f.trim().is_empty())
        .ok_or(NoBase::NoFrameOfReference)?;
    let qualifying: Vec<(&BaseCandidate, f64)> = candidates
        .iter()
        .filter(|c| !NOT_BASES.contains(&c.modality.trim()))
        .filter(|c| !crate::wsi::is_slide(&c.stack.instances))
        // A colour image (RGB, YBR, palette) has no grey values to fuse onto.
        .filter(|c| {
            c.stack
                .instances
                .first()
                .and_then(|m| m.pixel.as_ref())
                .is_none_or(|p| !p.is_color())
        })
        .filter(|c| {
            c.stack
                .instances
                .first()
                .and_then(|m| m.frame_of_reference_uid.as_deref())
                == Some(frame)
        })
        .filter(|c| {
            (0..c.stack.len())
                .filter(|&k| c.stack.plane(k).is_some())
                .count()
                >= MIN_BASE_IMAGES
        })
        .filter(|c| !is_localizer(c.stack))
        .map(|c| (c, overlap_mm(pet, c.stack)))
        .filter(|(_, overlap)| *overlap > 0.0)
        .collect();
    for uid in preferred {
        if let Some((c, _)) = qualifying.iter().find(|(c, _)| c.series_uid == *uid) {
            return Ok(c.series_uid.to_owned());
        }
    }
    qualifying
        .iter()
        .min_by(|(a, oa), (b, ob)| {
            modality_rank(a.modality)
                .cmp(&modality_rank(b.modality))
                .then(ob.total_cmp(oa))
                .then(b.stack.len().cmp(&a.stack.len()))
                .then(
                    a.series_number
                        .unwrap_or(i32::MAX)
                        .cmp(&b.series_number.unwrap_or(i32::MAX)),
                )
        })
        .map(|(c, _)| c.series_uid.to_owned())
        .ok_or(NoBase::NoCandidate)
}

/// `choose_base` among the candidates of the overlay's own study first
/// (`own`: the series UIDs of that study; BF-06 decision 4), then among
/// all of them: a CT of another open study is taken only when the overlay's
/// study has none, and only of the same frame of reference, as any base
/// (the modality filed the PET and its CT in two studies). `own` empty:
/// `choose_base` as is.
pub fn choose_base_own_study_first(
    pet: &ImageStack,
    candidates: &[BaseCandidate],
    preferred: &[&str],
    own: &[&str],
) -> Result<String, NoBase> {
    if !own.is_empty() {
        let mine: Vec<BaseCandidate> = candidates
            .iter()
            .filter(|c| own.contains(&c.series_uid))
            .copied()
            .collect();
        match choose_base(pet, &mine, preferred) {
            Err(NoBase::NoCandidate) => {}
            chosen => return chosen,
        }
    }
    choose_base(pet, candidates, preferred)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colormap::Colormap;
    use crate::json::DicomJson;
    use crate::pet::DisplayUnit;
    use crate::study::{InstanceMeta, sort_instances};
    use serde_json::json;

    /// Axial stack of `slices` images `cols × rows`, `spacing` mm pixels and
    /// `slice_spacing` mm apart, first pixel centre at `origin`.
    fn axial_stack(
        cols: u16,
        rows: u16,
        slices: usize,
        spacing: f64,
        slice_spacing: f64,
        origin: [f64; 3],
    ) -> ImageStack {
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
                        "00200032": {"vr": "DS", "Value": [origin[0], origin[1], origin[2] + slice_spacing * k as f64]},
                        "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                        "00280030": {"vr": "DS", "Value": [spacing, spacing]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    fn volume_of(stack: &ImageStack, value: impl Fn(Vec3) -> f32) -> Volume {
        let frames: Vec<Vec<f32>> = (0..stack.len())
            .map(|k| {
                let meta = stack.meta(k);
                let (p, px) = (meta.plane.unwrap(), meta.pixel.as_ref().unwrap());
                (0..px.rows)
                    .flat_map(|r| (0..px.columns).map(move |c| (c, r)))
                    .map(|(c, r)| value(p.pixel_to_world(f64::from(c), f64::from(r))))
                    .collect()
            })
            .collect();
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        Volume::from_stack(stack, &refs, 1 << 30).unwrap()
    }

    fn suv_scale() -> PetScale {
        PetScale {
            unit: DisplayUnit::SuvBw,
            factor: 2.960750161260463e-4,
        }
    }

    #[test]
    fn modality_rank_ignores_case_and_spaces() {
        assert_eq!(
            [" ct ", "Ct", "mr", " MR", "pt"].map(modality_rank),
            [0, 0, 1, 1, 2]
        );
    }

    #[test]
    fn fused_slice_puts_a_voxel_on_the_pixel_that_covers_it() {
        // PET: 8³ voxels of 4 mm, centres from (−14, −14, 1); one hot voxel (5, 2, 3)
        // at (6, −6, 13). Target: 64 × 64 CT pixels of 1 mm, centre of (0, 0) at
        // (−32, −32, 13).
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let hot = Vec3::new(6.0, -6.0, 13.0);
        let v = volume_of(&pet, |p| if (p - hot).norm() < 1e-6 { 100.0 } else { 0.0 });
        let ct = axial_stack(64, 64, 1, 1.0, 1.0, [-32.0, -32.0, 13.0]);
        let plane = ct.meta(0).plane.unwrap();
        let slice = fused_slice(&v, &plane, (64, 64)).unwrap();
        // The hot voxel centre is at continuous (38.5, 26.5): the pixel (38, 26).
        let (mut best, mut at) = (f32::MIN, (0, 0));
        for r in 0..64u32 {
            for c in 0..64u32 {
                if let Some(value) = fusion_sample(&slice, (f64::from(c) + 0.5, f64::from(r) + 0.5))
                    && value > best
                {
                    (best, at) = (value, (c, r));
                }
            }
        }
        assert_eq!(at, (38, 26), "{best}");
        assert!((best - 100.0).abs() < 1e-3);
    }

    #[test]
    fn fused_slice_matches_direct_sampling() {
        // A linear function is reproduced exactly by trilinear then bilinear.
        let pet = axial_stack(16, 16, 10, 4.0, 4.0, [-30.0, -30.0, 1.0]);
        let f = |p: Vec3| (p.x + 2.0 * p.y + 3.0 * p.z) as f32;
        let v = volume_of(&pet, f);
        let ct = axial_stack(40, 40, 1, 1.0, 1.0, [-20.0, -20.0, 17.0]);
        let plane = ct.meta(0).plane.unwrap();
        let slice = fused_slice(&v, &plane, (40, 40)).unwrap();
        for (c, r) in [(0u32, 0u32), (10, 3), (20, 20), (39, 39), (5, 31)] {
            let world = plane.pixel_to_world(f64::from(c), f64::from(r));
            let sampled = fusion_sample(&slice, (f64::from(c) + 0.5, f64::from(r) + 0.5)).unwrap();
            assert!(
                (sampled - f(world)).abs() < 1e-2,
                "{c},{r}: {sampled} vs {}",
                f(world)
            );
        }
    }

    #[test]
    fn fused_slice_of_a_sagittal_plane() {
        let pet = axial_stack(16, 16, 10, 4.0, 4.0, [-30.0, -30.0, 1.0]);
        let f = |p: Vec3| (p.x + 2.0 * p.y + 3.0 * p.z) as f32;
        let v = volume_of(&pet, f);
        // Sagittal target at x = 3: columns along +y, rows along −z, 1 × 2 mm.
        let plane = ImagePlane {
            position: Vec3::new(3.0, -20.0, 30.0),
            row_cosines: Vec3::new(0.0, 1.0, 0.0),
            col_cosines: Vec3::new(0.0, 0.0, -1.0),
            row_spacing: 2.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        let slice = fused_slice(&v, &plane, (40, 14)).unwrap();
        for (c, r) in [(0u32, 0u32), (17, 5), (39, 13)] {
            let world = plane.pixel_to_world(f64::from(c), f64::from(r));
            let sampled = fusion_sample(&slice, (f64::from(c) + 0.5, f64::from(r) + 0.5)).unwrap();
            assert!((sampled - f(world)).abs() < 1e-2, "{c},{r}");
        }
    }

    #[test]
    fn plane_outside_the_volume_has_no_fusion() {
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let v = volume_of(&pet, |_| 1.0);
        // Footprint along z: −1 to 31 mm.
        let above = axial_stack(64, 64, 1, 1.0, 1.0, [-32.0, -32.0, 31.5]);
        assert_eq!(
            fused_slice(&v, &above.meta(0).plane.unwrap(), (64, 64)),
            None
        );
        let inside = axial_stack(64, 64, 1, 1.0, 1.0, [-32.0, -32.0, 30.5]);
        assert!(fused_slice(&v, &inside.meta(0).plane.unwrap(), (64, 64)).is_some());
        // In the plane but beside the image.
        let beside = axial_stack(64, 64, 1, 1.0, 1.0, [100.0, -32.0, 13.0]);
        assert_eq!(
            fused_slice(&v, &beside.meta(0).plane.unwrap(), (64, 64)),
            None
        );
    }

    #[test]
    fn fused_slice_is_cropped_to_the_voxels_meeting_the_image() {
        // PET covers x, y ∈ [−16, 16]; the CT image covers [−32, 32].
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let v = volume_of(&pet, |_| 1.0);
        let ct = axial_stack(64, 64, 1, 1.0, 1.0, [-31.5, -31.5, 13.0]);
        let slice = fused_slice(&v, &ct.meta(0).plane.unwrap(), (64, 64)).unwrap();
        assert!((slice.origin.0 - 16.0).abs() < 1e-9 && (slice.size.0 - 32.0).abs() < 1e-9);
        assert_eq!((slice.width, slice.height), (8, 8));
        // A small image (x ∈ [−5, 5]) inside the PET: the four voxel centres
        // closer than a voxel to it.
        let small = axial_stack(10, 10, 1, 1.0, 1.0, [-4.5, -4.5, 13.0]);
        let slice = fused_slice(&v, &small.meta(0).plane.unwrap(), (10, 10)).unwrap();
        assert_eq!((slice.width, slice.height), (4, 4));
        assert!((slice.origin.0 + 3.0).abs() < 1e-9 && (slice.size.0 - 16.0).abs() < 1e-9);
    }

    #[test]
    fn grid_follows_the_voxels_on_parallel_planes_else_half_a_voxel() {
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let f = |p: Vec3| (p.x + 2.0 * p.y + 3.0 * p.z) as f32;
        let v = volume_of(&pet, f);
        // Rotated 30° in the axial plane: not on the lattice.
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let plane = ImagePlane {
            position: Vec3::new(-10.0, -10.0, 13.0),
            row_cosines: Vec3::new(c, s, 0.0),
            col_cosines: Vec3::new(-s, c, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        let slice = fused_slice(&v, &plane, (20, 20)).unwrap();
        // 20 pixels every 2 mm (half of 4 mm).
        assert_eq!((slice.width, slice.height), (10, 10));
        let world = plane.pixel_to_world(7.0, 9.0);
        let sampled = fusion_sample(&slice, (7.5, 9.5)).unwrap();
        assert!(
            (sampled - f(world)).abs() < 1e-2,
            "{sampled} vs {}",
            f(world)
        );
        // Target pixels (5 mm) coarser than half a voxel, oblique: one sample per pixel.
        let coarse = ImagePlane {
            col_spacing: 5.0,
            row_spacing: 5.0,
            position: Vec3::new(-2.0, -2.0, 13.0),
            ..plane
        };
        let slice = fused_slice(&v, &coarse, (4, 4)).unwrap();
        assert!((slice.size.0 / f64::from(slice.width) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn blend_matches_the_seed_expectations() {
        let lut = Colormap::HotIron.lut_rgba();
        let (lower, upper) = (0.0, suv_scale().from_display(5.0));
        let bq = |suv: f64| suv_scale().from_display(suv) as f32;
        assert_eq!(
            blend([102; 3], bq(1.0), &lut, lower, upper, 0.5),
            [102, 51, 51]
        );
        let lesion = blend([102; 3], bq(4.0), &lut, lower, upper, 0.5);
        assert!(
            lesion
                .iter()
                .zip([178, 127, 76])
                .all(|(&a, b)| a.abs_diff(b) <= 1),
            "{lesion:?}"
        );
        let sphere = blend([255; 3], bq(3.0), &lut, lower, upper, 0.5);
        assert!(
            sphere
                .iter()
                .zip([255, 153, 127])
                .all(|(&a, b)| a.abs_diff(b) <= 1),
            "{sphere:?}"
        );
    }

    #[test]
    fn signed_values_hide_the_band_and_keep_both_signs() {
        use crate::colormap::Colormap;
        let lut = Colormap::Diverging.lut_rgba();
        let base = [100, 100, 100];
        let window = (-2.0, 2.0);
        // Within the band: the base.
        assert_eq!(blend_signed(base, 0.25, &lut, window, 0.25, 1.0), base);
        assert_eq!(blend_signed(base, -0.1, &lut, window, 0.2, 1.0), base);
        assert_eq!(blend_signed(base, f32::NAN, &lut, window, 0.2, 1.0), base);
        // Both ends, and beyond the window the end colours.
        assert_eq!(
            blend_signed(base, -2.0, &lut, window, 0.2, 1.0),
            [0, 40, 200]
        );
        assert_eq!(
            blend_signed(base, -9.0, &lut, window, 0.2, 1.0),
            [0, 40, 200]
        );
        assert_eq!(blend_signed(base, 2.0, &lut, window, 0.2, 1.0), [210, 0, 0]);
        assert_eq!(blend_signed(base, 9.0, &lut, window, 0.2, 1.0), [210, 0, 0]);
        // Half opacity mixes with the base.
        assert_eq!(
            blend_signed(base, 2.0, &lut, window, 0.2, 0.5),
            [155, 50, 50]
        );
    }

    #[test]
    fn values_below_the_lower_bound_are_transparent() {
        let lut = Colormap::Rainbow.lut_rgba();
        assert_eq!(blend([10, 20, 30], 0.0, &lut, 0.0, 10.0, 1.0), [10, 20, 30]);
        assert_eq!(
            blend([10, 20, 30], -5.0, &lut, 0.0, 10.0, 1.0),
            [10, 20, 30]
        );
        assert_eq!(blend([10, 20, 30], 10.0, &lut, 0.0, 10.0, 1.0), [255, 0, 0]);
        assert_eq!(
            blend([10, 20, 30], 10.0, &lut, 0.0, 10.0, 0.0),
            [10, 20, 30]
        );
    }

    #[test]
    fn default_window_is_0_to_5_suv() {
        let pet = axial_stack(4, 4, 4, 4.0, 4.0, [0.0, 0.0, 0.0]);
        let v = volume_of(&pet, |_| 1.0);
        let (lower, upper) = default_window(&v, &suv_scale(), true);
        assert_eq!(lower, 0.0);
        assert!((upper - 16_887.612_016).abs() < 1e-3);
    }

    #[test]
    fn default_window_without_suv_is_the_99_5_percentile() {
        // 1000 voxels: 0, then 1..=999.
        let pet = axial_stack(10, 10, 10, 1.0, 1.0, [0.0, 0.0, 0.0]);
        let v = volume_of(&pet, |p| (p.x + 10.0 * p.y + 100.0 * p.z) as f32);
        let scale = PetScale {
            unit: DisplayUnit::BqMl,
            factor: 1.0,
        };
        // 999 positive values: index round(998 × 0.995) = 993 → value 994.
        assert_eq!(default_window(&v, &scale, false), (0.0, 994.0));
        let zero = volume_of(&pet, |_| 0.0);
        assert_eq!(default_window(&zero, &scale, false), (0.0, 1.0));
    }

    #[test]
    fn volume_stats_count_each_voxel_once() {
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let v = volume_of(&pet, |p| (p.x + 100.0) as f32);
        let ct = axial_stack(64, 64, 1, 1.0, 1.0, [-31.5, -31.5, 13.0]);
        let plane = ct.meta(0).plane.unwrap();
        // CT pixels 36..40 have centres at x = 4.5..7.5: all in the voxel at x = 6.
        let pixels: Vec<(u32, u32)> = (36..40)
            .flat_map(|c| (36..40).map(move |r| (c, r)))
            .collect();
        let stats = volume_stats(&v, &plane, pixels).unwrap();
        assert_eq!((stats.voxels, stats.max, stats.mean), (1, 106.0, 106.0));
    }

    #[test]
    fn suv_max_is_a_true_voxel_value() {
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let v = volume_of(&pet, |p| (p.x + 100.0) as f32);
        let ct = axial_stack(64, 64, 1, 1.0, 1.0, [-31.5, -31.5, 13.0]);
        let plane = ct.meta(0).plane.unwrap();
        // x from 0.5 to 9.5: voxels at x = 2, 6, 10 (nearest), never interpolated values.
        let pixels: Vec<(u32, u32)> = (32..42).map(|c| (c, 32)).collect();
        let stats = volume_stats(&v, &plane, pixels).unwrap();
        assert_eq!((stats.voxels, stats.min, stats.max), (3, 102.0, 110.0));
        assert!((stats.mean - 106.0).abs() < 1e-9);
        assert_eq!(volume_stats(&v, &plane, Vec::new()), None);
    }

    #[test]
    fn volume_stats_std_dev() {
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let v = volume_of(&pet, |p| (p.x + 100.0) as f32);
        let ct = axial_stack(64, 64, 1, 1.0, 1.0, [-31.5, -31.5, 13.0]);
        let plane = ct.meta(0).plane.unwrap();
        // x from 0.5 to 13.5: voxels 102, 106, 110, 114, each counted once
        // however many pixels fall in it; population deviation 4 · 1.118.
        let pixels: Vec<(u32, u32)> = (32..46).map(|c| (c, 32)).collect();
        let stats = volume_stats(&v, &plane, pixels).unwrap();
        assert_eq!(stats.voxels, 4);
        assert!(
            (stats.std_dev - 20f64.sqrt()).abs() < 1e-9,
            "{}",
            stats.std_dev
        );
        assert!((stats.std_dev / 4.0 - 1.118).abs() < 1e-3);
        let one: Vec<(u32, u32)> = (36..40).map(|c| (c, 36)).collect();
        assert_eq!(volume_stats(&v, &plane, one).unwrap().std_dev, 0.0);
    }

    #[test]
    fn value_at_is_the_nearest_voxel() {
        let pet = axial_stack(8, 8, 8, 4.0, 4.0, [-14.0, -14.0, 1.0]);
        let v = volume_of(&pet, |p| (p.x + 100.0) as f32);
        assert_eq!(value_at(&v, Vec3::new(4.0, 0.0, 13.0)), Some(106.0));
        assert_eq!(value_at(&v, Vec3::new(3.9, 0.0, 13.0)), Some(102.0));
        assert_eq!(value_at(&v, Vec3::new(100.0, 0.0, 13.0)), None);
    }

    /// Release build: `cargo test -p oxideviewer-core --release fused_slice_of_a_512_ct_is_fast -- --ignored`.
    #[test]
    #[ignore]
    fn fused_slice_of_a_512_ct_is_fast() {
        let pet = axial_stack(192, 192, 300, 4.0, 4.0, [-382.0, -382.0, 0.0]);
        let v = volume_of(&pet, |p| (p.x * p.y) as f32);
        let ct = axial_stack(512, 512, 1, 0.98, 1.0, [-250.0, -250.0, 600.0]);
        let plane = ct.meta(0).plane.unwrap();
        let start = std::time::Instant::now();
        let runs = 20;
        for _ in 0..runs {
            std::hint::black_box(fused_slice(&v, &plane, (512, 512)));
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);
        println!("fused_slice: {ms:.2} ms");
        assert!(ms < 2.0, "{ms} ms");
    }

    /// Axial stack like `axial_stack`, with a frame of reference, a SOP UID
    /// prefix and optional extra attributes on every instance.
    fn series(
        prefix: &str,
        frame: Option<&str>,
        images: usize,
        slice_spacing: f64,
        z0: f64,
        extra: serde_json::Value,
    ) -> ImageStack {
        let mut instances: Vec<InstanceMeta> = (0..images)
            .map(|k| {
                let mut v = json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": [prefix]},
                    "00080018": {"vr": "UI", "Value": [format!("{prefix}.{k}")]},
                    "00280010": {"vr": "US", "Value": [16]},
                    "00280011": {"vr": "US", "Value": [16]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [-30.0, -30.0, z0 + slice_spacing * k as f64]},
                    "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                    "00280030": {"vr": "DS", "Value": [4.0, 4.0]}
                });
                if let Some(f) = frame {
                    v["00200052"] = json!({"vr": "UI", "Value": [f]});
                }
                for (key, value) in extra.as_object().unwrap() {
                    v[key] = value.clone();
                }
                InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    fn candidate<'a>(uid: &'a str, modality: &'a str, stack: &'a ImageStack) -> BaseCandidate<'a> {
        BaseCandidate {
            series_uid: uid,
            modality,
            series_number: None,
            stack,
        }
    }

    fn pet() -> ImageStack {
        series("pet", Some("F"), 10, 4.0, 0.0, json!({}))
    }

    #[test]
    fn choose_base_never_crosses_frames_of_reference() {
        let other = series("ct", Some("G"), 10, 4.0, 0.0, json!({}));
        assert_eq!(
            choose_base(&pet(), &[candidate("ct", "CT", &other)], &[]),
            Err(NoBase::NoCandidate)
        );
        let no_frame = series("pet", None, 10, 4.0, 0.0, json!({}));
        let also = series("ct", None, 10, 4.0, 0.0, json!({}));
        assert_eq!(
            choose_base(&no_frame, &[candidate("ct", "CT", &also)], &[]),
            Err(NoBase::NoFrameOfReference)
        );
        assert_eq!(choose_base(&pet(), &[], &[]), Err(NoBase::NoCandidate));
    }

    #[test]
    fn ct_wins_over_mr_and_others() {
        let (a, b, c) = (
            series("ot", Some("F"), 40, 1.0, 0.0, json!({})),
            series("mr", Some("F"), 40, 1.0, 0.0, json!({})),
            series("ct", Some("F"), 20, 2.0, 0.0, json!({})),
        );
        let list = [
            candidate("ot", "OT", &a),
            candidate("mr", "MR", &b),
            candidate("ct", "CT", &c),
        ];
        assert_eq!(choose_base(&pet(), &list, &[]).unwrap(), "ct");
        assert_eq!(choose_base(&pet(), &list[..2], &[]).unwrap(), "mr");
    }

    #[test]
    fn preferred_series_wins_when_it_qualifies() {
        let (mr, ct, far) = (
            series("mr", Some("F"), 40, 1.0, 0.0, json!({})),
            series("ct", Some("F"), 40, 1.0, 0.0, json!({})),
            series("far", Some("G"), 40, 1.0, 0.0, json!({})),
        );
        let list = [
            candidate("mr", "MR", &mr),
            candidate("ct", "CT", &ct),
            candidate("far", "CT", &far),
        ];
        assert_eq!(choose_base(&pet(), &list, &["mr"]).unwrap(), "mr");
        assert_eq!(choose_base(&pet(), &list, &["far"]).unwrap(), "ct");
    }

    #[test]
    fn a_base_of_the_overlay_study_comes_before_another_study() {
        let (ours, theirs, elsewhere) = (
            series("mr", Some("F"), 40, 1.0, 0.0, json!({})),
            series("ct", Some("F"), 40, 1.0, 0.0, json!({})),
            series("far", Some("G"), 40, 1.0, 0.0, json!({})),
        );
        let list = [
            candidate("ct", "CT", &theirs),
            candidate("mr", "MR", &ours),
            candidate("far", "CT", &elsewhere),
        ];
        // The MR of the PET's own study wins over the CT of another study,
        // even preferred (the cell's series).
        assert_eq!(
            choose_base_own_study_first(&pet(), &list, &["ct"], &["mr", "pet"]).unwrap(),
            "mr"
        );
        // Without a base in its own study, another study's of the same frame.
        assert_eq!(
            choose_base_own_study_first(&pet(), &list, &[], &["pet"]).unwrap(),
            "ct"
        );
        // Never one of another frame of reference.
        assert_eq!(
            choose_base_own_study_first(&pet(), &list[2..], &[], &["pet"]),
            Err(NoBase::NoCandidate)
        );
        // No study known: `choose_base` as is.
        assert_eq!(
            choose_base_own_study_first(&pet(), &list, &[], &[]).unwrap(),
            "ct"
        );
    }

    /// One RT Dose-like instance of `frames` frames, 3 mm apart from z = 4.
    fn dose_grid(frames: usize) -> ImageStack {
        let offsets: Vec<f64> = (0..frames).map(|k| 3.0 * k as f64).collect();
        let v = json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["dose"]},
            "00080018": {"vr": "UI", "Value": ["dose.1"]},
            "00080060": {"vr": "CS", "Value": ["RTDOSE"]},
            "00200052": {"vr": "UI", "Value": ["F"]},
            "00280008": {"vr": "IS", "Value": [frames]},
            "00280009": {"vr": "AT", "Value": ["3004000C"]},
            "3004000C": {"vr": "DS", "Value": offsets},
            "00280010": {"vr": "US", "Value": [16]},
            "00280011": {"vr": "US", "Value": [16]},
            "00280100": {"vr": "US", "Value": [32]},
            "00200032": {"vr": "DS", "Value": [-30.0, -30.0, 4.0]},
            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
            "00280030": {"vr": "DS", "Value": [3.0, 3.0]}
        });
        ImageStack::from_series(vec![
            InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap(),
        ])
    }

    #[test]
    fn overlap_of_a_dose_grid_uses_its_frames() {
        // Dose slabs from z = 2.5 to 122.5; CT images from 0 to 126.
        let ct = series("ct", Some("F"), 64, 2.0, 0.0, json!({}));
        assert!((overlap_mm(&dose_grid(40), &ct) - 120.0).abs() < 1e-9);
        assert_eq!(
            choose_base(&dose_grid(40), &[candidate("ct", "CT", &ct)], &[]).unwrap(),
            "ct"
        );
    }

    #[test]
    fn doses_are_never_bases() {
        let dose = dose_grid(40);
        assert_eq!(
            choose_base(&pet(), &[candidate("dose", "RTDOSE", &dose)], &[]),
            Err(NoBase::NoCandidate)
        );
    }

    #[test]
    fn first_preferred_series_wins() {
        let (x, y, ct) = (
            series("x", Some("G"), 40, 1.0, 0.0, json!({})),
            series("y", Some("F"), 40, 1.0, 0.0, json!({})),
            series("ct", Some("F"), 40, 1.0, 0.0, json!({})),
        );
        let list = [
            candidate("x", "CT", &x),
            candidate("y", "MR", &y),
            candidate("ct", "CT", &ct),
        ];
        assert_eq!(choose_base(&pet(), &list, &["x", "y"]).unwrap(), "y");
        assert_eq!(choose_base(&pet(), &list, &["ct", "y"]).unwrap(), "ct");
    }

    #[test]
    fn localizers_and_short_series_are_skipped() {
        let scout = series(
            "scout",
            Some("F"),
            10,
            4.0,
            0.0,
            json!({"00080008": {"vr": "CS", "Value": ["ORIGINAL", "PRIMARY", "LOCALIZER"]}}),
        );
        let short = series("short", Some("F"), 2, 4.0, 0.0, json!({}));
        let list = [
            candidate("scout", "CT", &scout),
            candidate("short", "CT", &short),
        ];
        assert_eq!(choose_base(&pet(), &list, &[]), Err(NoBase::NoCandidate));
    }

    #[test]
    fn a_series_with_a_localizer_stored_first_is_a_base() {
        let mpr = series(
            "mpr",
            Some("F"),
            10,
            4.0,
            0.0,
            json!({"00080008": {"vr": "CS", "Value": ["DERIVED", "PRIMARY", "AXIAL", "CT_SOM5 MPR"]}}),
        );
        let localizer = series(
            "loc",
            Some("F"),
            1,
            4.0,
            0.0,
            json!({
                "00080008": {"vr": "CS", "Value": ["DERIVED", "PRIMARY", "LOCALIZER", "CT_SOM5 MPR"]},
                "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 0, -1]}
            }),
        );
        let mut instances = localizer.instances;
        instances.extend(mpr.instances);
        sort_instances(&mut instances);
        let stack = ImageStack::from_series(instances);
        assert_eq!(stack.localizers.len(), 1);
        let list = [candidate("mpr", "CT", &stack)];
        assert_eq!(choose_base(&pet(), &list, &[]).unwrap(), "mpr");
    }

    #[test]
    fn fusion_base_refuses_colour_series() {
        let palette = series(
            "pal",
            Some("F"),
            10,
            4.0,
            0.0,
            json!({"00280004": {"vr": "CS", "Value": ["PALETTE COLOR"]}}),
        );
        let rgb = series(
            "rgb",
            Some("F"),
            10,
            4.0,
            0.0,
            json!({"00280002": {"vr": "US", "Value": [3]}}),
        );
        let list = [
            candidate("pal", "OT", &palette),
            candidate("rgb", "OT", &rgb),
        ];
        assert_eq!(choose_base(&pet(), &list, &[]), Err(NoBase::NoCandidate));
    }

    #[test]
    fn pet_and_nm_and_slides_are_never_bases() {
        let s = series("x", Some("F"), 10, 4.0, 0.0, json!({}));
        let list = [
            candidate("pt", "PT", &s),
            candidate("nm", "NM", &s),
            candidate("sm", "SM", &s),
        ];
        assert_eq!(choose_base(&pet(), &list, &[]), Err(NoBase::NoCandidate));
    }

    #[test]
    fn larger_overlap_wins_then_more_images_then_lower_number() {
        // PET slabs: z from −2 to 38; flat images of the others: z from 0 to 36.
        let half = series("half", Some("F"), 10, 2.0, 20.0, json!({}));
        let full = series("full", Some("F"), 10, 4.0, 0.0, json!({}));
        let away = series("away", Some("F"), 10, 4.0, 100.0, json!({}));
        assert!((overlap_mm(&pet(), &full) - 36.0).abs() < 1e-9);
        assert!((overlap_mm(&pet(), &half) - 18.0).abs() < 1e-9);
        assert_eq!(overlap_mm(&pet(), &away), 0.0);
        let list = [
            candidate("half", "CT", &half),
            candidate("full", "CT", &full),
            candidate("away", "CT", &away),
        ];
        assert_eq!(choose_base(&pet(), &list, &[]).unwrap(), "full");
        // Same overlap (0 to 36), more images.
        let dense = series("dense", Some("F"), 37, 1.0, 0.0, json!({}));
        let list = [
            candidate("full", "CT", &full),
            candidate("dense", "CT", &dense),
        ];
        assert_eq!(choose_base(&pet(), &list, &[]).unwrap(), "dense");
        let mut a = candidate("a", "CT", &full);
        let mut b = candidate("b", "CT", &full);
        (a.series_number, b.series_number) = (Some(3), Some(2));
        assert_eq!(choose_base(&pet(), &[a, b], &[]).unwrap(), "b");
    }

    #[test]
    fn sagittal_series_overlap_is_measured_along_the_pet_normal() {
        // Sagittal images of 16 rows × 4 mm going down from z = 50: z ∈ [−12, 52].
        let mut sagittal = series(
            "sag",
            Some("F"),
            5,
            4.0,
            0.0,
            json!({"00200037": {"vr": "DS", "Value": [0, 1, 0, 0, 0, -1]}}),
        );
        for (k, m) in sagittal.instances.iter_mut().enumerate() {
            let plane = m.plane.as_mut().unwrap();
            plane.position = Vec3::new(4.0 * k as f64, -30.0, 50.0);
        }
        let sagittal = ImageStack::from_series(sagittal.instances);
        assert!((overlap_mm(&pet(), &sagittal) - 40.0).abs() < 1e-9);
    }
}
