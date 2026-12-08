//! Transfer functions (HU → colour and opacity per mm of ray), the project's CT presets and the
//! weight of a sample in a DRR's radiological path length.

use crate::image::{VoiFunction, VoiWindow};
use serde::{Deserialize, Serialize};

/// One control point: colour and opacity (per mm of ray) at a HU value.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TfPoint {
    pub hu: f32,
    pub rgb: [u8; 3],
    pub opacity: f32,
}

/// Piecewise linear function of the HU, constant beyond its first and last points.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TransferFunction {
    pub points: Vec<TfPoint>,
}

impl TransferFunction {
    /// `[r, g, b, opacity per mm]`, colours in 0–1.
    pub fn eval(&self, hu: f32) -> [f32; 4] {
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            return [0.0; 4];
        };
        let at = |p: &TfPoint| {
            [
                f32::from(p.rgb[0]) / 255.0,
                f32::from(p.rgb[1]) / 255.0,
                f32::from(p.rgb[2]) / 255.0,
                p.opacity,
            ]
        };
        if hu.is_nan() || hu <= first.hu {
            return at(first);
        }
        if hu >= last.hu {
            return at(last);
        }
        let i = self.points.partition_point(|p| p.hu <= hu);
        let (a, b) = (&self.points[i - 1], &self.points[i]);
        let t = (hu - a.hu) / (b.hu - a.hu);
        let (ca, cb) = (at(a), at(b));
        std::array::from_fn(|k| ca[k] + (cb[k] - ca[k]) * t)
    }

    /// The same function with every point moved by `hu`.
    pub fn shifted(&self, hu: f32) -> TransferFunction {
        TransferFunction {
            points: self
                .points
                .iter()
                .map(|p| TfPoint {
                    hu: p.hu + hu,
                    ..*p
                })
                .collect(),
        }
    }
}

/// How rays are accumulated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Composite,
    Mip,
    MinIp,
    /// Digitally reconstructed radiograph (spec « vrt-rtplan » §5): the radiological path length
    /// along the ray (mm of water, `drr_weight` × step summed), through a window in mm; picked
    /// and composited with the overlays and surfaces as the MIP.
    Drr,
}

/// Phong shading parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Shading {
    pub ambient: f32,
    pub diffuse: f32,
    pub specular: f32,
    pub shininess: f32,
    pub enabled: bool,
}

impl Default for Shading {
    fn default() -> Self {
        Shading {
            ambient: 0.25,
            diffuse: 0.7,
            specular: 0.25,
            shininess: 24.0,
            enabled: true,
        }
    }
}

impl Shading {
    /// Phong of colour `c` under a light from the observer (light and half vector toward it),
    /// `n_l` the cosine between the normal (facing the observer) and that light:
    /// `c × (ambient + diffuse × n·l) + specular × (n·l)^shininess`, clamped to 0–1.
    pub(crate) fn light(&self, c: [f32; 3], n_l: f32) -> [f32; 3] {
        let diffuse = self.ambient + self.diffuse * n_l;
        let specular = self.specular * n_l.powf(self.shininess);
        c.map(|x| (x * diffuse + specular).clamp(0.0, 1.0))
    }
}

/// A named rendering setup.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub mode: Mode,
    pub tf: TransferFunction,
    /// Window of the MIP / MinIP modes (HU), of the DRR (mm of water).
    pub voi: Option<VoiWindow>,
    pub shading: Shading,
}

fn tf(points: &[(f32, u32, f32)]) -> TransferFunction {
    TransferFunction {
        points: points
            .iter()
            .map(|&(hu, hex, opacity)| TfPoint {
                hu,
                rgb: [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8],
                opacity,
            })
            .collect(),
    }
}

fn composite(id: &'static str, name: &'static str, points: &[(f32, u32, f32)]) -> Preset {
    Preset {
        id,
        name,
        mode: Mode::Composite,
        tf: tf(points),
        voi: None,
        shading: Shading::default(),
    }
}

fn projection(id: &'static str, name: &'static str, mode: Mode, center: f64, width: f64) -> Preset {
    Preset {
        id,
        name,
        mode,
        tf: tf(&[(-3024.0, 0x000000, 0.0), (3071.0, 0xffffff, 0.0)]),
        voi: Some(VoiWindow {
            center,
            width,
            function: VoiFunction::Linear,
        }),
        shading: Shading::default(),
    }
}

