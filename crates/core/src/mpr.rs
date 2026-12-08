//! Rotated orthogonal MPR planes (BF-04): one orientation per base series, the grid of each
//! plane, and the screen angle of a rotation handle.
//!
//! - **Orientation.** `MprOrientation` is one rotation of patient space shared by the three
//!   planes of a base series: plane `P` has the unit normal `R · n₀(P)`, where `n₀(P)` is the
//!   direction in which its images follow each other at the identity, a volume axis
//!   (`Volume::plane_axes`). The three normals stay orthogonal by construction. Rotating in the
//!   view of a plane composes on the left about that view's normal (`rotated`), which keeps that
//!   view's normal.
//! - **Image axes.** The rows and columns of a turned plane are those of the identity carried by
//!   the least rotation taking `n₀(P)` onto its normal (no spin about the normal): a plane whose
//!   normal does not change keeps its image, so rotating in a view turns the two other planes
//!   and leaves the view's own image as it was (only its crosshair lines turn); a coronal plane
//!   turned about the head-feet axis keeps the head up.
//! - **Grid.** `plane_grid` gives `PlaneGrid::Lattice` (today's exact copy of voxels) at the
//!   identity, or whenever each of the plane's three directions is within `PARALLEL_SIN` of a
//!   volume axis (a quarter turn permutes the axes); else `PlaneGrid::Oblique`: square pixels at
//!   the volume's smallest spacing, as many images along the normal at that step, covering the
//!   projection of the volume's eight corners, centred on the volume, at most
//!   `MAX_OBLIQUE_SIDE` pixels or images per side (the spacing grows instead).
//!
//! Nothing here panics: non-finite angles leave an orientation unchanged, a degenerate or
//! non-finite matrix counts as the identity, a degenerate volume keeps its lattice planes.

use serde::{Deserialize, Serialize};

use crate::annotation::MprPlaneRef;
use crate::camera::Camera2D;
use crate::geometry::{ImagePlane, Vec3};
use crate::rtstruct::section::PARALLEL_SIN;
use crate::stack::ImageStack;
use crate::volume::{MprPlane, PlaneAxes, Volume};

/// Largest width, height and image count of an oblique grid.
pub const MAX_OBLIQUE_SIDE: u32 = 2048;
/// Largest pixel count of a plane previewed while a rotation handle is dragged (task 0 of
/// BF-04: 2¹⁷ pixels take about 5 ms in wasm).
pub const PREVIEW_MAX_PIXELS: u64 = 1 << 17;
/// Largest difference of an entry with the identity matrix for `is_identity`.
const IDENTITY_TOLERANCE: f64 = 1e-12;

type Mat3 = [[f64; 3]; 3];

const IDENTITY_M: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn apply(m: &Mat3, v: Vec3) -> Vec3 {
    Vec3::new(
        m[0][0] * v.x + m[0][1] * v.y + m[0][2] * v.z,
        m[1][0] * v.x + m[1][1] * v.y + m[1][2] * v.z,
        m[2][0] * v.x + m[2][1] * v.y + m[2][2] * v.z,
    )
}

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            *x = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    m
}

fn column(m: &Mat3, j: usize) -> Vec3 {
    Vec3::new(m[0][j], m[1][j], m[2][j])
}

fn from_columns(c: [Vec3; 3]) -> Mat3 {
    [
        [c[0].x, c[1].x, c[2].x],
        [c[0].y, c[1].y, c[2].y],
        [c[0].z, c[1].z, c[2].z],
    ]
}

/// Rotation by `angle` about the unit `axis` (right-hand rule), by Rodrigues' formula.
fn axis_angle(axis: Vec3, angle: f64) -> Mat3 {
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    let Vec3 { x, y, z } = axis;
    [
        [c + t * x * x, t * x * y - s * z, t * x * z + s * y],
        [t * x * y + s * z, c + t * y * y, t * y * z - s * x],
        [t * x * z - s * y, t * y * z + s * x, c + t * z * z],
    ]
}

/// The least rotation taking the unit `from` onto the unit `to`; a half turn about `half_turn`
/// (a unit vector orthogonal to `from`) when they are opposite.
fn swing(from: Vec3, to: Vec3, half_turn: Vec3) -> Mat3 {
    let axis = from.cross(to);
    let (s, c) = (axis.norm(), from.dot(to));
    if !(s.is_finite() && c.is_finite()) {
        return IDENTITY_M;
    }
    if s < 1e-12 {
        return if c >= 0.0 {
            IDENTITY_M
        } else {
            axis_angle(half_turn, std::f64::consts::PI)
        };
    }
    axis_angle(axis.scale(1.0 / s), s.atan2(c))
}

/// Unit `v` without its components along the unit vectors `along`; `None` when nothing is left.
fn orthogonal_unit(v: Vec3, along: &[Vec3]) -> Option<Vec3> {
    let w = along.iter().fold(v, |w, &a| w - a.scale(w.dot(a)));
    let n = w.norm();
    (n.is_finite() && n > 1e-9).then(|| w.scale(1.0 / n))
}

/// Unit index normal, image rows and image columns of the planes of axes `a`: the volume axes
/// they follow, signed as the images do.
fn axes_directions(volume: &Volume, a: &PlaneAxes) -> (Vec3, Vec3, Vec3) {
    let axes = volume.axes();
    let signed = |i: usize, flip: bool| {
        let v = axes[i].0.normalized();
        if flip { -v } else { v }
    };
    (
        signed(a.fixed, a.flip_fixed),
        signed(a.right, a.flip_right),
        signed(a.down, a.flip_down),
    )
}

/// The rotation of patient space shared by the three MPR planes of a base series, as a
/// row-major matrix applied to column vectors (`m · v`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MprOrientation {
    pub m: [[f64; 3]; 3],
}

impl Default for MprOrientation {
    fn default() -> Self {
        MprOrientation::IDENTITY
    }
}

impl MprOrientation {
    /// The planes of the volume's grid (`Volume::plane_axes`), exactly.
    pub const IDENTITY: MprOrientation = MprOrientation { m: IDENTITY_M };

    /// `v` rotated.
    pub fn apply(&self, v: Vec3) -> Vec3 {
        apply(&self.m, v)
    }

    /// Whether every entry is within 1e-12 of the identity's.
    pub fn is_identity(&self) -> bool {
        self.m
            .iter()
            .flatten()
            .zip(IDENTITY_M.iter().flatten())
            .all(|(a, b)| (a - b).abs() <= IDENTITY_TOLERANCE)
    }

    /// The nearest rotation by Gram-Schmidt on the columns (the third one rebuilt as the cross
    /// product of the first two); the identity for a degenerate, non-finite or mirroring matrix.
    pub fn orthonormalized(&self) -> MprOrientation {
        let c = [0, 1, 2].map(|j| column(&self.m, j));
        let Some(e0) = orthogonal_unit(c[0], &[]) else {
            return MprOrientation::IDENTITY;
        };
        let Some(e1) = orthogonal_unit(c[1], &[e0]) else {
            return MprOrientation::IDENTITY;
        };
        let e2 = e0.cross(e1);
        // NaN in the third column, or a mirror: not a rotation.
        let handed = c[2].dot(e2);
        if handed.is_nan() || handed <= 0.0 {
            return MprOrientation::IDENTITY;
        }
        MprOrientation {
            m: from_columns([e0, e1, e2]),
        }
    }

    /// This orientation rotated by `angle_rad` about `axis` (patient space, right-hand rule),
    /// composed on the left and renormalised; unchanged for a non-finite angle or a null or
    /// non-finite axis.
    pub fn rotated_about(&self, axis: Vec3, angle_rad: f64) -> MprOrientation {
        let n = axis.norm();
        if !angle_rad.is_finite() || !finite(axis) || n < 1e-12 {
            return *self;
        }
        let r = axis_angle(axis.scale(1.0 / n), angle_rad);
        MprOrientation {
            m: mul(&r, &self.orthonormalized().m),
        }
        .orthonormalized()
    }

    /// This orientation rotated by `angle_rad` in the view of `view`: about the normal of its
    /// images (`ImagePlane::normal`, rows × columns), so that a positive angle turns the two
    /// other planes' lines from the view's rows towards its columns (clockwise on an unflipped
    /// screen, the angle `rotation_from_drag` gives). The view's own image does not change.
    pub fn rotated(&self, volume: &Volume, view: MprPlane, angle_rad: f64) -> MprOrientation {
        let (_, right, down) = self.directions(volume, view);
        self.rotated_about(right.cross(down), angle_rad)
    }

    /// Unit index normal (the direction in which the images follow each other), image rows
    /// (left → right) and image columns (top → bottom) of `plane`: at the identity, the volume
    /// axes of `Volume::plane_axes`; else the normal rotated, and the identity's image axes
    /// carried by the least rotation onto that normal.
    pub fn directions(&self, volume: &Volume, plane: MprPlane) -> (Vec3, Vec3, Vec3) {
        let canonical = axes_directions(volume, &volume.plane_axes(plane));
        let m = self.orthonormalized();
        if m.is_identity() {
            return canonical;
        }
        let (n0, r0, d0) = canonical;
        let n = m.apply(n0).normalized();
        let s = swing(n0, n, d0);
        let frame = orthogonal_unit(apply(&s, r0), &[n])
            .and_then(|r| Some((r, orthogonal_unit(apply(&s, d0), &[n, r])?)));
        match frame {
            Some((r, d)) if finite(n) => (n, r, d),
            _ => canonical,
        }
    }

