//! Functional overlay of the 3D view (the PET or the dose of a CT): window, colour table, opacity,
//! foci threshold and isodose levels of a second volume that the reference ray caster samples
//! along the CT's rays, by its own patient geometry (`raycast::raycast_fused`, spec « vrt-tep-ct »
//! §1; the dose's isosurfaces: `raycast::raycast_scene`, spec « vrt-rt-seg-dose » §1).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::volume::Volume;

/// Opacity per mm of the « Volume » render at window output 1 above the threshold and opacity 1.
pub const OVERLAY_DENSITY: f32 = 0.5;
/// Most shells the « Isosurfaces » render draws (the highest levels).
pub const MAX_ISOSURFACES: usize = 8;
/// Opacity per traversal of a shell at overlay opacity 1 (`OverlayParams::shell_alpha`).
pub const ISOSURFACE_ALPHA: f32 = 0.5;

/// How the overlay is drawn on the CT's 3D image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverlayRender {
    /// Maximum of the overlay along the ray, coloured and blended on the CT's image exactly as
    /// the 2D fusion (`fusion::blend`): a projection, a focus behind bone stays visible.
    Mip,
    /// The overlay above the threshold as an emissive coloured volume composited with the CT in
    /// the same ray: a focus behind bone is hidden, one under translucent skin seen at its depth.
    Volume,
    /// A translucent lit shell per level of `OverlayParams::levels` (the dose's isodoses), crossed
    /// between two samples and composited in depth order with the CT and the surfaces, as the
    /// surfaces are (steps 4 ter to 6 ter of `raycast::raycast_scene`).
    Isosurfaces,
}

/// One shell of the « Isosurfaces » render: a level in modality values (Gy for a dose) and its
/// colour (`isodose::isodose_color` of its percentage).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IsoLevel {
    pub value: f64,
    pub rgb: [u8; 3],
}

/// Everything the ray caster needs to draw an overlay besides its volume.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayParams {
    pub render: OverlayRender,
    /// 256 RGBA entries (`Colormap::lut_rgba`).
    pub lut: Vec<u8>,
    /// Window, in modality values.
    pub lower: f64,
    pub upper: f64,
    /// Foci threshold, in modality values (within the window): start of the opacity ramp of the
    /// « Volume » render, and what a double-click picks in « MIP ».
    pub threshold: f64,
    /// 0–1, that of the 2D fusion.
    pub opacity: f64,
    /// Opacity per mm at window output 1 above the threshold and opacity 1 (`OVERLAY_DENSITY`).
    pub density: f32,
    /// Levels of the « Isosurfaces » render, from the highest (at most `MAX_ISOSURFACES` are
    /// drawn: `shell_levels`); empty for « MIP » and « Volume », which ignore them.
    pub levels: Vec<IsoLevel>,
}

impl OverlayParams {
    /// Opacity per traversal of a shell of the « Isosurfaces » render: the overlay's opacity
    /// clamped to `[0, 1]` (0 for NaN) × `ISOSURFACE_ALPHA`.
    pub fn shell_alpha(&self) -> f32 {
        let opacity = if self.opacity.is_nan() {
            0.0
        } else {
            self.opacity.clamp(0.0, 1.0)
        };
        opacity as f32 * ISOSURFACE_ALPHA
    }

    /// The levels the ray caster draws as shells: none unless the render is « Isosurfaces » with
    /// `shell_alpha` > 0; else those of finite value, from the highest (ties in their order), at
    /// most `MAX_ISOSURFACES` (the highest). The order of equal crossings (step 4 ter).
    pub fn shell_levels(&self) -> Vec<IsoLevel> {
        if self.render != OverlayRender::Isosurfaces || self.shell_alpha() <= 0.0 {
            return Vec::new();
        }
        let mut levels: Vec<IsoLevel> = self
            .levels
            .iter()
            .copied()
            .filter(|l| l.value.is_finite())
            .collect();
        levels.sort_by(|a, b| b.value.total_cmp(&a.value));
        levels.truncate(MAX_ISOSURFACES);
        levels
    }