/// The nine presets, in menu order.
pub fn presets() -> Vec<Preset> {
    let mut lung = composite(
        "lung",
        "Poumon",
        &[
            (-3024.0, 0x000000, 0.0),
            (-1000.0, 0x000000, 0.0),
            (-900.0, 0x5070c0, 0.02),
            (-600.0, 0xd0a090, 0.08),
            (-400.0, 0xd0a090, 0.0),
        ],
    );
    lung.shading.enabled = false;
    vec![
        composite(
            "bone",
            "Os",
            &[
                (-3024.0, 0x000000, 0.0),
                (150.0, 0x8c3c1e, 0.0),
                (300.0, 0xd8b48c, 0.35),
                (700.0, 0xf2e6d2, 0.8),
                (3000.0, 0xffffff, 0.85),
            ],
        ),
        composite(
            "skin",
            "Peau",
            &[
                (-3024.0, 0x000000, 0.0),
                (-800.0, 0x000000, 0.0),
                (-600.0, 0xc88c64, 0.6),
                (3000.0, 0xf0c8a0, 0.6),
            ],
        ),
        composite(
            "soft",
            "Tissus mous",
            &[
                (-3024.0, 0x000000, 0.0),
                (-200.0, 0x000000, 0.0),
                (0.0, 0xc05040, 0.05),
                (80.0, 0xf0a080, 0.15),
                (300.0, 0xffffff, 0.6),
            ],
        ),
        composite(
            "muscle_bone",
            "Muscles et os",
            &[
                (-3024.0, 0x000000, 0.0),
                (-100.0, 0x000000, 0.0),
                (40.0, 0xb03828, 0.15),
                (150.0, 0xc04030, 0.2),
                (250.0, 0xe8d8c0, 0.6),
                (3000.0, 0xffffff, 0.8),
            ],
        ),
        composite(
            "angio",
            "Angiographie",
            &[
                (-3024.0, 0x000000, 0.0),
                (100.0, 0x000000, 0.0),
                (180.0, 0xc01810, 0.1),
                (300.0, 0xff6040, 0.6),
                (600.0, 0xfff0e0, 0.8),
            ],
        ),
        lung,
        projection("mip", "MIP", Mode::Mip, 40.0, 400.0),
        projection("minip", "MinIP", Mode::MinIp, -700.0, 600.0),
        // Window in mm of water: [0, 399] mm.
        projection("drr", "DRR", Mode::Drr, 200.0, 400.0),
    ]
}

/// The four MR presets, in menu order; abscissae in units of the volume's reference intensity
/// (`Preset::scaled`).
fn mr_presets() -> Vec<Preset> {
    let mut mip = projection("mr_mip", "MIP", Mode::Mip, 0.5, 1.0);
    mip.tf = tf(&[(0.0, 0x000000, 0.0), (4.0, 0xffffff, 0.0)]);
    vec![
        composite(
            "mr_soft",
            "IRM volume",
            &[
                (0.0, 0x000000, 0.0),
                (0.10, 0x000000, 0.0),
                (0.25, 0x8a6a5a, 0.03),
                (0.60, 0xd8b8a0, 0.12),
                (1.0, 0xfff4e8, 0.35),
                (4.0, 0xffffff, 0.35),
            ],
        ),
        composite(
            "mr_skin",
            "IRM surface",
            &[
                (0.0, 0x000000, 0.0),
                (0.08, 0x000000, 0.0),
                (0.15, 0xc88c64, 0.6),
                (4.0, 0xf0c8a0, 0.6),
            ],
        ),
        composite(
            "mr_bright",
            "IRM hypersignaux",
            &[
                (0.0, 0x000000, 0.0),
                (0.55, 0x000000, 0.0),
                (0.75, 0xff6040, 0.3),
                (1.0, 0xfff0e0, 0.8),
                (4.0, 0xffffff, 0.8),
            ],
        ),
        mip,
    ]
}

/// The preset with this id (CT or MR).
pub fn preset(id: &str) -> Option<Preset> {
    presets()
        .into_iter()
        .chain(mr_presets())
        .find(|p| p.id == id)
}

/// Modalities the 3D view renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modality3d {
    Ct,
    Mr,
}

impl Modality3d {
    /// `"CT"` / `"MR"`, trimmed, case ignored.
    pub fn from_dicom(modality: &str) -> Option<Modality3d> {
        let m = modality.trim();
        if m.eq_ignore_ascii_case("CT") {
            Some(Modality3d::Ct)
        } else if m.eq_ignore_ascii_case("MR") {
            Some(Modality3d::Mr)
        } else {
            None
        }
    }
}

/// The presets offered for a modality, in menu order.
pub fn presets_for(modality: Modality3d) -> Vec<Preset> {
    match modality {
        Modality3d::Ct => presets(),
        Modality3d::Mr => mr_presets(),
    }
}