    /// Angle in degrees between `plane` and its identity plane (between their normals, as
    /// lines: 0 to 90°), for the corner text.
    pub fn angle_from_identity_deg(&self, volume: &Volume, plane: MprPlane) -> f64 {
        let n0 = axes_directions(volume, &volume.plane_axes(plane)).0;
        let n = self.directions(volume, plane).0;
        let cos = n.dot(n0).abs().min(1.0);
        if cos.is_finite() {
            cos.acos().to_degrees()
        } else {
            0.0
        }
    }

    /// The least change of this orientation that shows the plane of `plane_ref` (a measurement
    /// drawn on an MPR plane): `S · R`, `S` the least rotation taking the current normal of its
    /// plane onto the recorded one. That plane's image axes then are the recorded ones (they
    /// follow from its normal); an orientation that already shows it is kept. Its plane is the
    /// one it names, or for another name (« Oblique ») the plane whose identity normal is the
    /// closest. `None` for degenerate vectors.
    pub fn aligned_to(&self, volume: &Volume, plane_ref: &MprPlaneRef) -> Option<MprOrientation> {
        let (plane, target) = recorded_normal(volume, plane_ref)?;
        let current = self.orthonormalized();
        let (n, _, d) = current.directions(volume, plane);
        let s = swing(n, target, d);
        Some(
            MprOrientation {
                m: mul(&s, &current.m),
            }
            .orthonormalized(),
        )
    }

    /// The orientation of a measurement's plane (decision 3 of BF-04): `aligned_to` from the
    /// identity. A plane turned by one rotation about an axis in it (rotations in one other view)
    /// gives back that rotation exactly; after rotations in two views, only the measurement's
    /// plane is restored (its spin about its own normal is not in `MprPlaneRef`).
    pub fn from_plane_ref(volume: &Volume, plane_ref: &MprPlaneRef) -> Option<MprOrientation> {
        MprOrientation::IDENTITY.aligned_to(volume, plane_ref)
    }
}

/// The plane of `plane_ref` and its index normal (`directions().0`) as recorded.
fn recorded_normal(volume: &Volume, plane_ref: &MprPlaneRef) -> Option<(MprPlane, Vec3)> {
    let image = orthogonal_unit(plane_ref.right.cross(plane_ref.down), &[])
        .or_else(|| orthogonal_unit(plane_ref.normal, &[]))?;
    let identity = |p: MprPlane| axes_directions(volume, &volume.plane_axes(p));
    let named = MprPlane::from_name(&plane_ref.plane_name);
    let plane = named.unwrap_or_else(|| {
        MprPlane::ALL
            .into_iter()
            .max_by(|&a, &b| {
                let along = |p: MprPlane| identity(p).0.dot(image).abs();
                along(a).total_cmp(&along(b))
            })
            .unwrap_or(MprPlane::Axial)
    });
    let (n0, r0, d0) = identity(plane);
    // Rows × columns is the index normal or its opposite, the same for every orientation.
    let handed = if r0.cross(d0).dot(n0) < 0.0 {
        -1.0
    } else {
        1.0
    };
    let mut target = image.scale(handed);
    if named.is_none() && target.dot(n0) < 0.0 {
        target = -target;
    }
    Some((plane, target))
}

/// Resolution of an oblique grid: full, or its pixels `n` times larger (the preview while a
/// handle is dragged). The images along the normal do not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridScale {
    Full,
    Reduced(u32),
}

impl GridScale {
    fn factor(self) -> f64 {
        match self {
            GridScale::Full => 1.0,
            GridScale::Reduced(f) => f64::from(f.max(1)),
        }
    }
}

/// A projection thickness mode (BF-04, task 3 completes the projections).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SlabMode {
    Mip,
    MinIp,
    Mean,
}

impl SlabMode {
    /// Its name in the corner text, in French (`i18n::overlay_line` translates it).
    pub fn label(self) -> &'static str {
        match self {
            SlabMode::Mip => "MIP",
            SlabMode::MinIp => "MinIP",
            SlabMode::Mean => "Moy.",
        }
    }
}

/// A projection thickness: modality values combined along the normal within ±`thickness_mm`/2.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Slab {
    pub mode: SlabMode,
    pub thickness_mm: f64,
}

impl Slab {
    /// Thickest slab, in mm.
    pub const MAX_THICKNESS_MM: f64 = 100.0;

    /// A slab of at most `MAX_THICKNESS_MM`; `None` for a thickness that is not finite and
    /// positive.
    pub fn new(mode: SlabMode, thickness_mm: f64) -> Option<Slab> {
        (thickness_mm.is_finite() && thickness_mm > 0.0).then(|| Slab {
            mode,
            thickness_mm: thickness_mm.min(Slab::MAX_THICKNESS_MM),
        })
    }

    /// Whether it is thicker than the images' step: a thinner one changes nothing.
    pub fn is_active(&self, step: f64) -> bool {
        self.thickness_mm > step
    }
}

/// Tolerance on a slab's bounds, in mm: a sample at `|d| ≤ thickness / 2 + SLAB_TOLERANCE_MM`
/// from the central plane is in it (bounds included).
pub const SLAB_TOLERANCE_MM: f64 = 1e-3;
/// Largest number of samples on each side of a slab's central plane (`slab_offsets`): a finer
/// step grows instead.
pub const MAX_SLAB_HALF_SAMPLES: usize = 512;

/// Offsets in mm along the normal of the samples of a `thickness_mm` slab (at most
/// `Slab::MAX_THICKNESS_MM`) taken every `step` mm: `−n·step … n·step`, every one within
/// `thickness / 2 + SLAB_TOLERANCE_MM` (bounds included), ascending, `n` at most
/// `MAX_SLAB_HALF_SAMPLES` (the step then grows to `thickness / 2 / n`). `[0.0]`, the central
/// plane alone, for a slab no thicker than about twice the step, or a thickness or a step
/// that is not finite and positive.
pub fn slab_offsets(thickness_mm: f64, step: f64) -> Vec<f64> {
    if !(thickness_mm.is_finite() && thickness_mm > 0.0 && step.is_finite() && step > 0.0) {
        return vec![0.0];
    }
    let half = thickness_mm.min(Slab::MAX_THICKNESS_MM) / 2.0;
    let n = ((half + SLAB_TOLERANCE_MM) / step).floor();
    let (n, step) = if n > MAX_SLAB_HALF_SAMPLES as f64 {
        (MAX_SLAB_HALF_SAMPLES, half / MAX_SLAB_HALF_SAMPLES as f64)
    } else {
        (n as usize, step)
    };
    let n = n as i64;
    (-n..=n).map(|i| i as f64 * step).collect()
}

/// Images of a lattice grid (`count` images `step` mm apart) in a `thickness_mm` slab about
/// image `index`, ascending: those within `thickness / 2 + SLAB_TOLERANCE_MM` of it (as
/// `stack_slab_frames`), cut at the grid's ends; past `MAX_SLAB_HALF_SAMPLES` on a side, one
/// in `k` (the smallest `k` that fits), so that they still reach the slab's bounds as
/// `slab_offsets` does. `index` alone for a thickness or a step that is not finite and
/// positive; empty past the grid.
pub fn lattice_slab_images(index: usize, count: usize, step: f64, thickness_mm: f64) -> Vec<usize> {
    if index >= count {
        return Vec::new();
    }
    if !(thickness_mm.is_finite() && thickness_mm > 0.0 && step.is_finite() && step > 0.0) {
        return vec![index];
    }
    let half = thickness_mm.min(Slab::MAX_THICKNESS_MM) / 2.0 + SLAB_TOLERANCE_MM;
    let n = (half / step).floor() as usize;
    let k = n.div_ceil(MAX_SLAB_HALF_SAMPLES).max(1);
    let below = (0..=n / k).rev().filter_map(|i| index.checked_sub(i * k));
    let above = (1..=n / k)
        .map(|i| index + i * k)
        .take_while(|&j| j < count);
    below.chain(above).collect()
}

