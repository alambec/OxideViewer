//! Reference ray caster of the 3D view and 3D picking, on the CPU: the oracle that the WebGL
//! fragment shader mirrors step by step (same sample positions, jitter, compositing, lighting),
//! with an optional functional overlay (the PET of the CT) sampled along the same rays
//! (`raycast_fused`, `pick_fused`: steps « bis ») and the surfaces of the CT's segments and
//! structures, coverage masks crossed between two samples, with the shells of a dose drawn in
//! « Isosurfaces » (`raycast_scene`, `pick_scene`: steps « ter », spec « vrt-rt-seg-dose » §1).
//! The rays of a perspective camera (the beam's-eye view) start at its eye (step 1 quater, spec
//! « vrt-rtplan » §4); an orthographic camera's images and picks are those drawn without it,
//! byte for byte. A DRR sums the radiological path length along the ray and shows it through a
//! window in mm (steps 5 and 6 quater, spec « vrt-rtplan » §5), picked and composited as a MIP.

use std::cmp::Ordering;

use crate::geometry::Vec3;
use crate::image::{VoiFunction, VoiWindow};
use crate::volume::Volume;

use super::camera::{Camera3D, Ray};
use super::overlay::{Overlay, OverlayParams, OverlayRender};
use super::surface::{Crossing, Hit, Scene, ScenePick, SurfaceBox, light_crossing};
use super::transfer::{
    Lut, Mode, Preset, Shading, bake_lut, corrected_alpha, drr_weight, lut_sample,
};

/// Bound of the sample loop (a compile-time constant of the shader): a ray longer than
/// `MAX_STEPS` steps stops there, so the step should be at least the volume's diagonal over it.
pub const MAX_STEPS: usize = 4096;
/// Entries of the baked transfer function (the shader's `RGBA32F` 64 × 64 texture).
pub const LUT_SIZE: usize = 4096;

const BLACK: [u8; 4] = [0, 0, 0, 255];
/// Accumulated opacity at which a composite ray stops.
const OPAQUE: f32 = 0.98;
/// Accumulated opacity at which a composite ray has met the picked surface.
const PICK_OPACITY: f32 = 0.5;
/// Samples less opaque than this are not shaded.
const SHADE_ALPHA: f32 = 1.0 / 255.0;
/// Gradients weaker than this (HU/mm) leave the colour unlit.
const MIN_GRADIENT: f64 = 1.0;
/// Margin of `OverlayBox::exit` beyond the footprint, in voxel indices: far above the rounding
/// of the indices along a ray, far below a visible distance.
const EXIT_MARGIN: f64 = 1e-6;

/// Window of a preset without one (composite presets do not use it).
const DEFAULT_VOI: VoiWindow = VoiWindow {
    center: 40.0,
    width: 400.0,
    function: VoiFunction::Linear,
};

/// Part of the volume that is drawn: millimetres along the column, row and slice axes, from the
/// outer edge of voxel 0 (its centre − ½ voxel), `0 … n × spacing` for the whole volume.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropBox {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl CropBox {
    /// The whole volume.
    pub fn full(volume: &Volume) -> CropBox {
        CropBox {
            min: [0.0; 3],
            max: [
                volume.cols as f64 * volume.col_spacing,
                volume.rows as f64 * volume.row_spacing,
                volume.slices as f64 * volume.slice_spacing,
            ],
        }
    }

    /// Whether patient point `p` lies in the box drawn of `volume`: this box clamped to the
    /// voxels' footprint, as the rays cut it (faces included); never for an empty box or a
    /// point that is not a number. The marks of the 3D view outside it are not drawn.
    pub fn contains(&self, volume: &Volume, p: Vec3) -> bool {
        let b = VolumeBox::new(volume, self);
        !b.empty
            && (0..3).all(|i| {
                let c = (p - b.corner).dot(b.axes[i]);
                c >= b.lo[i] && c <= b.hi[i]
            })
    }

    /// The part of segment `a`–`b` (patient points) within the box drawn of `volume` (as
    /// `contains`), oriented as the segment, by the slab method; `None` when nothing of it is
    /// (an empty box, a point that is not a number). A polyline of the 3D view is cut there.
    pub fn clip_segment(&self, volume: &Volume, a: Vec3, b: Vec3) -> Option<(Vec3, Vec3)> {
        let vb = VolumeBox::new(volume, self);
        if vb.empty {
            return None;
        }
        let d = b - a;
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        for i in 0..3 {
            let (ca, dc) = ((a - vb.corner).dot(vb.axes[i]), d.dot(vb.axes[i]));
            if !(ca.is_finite() && dc.is_finite()) {
                return None;
            }
            if dc == 0.0 {
                // Parallel to the faces of this axis: inside them or not at all.
                if ca < vb.lo[i] || ca > vb.hi[i] {
                    return None;
                }
                continue;
            }
            let (u, v) = ((vb.lo[i] - ca) / dc, (vb.hi[i] - ca) / dc);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
            if t0 > t1 {
                return None;
            }
        }
        // The ends kept exactly where the segment is not cut.
        let at = |t: f64| {
            if t <= 0.0 {
                a
            } else if t >= 1.0 {
                b
            } else {
                a + d.scale(t)
            }
        };
        Some((at(t0), at(t1)))
    }
}

/// Everything a ray needs besides the volume and the camera.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderParams {
    pub mode: Mode,
    /// Colour and opacity per mm (opacity scale already applied).
    pub lut: Lut,
    /// Grey levels of the MIP / MinIP modes (window in HU), of the DRR (window in mm of water).
    pub voi: VoiWindow,
    pub shading: Shading,
    /// Distance between samples, in mm.
    pub step_mm: f32,
    pub crop: CropBox,
    /// Whether each pixel shifts its samples by `pixel_hash` (else by half a step).
    pub jitter: bool,
    /// DRR: the shift `s` of its weight `max(0, 1 + (HU − s) / 1000)` (`drr_weight`), in HU;
    /// never added to its window. Unused by the other modes.
    pub drr_shift: f32,
}

impl RenderParams {
    /// A preset on the whole volume, opacity × 1, no shift, jittered samples every `step_mm`.
    pub fn for_preset(preset: &Preset, volume: &Volume, step_mm: f32) -> RenderParams {
        RenderParams {
            mode: preset.mode,
            lut: bake_lut(&preset.tf, 1.0, LUT_SIZE),
            voi: preset.voi.unwrap_or(DEFAULT_VOI),
            shading: preset.shading,
            step_mm,
            crop: CropBox::full(volume),
            jitter: true,
            drr_shift: 0.0,
        }
    }
}

/// Deterministic jitter of pixel `(x, y)`, in `[0, 1)`: 32-bit integer arithmetic only
/// (wrapping), so that GLSL computes the same value.
pub fn pixel_hash(x: u32, y: u32) -> f32 {
    let mut h = x
        .wrapping_mul(1973)
        .wrapping_add(y.wrapping_mul(9277))
        .wrapping_add(89173);
    h ^= h << 13;
    h = h
        .wrapping_mul(h.wrapping_mul(h).wrapping_mul(15731).wrapping_add(789_221))
        .wrapping_add(1_376_312_589);
    // 24 bits: exact in an `f32`, below 1.
    (h >> 8) as f32 / 16_777_216.0
}

/// RGBA image of `size` device pixels, rows from the top; empty when its size does not fit
/// this build's address space.
pub fn raycast(
    volume: &Volume,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
) -> Vec<u8> {
    raycast_fused(volume, None, camera, params, size)
}

/// RGBA of pixel `(x, y)` of a `size` image (the GPU's pixel, for tests and comparisons).
pub fn raycast_pixel(
    volume: &Volume,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
    x: u32,
    y: u32,
) -> [u8; 4] {
    raycast_pixel_fused(volume, None, camera, params, size, x, y)
}

/// Patient point under the continuous pixel position `point`: where a composite ray reaches
/// half opacity, or the sample of the MIP maximum / MinIP minimum (a DRR's: that of its maximum
/// HU, as the MIP); `None` when the ray misses the (cropped) volume or meets no surface.
pub fn pick(
    volume: &Volume,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
    point: (f64, f64),
) -> Option<Vec3> {
    pick_fused(volume, None, camera, params, size, point)
}

/// `raycast` with a functional `overlay` (the PET of the CT) sampled along the same rays by its
/// own geometry (steps 1 bis to 6 bis); `None` draws the CT alone, as does an overlay of opacity
/// 0 or everywhere at or below its window: byte for byte the image of `raycast`. The scene of
/// `raycast_scene` without surfaces.
pub fn raycast_fused(
    volume: &Volume,
    overlay: Option<&Overlay>,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
) -> Vec<u8> {
    raycast_scene(volume, &fused(overlay), camera, params, size)
}

/// RGBA of pixel `(x, y)` of a `size` image drawn by `raycast_fused`.
pub fn raycast_pixel_fused(
    volume: &Volume,
    overlay: Option<&Overlay>,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
    x: u32,
    y: u32,
) -> [u8; 4] {
    raycast_pixel_scene(volume, &fused(overlay), camera, params, size, x, y)
}

/// `pick` with a functional `overlay`: in « MIP », the first sample of the overlay's maximum
/// when it is above the threshold and the overlay is not transparent (opacity > 0), else the
/// CT's pick; in « Volume » on a composite CT, the first point where the common opacity reaches
/// ½; in « Volume » on a MIP / MinIP CT, where the overlay's own opacity reaches ½, else the
/// CT's extreme. The point of `pick_scene` without surfaces.
pub fn pick_fused(
    volume: &Volume,
    overlay: Option<&Overlay>,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
    point: (f64, f64),
) -> Option<Vec3> {
    pick_scene(volume, &fused(overlay), camera, params, size, point).map(|p| p.point)
}

/// The scene of an overlay alone.
fn fused<'a>(overlay: Option<&Overlay<'a>>) -> Scene<'a> {
    Scene {
        overlay: overlay.copied(),
        surfaces: None,
    }
}

/// `raycast_fused` with the surfaces of `scene` as well (the CT's segments and closed RT
/// structures: coverage masks sampled on their own grids along the same rays, crossed between two
/// samples, lit and composited in depth order with the CT and the overlay: steps 1 ter to 6 ter),
/// and the shells of an « Isosurfaces » overlay (its levels crossed between two samples within its
/// footprint, in the same queue). Without surfaces, with every object of opacity 0, or with none
/// met by a ray, and without a shell crossed, every « ter » block is skipped: byte for byte the
/// image of `raycast_fused` with the scene's overlay. RGBA of `size` device pixels, rows from the
/// top; empty when its size does not fit this build's address space.
pub fn raycast_scene(
    volume: &Volume,
    scene: &Scene,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
) -> Vec<u8> {
    let Some(len) = u64::from(size.0)
        .checked_mul(u64::from(size.1))
        .and_then(|n| n.checked_mul(4))
        .and_then(|n| usize::try_from(n).ok())
    else {
        return Vec::new();
    };
    let boxes = SceneBoxes::new(volume, scene, params);
    let mut image = Vec::with_capacity(len);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let rgba = pixel(volume, &boxes, camera, params, size, (x, y));
            image.extend_from_slice(&rgba);
        }
    }
    image
}

/// RGBA of pixel `(x, y)` of a `size` image drawn by `raycast_scene`.
pub fn raycast_pixel_scene(
    volume: &Volume,
    scene: &Scene,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
    x: u32,
    y: u32,
) -> [u8; 4] {
    let boxes = SceneBoxes::new(volume, scene, params);
    pixel(volume, &boxes, camera, params, size, (x, y))
}

/// Patient point under the continuous pixel position `point` and what it lies on (spec
/// « vrt-rt-seg-dose » §1, pick table): the first sample of a « MIP » overlay's maximum when it
/// is above the threshold and the overlay is not transparent (`Hit::Overlay`); else the first
/// along the ray of the entry of a pickable object shown (`Hit::Surface`, at its refined
/// crossing) and of the point where the accumulated opacity reaches ½ (on a composite CT the
/// CT's accumulator, surfaces, a « Volume » overlay's emission and an « Isosurfaces » overlay's
/// shells included; on a MIP / MinIP CT the shells': the crossing or sample reaching it,
/// `Surface`, `Ct`, or `Overlay` at a dose's shell or where the overlay's emission is the larger
/// part of that sample's opacity); else, on a MIP / MinIP CT, the
/// sample of the CT's extreme (`Hit::Ct`). A DRR is picked as a MIP CT (step 5 quater). `None`
/// when the ray misses the (cropped) volume or meets none of these.
pub fn pick_scene(
    volume: &Volume,
    scene: &Scene,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
    point: (f64, f64),
) -> Option<ScenePick> {
    let boxes = SceneBoxes::new(volume, scene, params);
    let ray = camera.ray(point.0, point.1, fsize(size));
    // The jitter of the pixel holding the point: the pick agrees with the image.
    let j = jitter(params, point.0.floor() as u32, point.1.floor() as u32);
    let trace = trace(volume, &boxes.volume, boxes.layers(), params, ray, j);
    let t = trace.hit?;
    Some(ScenePick {
        point: ray.origin + ray.direction.scale(t),
        hit: trace.hit_kind,
    })
}

fn fsize(size: (u32, u32)) -> (f64, f64) {
    (f64::from(size.0), f64::from(size.1))
}

fn jitter(params: &RenderParams, x: u32, y: u32) -> f64 {
    if params.jitter {
        f64::from(pixel_hash(x, y))
    } else {
        0.5
    }
}