/// The preset a modality opens with.
pub fn default_preset(modality: Modality3d) -> &'static str {
    match modality {
        Modality3d::Ct => "bone",
        Modality3d::Mr => "mr_soft",
    }
}

/// The modality a preset belongs to.
pub fn preset_modality(id: &str) -> Option<Modality3d> {
    if presets().iter().any(|p| p.id == id) {
        Some(Modality3d::Ct)
    } else if mr_presets().iter().any(|p| p.id == id) {
        Some(Modality3d::Mr)
    } else {
        None
    }
}

impl Preset {
    /// An MR preset in absolute values: every abscissa and the window's centre and width times
    /// `h` (a reference intensity: finite and positive); opacities, colours, mode and shading
    /// unchanged.
    pub fn scaled(&self, h: f32) -> Preset {
        debug_assert!(h.is_finite() && h > 0.0, "reference intensity {h}");
        let mut p = self.clone();
        for q in &mut p.tf.points {
            q.hu *= h;
        }
        if let Some(v) = &mut p.voi {
            v.center *= f64::from(h);
            v.width *= f64::from(h);
        }
        p
    }
}

/// A transfer function baked on a regular HU grid, `rgba` holding `n` × 4 floats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lut {
    pub min_hu: f32,
    pub max_hu: f32,
    pub rgba: Vec<f32>,
}

/// `n` regular entries from the first point − 1 HU to the last point + 1 HU; opacity multiplied by
/// `opacity_scale` and capped at 1 (the step correction is applied per sample, later).
pub fn bake_lut(tf: &TransferFunction, opacity_scale: f32, n: usize) -> Lut {
    let n = n.max(2);
    let (min_hu, max_hu) = match (tf.points.first(), tf.points.last()) {
        (Some(a), Some(b)) => (a.hu - 1.0, b.hu + 1.0),
        _ => (-1.0, 1.0),
    };
    let mut rgba = Vec::with_capacity(n * 4);
    for i in 0..n {
        let hu = min_hu + (max_hu - min_hu) * i as f32 / (n - 1) as f32;
        let mut e = tf.eval(hu);
        e[3] = (e[3] * opacity_scale).clamp(0.0, 1.0);
        rgba.extend_from_slice(&e);
    }
    Lut {
        min_hu,
        max_hu,
        rgba,
    }
}

/// Linear interpolation between the two neighbouring entries, clamped at both ends.
pub fn lut_sample(lut: &Lut, hu: f32) -> [f32; 4] {
    let n = lut.rgba.len() / 4;
    if n == 0 {
        return [0.0; 4];
    }
    let span = lut.max_hu - lut.min_hu;
    let x = if span > 0.0 && !hu.is_nan() {
        ((hu - lut.min_hu) / span).clamp(0.0, 1.0) * (n - 1) as f32
    } else {
        0.0
    };
    let i0 = (x.floor() as usize).min(n - 1);
    let i1 = (i0 + 1).min(n - 1);
    let t = x - i0 as f32;
    std::array::from_fn(|k| {
        let a = lut.rgba[i0 * 4 + k];
        let b = lut.rgba[i1 * 4 + k];
        a + (b - a) * t
    })
}

/// Opacity of a ray step of `step_mm`, from an opacity per mm: `1 − (1 − a)^step`.
pub fn corrected_alpha(alpha_per_mm: f32, step_mm: f32) -> f32 {
    1.0 - (1.0 - alpha_per_mm).powf(step_mm)
}