/// Frames of `stack` in the slab `slab` about frame `index`, in stack order: those whose
/// plane is parallel to the central one (same rows and columns within 1e-3, same pixel
/// size) and whose real distance to it along its normal is at most `thickness / 2 +
/// SLAB_TOLERANCE_MM`, whatever the spacing (irregular stacks) or the in-plane shift (gantry
/// tilt). `index` alone when its frame has no geometry; empty past the stack. A frame of
/// another orientation (a localizer, a turned image) never enters.
pub fn stack_slab_frames(stack: &ImageStack, index: usize, slab: Slab) -> Vec<usize> {
    if index >= stack.len() {
        return Vec::new();
    }
    let Some(centre) = stack.plane(index) else {
        return vec![index];
    };
    let normal = centre.normal();
    if !(finite(normal) && finite(centre.position)) || normal.norm() < 0.5 {
        return vec![index];
    }
    let size = |i: usize| stack.meta(i).pixel.as_ref().map(|p| (p.columns, p.rows));
    let half = slab.thickness_mm.min(Slab::MAX_THICKNESS_MM) / 2.0 + SLAB_TOLERANCE_MM;
    let same = |a: Vec3, b: Vec3| (a - b).norm() < 1e-3;
    (0..stack.len())
        .filter(|&i| {
            i == index
                || stack.plane(i).is_some_and(|p| {
                    size(i) == size(index)
                        && same(p.row_cosines, centre.row_cosines)
                        && same(p.col_cosines, centre.col_cosines)
                        && (p.position - centre.position).dot(normal).abs() <= half
                })
        })
        .collect()
}

/// A running projection of samples: their maximum, minimum or mean, NaN ignored.
#[derive(Debug, Clone, Copy)]
struct Fold {
    acc: f64,
    count: u32,
    /// Whether any sample came, NaN or not.
    seen: bool,
}

impl Fold {
    fn new(mode: SlabMode) -> Fold {
        Fold {
            acc: match mode {
                SlabMode::Mip => f64::NEG_INFINITY,
                SlabMode::MinIp => f64::INFINITY,
                SlabMode::Mean => 0.0,
            },
            count: 0,
            seen: false,
        }
    }

    #[inline]
    fn push(&mut self, mode: SlabMode, v: f32) {
        self.seen = true;
        if v.is_nan() {
            return;
        }
        let v = f64::from(v);
        self.acc = match mode {
            SlabMode::Mip => self.acc.max(v),
            SlabMode::MinIp => self.acc.min(v),
            SlabMode::Mean => self.acc + v,
        };
        self.count += 1;
    }

    /// The projection; NaN when every sample was NaN, `fill` without any sample.
    fn value(&self, mode: SlabMode, fill: f32) -> f32 {
        if self.count == 0 {
            return if self.seen { f32::NAN } else { fill };
        }
        match mode {
            SlabMode::Mean => (self.acc / f64::from(self.count)) as f32,
            _ => self.acc as f32,
        }
    }
}

/// `frames` combined pixel by pixel into `out` by `mode`: maximum (MIP), minimum (MinIP) or
/// arithmetic mean (sums in `f64`) of the modality values, NaN ignored; NaN where no frame
/// has a valid value (a frame shorter than `out` has none beyond its end). The oracle of the
/// slabs of a native stack (`stack_slab_frames`); work may be split by passing the same rows
/// of every frame and of `out`.
pub fn combine_frames(frames: &[&[f32]], mode: SlabMode, out: &mut [f32]) {
    // The extremes in `f32` (exact), frame after frame: `f32::max` and `f32::min` keep the
    // other operand of a NaN, so NaN stays only where no frame has a value.
    let extreme = |out: &mut [f32], pick: fn(f32, f32) -> f32| {
        out.fill(f32::NAN);
        for frame in frames {
            for (o, &v) in out.iter_mut().zip(frame.iter()) {
                *o = pick(*o, v);
            }
        }
    };
    match mode {
        SlabMode::Mip => return extreme(out, f32::max),
        SlabMode::MinIp => return extreme(out, f32::min),
        SlabMode::Mean => {}
    }
    // Sums in `f64`, frame after frame (the order of the folds).
    let mut sums = vec![0.0f64; out.len()];
    let mut counts = vec![0u32; out.len()];
    for frame in frames {
        for ((s, n), &v) in sums.iter_mut().zip(counts.iter_mut()).zip(frame.iter()) {
            if !v.is_nan() {
                *s += f64::from(v);
                *n += 1;
            }
        }
    }
    for ((o, s), &n) in out.iter_mut().zip(&sums).zip(&counts) {
        *o = if n == 0 {
            f32::NAN
        } else {
            (s / f64::from(n)) as f32
        };
    }
}

/// Slab folds of a row of pixels, for `Volume::slab_plane_rows`.
pub(crate) struct RowFolds {
    mode: SlabMode,
    folds: Vec<Fold>,
}

impl RowFolds {
    pub(crate) fn new(mode: SlabMode, len: usize) -> RowFolds {
        RowFolds {
            mode,
            folds: vec![Fold::new(mode); len],
        }
    }

    /// Starts again, without any sample.
    pub(crate) fn reset(&mut self) {
        let mode = self.mode;
        self.folds.fill(Fold::new(mode));
    }

    /// Adds sample `v` of pixel `i`.
    pub(crate) fn push_one(&mut self, i: usize, v: f32) {
        if let Some(f) = self.folds.get_mut(i) {
            f.push(self.mode, v);
        }
    }

    /// Adds `values` as the samples of pixels `start..`.
    pub(crate) fn push(&mut self, start: usize, values: &[f32]) {
        for (f, &v) in self.folds[start..].iter_mut().zip(values) {
            f.push(self.mode, v);
        }
    }

    /// The projections into `out`: NaN where every sample was NaN, `fill` where none came
    /// (outside the volume).
    pub(crate) fn finish(&self, out: &mut [f32], fill: f32) {
        for (o, f) in out.iter_mut().zip(&self.folds) {
            *o = f.value(self.mode, fill);
        }
    }
}

/// The images of one MPR plane of a volume.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaneGrid {
    /// Voxels of the volume's grid copied as they are (`Volume::reslice` along `axes`).
    Lattice { plane: MprPlane, axes: PlaneAxes },
    /// Trilinear samples: pixel `(x, y)` of image `i` is at
    /// `origin + right·x·spacing + down·y·spacing + normal·i·step`.
    Oblique {
        plane: MprPlane,
        /// Centre of the top-left pixel of image 0.
        origin: Vec3,
        right: Vec3,
        down: Vec3,
        /// Unit index normal: image `i + 1` is `step` mm further along it.
        normal: Vec3,
        /// Pixel size (square pixels), in mm.
        spacing: f64,
        /// Distance between images, in mm.
        step: f64,
        cols: u32,
        rows: u32,
        count: usize,
    },
}

impl PlaneGrid {
    pub fn plane(&self) -> MprPlane {
        match *self {
            PlaneGrid::Lattice { plane, .. } | PlaneGrid::Oblique { plane, .. } => plane,
        }
    }

    pub fn is_lattice(&self) -> bool {
        matches!(self, PlaneGrid::Lattice { .. })
    }

    /// Width and height of its images.
    pub fn size(&self, volume: &Volume) -> (u32, u32) {
        match *self {
            PlaneGrid::Lattice { axes, .. } => {
                let (w, h) = volume.plane_size_axes(&axes);
                let side = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
                (side(w), side(h))
            }
            PlaneGrid::Oblique { cols, rows, .. } => (cols, rows),
        }
    }

    /// Pixels of one image, in `u64`.
    pub fn pixels(&self, volume: &Volume) -> u64 {
        let (w, h) = self.size(volume);
        u64::from(w) * u64::from(h)
    }

    /// Number of images.
    pub fn count(&self, volume: &Volume) -> usize {
        match *self {
            PlaneGrid::Lattice { axes, .. } => volume.slice_count_axes(&axes),
            PlaneGrid::Oblique { count, .. } => count,
        }
    }

    /// Distance between images, in mm.
    pub fn step(&self, volume: &Volume) -> f64 {
        match *self {
            PlaneGrid::Lattice { axes, .. } => volume.axes()[axes.fixed].2,
            PlaneGrid::Oblique { step, .. } => step,
        }
    }

    /// Whether `other` gives the same images: an equal lattice grid, or an oblique grid of
    /// the same plane and sizes whose origin is within `GRID_TOLERANCE_MM` and whose
    /// directions, spacing and step are within `GRID_TOLERANCE` (relative). Rotating in a
    /// view moves that view's normal by about 1e-16: its images must not be computed again.
    pub fn close_to(&self, other: &PlaneGrid) -> bool {
        match (*self, *other) {
            (PlaneGrid::Lattice { .. }, PlaneGrid::Lattice { .. }) => self == other,
            (
                PlaneGrid::Oblique {
                    plane,
                    origin,
                    right,
                    down,
                    normal,
                    spacing,
                    step,
                    cols,
                    rows,
                    count,
                },
                PlaneGrid::Oblique {
                    plane: plane_b,
                    origin: origin_b,
                    right: right_b,
                    down: down_b,
                    normal: normal_b,
                    spacing: spacing_b,
                    step: step_b,
                    cols: cols_b,
                    rows: rows_b,
                    count: count_b,
                },
            ) => {
                let near = |a: f64, b: f64| (a - b).abs() <= GRID_TOLERANCE * a.abs().max(1.0);
                plane == plane_b
                    && (cols, rows, count) == (cols_b, rows_b, count_b)
                    && (origin - origin_b).norm() <= GRID_TOLERANCE_MM
                    && (right - right_b).norm() <= GRID_TOLERANCE
                    && (down - down_b).norm() <= GRID_TOLERANCE
                    && (normal - normal_b).norm() <= GRID_TOLERANCE
                    && near(spacing, spacing_b)
                    && near(step, step_b)
            }
            _ => false,
        }
    }
}

