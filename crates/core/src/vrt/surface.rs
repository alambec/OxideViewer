//! Surfaces of the 3D view (spec « vrt-rt-seg-dose » §1): the segments and closed RT structures
//! of the CT drawn as translucent lit surfaces inside the rays of the reference ray caster. Each
//! object is a coverage channel of a mask texture (`mask`), sampled on the texture's own grid
//! along the CT's rays: its surface is the iso-level of the trilinear coverage, as a marching
//! cubes would place it. Where an object's coverage crosses its iso-level between two samples,
//! the crossing is refined linearly, lit (Phong, light from the observer) and composited in depth
//! order with the CT and its functional overlay, with an opacity per traversal
//! (`raycast::raycast_scene`, `raycast::pick_scene`: steps « ter », which the shader mirrors).

use std::array;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use crate::geometry::Vec3;

use super::camera::Ray;
use super::mask::{MASK_CHANNELS, MaskGrid};
use super::overlay::Overlay;
use super::raycast::footprint_span;
use super::transfer::Shading;

/// Opacity of a surface per traversal (not per mm), set by the « Surfaces » slider.
pub const DEFAULT_SURFACE_OPACITY: f32 = 0.4;
/// Share of that opacity an `EXTERNAL` structure gets: a body must not veil everything.
pub const EXTERNAL_OPACITY_FACTOR: f32 = 0.25;
/// Lighting of the surfaces, always on (`Shading::default()`), whatever the CT's « Ombrage ».
pub const SURFACE_SHADING: Shading = Shading {
    ambient: 0.25,
    diffuse: 0.7,
    specular: 0.25,
    shininess: 24.0,
    enabled: true,
};
/// Iso-level of a binary object's coverage: halfway between a voxel inside and one outside.
pub const BINARY_ISO: f32 = 0.5;
/// Gradients (of a coverage, or of a dose in Gy) weaker than this (per mm) light the surface as if
/// it faced the observer.
const MIN_COVERAGE_GRADIENT: f64 = 1e-6;

/// One mask texture: its grid and its `RGBA8` texels, coverage `u8 / 255`, kept slice by slice
/// (channel `c` of texel `(i, j, k)` at `(j × cols + i) × 4 + c` of slice `k`; end to end, the
/// slices are the texture's memory order: columns, then rows, then slices). Each slice is shared
/// (`Arc`): a clone of the texture (the version a 3D cell holds) shares them all, and a write
/// copies only the slice it changes (`slice_mut`), never the whole texture.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskVolume {
    pub grid: MaskGrid,
    /// Slices of `cols × rows × 4` texels each — or none: every slice of one length.
    slices: Vec<Arc<[u8]>>,
}

impl MaskVolume {
    /// The texture of `grid` whose texels, in memory order, are `texels`, cut into slices of the
    /// grid's planes (texels that do not hold the grid: a texture that holds nothing, `sample`
    /// 0 everywhere).
    pub fn from_texels(grid: MaskGrid, texels: &[u8]) -> MaskVolume {
        let plane = grid.dims[0] * grid.dims[1] * MASK_CHANNELS;
        let slices = if plane > 0 && texels.len().is_multiple_of(plane) {
            texels.chunks_exact(plane).map(Arc::from).collect()
        } else {
            vec![Arc::from(texels)]
        };
        MaskVolume { grid, slices }
    }

    /// The texture of `grid` made of `slices` (slice `k` at `k`), shared as given; slices of
    /// unequal lengths: a texture that holds nothing.
    pub fn from_slices(grid: MaskGrid, slices: Vec<Arc<[u8]>>) -> MaskVolume {
        let even = slices.windows(2).all(|w| w[0].len() == w[1].len());
        MaskVolume {
            grid,
            slices: if even { slices } else { Vec::new() },
        }
    }

    /// The texels of slice `k`, contiguous (`cols × rows × 4`; empty past the last slice): what
    /// a `texSubImage3D` of that slice uploads.
    pub fn slice_texels(&self, k: usize) -> &[u8] {
        self.slices.get(k).map_or(&[], |s| &s[..])
    }

    /// The texels of the slices `slices` (within the texture), contiguous: borrowed for one
    /// slice, copied end to end for several.
    pub fn slab_texels(&self, slices: Range<usize>) -> Cow<'_, [u8]> {
        let end = slices.end.min(self.slices.len());
        match self.slices.get(slices.start..end) {
            Some([one]) => Cow::Borrowed(one),
            Some(many) => Cow::Owned(many.concat()),
            None => Cow::Borrowed(&[]),
        }
    }

    /// Every texel, in memory order (a copy).
    pub fn to_texels(&self) -> Vec<u8> {
        self.slices.concat()
    }

    /// The texels of slice `k` to write, copied first if another texture shares them (none
    /// past the last slice).
    pub fn slice_mut(&mut self, k: usize) -> Option<&mut [u8]> {
        self.slices.get_mut(k).map(Arc::make_mut)
    }

    /// Whether slice `k` is the very slice of `other` (shared, written by neither since).
    pub fn shares_slice(&self, other: &MaskVolume, k: usize) -> bool {
        match (self.slices.get(k), other.slices.get(k)) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Whether the slices hold exactly the texels of the grid (none empty).
    fn holds_grid(&self) -> bool {
        let [cols, rows, slices] = self.grid.dims;
        cols > 0
            && rows > 0
            && slices == self.slices.len()
            && cols
                .checked_mul(rows)
                .and_then(|n| n.checked_mul(MASK_CHANNELS))
                == self.slices.first().map(|s| s.len())
    }

    /// Step 3 ter: the four channels at continuous mask indices `at` (voxel centres at whole
    /// numbers, `MaskGrid::world_to_index`), trilinear and clamped to the outer centres (the rule
    /// of `Volume::sample_index`, that of a `LINEAR`, `CLAMP_TO_EDGE` texture), when every index
    /// lies within the footprint `[−0.5, n − 0.5]`; 0 outside it (never the border texel
    /// repeated), and 0 everywhere when `texels` does not hold the grid.
    pub fn sample(&self, at: [f64; 3]) -> [f32; 4] {
        self.coverage(at).map(|c| c as f32)
    }

    /// `sample` in `f64`: what the ray caster refines its crossings on.
    pub(super) fn coverage(&self, at: [f64; 3]) -> [f64; 4] {
        let dims = self.grid.dims;
        let inside = (0..3).all(|i| at[i] >= -0.5 && at[i] <= dims[i] as f64 - 0.5);
        if !inside || !self.holds_grid() {
            return [0.0; 4];
        }
        let axis = |x: f64, n: usize| {
            let x = x.clamp(0.0, (n - 1) as f64);
            let i = (x.floor() as usize).min(n.saturating_sub(2));
            let i1 = (i + 1).min(n - 1);
            (i, i1, x - i as f64)
        };
        let (c0, c1, fc) = axis(at[0], dims[0]);
        let (r0, r1, fr) = axis(at[1], dims[1]);
        let (k0, k1, fk) = axis(at[2], dims[2]);
        let texel = |c: usize, r: usize, k: usize| -> [f64; 4] {
            let (slice, first) = (&self.slices[k], (r * dims[0] + c) * MASK_CHANNELS);
            array::from_fn(|ch| f64::from(slice[first + ch]) / 255.0)
        };
        let lerp = |a: [f64; 4], b: [f64; 4], t: f64| -> [f64; 4] {
            array::from_fn(|ch| a[ch] + (b[ch] - a[ch]) * t)
        };
        let plane = |k: usize| {
            lerp(
                lerp(texel(c0, r0, k), texel(c1, r0, k), fc),
                lerp(texel(c0, r1, k), texel(c1, r1, k), fc),
                fr,
            )
        };
        lerp(plane(k0), plane(k1), fk)
    }

    /// Step 4 ter, shading: gradient of channel `channel` at `at`, per mm in patient space, by
    /// centred differences one mask voxel apart along each axis of the grid (each sample 0
    /// outside the footprint, as in `sample`), `Σ axis_i × d_i / (2 × spacing_i)`.
    pub(super) fn gradient(&self, at: [f64; 3], channel: usize) -> Vec3 {
        let mut gradient = Vec3::new(0.0, 0.0, 0.0);
        if channel >= MASK_CHANNELS {
            return gradient;
        }
        for i in 0..3 {
            let (mut ahead, mut behind) = (at, at);
            ahead[i] += 1.0;
            behind[i] -= 1.0;
            let d = self.coverage(ahead)[channel] - self.coverage(behind)[channel];
            gradient = gradient + self.grid.axes[i].scale(d / (2.0 * self.grid.spacing[i]));
        }
        gradient
    }
}

/// One surface of the 3D view: a coverage channel of a mask texture, its colour and opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceObject {
    /// Index of its texture in `Surfaces::masks`.
    pub texture: usize,
    /// 0–3: R, G, B, A.
    pub channel: usize,
    pub rgb: [u8; 3],
    /// Opacity per traversal, 0–1 (0: hidden, exactly as if absent).
    pub alpha: f32,
    /// Iso-level of its coverage: `BINARY_ISO`, or the threshold of a fractional layer
    /// (`mask::fraction_iso`); outside `]0, 1]` the surface is never crossed.
    pub iso: f32,
    /// Whether a double-click picks its entry (false for `EXTERNAL` structures).
    pub pickable: bool,
}

/// The surfaces of a 3D view: mask textures and the objects drawn from their channels.
#[derive(Debug, Clone, Copy)]
pub struct Surfaces<'a> {
    pub masks: &'a [MaskVolume],
    pub objects: &'a [SurfaceObject],
}

/// What the rays meet besides the CT: its functional overlay and its surfaces.
#[derive(Debug, Clone, Copy, Default)]
pub struct Scene<'a> {
    pub overlay: Option<Overlay<'a>>,
    pub surfaces: Option<Surfaces<'a>>,
}

/// What a picked point lies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hit {
    /// The CT (half opacity of a composite CT, extreme of a MIP / MinIP).
    Ct,
    /// The functional overlay (maximum of a « MIP », emission of a « Volume »).
    Overlay,
    /// Object `i` of `Surfaces::objects`.
    Surface(usize),
}

/// A picked point (patient mm) and what it lies on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScenePick {
    pub point: Vec3,
    pub hit: Hit,
}

/// A shown object, ready for the rays.
#[derive(Debug, Clone, Copy)]
struct Shown {
    /// Its index in `Surfaces::objects` (that of `Hit::Surface`).
    index: usize,
    /// Its texture in `SurfaceBox::masks`.
    texture: usize,
    channel: usize,
    rgb: [f32; 3],
    alpha: f32,
    iso: f64,
    pickable: bool,
}

/// Step 1 ter, once per image: the objects shown — opacity > 0, iso-level in `]0, 1]`, a channel
/// 0–3 of a texture whose texels hold its grid, of finite positive spacings — in their order, and
/// the textures holding them. The others are absent: exactly the scene without them.
pub(super) struct SurfaceBox<'a> {
    masks: Vec<&'a MaskVolume>,
    objects: Vec<Shown>,
}