/// Step 5 quater (spec « vrt-rtplan » §5): weight of a sample of `hu` in a DRR's radiological
/// path length, `max(0, 1 + (HU − shift) / 1000)` — the relative electron density, linear: air 0,
/// water 1, 300 HU 1.3, 1000 HU 2; a `shift` of +1000 HU counts the positive HU only (a « bony »
/// DRR). NaN: 0 (the sample is ignored).
pub fn drr_weight(hu: f32, shift: f32) -> f32 {
    if hu.is_nan() {
        return 0.0;
    }
    (1.0 + (hu - shift) / 1000.0).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_points() -> TransferFunction {
        tf(&[(0.0, 0x000000, 0.0), (100.0, 0xff0000, 1.0)])
    }

    #[test]
    fn tf_interpolates_and_clamps() {
        let f = two_points();
        let mid = f.eval(50.0);
        assert!((mid[0] - 0.5).abs() < 1e-6 && (mid[3] - 0.5).abs() < 1e-6);
        assert_eq!(f.eval(-500.0), [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(f.eval(500.0), [1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn shift_moves_every_point() {
        let f = two_points().shifted(30.0);
        assert_eq!(f.points[0].hu, 30.0);
        assert_eq!(f.points[1].hu, 130.0);
        assert!((f.eval(80.0)[3] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn lut_matches_eval() {
        for p in presets() {
            let lut = bake_lut(&p.tf, 1.0, 65536); // kinks: error <= slope x bin
            let mut hu = -1500.0f32;
            for _ in 0..100 {
                hu += 47.3;
                let (a, b) = (lut_sample(&lut, hu), p.tf.eval(hu));
                for k in 0..4 {
                    assert!((a[k] - b[k]).abs() < 1e-3, "{} {hu} {k}", p.id);
                }
            }
        }
    }

    #[test]
    fn lut_scales_and_caps_opacity() {
        let lut = bake_lut(&two_points(), 3.0, 256);
        assert_eq!(lut_sample(&lut, 500.0)[3], 1.0);
        assert!((lut_sample(&lut, 10.0)[3] - 0.3).abs() < 2e-3);
        assert_eq!(lut_sample(&lut, -5000.0), lut_sample(&lut, lut.min_hu));
    }

    #[test]
    fn opacity_correction_composes() {
        for a in [0.05f32, 0.3, 0.85] {
            let half = corrected_alpha(a, 0.5);
            let two = 1.0 - (1.0 - half) * (1.0 - half);
            assert!((two - corrected_alpha(a, 1.0)).abs() < 1e-6);
        }
        assert!((corrected_alpha(0.4, 1.0) - 0.4).abs() < 1e-6);
    }

    #[test]
    fn nine_presets() {
        let all = presets();
        let ids: Vec<_> = all.iter().map(|p| p.id).collect();
        assert_eq!(
            ids,
            [
                "bone",
                "skin",
                "soft",
                "muscle_bone",
                "angio",
                "lung",
                "mip",
                "minip",
                "drr"
            ]
        );
        for p in &all {
            assert!(!p.name.is_empty());
            assert!(
                p.tf.points.windows(2).all(|w| w[0].hu < w[1].hu),
                "{}",
                p.id
            );
            assert!(p.tf.points.iter().all(|q| (0.0..=1.0).contains(&q.opacity)));
            assert_eq!(p.voi.is_some(), p.mode != Mode::Composite, "{}", p.id);
            assert_eq!(preset(p.id).as_ref(), Some(p));
        }
        assert!(preset("nope").is_none());
        assert!(!preset("lung").unwrap().shading.enabled);
        assert!(preset("bone").unwrap().shading.enabled);
        // « DRR »: a projection whose window is in mm of water, centre 200, width 400.
        let drr = preset("drr").unwrap();
        assert_eq!((drr.name, drr.mode), ("DRR", Mode::Drr));
        assert_eq!(
            drr.voi,
            Some(VoiWindow {
                center: 200.0,
                width: 400.0,
                function: VoiFunction::Linear,
            })
        );
    }

    #[test]
    fn drr_weights() {
        // Relative electron density, linear: air 0, water 1, 300 HU 1.3, 1000 HU 2; never
        // negative.
        assert_eq!(drr_weight(-1000.0, 0.0), 0.0);
        assert_eq!(drr_weight(-3024.0, 0.0), 0.0);
        assert_eq!(drr_weight(0.0, 0.0), 1.0);
        assert!((drr_weight(300.0, 0.0) - 1.3).abs() < 1e-6);
        assert_eq!(drr_weight(1000.0, 0.0), 2.0);
        // A shift of +1000 HU: only the positive HU count.
        assert!((drr_weight(300.0, 1000.0) - 0.3).abs() < 1e-6);
        assert_eq!(drr_weight(0.0, 1000.0), 0.0);
        assert_eq!(drr_weight(-500.0, 1000.0), 0.0);
        assert_eq!(drr_weight(1000.0, 1000.0), 1.0);
        // NaN is ignored.
        assert_eq!(drr_weight(f32::NAN, 0.0), 0.0);
        assert_eq!(drr_weight(f32::NAN, 1000.0), 0.0);
    }

    #[test]
    fn bone_hides_water_and_shows_bone() {
        let bone = preset("bone").unwrap().tf;
        assert_eq!(bone.eval(0.0)[3], 0.0);
        assert_eq!(bone.eval(-500.0)[3], 0.0);
        assert!(bone.eval(1000.0)[3] > 0.5);
    }

    #[test]
    fn skin_shows_the_body_surface() {
        let skin = preset("skin").unwrap().tf;
        assert!(skin.eval(0.0)[3] > 0.3);
        assert_eq!(skin.eval(-1000.0)[3], 0.0);
    }

    #[test]
    fn mr_presets_are_listed_for_mr_only() {
        let ct: Vec<_> = presets_for(Modality3d::Ct).iter().map(|p| p.id).collect();
        let all: Vec<_> = presets().iter().map(|p| p.id).collect();
        assert_eq!(ct, all);
        let mr = presets_for(Modality3d::Mr);
        let ids: Vec<_> = mr.iter().map(|p| p.id).collect();
        assert_eq!(ids, ["mr_soft", "mr_skin", "mr_bright", "mr_mip"]);
        assert!(
            mr.iter()
                .all(|p| !matches!(p.mode, Mode::Drr | Mode::MinIp))
        );
        assert_eq!(default_preset(Modality3d::Mr), "mr_soft");
        assert_eq!(default_preset(Modality3d::Ct), "bone");
        assert_eq!(preset_modality("bone"), Some(Modality3d::Ct));
        assert_eq!(preset_modality("mr_skin"), Some(Modality3d::Mr));
        assert_eq!(preset_modality("nope"), None);
        assert!(preset("mr_bright").is_some());
        assert_eq!(Modality3d::from_dicom(" mr "), Some(Modality3d::Mr));
        assert_eq!(Modality3d::from_dicom("CT"), Some(Modality3d::Ct));
        assert_eq!(Modality3d::from_dicom("PT"), None);
    }

    #[test]
    fn scaled_multiplies_positions_and_window() {
        let base = preset("mr_soft").unwrap();
        let s = base.scaled(1200.0);
        assert_eq!(s.tf.points[2].hu, 300.0);
        for (a, b) in base.tf.points.iter().zip(&s.tf.points) {
            assert_eq!((a.opacity, a.rgb), (b.opacity, b.rgb));
        }
        assert_eq!((s.mode, s.shading), (base.mode, base.shading));
        let mip = preset("mr_mip").unwrap().scaled(1200.0).voi.unwrap();
        assert_eq!((mip.center, mip.width), (600.0, 1200.0));
    }

    #[test]
    fn ct_presets_are_unchanged() {
        // (id, [(hu, hex, opacity)]); the three projections hold the two-point ramp.
        let ramp: &[(f32, u32, f32)] = &[(-3024.0, 0, 0.0), (3071.0, 0xffffff, 0.0)];
        type Row = (f32, u32, f32);
        let frozen: Vec<(&str, Vec<Row>)> = vec![
            (
                "bone",
                vec![
                    (-3024.0, 0, 0.0),
                    (150.0, 0x8c3c1e, 0.0),
                    (300.0, 0xd8b48c, 0.35),
                    (700.0, 0xf2e6d2, 0.8),
                    (3000.0, 0xffffff, 0.85),
                ],
            ),
            (
                "skin",
                vec![
                    (-3024.0, 0, 0.0),
                    (-800.0, 0, 0.0),
                    (-600.0, 0xc88c64, 0.6),
                    (3000.0, 0xf0c8a0, 0.6),
                ],
            ),
            (
                "soft",
                vec![
                    (-3024.0, 0, 0.0),
                    (-200.0, 0, 0.0),
                    (0.0, 0xc05040, 0.05),
                    (80.0, 0xf0a080, 0.15),
                    (300.0, 0xffffff, 0.6),
                ],
            ),
            (
                "muscle_bone",
                vec![
                    (-3024.0, 0, 0.0),
                    (-100.0, 0, 0.0),
                    (40.0, 0xb03828, 0.15),
                    (150.0, 0xc04030, 0.2),
                    (250.0, 0xe8d8c0, 0.6),
                    (3000.0, 0xffffff, 0.8),
                ],
            ),
            (
                "angio",
                vec![
                    (-3024.0, 0, 0.0),
                    (100.0, 0, 0.0),
                    (180.0, 0xc01810, 0.1),
                    (300.0, 0xff6040, 0.6),
                    (600.0, 0xfff0e0, 0.8),
                ],
            ),
            (
                "lung",
                vec![
                    (-3024.0, 0, 0.0),
                    (-1000.0, 0, 0.0),
                    (-900.0, 0x5070c0, 0.02),
                    (-600.0, 0xd0a090, 0.08),
                    (-400.0, 0xd0a090, 0.0),
                ],
            ),
            ("mip", ramp.to_vec()),
            ("minip", ramp.to_vec()),
            ("drr", ramp.to_vec()),
        ];
        let all = presets();
        assert_eq!(all.len(), frozen.len());
        for (p, (id, pts)) in all.iter().zip(&frozen) {
            assert_eq!(p.id, *id);
            assert_eq!(p.tf, tf(pts), "{id}");
        }
    }
}