/// Largest difference of two directions (or relative difference of two spacings) of grids
/// that `PlaneGrid::close_to` takes for one.
pub const GRID_TOLERANCE: f64 = 1e-9;
/// Largest distance between the origins of grids that `PlaneGrid::close_to` takes for one, mm.
pub const GRID_TOLERANCE_MM: f64 = 1e-6;

/// The volume axes followed by the unit directions `(normal, right, down)`, each within
/// `PARALLEL_SIN` of a distinct one.
fn lattice_axes(volume: &Volume, (n, r, d): (Vec3, Vec3, Vec3)) -> Option<PlaneAxes> {
    let axes = volume.axes();
    let find = |v: Vec3| {
        (0..3).find_map(|i| {
            let a = axes[i].0.normalized();
            (v.cross(a).norm() < PARALLEL_SIN).then_some((i, v.dot(a) < 0.0))
        })
    };
    let ((fixed, flip_fixed), (right, flip_right), (down, flip_down)) =
        (find(n)?, find(r)?, find(d)?);
    (fixed != right && fixed != down && right != down).then_some(PlaneAxes {
        fixed,
        right,
        down,
        flip_fixed,
        flip_right,
        flip_down,
    })
}

/// The oblique grid of directions `(normal, right, down)`; `None` for a degenerate volume.
fn oblique_grid(
    volume: &Volume,
    plane: MprPlane,
    (normal, right, down): (Vec3, Vec3, Vec3),
    scale: GridScale,
) -> Option<PlaneGrid> {
    let corners = volume.corners();
    let centre = corners
        .iter()
        .fold(Vec3::default(), |a, &c| a + c)
        .scale(1.0 / 8.0);
    // The box is symmetric about its centre: twice the largest projection.
    let extent = |v: Vec3| {
        2.0 * corners
            .iter()
            .map(|&c| (c - centre).dot(v).abs())
            .fold(0.0, f64::max)
    };
    let (width, height, depth) = (extent(right), extent(down), extent(normal));
    let base = volume.min_spacing();
    if !(finite(centre)
        && width.is_finite()
        && height.is_finite()
        && depth.is_finite()
        && base.is_finite()
        && base > 0.0)
    {
        return None;
    }
    let side = f64::from(MAX_OBLIQUE_SIDE);
    let spacing = base.max(width / side).max(height / side) * scale.factor();
    let step = base.max(depth / side);
    // Whole cells covering `e`, 1 to `MAX_OBLIQUE_SIDE` (a saturating cast of a finite value).
    let cells = |e: f64, s: f64| (e / s - 1e-9).ceil().clamp(1.0, side) as u32;
    let (cols, rows, count) = (
        cells(width, spacing),
        cells(height, spacing),
        cells(depth, step),
    );
    let half = |n: u32, s: f64| (f64::from(n) - 1.0) * s / 2.0;
    Some(PlaneGrid::Oblique {
        plane,
        origin: centre
            - right.scale(half(cols, spacing))
            - down.scale(half(rows, spacing))
            - normal.scale(half(count, step)),
        right,
        down,
        normal,
        spacing,
        step,
        cols,
        rows,
        count: count as usize,
    })
}

/// The grid of `plane` turned by `orientation`: the volume's own planes
/// (`Volume::plane_axes`) at the identity, a lattice grid when each direction follows a volume
/// axis (`scale` then has no effect), else an oblique one.
pub fn plane_grid(
    volume: &Volume,
    orientation: &MprOrientation,
    plane: MprPlane,
    scale: GridScale,
) -> PlaneGrid {
    let identity = PlaneGrid::Lattice {
        plane,
        axes: volume.plane_axes(plane),
    };
    if orientation.orthonormalized().is_identity() {
        return identity;
    }
    let directions = orientation.directions(volume, plane);
    if let Some(axes) = lattice_axes(volume, directions) {
        return PlaneGrid::Lattice { plane, axes };
    }
    oblique_grid(volume, plane, directions, scale).unwrap_or(identity)
}

/// The resolution of a plane previewed while a handle is dragged: ½, else ¼, else ⅛, the first
/// that fits `PREVIEW_MAX_PIXELS` (task 0 of BF-04); `Full` for a lattice plane (a copy).
pub fn preview_scale(volume: &Volume, orientation: &MprOrientation, plane: MprPlane) -> GridScale {
    let factors = [2, 4, 8];
    for f in factors {
        let grid = plane_grid(volume, orientation, plane, GridScale::Reduced(f));
        if grid.is_lattice() {
            return GridScale::Full;
        }
        if grid.pixels(volume) <= PREVIEW_MAX_PIXELS {
            return GridScale::Reduced(f);
        }
    }
    GridScale::Reduced(8)
}

/// Index of the image of `grid` passing closest to `world`, if within its images.
pub fn index_of(volume: &Volume, grid: &PlaneGrid, world: Vec3) -> Option<usize> {
    match *grid {
        PlaneGrid::Lattice { axes, .. } => volume.index_of_axes(&axes, world),
        PlaneGrid::Oblique {
            origin,
            normal,
            step,
            count,
            ..
        } => {
            let i = ((world - origin).dot(normal) / step).round();
            (i >= 0.0 && i < count as f64).then_some(i as usize)
        }
    }
}

/// `point` moved along the normal of `grid` onto its image `index`.
pub fn move_to_index(volume: &Volume, grid: &PlaneGrid, point: Vec3, index: usize) -> Vec3 {
    match *grid {
        PlaneGrid::Lattice { axes, .. } => volume.move_to_index_axes(&axes, point, index),
        PlaneGrid::Oblique {
            origin,
            normal,
            step,
            ..
        } => point + normal.scale(index as f64 * step - (point - origin).dot(normal)),
    }
}

/// Patient geometry of image `index` of `grid`; its slice thickness is that of `slab` when it is
/// thicker than the step, else the step.
pub fn plane_geometry(
    volume: &Volume,
    grid: &PlaneGrid,
    index: usize,
    slab: Option<Slab>,
) -> ImagePlane {
    let step = grid.step(volume);
    let thickness = slab
        .filter(|s| s.is_active(step))
        .map_or(step, |s| s.thickness_mm);
    match *grid {
        PlaneGrid::Lattice { axes, .. } => ImagePlane {
            slice_thickness: Some(thickness),
            ..volume.plane_geometry_axes(&axes, index)
        },
        PlaneGrid::Oblique {
            origin,
            right,
            down,
            normal,
            spacing,
            step,
            ..
        } => ImagePlane {
            position: origin + normal.scale(index as f64 * step),
            row_cosines: right,
            col_cosines: down,
            row_spacing: spacing,
            col_spacing: spacing,
            slice_thickness: Some(thickness),
        },
    }
}

/// Rotation angle in radians about the normal of the image shown (`ImagePlane::normal`, rows ×
/// columns) of a drag from `from` to `to` about `centre` (CSS pixels of the view): the oriented
/// screen angle (positive clockwise, y pointing down), negated when the camera mirrors the image
/// (`flip_h` xor `flip_v`); quarter turns keep the sense, and the screen's isotropic millimetres
/// keep the magnitude. 0 for a point on the centre or a non-finite position.
pub fn rotation_from_drag(
    camera: &Camera2D,
    centre: (f64, f64),
    from: (f64, f64),
    to: (f64, f64),
) -> f64 {
    let a = (from.0 - centre.0, from.1 - centre.1);
    let b = (to.0 - centre.0, to.1 - centre.1);
    let (cross, dot) = (a.0 * b.1 - a.1 * b.0, a.0 * b.0 + a.1 * b.1);
    if !(cross.is_finite() && dot.is_finite()) || (cross == 0.0 && dot == 0.0) {
        return 0.0;
    }
    let angle = cross.atan2(dot);
    if camera.flip_h != camera.flip_v {
        -angle
    } else {
        angle
    }
}

/// The camera showing image `to` as `camera` shows image `from` (BF-04, a turned MPR plane):
/// the same millimetres per screen pixel, `anchor` (a patient point, the crosshair) at the same
/// place on the screen, the quarter turns and flips kept, and the pixel shape of `to`
/// (`to_aspect`, row / column spacing). `view` is the view size in the camera's pixels. The
/// camera as it was for a degenerate plane or a non-finite result.
pub fn carried_camera(
    camera: &Camera2D,
    from: &ImagePlane,
    to: &ImagePlane,
    to_aspect: f64,
    anchor: Vec3,
    view: (f64, f64),
) -> Camera2D {
    use crate::annotation::world_to_image;
    let (col_from, col_to) = (from.col_spacing, to.col_spacing);
    if !(col_from > 0.0 && col_to > 0.0 && to_aspect > 0.0 && to_aspect.is_finite()) {
        return *camera;
    }
    let screen = camera.image_to_screen(world_to_image(Some(from), anchor), view);
    let mut carried = Camera2D {
        center: (0.0, 0.0),
        scale: camera.scale * col_to / col_from,
        pixel_aspect: to_aspect,
        ..*camera
    };
    // With its centre at the origin, `screen_to_image` is the offset of the anchor from it.
    let offset = carried.screen_to_image(screen, view);
    let at = world_to_image(Some(to), anchor);
    carried.center = (at.0 - offset.0, at.1 - offset.1);
    let finite = carried.scale.is_finite()
        && carried.scale > 0.0
        && carried.center.0.is_finite()
        && carried.center.1.is_finite();
    if finite { carried } else { *camera }
}