impl<'a> SurfaceBox<'a> {
    /// `None` when no object is shown: every « ter » block is skipped.
    pub(super) fn new(surfaces: &Surfaces<'a>) -> Option<SurfaceBox<'a>> {
        let mut masks: Vec<&'a MaskVolume> = Vec::new();
        // Index in `masks` of each texture of `surfaces.masks` already taken.
        let mut taken: Vec<Option<usize>> = vec![None; surfaces.masks.len()];
        let mut objects = Vec::new();
        for (index, object) in surfaces.objects.iter().enumerate() {
            let Some(mask) = surfaces.masks.get(object.texture) else {
                continue;
            };
            let usable =
                mask.holds_grid() && mask.grid.spacing.iter().all(|s| s.is_finite() && *s > 0.0);
            let iso = f64::from(object.iso);
            if !(object.alpha > 0.0 && iso > 0.0 && iso <= 1.0)
                || object.channel >= MASK_CHANNELS
                || !usable
            {
                continue;
            }
            let texture = *taken[object.texture].get_or_insert_with(|| {
                masks.push(mask);
                masks.len() - 1
            });
            objects.push(Shown {
                index,
                texture,
                channel: object.channel,
                rgb: object.rgb.map(|c| f32::from(c) / 255.0),
                alpha: object.alpha.min(1.0),
                iso,
                pickable: object.pickable,
            });
        }
        (!objects.is_empty()).then_some(SurfaceBox { masks, objects })
    }

    /// Step 1 ter, per ray: each texture's continuous indices along `ray` (its lane) and the part
    /// of the ray within its footprint; `None` when the ray meets none of them (its « ter » blocks
    /// skipped). `step` is the distance between the ray's samples.
    pub(super) fn walk(&self, ray: Ray, step: f64) -> Option<SurfaceWalk<'_, 'a>> {
        let lanes: Vec<Option<Lane>> = self.masks.iter().map(|m| Lane::new(m, ray)).collect();
        if lanes.iter().all(Option::is_none) {
            return None;
        }
        Some(SurfaceWalk {
            surfaces: self,
            coverage: vec![[0.0; 4]; lanes.len()],
            lanes,
            previous: vec![0.0; self.objects.len()],
            started: false,
            t_previous: 0.0,
            step,
            toward: -ray.direction,
        })
    }
}

/// A mask texture's continuous indices along a ray: `origin + per_mm × t`, and the `t` between
/// which the ray may lie in its footprint (`footprint_span`).
#[derive(Debug, Clone, Copy)]
struct Lane {
    origin: [f64; 3],
    per_mm: [f64; 3],
    enter: f64,
    exit: f64,
}

impl Lane {
    /// `None` when the ray never meets the texture's footprint.
    fn new(mask: &MaskVolume, ray: Ray) -> Option<Lane> {
        let g = &mask.grid;
        let origin = array::from_fn(|i| (ray.origin - g.origin).dot(g.axes[i]) / g.spacing[i]);
        let per_mm = array::from_fn(|i| ray.direction.dot(g.axes[i]) / g.spacing[i]);
        let (enter, exit) = footprint_span((origin, per_mm), g.dims.map(|n| n as f64));
        (enter <= exit).then_some(Lane {
            origin,
            per_mm,
            enter,
            exit,
        })
    }

    fn at(&self, t: f64) -> [f64; 3] {
        array::from_fn(|i| self.origin[i] + self.per_mm[i] * t)
    }
}

/// A surface the ray crosses between two samples (step 4 ter), lit and ready to composite: an
/// object's (`SurfaceWalk::step`) or a shell of an « Isosurfaces » overlay (same refinement and
/// lighting, pushed after the objects, levels from the highest: the order of equal crossings).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Crossing {
    /// Refined distance along the ray (mm), between the two samples (`]t(k − 1), t(k)]` for an
    /// entry; an exit from a coverage exactly at the iso-level at `t(k − 1)` lies there).
    pub t: f64,
    /// Lit colour, 0–1.
    pub rgb: [f32; 3],
    /// Opacity per traversal.
    pub alpha: f32,
    /// What a pick stopping here lies on.
    pub hit: Hit,
    /// Whether a pick stops here whatever the opacity: the entry of a pickable object.
    pub picks: bool,
}

/// The surfaces along one ray: the coverage of each shown object at the previous sample.
pub(super) struct SurfaceWalk<'s, 'a> {
    surfaces: &'s SurfaceBox<'a>,
    lanes: Vec<Option<Lane>>,
    /// The four channels of each texture at the current sample.
    coverage: Vec<[f64; 4]>,
    /// Coverage of each shown object at the previous sample.
    previous: Vec<f64>,
    /// Whether a sample was taken (the first one has no predecessor).
    started: bool,
    t_previous: f64,
    step: f64,
    toward: Vec3,
}

impl SurfaceWalk<'_, '_> {
    /// The sample at `t`: step 3 ter (the four channels of each texture whose footprint holds
    /// it, 0 elsewhere; the coverage `m_o` of each shown object) and step 4 ter (the surfaces
    /// crossed since the previous sample, refined and lit, pushed to `crossings` in the order of
    /// the objects; the ray caster sorts them by depth with the dose's shells). The shader keeps
    /// no coverage per object: it first tests the four channels of each texture at once against
    /// the lowest and highest iso-level of their objects, and tests the objects one by one only
    /// on a channel where one may cross (an exact shortcut of this rule: a change of the rule
    /// changes it too).
    pub(super) fn step(&mut self, t: f64, crossings: &mut Vec<Crossing>) {
        let surfaces = self.surfaces;
        // Step 3 ter: a texture is read only within its footprint (`MaskVolume::coverage` tests
        // each index; the lane's span spares the samples that cannot be in it).
        for (texture, lane) in self.lanes.iter().enumerate() {
            self.coverage[texture] = match lane {
                Some(lane) if t >= lane.enter && t <= lane.exit => {
                    surfaces.masks[texture].coverage(lane.at(t))
                }
                _ => [0.0; 4],
            };
        }
        for (o, object) in surfaces.objects.iter().enumerate() {
            let now = self.coverage[object.texture][object.channel];
            let before = self.previous[o];
            self.previous[o] = now;
            // Step 4 ter, crossings: the object crosses its surface between samples k − 1 and k
            // when (m(k − 1) < iso) ≠ (m(k) < iso), and enters it when m(k − 1) < iso ≤ m(k);
            // the first sample of the ray (k = 0) has none before it: an object cut by the box
            // or the crop is open there, never closed by a flat face. Refined linearly:
            // t* = t(k − 1) + step × (iso − m(k − 1)) / (m(k) − m(k − 1)).
            let iso = object.iso;
            if !self.started || (before < iso) == (now < iso) {
                continue;
            }
            let t_star = self.t_previous + self.step * (iso - before) / (now - before);
            let rgb = self.light(object, t_star);
            crossings.push(Crossing {
                t: t_star,
                rgb,
                alpha: object.alpha,
                hit: Hit::Surface(object.index),
                picks: object.pickable && before < iso,
            });
        }
        self.started = true;
        self.t_previous = t;
    }

    /// Step 4 ter, shading: at p(t*), the gradient of the object's channel on its own grid
    /// (`MaskVolume::gradient`), lit by `light_crossing`.
    fn light(&self, object: &Shown, t: f64) -> [f32; 3] {
        match self.lanes[object.texture] {
            Some(lane) => {
                let mask = self.surfaces.masks[object.texture];
                let gradient = mask.gradient(lane.at(t), object.channel);
                light_crossing(object.rgb, gradient, self.toward)
            }
            None => SURFACE_SHADING.light(object.rgb, 1.0),
        }
    }
}