fn to_u8(x: f32) -> u8 {
    (x.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The volume's box, set once per image: column, row and slice axes (orthonormal, possibly
/// left-handed), their spacings, the outer corner of voxel 0 and the crop box clamped to the
/// voxels' footprint (mm from that corner).
struct VolumeBox {
    axes: [Vec3; 3],
    spacing: [f64; 3],
    corner: Vec3,
    lo: [f64; 3],
    hi: [f64; 3],
    /// Whether the clamped crop box holds nothing (or a NaN bound).
    empty: bool,
}

impl VolumeBox {
    fn new(volume: &Volume, crop: &CropBox) -> VolumeBox {
        let axes = [volume.row_cosines, volume.col_cosines, volume.normal];
        let spacing = [volume.col_spacing, volume.row_spacing, volume.slice_spacing];
        let extent = CropBox::full(volume).max;
        let corner = (0..3).fold(volume.origin, |c, i| c - axes[i].scale(spacing[i] / 2.0));
        let lo: [f64; 3] = std::array::from_fn(|i| crop.min[i].clamp(0.0, extent[i]));
        let hi: [f64; 3] = std::array::from_fn(|i| crop.max[i].clamp(0.0, extent[i]));
        let empty = (0..3).any(|i| lo[i].partial_cmp(&hi[i]) != Some(Ordering::Less));
        VolumeBox {
            axes,
            spacing,
            corner,
            lo,
            hi,
            empty,
        }
    }
}

/// Step 1 bis (spec « vrt-tep-ct » §1): the overlay's own box, set once per image from its
/// volume's axes, spacings and origin — never the CT's. Continuous indices along each axis have
/// the voxel centres at whole numbers; the overlay is sampled only within its voxels' footprint.
struct OverlayBox<'a> {
    volume: &'a Volume,
    params: &'a OverlayParams,
    /// Axes, spacings and outer corner of voxel 0 of the whole overlay (its crop box unused).
    geometry: VolumeBox,
    /// Voxels along each axis: indices in `[−0.5, n − 0.5]` are within the footprint.
    dims: [f64; 3],
    /// « Isosurfaces »: the shells drawn (`OverlayParams::shell_levels`: finite levels, highest
    /// first, at most `MAX_ISOSURFACES`) and their opacity per traversal (`shell_alpha`); none
    /// for the other renders or at opacity 0.
    shells: Vec<Shell>,
    shell_alpha: f32,
}

/// A shell of an « Isosurfaces » overlay, ready for the rays: its level (modality value) and
/// colour (0–1).
struct Shell {
    value: f64,
    rgb: [f32; 3],
}

impl<'a> OverlayBox<'a> {
    fn new(overlay: &Overlay<'a>) -> OverlayBox<'a> {
        let volume = overlay.volume;
        let shells = overlay
            .params
            .shell_levels()
            .iter()
            .map(|level| Shell {
                value: level.value,
                rgb: level.rgb.map(|c| f32::from(c) / 255.0),
            })
            .collect();
        OverlayBox {
            volume,
            params: overlay.params,
            geometry: VolumeBox::new(volume, &CropBox::full(volume)),
            dims: [volume.cols as f64, volume.rows as f64, volume.slices as f64],
            shells,
            shell_alpha: overlay.params.shell_alpha(),
        }
    }

    /// The overlay's continuous indices along `ray`: at its origin, and per mm along it (the
    /// direction is a unit vector, `t` in mm as for the CT).
    fn lane(&self, ray: Ray) -> ([f64; 3], [f64; 3]) {
        let g = &self.geometry;
        (
            std::array::from_fn(|i| (ray.origin - g.corner).dot(g.axes[i]) / g.spacing[i] - 0.5),
            std::array::from_fn(|i| ray.direction.dot(g.axes[i]) / g.spacing[i]),
        )
    }

    /// Step 1 bis: the `t` (mm along the ray of `lane`) past which no sample of the ray lies in
    /// the footprint of the overlay's voxels (every index in `[−0.5, n − 0.5]`, the test of
    /// `sample`): the nearest far side of the slab method on its indices, widened by
    /// `EXIT_MARGIN` beyond the rounding of the indices along the ray; −∞ when the ray never
    /// meets the footprint (an index that does not move along the ray lies outside, or the slabs
    /// do not overlap). A NaN bound gives no stop.
    fn exit(&self, lane: ([f64; 3], [f64; 3])) -> f64 {
        let (enter, exit) = footprint_span(lane, self.dims);
        if enter > exit {
            f64::NEG_INFINITY
        } else {
            exit
        }
    }

    /// Step 3 bis: trilinear value at continuous indices `at`, clamped to the outer centres,
    /// when every index lies in `[−0.5, n − 0.5]`; `None` outside (never a border value repeated
    /// by `CLAMP_TO_EDGE`).
    fn sample(&self, at: [f64; 3]) -> Option<f32> {
        let inside = (0..3).all(|i| at[i] >= -0.5 && at[i] <= self.dims[i] - 0.5);
        inside.then(|| self.volume.sample_index((at[0], at[1], at[2])))
    }

    /// « Volume » render: opacity for a step of `step_mm` (`corrected_alpha` of `alpha_per_mm`)
    /// and unlit colour (`color`) of a value, from one table fetch; `None` when transparent
    /// (a_tep = 0: the CT sample is then composited exactly as without an overlay).
    fn emission(&self, v: f32, step_mm: f32) -> Option<(f32, [f32; 3])> {
        let [r, g, b, table_opacity] = self.params.color(v)?;
        let per_mm = self.params.alpha_per_mm_of(v, table_opacity);
        if per_mm.is_nan() || per_mm <= 0.0 {
            return None;
        }
        let a = corrected_alpha(per_mm, step_mm);
        (a > 0.0).then_some((a, [r, g, b]))
    }

    /// Step 4 ter, « Isosurfaces »: the shells crossed between the samples `before` (at
    /// `t_before`) and `now` (at `t_before + step`), the overlay's values of step 3 bis, both
    /// within the footprint of its voxels (the caller's rule: never a shell where the grid stops,
    /// that of the 2D isodoses); a NaN value crosses nothing. Level `L` is crossed when
    /// `(v(k − 1) < L) ≠ (v(k) < L)`, refined linearly as the surfaces,
    /// `t* = t(k − 1) + step × (L − v(k − 1)) / (v(k) − v(k − 1))`, lit by the gradient of the
    /// overlay's grid (`shell_light`), and pushed to `crossings` from the highest level, never a
    /// pick whatever the opacity (`Hit::Overlay` where a shell brings the opacity to ½). The
    /// shader first makes the same comparisons four levels at a time (an exact shortcut: a change
    /// of this rule changes it too).
    fn cross_shells(
        &self,
        lane: ([f64; 3], [f64; 3]),
        (t_before, before): (f64, f32),
        now: f32,
        step: f64,
        toward: Vec3,
        crossings: &mut Vec<Crossing>,
    ) {
        if before.is_nan() || now.is_nan() {
            return;
        }
        let (before, now) = (f64::from(before), f64::from(now));
        for shell in &self.shells {
            let level = shell.value;
            if (before < level) == (now < level) {
                continue;
            }
            let t_star = t_before + step * (level - before) / (now - before);
            let at = std::array::from_fn(|i| lane.0[i] + lane.1[i] * t_star);
            crossings.push(Crossing {
                t: t_star,
                rgb: self.shell_light(at, shell.rgb, toward),
                alpha: self.shell_alpha,
                hit: Hit::Overlay,
                picks: false,
            });
        }
    }

    /// Step 4 ter, shading of a shell at the overlay's continuous indices `at`: the gradient of
    /// the overlay by centred differences one of its voxels apart along each of its axes
    /// (trilinear clamped to the outer centres, `Volume::sample_index`: the `CLAMP_TO_EDGE`
    /// texture's), `Σ axis_i × d_i / (2 × spacing_i)` per mm in patient space, lit as the
    /// surfaces (`light_crossing`: normal facing the observer, face on below 10⁻⁶ per mm or NaN).
    fn shell_light(&self, at: [f64; 3], rgb: [f32; 3], toward: Vec3) -> [f32; 3] {
        let g = &self.geometry;
        let mut gradient = Vec3::new(0.0, 0.0, 0.0);
        for i in 0..3 {
            let (mut ahead, mut behind) = (at, at);
            ahead[i] += 1.0;
            behind[i] -= 1.0;
            let d = f64::from(self.volume.sample_index((ahead[0], ahead[1], ahead[2])))
                - f64::from(self.volume.sample_index((behind[0], behind[1], behind[2])));
            gradient = gradient + g.axes[i].scale(d / (2.0 * g.spacing[i]));
        }
        light_crossing(rgb, gradient, toward)
    }
}

/// Steps 1 bis and 1 ter: the `t` (mm along the ray of `lane`, continuous indices at its origin
/// and per mm along it) between which the ray may lie in the footprint of a grid of `dims` voxels
/// (every index in `[−0.5, n − 0.5]`, the test of the samples), by the slab method on the indices
/// widened by `EXIT_MARGIN` beyond the rounding of the indices along the ray: no sample outside
/// `[enter, exit]` is inside. Empty (`enter > exit`) when the ray never meets the footprint (an
/// index that does not move along the ray lies outside, or the slabs do not overlap). A NaN bound
/// gives no limit on that side.
pub(super) fn footprint_span((w0, dw): ([f64; 3], [f64; 3]), dims: [f64; 3]) -> (f64, f64) {
    let (mut enter, mut exit) = (f64::NEG_INFINITY, f64::INFINITY);
    for i in 0..3 {
        let (lo, hi) = (-0.5, dims[i] - 0.5);
        if dw[i] == 0.0 {
            // The index does not move: exactly the test of the samples.
            if !(w0[i] >= lo && w0[i] <= hi) {
                return (f64::INFINITY, f64::NEG_INFINITY);
            }
            continue;
        }
        let (a, b) = (
            (lo - EXIT_MARGIN - w0[i]) / dw[i],
            (hi + EXIT_MARGIN - w0[i]) / dw[i],
        );
        // `f64::max` / `min` keep `enter` / `exit` for a NaN bound.
        enter = enter.max(a.min(b));
        exit = exit.min(a.max(b));
    }
    (enter, exit)
}

/// What one ray met: its colour, the distance of the picked point along it and what lies there,
/// and the samples it took (steps of the loop).
struct Trace {
    rgba: [u8; 4],
    hit: Option<f64>,
    /// What `hit` lies on (`Ct` without a hit).
    hit_kind: Hit,
    /// Read by the tests only.
    #[cfg_attr(not(test), allow(dead_code))]
    samples: usize,
    /// The DRR's radiological path length, in mm of water (step 5 quater; 0 in the other modes;
    /// tests only).
    #[cfg(test)]
    path_mm: f32,
    /// The crossings composited (step 4 ter), in order: distance along the ray and what they
    /// lie on (tests only).
    #[cfg(test)]
    crossed: Vec<(f64, Hit)>,
}

/// What a ray samples besides the CT: the functional overlay's box (step 1 bis) and the shown
/// surfaces (step 1 ter).
#[derive(Clone, Copy)]
struct Layers<'r, 'a> {
    overlay: Option<&'r OverlayBox<'a>>,
    surfaces: Option<&'r SurfaceBox<'a>>,
}

/// The boxes of an image, set once: the CT's cropped box, the overlay's (step 1 bis) and the
/// shown surfaces (step 1 ter).
struct SceneBoxes<'a> {
    volume: VolumeBox,
    overlay: Option<OverlayBox<'a>>,
    surfaces: Option<SurfaceBox<'a>>,
}

impl<'a> SceneBoxes<'a> {
    fn new(volume: &Volume, scene: &Scene<'a>, params: &RenderParams) -> SceneBoxes<'a> {
        SceneBoxes {
            volume: VolumeBox::new(volume, &params.crop),
            overlay: scene.overlay.as_ref().map(OverlayBox::new),
            surfaces: scene.surfaces.as_ref().and_then(SurfaceBox::new),
        }
    }

    fn layers(&self) -> Layers<'_, 'a> {
        Layers {
            overlay: self.overlay.as_ref(),
            surfaces: self.surfaces.as_ref(),
        }
    }
}

fn pixel(
    volume: &Volume,
    boxes: &SceneBoxes,
    camera: &Camera3D,
    params: &RenderParams,
    size: (u32, u32),
    (x, y): (u32, u32),
) -> [u8; 4] {
    // Step 1 (spec §1): the ray of the pixel centre (step 1 quater: from the eye of a
    // perspective camera).
    let ray = camera.ray(f64::from(x) + 0.5, f64::from(y) + 0.5, fsize(size));
    let j = jitter(params, x, y);
    trace(volume, &boxes.volume, boxes.layers(), params, ray, j).rgba
}

/// The algorithm of the spec (§1, « Lancer de rayons de référence »), step by step as the
/// fragment shader does it, with the functional overlay's steps « bis » (spec « vrt-tep-ct » §1),
/// the surfaces' steps « ter » (spec « vrt-rt-seg-dose » §1) and the perspective ray's step
/// « quater » (spec « vrt-rtplan » §4).
fn trace(
    volume: &Volume,
    vbox: &VolumeBox,
    layers: Layers,
    params: &RenderParams,
    ray: Ray,
    j: f64,
) -> Trace {
    trace_scene::<true>(volume, vbox, layers, params, ray, j)
}

/// `trace` without surfaces; `STOP_AT_OVERLAY_EXIT` false walks a « MIP » overlay's ray to the
/// CT box's exit once the CT is opaque, as before step 1 bis computed the overlay's exit: the
/// image and the pick must not change.
#[cfg(test)]
fn trace_until<const STOP_AT_OVERLAY_EXIT: bool>(
    volume: &Volume,
    vbox: &VolumeBox,
    overlay: Option<&OverlayBox>,
    params: &RenderParams,
    ray: Ray,
    j: f64,
) -> Trace {
    let layers = Layers {
        overlay,
        surfaces: None,
    };
    trace_scene::<STOP_AT_OVERLAY_EXIT>(volume, vbox, layers, params, ray, j)
}

/// `trace`; `STOP_AT_OVERLAY_EXIT` false (tests only): see `trace_until`.
fn trace_scene<const STOP_AT_OVERLAY_EXIT: bool>(
    volume: &Volume,
    vbox: &VolumeBox,
    layers: Layers,
    params: &RenderParams,
    ray: Ray,
    j: f64,
) -> Trace {
    let overlay = layers.overlay;
    let miss = Trace {
        rgba: BLACK,
        hit: None,
        hit_kind: Hit::Ct,
        samples: 0,
        #[cfg(test)]
        path_mm: 0.0,
        #[cfg(test)]
        crossed: Vec::new(),
    };
    let step = f64::from(params.step_mm);
    if vbox.empty || step.is_nan() || step <= 0.0 {
        return miss;
    }
    // Step 1: entry and exit of the cropped box (slab method, in mm along the volume axes from
    // the corner of voxel 0); no intersection: opaque black.
    let mut origin = [0.0; 3];
    let mut dir = [0.0; 3];
    let (mut t_in, mut t_out) = (f64::NEG_INFINITY, f64::INFINITY);
    for i in 0..3 {
        origin[i] = (ray.origin - vbox.corner).dot(vbox.axes[i]);
        dir[i] = ray.direction.dot(vbox.axes[i]);
        if dir[i].abs() < 1e-12 {
            if origin[i] < vbox.lo[i] || origin[i] > vbox.hi[i] {
                return miss;
            }
            continue;
        }
        let (a, b) = (
            (vbox.lo[i] - origin[i]) / dir[i],
            (vbox.hi[i] - origin[i]) / dir[i],
        );
        t_in = t_in.max(a.min(b));
        t_out = t_out.min(a.max(b));
    }
    // Step 1 quater (spec « vrt-rtplan » §4): no sample before the ray's near bound — a
    // perspective ray starts at its eye (`near` = 0: nothing behind the source when it lies in
    // the box); an orthographic one at −∞, t_in unchanged. t is then counted from the eye.
    t_in = t_in.max(ray.near);
    if !t_in.is_finite() || !t_out.is_finite() || t_in >= t_out {
        return miss;
    }
    // Continuous voxel indices along the ray, centres at whole numbers: the texture coordinate
    // of axis i is (index + 0.5) / n.
    let v0: [f64; 3] = std::array::from_fn(|i| origin[i] / vbox.spacing[i] - 0.5);
    let dv: [f64; 3] = std::array::from_fn(|i| dir[i] / vbox.spacing[i]);
    // Step 1 bis: the overlay's continuous indices along the same ray, from its own box. The
    // ray's interval stays that of the CT's cropped box: t_in, t_out, the step and the jitter do
    // not change (nor does the CT's image), and the crop cuts the overlay too. Also where the
    // ray leaves the overlay's footprint for good (`OverlayBox::exit`).
    let lane = overlay.map(|o| (o, o.lane(ray)));
    let overlay_exit = match lane {
        Some((o, lane)) if STOP_AT_OVERLAY_EXIT => o.exit(lane),
        _ => f64::INFINITY,
    };
    let render = overlay.map(|o| o.params.render);
    // Step 1 ter (`SurfaceBox::walk`): each mask texture's continuous indices along the same ray,
    // from its own grid (never the CT's), and the part of the ray within its footprint (slab
    // method on [−0.5, n − 0.5], `footprint_span`): a texture the ray never meets is never read
    // for this ray, and without a shown object on a texture it meets every « ter » block is
    // skipped (the image and the pick of `raycast_fused`). The ray's interval, step and jitter
    // stay those of the CT's cropped box: the crop and the box cut the surfaces, open there.
    let mut walk = layers.surfaces.and_then(|s| s.walk(ray, step));
    // Steps 1 bis and 1 ter, « Isosurfaces »: the overlay's shells (none for the other renders
    // or at opacity 0: every shell block skipped), and its value at the previous sample with its
    // distance (`None` at the ray's first sample and outside its footprint: no shell is crossed
    // there, never at the border of its grid).
    let isosurfaces = lane.filter(|(o, _)| !o.shells.is_empty());
    let mut functional_before: Option<(f64, f32)> = None;
    // Step 4 ter: the crossings of the objects and the shells between two samples, sorted by depth.
    let mut crossings: Vec<Crossing> = Vec::new();
    #[cfg(test)]
    let mut crossed = Vec::new();
    let toward = -ray.direction;
    let mut color = [0.0f32; 3];
    let mut alpha = 0.0f32;
    let mut extreme = match params.mode {
        Mode::MinIp => f32::INFINITY,
        _ => f32::NEG_INFINITY,
    };
    // Step 5 quater: the DRR's radiological path length, in mm of water, summed in `f32` in the
    // order of the samples (the shader's).
    let mut path = 0.0f32;
    // The picked distance and what lies there: on a composite CT the first entry of a pickable
    // object or the first point at half opacity; on a MIP / MinIP CT the sample of the extreme
    // (on a DRR, of the maximum).
    let mut hit: Option<(f64, Hit)> = None;
    // « MIP » overlay: its maximum along the ray and the first sample holding it.
    let mut peak = f32::NEG_INFINITY;
    let mut peak_hit = None;
    // On a MIP / MinIP CT (and a DRR), the « shells » composited on their own (steps 5 bis and
    // 5 ter): the surfaces crossed and the emission of a « Volume » overlay, in depth order;
    // picked at the entry of a pickable object or where their opacity reaches ½.
    let mut shells = [0.0f32; 3];
    let mut shells_alpha = 0.0f32;
    let mut shells_hit: Option<(f64, Hit)> = None;
    // A composite CT that reached 0.98 under a « MIP » overlay (step 4 bis).
    let mut ct_opaque = false;
    let mut samples = 0;
    for k in 0..MAX_STEPS {
        // Step 2: samples at t_in + (k + j) × step, j the pixel's jitter (½ without jitter).
        let t = t_in + (k as f64 + j) * step;
        if t > t_out {
            break;
        }
        samples += 1;
        // Step 3 bis: the overlay's value at its continuous indices (step 1 bis) for this t, only
        // within the footprint of its voxels (every index in [−0.5, n − 0.5]), trilinear clamped
        // to its outer centres; no sample outside.
        let functional =
            lane.and_then(|(o, (w0, dw))| o.sample(std::array::from_fn(|i| w0[i] + dw[i] * t)));
        // Steps 4 bis and 5 bis, « MIP »: running maximum of the overlay's samples, whatever the
        // CT (the first sample holding it is picked).
        if render == Some(OverlayRender::Mip)
            && let Some(value) = functional
            && value > peak
        {
            (peak, peak_hit) = (value, Some(t));
        }
        // Step 4 bis, « MIP »: past 0.98, the CT no longer accumulates, the ray goes on for the
        // overlay alone, until it has left the overlay's footprint for good (step 1 bis): no
        // sample after that one can change the maximum, nor where it is first met (exact). No
        // surface is crossed any more either.
        if ct_opaque {
            if functional.is_none() && t > overlay_exit {
                break;
            }
            continue;
        }
        // Steps 3 ter and 4 ter (`SurfaceWalk::step`): the coverage of each shown object at this
        // sample on its texture's grid (0 outside its footprint), the surfaces crossed since the
        // previous sample (none at the ray's first one: open at the box and the crop), refined and
        // lit from the observer; then the shells of an « Isosurfaces » overlay crossed by its
        // values of step 3 bis, only between two samples within its footprint
        // (`OverlayBox::cross_shells`). Sorted by depth, ties in the order of the objects, then
        // the levels from the highest (a stable sort of crossings pushed in that order).
        crossings.clear();
        if let Some(w) = walk.as_mut() {
            w.step(t, &mut crossings);
        }
        if let Some((o, lane)) = isosurfaces {
            if let (Some(before), Some(now)) = (functional_before, functional) {
                o.cross_shells(lane, before, now, step, toward, &mut crossings);
            }
            functional_before = functional.map(|value| (t, value));
        }
        crossings.sort_by(|a, b| a.t.total_cmp(&b.t));
        if !crossings.is_empty() {
            match params.mode {
                Mode::Composite => {
                    // Step 4 ter, composition: front to back in the CT's accumulator with the
                    // opacity per traversal (w = (1 − A) α, C += w c, A += w), before CT sample k,
                    // and before the skip of a transparent one: a crossing in transparent air or
                    // water is drawn. Picked at the entry of a pickable object or where the
                    // opacity reaches ½, whichever comes first; stop at 0.98.
                    for c in &crossings {
                        #[cfg(test)]
                        crossed.push((c.t, c.hit));
                        let w = (1.0 - alpha) * c.alpha;
                        for (acc, x) in color.iter_mut().zip(c.rgb) {
                            *acc += w * x;
                        }
                        alpha += w;
                        if hit.is_none() && (c.picks || alpha >= PICK_OPACITY) {
                            hit = Some((c.t, c.hit));
                        }
                        if alpha >= OPAQUE {
                            break;
                        }
                    }
                    if alpha >= OPAQUE {
                        // Step 4 bis, « MIP »: the loop goes on for the overlay's maximum.
                        if render == Some(OverlayRender::Mip) {
                            ct_opaque = true;
                            continue;
                        }
                        break;
                    }
                }
                Mode::Mip | Mode::MinIp | Mode::Drr => {
                    // Step 5 ter: the crossings composited front to back in the shells'
                    // accumulator, up to 0.98 for it alone (the CT's extreme, or the DRR's sum,
                    // goes on); picked at the entry of a pickable object or where its opacity
                    // reaches ½.
                    for c in &crossings {
                        if shells_alpha >= OPAQUE {
                            break;
                        }
                        #[cfg(test)]
                        crossed.push((c.t, c.hit));
                        let w = (1.0 - shells_alpha) * c.alpha;
                        for (acc, x) in shells.iter_mut().zip(c.rgb) {
                            *acc += w * x;
                        }
                        shells_alpha += w;
                        if shells_hit.is_none() && (c.picks || shells_alpha >= PICK_OPACITY) {
                            shells_hit = Some((c.t, c.hit));
                        }
                    }
                }
            }
        }
        // Step 3: trilinear value on the voxel centres, clamped at the border.
        let at = std::array::from_fn(|i| v0[i] + dv[i] * t);
        let hu = volume.sample_index((at[0], at[1], at[2]));
        // Steps 4 bis and 5 bis, « Volume » (`OverlayBox::emission`, one table fetch): the
        // overlay's opacity for this step and unlit colour; `None` (a_tep = 0) where it is
        // transparent: at or below the threshold, outside its voxels.
        let emitted = match (lane, functional) {
            (Some((o, _)), Some(value)) if render == Some(OverlayRender::Volume) => {
                o.emission(value, params.step_mm)
            }
            _ => None,
        };
        match params.mode {
            Mode::Composite => {
                // Step 4: colour and opacity per mm from the LUT.
                let [r, g, b, a] = lut_sample(&params.lut, hu);
                let (a, c, kind) = match emitted {
                    // Step 4: transparent (or NaN) samples skipped (also where a « Volume »
                    // overlay is transparent: the CT sample exactly as without an overlay);
                    // opacity for this step; Phong shading of the samples above 1/255.
                    None => {
                        if a.is_nan() || a <= 0.0 {
                            continue;
                        }
                        let a = corrected_alpha(a, params.step_mm);
                        let mut c = [r, g, b];
                        if params.shading.enabled && a > SHADE_ALPHA {
                            c = shade(volume, vbox, at, c, toward, &params.shading);
                        }
                        (a, c, Hit::Ct)
                    }
                    // Step 4 bis, « Volume » (a_tep > 0): a_ct and the CT's shaded colour as in
                    // step 4 (a_ct = 0 where the CT is transparent or NaN); common sample
                    // a = 1 − (1 − a_ct)(1 − a_tep), c = (a_ct c_ct + a_tep c_tep) / (a_ct + a_tep);
                    // picked as the overlay where a_tep > a_ct.
                    Some((a_pet, c_pet)) => {
                        let a_ct = if a > 0.0 {
                            corrected_alpha(a, params.step_mm)
                        } else {
                            0.0
                        };
                        let mut c_ct = [r, g, b];
                        if params.shading.enabled && a_ct > SHADE_ALPHA {
                            c_ct = shade(volume, vbox, at, c_ct, toward, &params.shading);
                        }
                        let common = 1.0 - (1.0 - a_ct) * (1.0 - a_pet);
                        let c = std::array::from_fn(|i| {
                            (a_ct * c_ct[i] + a_pet * c_pet[i]) / (a_ct + a_pet)
                        });
                        let kind = if a_pet > a_ct { Hit::Overlay } else { Hit::Ct };
                        (common, c, kind)
                    }
                };
                // Step 4: front-to-back compositing, stop at 0.98.
                let w = (1.0 - alpha) * a;
                for (acc, x) in color.iter_mut().zip(c) {
                    *acc += w * x;
                }
                alpha += w;
                if hit.is_none() && alpha >= PICK_OPACITY {
                    hit = Some((t, kind));
                }
                if alpha >= OPAQUE {
                    // Step 4 bis, « MIP »: the loop goes on for the overlay's maximum.
                    if render == Some(OverlayRender::Mip) {
                        ct_opaque = true;
                        continue;
                    }
                    break;
                }
            }
            Mode::Mip | Mode::MinIp | Mode::Drr => {
                // Step 5: extreme of the sampled values (the first sample holding it is picked).
                // Step 5 quater, DRR: the maximum as the MIP's (its pick), and the path length
                // R += w(HU) × step (`drr_weight`: NaN ignored), no early stop.
                match params.mode {
                    Mode::Mip | Mode::Drr if hu > extreme => {
                        (extreme, hit) = (hu, Some((t, Hit::Ct)));
                    }
                    Mode::MinIp if hu < extreme => (extreme, hit) = (hu, Some((t, Hit::Ct))),
                    _ => {}
                }
                if params.mode == Mode::Drr {
                    path += drr_weight(hu, params.drr_shift) * params.step_mm;
                }
                // Step 5 bis, « Volume »: the overlay composited front to back on its own, in the
                // shells' accumulator after the crossings before this sample (step 5 ter), up to
                // 0.98 for it alone (the CT's extreme goes on); picked where it reaches ½.
                if shells_alpha < OPAQUE
                    && let Some((a_pet, c_pet)) = emitted
                {
                    let w = (1.0 - shells_alpha) * a_pet;
                    for (acc, x) in shells.iter_mut().zip(c_pet) {
                        *acc += w * x;
                    }
                    shells_alpha += w;
                    if shells_hit.is_none() && shells_alpha >= PICK_OPACITY {
                        shells_hit = Some((t, Hit::Overlay));
                    }
                }
            }
        }
    }
    // Step 6: the CT's colour in floats, on opaque black: composited, or MIP / MinIP in grey
    // through the window, black without any sample. Step 6 quater: a DRR's grey is the window
    // (in mm) of its path length when a sample was taken (not NaN), else black.
    let mut rgb = match params.mode {
        Mode::Composite => color,
        Mode::Mip | Mode::MinIp if hit.is_some() => {
            [params.voi.apply(f64::from(extreme)) as f32; 3]
        }
        Mode::Drr if hit.is_some() => [params.voi.apply(f64::from(path)) as f32; 3],
        Mode::Mip | Mode::MinIp | Mode::Drr => [0.0; 3],
    };
    // Step 6 ter: on a composite CT, nothing more (the surfaces are in its colour). On a MIP /
    // MinIP CT or a DRR, rgb = C_shells + (1 − A_shells) × grey (the surfaces crossed and a
    // « Volume » overlay's emission, composited on their own: steps 5 bis and 5 ter; the grey
    // unchanged without them); picked where the shells are (the entry of a pickable object, or
    // their half opacity), else at the CT's extreme.
    if params.mode != Mode::Composite {
        rgb = std::array::from_fn(|k| shells[k] + (1.0 - shells_alpha) * rgb[k]);
        hit = shells_hit.or(hit);
    }
    // Step 6 bis: the overlay on that base, in floats.
    if let Some(o) = overlay {
        let p = o.params;
        match p.render {
            // « MIP »: the maximum blended as `fusion::blend` — α = opacity × table opacity,
            // rgb = base (1 − α) + table α; unchanged without a sample or at or below the
            // window's lower bound. Picked when above the threshold and shown, else the CT
            // (and the surfaces).
            OverlayRender::Mip => {
                if peak_hit.is_some()
                    && let Some(c) = p.color(peak)
                {
                    let a = p.opacity.clamp(0.0, 1.0) as f32 * c[3];
                    rgb = std::array::from_fn(|k| rgb[k] * (1.0 - a) + c[k] * a);
                }
                if p.opacity > 0.0 && f64::from(peak) > p.threshold {
                    hit = peak_hit.map(|t| (t, Hit::Overlay));
                }
            }
            // « Volume »: already composited, with a composite CT (step 4 bis) or on its own on
            // a MIP / MinIP CT or a DRR (steps 5 bis and 6 ter); « Isosurfaces »: its shells
            // too, with the surfaces (steps 4 ter to 6 ter).
            OverlayRender::Volume | OverlayRender::Isosurfaces => {}
        }
    }
    // One 8-bit rounding, at the end.
    Trace {
        rgba: [to_u8(rgb[0]), to_u8(rgb[1]), to_u8(rgb[2]), 255],
        hit: hit.map(|(t, _)| t),
        hit_kind: hit.map_or(Hit::Ct, |(_, kind)| kind),
        samples,
        #[cfg(test)]
        path_mm: path,
        #[cfg(test)]
        crossed,
    }
}

/// Phong shading of colour `c` at voxel indices `at` under a light from the observer
/// (`toward`): gradient by centred differences one voxel apart along each volume axis, turned
/// into patient space; normal = −gradient, facing the observer; light and half vector =
/// `toward`. Weak gradients (< 1 HU/mm) leave the colour unlit; the result is clamped to 0–1.
fn shade(
    volume: &Volume,
    vbox: &VolumeBox,
    at: [f64; 3],
    c: [f32; 3],
    toward: Vec3,
    shading: &Shading,
) -> [f32; 3] {
    let mut gradient = Vec3::new(0.0, 0.0, 0.0);
    for i in 0..3 {
        let (mut ahead, mut behind) = (at, at);
        ahead[i] += 1.0;
        behind[i] -= 1.0;
        let d = volume.sample_index((ahead[0], ahead[1], ahead[2]))
            - volume.sample_index((behind[0], behind[1], behind[2]));
        gradient = gradient + vbox.axes[i].scale(f64::from(d) / (2.0 * vbox.spacing[i]));
    }
    let norm = gradient.norm();
    if norm.is_nan() || norm < MIN_GRADIENT {
        return c;
    }
    let mut normal = (-gradient).scale(1.0 / norm);
    if normal.dot(toward) < 0.0 {
        normal = -normal;
    }
    shading.light(c, normal.dot(toward).max(0.0) as f32)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::colormap::Colormap;
    use crate::fusion::blend;
    use crate::isodose::isodose_color;
    use crate::json::DicomJson;
    use crate::stack::ImageStack;
    use crate::study::InstanceMeta;
    use crate::vrt::camera::View;
    use crate::vrt::overlay::{IsoLevel, OVERLAY_DENSITY};
    use crate::vrt::transfer::{TfPoint, TransferFunction, preset, presets};
    use serde_json::json;
    use std::sync::OnceLock;

    /// Centre of the seed phantom's 1000 HU sphere (radius 15 mm).
    pub(crate) const BONE: Vec3 = Vec3::new(50.0, -30.0, 90.0);

    pub(crate) fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    /// How a test series is acquired.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) enum Acquisition {
        /// Axial images, slices going up (+z).
        AxialUp,
        /// The same images listed from the top down: slices go −z, a left-handed volume.
        AxialDown,
        /// Sagittal images (columns +y, rows −z), slices going +x.
        Sagittal,
    }

    fn instance(
        k: usize,
        (cols, rows): (usize, usize),
        position: Vec3,
        iop: [f64; 6],
        spacing: [f64; 2],
    ) -> InstanceMeta {
        InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                "00280010": {"vr": "US", "Value": [rows]},
                "00280011": {"vr": "US", "Value": [cols]},
                "00280100": {"vr": "US", "Value": [16]},
                "00200032": {"vr": "DS", "Value": [position.x, position.y, position.z]},
                "00200037": {"vr": "DS", "Value": iop},
                "00280030": {"vr": "DS", "Value": spacing}
            }))
            .unwrap(),
        )
        .unwrap()
    }

    /// `f` at the voxel centres of a box centred on `centre`: `dims` voxels of `spacings` mm
    /// along x, y and z, acquired as `acquisition`.
    pub(crate) fn volume_of(
        dims: [usize; 3],
        spacings: [f64; 3],
        acquisition: Acquisition,
        centre: Vec3,
        f: impl Fn(Vec3) -> f32,
    ) -> Volume {
        let (stack, frames) = series_of(dims, spacings, acquisition, centre, f);
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        Volume::from_stack(&stack, &refs, 1 << 30).unwrap()
    }

    /// The series of `volume_of`: its stack and the modality values of each frame.
    pub(crate) fn series_of(
        dims: [usize; 3],
        spacings: [f64; 3],
        acquisition: Acquisition,
        centre: Vec3,
        f: impl Fn(Vec3) -> f32,
    ) -> (ImageStack, Vec<Vec<f32>>) {
        let first = |i: usize, c: f64| c - (dims[i] - 1) as f64 / 2.0 * spacings[i];
        let (x0, y0, z0) = (first(0, centre.x), first(1, centre.y), first(2, centre.z));
        let top = z0 + (dims[2] - 1) as f64 * spacings[2];
        let axial = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let instances: Vec<InstanceMeta> = match acquisition {
            Acquisition::AxialUp | Acquisition::AxialDown => (0..dims[2])
                .map(|k| {
                    let level = if acquisition == Acquisition::AxialUp {
                        k
                    } else {
                        dims[2] - 1 - k
                    };
                    let z = z0 + level as f64 * spacings[2];
                    let size = (dims[0], dims[1]);
                    instance(k, size, v(x0, y0, z), axial, [spacings[1], spacings[0]])
                })
                .collect(),
            Acquisition::Sagittal => (0..dims[0])
                .map(|k| {
                    let x = x0 + k as f64 * spacings[0];
                    let iop = [0.0, 1.0, 0.0, 0.0, 0.0, -1.0];
                    let size = (dims[1], dims[2]);
                    instance(k, size, v(x, y0, top), iop, [spacings[2], spacings[1]])
                })
                .collect(),
        };
        // In the given order (no `sort_instances`): the descending stack keeps its −z normal.
        let stack = ImageStack::from_series(instances);
        let frames: Vec<Vec<f32>> = (0..stack.len())
            .map(|k| {
                let plane = stack.plane(k).unwrap();
                let pixel = stack.meta(k).pixel.as_ref().unwrap();
                let (cols, rows) = (usize::from(pixel.columns), usize::from(pixel.rows));
                (0..rows * cols)
                    .map(|i| f(plane.pixel_to_world((i % cols) as f64, (i / cols) as f64)))
                    .collect()
            })
            .collect();
        (stack, frames)
    }

    /// Water (0 HU) holding a sphere of `hu`.
    pub(crate) fn sphere(centre: Vec3, radius: f64, hu: f32) -> impl Fn(Vec3) -> f32 {
        move |p| {
            let d = p - centre;
            if d.dot(d) <= radius * radius { hu } else { 0.0 }
        }
    }

    /// Water holding a sphere of `hu` at the centre of the box.
    pub(crate) fn sphere_volume(
        dims: [usize; 3],
        spacings: [f64; 3],
        acquisition: Acquisition,
        centre: Vec3,
        radius: f64,
        hu: f32,
    ) -> Volume {
        volume_of(
            dims,
            spacings,
            acquisition,
            centre,
            sphere(centre, radius, hu),
        )
    }

    /// The seed's phantom at a patient point: the last sphere holding it, else water within
    /// 110 mm of the z axis, else air.
    pub(crate) fn phantom_hu(p: Vec3) -> f32 {
        let spheres = [
            (v(0.0, 0.0, 64.0), 30.0, 300.0),
            (v(-50.0, 30.0, 40.0), 20.0, -500.0),
            (BONE, 15.0, 1000.0),
        ];
        for &(c, r, hu) in spheres.iter().rev() {
            let d = p - c;
            if d.dot(d) <= r * r {
                return hu;
            }
        }
        if p.x * p.x + p.y * p.y <= 110.0 * 110.0 {
            0.0
        } else {
            -1000.0
        }
    }

    /// The seed's default phantom: 256 × 256 × 64 voxels of 1 × 1 × 2 mm, centres x, y in
    /// [−128, 127] and z in [0, 126].
    pub(crate) fn phantom() -> &'static Volume {
        static PHANTOM: OnceLock<Volume> = OnceLock::new();
        PHANTOM.get_or_init(|| {
            volume_of(
                [256, 256, 64],
                [1.0, 1.0, 2.0],
                Acquisition::AxialUp,
                v(-0.5, -0.5, 63.0),
                phantom_hu,
            )
        })
    }

    pub(crate) fn params(id: &str, volume: &Volume, step_mm: f32) -> RenderParams {
        RenderParams::for_preset(&preset(id).unwrap(), volume, step_mm)
    }

    /// Pixel showing the patient point `p`.
    pub(crate) fn pixel_of(camera: &Camera3D, p: Vec3, size: (u32, u32)) -> (u32, u32) {
        let (x, y, _) = camera.project(p, fsize(size));
        (x.floor() as u32, y.floor() as u32)
    }

    fn at(
        volume: &Volume,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
        p: Vec3,
    ) -> [u8; 4] {
        let (x, y) = pixel_of(camera, p, size);
        raycast_pixel(volume, camera, params, size, x, y)
    }

    fn pick_at(
        volume: &Volume,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
        p: Vec3,
    ) -> Option<Vec3> {
        let (x, y, _) = camera.project(p, fsize(size));
        pick(volume, camera, params, size, (x, y))
    }

    fn bright(c: [u8; 4]) -> bool {
        c[0] >= 128 && c[1] >= 128 && c[2] >= 96 && c[3] == 255
    }

    #[test]
    fn empty_ray_is_black() {
        let vol = sphere_volume(
            [31, 31, 31],
            [1.0; 3],
            Acquisition::AxialUp,
            BONE,
            10.0,
            1000.0,
        );
        let size = (64, 64);
        let cam = Camera3D::view(View::Anterior, &vol, fsize(size));
        let bone = params("bone", &vol, 0.5);
        // The corner pixel misses the box; water is transparent in « Os ».
        assert_eq!(raycast_pixel(&vol, &cam, &bone, size, 0, 0), BLACK);
        assert_eq!(at(&vol, &cam, &bone, size, BONE + v(13.0, 0.0, 0.0)), BLACK);
        assert!(bright(at(&vol, &cam, &bone, size, BONE)));
        let air = volume_of([9, 9, 9], [1.0; 3], Acquisition::AxialUp, BONE, |_| -1000.0);
        let cam = Camera3D::view(View::Anterior, &air, fsize(size));
        for p in presets() {
            let params = RenderParams::for_preset(&p, &air, 0.5);
            assert_eq!(
                raycast_pixel(&air, &cam, &params, size, 32, 32),
                BLACK,
                "{}",
                p.id
            );
            assert_eq!(
                raycast_pixel(&air, &cam, &params, size, 0, 0),
                BLACK,
                "{}",
                p.id
            );
        }
    }

    #[test]
    fn bone_sphere_projects_where_it_is() {
        // The box is centred 20 mm to the right of the sphere (x = 30).
        let vol = volume_of(
            [101, 61, 61],
            [1.0; 3],
            Acquisition::AxialUp,
            v(30.0, -30.0, 90.0),
            sphere(BONE, 15.0, 1000.0),
        );
        let size = (128, 128);
        let bone = params("bone", &vol, 0.5);
        let front = Camera3D::view(View::Anterior, &vol, fsize(size));
        let centre = at(&vol, &front, &bone, size, BONE);
        assert!(bright(centre), "{centre:?}");
        assert_eq!(
            at(&vol, &front, &bone, size, BONE + v(18.0, 0.0, 0.0)),
            BLACK
        );
        assert_eq!(
            at(&vol, &front, &bone, size, BONE + v(-18.0, 0.0, 0.0)),
            BLACK
        );
        assert_eq!(
            at(&vol, &front, &bone, size, BONE + v(0.0, 0.0, 18.0)),
            BLACK
        );
        // The patient's left (x = 50 > 30) is on the right of the screen, the head up.
        let (x, y) = pixel_of(&front, BONE, size);
        assert!(x > 64 + 15 && (y as i32 - 64).abs() <= 1, "{x} {y}");
        assert!(bright(raycast_pixel(&vol, &front, &bone, size, x, y)));
        // From the left, the sphere is centred and in front: picked on its x = 65 face.
        let side = Camera3D::view(View::Left, &vol, fsize(size));
        let (x, y) = pixel_of(&side, BONE, size);
        assert!(
            (x as i32 - 64).abs() <= 1 && (y as i32 - 64).abs() <= 1,
            "{x} {y}"
        );
        assert!(bright(at(&vol, &side, &bone, size, BONE)));
        for d in [v(0.0, 18.0, 0.0), v(0.0, -18.0, 0.0), v(0.0, 0.0, -18.0)] {
            assert_eq!(at(&vol, &side, &bone, size, BONE + d), BLACK, "{d:?}");
        }
        let hit = pick_at(&vol, &side, &bone, size, BONE).unwrap();
        assert!((hit.x - 65.0).abs() <= 1.5, "{hit:?}");
    }

    #[test]
    fn anisotropic_sphere_stays_round() {
        // 2 mm slices: from the left, a disc as tall as it is wide.
        let vol = sphere_volume(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            15.0,
            1000.0,
        );
        let size = (96, 96);
        let mut cam = Camera3D::view(View::Left, &vol, fsize(size));
        cam.scale = 2.0;
        let mut bone = params("bone", &vol, 0.5);
        bone.shading.enabled = false;
        let (cx, cy) = pixel_of(&cam, BONE, size);
        let lit =
            |x: i64, y: i64| raycast_pixel(&vol, &cam, &bone, size, x as u32, y as u32)[0] > 40;
        let run = |dx: i64, dy: i64| {
            (1..48)
                .take_while(|&k| lit(i64::from(cx) + k * dx, i64::from(cy) + k * dy))
                .count() as f64
        };
        let horizontal = (run(1, 0) + run(-1, 0) + 1.0) / 2.0;
        let vertical = (run(0, 1) + run(0, -1) + 1.0) / 2.0;
        assert!(
            (horizontal - vertical).abs() <= 1.0,
            "{horizontal} {vertical}"
        );
        assert!((horizontal - 30.0).abs() <= 2.0, "{horizontal}");
    }

    #[test]
    fn raycast_is_independent_of_slice_order() {
        let make = |a| sphere_volume([41, 41, 21], [1.0, 1.0, 2.0], a, BONE, 12.0, 1000.0);
        let vols = [
            make(Acquisition::AxialUp),
            make(Acquisition::AxialDown),
            make(Acquisition::Sagittal),
        ];
        assert!(vols[0].normal.z > 0.99 && vols[1].normal.z < -0.99);
        assert!(vols[2].normal.x > 0.99 && (vols[2].cols, vols[2].rows) == (41, 21));
        let size = (48, 48);
        for (id, turn) in [("bone", true), ("soft", false)] {
            let mut cam = Camera3D::view(View::Anterior, &vols[0], fsize(size));
            if turn {
                cam.rotate(17.0, -11.0, fsize(size));
            }
            let images: Vec<Vec<u8>> = vols
                .iter()
                .map(|vol| raycast(vol, &cam, &params(id, vol, 0.5), size))
                .collect();
            assert!(
                images[0].as_chunks::<4>().0.iter().any(|&p| bright(p)),
                "{id}"
            );
            for (k, image) in images.iter().enumerate().skip(1) {
                let worst = image
                    .iter()
                    .zip(&images[0])
                    .map(|(&a, &b)| a.abs_diff(b))
                    .max()
                    .unwrap();
                assert!(worst <= 3, "{id} {k}: {worst}");
            }
        }
    }

    #[test]
    fn crop_removes_what_is_outside() {
        // The box starts at x = 19.5, y = −60.5, z = 59.
        let vol = sphere_volume(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            15.0,
            1000.0,
        );
        let size = (96, 96);
        let cam = Camera3D::view(View::Anterior, &vol, fsize(size));
        let full = params("bone", &vol, 0.5);
        assert_eq!(
            full.crop,
            CropBox {
                min: [0.0; 3],
                max: [61.0, 61.0, 62.0]
            }
        );
        let (left, right) = (BONE - v(8.0, 0.0, 0.0), BONE + v(8.0, 0.0, 0.0));
        assert!(bright(at(&vol, &cam, &full, size, left)));
        assert!(bright(at(&vol, &cam, &full, size, right)));
        // x ≤ 50 only.
        let mut half = full.clone();
        half.crop.max[0] = 30.5;
        assert!(bright(at(&vol, &cam, &half, size, left)));
        assert_eq!(at(&vol, &cam, &half, size, right), BLACK);
        // y ≥ −30: the cut face of the sphere is seen, and picked.
        let mut cut = full.clone();
        cut.crop.min[1] = 30.5;
        assert!(bright(at(&vol, &cam, &cut, size, BONE)));
        let hit = pick_at(&vol, &cam, &cut, size, BONE).unwrap();
        assert!((hit.y + 30.0).abs() <= 1.0, "{hit:?}");
        let hit = pick_at(&vol, &cam, &full, size, BONE).unwrap();
        assert!((hit.y + 45.0).abs() <= 1.0, "{hit:?}");
        // An empty box, or one beyond the volume, draws nothing.
        let mut empty = full.clone();
        (empty.crop.min[2], empty.crop.max[2]) = (40.0, 20.0);
        assert_eq!(at(&vol, &cam, &empty, size, BONE), BLACK);
        let mut beyond = full.clone();
        (beyond.crop.min[0], beyond.crop.max[0]) = (100.0, 200.0);
        assert_eq!(at(&vol, &cam, &beyond, size, BONE), BLACK);
        assert_eq!(pick_at(&vol, &cam, &beyond, size, BONE), None);
    }

    #[test]
    fn crop_contains_and_clips() {
        // Listed from the top down (a left-handed volume): x and y from −5 to 5, z from 10
        // down to −10, so that the slice axis counts its millimetres from z = 10 downwards.
        let vol = volume_of(
            [10, 10, 10],
            [1.0, 1.0, 2.0],
            Acquisition::AxialDown,
            v(0.0, 0.0, 0.0),
            |_| 0.0,
        );
        // x in [−3, 3], y whole, z in [4, 10].
        let crop = CropBox {
            min: [2.0, 0.0, 0.0],
            max: [8.0, 10.0, 6.0],
        };
        assert!(crop.contains(&vol, v(0.0, 0.0, 5.0)));
        assert!(crop.contains(&vol, v(3.0, -5.0, 4.0)));
        assert!(!crop.contains(&vol, v(0.0, 0.0, 3.0)));
        assert!(!crop.contains(&vol, v(3.5, 0.0, 5.0)));
        assert!(!crop.contains(&vol, v(0.0, 5.5, 5.0)));
        assert!(!crop.contains(&vol, v(f64::NAN, 0.0, 5.0)));
        // Without a crop, the volume's footprint; beyond it, nothing.
        let full = CropBox::full(&vol);
        assert!(full.contains(&vol, v(-5.0, 5.0, -10.0)));
        assert!(!full.contains(&vol, v(0.0, 0.0, 10.5)));
        let beyond = CropBox {
            min: [-50.0, -50.0, -50.0],
            max: [50.0, 50.0, 50.0],
        };
        assert!(!beyond.contains(&vol, v(6.0, 0.0, 0.0)));
        let empty = CropBox {
            min: [6.0, 0.0, 0.0],
            max: [4.0, 10.0, 20.0],
        };
        assert!(!empty.contains(&vol, v(0.0, 0.0, 0.0)));

        let near = |a: Vec3, b: Vec3| (a - b).norm() < 1e-9;
        // Cut at the faces x = ±3, oriented as the segment.
        let (a, b) = crop
            .clip_segment(&vol, v(-10.0, 0.0, 5.0), v(10.0, 0.0, 5.0))
            .unwrap();
        assert!(
            near(a, v(-3.0, 0.0, 5.0)) && near(b, v(3.0, 0.0, 5.0)),
            "{a:?} {b:?}"
        );
        let (a, b) = crop
            .clip_segment(&vol, v(0.0, 0.0, 8.0), v(0.0, 0.0, 0.0))
            .unwrap();
        assert!(
            near(a, v(0.0, 0.0, 8.0)) && near(b, v(0.0, 0.0, 4.0)),
            "{a:?} {b:?}"
        );
        // Across two faces at once, and wholly inside: unchanged.
        let (a, b) = crop
            .clip_segment(&vol, v(-4.0, 0.0, 3.0), v(4.0, 0.0, 13.0))
            .unwrap();
        assert!(
            near(a, v(-3.0, 0.0, 4.25)) && near(b, v(1.6, 0.0, 10.0)),
            "{a:?} {b:?}"
        );
        let inside = (v(-1.0, 2.0, 5.0), v(2.0, -3.0, 9.0));
        assert_eq!(crop.clip_segment(&vol, inside.0, inside.1), Some(inside));
        // Outside, beside a face, past a corner, empty, not a number: nothing.
        assert_eq!(
            crop.clip_segment(&vol, v(0.0, 0.0, 0.0), v(0.0, 0.0, 2.0)),
            None
        );
        assert_eq!(
            crop.clip_segment(&vol, v(-10.0, 7.0, 5.0), v(10.0, 7.0, 5.0)),
            None
        );
        assert_eq!(
            crop.clip_segment(&vol, v(-6.0, 0.0, 8.0), v(-2.0, 0.0, 12.0)),
            None
        );
        assert_eq!(
            empty.clip_segment(&vol, v(0.0, 0.0, -5.0), v(0.0, 0.0, 5.0)),
            None
        );
        assert_eq!(
            crop.clip_segment(&vol, v(0.0, f64::NAN, 5.0), v(0.0, 0.0, 5.0)),
            None
        );
        // A point (both ends equal) is kept inside, dropped outside.
        let p = v(0.0, 0.0, 5.0);
        assert_eq!(crop.clip_segment(&vol, p, p), Some((p, p)));
        assert_eq!(
            crop.clip_segment(&vol, v(9.0, 0.0, 5.0), v(9.0, 0.0, 5.0)),
            None
        );
    }

    #[test]
    fn mip_and_minip_window() {
        let vol = phantom();
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, vol, fsize(size));
        let water_side = v(-50.0, 0.0, 40.0);
        let mip = params("mip", vol, 0.5);
        assert_eq!(at(vol, &cam, &mip, size, BONE), [255, 255, 255, 255]);
        // Water (0 HU) is the brightest along the ray through the −500 HU sphere: 102.
        assert_eq!(at(vol, &cam, &mip, size, water_side), [102, 102, 102, 255]);
        // y in [−90, 90] (mm from the edge at y = −128.5): the −500 HU sphere is the darkest.
        let mut minip = params("minip", vol, 0.5);
        (minip.crop.min[1], minip.crop.max[1]) = (38.5, 218.5);
        assert_eq!(
            at(vol, &cam, &minip, size, water_side),
            [213, 213, 213, 255]
        );
        // y in [−100, 100] reaches the air beyond the cylinder (|y| > 97.98 at x = −50).
        (minip.crop.min[1], minip.crop.max[1]) = (28.5, 228.5);
        assert_eq!(at(vol, &cam, &minip, size, water_side), BLACK);
    }

    #[test]
    fn jitter_is_deterministic() {
        let scale = 1.0 / 16_777_216.0;
        assert_eq!(pixel_hash(0, 0), 10_545_600.0 * scale);
        assert_eq!(pixel_hash(1, 0), 6_257_943.0 * scale);
        assert_eq!(pixel_hash(0, 1), 6_703_497.0 * scale);
        let mut sum = 0.0f64;
        for y in 0..300 {
            for x in 0..300 {
                let h = pixel_hash(x, y);
                assert!((0.0..1.0).contains(&h), "{x} {y} {h}");
                sum += f64::from(h);
            }
        }
        assert!((sum / 90_000.0 - 0.5).abs() < 0.02, "{sum}");
        assert!((0.0..1.0).contains(&pixel_hash(u32::MAX, u32::MAX)));
        let vol = sphere_volume(
            [41, 41, 21],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            12.0,
            1000.0,
        );
        let size = (32, 32);
        let mut cam = Camera3D::view(View::Anterior, &vol, fsize(size));
        cam.rotate(9.0, 5.0, fsize(size));
        let soft = params("soft", &vol, 1.0);
        let image = raycast(&vol, &cam, &soft, size);
        assert_eq!(raycast(&vol, &cam, &soft, size), image);
        let mut still = soft.clone();
        still.jitter = false;
        assert_ne!(raycast(&vol, &cam, &still, size), image);
        assert_eq!(
            raycast_pixel(&vol, &cam, &soft, size, 20, 13),
            image[(13 * 32 + 20) * 4..][..4]
        );
    }

    #[test]
    fn smaller_step_keeps_the_look() {
        let vol = sphere_volume(
            [41, 41, 21],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            12.0,
            1000.0,
        );
        let size = (48, 48);
        let mut cam = Camera3D::view(View::Anterior, &vol, fsize(size));
        cam.rotate(13.0, 7.0, fsize(size));
        let coarse = raycast(&vol, &cam, &params("soft", &vol, 1.0), size);
        let fine = raycast(&vol, &cam, &params("soft", &vol, 0.5), size);
        let mean = |f: &dyn Fn(usize) -> u8| {
            (0..coarse.len() / 4).map(|i| f64::from(f(i))).sum::<f64>() * 4.0 / coarse.len() as f64
        };
        // The water and the sphere show (the image is not empty).
        assert!(mean(&|i| fine[i * 4]) > 20.0);
        for c in 0..3 {
            let diff = mean(&|i| coarse[i * 4 + c].abs_diff(fine[i * 4 + c]));
            assert!(diff < 4.0, "channel {c}: {diff}");
        }
    }

    #[test]
    fn pick_finds_the_front_surface() {
        let vol = phantom();
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, vol, fsize(size));
        let bone = params("bone", vol, 0.5);
        let hit = pick_at(vol, &cam, &bone, size, BONE).unwrap();
        assert!((hit - v(50.0, -45.0, 90.0)).norm() <= 2.0, "{hit:?}");
        assert_eq!(vol.world_to_voxel(hit).2.round(), 45.0);
        // Outside the volume, and through air and water only: nothing.
        assert_eq!(pick(vol, &cam, &bone, size, (2.0, 2.0)), None);
        assert_eq!(pick_at(vol, &cam, &bone, size, v(120.0, 0.0, 64.0)), None);
        // MIP and MinIP: the point of the extreme along the ray.
        let peak = volume_of([41; 3], [1.0; 3], Acquisition::AxialUp, BONE, |p| {
            let d = p - BONE;
            1000.0 - d.dot(d) as f32
        });
        let cam = Camera3D::view(View::Anterior, &peak, fsize(size));
        let hit = pick_at(&peak, &cam, &params("mip", &peak, 0.5), size, BONE).unwrap();
        assert!((hit - BONE).norm() <= 0.5, "{hit:?}");
        let pit = volume_of([41; 3], [1.0; 3], Acquisition::AxialUp, BONE, |p| {
            let d = p - BONE;
            d.dot(d) as f32
        });
        let hit = pick_at(&pit, &cam, &params("minip", &pit, 0.5), size, BONE).unwrap();
        assert!((hit - BONE).norm() <= 0.5, "{hit:?}");
    }

    /// `value` within `radius` of `centre`, `background` elsewhere.
    pub(crate) fn ball(
        centre: Vec3,
        radius: f64,
        value: f32,
        background: f32,
    ) -> impl Fn(Vec3) -> f32 {
        move |p| {
            let d = p - centre;
            if d.dot(d) <= radius * radius {
                value
            } else {
                background
            }
        }
    }

    /// A PET-like grid (axial, slices going up) of `dims` voxels of `spacings` mm centred on
    /// `origin`, holding `value` within `radius` of `centre` and `background` elsewhere.
    pub(crate) fn pet_sphere(
        dims: [usize; 3],
        spacings: [f64; 3],
        origin: Vec3,
        centre: Vec3,
        radius: f64,
        value: f32,
        background: f32,
    ) -> Volume {
        let f = ball(centre, radius, value, background);
        volume_of(dims, spacings, Acquisition::AxialUp, origin, f)
    }

    /// The seed's conditions, values in SUV: hot iron, window 0–5, threshold 2.5, opacity 0.5.
    pub(crate) fn hot(render: OverlayRender) -> OverlayParams {
        OverlayParams {
            render,
            lut: Colormap::HotIron.lut_rgba(),
            lower: 0.0,
            upper: 5.0,
            threshold: 2.5,
            opacity: 0.5,
            density: OVERLAY_DENSITY,
            levels: Vec::new(),
        }
    }

    fn fused_at(
        volume: &Volume,
        overlay: Option<&Overlay>,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
        p: Vec3,
    ) -> [u8; 4] {
        let (x, y) = pixel_of(camera, p, size);
        raycast_pixel_fused(volume, overlay, camera, params, size, x, y)
    }

    fn pick_fused_at(
        volume: &Volume,
        overlay: Option<&Overlay>,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
        p: Vec3,
    ) -> Option<Vec3> {
        let (x, y, _) = camera.project(p, fsize(size));
        pick_fused(volume, overlay, camera, params, size, (x, y))
    }

    pub(crate) fn close(a: [u8; 4], b: [u8; 4], tolerance: u8) -> bool {
        a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= tolerance)
    }

    pub(crate) fn rgb(c: [u8; 4]) -> [u8; 3] {
        [c[0], c[1], c[2]]
    }

    fn opaque(c: [u8; 3]) -> [u8; 4] {
        [c[0], c[1], c[2], 255]
    }

    /// The seed's PET in SUV: lesion B, sphere A, the body (cylinder of 110 mm), air.
    pub(crate) fn seed_suv(p: Vec3) -> f32 {
        let spheres = [
            (v(0.0, 0.0, 64.0), 30.0, 3.0),
            (v(40.0, 40.0, 64.0), 12.0, 4.0),
        ];
        for &(c, r, suv) in spheres.iter().rev() {
            let d = p - c;
            if d.dot(d) <= r * r {
                return suv;
            }
        }
        if p.x * p.x + p.y * p.y <= 110.0 * 110.0 {
            1.0
        } else {
            0.0
        }
    }

    /// The seed's dose (spec « Valeurs attendues du seed »): a cone of 66 Gy on (0, 0, 64),
    /// −0.5 Gy/mm, clipped at 0, on its grid of 80 × 80 × 40 voxels of 3 mm (centres x, y =
    /// −118.5 + 3i, z = 4 + 3k: footprint z in [2.5, 122.5]), values in Gy.
    pub(crate) fn seed_dose() -> &'static Volume {
        static DOSE: OnceLock<Volume> = OnceLock::new();
        DOSE.get_or_init(|| {
            volume_of(
                [80, 80, 40],
                [3.0; 3],
                Acquisition::AxialUp,
                v(0.0, 0.0, 62.5),
                seed_cone,
            )
        })
    }

    /// The seed's dose cone at a patient point, in Gy.
    pub(crate) fn seed_cone(p: Vec3) -> f32 {
        (66.0 - 0.5 * (p - v(0.0, 0.0, 64.0)).norm()).max(0.0) as f32
    }

    /// The seed's dose drawn in « Isosurfaces » at `opacity`: the levels `percent` of the 60 Gy
    /// reference, in the colours of the 2D isodoses; the wash's table and window (10–110 %) for
    /// the rest, unused by that render.
    pub(crate) fn dose_shells(percent: &[f64], opacity: f64) -> OverlayParams {
        OverlayParams {
            render: OverlayRender::Isosurfaces,
            lut: Colormap::Rainbow.lut_rgba(),
            lower: 6.0,
            upper: 66.0,
            threshold: 6.0,
            opacity,
            density: OVERLAY_DENSITY,
            levels: percent
                .iter()
                .map(|&p| IsoLevel {
                    value: 60.0 * p / 100.0,
                    rgb: isodose_color(p),
                })
                .collect(),
        }
    }

    /// « Os » with the CT transparent (opacity × 0: the CT composites nothing), which leaves the
    /// surfaces' and the shells' analytic colours.
    pub(crate) fn transparent(volume: &Volume) -> RenderParams {
        let bone = preset("bone").unwrap();
        RenderParams {
            lut: bake_lut(&bone.tf, 0.0, LUT_SIZE),
            ..RenderParams::for_preset(&bone, volume, 0.5)
        }
    }

    /// The crossings (step 4 ter: objects and shells) composited along the ray under the
    /// continuous pixel position `point`, in order: their patient points and what they lie on.
    pub(crate) fn crossings_under(
        volume: &Volume,
        scene: &Scene,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
        point: (f64, f64),
    ) -> Vec<(Vec3, Hit)> {
        let boxes = SceneBoxes::new(volume, scene, params);
        let ray = camera.ray(point.0, point.1, fsize(size));
        let j = jitter(params, point.0.floor() as u32, point.1.floor() as u32);
        trace(volume, &boxes.volume, boxes.layers(), params, ray, j)
            .crossed
            .into_iter()
            .map(|(t, hit)| (ray.origin + ray.direction.scale(t), hit))
            .collect()
    }

    #[test]
    fn no_overlay_keeps_the_ct_image() {
        let ct = sphere_volume(
            [41, 41, 21],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            12.0,
            1000.0,
        );
        // 4 mm voxels over the CT: a hot sphere beside the bone, or nothing above the window.
        let hot_pet = pet_sphere(
            [13; 3],
            [4.0; 3],
            BONE,
            BONE + v(6.0, 4.0, 0.0),
            8.0,
            4.0,
            1.0,
        );
        let cold_pet = pet_sphere([13; 3], [4.0; 3], BONE, BONE, 8.0, 0.0, -1.0);
        let size = (48, 48);
        let mut cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        cam.rotate(17.0, -11.0, fsize(size));
        let points = [(24.3, 23.8), (30.5, 18.2), (12.0, 40.0), (20.0, 26.0)];
        for id in ["bone", "skin", "mip", "minip"] {
            let params = params(id, &ct, 0.5);
            let image = raycast(&ct, &cam, &params, size);
            let picks: Vec<_> = points
                .iter()
                .map(|&q| pick(&ct, &cam, &params, size, q))
                .collect();
            assert!(picks.iter().any(Option::is_some), "{id}");
            assert_eq!(raycast_fused(&ct, None, &cam, &params, size), image, "{id}");
            for render in [OverlayRender::Mip, OverlayRender::Volume] {
                let invisible = OverlayParams {
                    opacity: 0.0,
                    ..hot(render)
                };
                let cold = hot(render);
                for (name, pet, p) in [
                    ("opacity 0", &hot_pet, &invisible),
                    ("≤ lower", &cold_pet, &cold),
                ] {
                    let overlay = Overlay {
                        volume: pet,
                        params: p,
                    };
                    let fused = raycast_fused(&ct, Some(&overlay), &cam, &params, size);
                    assert!(fused == image, "{id} {render:?} {name}");
                    let fused_picks: Vec<_> = points
                        .iter()
                        .map(|&q| pick_fused(&ct, Some(&overlay), &cam, &params, size, q))
                        .collect();
                    assert_eq!(fused_picks, picks, "{id} {render:?} {name}");
                }
            }
            // The hot PET does show: the equalities above are not vacuous.
            let shown = hot(OverlayRender::Mip);
            let overlay = Overlay {
                volume: &hot_pet,
                params: &shown,
            };
            assert!(
                raycast_fused(&ct, Some(&overlay), &cam, &params, size) != image,
                "{id}"
            );
        }
    }

    #[test]
    fn overlay_color_follows_blend() {
        for colormap in [Colormap::HotIron, Colormap::Rainbow] {
            for (lower, upper) in [(0.0, 5.0), (1000.0, 21000.0)] {
                let p = OverlayParams {
                    lut: colormap.lut_rgba(),
                    lower,
                    upper,
                    ..hot(OverlayRender::Mip)
                };
                for k in -4..=44 {
                    let v = (lower + (upper - lower) * f64::from(k) / 40.0) as f32;
                    let reference = blend([0, 0, 0], v, &p.lut, lower, upper, 1.0);
                    match p.color(v) {
                        Some(c) => {
                            assert!(f64::from(v) > lower, "{v}");
                            assert_eq!(c[3], 1.0);
                            let bytes = c.map(|x| (x * 255.0).round() as u8);
                            assert_eq!(rgb(bytes), reference, "{colormap:?} {v}");
                        }
                        None => {
                            assert!(f64::from(v) <= lower, "{v}");
                            let base = [9, 8, 7];
                            assert_eq!(blend(base, v, &p.lut, lower, upper, 0.5), base);
                        }
                    }
                }
            }
        }
        let p = hot(OverlayRender::Mip);
        assert_eq!(p.color(f32::NAN), None);
        assert_eq!(p.color(0.0), None);
        assert_eq!(p.color(-3.0), None);
        // Entry round(0.8 × 255) = 204 of hot iron is (255, 153, 51); entry 51 is (102, 0, 0).
        assert_eq!(p.color(4.0), Some([1.0, 0.6, 0.2, 1.0]));
        assert_eq!(p.color(1.0), Some([0.4, 0.0, 0.0, 1.0]));
        assert_eq!(p.color(1e9), p.color(5.0));
        assert_eq!(p.color(f32::INFINITY), p.color(5.0));
        // Without a whole table, nothing (as `blend`).
        let short = OverlayParams {
            lut: vec![255; 16],
            ..hot(OverlayRender::Mip)
        };
        assert_eq!(short.color(4.0), None);
        assert_eq!(short.alpha_per_mm(4.0), 0.0);
    }

    #[test]
    fn mip_overlay_blends_like_the_2d_fusion() {
        // Water, transparent (black) in « Os », under a PET of 4 mm voxels: SUV 1, a sphere of 4.
        let ct = volume_of(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| 0.0,
        );
        let pet = pet_sphere([17; 3], [4.0; 3], BONE, BONE, 12.0, 4.0, 1.0);
        let size = (96, 96);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        let bone = params("bone", &ct, 0.5);
        let p = hot(OverlayRender::Mip);
        let overlay = Overlay {
            volume: &pet,
            params: &p,
        };
        let lut = Colormap::HotIron.lut_rgba();
        assert_eq!(at(&ct, &cam, &bone, size, BONE), BLACK);
        let focus = fused_at(&ct, Some(&overlay), &cam, &bone, size, BONE);
        assert!(close(focus, [128, 77, 26, 255], 1), "{focus:?}");
        let reference = opaque(blend([0, 0, 0], 4.0, &lut, 0.0, 5.0, 0.5));
        assert!(close(focus, reference, 1), "{focus:?} {reference:?}");
        let body = BONE + v(20.0, 0.0, 0.0);
        let body = fused_at(&ct, Some(&overlay), &cam, &bone, size, body);
        assert!(close(body, [51, 0, 0, 255], 1), "{body:?}");
    }

    #[test]
    fn mip_overlay_ignores_ct_opacity() {
        // Seen from the front (−y), a bone sphere in front of a hot PET sphere.
        let (front, behind) = (BONE - v(0.0, 15.0, 0.0), BONE + v(0.0, 12.0, 0.0));
        let ct = volume_of(
            [41, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            sphere(front, 10.0, 1000.0),
        );
        let pet = pet_sphere([11, 17, 11], [4.0; 3], BONE, behind, 8.0, 4.0, 0.0);
        let size = (96, 96);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        let bone = params("bone", &ct, 0.5);
        let ct_alone = at(&ct, &cam, &bone, size, BONE);
        assert!(bright(ct_alone), "{ct_alone:?}");
        let lut = Colormap::HotIron.lut_rgba();
        let mip = hot(OverlayRender::Mip);
        let overlay = Overlay {
            volume: &pet,
            params: &mip,
        };
        let fused = fused_at(&ct, Some(&overlay), &cam, &bone, size, BONE);
        let reference = opaque(blend(rgb(ct_alone), 4.0, &lut, 0.0, 5.0, 0.5));
        assert!(close(fused, reference, 1), "{fused:?} {reference:?}");
        assert!(!close(fused, ct_alone, 8), "{fused:?} {ct_alone:?}");
        // « Volume »: the bone hides the focus.
        let volume = hot(OverlayRender::Volume);
        let overlay = Overlay {
            volume: &pet,
            params: &volume,
        };
        let hidden = fused_at(&ct, Some(&overlay), &cam, &bone, size, BONE);
        assert!(close(hidden, ct_alone, 1), "{hidden:?} {ct_alone:?}");
    }

    #[test]
    fn volume_overlay_shows_through_transparent_ct() {
        let behind = BONE + v(0.0, 12.0, 0.0);
        let ct = volume_of(
            [41, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| 0.0,
        );
        let pet = pet_sphere([11, 17, 11], [4.0; 3], BONE, behind, 8.0, 4.0, 0.0);
        let size = (96, 96);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        let bone = params("bone", &ct, 0.5);
        assert_eq!(at(&ct, &cam, &bone, size, behind), BLACK);
        let shown = |density: f32, opacity: f64| {
            let p = OverlayParams {
                density,
                opacity,
                ..hot(OverlayRender::Volume)
            };
            let overlay = Overlay {
                volume: &pet,
                params: &p,
            };
            fused_at(&ct, Some(&overlay), &cam, &bone, size, behind)
        };
        assert_eq!(shown(0.5, 0.0), BLACK);
        assert_eq!(shown(0.0, 1.0), BLACK);
        let shades: Vec<[u8; 4]> = [(0.5, 0.25), (0.5, 0.5), (0.5, 1.0), (4.0, 1.0)]
            .iter()
            .map(|&(d, o)| shown(d, o))
            .collect();
        assert!(shades.windows(2).all(|w| w[0][0] < w[1][0]), "{shades:?}");
        // Coloured as hot iron above the threshold (t ≥ 0.5: red first, then green, blue).
        for c in &shades {
            assert!(c[0] > 100 && c[1] < c[0] && c[2] <= c[1], "{shades:?}");
        }
    }

    #[test]
    fn overlay_has_its_own_geometry() {
        let centre = v(10.0, -20.0, 70.0);
        let ct = volume_of(
            [81, 81, 41],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            centre,
            |_| 0.0,
        );
        // 4 mm voxels, slices going down (−z normal), the grid ½ voxel off the sphere's centre on
        // every axis (6, −10 and 14 mm from the grid's centre voxel).
        let pet = volume_of(
            [15; 3],
            [4.0; 3],
            Acquisition::AxialDown,
            centre + v(6.0, -10.0, 14.0),
            ball(centre, 12.0, 4.0, 0.0),
        );
        assert!(pet.normal.z < -0.99);
        let p = OverlayParams {
            opacity: 1.0,
            ..hot(OverlayRender::Mip)
        };
        let overlay = Overlay {
            volume: &pet,
            params: &p,
        };
        let bone = params("bone", &ct, 0.5);
        let size = (128, 128);
        for view in [View::Anterior, View::Left] {
            let mut cam = Camera3D::view(view, &ct, fsize(size));
            cam.scale = 2.0;
            let (cx, cy) = pixel_of(&cam, centre, size);
            let (cx, cy) = (i64::from(cx), i64::from(cy));
            let lit = |x: i64, y: i64| {
                let (x, y) = (x as u32, y as u32);
                raycast_pixel_fused(&ct, Some(&overlay), &cam, &bone, size, x, y)[0] > 40
            };
            assert!(lit(cx, cy), "{view:?}");
            let run = |dx: i64, dy: i64| {
                (1..64)
                    .take_while(|&k| lit(cx + k * dx, cy + k * dy))
                    .count() as i64
            };
            let (right, left, down, up) = (run(1, 0), run(-1, 0), run(0, 1), run(0, -1));
            let runs = format!("{view:?}: → {right} ← {left} ↓ {down} ↑ {up}");
            // Centred on the sphere's projection (± 1 px) ...
            assert!(
                (right - left).abs() <= 2 && (down - up).abs() <= 2,
                "{runs}"
            );
            // ... round, and as large as a 12 mm sphere at 2 px/mm (plus the trilinear edge).
            let (horizontal, vertical) = (
                (right + left + 1) as f64 / 2.0,
                (down + up + 1) as f64 / 2.0,
            );
            assert!((horizontal - vertical).abs() <= 1.0, "{runs}");
            assert!((24.0..=34.0).contains(&horizontal), "{runs}");
        }
    }

    #[test]
    fn overlay_is_not_sampled_outside_its_voxels() {
        let ct = volume_of(
            [61, 61, 61],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            v(0.0, 0.0, 60.0),
            |_| 0.0,
        );
        // z ∈ [40, 80] (centres 42 … 78), x and y ∈ [−18, 18]; the last slice (z = 78) is hot.
        let pet = volume_of(
            [9, 9, 10],
            [4.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 60.0),
            |p| if p.z > 76.0 { 4.0 } else { 0.0 },
        );
        let size = (96, 96);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        let bone = params("bone", &ct, 0.5);
        for render in [OverlayRender::Mip, OverlayRender::Volume] {
            let p = OverlayParams {
                opacity: 1.0,
                ..hot(render)
            };
            let overlay = Overlay {
                volume: &pet,
                params: &p,
            };
            let image = raycast_fused(&ct, Some(&overlay), &cam, &bone, size);
            let mut lit_at_78 = false;
            for (i, c) in image.as_chunks::<4>().0.iter().enumerate() {
                if rgb(*c) == [0, 0, 0] {
                    continue;
                }
                let (x, y) = ((i % 96) as f64 + 0.5, (i / 96) as f64 + 0.5);
                let o = cam.ray(x, y, fsize(size)).origin;
                assert!(
                    o.z <= 82.0 && o.x.abs() <= 20.0,
                    "{render:?}: {c:?} at x = {}, z = {}",
                    o.x,
                    o.z
                );
                lit_at_78 |= (o.z - 78.0).abs() < 1.0;
            }
            assert!(lit_at_78, "{render:?}");
        }
    }

    /// Colour and pick distance of each pixel, with and without a stop; the samples of each.
    type BothWays = ([Vec<([u8; 4], Option<f64>)>; 2], [usize; 2]);

    /// Every pixel of a `size` image traced with and without the stop at the overlay's exit
    /// (`trace_until`): their colours and picks, and the samples each took in all.
    fn traced_both_ways(
        volume: &Volume,
        overlay: &Overlay,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
    ) -> BothWays {
        let vbox = VolumeBox::new(volume, &params.crop);
        let obox = OverlayBox::new(overlay);
        let mut traces = [Vec::new(), Vec::new()];
        let mut samples = [0, 0];
        for y in 0..size.1 {
            for x in 0..size.0 {
                let ray = camera.ray(f64::from(x) + 0.5, f64::from(y) + 0.5, fsize(size));
                let j = jitter(params, x, y);
                let stopped = trace_until::<true>(volume, &vbox, Some(&obox), params, ray, j);
                let walked = trace_until::<false>(volume, &vbox, Some(&obox), params, ray, j);
                for (k, t) in [stopped, walked].into_iter().enumerate() {
                    traces[k].push((t.rgba, t.hit));
                    samples[k] += t.samples;
                }
            }
        }
        (traces, samples)
    }

    #[test]
    fn mip_overlay_stops_past_its_footprint() {
        // A CT longer than the PET, opaque from its first millimetres in « Os » and « Peau »
        // (1000 HU everywhere), and a PET over part of it, one end beyond the CT's box: once the
        // CT is opaque, a « MIP » ray stops where it leaves the PET's footprint for good (at
        // once when it never meets it), and neither the image nor the pick changes.
        let ct = volume_of(
            [41, 41, 61],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            v(0.0, 0.0, 60.0),
            |_| 1000.0,
        );
        // z ∈ [−4, 76] (it starts below the CT's z = −1), x ∈ [−13, 23], y ∈ [−21, 15]. The
        // value grows along y and z: a ray's maximum lies on the far side of the PET, at its
        // exit; a hot ball in the middle.
        let pet = volume_of(
            [9, 9, 20],
            [4.0; 3],
            Acquisition::AxialUp,
            v(5.0, -3.0, 36.0),
            |p| {
                let ramp = 1.0 + 0.05 * (p.y + 25.0) + 0.01 * p.z;
                ball(v(5.0, -3.0, 30.0), 9.0, 4.5, ramp as f32)(p)
            },
        );
        let size = (40, 40);
        let mut checked = 0;
        // Samples of the « MIP » rays, with and without the stop.
        let (mut mip_fewer, mut mip_all) = (0, 0);
        for id in ["bone", "skin"] {
            for render in [OverlayRender::Mip, OverlayRender::Volume] {
                for (name, rotation) in [
                    ("A", (0.0, 0.0)),
                    ("turned", (17.0, -11.0)),
                    ("side", (95.0, 30.0)),
                    ("above", (0.0, 90.0)),
                ] {
                    let p = OverlayParams {
                        opacity: 1.0,
                        ..hot(render)
                    };
                    let overlay = Overlay {
                        volume: &pet,
                        params: &p,
                    };
                    let mut cam = Camera3D::view(View::Anterior, &ct, fsize(size));
                    cam.rotate(rotation.0, rotation.1, fsize(size));
                    let params = params(id, &ct, 0.5);
                    let ([stopped, walked], [fewer, all]) =
                        traced_both_ways(&ct, &overlay, &cam, &params, size);
                    let label = format!("{id} {render:?} {name}");
                    assert!(stopped == walked, "{label}");
                    match render {
                        // The CT turns opaque within a few millimetres: the rest of each ray was
                        // the PET's alone, and beyond the PET nothing remains to sample.
                        OverlayRender::Mip => {
                            assert!(fewer < all, "{label}: {fewer} / {all}");
                            (mip_fewer, mip_all) = (mip_fewer + fewer, mip_all + all);
                        }
                        // « Volume »: the ray already stopped with the CT.
                        OverlayRender::Volume => assert_eq!(fewer, all, "{label}"),
                        OverlayRender::Isosurfaces => unreachable!(),
                    }
                    // Not vacuous: the PET shows and its maximum is picked on some pixels.
                    if render == OverlayRender::Mip {
                        assert!(
                            stopped.iter().any(|(c, _)| c[1] > 20 && c[0] > c[2]),
                            "{label}"
                        );
                        assert!(stopped.iter().any(|(_, hit)| hit.is_some()), "{label}");
                    }
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 16);
        // The PET covers part of the CT's box only: under three fifths of the samples are left
        // (167 781 of 286 286), most saved on the rays that never meet it.
        assert!(mip_fewer * 10 < mip_all * 7, "{mip_fewer} / {mip_all}");
    }

    #[test]
    fn overlay_exit_is_past_every_inside_sample() {
        // The exit of `OverlayBox::exit` against the footprint test of `sample`, on rays along
        // an axis (some indices constant), oblique, starting inside, missing it, and NaN.
        let pet = volume_of(
            [5, 4, 3],
            [2.0, 3.0, 4.0],
            Acquisition::AxialUp,
            v(1.0, 2.0, 3.0),
            |_| 1.0,
        );
        let p = hot(OverlayRender::Mip);
        let overlay = Overlay {
            volume: &pet,
            params: &p,
        };
        let o = OverlayBox::new(&overlay);
        // Origin, direction, and whether the ray meets the footprint.
        let rays = [
            (v(-20.0, 2.0, 3.0), v(1.0, 0.0, 0.0), true),
            (v(30.0, 2.0, 3.0), v(-1.0, 0.0, 0.0), true),
            (v(1.0, 2.0, 3.0), v(0.0, 0.0, 1.0), true),
            (v(-20.0, -15.0, -9.0), v(1.0, 0.9, 0.7), true),
            // Along y, beside it (x = −20, the footprint x ∈ [−4, 6]).
            (v(-20.0, 2.0, 3.0), v(0.0, 1.0, 0.0), false),
            // Along x on the footprint's face (y index exactly −0.5): inside.
            (v(-20.0, 2.0 - 6.0, 3.0), v(1.0, 0.0, 0.0), true),
            // Along x, above it.
            (v(-20.0, 40.0, 3.0), v(1.0, 0.0, 0.0), false),
            // Every index moving, the footprint passed above (z = 30, slowly going up): the
            // slabs do not overlap.
            (v(-20.0, -15.0, 30.0), v(1.0, 0.9, 0.05), false),
            // Every index moving, through a corner region.
            (v(-20.0, -15.0, 8.0), v(1.0, 0.9, -0.05), true),
        ];
        for (origin, direction, meets) in rays {
            let ray = Ray {
                origin,
                direction: direction.scale(1.0 / direction.norm()),
                near: f64::NEG_INFINITY,
            };
            let lane = o.lane(ray);
            let exit = o.exit(lane);
            let (w0, dw) = lane;
            // The last sample within the footprint, every ⅛ mm from −50 to 50 mm.
            let last = (-400..400).map(|k| f64::from(k) * 0.125).rfind(|&t| {
                o.sample(std::array::from_fn(|i| w0[i] + dw[i] * t))
                    .is_some()
            });
            let label = format!("{origin:?} {direction:?}: exit {exit}, last {last:?}");
            assert_eq!(last.is_some(), meets, "{label}");
            match last {
                // No sample inside past the exit (the inside ones are contiguous), and the
                // exit is the footprint's (within one sample), not an early guess.
                Some(last) => assert!(exit >= last && exit < last + 0.125, "{label}"),
                None => assert_eq!(exit, f64::NEG_INFINITY, "{label}"),
            }
        }
        // A NaN origin: never inside, and a NaN index along a moving axis gives no bound.
        let nan = o.exit(([f64::NAN, 0.0, 0.0], [0.0, 0.1, 0.0]));
        assert_eq!(nan, f64::NEG_INFINITY);
        let unknown = o.exit(([f64::NAN, 0.0, 0.0], [0.1, 0.0, 0.0]));
        assert_eq!(unknown, f64::INFINITY);
    }

    #[test]
    fn ct_mip_with_each_overlay_render() {
        let lut = Colormap::HotIron.lut_rgba();
        let pet = pet_sphere([17; 3], [4.0; 3], BONE, BONE, 12.0, 4.0, 0.0);
        let size = (96, 96);
        // CT in MIP (water: grey 102) + PET in « MIP »: the maximum blended on the grey.
        let water = volume_of(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| 0.0,
        );
        let cam = Camera3D::view(View::Anterior, &water, fsize(size));
        let mip = params("mip", &water, 0.5);
        let grey = at(&water, &cam, &mip, size, BONE);
        assert_eq!(grey, [102, 102, 102, 255]);
        let p = hot(OverlayRender::Mip);
        let overlay = Overlay {
            volume: &pet,
            params: &p,
        };
        let blended = fused_at(&water, Some(&overlay), &cam, &mip, size, BONE);
        let reference = opaque(blend(rgb(grey), 4.0, &lut, 0.0, 5.0, 0.5));
        assert!(close(blended, reference, 1), "{blended:?} {reference:?}");
        // Where the PET is 0 (at the window's lower bound): the grey alone.
        let aside = BONE + v(25.0, 0.0, 0.0);
        assert_eq!(
            fused_at(&water, Some(&overlay), &cam, &mip, size, aside),
            grey
        );

        // CT in MinIP (−500 HU: grey 213) + PET in « Volume »: C + (1 − A) × grey, C and A
        // those of the PET composited alone (on the same CT, transparent in « Os »).
        let lung = volume_of(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| -500.0,
        );
        let minip = params("minip", &lung, 0.5);
        let grey = at(&lung, &cam, &minip, size, BONE);
        assert_eq!(grey, [213, 213, 213, 255]);
        let p = OverlayParams {
            opacity: 0.25,
            ..hot(OverlayRender::Volume)
        };
        let overlay = Overlay {
            volume: &pet,
            params: &p,
        };
        let alone = fused_at(
            &lung,
            Some(&overlay),
            &cam,
            &params("bone", &lung, 0.5),
            size,
            BONE,
        );
        // Every sample above the threshold (t ≥ 0.5) is fully red in hot iron: red = A.
        let a = f32::from(alone[0]) / 255.0;
        assert!((0.5..0.95).contains(&a), "{alone:?}");
        let expected: [u8; 4] = std::array::from_fn(|k| match k {
            3 => 255,
            _ => (f32::from(alone[k]) + (1.0 - a) * f32::from(grey[k])).round() as u8,
        });
        let fused = fused_at(&lung, Some(&overlay), &cam, &minip, size, BONE);
        assert!(
            close(fused, expected, 1),
            "{fused:?} {expected:?} {alone:?}"
        );
        assert_eq!(
            fused_at(&lung, Some(&overlay), &cam, &minip, size, aside),
            grey
        );

        // The overlay composited on its own stops at 0.98 as on a composite CT: a white PET
        // (above the window) over the MIP of air (grey 0) is the same as over a transparent CT,
        // not white.
        let air = volume_of(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| -1000.0,
        );
        let white = pet_sphere([17; 3], [4.0; 3], BONE, BONE, 12.0, 6.0, 0.0);
        let p = hot(OverlayRender::Volume);
        let overlay = Overlay {
            volume: &white,
            params: &p,
        };
        let over_mip = fused_at(
            &air,
            Some(&overlay),
            &cam,
            &params("mip", &air, 0.5),
            size,
            BONE,
        );
        let over_bone = fused_at(
            &air,
            Some(&overlay),
            &cam,
            &params("bone", &air, 0.5),
            size,
            BONE,
        );
        assert!(close(over_mip, over_bone, 1), "{over_mip:?} {over_bone:?}");
        assert!((249..=252).contains(&over_mip[0]), "{over_mip:?}");
    }

    #[test]
    fn threshold_above_upper_is_a_step() {
        let ramp = OverlayParams {
            opacity: 1.0,
            ..hot(OverlayRender::Volume)
        };
        // From the threshold (2.5) to the upper bound (5): 0 to density × opacity.
        assert_eq!(ramp.alpha_per_mm(2.5), 0.0);
        assert_eq!(ramp.alpha_per_mm(f32::NAN), 0.0);
        assert_eq!(ramp.alpha_per_mm(3.75), 0.25);
        assert_eq!(ramp.alpha_per_mm(5.0), 0.5);
        assert_eq!(ramp.alpha_per_mm(50.0), 0.5);
        let half = OverlayParams {
            opacity: 0.5,
            ..ramp.clone()
        };
        assert_eq!(half.alpha_per_mm(5.0), 0.25);
        let dense = OverlayParams {
            density: 4.0,
            ..ramp.clone()
        };
        assert_eq!(dense.alpha_per_mm(5.0), 1.0);
        // A threshold at or above the upper bound: a step from 0 to density × opacity.
        for threshold in [5.0, 6.0] {
            let step = OverlayParams {
                threshold,
                ..ramp.clone()
            };
            let at = threshold as f32;
            assert_eq!(step.alpha_per_mm(at - 0.5), 0.0, "{threshold}");
            assert_eq!(step.alpha_per_mm(at), 0.0, "{threshold}");
            assert_eq!(step.alpha_per_mm(at + 0.01), 0.5, "{threshold}");
            assert_eq!(step.alpha_per_mm(100.0), 0.5, "{threshold}");
        }
        // Nothing at or below the window's lower bound, whatever the threshold.
        let low = OverlayParams {
            threshold: -1.0,
            ..ramp.clone()
        };
        assert_eq!(low.alpha_per_mm(-0.5), 0.0);
        assert_eq!(low.alpha_per_mm(0.0), 0.0);
        assert!(low.alpha_per_mm(0.5) > 0.0);
    }

    #[test]
    fn volume_threshold_hides_colder_spheres() {
        let (cold, warm) = (BONE - v(15.0, 0.0, 0.0), BONE + v(15.0, 0.0, 0.0));
        let ct = volume_of(
            [61, 41, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| 0.0,
        );
        let (cold_ball, warm_ball) = (ball(cold, 8.0, 3.0, 0.0), ball(warm, 8.0, 4.5, 0.0));
        let pet = volume_of([17, 11, 11], [4.0; 3], Acquisition::AxialUp, BONE, |p| {
            (cold_ball(p) + warm_ball(p)).max(1.0)
        });
        let size = (96, 96);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        let bone = params("bone", &ct, 0.5);
        let render = |render: OverlayRender, threshold: f64, p: Vec3| {
            let params = OverlayParams {
                threshold,
                ..hot(render)
            };
            let overlay = Overlay {
                volume: &pet,
                params: &params,
            };
            fused_at(&ct, Some(&overlay), &cam, &bone, size, p)
        };
        // « Volume »: the spheres above the threshold only; the body (SUV 1) never.
        for (threshold, cold_shown, warm_shown) in
            [(2.5, true, true), (3.5, false, true), (4.6, false, false)]
        {
            let volume = OverlayRender::Volume;
            assert_eq!(render(volume, threshold, BONE), BLACK, "{threshold}");
            assert_eq!(
                render(volume, threshold, cold) != BLACK,
                cold_shown,
                "{threshold}"
            );
            assert_eq!(
                render(volume, threshold, warm) != BLACK,
                warm_shown,
                "{threshold}"
            );
        }
        // « MIP »: whatever the threshold, every value above the window's lower bound.
        for threshold in [2.5, 4.6] {
            for p in [BONE, cold, warm] {
                assert!(
                    render(OverlayRender::Mip, threshold, p)[0] > 0,
                    "{threshold} {p:?}"
                );
            }
        }
    }

    #[test]
    fn pick_fused_finds_the_hotspot() {
        // Bone A outside the PET's grid, bone B within it where the PET is at SUV 1, a focus of
        // SUV 4 in water.
        let (bone_a, bone_b) = (v(35.0, -40.0, 90.0), v(65.0, -40.0, 102.0));
        let focus = v(65.0, -25.0, 80.0);
        let ct = volume_of(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |p| {
                let near = |c: Vec3, r: f64| (p - c).norm() <= r;
                if near(bone_a, 6.0) || near(bone_b, 5.0) {
                    1000.0
                } else {
                    0.0
                }
            },
        );
        // x ∈ [48, 84], y ∈ [−60, 0], z ∈ [68, 112].
        let pet = pet_sphere(
            [9, 15, 11],
            [4.0; 3],
            v(66.0, -30.0, 90.0),
            focus,
            8.0,
            4.0,
            1.0,
        );
        let size = (128, 128);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        let bone = params("bone", &ct, 0.5);
        let ct_mip = params("mip", &ct, 0.5);
        let mip = hot(OverlayRender::Mip);
        let invisible = OverlayParams {
            opacity: 0.0,
            ..mip.clone()
        };
        let volume = OverlayParams {
            opacity: 1.0,
            ..hot(OverlayRender::Volume)
        };
        let picked = |p: &OverlayParams, ct_params: &RenderParams, at: Vec3| {
            let overlay = Overlay {
                volume: &pet,
                params: p,
            };
            pick_fused_at(&ct, Some(&overlay), &cam, ct_params, size, at)
        };
        // « MIP »: the first sample of the maximum above the threshold.
        assert_eq!(pick_at(&ct, &cam, &bone, size, focus), None);
        let hit = picked(&mip, &bone, focus).unwrap();
        assert!((hit - focus).norm() <= 8.0, "{hit:?}");
        assert_eq!(picked(&invisible, &bone, focus), None);
        // Below the threshold (bone B, SUV 1) and outside the PET (bone A): the CT's pick.
        for p in [bone_a, bone_b] {
            let ct_pick = pick_at(&ct, &cam, &bone, size, p);
            assert!(ct_pick.is_some(), "{p:?}");
            for params in [&mip, &volume] {
                assert_eq!(
                    picked(params, &bone, p),
                    ct_pick,
                    "{p:?} {:?}",
                    params.render
                );
            }
        }
        // « Volume »: where the common opacity reaches ½, in the front half of the focus.
        let hit = picked(&volume, &bone, focus).unwrap();
        let on_ray = (hit.x - focus.x).abs() < 1e-6 && (hit.z - focus.z).abs() < 1e-6;
        assert!(
            on_ray && hit.y > focus.y - 10.0 && hit.y < focus.y,
            "{hit:?}"
        );
        // « Volume » on a MIP CT: the overlay's own half opacity, else the CT's maximum.
        let over_mip = picked(&volume, &ct_mip, focus).unwrap();
        assert!((over_mip - hit).norm() <= 0.51, "{over_mip:?} {hit:?}");
        let ct_max = pick_at(&ct, &cam, &ct_mip, size, bone_b);
        assert!(ct_max.is_some());
        assert_eq!(picked(&volume, &ct_mip, bone_b), ct_max);
    }

    /// The analytic rows of the seed table (spec « Valeurs attendues du seed ») on the test
    /// phantom and the seed's PET grid (64 × 64 × 32 voxels of 4 mm, centres x, y in
    /// [−126, 126], z = 1 + 4k), values in SUV.
    #[test]
    fn seed_table_analytic_values() {
        let ct = phantom();
        let pet = volume_of(
            [64, 64, 32],
            [4.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 63.0),
            seed_suv,
        );
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, ct, fsize(size));
        let bone = params("bone", ct, 0.5);
        let (mip, volume) = (hot(OverlayRender::Mip), hot(OverlayRender::Volume));
        let (water, lesion, air) = (v(-50.0, 0.0, 40.0), v(40.0, 0.0, 64.0), v(120.0, 0.0, 64.0));
        let value = |p: &OverlayParams, at: Vec3| {
            let overlay = Overlay {
                volume: &pet,
                params: p,
            };
            fused_at(ct, Some(&overlay), &cam, &bone, size, at)
        };
        assert!(close(value(&mip, water), [51, 0, 0, 255], 1));
        assert!(close(value(&mip, lesion), [128, 77, 26, 255], 1));
        assert_eq!(value(&mip, air), BLACK);
        assert_eq!(value(&volume, air), BLACK);
        assert_eq!(value(&volume, water), BLACK);
        let bone_ct = at(ct, &cam, &bone, size, BONE);
        assert_eq!(value(&volume, BONE), bone_ct);
        let cold = OverlayParams {
            threshold: 4.5,
            ..volume.clone()
        };
        assert_eq!(value(&cold, lesion), BLACK);
    }

    /// FNV-1a (64 bits) of `bytes`: the digest of an image or of picked points.
    pub(crate) fn digest(bytes: impl IntoIterator<Item = u8>) -> u64 {
        bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    }

    /// The bits of picked points, in order (a zero byte for `None`).
    pub(crate) fn pick_bytes(picks: impl IntoIterator<Item = Option<Vec3>>) -> Vec<u8> {
        let mut bytes = Vec::new();
        for p in picks {
            match p {
                Some(p) => {
                    for c in [p.x, p.y, p.z] {
                        bytes.extend_from_slice(&c.to_bits().to_le_bytes());
                    }
                }
                None => bytes.push(0),
            }
        }
        bytes
    }

    /// The anterior view turned by hand (rows written out, no `sin` / `cos`): rays oblique to
    /// every axis of the box.
    pub(crate) fn oblique(volume: &Volume, size: (u32, u32)) -> Camera3D {
        let mut c = Camera3D::view(View::Anterior, volume, fsize(size));
        c.rotation = [v(0.6, 0.8, 0.0), v(-0.64, 0.48, 0.6), v(0.48, -0.36, 0.8)];
        c
    }

    /// A 5 × 5 grid of continuous pixel positions over the middle third of a `size` image.
    pub(crate) fn pick_grid(size: (u32, u32)) -> Vec<(f64, f64)> {
        let (w, h) = fsize(size);
        (0..5)
            .flat_map(|i| {
                (0..5).map(move |j| {
                    (
                        w * (0.35 + 0.075 * f64::from(i)) + 0.3,
                        h * (0.35 + 0.075 * f64::from(j)) - 0.3,
                    )
                })
            })
            .collect()
    }

    /// Step 1 quater (spec « vrt-rtplan » §4): images and picks of an orthographic camera
    /// (`eye: None`, `near = −∞`) byte for byte those drawn before the perspective camera — the
    /// digests were taken on the ray caster without it.
    #[test]
    fn orthographic_images_are_unchanged() {
        let ct = phantom();
        let pet = volume_of(
            [64, 64, 32],
            [4.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 63.0),
            seed_suv,
        );
        let size = (40, 40);
        let front = Camera3D::view(View::Anterior, ct, fsize(size));
        let side = Camera3D::view(View::Left, ct, fsize(size));
        let turned = oblique(ct, size);
        let bone = params("bone", ct, 0.5);
        let mut cropped = params("skin", ct, 0.7);
        cropped.crop.min[1] = 60.0;
        cropped.crop.max[2] = 100.0;
        cropped.jitter = false;
        let (mip, volume) = (hot(OverlayRender::Mip), hot(OverlayRender::Volume));
        let with = |p| Overlay {
            volume: &pet,
            params: p,
        };
        let images = [
            raycast(ct, &front, &bone, size),
            raycast(ct, &side, &params("mip", ct, 0.5), size),
            raycast(ct, &turned, &bone, size),
            raycast(ct, &turned, &cropped, size),
            raycast(ct, &turned, &params("minip", ct, 1.0), size),
            raycast_fused(ct, Some(&with(&mip)), &turned, &bone, size),
            raycast_fused(ct, Some(&with(&volume)), &turned, &bone, size),
        ];
        // Every image shows something.
        for (i, image) in images.iter().enumerate() {
            let lit = image
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|c| c[..3] != [0, 0, 0])
                .count();
            assert!(lit >= 20, "image {i}: {lit} pixels");
        }
        let grid = pick_grid(size);
        let picks = [
            grid.iter()
                .map(|&p| pick(ct, &front, &bone, size, p))
                .collect::<Vec<_>>(),
            grid.iter()
                .map(|&p| pick(ct, &turned, &bone, size, p))
                .collect(),
            grid.iter()
                .map(|&p| pick_fused(ct, Some(&with(&mip)), &turned, &bone, size, p))
                .collect(),
        ];
        for (i, p) in picks.iter().enumerate() {
            assert!(p.iter().flatten().count() >= 3, "picks {i}: {p:?}");
        }
        assert_eq!(
            images.map(digest),
            [
                0x00c4_355a_9693_9079,
                0xb4bb_6794_1981_8ea8,
                0x482b_2fa1_96b8_e06a,
                0x99d6_2043_b5c5_799d,
                0x8a35_b8aa_1c2b_928f,
                0x0fd0_8372_c2ac_a103,
                0x528d_e214_d0c5_878a,
            ]
        );
        assert_eq!(
            picks.map(|p| digest(pick_bytes(p))),
            [
                0x5290_7805_7cd3_f5fd,
                0xeab8_7cd7_db17_ff7e,
                0xa754_07aa_fa45_a542,
            ]
        );
    }

    /// `camera` in perspective, its eye `distance` mm in front of its target.
    pub(crate) fn from_afar(camera: &Camera3D, distance: f64) -> Camera3D {
        Camera3D {
            eye: Some(camera.target + camera.rotation[2].scale(distance)),
            ..*camera
        }
    }

    /// The largest difference of a channel between two images.
    pub(crate) fn worst(a: &[u8], b: &[u8]) -> u8 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn near_bound_is_inert_orthographic() {
        // The anterior view's rays start on the target's plane (y = −0.5), inside the box: the
        // bone sphere's front (y ≈ −45) lies at t < 0, which a near bound of −∞ keeps.
        let vol = phantom();
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, vol, fsize(size));
        let bone = params("bone", vol, 0.5);
        let scene = Scene {
            overlay: None,
            surfaces: None,
        };
        let boxes = SceneBoxes::new(vol, &scene, &bone);
        let (x, y, _) = cam.project(BONE, fsize(size));
        let ray = cam.ray(x, y, fsize(size));
        assert_eq!(ray.near, f64::NEG_INFINITY);
        let j = jitter(&bone, x.floor() as u32, y.floor() as u32);
        let traced = trace(vol, &boxes.volume, boxes.layers(), &bone, ray, j);
        let t = traced.hit.unwrap();
        assert!(t < -40.0, "{t}");
        assert!(bright(traced.rgba), "{:?}", traced.rgba);
        // The same ray sampled from its origin on (a bound of 0) would lose the sphere.
        let from_origin = Ray { near: 0.0, ..ray };
        let cut = trace(vol, &boxes.volume, boxes.layers(), &bone, from_origin, j);
        assert!(cut.hit.is_none_or(|t| t >= 0.0), "{:?}", cut.hit);
        assert!(!bright(cut.rgba), "{:?}", cut.rgba);
    }

    #[test]
    fn far_eye_matches_orthographic() {
        // An eye 10⁶ mm away: nearly parallel rays, sampled from the box's entry as the
        // orthographic ones. Along the axes of the box, every pixel within ± 1; oblique, a
        // ray off its orthographic twin by up to 0.04 mm across the box changes a few pixels
        // grazing sharp edges (2 mm slices), and none from 10⁹ mm.
        let ct = phantom();
        let size = (64, 64);
        let beyond = |a: &[u8], b: &[u8]| {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0)
                .filter(|(x, y)| x.iter().zip(y.iter()).any(|(p, q)| p.abs_diff(*q) > 1))
                .count()
        };
        for (camera, oblique_rays) in [
            (Camera3D::view(View::Anterior, ct, fsize(size)), false),
            (Camera3D::view(View::Left, ct, fsize(size)), false),
            (oblique(ct, size), true),
        ] {
            for id in ["bone", "mip", "minip"] {
                let p = params(id, ct, 0.5);
                let flat = raycast(ct, &camera, &p, size);
                let far = raycast(ct, &from_afar(&camera, 1e6), &p, size);
                let label = format!("{id}, {:?}", camera.rotation);
                if oblique_rays {
                    assert!(beyond(&flat, &far) <= 8, "{label}: {}", beyond(&flat, &far));
                    let farther = raycast(ct, &from_afar(&camera, 1e9), &p, size);
                    assert!(
                        worst(&flat, &farther) <= 1,
                        "{label}: {}",
                        worst(&flat, &farther)
                    );
                } else {
                    assert!(worst(&flat, &far) <= 1, "{label}: {}", worst(&flat, &far));
                }
            }
        }
    }

    #[test]
    fn perspective_magnifies_a_sphere() {
        // A ball of 1000 − 50 ρ HU (ρ mm from its centre) in MIP, through a window whose middle
        // (250 HU) is the sphere of radius r = 15 mm: its centre 970 mm from the eye, the image
        // plane at D = 1000 mm, 4 px/mm. Apparent radius r D / √(d² − r²) = 15.466 mm, 61.86 px
        // (orthographic: 60).
        let r = 15.0;
        let ball = volume_of([61; 3], [1.0; 3], Acquisition::AxialUp, BONE, |p| {
            (1000.0 - 50.0 * (p - BONE).norm()).max(0.0) as f32
        });
        let mut mip = params("mip", &ball, 0.25);
        mip.jitter = false;
        mip.voi = VoiWindow {
            center: 250.0,
            width: 50.0,
            function: VoiFunction::LinearExact,
        };
        // An odd image: the row and the column of pixel 80 run through the sphere's centre.
        let size = (161, 161);
        let mut flat = Camera3D::view(View::Anterior, &ball, fsize(size));
        flat.scale = 4.0;
        flat.target = BONE + v(0.0, 30.0, 0.0);
        let seen = from_afar(&flat, 1000.0);
        let expected = r * 1000.0 / (970.0f64 * 970.0 - r * r).sqrt() * 4.0;
        // Pixels from the centre along (dx, dy) to where the grey falls below its middle,
        // interpolated between the pixels around it.
        let radius = |camera: &Camera3D, (dx, dy): (i64, i64)| -> f64 {
            let grey = |k: i64| {
                let (x, y) = ((80 + k * dx) as u32, (80 + k * dy) as u32);
                f64::from(raycast_pixel(&ball, camera, &mip, size, x, y)[0])
            };
            let mut before = grey(0);
            assert_eq!(before, 255.0);
            for k in 1..80 {
                let now = grey(k);
                if now < 127.5 {
                    return (k - 1) as f64 + (before - 127.5) / (before - now);
                }
                before = now;
            }
            f64::NAN
        };
        for side in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let apparent = radius(&seen, side);
            assert!(
                (apparent - expected).abs() <= 0.5,
                "{side:?}: {apparent} ≠ {expected} ± 0.5"
            );
            let orthographic = radius(&flat, side);
            assert!(
                (orthographic - 60.0).abs() <= 0.5,
                "{side:?}: {orthographic}"
            );
        }
    }

    #[test]
    fn nothing_behind_the_eye() {
        // The eye at the centre of a water box (transparent in « Os »), a bone ball 30 mm in
        // front of it and another one 20 mm behind it: the image and the picks of the box
        // without the one behind, byte for byte.
        let (ahead, behind) = (v(0.0, 30.0, 0.0), v(0.0, -20.0, 0.0));
        let balls = |centres: &[Vec3]| {
            volume_of(
                [61; 3],
                [1.0; 3],
                Acquisition::AxialUp,
                v(0.0, 0.0, 0.0),
                |p| {
                    if centres.iter().any(|&c| (p - c).norm() <= 8.0) {
                        1000.0
                    } else {
                        0.0
                    }
                },
            )
        };
        let both = balls(&[ahead, behind]);
        let one = balls(&[ahead]);
        let size = (64, 64);
        let mut camera = Camera3D::view(View::Anterior, &both, fsize(size));
        camera.target = v(0.0, 50.0, 0.0);
        camera.scale = 2.0;
        let camera = from_afar(&camera, 50.0);
        assert_eq!(camera.eye, Some(v(0.0, 0.0, 0.0)));
        for id in ["bone", "mip"] {
            let p = params(id, &both, 0.5);
            let image = raycast(&both, &camera, &p, size);
            assert_eq!(image, raycast(&one, &camera, &p, size), "{id}");
            let grid = pick_grid(size);
            let picks: Vec<Option<Vec3>> = grid
                .iter()
                .map(|&q| pick(&both, &camera, &p, size, q))
                .collect();
            let alone: Vec<Option<Vec3>> = grid
                .iter()
                .map(|&q| pick(&one, &camera, &p, size, q))
                .collect();
            assert_eq!(picks, alone, "{id}");
        }
        // The ball ahead is drawn and picked on its front (y = 22).
        let bone = params("bone", &both, 0.5);
        let (x, y) = pixel_of(&camera, ahead, size);
        assert!(bright(raycast_pixel(&both, &camera, &bone, size, x, y)));
        let hit = pick(&both, &camera, &bone, size, (32.0, 32.0)).unwrap();
        assert!((hit - v(0.0, 22.0, 0.0)).norm() <= 1.5, "{hit:?}");
        // Sampled from the box's entry behind the eye instead, the same ray meets the ball
        // behind: what the near bound (0) keeps out.
        let scene = Scene {
            overlay: None,
            surfaces: None,
        };
        let boxes = SceneBoxes::new(&both, &scene, &bone);
        let ray = camera.ray(32.0, 32.0, fsize(size));
        assert_eq!(ray.near, 0.0);
        let unbounded = Ray {
            near: f64::NEG_INFINITY,
            ..ray
        };
        let j = jitter(&bone, 32, 32);
        let t = trace(&both, &boxes.volume, boxes.layers(), &bone, unbounded, j).hit;
        let p = ray.origin + ray.direction.scale(t.unwrap());
        assert!((p - behind).norm() <= 9.5 && p.y < 0.0, "{p:?}");
    }

    #[test]
    fn perspective_pick_hits_the_front() {
        // A bone sphere of 15 mm (voxels of 0.5 mm) in water, its centre 970 mm from the eye,
        // drawn as an opaque surface at 500 HU (samples every 0.1 mm): picked on its front face
        // along each ray from the eye, within the voxels' staircase and a step.
        let ball = sphere_volume([81; 3], [0.5; 3], Acquisition::AxialUp, BONE, 15.0, 1000.0);
        let size = (161, 161);
        let point = |hu: f32, opacity: f32| TfPoint {
            hu,
            rgb: [255; 3],
            opacity,
        };
        let surface = TransferFunction {
            points: vec![point(499.0, 0.0), point(501.0, 1.0)],
        };
        let bone = RenderParams {
            lut: bake_lut(&surface, 1.0, LUT_SIZE),
            ..params("bone", &ball, 0.1)
        };
        let mut camera = Camera3D::view(View::Anterior, &ball, fsize(size));
        camera.scale = 4.0;
        camera.target = BONE + v(0.0, 30.0, 0.0);
        let camera = from_afar(&camera, 1000.0);
        let eye = camera.eye.unwrap();
        // Where the ray from `eye` along `direction` enters the sphere (mm from the eye).
        let front_of = |eye: Vec3, direction: Vec3| {
            let m = (BONE - eye).dot(direction);
            let h2 = (BONE - eye).dot(BONE - eye) - m * m;
            m - (15.0 * 15.0 - h2).sqrt()
        };
        for offset in [
            v(0.0, 0.0, 0.0),
            v(4.0, 0.0, 0.0),
            v(-3.0, 0.0, 3.0),
            v(0.0, 0.0, -5.0),
            v(6.0, 0.0, 6.0),
        ] {
            let aim = BONE + offset;
            let (x, y, _) = camera.project(aim, fsize(size));
            let hit = pick(&ball, &camera, &bone, size, (x, y)).unwrap();
            // On the ray from the eye through `aim` ...
            let direction = (aim - eye).normalized();
            let along = (hit - eye).dot(direction);
            assert!(
                (hit - eye - direction.scale(along)).norm() < 1e-6,
                "{hit:?}"
            );
            // ... within 0.5 mm of where it enters the sphere.
            let front = front_of(eye, direction);
            assert!(
                (along - front).abs() <= 0.5,
                "{offset:?}: {along} ≠ {front}"
            );
        }
        // The seed's phantom from the source of its AP beam, (0, −1000, 64), 2.56 px/mm: the
        // pixel (387, 187) of the seed table is picked on the front of the 1000 HU sphere
        // along its ray, its voxels (1 × 1 × 2 mm) about 1 mm deeper there than the analytic
        // face: ≈ (49.1, −44.0, 89.6).
        let ct = phantom();
        let size = (512, 512);
        let mut camera = Camera3D::view(View::Anterior, ct, fsize(size));
        camera.target = v(0.0, 0.0, 64.0);
        camera.scale = 2.56;
        let camera = from_afar(&camera, 1000.0);
        let eye = camera.eye.unwrap();
        assert_eq!(eye, v(0.0, -1000.0, 64.0));
        let ray = camera.ray(387.5, 187.5, fsize(size));
        let hit = pick(ct, &camera, &params("bone", ct, 0.5), size, (387.5, 187.5)).unwrap();
        let along = (hit - eye).dot(ray.direction);
        let deeper = along - front_of(eye, ray.direction);
        assert!(
            (hit - eye - ray.direction.scale(along)).norm() < 1e-6,
            "{hit:?}"
        );
        assert!((0.0..=1.5).contains(&deeper), "{hit:?}: {deeper}");
        assert!((hit - v(49.1, -44.0, 89.6)).norm() <= 0.5, "{hit:?}");
    }

    /// Step 5 quater: the DRR's path length (mm of water) along the ray of the pixel of a `size`
    /// image showing `p`, as `raycast_pixel` traces it.
    fn drr_path_at(
        volume: &Volume,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
        p: Vec3,
    ) -> f32 {
        let boxes = SceneBoxes::new(volume, &Scene::default(), params);
        let (x, y) = pixel_of(camera, p, size);
        let ray = camera.ray(f64::from(x) + 0.5, f64::from(y) + 0.5, fsize(size));
        let j = jitter(params, x, y);
        trace(volume, &boxes.volume, boxes.layers(), params, ray, j).path_mm
    }

    /// Step 5 quater: the DRR's path length (mm of water) along the ray seen from `view` that runs
    /// exactly through `p` (the central pixel of an odd image centred on it).
    fn drr_path_through(volume: &Volume, view: View, params: &RenderParams, p: Vec3) -> f32 {
        let size = (33, 33);
        let mut camera = Camera3D::view(view, volume, fsize(size));
        camera.target = p;
        let boxes = SceneBoxes::new(volume, &Scene::default(), params);
        let ray = camera.ray(16.5, 16.5, fsize(size));
        let j = jitter(params, 16, 16);
        trace(volume, &boxes.volume, boxes.layers(), params, ray, j).path_mm
    }

    /// `params` of the DRR with the shift `s` of its weight.
    fn shifted_drr(params: &RenderParams, shift: f32) -> RenderParams {
        RenderParams {
            drr_shift: shift,
            ..params.clone()
        }
    }

    #[test]
    fn drr_of_a_slab() {
        // 100 mm along the anterior rays (y): the whole box, clamped at its faces; then within
        // 100 mm of air on each side, which counts for nothing.
        let half = |inside: f32| {
            move |p: Vec3| {
                if (p.y - BONE.y).abs() <= 50.0 {
                    inside
                } else {
                    -1000.0
                }
            }
        };
        for (name, dims, f) in [
            ("filling", 100, half(0.0)),
            ("in air", 300, half(0.0)),
            ("bone", 300, half(1000.0)),
        ] {
            let vol = volume_of([9, dims, 5], [1.0; 3], Acquisition::AxialUp, BONE, f);
            let w = if name == "bone" { 2.0 } else { 1.0 };
            for step in [0.3f32, 0.5, 1.0] {
                let drr = params("drr", &vol, step);
                let r = drr_path_through(&vol, View::Anterior, &drr, BONE);
                assert!((r - 100.0 * w).abs() <= step * w, "{name}, {step} mm: {r}");
                // A shift of +1000 HU: water no longer counts, bone as water — less the clamped
                // half of the 1 mm ramp from air to bone at each face (−1000 → 1000 HU between
                // two voxel centres: weight 0 up to its middle), 2 × ¼ mm.
                let bony = shifted_drr(&drr, 1000.0);
                let r = drr_path_through(&vol, View::Anterior, &bony, BONE);
                let expected = if name == "bone" { 99.5 } else { 0.0 };
                assert!(
                    (r - expected).abs() <= step,
                    "{name}, +1000, {step} mm: {r}"
                );
            }
        }
        // NaN samples are ignored (the voxels next to a NaN interpolate to NaN): half the slab
        // NaN leaves the other half, not black; a NaN volume draws black.
        let vol = volume_of([9, 100, 5], [1.0; 3], Acquisition::AxialUp, BONE, |p| {
            if p.y < BONE.y { f32::NAN } else { 0.0 }
        });
        let r = drr_path_through(&vol, View::Anterior, &params("drr", &vol, 0.5), BONE);
        assert!((48.0..=50.5).contains(&r), "{r}");
        let nan = volume_of([9, 9, 5], [1.0; 3], Acquisition::AxialUp, BONE, |_| {
            f32::NAN
        });
        let size = (32, 32);
        let cam = Camera3D::view(View::Anterior, &nan, fsize(size));
        assert_eq!(at(&nan, &cam, &params("drr", &nan, 0.5), size, BONE), BLACK);
    }

    /// The DRR rows of the seed table (« Valeurs attendues du seed ») on the test phantom.
    #[test]
    fn drr_on_the_phantom() {
        let vol = phantom();
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, vol, fsize(size));
        let drr = params("drr", vol, 0.5);
        assert_eq!(
            (drr.voi.center, drr.voi.width, drr.drr_shift),
            (200.0, 400.0, 0.0)
        );
        let grey = |c: [u8; 4]| {
            assert!(c[0] == c[1] && c[1] == c[2] && c[3] == 255, "{c:?}");
            c[0]
        };
        // (point, path length in mm, grey ± 2): water 220 mm + 0.3 × 60 of the 300 HU sphere;
        // 220; 195.96 of water at x = ±50 − 30 + 2 × 30 of the bone sphere; − 40 + 0.5 × 40 of the
        // −500 HU sphere; air.
        for (p, path, expected) in [
            (v(0.0, 0.0, 64.0), 238.0, 152),
            (v(0.0, 0.0, 110.0), 220.0, 141),
            (BONE, 225.96, 144),
            (v(-50.0, 0.0, 40.0), 175.96, 112),
            (v(120.0, 0.0, 64.0), 0.0, 0),
        ] {
            let g = grey(at(vol, &cam, &drr, size, p));
            assert!(g.abs_diff(expected) <= 2, "{p:?}: {g} ≠ {expected} ± 2");
            let r = drr_path_at(vol, &cam, &drr, size, p);
            assert!((f64::from(r) - path).abs() <= 1.5, "{p:?}: {r} mm ≠ {path}");
        }
        // Bone is light, air black: never inverted. (50, ·, 110): 195.96 mm of water.
        let water_beside = grey(at(vol, &cam, &drr, size, v(50.0, 0.0, 110.0)));
        assert!(grey(at(vol, &cam, &drr, size, BONE)) >= water_beside + 15);
        assert_eq!(
            at(vol, &cam, &drr, size, v(120.0, 0.0, 64.0)),
            [0, 0, 0, 255]
        );
        // A shift of +1000 HU (18, 30 and 0 mm): 12, 19, 0 ± 2, the window unmoved.
        let bony = shifted_drr(&drr, 1000.0);
        for (p, expected) in [(v(0.0, 0.0, 64.0), 12), (BONE, 19), (v(0.0, 0.0, 110.0), 0)] {
            let g = grey(at(vol, &cam, &bony, size, p));
            assert!(
                g.abs_diff(expected) <= 2,
                "+1000, {p:?}: {g} ≠ {expected} ± 2"
            );
        }
    }

    #[test]
    fn drr_does_not_depend_on_the_step() {
        let vol = phantom();
        let size = (64, 64);
        for (name, cam) in [
            ("anterior", Camera3D::view(View::Anterior, vol, fsize(size))),
            ("left", Camera3D::view(View::Left, vol, fsize(size))),
            ("head", Camera3D::view(View::Head, vol, fsize(size))),
            ("oblique", oblique(vol, size)),
        ] {
            let fine = raycast(vol, &cam, &params("drr", vol, 0.5), size);
            let coarse = raycast(vol, &cam, &params("drr", vol, 1.0), size);
            let lit = fine.as_chunks::<4>().0.iter().filter(|c| c[0] > 0).count();
            assert!(lit >= 100, "{name}: {lit} pixels");
            assert!(
                worst(&fine, &coarse) <= 1,
                "{name}: {}",
                worst(&fine, &coarse)
            );
        }
        // The table's pixel at twice the step (an interaction): 152 ± 1.
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, vol, fsize(size));
        let centre = v(0.0, 0.0, 64.0);
        let fine = at(vol, &cam, &params("drr", vol, 0.5), size, centre);
        let coarse = at(vol, &cam, &params("drr", vol, 1.0), size, centre);
        assert!(
            close(fine, coarse, 1) && close(coarse, [152, 152, 152, 255], 1),
            "{coarse:?}"
        );
    }

    #[test]
    fn drr_picks_the_maximum() {
        let size = (512, 512);
        // A peak of 1000 HU: picked at its top, as by the MIP.
        let peak = volume_of([41; 3], [1.0; 3], Acquisition::AxialUp, BONE, |p| {
            let d = p - BONE;
            1000.0 - d.dot(d) as f32
        });
        let cam = Camera3D::view(View::Anterior, &peak, fsize(size));
        let hit = pick_at(&peak, &cam, &params("drr", &peak, 0.5), size, BONE).unwrap();
        assert!((hit - BONE).norm() <= 0.5, "{hit:?}");
        // On the phantom: the first sample of the bone sphere's 1000 HU, within 2 mm of its front
        // face; the MIP's picks everywhere (the same samples, the same rule).
        let vol = phantom();
        let cam = Camera3D::view(View::Anterior, vol, fsize(size));
        let drr = params("drr", vol, 0.5);
        let hit = pick_at(vol, &cam, &drr, size, BONE).unwrap();
        let front = BONE - v(0.0, 15.0, 0.0);
        assert!(
            (hit - front).norm() <= 2.0 && (hit - BONE).norm() <= 15.0,
            "{hit:?}"
        );
        assert_eq!(pick(vol, &cam, &drr, size, (2.0, 2.0)), None);
        let small = (40, 40);
        for cam in [
            Camera3D::view(View::Anterior, vol, fsize(small)),
            oblique(vol, small),
        ] {
            let (drr, mip) = (params("drr", vol, 0.5), params("mip", vol, 0.5));
            let picks = |p: &RenderParams| -> Vec<Option<Vec3>> {
                pick_grid(small)
                    .iter()
                    .map(|&at| pick(vol, &cam, p, small, at))
                    .collect()
            };
            let of_drr = picks(&drr);
            assert!(of_drr.iter().flatten().count() >= 20, "{of_drr:?}");
            assert_eq!(of_drr, picks(&mip));
        }
    }

    /// Spec « vrt-rtplan », « Revue : points d'attention » 4: a CT of 800 slices reduced by
    /// `[2, 2, 2]` for the 3D (block means, `VolumeBuilder::reduced`, the viewer's builder) keeps
    /// its path lengths in mm, neither halved nor doubled.
    #[test]
    fn drr_of_a_reduced_volume_keeps_the_path_length() {
        // 32 × 32 × 800 voxels of 1 × 1 × 0.5 mm (400 mm along z): water within 14 mm of the
        // slices' axis and 150 mm of the middle slice, a 1000 HU ball of 6 mm at the middle, air.
        let centre = v(0.0, 0.0, 200.0);
        let (stack, frames) = series_of(
            [32, 32, 800],
            [1.0, 1.0, 0.5],
            Acquisition::AxialUp,
            centre,
            |p| {
                let d = p - centre;
                if d.dot(d) <= 36.0 {
                    1000.0
                } else if d.x * d.x + d.y * d.y <= 196.0 && d.z.abs() <= 150.0 {
                    0.0
                } else {
                    -1000.0
                }
            },
        );
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        let full = Volume::from_stack(&stack, &refs, 1 << 30).unwrap();
        let mut builder =
            crate::volume::VolumeBuilder::reduced(&stack, 1 << 30, [2, 2, 2]).unwrap();
        for (k, frame) in frames.iter().enumerate() {
            assert!(builder.insert(k, frame));
        }
        let reduced = builder.finish().unwrap();
        assert_eq!((reduced.cols, reduced.rows, reduced.slices), (16, 16, 400));
        assert_eq!(
            (
                reduced.col_spacing,
                reduced.row_spacing,
                reduced.slice_spacing
            ),
            (2.0, 2.0, 1.0)
        );
        // (view, point, path length in mm): along z, 300 mm of water + 12 of the ball at the
        // axis, 300 beside it; along y, the 28 mm chord + 12.
        for (view, p, path) in [
            (View::Feet, centre, 312.0),
            (View::Head, centre + v(8.0, 0.0, 0.0), 300.0),
            (View::Anterior, centre, 40.0),
        ] {
            for (name, vol) in [("full", &full), ("reduced", &reduced)] {
                for step in [0.5f32, 1.0] {
                    let r = drr_path_through(vol, view, &params("drr", vol, step), p);
                    assert!(
                        (f64::from(r) - path).abs() <= 2.0,
                        "{view:?} {name} {step} mm: {r} ≠ {path} ± 2"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "timing: cargo test -p oxideviewer-core --release raycast_256_cube_timing -- --ignored --nocapture"]
    fn raycast_256_cube_timing() {
        let vol = volume_of(
            [256; 3],
            [1.0; 3],
            Acquisition::AxialUp,
            v(-0.5, -0.5, 63.5),
            phantom_hu,
        );
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, &vol, fsize(size));
        for id in ["bone", "skin", "mip"] {
            let params = params(id, &vol, 0.5);
            let start = std::time::Instant::now();
            let image = raycast(&vol, &cam, &params, size);
            println!(
                "raycast 256³ (1 mm) → 512 × 512, « {id} », 0.5 mm steps: {:?}",
                start.elapsed()
            );
            assert_eq!(image.len(), 512 * 512 * 4);
        }
    }

    #[test]
    #[ignore = "timing: cargo test -p oxideviewer-core --release raycast_fused_256_timing -- --ignored --nocapture"]
    fn raycast_fused_256_timing() {
        let ct = volume_of(
            [256; 3],
            [1.0; 3],
            Acquisition::AxialUp,
            v(-0.5, -0.5, 63.5),
            phantom_hu,
        );
        // The seed's PET over the whole CT: 64³ voxels of 4 mm.
        let pet = volume_of(
            [64; 3],
            [4.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 63.5),
            seed_suv,
        );
        let size = (512, 512);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        for id in ["bone", "mip"] {
            let params = params(id, &ct, 0.5);
            for render in [None, Some(OverlayRender::Mip), Some(OverlayRender::Volume)] {
                let p = render.map(hot);
                let overlay = p.as_ref().map(|p| Overlay {
                    volume: &pet,
                    params: p,
                });
                let start = std::time::Instant::now();
                let image = raycast_fused(&ct, overlay.as_ref(), &cam, &params, size);
                println!(
                    "raycast_fused 256³ (1 mm) + PET 64³ (4 mm) → 512 × 512, « {id} », overlay \
                     {render:?}, 0.5 mm steps: {:?}",
                    start.elapsed()
                );
                assert_eq!(image.len(), 512 * 512 * 4);
            }
        }
    }
}