/// Where image `index` of `grid` cuts the box of `volume` (the voxels' footprint,
/// `Volume::corners`): the vertices of that convex polygon in patient space, 3 to 6 of them,
/// in order around it (clockwise on the image: along its rows, then its columns); empty when
/// the plane misses the box, only touches it on an edge or a corner, or anything is not finite
/// (BF-04: the MPR planes drawn in the 3D view).
pub fn plane_box_polygon(volume: &Volume, grid: &PlaneGrid, index: usize) -> Vec<Vec3> {
    let plane = plane_geometry(volume, grid, index, None);
    let (right, down) = (plane.row_cosines, plane.col_cosines);
    let normal = plane.normal();
    let corners = volume.corners();
    if !(finite(plane.position) && finite(normal) && normal.norm() > 0.5) {
        return Vec::new();
    }
    let distance = |p: Vec3| (p - plane.position).dot(normal);
    // Twelve edges: corners differing in one bit of their index (`Volume::corners`).
    let mut points: Vec<Vec3> = Vec::with_capacity(6);
    let mut push = |p: Vec3| {
        if finite(p) && points.iter().all(|q| (*q - p).norm() > 1e-6) {
            points.push(p);
        }
    };
    for i in 0..8 {
        for bit in [1, 2, 4] {
            let j = i | bit;
            if j == i {
                continue;
            }
            let (a, b) = (corners[i], corners[j]);
            let (da, db) = (distance(a), distance(b));
            if da.abs() <= 1e-9 {
                push(a);
            }
            if db.abs() <= 1e-9 {
                push(b);
            }
            if (da < -1e-9 && db > 1e-9) || (da > 1e-9 && db < -1e-9) {
                push(a + (b - a).scale(da / (da - db)));
            }
        }
    }
    if points.len() < 3 {
        return Vec::new();
    }
    let centre = points
        .iter()
        .fold(Vec3::default(), |s, &p| s + p)
        .scale(1.0 / points.len() as f64);
    // Clockwise on the image (y down): increasing angle of (right, down).
    let angle = |p: Vec3| {
        let d = p - centre;
        d.dot(down).atan2(d.dot(right))
    };
    points.sort_by(|a, b| angle(*a).total_cmp(&angle(*b)));
    // A plane on a face of the box keeps its four corners; one through an edge only, none.
    let area: f64 = (0..points.len())
        .map(|k| {
            let (a, b) = (points[k] - centre, points[(k + 1) % points.len()] - centre);
            a.cross(b).dot(normal)
        })
        .sum();
    if area.is_nan() || area.abs() <= 1e-9 {
        return Vec::new();
    }
    points
}