/// Step 4 ter, shading of a crossing of colour `rgb` (an object's or a shell's) where the field
/// it is the iso-level of has the gradient `gradient` (per mm, patient space): normal = −gradient
/// normalised, turned toward the observer; Phong of `SURFACE_SHADING` with light and half vector
/// toward the observer, the direction of the ray (`toward = −ray.direction`); a gradient weaker
/// than 10⁻⁶ per mm (or NaN): a normal toward the observer. Colour
/// `clamp(rgb × (0.25 + 0.7 n·l) + 0.25 (n·l)²⁴)`.
pub(super) fn light_crossing(rgb: [f32; 3], gradient: Vec3, toward: Vec3) -> [f32; 3] {
    let norm = gradient.norm();
    let n_l = if norm.is_nan() || norm < MIN_COVERAGE_GRADIENT {
        1.0
    } else {
        // The normal facing the observer: |n · toward|.
        gradient.dot(toward).abs() / norm
    };
    SURFACE_SHADING.light(rgb, n_l as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::slice;
    use std::sync::OnceLock;

    use crate::rtplan::beam_frame;
    use crate::rtstruct::testing::{axial_reference, phantom_rtstruct};
    use crate::rtstruct::{
        RoiGeometry, RtStructContext, StructureGeometry, decode_rtstruct, encode_rtstruct,
    };
    use crate::seg::Labelmap;
    use crate::volume::Volume;
    use crate::vrt::beams::tests::seed_plan;
    use crate::vrt::camera::BEV_MIN_HALF_MM;
    use crate::vrt::camera::{Camera3D, View};
    use crate::vrt::mask::{
        IndexBox, MASK_BUDGET_TEXELS, NativeGrid, RoiRaster, fraction_iso, layer_bounds,
        plan_masks, roi_bounds, seg_coverage_slice,
    };
    use crate::vrt::overlay::{OverlayParams, OverlayRender};
    use crate::vrt::raycast::tests::{
        Acquisition, BONE, close, crossings_under, digest, dose_shells, from_afar, hot, oblique,
        params, pet_sphere, phantom, pick_bytes, pick_grid, pixel_of, rgb, seed_dose, seed_suv,
        sphere, sphere_volume, transparent, v, volume_of, worst,
    };
    use crate::vrt::raycast::{
        RenderParams, pick_fused, pick_scene, raycast_fused, raycast_pixel_scene, raycast_scene,
    };

    /// Device pixels of the seed table's images.
    const SIZE: (u32, u32) = (512, 512);
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    /// The seed's closed structures, in the order of `seed_rois`.
    const CORPS: usize = 0;
    const GTV: usize = 1;
    const ANNEAU: usize = 2;
    const LACUNAIRE: usize = 3;

    fn fsize(size: (u32, u32)) -> (f64, f64) {
        (f64::from(size.0), f64::from(size.1))
    }

    /// The native grid of a CT volume (`mask::native_grid` of its stack).
    fn native_of(volume: &Volume) -> NativeGrid {
        NativeGrid {
            dims: [volume.cols, volume.rows, volume.slices],
            origin: volume.origin,
            axes: [volume.row_cosines, volume.col_cosines, volume.normal],
            spacing: [volume.col_spacing, volume.row_spacing, volume.slice_spacing],
        }
    }

    /// A texture of `grid` whose slices are filled by `fill(k, texels of slice k)`.
    fn texture(grid: MaskGrid, mut fill: impl FnMut(usize, &mut [u8])) -> MaskVolume {
        let slice = grid.dims[0] * grid.dims[1] * MASK_CHANNELS;
        let mut texels = vec![0u8; slice * grid.dims[2]];
        for (k, out) in texels.chunks_exact_mut(slice).enumerate() {
            fill(k, out);
        }
        MaskVolume::from_texels(grid, &texels)
    }

    /// `label(c, r, k)` on every voxel of `native`.
    fn labelmap(native: &NativeGrid, label: impl Fn([usize; 3]) -> u8) -> Labelmap {
        let [cols, rows, slices] = native.dims;
        let mut map = Labelmap::new(cols, rows, slices);
        for k in 0..slices {
            for r in 0..rows {
                for c in 0..cols {
                    let l = label([c, r, k]);
                    if l != 0 {
                        map.set(c, r, k, l);
                    }
                }
            }
        }
        map
    }

    /// Patient position of the centre of native voxel `i`.
    fn centre_of(native: &NativeGrid, i: [usize; 3]) -> Vec3 {
        (0..3).fold(native.origin, |p, a| {
            p + native.axes[a].scale(native.spacing[a] * i[a] as f64)
        })
    }

    /// Label 1 on the voxels whose centre lies within `radius` of `centre`.
    fn ball_map(native: &NativeGrid, centre: Vec3, radius: f64) -> Labelmap {
        labelmap(native, |i| {
            u8::from((centre_of(native, i) - centre).norm() <= radius)
        })
    }

    /// The texture of the segments `objects` (label, channel) of a layer: the grid of their
    /// joined boxes (`layer_bounds`) with its margins, reduced by `factors`.
    fn seg_mask(
        native: &NativeGrid,
        map: &Labelmap,
        fractions: Option<&Labelmap>,
        objects: &[(u8, usize)],
        factors: [u32; 3],
    ) -> MaskVolume {
        let numbers: Vec<u8> = objects.iter().map(|o| o.0).collect();
        let bounds = layer_bounds(map, &numbers)
            .into_iter()
            .flatten()
            .reduce(|a, b| a.union(&b))
            .unwrap();
        let grid = MaskGrid::new(native, &bounds, factors);
        texture(grid, |k, out| {
            seg_coverage_slice(map, fractions, objects, &grid, k, out)
        })
    }

    /// A segment drawn at the default opacity.
    fn segment(texture: usize, channel: usize, rgb: [u8; 3]) -> SurfaceObject {
        SurfaceObject {
            texture,
            channel,
            rgb,
            alpha: DEFAULT_SURFACE_OPACITY,
            iso: BINARY_ISO,
            pickable: true,
        }
    }

    /// The seed's closed structures through a DICOM file as the seed writes them: `Corps`,
    /// `GTV`, `Anneau`, `Lacunaire`.
    fn seed_rois() -> &'static [RoiGeometry] {
        static ROIS: OnceLock<Vec<RoiGeometry>> = OnceLock::new();
        ROIS.get_or_init(|| {
            let bytes = encode_rtstruct(&phantom_rtstruct(), &RtStructContext::default()).unwrap();
            let geometry =
                StructureGeometry::build(&decode_rtstruct(&bytes).unwrap(), &axial_reference());
            [1, 2, 3, 5]
                .iter()
                .map(|&number| geometry.roi(number).unwrap().clone())
                .collect()
        })
    }

    /// Mask textures of structures, planned as the viewer plans them (`plan_masks`), and the
    /// (texture, channel) of each structure.
    struct Planned {
        masks: Vec<MaskVolume>,
        place: Vec<(usize, usize)>,
    }

    fn structure_masks(rois: &[&RoiGeometry], native: &NativeGrid) -> Planned {
        let boxes: Vec<Option<IndexBox>> = rois.iter().map(|r| roi_bounds(r, native)).collect();
        let plan = plan_masks(native, &boxes, &[], MASK_BUDGET_TEXELS, 2048);
        let mut place = vec![(usize::MAX, 0); rois.len()];
        let masks = plan
            .textures
            .iter()
            .enumerate()
            .map(|(t, planned)| {
                let mut rasters: Vec<RoiRaster> = planned
                    .objects
                    .iter()
                    .map(|&o| RoiRaster::new(rois[o], &planned.grid))
                    .collect();
                for (channel, &o) in planned.objects.iter().enumerate() {
                    place[o] = (t, channel);
                }
                texture(planned.grid, |k, out| {
                    for (channel, raster) in rasters.iter_mut().enumerate() {
                        raster.slice(k, channel, out);
                    }
                })
            })
            .collect();
        Planned { masks, place }
    }

    /// The textures of the seed's structures on the phantom's CT.
    fn seed_masks() -> &'static Planned {
        static MASKS: OnceLock<Planned> = OnceLock::new();
        MASKS.get_or_init(|| {
            let rois: Vec<&RoiGeometry> = seed_rois().iter().collect();
            structure_masks(&rois, &native_of(phantom()))
        })
    }

    /// The objects of the seed's structures `which` (`CORPS`…), in that order, at the default
    /// opacities: 40 %, a quarter of it for `EXTERNAL`, which is not pickable.
    fn seed_objects(which: &[usize]) -> Vec<SurfaceObject> {
        let planned = seed_masks();
        which
            .iter()
            .map(|&i| {
                let roi = &seed_rois()[i];
                let (texture, channel) = planned.place[i];
                let external = roi.is_external();
                SurfaceObject {
                    texture,
                    channel,
                    rgb: roi.color,
                    alpha: if external {
                        DEFAULT_SURFACE_OPACITY * EXTERNAL_OPACITY_FACTOR
                    } else {
                        DEFAULT_SURFACE_OPACITY
                    },
                    iso: BINARY_ISO,
                    pickable: !external,
                }
            })
            .collect()
    }

    fn surfaces<'a>(masks: &'a [MaskVolume], objects: &'a [SurfaceObject]) -> Scene<'a> {
        Scene {
            overlay: None,
            surfaces: Some(Surfaces { masks, objects }),
        }
    }

    /// The pixel of a `SIZE` image showing `p`.
    fn scene_pixel(
        volume: &Volume,
        scene: &Scene,
        camera: &Camera3D,
        params: &RenderParams,
        p: Vec3,
    ) -> [u8; 4] {
        let (x, y) = pixel_of(camera, p, SIZE);
        raycast_pixel_scene(volume, scene, camera, params, SIZE, x, y)
    }

    /// The pick of the ray through `p` exactly.
    fn scene_pick(
        volume: &Volume,
        scene: &Scene,
        camera: &Camera3D,
        params: &RenderParams,
        p: Vec3,
    ) -> Option<ScenePick> {
        let (x, y, _) = camera.project(p, fsize(SIZE));
        pick_scene(volume, scene, camera, params, SIZE, (x, y))
    }

    /// The pixel whose ray runs exactly through `centre` (an odd image centred on it), seen from
    /// `view`: on the axis of a voxelised ball, whose normal is then along the ray by symmetry
    /// (a pixel centre off the axis sees the faces of its voxels tilted).
    fn axis_pixel(
        volume: &Volume,
        scene: &Scene,
        view: View,
        params: &RenderParams,
        centre: Vec3,
    ) -> [u8; 4] {
        let size = (511, 511);
        let mut camera = Camera3D::view(view, volume, fsize(size));
        camera.target = centre;
        raycast_pixel_scene(volume, scene, &camera, params, size, 255, 255)
    }

    #[track_caller]
    fn assert_colour(got: [u8; 4], expected: [u8; 3], label: &str) {
        let want = [expected[0], expected[1], expected[2], 255];
        assert!(close(got, want, 2), "{label}: {got:?} ≠ {expected:?} ± 2");
    }

    /// A pick of `hit` within `tolerance` mm of `p`.
    #[track_caller]
    fn assert_pick(pick: Option<ScenePick>, hit: Hit, p: Vec3, tolerance: f64, label: &str) {
        let pick = pick.unwrap_or_else(|| panic!("{label}: nothing picked"));
        assert_eq!(pick.hit, hit, "{label}: {pick:?}");
        assert!(
            (pick.point - p).norm() <= tolerance,
            "{label}: {:?} ≠ {p:?} ± {tolerance}",
            pick.point
        );
    }

    #[test]
    fn surface_constants_of_the_spec() {
        assert_eq!(SURFACE_SHADING, Shading::default());
        assert_eq!(DEFAULT_SURFACE_OPACITY * EXTERNAL_OPACITY_FACTOR, 0.1);
        assert_eq!(BINARY_ISO, 0.5);
        // The seed's structures get the textures of the plan (spec « Valeurs attendues »).
        let grids: Vec<String> = seed_masks().masks.iter().map(|m| m.grid.attr()).collect();
        assert_eq!(
            grids.join(";"),
            "223x223x64@1,1,1;63x63x31@1,1,1;42x42x8@1,1,1;22x22x8@1,1,1"
        );
    }

    #[test]
    fn no_surfaces_keep_the_ct_image() {
        let ct = sphere_volume(
            [41, 41, 21],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            12.0,
            1000.0,
        );
        let hot_pet = pet_sphere(
            [13; 3],
            [4.0; 3],
            BONE,
            BONE + v(6.0, 4.0, 0.0),
            8.0,
            4.0,
            1.0,
        );
        let native = native_of(&ct);
        // A ball of coverage beside the bone (x from 39 to 53), drawn once shown; and a mask full
        // everywhere, 300 mm beside the CT's box.
        let near = BONE + v(-4.0, -6.0, 2.0);
        let ball = seg_mask(
            &native,
            &ball_map(&native, near, 7.0),
            None,
            &[(1, 2)],
            [1, 1, 1],
        );
        let mut far = ball.grid;
        far.origin = far.origin + v(300.0, 0.0, 0.0);
        let masks = [ball, texture(far, |_, out| out.fill(255))];
        let shown = |texture: usize, alpha: f32| SurfaceObject {
            rgb: [255, 0, 0],
            alpha,
            ..segment(texture, 2, [0; 3])
        };
        let hidden = vec![
            shown(0, 0.0),
            shown(1, 0.0),
            shown(0, f32::NAN),
            shown(0, -0.4),
            SurfaceObject {
                iso: 0.0,
                ..shown(0, 0.4)
            },
            SurfaceObject {
                iso: 1.5,
                ..shown(0, 0.4)
            },
            SurfaceObject {
                channel: 4,
                ..shown(0, 0.4)
            },
            shown(2, 0.4),
        ];
        let variants: [(&str, Vec<SurfaceObject>); 3] = [
            ("no object", Vec::new()),
            ("hidden", hidden),
            ("outside the box", vec![shown(1, 0.4)]),
        ];
        // Cropped at x ≤ 36.5: the ball is outside the box.
        let cropped_out = vec![shown(0, 0.4)];
        let size = (40, 40);
        let mut cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        cam.rotate(17.0, -11.0, fsize(size));
        let points = [(20.3, 19.8), (25.5, 15.2), (10.0, 33.0), (17.0, 22.0)];
        let (mip, volume) = (hot(OverlayRender::Mip), hot(OverlayRender::Volume));
        for id in ["bone", "skin", "mip", "minip"] {
            let mut cropped = params(id, &ct, 0.5);
            cropped.crop.max[0] = 7.0;
            for (crop, params) in [("whole", params(id, &ct, 0.5)), ("cropped", cropped)] {
                for overlay_params in [None, Some(&mip), Some(&volume)] {
                    let overlay = overlay_params.map(|p| Overlay {
                        volume: &hot_pet,
                        params: p,
                    });
                    let render = overlay_params.map(|p| p.render);
                    let image = raycast_fused(&ct, overlay.as_ref(), &cam, &params, size);
                    let picks: Vec<Option<Vec3>> = points
                        .iter()
                        .map(|&q| pick_fused(&ct, overlay.as_ref(), &cam, &params, size, q))
                        .collect();
                    let mut scenes = vec![(
                        "no surfaces",
                        Scene {
                            overlay,
                            surfaces: None,
                        },
                    )];
                    for (name, objects) in &variants {
                        let surfaces = Some(Surfaces {
                            masks: &masks,
                            objects,
                        });
                        scenes.push((name, Scene { overlay, surfaces }));
                    }
                    if crop == "cropped" {
                        let surfaces = Some(Surfaces {
                            masks: &masks,
                            objects: &cropped_out,
                        });
                        scenes.push(("cropped out", Scene { overlay, surfaces }));
                    }
                    for (name, scene) in &scenes {
                        let label = format!("{id} {crop} {render:?} {name}");
                        assert!(
                            raycast_scene(&ct, scene, &cam, &params, size) == image,
                            "{label}"
                        );
                        let scene_picks: Vec<Option<ScenePick>> = points
                            .iter()
                            .map(|&q| pick_scene(&ct, scene, &cam, &params, size, q))
                            .collect();
                        let points: Vec<Option<Vec3>> =
                            scene_picks.iter().map(|p| p.map(|p| p.point)).collect();
                        assert_eq!(points, picks, "{label}");
                        assert!(
                            scene_picks
                                .iter()
                                .flatten()
                                .all(|p| !matches!(p.hit, Hit::Surface(_))),
                            "{label}"
                        );
                    }
                }
            }
            // Not vacuous: the ball does show once shown (in « Peau », the water in front of it,
            // opaque, hides it).
            if id == "skin" {
                continue;
            }
            let objects = [shown(0, 0.4)];
            let params = params(id, &ct, 0.5);
            let with = raycast_scene(&ct, &surfaces(&masks, &objects), &cam, &params, size);
            assert!(
                with != raycast_fused(&ct, None, &cam, &params, size),
                "{id}"
            );
        }
    }

    #[test]
    fn hidden_object_is_absent() {
        let ct = phantom();
        let masks = &seed_masks().masks;
        let size = (24, 24);
        let mut cam = Camera3D::view(View::Anterior, ct, fsize(size));
        cam.rotate(40.0, 9.0, fsize(size));
        let all = seed_objects(&[CORPS, GTV, ANNEAU, LACUNAIRE]);
        let mut hidden = all.clone();
        hidden[GTV].alpha = 0.0;
        let kept = [CORPS, ANNEAU, LACUNAIRE];
        let without = seed_objects(&kept);
        let points = [(12.0, 12.0), (10.5, 11.3), (14.2, 9.7), (8.0, 13.0)];
        for id in ["bone", "transparent", "mip"] {
            let mut p = if id == "transparent" {
                transparent(ct)
            } else {
                params(id, ct, 1.0)
            };
            p.step_mm = 1.0;
            let (a, b) = (surfaces(masks, &hidden), surfaces(masks, &without));
            let image = raycast_scene(ct, &a, &cam, &p, size);
            assert!(image == raycast_scene(ct, &b, &cam, &p, size), "{id}");
            // Not vacuous: the GTV shows when shown.
            let shown = raycast_scene(ct, &surfaces(masks, &all), &cam, &p, size);
            assert!(image != shown, "{id}");
            for q in points {
                // `Hit::Surface` names the object in its own list.
                let renamed = pick_scene(ct, &b, &cam, &p, size, q).map(|pick| ScenePick {
                    hit: match pick.hit {
                        Hit::Surface(i) => Hit::Surface(kept[i]),
                        other => other,
                    },
                    ..pick
                });
                assert_eq!(pick_scene(ct, &a, &cam, &p, size, q), renamed, "{id} {q:?}");
            }
        }
    }

    #[test]
    fn surface_colours_of_the_seed() {
        let ct = phantom();
        let masks = &seed_masks().masks;
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let above = Camera3D::view(View::Head, ct, fsize(SIZE));
        let clear = transparent(ct);
        let colour = |which: &[usize], camera: &Camera3D, p: Vec3| {
            let objects = seed_objects(which);
            scene_pixel(ct, &surfaces(masks, &objects), camera, &clear, p)
        };
        // Two traversals of 0.1: 0.19 × green lit face on, (0.25, 1, 0.25).
        let corps = colour(&[CORPS], &front, v(0.0, 0.0, 110.0));
        assert_colour(corps, [12, 48, 12], "Corps");
        // 0.4 + 0.24 = 0.64 × red lit face on, (1, 0.25, 0.25).
        let gtv = colour(&[GTV], &front, v(0.0, 0.0, 64.0));
        assert_colour(gtv, [163, 41, 41], "GTV");
        // Weights 0.1 (body), 0.36, 0.216 (GTV), 0.0324 (body).
        let both = colour(&[CORPS, GTV], &front, v(0.0, 0.0, 64.0));
        assert_colour(both, [155, 70, 45], "Corps + GTV");
        // The plate z = 99–101 (yellow), nothing between the plates.
        let plate = colour(&[LACUNAIRE], &front, v(-70.5, 0.0, 100.0));
        assert_colour(plate, [163, 163, 41], "Lacunaire, z = 100");
        let between = colour(&[LACUNAIRE], &front, v(-70.5, 0.0, 105.0));
        assert_eq!(between, BLACK, "Lacunaire, z = 105");
        // From above: the ring's top (z = 31), then its bottom (z = 19), in SEGMENT_COLORS[2]; its
        // hole is empty.
        let ring = colour(&[ANNEAU], &above, v(44.5, 59.5, 64.0));
        assert_colour(ring, [82, 101, 163], "Anneau");
        let hole = colour(&[ANNEAU], &above, v(59.5, 59.5, 64.0));
        assert_eq!(hole, BLACK, "Anneau's hole");
        // The body's tube is open at both ends of the CT: no traversal.
        let open = colour(&[CORPS, ANNEAU], &above, v(59.5, 59.5, 64.0));
        assert_eq!(open, BLACK, "Corps + Anneau");
    }

    /// « Probabilité » of the seed: fraction (40 − d) / 20 within 40 mm of (0, 0, 64), stored ×
    /// 255 (at least 1), on the label 1 of its layer.
    fn probability_mask(native: &NativeGrid) -> MaskVolume {
        let centre = v(0.0, 0.0, 64.0);
        let fraction = |i: [usize; 3]| {
            let probability =
                ((40.0 - (centre_of(native, i) - centre).norm()) / 20.0).clamp(0.0, 1.0);
            if probability > 0.0 {
                (probability * 255.0).round().max(1.0) as u8
            } else {
                0
            }
        };
        let map = labelmap(native, |i| u8::from(fraction(i) > 0));
        let fractions = labelmap(native, fraction);
        seg_mask(native, &map, Some(&fractions), &[(1, 0)], [1, 1, 1])
    }

    #[test]
    fn probability_follows_its_window() {
        let ct = phantom();
        let mask = probability_mask(&native_of(ct));
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let clear = transparent(ct);
        let centre = v(0.0, 0.0, 64.0);
        // Windows of 50 % (shown from the stored 128: the sphere of 30 mm) and 25 % (from 64:
        // iso 63.5 / 255, the sphere of 35 mm); the segment's colour (0, 130, 200), 0.64 lit.
        for (lowest, front_y) in [(128, -30.0), (64, -35.0)] {
            let objects = [SurfaceObject {
                iso: fraction_iso(lowest),
                ..segment(0, 0, [0, 130, 200])
            }];
            let scene = surfaces(slice::from_ref(&mask), &objects);
            let label = format!("from {lowest}");
            let pixel = scene_pixel(ct, &scene, &front, &clear, centre);
            assert_colour(pixel, [41, 120, 162], &label);
            let pick = scene_pick(ct, &scene, &front, &clear, centre);
            assert_pick(pick, Hit::Surface(0), v(0.0, front_y, 64.0), 0.5, &label);
        }
    }

    #[test]
    fn nested_shells_composite_in_depth_order() {
        let ct = phantom();
        let native = native_of(ct);
        let centre = v(0.0, 0.0, 64.0);
        let clear = transparent(ct);
        let inner = ball_map(&native, centre, 20.0);
        let outer = ball_map(&native, centre, 40.0);
        let masks = [
            seg_mask(&native, &inner, None, &[(1, 0)], [1, 1, 1]),
            seg_mask(&native, &outer, None, &[(1, 3)], [1, 1, 1]),
        ];
        // The inner shell listed first: the depth orders them, not the list. Outer 0.4 + 0.0864,
        // inner 0.24 + 0.144 of blue (0.25, 0.25, 1) and red (1, 0.25, 0.25) lit face on.
        let objects = [segment(0, 0, [255, 0, 0]), segment(1, 3, [0, 0, 255])];
        let scene = surfaces(&masks, &objects);
        for view in [View::Anterior, View::Posterior] {
            let pixel = axis_pixel(ct, &scene, view, &clear, centre);
            assert_colour(pixel, [129, 55, 149], &format!("{view:?}"));
        }
        // Equal crossings (two objects of the same coverage): in the order of the objects, red
        // first: red 0.4 + 0.144, blue 0.24 + 0.0864.
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let twins = [segment(0, 0, [255, 0, 0]), segment(0, 0, [0, 0, 255])];
        let pixel = axis_pixel(
            ct,
            &surfaces(&masks, &twins),
            View::Anterior,
            &clear,
            centre,
        );
        assert_colour(pixel, [160, 55, 118], "twins");
        // Two crossings between the same two samples: sorted by depth. A slab of coverage 1, 2 mm
        // thick along y on a grid of 0.1 mm (y from −1.05 to 0.95), crossed at iso 0.3 (blue)
        // 0.02 mm before iso 0.5 (red) on the way in, after it on the way out: blue outside red,
        // whatever the jitter.
        let grid = MaskGrid {
            start: [0; 3],
            factors: [1; 3],
            dims: [9, 60, 4],
            native_dims: [9, 60, 4],
            origin: v(-4.0, -3.0, 60.0),
            axes: [v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)],
            spacing: [1.0, 0.1, 2.0],
        };
        let slab = texture(grid, |_, out| {
            for (t, texel) in out
                .as_chunks_mut::<MASK_CHANNELS>()
                .0
                .iter_mut()
                .enumerate()
            {
                let row = t / grid.dims[0];
                texel[0] = if (20..40).contains(&row) { 255 } else { 0 };
            }
        });
        let objects = [
            segment(0, 0, [255, 0, 0]),
            SurfaceObject {
                iso: 0.3,
                ..segment(0, 0, [0, 0, 255])
            },
        ];
        let masks = [slab];
        let scene = surfaces(&masks, &objects);
        for p in [
            v(0.0, 0.0, 64.0),
            v(1.0, 0.0, 64.5),
            v(-2.0, 0.0, 63.0),
            v(3.0, 0.0, 65.0),
            v(-1.4, 0.0, 61.2),
        ] {
            let pixel = scene_pixel(ct, &scene, &front, &clear, p);
            assert_colour(pixel, [129, 55, 149], &format!("slab at {p:?}"));
        }
    }

    #[test]
    fn open_at_the_box_and_the_crop() {
        let ct = phantom();
        let masks = &seed_masks().masks;
        let above = Camera3D::view(View::Head, ct, fsize(SIZE));
        let clear = transparent(ct);
        // The body's tube from above: the ray is inside it from the CT's top to its foot, never
        // crossing it (no flat face at the box).
        let body = seed_objects(&[CORPS]);
        for (x, y) in [(0.0, 0.0), (59.5, 59.5), (-50.0, 30.0), (100.0, -20.0)] {
            let p = v(x, y, 64.0);
            let pixel = scene_pixel(ct, &surfaces(masks, &body), &above, &clear, p);
            assert_eq!(pixel, BLACK, "Corps at {p:?}");
        }
        // The GTV from above: its two flat caps (z = 93, then 35).
        let gtv = seed_objects(&[GTV]);
        let scene = surfaces(masks, &gtv);
        let centre = v(0.0, 0.0, 64.0);
        let caps = scene_pixel(ct, &scene, &above, &clear, centre);
        assert_colour(caps, [163, 41, 41], "GTV from above");
        // Cropped at z ≤ 64 (65 mm above the box's foot at z = −1): the ray starts inside the
        // GTV, open there, and crosses its bottom (z = 35) alone, 0.4 × red lit; never entered,
        // never at ½: nothing picked.
        let mut cut = clear.clone();
        cut.crop.max[2] = 65.0;
        let bottom = scene_pixel(ct, &scene, &above, &cut, centre);
        assert_colour(bottom, [102, 26, 26], "GTV cropped");
        assert_eq!(scene_pick(ct, &scene, &above, &cut, centre), None);
    }

    #[test]
    fn no_false_surface_at_a_grid_border() {
        // A box segment, columns 11–29, in a mask reduced by 2 along the columns: the block
        // (29, 30) is half covered (128). With its margins (start 9, 12 blocks), the coverage is
        // 0 in the block (31, 32) beyond: the surface lies at 29.5 + 2 × (128 − 127.5) / 128,
        // where the segment ends. Without them (start 11, 10 blocks), the half block is the last
        // one, repeated up to the footprint's face (30.5) and 0 beyond: the surface is pressed
        // onto the grid's border, a false face a millimetre past the segment.
        let ct = volume_of(
            [48, 40, 24],
            [1.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 0.0),
            |_| 0.0,
        );
        let native = native_of(&ct);
        let bounds = IndexBox {
            lo: [11, 10, 8],
            hi: [29, 29, 15],
        };
        let inside = |i: [usize; 3]| (0..3).all(|a| (bounds.lo[a]..=bounds.hi[a]).contains(&i[a]));
        let map = labelmap(&native, |i| u8::from(inside(i)));
        let factors = [2, 1, 1];
        let with = MaskGrid::new(&native, &bounds, factors);
        assert_eq!((with.start, with.dims), ([9, 9, 7], [12, 22, 10]));
        let without = MaskGrid {
            start: bounds.lo,
            dims: [10, 20, 8],
            origin: centre_of(&native, bounds.lo) + native.axes[0].scale(0.5),
            ..with
        };
        let fill = |grid: MaskGrid| {
            texture(grid, |k, out| {
                seg_coverage_slice(&map, None, &[(1, 0)], &grid, k, out)
            })
        };
        let side = Camera3D::view(View::Left, &ct, fsize(SIZE));
        let target = centre_of(&native, [20, 20, 12]);
        let clear = transparent(&ct);
        let x_of = |p: Vec3| (p - native.origin).dot(native.axes[0]) / native.spacing[0];
        let objects = [segment(0, 0, [255, 0, 0])];
        // Rays along −x through several rows and slices (each pixel its own jitter).
        for (dy, dz) in [(0.0, 0.0), (2.3, -1.1), (-4.6, 2.2), (6.1, 0.7)] {
            let p = target + v(0.0, dy, dz);
            let masks = [fill(with)];
            let pick = scene_pick(&ct, &surfaces(&masks, &objects), &side, &clear, p).unwrap();
            assert_eq!(pick.hit, Hit::Surface(0));
            let x = x_of(pick.point);
            // Where the segment ends, two voxels from the footprint's face (32.5).
            assert!((x - 29.5).abs() <= 0.1, "with margins: {x}");
            let masks = [fill(without)];
            let pick = scene_pick(&ct, &surfaces(&masks, &objects), &side, &clear, p).unwrap();
            let x = x_of(pick.point);
            // On the footprint's face (30.5), within a step.
            assert!((30.0..=30.5).contains(&x), "without margins: {x}");
        }
    }

    #[test]
    fn surfaces_on_mip_and_minip() {
        let ct = phantom();
        let native = native_of(ct);
        // « Bille » of the seed's « Chevauchement »: 10 mm around (−50, 30, 40), inside the
        // −500 HU sphere, yellow (255, 225, 25), lit face on (1, 1, 0.343).
        let centre = v(-50.0, 30.0, 40.0);
        let map = ball_map(&native, centre, 10.0);
        let mask = seg_mask(&native, &map, None, &[(1, 1)], [1, 1, 1]);
        let objects = [segment(0, 1, [255, 225, 25])];
        let scene = surfaces(slice::from_ref(&mask), &objects);
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let mip = params("mip", ct, 0.5);
        // y in [−90, 90]: the −500 HU sphere is the darkest.
        let mut minip = params("minip", ct, 0.5);
        (minip.crop.min[1], minip.crop.max[1]) = (38.5, 218.5);
        // rgb = C + (1 − A) × grey, C = 0.64 × lit yellow, A = 0.64.
        for (name, params, grey, expected) in [
            ("MIP", &mip, 102, [200, 200, 93]),
            ("MinIP", &minip, 213, [240, 240, 133]),
        ] {
            let alone = axis_pixel(ct, &Scene::default(), View::Anterior, params, centre);
            assert_eq!(alone, [grey, grey, grey, 255], "{name}");
            let pixel = axis_pixel(ct, &scene, View::Anterior, params, centre);
            assert_colour(pixel, expected, name);
            // Off the axis (the pixel of the 512 × 512 image), the formula still holds on the
            // colour the ball has over a transparent CT.
            let c = scene_pixel(ct, &scene, &front, &transparent(ct), centre);
            let expected: [u8; 3] = std::array::from_fn(|k| {
                let on_grey = f32::from(c[k]) / 255.0 + 0.36 * f32::from(grey) / 255.0;
                (on_grey * 255.0).round() as u8
            });
            assert_colour(
                scene_pixel(ct, &scene, &front, params, centre),
                expected,
                name,
            );
            // Picked at its entry (halfway between the voxel centres y = 19 and 20), not at the
            // CT's extreme.
            let pick = scene_pick(ct, &scene, &front, params, centre);
            assert_pick(pick, Hit::Surface(0), v(-50.0, 19.5, 40.0), 0.3, name);
        }
    }

    #[test]
    fn surfaces_with_pet_overlays() {
        let size = SIZE;
        // « MIP »: seen from the front, a bone sphere opaque within a few millimetres, a hot PET
        // sphere behind it; a ball of coverage behind the bone is never composited (the CT is
        // opaque before it: no crossing any more), one in front of it is.
        let bone_centre = BONE - v(0.0, 15.0, 0.0);
        let behind = BONE + v(0.0, 12.0, 0.0);
        let ct = volume_of(
            [41, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            sphere(bone_centre, 10.0, 1000.0),
        );
        let native = native_of(&ct);
        let pet = pet_sphere([11, 17, 11], [4.0; 3], BONE, behind, 8.0, 4.0, 0.0);
        let cam = Camera3D::view(View::Anterior, &ct, fsize(size));
        let bone = params("bone", &ct, 0.5);
        let ball = |centre: Vec3, radius: f64| {
            seg_mask(
                &native,
                &ball_map(&native, centre, radius),
                None,
                &[(1, 0)],
                [1, 1, 1],
            )
        };
        let objects = [segment(0, 0, [0, 0, 255])];
        let mip = hot(OverlayRender::Mip);
        let fused = |masks: &[MaskVolume], p: &OverlayParams, ct_params: &RenderParams| {
            let scene = Scene {
                overlay: Some(Overlay {
                    volume: &pet,
                    params: p,
                }),
                surfaces: Some(Surfaces {
                    masks,
                    objects: &objects,
                }),
            };
            scene_pixel(&ct, &scene, &cam, ct_params, BONE)
        };
        let overlay_alone = |p: &OverlayParams, ct_params: &RenderParams| fused(&[], p, ct_params);
        let hidden = [ball(BONE + v(0.0, 2.0, 0.0), 5.0)];
        assert_eq!(fused(&hidden, &mip, &bone), overlay_alone(&mip, &bone));
        let seen = [ball(v(BONE.x, -58.0, BONE.z), 1.5)];
        assert!(!close(
            fused(&seen, &mip, &bone),
            overlay_alone(&mip, &bone),
            8
        ));

        // « Volume » on a transparent CT (water) and on its MIP: the crossings and the PET's
        // emission composited together in depth order. Hot iron is full red above the threshold:
        // the PET alone has A = its red.
        let water = volume_of(
            [41, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| 0.0,
        );
        let native = native_of(&water);
        let ball = |centre: Vec3, radius: f64| {
            seg_mask(
                &native,
                &ball_map(&native, centre, radius),
                None,
                &[(1, 0)],
                [1, 1, 1],
            )
        };
        let volume = hot(OverlayRender::Volume);
        let pixel = |masks: &[MaskVolume], overlay: Option<&OverlayParams>, ct: &RenderParams| {
            let scene = Scene {
                overlay: overlay.map(|p| Overlay {
                    volume: &pet,
                    params: p,
                }),
                surfaces: Some(Surfaces {
                    masks,
                    objects: &objects,
                }),
            };
            scene_pixel(&water, &scene, &cam, ct, BONE)
        };
        let unit = |c: [u8; 4]| -> [f32; 3] { std::array::from_fn(|k| f32::from(c[k]) / 255.0) };
        let bytes = |c: [f32; 3]| c.map(|x| (x * 255.0).round() as u8);
        let clear = params("bone", &water, 0.5);
        let ct_mip = params("mip", &water, 0.5);
        let c_pet = unit(pixel(&[], Some(&volume), &clear));
        let a_pet = c_pet[0];
        assert!((0.3..0.95).contains(&a_pet), "{c_pet:?}");
        let grey = unit(pixel(&[], None, &ct_mip))[0];
        assert_eq!(bytes([grey; 3]), [102; 3]);
        // A ball in front of the PET (y −54 … −46) and one behind it (−8 … −2), two traversals
        // of 0.4 each.
        let front = [ball(v(BONE.x, -50.0, BONE.z), 4.0)];
        let back = [ball(v(BONE.x, -5.0, BONE.z), 3.0)];
        let a_s = 0.64;
        for (name, masks, in_front) in [("front", &front, true), ("back", &back, false)] {
            let c_s = unit(pixel(masks, None, &clear));
            assert!(c_s[2] > 0.5, "{name}: {c_s:?}");
            let shells: [f32; 3] = std::array::from_fn(|k| {
                if in_front {
                    c_s[k] + (1.0 - a_s) * c_pet[k]
                } else {
                    c_pet[k] + (1.0 - a_pet) * c_s[k]
                }
            });
            let a_shells = 1.0 - (1.0 - a_s) * (1.0 - a_pet);
            let composite = pixel(masks, Some(&volume), &clear);
            assert_colour(composite, bytes(shells), name);
            // On a MIP CT, composited on their own, then on the grey.
            let on_grey: [f32; 3] = std::array::from_fn(|k| shells[k] + (1.0 - a_shells) * grey);
            let over_mip = pixel(masks, Some(&volume), &ct_mip);
            assert_colour(over_mip, bytes(on_grey), &format!("{name}, on the MIP"));
        }
    }

    /// The « DRR » row of the composition table (spec « vrt-rtplan » §5): that of the MIP — a
    /// « MIP » PET's maximum blended on the grey (6 bis), a « Volume » PET and the surfaces
    /// composited on their own, then on the grey, `C + (1 − A) × gris` (5 bis, 5 ter, 6 ter);
    /// picked as on a MIP CT.
    #[test]
    fn drr_with_overlays_and_surfaces() {
        use crate::colormap::Colormap;
        use crate::fusion::blend;

        // The ball of `surfaces_on_mip_and_minip`, in the −500 HU sphere of the phantom: on the
        // DRR's grey of that ray (175.96 mm → 112).
        let ct = phantom();
        let native = native_of(ct);
        let centre = v(-50.0, 30.0, 40.0);
        let map = ball_map(&native, centre, 10.0);
        let mask = seg_mask(&native, &map, None, &[(1, 1)], [1, 1, 1]);
        let objects = [segment(0, 1, [255, 225, 25])];
        let scene = surfaces(slice::from_ref(&mask), &objects);
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let drr = params("drr", ct, 0.5);
        let alone = axis_pixel(ct, &Scene::default(), View::Anterior, &drr, centre);
        let grey = alone[0];
        assert!(
            alone == [grey, grey, grey, 255] && grey.abs_diff(112) <= 2,
            "{alone:?}"
        );
        // C and A = 0.64 those of the ball over a transparent CT, on the axis and off it.
        let on_grey = |c: [u8; 4]| -> [u8; 3] {
            std::array::from_fn(|k| {
                ((f32::from(c[k]) / 255.0 + 0.36 * f32::from(grey) / 255.0) * 255.0).round() as u8
            })
        };
        let clear = transparent(ct);
        let ball = axis_pixel(ct, &scene, View::Anterior, &clear, centre);
        assert_colour(
            axis_pixel(ct, &scene, View::Anterior, &drr, centre),
            on_grey(ball),
            "axis",
        );
        let ball = scene_pixel(ct, &scene, &front, &clear, centre);
        assert_colour(
            scene_pixel(ct, &scene, &front, &drr, centre),
            on_grey(ball),
            "off the axis",
        );
        // Picked at its entry, not at the CT's maximum.
        let pick = scene_pick(ct, &scene, &front, &drr, centre);
        assert_pick(pick, Hit::Surface(0), v(-50.0, 19.5, 40.0), 0.3, "DRR");

        // A PET over 61 mm of water (grey (61 − 199.5) / 399 + 0.5 → 39).
        let water = volume_of(
            [61, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| 0.0,
        );
        let pet = pet_sphere([17; 3], [4.0; 3], BONE, BONE, 12.0, 4.0, 0.0);
        let cam = Camera3D::view(View::Anterior, &water, fsize(SIZE));
        let drr = params("drr", &water, 0.5);
        let grey = scene_pixel(&water, &Scene::default(), &cam, &drr, BONE);
        assert!(close(grey, [39, 39, 39, 255], 1), "{grey:?}");
        fn pet_scene<'a>(volume: &'a Volume, params: &'a OverlayParams) -> Scene<'a> {
            Scene {
                overlay: Some(Overlay { volume, params }),
                surfaces: None,
            }
        }
        let with = |p| pet_scene(&pet, p);
        let with_rgb = |c: [u8; 3]| [c[0], c[1], c[2], 255];
        // « MIP »: the maximum blended as `fusion::blend`; picked at it, as on a MIP CT.
        let mip = hot(OverlayRender::Mip);
        let blended = scene_pixel(&water, &with(&mip), &cam, &drr, BONE);
        let lut = Colormap::HotIron.lut_rgba();
        let reference = with_rgb(blend(rgb(grey), 4.0, &lut, 0.0, 5.0, 0.5));
        assert!(close(blended, reference, 1), "{blended:?} {reference:?}");
        let pick = scene_pick(&water, &with(&mip), &cam, &drr, BONE);
        assert_eq!(pick.map(|p| p.hit), Some(Hit::Overlay));
        let ct_mip = params("mip", &water, 0.5);
        assert_eq!(pick, scene_pick(&water, &with(&mip), &cam, &ct_mip, BONE));
        // « Volume »: C + (1 − A) × grey, C and A those of the PET composited alone (on the same
        // CT, transparent in « Os »; full red in hot iron: red = A).
        let volume = OverlayParams {
            opacity: 0.25,
            ..hot(OverlayRender::Volume)
        };
        let alone = scene_pixel(
            &water,
            &with(&volume),
            &cam,
            &params("bone", &water, 0.5),
            BONE,
        );
        let a = f32::from(alone[0]) / 255.0;
        assert!((0.5..0.95).contains(&a), "{alone:?}");
        let expected: [u8; 3] = std::array::from_fn(|k| {
            (f32::from(alone[k]) + (1.0 - a) * f32::from(grey[k])).round() as u8
        });
        let fused = scene_pixel(&water, &with(&volume), &cam, &drr, BONE);
        assert!(
            close(fused, with_rgb(expected), 1),
            "{fused:?} {expected:?}"
        );
    }

    #[test]
    fn pick_scene_rules() {
        let ct = phantom();
        let native = native_of(ct);
        let planned = seed_masks();
        let masks = &planned.masks;
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let clear = transparent(ct);
        let bone = params("bone", ct, 0.5);
        let mip = params("mip", ct, 0.5);
        let centre = v(0.0, 0.0, 64.0);
        let all = seed_objects(&[CORPS, GTV, ANNEAU, LACUNAIRE]);
        let structures = surfaces(masks, &all);
        let gtv_front = v(0.0, -30.0, 64.0);
        let gtv = Hit::Surface(GTV);
        // (a) The entry of a pickable object, at its refined crossing; the body in front of it
        // (`EXTERNAL`) never.
        let pick = scene_pick(ct, &structures, &front, &clear, centre);
        assert_pick(pick, gtv, gtv_front, 0.3, "transparent");
        // The body alone: two traversals of 0.1, never ½: nothing.
        let body = seed_objects(&[CORPS]);
        for p in [centre, v(50.0, 0.0, 90.0)] {
            assert_eq!(
                scene_pick(ct, &surfaces(masks, &body), &front, &clear, p),
                None
            );
        }
        // « Os »: the GTV's entry comes before the CT's ½, which the 150–300 HU ramp reaches past
        // the sphere's edge.
        let pick = scene_pick(ct, &structures, &front, &bone, centre);
        assert_pick(pick, gtv, gtv_front, 0.5, "« Os »");
        // (b) The CT reaching ½ (the body is not pickable): the bone sphere's front, slightly
        // before −45 for the body's 0.1.
        let bone_front = v(50.0, -45.22, 90.0);
        let pick = scene_pick(ct, &structures, &front, &bone, v(50.0, 0.0, 90.0));
        assert_pick(pick, Hit::Ct, bone_front, 1.0, "the bone");
        // With the SEG « Sphère 1000 HU » (voxel centres within 15 mm of (50, −30, 90)): its
        // entry, halfway between the voxel centres y = −46 and −45.
        let seg = seg_mask(
            &native,
            &ball_map(&native, BONE, 15.0),
            None,
            &[(1, 0)],
            [1, 1, 1],
        );
        let with_seg_masks: Vec<MaskVolume> = masks.iter().cloned().chain([seg]).collect();
        let with_seg: Vec<SurfaceObject> = all
            .iter()
            .copied()
            .chain([segment(4, 0, [241, 214, 145])])
            .collect();
        let scene = surfaces(&with_seg_masks, &with_seg);
        let pick = scene_pick(ct, &scene, &front, &bone, v(50.0, 0.0, 90.0));
        assert_pick(pick, Hit::Surface(4), v(50.0, -45.5, 90.0), 0.3, "SEG");
        // (b) on surfaces: a GTV that is not pickable is picked where the opacity reaches ½, at
        // its back (0.4, then 0.64).
        let mut unpickable = seed_objects(&[GTV]);
        unpickable[0].pickable = false;
        let pick = scene_pick(ct, &surfaces(masks, &unpickable), &front, &clear, centre);
        assert_pick(pick, Hit::Surface(0), v(0.0, 30.0, 64.0), 0.3, "unpickable");
        // A « MIP » overlay's maximum above its threshold comes first (the seed's PET: sphere A
        // at SUV 3 > 2.5); below it, the surfaces.
        let pet = volume_of(
            [64, 64, 32],
            [4.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 63.0),
            seed_suv,
        );
        let pet_mip = hot(OverlayRender::Mip);
        let cold = OverlayParams {
            threshold: 3.5,
            ..pet_mip.clone()
        };
        for (p, hit) in [(&pet_mip, Hit::Overlay), (&cold, gtv)] {
            let scene = Scene {
                overlay: Some(Overlay {
                    volume: &pet,
                    params: p,
                }),
                surfaces: structures.surfaces,
            };
            let pick = scene_pick(ct, &scene, &front, &bone, centre).unwrap();
            assert_eq!(pick.hit, hit, "threshold {}", p.threshold);
            assert!((pick.point - centre).norm() <= 31.0, "{pick:?}");
        }
        // A « Volume » overlay whose emission reaches ½ (the lesion of SUV 4 around (40, 40, 64),
        // through a transparent CT): the overlay.
        let pet_volume = OverlayParams {
            opacity: 1.0,
            ..hot(OverlayRender::Volume)
        };
        let scene = Scene {
            overlay: Some(Overlay {
                volume: &pet,
                params: &pet_volume,
            }),
            surfaces: structures.surfaces,
        };
        let lesion = v(40.0, 40.0, 64.0);
        let pick = scene_pick(ct, &scene, &front, &clear, v(40.0, 0.0, 64.0));
        assert_pick(pick, Hit::Overlay, lesion, 12.0, "PET « Volume »");
        // A MIP CT: the entry of a pickable object first, else the extreme (the bone's).
        let pick = scene_pick(ct, &structures, &front, &mip, centre);
        assert_pick(pick, gtv, gtv_front, 0.3, "MIP");
        let pick = scene_pick(
            ct,
            &surfaces(masks, &body),
            &front,
            &mip,
            v(50.0, 0.0, 90.0),
        );
        assert_pick(pick, Hit::Ct, v(50.0, -45.0, 90.0), 2.0, "MIP extreme");
        // Overlapping layers (« Chevauchement »): along x = 20, z = 64, the sphere of 300 HU
        // (voxels within 30 mm: |y| ≤ 22.36) is entered before the cube (y from −20); once the
        // sphere is hidden, the cube.
        let sphere_map = ball_map(&native, centre, 30.0);
        let others = labelmap(&native, |i| {
            let p = centre_of(&native, i);
            if (10.0..=50.0).contains(&p.x)
                && (-20.0..=20.0).contains(&p.y)
                && (44.0..=84.0).contains(&p.z)
            {
                1
            } else if (p - v(-50.0, 30.0, 40.0)).norm() <= 10.0 {
                2
            } else {
                0
            }
        });
        let layers = [
            seg_mask(&native, &sphere_map, None, &[(1, 0)], [1, 1, 1]),
            seg_mask(&native, &others, None, &[(1, 0), (2, 1)], [1, 1, 1]),
        ];
        let mut objects = [
            segment(0, 0, [230, 25, 75]),
            segment(1, 0, [60, 180, 75]),
            segment(1, 1, [255, 225, 25]),
        ];
        let line = v(20.0, 0.0, 64.0);
        let pick = scene_pick(ct, &surfaces(&layers, &objects), &front, &clear, line);
        assert_pick(pick, Hit::Surface(0), v(20.0, -22.4, 64.0), 0.5, "sphere");
        objects[0].alpha = 0.0;
        let pick = scene_pick(ct, &surfaces(&layers, &objects), &front, &clear, line);
        assert_pick(pick, Hit::Surface(1), v(20.0, -20.5, 64.0), 0.3, "cube");
    }

    #[test]
    fn shells_and_surfaces_sort_together() {
        let ct = phantom();
        let masks = &seed_masks().masks;
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let clear = transparent(ct);
        let centre = v(0.0, 0.0, 64.0);
        let gtv = seed_objects(&[GTV]);
        let only_95 = dose_shells(&[95.0], 0.5);
        let scene = Scene {
            overlay: Some(Overlay {
                volume: seed_dose(),
                params: &only_95,
            }),
            surfaces: Some(Surfaces {
                masks,
                objects: &gtv,
            }),
        };
        // Along y, in the order of t*: the GTV's front (y = −30), the 95 % shell (−18, +18), the
        // GTV's back (+30), whatever their queues.
        let (x, y, _) = front.project(centre, fsize(SIZE));
        let crossed = crossings_under(ct, &scene, &front, &clear, SIZE, (x, y));
        let hits: Vec<Hit> = crossed.iter().map(|c| c.1).collect();
        let surface = Hit::Surface(0);
        assert_eq!(hits, [surface, Hit::Overlay, Hit::Overlay, surface]);
        for ((p, _), expected) in crossed.iter().zip([-30.0, -18.0, 18.0, 30.0]) {
            assert!((p.y - expected).abs() <= 0.3, "{crossed:?}");
        }
        // Weights 0.4 (GTV), 0.15, 0.1125 (95 %), 0.135 (GTV) of red (1, 0.25, 0.25) and orange
        // (1, 0.727, 0.25) lit face on.
        let pixel = scene_pixel(ct, &scene, &front, &clear, centre);
        assert_colour(pixel, [203, 83, 51], "GTV + 95 %");
        // Picked at the GTV's entry, before any shell.
        let pick = scene_pick(ct, &scene, &front, &clear, centre);
        assert_pick(pick, surface, v(0.0, -30.0, 64.0), 0.3, "GTV + 95 %");
        // Equal levels keep their order (red, then blue, on the same sphere): the first in front
        // on the way in and out. Red 0.25 + 0.1406, blue 0.1875 + 0.1055 lit face on.
        let mut twins = dose_shells(&[95.0, 95.0], 0.5);
        (twins.levels[0].rgb, twins.levels[1].rgb) = ([255, 0, 0], [0, 0, 255]);
        let scene = Scene {
            overlay: Some(Overlay {
                volume: seed_dose(),
                params: &twins,
            }),
            surfaces: None,
        };
        let pixel = scene_pixel(ct, &scene, &front, &clear, centre);
        assert_colour(pixel, [118, 44, 100], "twin levels");
    }

    #[test]
    fn refined_crossing_is_exact_on_a_ramp() {
        // Water (transparent in « Os ») and a mask whose coverage grows linearly with the row,
        // 5 / 255 per row from row 0 to row 51 (y = −58 … −7): linear along any ray, so the
        // refined crossing is exact whatever the samples around it.
        let ct = volume_of(
            [41, 61, 31],
            [1.0, 1.0, 2.0],
            Acquisition::AxialUp,
            BONE,
            |_| 0.0,
        );
        let native = native_of(&ct);
        let grid = MaskGrid::new(
            &native,
            &IndexBox {
                lo: [1, 3, 1],
                hi: [39, 57, 29],
            },
            [1, 1, 1],
        );
        assert_eq!(grid.dims, [41, 57, 31]);
        let ramp = texture(grid, |_, out| {
            for (t, texel) in out
                .as_chunks_mut::<MASK_CHANNELS>()
                .0
                .iter_mut()
                .enumerate()
            {
                texel[1] = (5 * (t / grid.dims[0])).min(255) as u8;
            }
        });
        let masks = [ramp];
        let size = (64, 64);
        let row_of = |p: Vec3| (p - grid.origin).dot(grid.axes[1]) / grid.spacing[1];
        let mut checked = 0;
        // Turns of about 8° and 5° (a quarter turn per half width): the rays stay in the box.
        for (rotation, jitter) in [((0.0, 0.0), true), ((3.0, -2.0), true), ((2.0, 1.5), false)] {
            let mut cam = Camera3D::view(View::Anterior, &ct, fsize(size));
            cam.rotate(rotation.0, rotation.1, fsize(size));
            let mut clear = transparent(&ct);
            clear.jitter = jitter;
            for iso in [0.1f32, 0.25, 0.5, 0.77] {
                let objects = [SurfaceObject {
                    iso,
                    ..segment(0, 1, [255, 255, 255])
                }];
                let scene = surfaces(&masks, &objects);
                for i in 0..7 {
                    for j in 0..7 {
                        let point = (26.3 + 1.7 * f64::from(i), 25.1 + 1.9 * f64::from(j));
                        let pick = pick_scene(&ct, &scene, &cam, &clear, size, point).unwrap();
                        assert_eq!(pick.hit, Hit::Surface(0));
                        let expected = 51.0 * f64::from(iso);
                        let row = row_of(pick.point);
                        assert!(
                            (row - expected).abs() < 1e-9,
                            "{rotation:?} {jitter} {iso} {point:?}: {row} ≠ {expected}"
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 3 * 4 * 49);
    }

    #[test]
    fn gradient_is_zero_outside_the_footprint() {
        let native = NativeGrid {
            dims: [10, 8, 6],
            origin: v(0.0, 0.0, 0.0),
            axes: [v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)],
            spacing: [1.0, 2.0, 3.0],
        };
        let grid = MaskGrid::new(&native, &native.whole().unwrap(), [1, 1, 1]);
        assert_eq!(grid.dims, [10, 8, 6]);
        let full = texture(grid, |_, out| out.fill(255));
        // Inside, up to the footprint's faces (the outer centres repeated): 1; outside: 0.
        assert_eq!(full.sample([4.5, 3.0, 2.0]), [1.0; 4]);
        assert_eq!(full.sample([-0.5, 0.0, 5.5]), [1.0; 4]);
        assert_eq!(full.sample([9.5, 7.5, -0.5]), [1.0; 4]);
        assert_eq!(full.sample([-0.5 - 1e-9, 3.0, 2.0]), [0.0; 4]);
        assert_eq!(full.sample([4.0, 7.6, 2.0]), [0.0; 4]);
        assert_eq!(full.sample([4.0, 3.0, 5.6]), [0.0; 4]);
        assert_eq!(full.sample([f64::NAN, 3.0, 2.0]), [0.0; 4]);
        let zero = v(0.0, 0.0, 0.0);
        // Uniform inside: none; where every neighbour is outside: none.
        assert_eq!(full.gradient([4.0, 3.0, 2.0], 0), zero);
        for at in [
            [-3.0, 3.0, 2.0],
            [4.0, 3.0, 9.0],
            [20.0, -5.0, 2.0],
            [-2.0, -2.0, -2.0],
        ] {
            for channel in 0..4 {
                assert_eq!(full.gradient(at, channel), zero, "{at:?}");
            }
        }
        // Within a voxel of a face, the neighbour beyond it counts 0: the gradient points
        // inward, (1 − 0) / (2 × 1 mm) along +x at the −x face, (0 − 1) / (2 × 3 mm) along z at
        // the +z face.
        assert_eq!(full.gradient([-0.2, 3.0, 2.0], 2), v(0.5, 0.0, 0.0));
        let top = full.gradient([4.0, 3.0, 5.2], 3);
        assert!((top - v(0.0, 0.0, -1.0 / 6.0)).norm() < 1e-12, "{top:?}");
        // No channel past the fourth; texels that do not hold the grid: nothing anywhere.
        assert_eq!(full.gradient([-0.2, 3.0, 2.0], 4), zero);
        let short = MaskVolume::from_texels(grid, &[255u8; 16]);
        assert_eq!(short.sample([4.0, 3.0, 2.0]), [0.0; 4]);
        assert_eq!(short.gradient([-0.2, 3.0, 2.0], 0), zero);
        let plane = vec![255u8; 10 * 8 * 4];
        let few = MaskVolume::from_texels(grid, &plane.repeat(5));
        assert_eq!(few.sample([4.0, 3.0, 2.0]), [0.0; 4], "a slice missing");
        let uneven: Vec<Arc<[u8]>> = (0..6)
            .map(|k| Arc::from(&plane[..plane.len() - usize::from(k == 3)]))
            .collect();
        let uneven = MaskVolume::from_slices(grid, uneven);
        assert_eq!(
            uneven.sample([4.0, 3.0, 2.0]),
            [0.0; 4],
            "a slice too short"
        );
        assert_eq!(uneven.slice_texels(0), &[] as &[u8]);
    }

    #[test]
    fn mask_slices_are_shared_and_written_alone() {
        let native = NativeGrid {
            dims: [3, 2, 4],
            origin: v(0.0, 0.0, 0.0),
            axes: [v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)],
            spacing: [1.0, 1.0, 1.0],
        };
        let grid = MaskGrid::new(&native, &native.whole().unwrap(), [1, 1, 1]);
        let texels: Vec<u8> = (0..3 * 2 * 4 * 4).map(|i| i as u8).collect();
        let mask = MaskVolume::from_texels(grid, &texels);
        // Slice by slice, in memory order.
        let plane = 3 * 2 * 4;
        assert_eq!(mask.to_texels(), texels);
        assert_eq!(mask.slice_texels(2), &texels[2 * plane..3 * plane]);
        assert_eq!(mask.slice_texels(4), &[] as &[u8]);
        assert_eq!(mask.slab_texels(1..2), &texels[plane..2 * plane]);
        assert_eq!(mask.slab_texels(1..3), &texels[plane..3 * plane]);
        assert_eq!(mask.slab_texels(3..9), &texels[3 * plane..]);
        assert!(mask.slab_texels(5..9).is_empty());
        assert_eq!(MaskVolume::from_slices(grid, mask.slices.clone()), mask);
        // Channel c of texel (i, j, k): sampled where it was put.
        let at = |i: usize, j: usize, k: usize, c: usize| texels[((k * 2 + j) * 3 + i) * 4 + c];
        let sample = mask.sample([2.0, 1.0, 3.0]);
        assert_eq!(sample[1], f32::from(at(2, 1, 3, 1)) / 255.0);
        // A clone shares every slice; a write copies the slice it changes, and only it.
        let mut written = mask.clone();
        assert!((0..4).all(|k| written.shares_slice(&mask, k)));
        written.slice_mut(1).unwrap()[0] = 255;
        assert!(written.slice_mut(4).is_none());
        assert!(!written.shares_slice(&mask, 1));
        assert!([0, 2, 3].iter().all(|&k| written.shares_slice(&mask, k)));
        assert_eq!(written.slice_texels(1)[0], 255);
        assert_eq!(
            mask.slice_texels(1)[0],
            texels[plane],
            "the clone is left as it was"
        );
        assert!(!written.shares_slice(&mask, 4));
        // A slice nobody else holds is written in place.
        let before = written.slice_texels(1).as_ptr();
        written.slice_mut(1).unwrap()[1] = 255;
        assert_eq!(written.slice_texels(1).as_ptr(), before);
    }

    /// Step 1 quater (spec « vrt-rtplan » §4): the scenes (surfaces of the seed's structures and
    /// shells of its dose) of an orthographic camera byte for byte those drawn before the
    /// perspective camera — the digests were taken on the ray caster without it.
    #[test]
    fn orthographic_scenes_are_unchanged() {
        let ct = phantom();
        let masks = &seed_masks().masks;
        let size = (40, 40);
        let front = Camera3D::view(View::Anterior, ct, fsize(size));
        let turned = oblique(ct, size);
        let clear = transparent(ct);
        let all = seed_objects(&[CORPS, GTV, ANNEAU, LACUNAIRE]);
        let shells = dose_shells(&[95.0, 50.0], 0.5);
        let scene = Scene {
            overlay: Some(Overlay {
                volume: seed_dose(),
                params: &shells,
            }),
            surfaces: Some(Surfaces {
                masks,
                objects: &all,
            }),
        };
        let images = [
            raycast_scene(ct, &scene, &front, &clear, size),
            raycast_scene(ct, &scene, &turned, &params("bone", ct, 0.5), size),
            raycast_scene(ct, &scene, &turned, &params("mip", ct, 0.5), size),
        ];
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
        let picks = [front, turned].map(|camera| {
            let picks: Vec<Option<ScenePick>> = grid
                .iter()
                .map(|&p| pick_scene(ct, &scene, &camera, &clear, size, p))
                .collect();
            assert!(
                picks.iter().flatten().any(|p| p.hit == Hit::Surface(1)),
                "{picks:?}"
            );
            let mut bytes = pick_bytes(picks.iter().map(|p| p.map(|p| p.point)));
            for p in &picks {
                bytes.extend(format!("{:?};", p.map(|p| p.hit)).bytes());
            }
            digest(bytes)
        });
        assert_eq!(
            images.map(digest),
            [
                0x6408_b4c0_d866_06da,
                0xed1a_0457_de3c_4c78,
                0x8786_15d9_864b_7d2a,
            ]
        );
        assert_eq!(picks, [0xca6a_7fe0_078d_32aa, 0x281c_705b_e99f_d6c3]);
    }

    /// The beam's-eye view of the seed's AP beam (`beams::tests::seed_plan`) on a `size`
    /// canvas, 100 mm around its isocentre (0, 0, 64), from its source (0, −1000, 64).
    fn ap_beam_eye(size: (u32, u32)) -> Camera3D {
        let plan = seed_plan();
        let frame = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        Camera3D::beam_eye(&frame, BEV_MIN_HALF_MM, fsize(size))
    }

    #[test]
    fn scenes_in_perspective() {
        let ct = phantom();
        let masks = &seed_masks().masks;
        let clear = transparent(ct);
        let gtv = seed_objects(&[GTV]);
        let only_95 = dose_shells(&[95.0], 0.5);
        let scene = Scene {
            overlay: Some(Overlay {
                volume: seed_dose(),
                params: &only_95,
            }),
            surfaces: Some(Surfaces {
                masks,
                objects: &gtv,
            }),
        };
        // An eye 10⁶ mm in front of the anterior view: its image within ± 1 (the masks' and the
        // dose's lanes, crossings and lighting along nearly parallel rays).
        let size = (64, 64);
        let front = Camera3D::view(View::Anterior, ct, fsize(size));
        let far = from_afar(&front, 1e6);
        for p in [&clear, &params("bone", ct, 0.5), &params("mip", ct, 0.5)] {
            let flat = raycast_scene(ct, &scene, &front, p, size);
            let seen = raycast_scene(ct, &scene, &far, p, size);
            assert!(flat.as_chunks::<4>().0.iter().any(|c| c[..3] != [0, 0, 0]));
            assert!(worst(&flat, &seen) <= 1, "{}", worst(&flat, &seen));
        }
        // The beam's-eye view of AP, its central ray along y through (0, ·, 64): the GTV
        // entered at y = −30 and left at +30, the 95 % shell (18 mm) between, as in the
        // anterior view; picked at the GTV's front.
        let bev = ap_beam_eye(SIZE);
        let centre = (256.0, 256.0);
        let crossed = crossings_under(ct, &scene, &bev, &clear, SIZE, centre);
        let hits: Vec<Hit> = crossed.iter().map(|c| c.1).collect();
        let surface = Hit::Surface(0);
        assert_eq!(hits, [surface, Hit::Overlay, Hit::Overlay, surface]);
        for ((p, _), expected) in crossed.iter().zip([-30.0, -18.0, 18.0, 30.0]) {
            assert!((p.y - expected).abs() <= 0.3, "{crossed:?}");
            assert!(p.x.abs() < 1e-9 && (p.z - 64.0).abs() < 1e-9, "{p:?}");
        }
        let alone = surfaces(masks, &gtv);
        let pick = pick_scene(ct, &alone, &bev, &clear, SIZE, centre);
        assert_pick(pick, surface, v(0.0, -30.0, 64.0), 0.3, "beam's-eye view");
        let pick = pick_scene(ct, &scene, &bev, &clear, SIZE, centre);
        assert_pick(pick, surface, v(0.0, -30.0, 64.0), 0.3, "with the shells");
        // Off the axis, the GTV's front along the ray from the source.
        let (x, y, _) = bev.project(v(20.0, 0.0, 80.0), fsize(SIZE));
        let pick = pick_scene(ct, &alone, &bev, &clear, SIZE, (x, y)).unwrap();
        assert_eq!(pick.hit, surface);
        let eye = bev.eye.unwrap();
        let direction = bev.ray(x, y, fsize(SIZE)).direction;
        let along = (pick.point - eye).dot(direction);
        assert!((pick.point - eye - direction.scale(along)).norm() < 1e-6);
        let centre = v(0.0, 0.0, 64.0);
        let m = (centre - eye).dot(direction);
        let h2 = (centre - eye).dot(centre - eye) - m * m;
        let front = m - (30.0 * 30.0 - h2).sqrt();
        assert!((along - front).abs() <= 0.6, "{along} ≠ {front}");
    }

    #[test]
    #[ignore = "timing: cargo test -p oxideviewer-core --release raycast_scene_256_timing -- --ignored --nocapture"]
    fn raycast_scene_256_timing() {
        // The seed's CT (256 × 256 × 64, 1 × 1 × 2 mm) with its four closed structures (four
        // textures, 3.3 Mi texels) and its PET (64 × 64 × 32 voxels of 4 mm).
        let ct = phantom();
        let masks = &seed_masks().masks;
        let objects = seed_objects(&[CORPS, GTV, ANNEAU, LACUNAIRE]);
        let pet = volume_of(
            [64, 64, 32],
            [4.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 63.0),
            seed_suv,
        );
        // The default anterior view (the box fitted), the same view at the framing of the AP
        // beam's-eye view (100 mm around the isocentre on 512 pixels: every ray in the box), and
        // that beam's-eye view (perspective from (0, −1000, 64)).
        let bev = ap_beam_eye(SIZE);
        let framed = Camera3D { eye: None, ..bev };
        let cameras = [
            (
                "orthographic A",
                Camera3D::view(View::Anterior, ct, fsize(SIZE)),
            ),
            ("orthographic A, framed as the beam's-eye view", framed),
            ("beam's-eye view of AP", bev),
        ];
        for (name, cam) in cameras {
            for id in ["bone", "transparent", "mip"] {
                let params = match id {
                    "transparent" => transparent(ct),
                    _ => params(id, ct, 0.5),
                };
                for render in [None, Some(OverlayRender::Mip), Some(OverlayRender::Volume)] {
                    let p = render.map(hot);
                    let overlay = p.as_ref().map(|p| Overlay {
                        volume: &pet,
                        params: p,
                    });
                    for shown in [false, true] {
                        let scene = Scene {
                            overlay,
                            surfaces: shown.then_some(Surfaces {
                                masks,
                                objects: &objects,
                            }),
                        };
                        let start = std::time::Instant::now();
                        let image = raycast_scene(ct, &scene, &cam, &params, SIZE);
                        println!(
                            "raycast_scene 256 × 256 × 64 (1 × 1 × 2 mm) → 512 × 512, {name}, \
                             « {id} », overlay {render:?}, {} surfaces, 0.5 mm steps: {:?}",
                            if shown { 4 } else { 0 },
                            start.elapsed()
                        );
                        assert_eq!(image.len(), 512 * 512 * 4);
                    }
                }
            }
        }
    }
}