    /// Colour and table opacity (0–1) of a value, the rule of `fusion::blend`: `None` for NaN and
    /// at or below `lower` (or without a whole table); else entry `round(t × 255)` of the table,
    /// `t = (v − lower) / (upper − lower)` clamped to `[0, 1]`.
    pub fn color(&self, v: f32) -> Option<[f32; 4]> {
        let x = f64::from(v);
        if x.is_nan() || x <= self.lower || self.lut.len() < 1024 {
            return None;
        }
        let t =
            ((x - self.lower) / (self.upper - self.lower).max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
        let i = (t * 255.0).round() as usize * 4;
        Some(std::array::from_fn(|k| f32::from(self.lut[i + k]) / 255.0))
    }

    /// Opacity per mm of a value in the « Volume » render: 0 at or below `threshold` (and where
    /// `color` is `None`); above, `min(1, density × opacity × table opacity × t)`,
    /// `t = (v − threshold) / (upper − threshold)` clamped to `[0, 1]` (1 when
    /// `upper ≤ threshold`: a step).
    pub fn alpha_per_mm(&self, v: f32) -> f32 {
        self.color(v).map_or(0.0, |c| self.alpha_per_mm_of(v, c[3]))
    }

    /// `alpha_per_mm` of a value whose `color` has table opacity `table_opacity` (the ray
    /// caster and the shader fetch the table once per sample).
    pub fn alpha_per_mm_of(&self, v: f32, table_opacity: f32) -> f32 {
        let x = f64::from(v);
        // A NaN value (or threshold) is transparent.
        if x.partial_cmp(&self.threshold) != Some(Ordering::Greater) {
            return 0.0;
        }
        let t = if self.upper > self.threshold {
            ((x - self.threshold) / (self.upper - self.threshold)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let a =
            f64::from(self.density) * self.opacity.clamp(0.0, 1.0) * f64::from(table_opacity) * t;
        if a.is_nan() {
            0.0
        } else {
            (a as f32).clamp(0.0, 1.0)
        }
    }
}

/// An overlay volume and how to draw it, sampled by `raycast_fused` / `pick_fused`.
#[derive(Debug, Clone, Copy)]
pub struct Overlay<'a> {
    pub volume: &'a Volume,
    pub params: &'a OverlayParams,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Vec3;
    use crate::isodose::{PRESET_STANDARD, isodose_color};
    use crate::vrt::camera::{Camera3D, View};
    use crate::vrt::raycast::tests::{
        Acquisition, close, crossings_under, dose_shells, params, phantom, pixel_of, seed_cone,
        seed_dose, transparent, v, volume_of,
    };
    use crate::vrt::raycast::{RenderParams, pick_scene, raycast_pixel_scene, raycast_scene};
    use crate::vrt::surface::{Hit, Scene};

    /// Device pixels of the seed table's images.
    const SIZE: (u32, u32) = (512, 512);
    /// The centre of the seed's dose cone (and of its 300 HU sphere).
    const CENTRE: Vec3 = Vec3::new(0.0, 0.0, 64.0);

    fn fsize(size: (u32, u32)) -> (f64, f64) {
        (f64::from(size.0), f64::from(size.1))
    }

    /// The scene of the seed's dose drawn by `p`.
    fn dose_scene(p: &OverlayParams) -> Scene<'_> {
        Scene {
            overlay: Some(Overlay {
                volume: seed_dose(),
                params: p,
            }),
            surfaces: None,
        }
    }

    /// The pixel of a `SIZE` image showing `at`, and the crossings along the ray through `at`.
    fn shells_at(
        scene: &Scene,
        camera: &Camera3D,
        ct: &RenderParams,
        at: Vec3,
    ) -> ([u8; 4], Vec<(Vec3, Hit)>) {
        let volume = phantom();
        let (x, y) = pixel_of(camera, at, SIZE);
        let pixel = raycast_pixel_scene(volume, scene, camera, ct, SIZE, x, y);
        let (px, py, _) = camera.project(at, fsize(SIZE));
        let crossed = crossings_under(volume, scene, camera, ct, SIZE, (px, py));
        (pixel, crossed)
    }

    #[track_caller]
    fn assert_colour(got: [u8; 4], expected: [u8; 3], label: &str) {
        let want = [expected[0], expected[1], expected[2], 255];
        assert!(close(got, want, 2), "{label}: {got:?} ≠ {expected:?} ± 2");
    }

    #[test]
    fn shell_alpha_is_half_the_opacity() {
        assert_eq!((MAX_ISOSURFACES, ISOSURFACE_ALPHA), (8, 0.5));
        let with = |opacity: f64| dose_shells(&PRESET_STANDARD, opacity).shell_alpha();
        assert_eq!(with(0.5), 0.25);
        assert_eq!(with(1.0), 0.5);
        // Opacity clamped to [0, 1]; NaN draws nothing.
        assert_eq!(with(1.5), 0.5);
        assert_eq!(with(-0.2), 0.0);
        assert_eq!(with(f64::NAN), 0.0);
        // The levels drawn: from the highest, finite, at most 8 (the highest); none for the
        // other renders or at opacity 0.
        let mut many = dose_shells(&[30.0, 107.0, 50.0, 10.0, 95.0, 20.0, 100.0], 0.5);
        many.levels.push(IsoLevel {
            value: f64::NAN,
            rgb: [1, 2, 3],
        });
        many.levels
            .extend(dose_shells(&[90.0, 80.0, 70.0], 0.5).levels);
        let drawn: Vec<f64> = many.shell_levels().iter().map(|l| l.value).collect();
        assert_eq!(drawn, [64.2, 60.0, 57.0, 54.0, 48.0, 42.0, 30.0, 18.0]);
        assert_eq!(many.shell_levels()[2].rgb, isodose_color(95.0));
        for render in [OverlayRender::Mip, OverlayRender::Volume] {
            let other = OverlayParams {
                render,
                ..many.clone()
            };
            assert!(other.shell_levels().is_empty(), "{render:?}");
        }
        assert!(dose_shells(&PRESET_STANDARD, 0.0).shell_levels().is_empty());
    }

    #[test]
    fn isosurface_95_is_a_sphere_of_18() {
        let ct = phantom();
        let clear = transparent(ct);
        let only_95 = dose_shells(&[95.0], 0.5);
        let scene = dose_scene(&only_95);
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        // Two traversals of 0.25: 0.4375 × orange lit face on, (1, 0.727, 0.25).
        let (pixel, crossed) = shells_at(&scene, &front, &clear, CENTRE);
        assert_colour(pixel, [112, 81, 28], "95 %");
        // The trilinear cone reaches 57 Gy 18 ± 0.1 mm from its apex, in front and behind.
        assert_eq!(crossed.len(), 2, "{crossed:?}");
        for ((p, hit), y) in crossed.iter().zip([-18.0, 18.0]) {
            assert_eq!(*hit, Hit::Overlay);
            assert!((p.y - y).abs() <= 0.1, "{p:?} ≠ y = {y}");
            assert!((*p - v(0.0, p.y, 64.0)).norm() < 1e-6, "{p:?}");
        }
        // Never picked at its entry: two traversals of 0.25 never reach ½.
        let (x, y, _) = front.project(CENTRE, fsize(SIZE));
        assert_eq!(pick_scene(ct, &scene, &front, &clear, SIZE, (x, y)), None);
    }

    #[test]
    fn eight_levels_composite_to_0_98() {
        let ct = phantom();
        let clear = transparent(ct);
        let eight = dose_shells(&PRESET_STANDARD, 0.5);
        let scene = dose_scene(&eight);
        // From the front: 16 shells on the ray (30 % at y = −96 … 107 % around the apex … 30 %
        // at y = 96), composited until 0.98, reached at the 14th: the back 50 % and 30 % are not.
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let (pixel, crossed) = shells_at(&scene, &front, &clear, CENTRE);
        assert_colour(pixel, [160, 188, 185], "front");
        assert_eq!(crossed.len(), 14, "{crossed:?}");
        let ys: Vec<f64> = crossed.iter().map(|(p, _)| p.y).collect();
        for (y, expected) in ys
            .iter()
            .zip([-96.0, -72.0, -48.0, -36.0, -24.0, -18.0, -12.0])
        {
            assert!((y - expected).abs() <= 0.5, "{ys:?}");
        }
        assert!(ys.windows(2).all(|w| w[0] < w[1]), "{ys:?}");
        // From above: the ray enters the dose grid at z = 122.5, where the dose is 36.75 Gy,
        // already within the 50 % and 30 % shells, and leaves it at z = 2.5 at 35.25 Gy: no shell
        // there, only the 12 of 70 % to 107 %.
        let above = Camera3D::view(View::Head, ct, fsize(SIZE));
        let (pixel, crossed) = shells_at(&scene, &above, &clear, CENTRE);
        assert_colour(pixel, [159, 196, 131], "above");
        assert_eq!(crossed.len(), 12, "{crossed:?}");
        let zs: Vec<f64> = crossed.iter().map(|(p, _)| p.z).collect();
        assert!(zs.iter().all(|z| (15.0..=113.0).contains(z)), "{zs:?}");
        for (z, expected) in zs.iter().zip([112.0, 100.0, 88.0, 82.0, 76.0]) {
            assert!((z - expected).abs() <= 0.5, "{zs:?}");
        }
        assert!(crossed.iter().all(|(_, hit)| *hit == Hit::Overlay));
    }

    #[test]
    fn level_above_the_maximum_draws_nothing() {
        let ct = phantom();
        // Above the trilinear apex (64.94 Gy), no level at all, or at opacity 0: the CT alone,
        // byte for byte, image and picks.
        let above = OverlayParams {
            levels: vec![IsoLevel {
                value: 70.0,
                rgb: [255, 255, 255],
            }],
            ..dose_shells(&[], 0.5)
        };
        let variants = [
            ("70 Gy", above),
            ("no level", dose_shells(&[], 0.5)),
            ("opacity 0", dose_shells(&PRESET_STANDARD, 0.0)),
        ];
        let size = (40, 40);
        let mut cam = Camera3D::view(View::Anterior, ct, fsize(size));
        cam.rotate(9.0, -6.0, fsize(size));
        let points = [(20.3, 19.8), (25.5, 15.2), (10.0, 33.0), (17.0, 22.0)];
        let shown = dose_shells(&PRESET_STANDARD, 0.5);
        for id in ["bone", "transparent", "skin", "mip", "minip"] {
            let params = match id {
                "transparent" => transparent(ct),
                _ => params(id, ct, 1.0),
            };
            let alone = Scene::default();
            let image = raycast_scene(ct, &alone, &cam, &params, size);
            let picks: Vec<_> = points
                .iter()
                .map(|&q| pick_scene(ct, &alone, &cam, &params, size, q))
                .collect();
            for (name, p) in &variants {
                let scene = dose_scene(p);
                let label = format!("{id} {name}");
                assert!(
                    raycast_scene(ct, &scene, &cam, &params, size) == image,
                    "{label}"
                );
                let with: Vec<_> = points
                    .iter()
                    .map(|&q| pick_scene(ct, &scene, &cam, &params, size, q))
                    .collect();
                assert_eq!(with, picks, "{label}");
            }
            // Not vacuous: the shells do show (in « Peau », the opaque skin hides them).
            if id != "skin" {
                let drawn = raycast_scene(ct, &dose_scene(&shown), &cam, &params, size);
                assert!(drawn != image, "{id}");
            }
        }
    }

    #[test]
    fn nan_dose_crosses_nothing() {
        // The cone with no dose (NaN) within 10 mm of its apex: the samples of the trilinear
        // dose go from below 61 Gy straight to NaN, never a crossing of 61 Gy (a NaN is neither
        // below nor above a level); the 57 Gy shell, between finite values, stays.
        let core = volume_of(
            [80, 80, 40],
            [3.0; 3],
            Acquisition::AxialUp,
            v(0.0, 0.0, 62.5),
            |p| {
                if (p - CENTRE).norm() < 10.0 {
                    f32::NAN
                } else {
                    seed_cone(p)
                }
            },
        );
        let ct = phantom();
        let clear = transparent(ct);
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let (x, y, _) = front.project(CENTRE, fsize(SIZE));
        let at = (x, y);
        let crossed = |dose: &Volume, percent: &[f64]| {
            let p = dose_shells(percent, 0.5);
            let scene = Scene {
                overlay: Some(Overlay {
                    volume: dose,
                    params: &p,
                }),
                surfaces: None,
            };
            crossings_under(ct, &scene, &front, &clear, SIZE, at).len()
        };
        let level_61 = 61.0 / 60.0 * 100.0;
        assert_eq!(crossed(&core, &[level_61]), 0);
        assert_eq!(crossed(seed_dose(), &[level_61]), 2, "not vacuous");
        assert_eq!(crossed(&core, &[level_61, 95.0]), 2);
        let p = dose_shells(&[level_61], 0.5);
        let scene = Scene {
            overlay: Some(Overlay {
                volume: &core,
                params: &p,
            }),
            surfaces: None,
        };
        let (px, py) = pixel_of(&front, CENTRE, SIZE);
        let alone = raycast_pixel_scene(ct, &Scene::default(), &front, &clear, SIZE, px, py);
        assert_eq!(
            raycast_pixel_scene(ct, &scene, &front, &clear, SIZE, px, py),
            alone
        );
    }

    #[test]
    fn dose_pick_reaches_half_at_the_70_shell() {
        let ct = phantom();
        let eight = dose_shells(&PRESET_STANDARD, 0.5);
        let scene = dose_scene(&eight);
        let front = Camera3D::view(View::Anterior, ct, fsize(SIZE));
        let (x, y, _) = front.project(CENTRE, fsize(SIZE));
        // 0.25, 0.4375, then 0.578 at the third shell, 70 % (42 Gy, 48 mm from the apex); in
        // « Os » too, the water in front of it being transparent there.
        for (name, ct_params) in [
            ("transparent", transparent(ct)),
            ("bone", params("bone", ct, 0.5)),
        ] {
            let pick = pick_scene(ct, &scene, &front, &ct_params, SIZE, (x, y))
                .unwrap_or_else(|| panic!("{name}: nothing picked"));
            assert_eq!(pick.hit, Hit::Overlay, "{name}");
            assert!(
                (pick.point - v(0.0, -48.0, 64.0)).norm() <= 0.5,
                "{name}: {pick:?}"
            );
        }
    }
}