#[cfg(test)]
mod resample_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const X: Vec3 = Vec3::new(1.0, 0.0, 0.0);
    const Y: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    const Z: Vec3 = Vec3::new(0.0, 0.0, 1.0);

    fn close(a: Vec3, b: Vec3, eps: f64) -> bool {
        (a - b).norm() < eps
    }

    /// The seed's default phantom: 256 × 256 × 64 voxels of 1 × 1 × 2 mm, voxel (c, r, k) at
    /// (−128 + c, −128 + r, 2k).
    fn phantom() -> Volume {
        Volume::geometry_only(
            [256, 256, 64],
            Vec3::new(-128.0, -128.0, 0.0),
            [X, Y, Z],
            [1.0, 1.0, 2.0],
        )
    }

    /// The same box listed from the top down (slices going −z).
    fn axial_down() -> Volume {
        Volume::geometry_only(
            [256, 256, 64],
            Vec3::new(-128.0, -128.0, 126.0),
            [X, Y, -Z],
            [1.0, 1.0, 2.0],
        )
    }

    /// A sagittal acquisition: columns +y, rows −z, slices +x.
    fn sagittal() -> Volume {
        Volume::geometry_only(
            [60, 40, 50],
            Vec3::new(-25.0, -30.0, 40.0),
            [Y, -Z, X],
            [0.8, 1.2, 1.0],
        )
    }

    /// An obliquely acquired, anisotropic volume.
    fn oblique_acquisition() -> Volume {
        let r = axis_angle(Vec3::new(1.0, 2.0, 3.0).normalized(), 0.4);
        Volume::geometry_only(
            [40, 30, 20],
            Vec3::new(5.0, -7.0, 11.0),
            [apply(&r, X), apply(&r, Y), apply(&r, Z)],
            [0.8, 0.9, 1.5],
        )
    }

    fn volumes() -> [Volume; 4] {
        [phantom(), axial_down(), sagittal(), oblique_acquisition()]
    }

    fn double_oblique(volume: &Volume) -> MprOrientation {
        MprOrientation::IDENTITY
            .rotated(volume, MprPlane::Axial, 30f64.to_radians())
            .rotated(volume, MprPlane::Coronal, 15f64.to_radians())
    }

    fn assert_orthonormal(o: &MprOrientation, eps: f64) {
        let m = o.m;
        for i in 0..3 {
            for j in 0..3 {
                let dot: f64 = (0..3).map(|k| m[i][k] * m[j][k]).sum();
                let expected = if i == j { 1.0 } else { 0.0 };
                assert!((dot - expected).abs() < eps, "{m:?}");
            }
        }
        let det = column(&m, 0).cross(column(&m, 1)).dot(column(&m, 2));
        assert!((det - 1.0).abs() < eps, "{det}");
    }

    #[test]
    fn identity_grid_is_the_lattice_plane() {
        for volume in volumes() {
            let tiny = MprOrientation::IDENTITY.rotated_about(Z, 1e-14);
            for o in [MprOrientation::IDENTITY, tiny] {
                for plane in MprPlane::ALL {
                    let grid = plane_grid(&volume, &o, plane, GridScale::Full);
                    let axes = volume.plane_axes(plane);
                    assert_eq!(grid, PlaneGrid::Lattice { plane, axes });
                    let (w, h) = volume.plane_size(plane);
                    assert_eq!(grid.size(&volume), (w as u32, h as u32));
                    let count = volume.slice_count(plane);
                    assert_eq!(grid.count(&volume), count);
                    for i in [0, count / 2, count - 1] {
                        assert_eq!(
                            plane_geometry(&volume, &grid, i, None),
                            volume.plane_geometry(plane, i)
                        );
                    }
                    for p in [
                        Vec3::new(0.0, 0.0, 64.0),
                        Vec3::new(13.3, -40.2, 7.7),
                        Vec3::new(-500.0, 0.0, 0.0),
                    ] {
                        assert_eq!(index_of(&volume, &grid, p), volume.index_of(plane, p));
                        assert_eq!(
                            move_to_index(&volume, &grid, p, count / 3),
                            volume.move_to_index(plane, p, count / 3)
                        );
                    }
                    assert!(o.angle_from_identity_deg(&volume, plane) < 1e-6);
                }
            }
            assert!(MprOrientation::default().is_identity());
        }
    }

    #[test]
    fn rotation_keeps_planes_orthogonal() {
        for volume in [phantom(), oblique_acquisition()] {
            let orientations = [
                MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.3),
                double_oblique(&volume),
                MprOrientation::IDENTITY
                    .rotated_about(Vec3::new(1.0, -2.0, 0.5), 2.0)
                    .rotated(&volume, MprPlane::Sagittal, -1.1),
            ];
            for o in orientations {
                assert_orthonormal(&o, 1e-12);
                let frames = MprPlane::ALL.map(|p| o.directions(&volume, p));
                for (i, &(n, r, d)) in frames.iter().enumerate() {
                    for (a, b) in [(n, r), (n, d), (r, d)] {
                        assert!(a.dot(b).abs() < 1e-12);
                    }
                    for v in [n, r, d] {
                        assert!((v.norm() - 1.0).abs() < 1e-12);
                    }
                    for &(m, _, _) in &frames[i + 1..] {
                        assert!(n.dot(m).abs() < 1e-12, "{n:?} {m:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn thousand_rotations_stay_orthonormal() {
        let volume = oblique_acquisition();
        let mut o = MprOrientation::IDENTITY;
        for k in 0..1000 {
            let angle = 0.001 + (k as f64).sin() * 0.3;
            o = o.rotated(&volume, MprPlane::ALL[k % 3], angle);
        }
        assert_orthonormal(&o, 1e-9);
        let normals = MprPlane::ALL.map(|p| o.directions(&volume, p).0);
        assert!(normals[0].dot(normals[1]).abs() < 1e-9);
        assert!(normals[0].dot(normals[2]).abs() < 1e-9);
        assert!(normals[1].dot(normals[2]).abs() < 1e-9);
    }

    #[test]
    fn rotating_in_a_view_keeps_that_plane() {
        let volume = phantom();
        let theta = 30f64.to_radians();
        let (s, c) = theta.sin_cos();
        let o = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, theta);
        let identity = |p| MprOrientation::IDENTITY.directions(&volume, p);
        let (n, r, d) = o.directions(&volume, MprPlane::Axial);
        let (n0, r0, d0) = identity(MprPlane::Axial);
        assert!(close(n, n0, 1e-12) && close(r, r0, 1e-12) && close(d, d0, 1e-12));
        assert_eq!(
            plane_grid(&volume, &o, MprPlane::Axial, GridScale::Full),
            PlaneGrid::Lattice {
                plane: MprPlane::Axial,
                axes: volume.plane_axes(MprPlane::Axial)
            }
        );
        // About +z (rows x × columns y): the other normals turn from x towards y.
        let (cn, cr, cd) = o.directions(&volume, MprPlane::Coronal);
        assert!(close(cn, Vec3::new(-s, c, 0.0), 1e-12));
        assert!(close(cr, Vec3::new(c, s, 0.0), 1e-12));
        assert!(close(cd, -Z, 1e-12), "the head stays up");
        let (sn, _, sd) = o.directions(&volume, MprPlane::Sagittal);
        assert!(close(sn, Vec3::new(c, s, 0.0), 1e-12));
        assert!(close(sd, -Z, 1e-12));
        for plane in [MprPlane::Coronal, MprPlane::Sagittal] {
            assert!((o.angle_from_identity_deg(&volume, plane) - 30.0).abs() < 1e-9);
            assert!(!plane_grid(&volume, &o, plane, GridScale::Full).is_lattice());
        }
        // Then in the coronal view: the coronal image stays, the axial plane tilts by 20°.
        let o2 = o.rotated(&volume, MprPlane::Coronal, 20f64.to_radians());
        let (cn2, cr2, cd2) = o2.directions(&volume, MprPlane::Coronal);
        assert!(close(cn2, cn, 1e-12) && close(cr2, cr, 1e-12) && close(cd2, cd, 1e-12));
        assert!((o2.angle_from_identity_deg(&volume, MprPlane::Axial) - 20.0).abs() < 1e-9);
        let an = o2.directions(&volume, MprPlane::Axial).0;
        assert!(an.dot(cn2).abs() < 1e-12);
    }

    #[test]
    fn plane_parallel_to_the_lattice_stays_lattice() {
        let volume = phantom();
        let quarter =
            MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 90f64.to_radians());
        let grids = MprPlane::ALL.map(|p| plane_grid(&volume, &quarter, p, GridScale::Full));
        assert!(grids.iter().all(PlaneGrid::is_lattice));
        assert_eq!(
            grids[0],
            plane_grid(
                &volume,
                &MprOrientation::IDENTITY,
                MprPlane::Axial,
                GridScale::Full
            )
        );
        // The coronal plane turned by 90° is the sagittal one, its images in the reverse order.
        let coronal = grids[1];
        assert_eq!(
            coronal,
            PlaneGrid::Lattice {
                plane: MprPlane::Coronal,
                axes: PlaneAxes {
                    fixed: 0,
                    right: 1,
                    down: 2,
                    flip_fixed: true,
                    flip_right: false,
                    flip_down: true,
                },
            }
        );
        let n = coronal.count(&volume);
        assert_eq!(n, 256);
        assert_eq!(coronal.size(&volume), (256, 64));
        for i in [0, 100, 255] {
            let turned = plane_geometry(&volume, &coronal, i, None);
            let sagittal = volume.plane_geometry(MprPlane::Sagittal, n - 1 - i);
            assert!(close(turned.position, sagittal.position, 1e-9));
            assert!(close(turned.row_cosines, sagittal.row_cosines, 1e-12));
            assert!(close(turned.col_cosines, sagittal.col_cosines, 1e-12));
            assert_eq!(index_of(&volume, &coronal, turned.position), Some(i));
            let moved = move_to_index(&volume, &coronal, Vec3::new(3.0, 4.0, 5.0), i);
            assert!(close(moved, Vec3::new(turned.position.x, 4.0, 5.0), 1e-9));
        }
        // Under 0.1°: the identity's grid planes.
        let slight =
            MprOrientation::IDENTITY.rotated(&volume, MprPlane::Coronal, 0.05f64.to_radians());
        for plane in MprPlane::ALL {
            assert_eq!(
                plane_grid(&volume, &slight, plane, GridScale::Full),
                PlaneGrid::Lattice {
                    plane,
                    axes: volume.plane_axes(plane)
                }
            );
        }
        // Over 0.1°: the view stays on the lattice, the two others do not.
        let tilted =
            MprOrientation::IDENTITY.rotated(&volume, MprPlane::Coronal, 0.2f64.to_radians());
        let lattice =
            MprPlane::ALL.map(|p| plane_grid(&volume, &tilted, p, GridScale::Full).is_lattice());
        assert_eq!(lattice, [false, true, false]);
    }

    /// Every corner of the volume projects onto the pixels and images of `grid`, which overrun
    /// it by less than one pixel or step on each side.
    fn assert_covers(volume: &Volume, grid: &PlaneGrid) {
        let PlaneGrid::Oblique {
            origin,
            right,
            down,
            normal,
            spacing,
            step,
            cols,
            rows,
            count,
            ..
        } = *grid
        else {
            panic!("not oblique: {grid:?}");
        };
        for (a, b) in [(right, down), (right, normal), (down, normal)] {
            assert!(a.dot(b).abs() < 1e-12);
        }
        let corners = volume.corners();
        for (axis, size, unit) in [
            (right, cols as usize, spacing),
            (down, rows as usize, spacing),
            (normal, count, step),
        ] {
            let at: Vec<f64> = corners
                .iter()
                .map(|&c| (c - origin).dot(axis) / unit)
                .collect();
            let (lo, hi) = at
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| {
                    (lo.min(x), hi.max(x))
                });
            assert!(
                lo >= -0.5 - 1e-9 && hi <= size as f64 - 0.5 + 1e-9,
                "{lo} {hi} {size}"
            );
            assert!(lo < 0.5 && hi > size as f64 - 1.5, "{lo} {hi} {size}");
        }
    }

    #[test]
    fn oblique_grid_covers_the_volume() {
        for volume in [phantom(), oblique_acquisition(), sagittal()] {
            let o = double_oblique(&volume);
            for plane in MprPlane::ALL {
                let grid = plane_grid(&volume, &o, plane, GridScale::Full);
                assert_covers(&volume, &grid);
                let PlaneGrid::Oblique {
                    spacing,
                    step,
                    count,
                    ..
                } = grid
                else {
                    unreachable!()
                };
                assert_eq!(
                    (spacing, step),
                    (volume.min_spacing(), volume.min_spacing())
                );
                let g = plane_geometry(&volume, &grid, count / 2, None);
                assert_eq!(g.row_spacing, g.col_spacing);
                assert_eq!(g.slice_thickness, Some(step));
                assert!(g.normal().cross(o.directions(&volume, plane).0).norm() < 1e-12);
                let reduced = plane_grid(&volume, &o, plane, GridScale::Reduced(2));
                assert_covers(&volume, &reduced);
                let PlaneGrid::Oblique {
                    spacing: s2,
                    step: t2,
                    count: c2,
                    ..
                } = reduced
                else {
                    unreachable!()
                };
                assert_eq!((s2, t2, c2), (2.0 * spacing, step, count));
            }
        }
    }

    #[test]
    fn index_of_and_move_to_index_round_trip() {
        let volume = phantom();
        let o = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 30f64.to_radians());
        let grid = plane_grid(&volume, &o, MprPlane::Coronal, GridScale::Full);
        let PlaneGrid::Oblique {
            normal,
            step,
            count,
            ..
        } = grid
        else {
            panic!("{grid:?}")
        };
        for p in [
            Vec3::new(0.0, 0.0, 64.0),
            Vec3::new(10.0, -20.0, 30.0),
            Vec3::new(50.0, -30.0, 90.0),
        ] {
            let i = index_of(&volume, &grid, p).unwrap();
            let plane = plane_geometry(&volume, &grid, i, None);
            assert!((p - plane.position).dot(normal).abs() <= step / 2.0 + 1e-9);
            for i in [0, 5, count / 2, count - 1] {
                let q = move_to_index(&volume, &grid, p, i);
                assert_eq!(index_of(&volume, &grid, q), Some(i));
                assert!((q - p).cross(normal).norm() < 1e-9);
                let on = plane_geometry(&volume, &grid, i, None);
                assert!((q - on.position).dot(normal).abs() < 1e-9);
            }
        }
        let far = Vec3::new(0.0, 0.0, 64.0) + normal.scale(count as f64 * step);
        assert_eq!(index_of(&volume, &grid, far), None);
        assert_eq!(index_of(&volume, &grid, -far), None);
        assert_eq!(
            index_of(&volume, &grid, Vec3::new(f64::NAN, 0.0, 0.0)),
            None
        );
        let lattice = plane_grid(
            &volume,
            &MprOrientation::IDENTITY,
            MprPlane::Coronal,
            GridScale::Full,
        );
        assert_eq!(
            index_of(&volume, &lattice, Vec3::new(f64::NAN, 0.0, 0.0)),
            None
        );
    }

    #[test]
    fn grid_size_is_bounded() {
        let huge = Volume::geometry_only(
            [2048, 2048, 2048],
            Vec3::new(-102.4, -102.4, 0.0),
            [X, Y, Z],
            [0.1, 0.1, 0.1],
        );
        let side = MAX_OBLIQUE_SIDE;
        let o = MprOrientation::IDENTITY
            .rotated(&huge, MprPlane::Axial, 30f64.to_radians())
            .rotated(&huge, MprPlane::Sagittal, 20f64.to_radians());
        for plane in MprPlane::ALL {
            let grid = plane_grid(&huge, &o, plane, GridScale::Full);
            assert_covers(&huge, &grid);
            let PlaneGrid::Oblique {
                spacing,
                step,
                cols,
                rows,
                count,
                ..
            } = grid
            else {
                unreachable!()
            };
            assert!(cols <= side && rows <= side && count <= side as usize);
            assert!(spacing > 0.1 && step > 0.1, "{spacing} {step}");
            assert!(grid.pixels(&huge) <= u64::from(side) * u64::from(side));
            let reduced = plane_grid(&huge, &o, plane, GridScale::Reduced(4));
            assert!(reduced.size(&huge).0 <= side / 4 + 1);
            let preview = preview_scale(&huge, &o, plane);
            let shown = plane_grid(&huge, &o, plane, preview);
            assert!(shown.pixels(&huge) <= PREVIEW_MAX_PIXELS, "{preview:?}");
        }
        // Absurd sizes: no overflow, no allocation, no panic.
        let absurd = Volume::geometry_only(
            [usize::MAX / 8; 3],
            Vec3::default(),
            [X, Y, Z],
            [1.0, 1.0, 1.0],
        );
        let grid = plane_grid(&absurd, &o, MprPlane::Coronal, GridScale::Full);
        assert!(grid.pixels(&absurd) <= u64::from(side) * u64::from(side));
        let lattice = plane_grid(
            &absurd,
            &MprOrientation::IDENTITY,
            MprPlane::Axial,
            GridScale::Full,
        );
        assert_eq!(lattice.size(&absurd), (u32::MAX, u32::MAX));
        // Non-finite angles and axes leave the orientation as it was.
        for angle in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(o.rotated(&huge, MprPlane::Axial, angle), o);
        }
        assert_eq!(o.rotated_about(Vec3::new(f64::NAN, 0.0, 1.0), 0.5), o);
        assert_eq!(o.rotated_about(Vec3::default(), 0.5), o);
        // A matrix that is no rotation counts as the identity.
        let volume = phantom();
        let mirror = MprOrientation {
            m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]],
        };
        for bad in [
            MprOrientation {
                m: [[f64::NAN; 3]; 3],
            },
            MprOrientation { m: [[0.0; 3]; 3] },
            mirror,
        ] {
            assert!(bad.orthonormalized().is_identity());
            for plane in MprPlane::ALL {
                assert_eq!(
                    plane_grid(&volume, &bad, plane, GridScale::Full),
                    plane_grid(&volume, &MprOrientation::IDENTITY, plane, GridScale::Full)
                );
                assert_eq!(
                    bad.directions(&volume, plane),
                    MprOrientation::IDENTITY.directions(&volume, plane)
                );
            }
        }
        // A degenerate volume keeps its lattice planes.
        let flat = Volume::geometry_only([4, 4, 4], Vec3::default(), [X, Y, Z], [0.0, 1.0, 1.0]);
        let grid = plane_grid(
            &flat,
            &double_oblique(&flat),
            MprPlane::Coronal,
            GridScale::Full,
        );
        assert!(grid.is_lattice());
    }

    #[test]
    fn rotation_from_drag_signs() {
        // A drag turning by +30° from the image rows towards its columns, in millimetres.
        let alpha = 30f64.to_radians();
        let aspect = 1.5;
        let centre = (40.0, 30.0);
        let image = |mm: (f64, f64)| (centre.0 + mm.0, centre.1 + mm.1 / aspect);
        let (from, to) = (
            image((10.0, 0.0)),
            image((10.0 * alpha.cos(), 10.0 * alpha.sin())),
        );
        let view = (300.0, 200.0);
        let mut cases = 0;
        for quarter_turns in 0..4 {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let camera = Camera2D {
                        center: (35.0, 28.0),
                        scale: 2.3,
                        pixel_aspect: aspect,
                        quarter_turns,
                        flip_h,
                        flip_v,
                    };
                    let screen = |p| camera.image_to_screen(p, view);
                    let angle =
                        rotation_from_drag(&camera, screen(centre), screen(from), screen(to));
                    assert!((angle - alpha).abs() < 1e-9, "{camera:?}: {angle}");
                    let back =
                        rotation_from_drag(&camera, screen(centre), screen(to), screen(from));
                    assert!((back + alpha).abs() < 1e-9);
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 16);
        let camera = Camera2D::fit((10, 10), (100.0, 100.0), 1.0);
        assert_eq!(
            rotation_from_drag(&camera, (5.0, 5.0), (5.0, 5.0), (8.0, 1.0)),
            0.0
        );
        assert_eq!(
            rotation_from_drag(&camera, (5.0, 5.0), (f64::NAN, 5.0), (8.0, 1.0)),
            0.0
        );
        // Clockwise on an unflipped screen is positive.
        let quarter = rotation_from_drag(&camera, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0));
        assert!((quarter - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
    }

    #[test]
    fn carried_camera_keeps_the_anchor_and_the_millimetres() {
        let volume = phantom();
        let coronal = |o: &MprOrientation| {
            let grid = plane_grid(&volume, o, MprPlane::Coronal, GridScale::Full);
            let index = index_of(&volume, &grid, Vec3::new(0.0, 0.0, 64.0)).unwrap();
            plane_geometry(&volume, &grid, index, None)
        };
        let from = coronal(&MprOrientation::IDENTITY);
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        let to = coronal(&turned);
        let view = (400.0, 300.0);
        let anchor = Vec3::new(3.0, 0.0, 60.0);
        for (quarter_turns, flip_h) in [(0, false), (1, true), (3, false)] {
            let camera = Camera2D {
                center: (120.0, 30.0),
                scale: 1.7,
                pixel_aspect: from.row_spacing / from.col_spacing,
                quarter_turns,
                flip_h,
                flip_v: false,
            };
            let carried = carried_camera(&camera, &from, &to, 1.0, anchor, view);
            let on = |c: &Camera2D, p: &ImagePlane, w: Vec3| {
                c.image_to_screen(crate::annotation::world_to_image(Some(p), w), view)
            };
            let (a, b) = (on(&camera, &from, anchor), on(&carried, &to, anchor));
            assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
            // 10 mm along the turned plane's rows: as many screen pixels as 10 mm before.
            let mm = |c: &Camera2D, p: &ImagePlane| {
                let q = on(c, p, anchor + p.row_cosines.scale(10.0));
                let o = on(c, p, anchor);
                (q.0 - o.0).hypot(q.1 - o.1)
            };
            assert!((mm(&camera, &from) - mm(&carried, &to)).abs() < 1e-9);
            assert_eq!(
                (carried.quarter_turns, carried.flip_h),
                (quarter_turns, flip_h)
            );
        }
        // A degenerate plane keeps the camera.
        let camera = Camera2D::fit((256, 64), view, 2.0);
        let flat = ImagePlane {
            col_spacing: 0.0,
            ..to
        };
        assert_eq!(
            carried_camera(&camera, &from, &flat, 1.0, anchor, view),
            camera
        );
    }

    /// The `MprPlaneRef` of a measurement drawn on `plane` under `o`.
    fn plane_ref(volume: &Volume, o: &MprOrientation, plane: MprPlane, name: &str) -> MprPlaneRef {
        let grid = plane_grid(volume, o, plane, GridScale::Full);
        let g = plane_geometry(volume, &grid, grid.count(volume) / 2, None);
        MprPlaneRef {
            base_series_uid: "1.2.3".into(),
            plane_name: name.into(),
            normal: g.normal(),
            right: g.row_cosines.normalized(),
            down: g.col_cosines.normalized(),
        }
    }

    #[test]
    fn orientation_from_a_plane_ref_round_trips() {
        for volume in [phantom(), oblique_acquisition(), axial_down()] {
            // One rotation in the axial view, measured on the coronal or sagittal plane: the
            // orientation itself comes back.
            let single =
                MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 25f64.to_radians());
            for plane in [MprPlane::Coronal, MprPlane::Sagittal] {
                let r = plane_ref(&volume, &single, plane, &format!("{plane:?}"));
                let back = MprOrientation::from_plane_ref(&volume, &r).unwrap();
                for (a, b) in back.m.iter().flatten().zip(single.m.iter().flatten()) {
                    assert!((a - b).abs() < 1e-9, "{plane:?}: {back:?} {single:?}");
                }
            }
            // Any orientation: the measurement's plane comes back, its grid too.
            let double = double_oblique(&volume);
            for plane in MprPlane::ALL {
                let r = plane_ref(&volume, &double, plane, &format!("{plane:?}"));
                let back = MprOrientation::from_plane_ref(&volume, &r).unwrap();
                let (n, rr, d) = back.directions(&volume, plane);
                let (n0, r0, d0) = double.directions(&volume, plane);
                assert!(close(n, n0, 1e-9) && close(rr, r0, 1e-9) && close(d, d0, 1e-9));
                let (g, h) = (
                    plane_grid(&volume, &back, plane, GridScale::Full),
                    plane_grid(&volume, &double, plane, GridScale::Full),
                );
                let (pg, ph) = (
                    plane_geometry(&volume, &g, 3, None),
                    plane_geometry(&volume, &h, 3, None),
                );
                assert!(close(pg.position, ph.position, 1e-9));
                // An orientation already showing it is kept.
                let kept = double.aligned_to(&volume, &r).unwrap();
                for (a, b) in kept.m.iter().flatten().zip(double.m.iter().flatten()) {
                    assert!((a - b).abs() < 1e-9);
                }
            }
            // « Oblique »: the closest grid plane, whatever the sign of its normal.
            let mut r = plane_ref(&volume, &single, MprPlane::Coronal, "Oblique");
            r.right = -r.right;
            r.normal = -r.normal;
            let back = MprOrientation::from_plane_ref(&volume, &r).unwrap();
            let n = back.directions(&volume, MprPlane::Coronal).0;
            assert!(close(
                n,
                single.directions(&volume, MprPlane::Coronal).0,
                1e-9
            ));
            // A grid plane gives back the identity.
            let r = plane_ref(
                &volume,
                &MprOrientation::IDENTITY,
                MprPlane::Sagittal,
                "Sagittal",
            );
            assert!(
                MprOrientation::from_plane_ref(&volume, &r)
                    .unwrap()
                    .is_identity()
            );
        }
        let degenerate = MprPlaneRef {
            base_series_uid: String::new(),
            plane_name: "Axial".into(),
            normal: Vec3::default(),
            right: Vec3::new(f64::NAN, 0.0, 0.0),
            down: Vec3::default(),
        };
        assert_eq!(
            MprOrientation::from_plane_ref(&phantom(), &degenerate),
            None
        );
    }

    #[test]
    fn orientation_and_slab_serialise_and_thicken_the_geometry() {
        let volume = phantom();
        let o = double_oblique(&volume);
        let json = serde_json::to_string(&o).unwrap();
        // `serde_json` parses floats to within one ulp (no `float_roundtrip`).
        let back: MprOrientation = serde_json::from_str(&json).unwrap();
        for (a, b) in back.m.iter().flatten().zip(o.m.iter().flatten()) {
            assert!((a - b).abs() < 1e-15);
        }
        let slab = Slab::new(SlabMode::Mip, 20.0).unwrap();
        assert_eq!(
            Slab::new(SlabMode::Mean, 500.0).unwrap().thickness_mm,
            100.0
        );
        assert_eq!(Slab::new(SlabMode::Mean, f64::NAN), None);
        assert_eq!(Slab::new(SlabMode::Mean, 0.0), None);
        let lattice = plane_grid(
            &volume,
            &MprOrientation::IDENTITY,
            MprPlane::Axial,
            GridScale::Full,
        );
        assert_eq!(
            plane_geometry(&volume, &lattice, 32, Some(slab)).slice_thickness,
            Some(20.0)
        );
        let thin = Slab::new(SlabMode::MinIp, 1.5).unwrap();
        assert_eq!(
            plane_geometry(&volume, &lattice, 32, Some(thin)).slice_thickness,
            Some(2.0)
        );
        let oblique = plane_grid(&volume, &o, MprPlane::Coronal, GridScale::Full);
        assert_eq!(
            plane_geometry(&volume, &oblique, 3, Some(slab)).slice_thickness,
            Some(20.0)
        );
        assert_eq!(
            plane_geometry(&volume, &oblique, 3, None).slice_thickness,
            Some(1.0)
        );
    }

    #[test]
    fn grids_close_within_rounding() {
        let volume = phantom();
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        let grid = |o: &MprOrientation, plane| plane_grid(&volume, o, plane, GridScale::Full);
        let coronal = grid(&turned, MprPlane::Coronal);
        assert!(!coronal.is_lattice());
        assert!(coronal.close_to(&coronal));
        // Rotating in the coronal view by a hair keeps the coronal images.
        let hair = turned.rotated(&volume, MprPlane::Coronal, 1e-15);
        assert!(grid(&hair, MprPlane::Coronal).close_to(&coronal));
        // The axial view keeps its lattice grid.
        assert!(
            grid(&turned, MprPlane::Axial)
                .close_to(&grid(&MprOrientation::IDENTITY, MprPlane::Axial))
        );
        // Another angle, another plane, or a lattice grid: not the same images.
        let more = turned.rotated(&volume, MprPlane::Axial, 1e-3);
        assert!(!grid(&more, MprPlane::Coronal).close_to(&coronal));
        assert!(!grid(&turned, MprPlane::Sagittal).close_to(&coronal));
        assert!(!coronal.close_to(&grid(&MprOrientation::IDENTITY, MprPlane::Coronal)));
    }

    #[test]
    fn plane_box_polygon_cuts_the_box() {
        let volume = phantom();
        let axial = plane_grid(
            &volume,
            &MprOrientation::IDENTITY,
            MprPlane::Axial,
            GridScale::Full,
        );
        // An axial image: the rectangle of the voxels' footprint at its z, clockwise on it.
        let rect = plane_box_polygon(&volume, &axial, 32);
        assert_eq!(rect.len(), 4);
        for p in &rect {
            assert!((p.z - 64.0).abs() < 1e-9);
            assert!(
                (p.x.abs() - 128.0).abs() < 0.5 + 1e-9 && (p.y.abs() - 128.0).abs() < 0.5 + 1e-9
            );
        }
        let plane = plane_geometry(&volume, &axial, 32, None);
        let turn = (rect[1] - rect[0])
            .cross(rect[2] - rect[1])
            .dot(plane.normal());
        assert!(turn > 0.0, "clockwise on the image (rows × columns)");
        // Past the box, or anything not finite: nothing.
        assert!(plane_box_polygon(&volume, &axial, 70).is_empty());
        let broken = Volume::geometry_only(
            [4, 4, 4],
            Vec3::new(f64::NAN, 0.0, 0.0),
            [X, Y, Z],
            [1.0, 1.0, 1.0],
        );
        let grid = plane_grid(
            &broken,
            &MprOrientation::IDENTITY,
            MprPlane::Axial,
            GridScale::Full,
        );
        assert!(plane_box_polygon(&broken, &grid, 1).is_empty());
    }

    #[test]
    fn an_oblique_plane_cuts_a_cube_in_a_hexagon() {
        // A cube of 101³ voxels of 1 mm about the origin; the axial plane turned onto (1, 1, 1).
        let cube = Volume::geometry_only(
            [101, 101, 101],
            Vec3::new(-50.0, -50.0, -50.0),
            [X, Y, Z],
            [1.0, 1.0, 1.0],
        );
        let n = Vec3::new(1.0, 1.0, 1.0).normalized();
        let axis = Z.cross(n).normalized();
        let o = MprOrientation::IDENTITY.rotated_about(axis, Z.dot(n).acos());
        let grid = plane_grid(&cube, &o, MprPlane::Axial, GridScale::Full);
        assert!(!grid.is_lattice());
        let centre = Vec3::new(0.0, 0.0, 0.0);
        let index = index_of(&cube, &grid, centre).unwrap();
        let hexagon = plane_box_polygon(&cube, &grid, index);
        assert_eq!(hexagon.len(), 6);
        let plane = plane_geometry(&cube, &grid, index, None);
        for (k, p) in hexagon.iter().enumerate() {
            // On the plane, on the box, at the same distance from its centre (a regular one).
            assert!((*p - plane.position).dot(plane.normal()).abs() < 1e-6);
            assert!(
                [p.x, p.y, p.z]
                    .iter()
                    .any(|c| (c.abs() - 50.5).abs() < 1e-6)
            );
            let next = hexagon[(k + 1) % 6];
            let d = (next - *p).norm();
            assert!(
                (d - (hexagon[1] - hexagon[0]).norm()).abs() < 1.5,
                "side {d}"
            );
        }
        // A corner of the cube only touched: no polygon.
        let corner = Vec3::new(50.5, 50.5, 50.5);
        let at_corner = PlaneGrid::Oblique {
            plane: MprPlane::Axial,
            origin: corner,
            right: X.cross(n).normalized(),
            down: n.cross(X.cross(n).normalized()),
            normal: n,
            spacing: 1.0,
            step: 1.0,
            cols: 10,
            rows: 10,
            count: 1,
        };
        assert!(plane_box_polygon(&cube, &at_corner, 0).is_empty());
    }
}
