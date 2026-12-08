//! Activity in the segments of a PET and an estimate of the absorbed dose they receive, from
//! one PET (a single time point).
//!
//! **Activity.** In a PET of `BQML` units, each voxel is an activity concentration (Bq/ml) at
//! the time its images are decay corrected to (`DecayCorrection`): the start of the series
//! (`START`) or the injection (`ADMIN`). [`segment_activities`] adds up the voxels of each
//! segment; [`physical_activity`] gives the activity really present at the start of the series.
//!
//! **Dose.** A single time point says nothing of how the activity came and goes; the estimate
//! is the textbook one, every assumption stated where it is shown:
//! - an uptake rising linearly from nothing at the injection to the activity `A(t)` measured
//!   at the start of the series, `t` after it, then a mono-exponential clearance of effective
//!   decay constant λeff = ln 2 / Tphys + ln 2 / Tbio (Tbio, the biological half-life, given by
//!   the user; none: the activity only decays);
//! - time-integrated activity Ã = A(t) · (t / 2 + 1 / λeff): the triangle of the uptake, then
//!   the tail. A faster clearance always gives a smaller dose. Never extrapolated back to the
//!   injection along the clearance (A(t) · e^(λeff · t) / λeff): with a short Tbio that
//!   assumes a huge activity at the injection, and the dose grows without bound as Tbio
//!   shortens;
//! - absorbed dose D = Ã · E / m: the energy of the non-penetrating emissions (positrons,
//!   electrons) deposited where it is emitted (local deposition, absorbed fraction 1), the
//!   photons (511 keV annihilation, gammas) and the cross-irradiation from other regions left
//!   out; `m` = volume × density.
//!
//! The radionuclide is recognised by its half-life (`RadionuclideHalfLife`, which every PET
//! carries) within [`HALF_LIFE_TOLERANCE`]; the default biological half-life comes from the
//! radiopharmaceutical's name ([`default_biological_half_life`]). These are orders of
//! magnitude for a reading, never a treatment planning dosimetry.

use crate::seg::Labelmap;

/// Energy of 1 MeV, in joules.
pub const MEV_J: f64 = 1.602_176_634e-13;

/// Relative difference within which a half-life names a radionuclide.
pub const HALF_LIFE_TOLERANCE: f64 = 0.01;

/// Density of soft tissue assumed by default, in g/ml.
pub const DEFAULT_DENSITY_G_ML: f64 = 1.0;

/// A positron emitter (and Y-90, imaged by PET) and what the dose estimate needs of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radionuclide {
    /// `F-18`, `Ga-68`…
    pub id: &'static str,
    pub half_life_s: f64,
    /// Mean energy of the non-penetrating emissions per decay (β⁺, β⁻ kinetic energy, conversion
    /// and Auger electrons), in MeV.
    pub energy_mev: f64,
}

/// The radionuclides recognised, with their physical half-lives and the mean energy of their
/// non-penetrating emissions per decay (ICRP Publication 107 / NNDC data, rounded: mean β
/// energy × yield, plus conversion and Auger electrons where they count).
pub const RADIONUCLIDES: &[Radionuclide] = &[
    Radionuclide {
        id: "F-18",
        half_life_s: 6586.2,
        energy_mev: 0.2420,
    },
    Radionuclide {
        id: "Ga-68",
        half_life_s: 4062.6,
        energy_mev: 0.7391,
    },
    Radionuclide {
        id: "C-11",
        half_life_s: 1221.8,
        energy_mev: 0.3848,
    },
    Radionuclide {
        id: "N-13",
        half_life_s: 597.9,
        energy_mev: 0.4908,
    },
    Radionuclide {
        id: "O-15",
        half_life_s: 122.24,
        energy_mev: 0.7346,
    },
    Radionuclide {
        id: "Rb-82",
        half_life_s: 75.45,
        energy_mev: 1.409,
    },
    Radionuclide {
        id: "Cu-64",
        half_life_s: 45_720.0,
        energy_mev: 0.1279,
    },
    Radionuclide {
        id: "Zr-89",
        half_life_s: 282_276.0,
        energy_mev: 0.0956,
    },
    Radionuclide {
        id: "I-124",
        half_life_s: 360_806.0,
        energy_mev: 0.1940,
    },
    Radionuclide {
        id: "Y-90",
        half_life_s: 230_580.0,
        energy_mev: 0.9329,
    },
];

/// The radionuclide of `half_life_s` (within [`HALF_LIFE_TOLERANCE`]), if one is known.
pub fn identify(half_life_s: f64) -> Option<&'static Radionuclide> {
    if !(half_life_s.is_finite() && half_life_s > 0.0) {
        return None;
    }
    RADIONUCLIDES
        .iter()
        .find(|r| ((half_life_s - r.half_life_s) / r.half_life_s).abs() <= HALF_LIFE_TOLERANCE)
}

/// The radionuclide named `id` (`F-18`…).
pub fn radionuclide(id: &str) -> Option<&'static Radionuclide> {
    RADIONUCLIDES.iter().find(|r| r.id == id)
}

/// Where the default biological half-life comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiologicalDefault {
    /// What the radiopharmaceutical was recognised as (`FDG`, `PSMA`…), `None` when it was not.
    pub tracer: Option<&'static str>,
    /// In hours; `None`: no biological clearance (the tracer stays where it is taken up).
    pub half_life_h: Option<f64>,
}

/// Default biological half-life in a lesion, from the radiopharmaceutical's name (case and
/// punctuation ignored): orders of magnitude of lesion retention reported for each family,
/// to be adjusted by the reader:
/// - FDG, fluoride (NaF), choline, FLT, FES, DOPA: none (metabolic trapping, bone uptake);
/// - PSMA ligands: 100 h; somatostatin analogues (DOTATATE, DOTATOC, DOTANOC): 160 h (the
///   tumour effective half-lives of their ¹⁷⁷Lu forms, ≈ 60 and 80 h, without the physical
///   decay of ¹⁷⁷Lu);
/// - FAPI: 10 h (fast washout from tumours);
/// - anything else: none.
pub fn default_biological_half_life(radiopharmaceutical: &str) -> BiologicalDefault {
    let name: String = radiopharmaceutical
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    const FAMILIES: &[(&str, &[&str], Option<f64>)] = &[
        (
            "PSMA",
            &["PSMA", "PYL", "PIFLUFOLASTAT", "GOZETOTIDE"],
            Some(100.0),
        ),
        (
            "SSTR",
            &[
                "DOTATATE",
                "DOTATOC",
                "DOTANOC",
                "DOTATE",
                "EDOTREOTIDE",
                "OXODOTREOTIDE",
            ],
            Some(160.0),
        ),
        ("FAPI", &["FAPI"], Some(10.0)),
        (
            "FDG",
            &["FDG", "FLUORODEOXYGLUCOSE", "FLUDEOXYGLUCOSE"],
            None,
        ),
        ("NaF", &["NAF", "FLUORIDE"], None),
        ("Choline", &["CHOLINE", "FCH"], None),
        ("FLT", &["FLT", "FLUOROTHYMIDINE"], None),
        ("FES", &["FES", "FLUOROESTRADIOL"], None),
        ("DOPA", &["DOPA"], None),
    ];
    FAMILIES
        .iter()
        .find(|(_, keys, _)| keys.iter().any(|k| name.contains(k)))
        .map_or(
            BiologicalDefault {
                tracer: None,
                half_life_h: None,
            },
            |(tracer, _, half_life_h)| BiologicalDefault {
                tracer: Some(tracer),
                half_life_h: *half_life_h,
            },
        )
}

/// What the voxels of one segment hold.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentActivity {
    pub label: u8,
    pub voxels: usize,
    /// Voxels × voxel volume, in ml.
    pub volume_ml: f64,
    /// Sum of the voxel values (Bq/ml in a `BQML` PET).
    pub sum: f64,
    pub mean: f64,
    pub max: f64,
}

impl SegmentActivity {
    /// Sum of value × voxel volume: the activity in Bq of a `BQML` PET.
    pub fn total(&self) -> f64 {
        if self.voxels == 0 {
            return 0.0;
        }
        self.sum * self.volume_ml / self.voxels as f64
    }
}

/// Per segment (label) of `map`, the voxels and what their values add up to; `values(k)` gives
/// the modality values of slice `k` (as many as the labelmap's pixels), `voxel_ml` the volume
/// of one voxel. `Err(k)`: slice `k` holds labels but its values are missing (not decoded yet,
/// or of another size). Labels in increasing order; non-finite values are left out of the
/// sums but their voxels count in the volume.
pub fn segment_activities<'a>(
    map: &Labelmap,
    values: impl Fn(usize) -> Option<&'a [f32]>,
    voxel_ml: f64,
) -> Result<Vec<SegmentActivity>, usize> {
    #[derive(Default, Clone, Copy)]
    struct Acc {
        voxels: usize,
        counted: usize,
        sum: f64,
        max: f64,
    }
    let mut acc = [Acc {
        max: f64::NEG_INFINITY,
        ..Acc::default()
    }; 256];
    let pixels = map.cols * map.rows;
    for k in 0..map.slices {
        if !map.is_allocated(k) || map.slice_labelled(k) == 0 {
            continue;
        }
        let slice_values = values(k).filter(|v| v.len() == pixels).ok_or(k)?;
        for (&label, &v) in map.slice(k).iter().zip(slice_values) {
            if label == 0 {
                continue;
            }
            let a = &mut acc[usize::from(label)];
            a.voxels += 1;
            if v.is_finite() {
                let v = f64::from(v);
                a.counted += 1;
                a.sum += v;
                a.max = a.max.max(v);
            }
        }
    }
    Ok(acc
        .iter()
        .enumerate()
        .filter(|(_, a)| a.voxels > 0)
        .map(|(label, a)| SegmentActivity {
            label: label as u8,
            voxels: a.voxels,
            volume_ml: a.voxels as f64 * voxel_ml,
            sum: a.sum,
            mean: if a.counted > 0 {
                a.sum / a.counted as f64
            } else {
                0.0
            },
            max: if a.counted > 0 { a.max } else { 0.0 },
        })
        .collect())
}

/// The activity present at the start of the series, from `activity_bq`, the sum over the
/// voxels of a PET decay corrected to the start (`admin = false`: as it is) or to the injection
/// (`admin = true`: decayed by `elapsed_s`, from the injection to the start of the series).
pub fn physical_activity(activity_bq: f64, admin: bool, elapsed_s: f64, half_life_s: f64) -> f64 {
    if admin {
        activity_bq * (-elapsed_s / half_life_s).exp2()
    } else {
        activity_bq
    }
}

/// What the dose estimate starts from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoseInput {
    /// Activity in the region at `elapsed_s` after the injection, in Bq.
    pub activity_bq: f64,
    pub elapsed_s: f64,
    pub physical_half_life_s: f64,
    /// `None`: no biological clearance.
    pub biological_half_life_s: Option<f64>,
    pub mass_kg: f64,
    /// Non-penetrating energy per decay, in MeV.
    pub energy_mev: f64,
}

/// The estimate (see the module's documentation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoseEstimate {
    pub effective_half_life_s: f64,
    /// Ã, from the injection to infinity, in Bq·s.
    pub cumulated_activity_bq_s: f64,
    pub absorbed_dose_gy: f64,
}

/// Effective half-life of a physical and a biological half-life (`None`: the physical one).
pub fn effective_half_life(physical_s: f64, biological_s: Option<f64>) -> f64 {
    match biological_s {
        Some(b) if b.is_finite() && b > 0.0 => physical_s * b / (physical_s + b),
        _ => physical_s,
    }
}

/// The absorbed dose of a region; `None` when an input is not usable (no activity, a
/// non-positive mass or half-life, a negative time).
pub fn estimate_dose(input: &DoseInput) -> Option<DoseEstimate> {
    let positive = |v: f64| v.is_finite() && v > 0.0;
    if !(input.activity_bq.is_finite() && input.activity_bq >= 0.0)
        || !(input.elapsed_s.is_finite() && input.elapsed_s >= 0.0)
        || !positive(input.physical_half_life_s)
        || !positive(input.mass_kg)
        || !(input.energy_mev.is_finite() && input.energy_mev >= 0.0)
        || input
            .biological_half_life_s
            .is_some_and(|b| !(b.is_finite() && b > 0.0))
    {
        return None;
    }
    let effective = effective_half_life(input.physical_half_life_s, input.biological_half_life_s);
    let lambda = std::f64::consts::LN_2 / effective;
    let cumulated = input.activity_bq * (input.elapsed_s / 2.0 + 1.0 / lambda);
    Some(DoseEstimate {
        effective_half_life_s: effective,
        cumulated_activity_bq_s: cumulated,
        absorbed_dose_gy: cumulated * input.energy_mev * MEV_J / input.mass_kg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs().max(1e-300)
    }

    #[test]
    fn half_lives_name_their_radionuclides() {
        assert_eq!(identify(6586.2).map(|r| r.id), Some("F-18"));
        assert_eq!(identify(6588.0).map(|r| r.id), Some("F-18"));
        // The demo's PSMA PET (AutoPET): 4062.6 s.
        assert_eq!(identify(4062.6).map(|r| r.id), Some("Ga-68"));
        assert_eq!(identify(4068.0).map(|r| r.id), Some("Ga-68"));
        assert_eq!(identify(5000.0), None);
        assert_eq!(identify(0.0), None);
        assert_eq!(identify(f64::NAN), None);
        assert_eq!(radionuclide("Cu-64").map(|r| r.half_life_s), Some(45_720.0));
        // No two radionuclides within the tolerance of each other.
        for a in RADIONUCLIDES {
            assert_eq!(identify(a.half_life_s).map(|r| r.id), Some(a.id));
        }
    }

    #[test]
    fn tracers_give_their_biological_half_lives() {
        let of = |name: &str| default_biological_half_life(name);
        assert_eq!(of("PSMA").tracer, Some("PSMA"));
        assert_eq!(of("PSMA").half_life_h, Some(100.0));
        assert_eq!(of("Ga-68 PSMA-11").half_life_h, Some(100.0));
        assert_eq!(of("18F-DCFPyL").tracer, Some("PSMA"));
        assert_eq!(of("Fluorodeoxyglucose").tracer, Some("FDG"));
        assert_eq!(of("Fluorodeoxyglucose").half_life_h, None);
        assert_eq!(of("[18F]FDG").tracer, Some("FDG"));
        assert_eq!(of("Ga-68 DOTATATE").half_life_h, Some(160.0));
        assert_eq!(of("68Ga-FAPI-46").half_life_h, Some(10.0));
        assert_eq!(of("Sodium fluoride").tracer, Some("NaF"));
        assert_eq!(of("").tracer, None);
        assert_eq!(of("Something else").half_life_h, None);
    }

    #[test]
    fn segments_add_up_their_voxels() {
        let mut map = Labelmap::new(2, 2, 3);
        map.set(0, 0, 0, 1);
        map.set(1, 0, 0, 1);
        map.set(0, 1, 2, 1);
        map.set(1, 1, 2, 2);
        let slices: [Vec<f32>; 3] = [
            vec![1000.0, 3000.0, 7.0, 7.0],
            vec![0.0; 4],
            vec![7.0, 7.0, 2000.0, f32::NAN],
        ];
        let got = segment_activities(&map, |k| Some(slices[k].as_slice()), 0.064).unwrap();
        assert_eq!(got.len(), 2);
        let one = &got[0];
        assert_eq!((one.label, one.voxels), (1, 3));
        assert!(close(one.volume_ml, 0.192, 1e-12));
        assert!(close(one.sum, 6000.0, 1e-12));
        assert!(close(one.mean, 2000.0, 1e-12));
        assert_eq!(one.max, 3000.0);
        // 6000 Bq/ml summed over voxels of 0.064 ml.
        assert!(close(one.total(), 384.0, 1e-12));
        // A NaN voxel counts in the volume, not in the values.
        let two = &got[1];
        assert_eq!((two.label, two.voxels, two.sum, two.max), (2, 1, 0.0, 0.0));
        // A labelled slice whose values are missing.
        assert_eq!(
            segment_activities(&map, |k| (k == 0).then(|| slices[0].as_slice()), 1.0),
            Err(2)
        );
        // An empty slice needs no values.
        assert!(segment_activities(&map, |k| (k != 1).then(|| slices[k].as_slice()), 1.0).is_ok());
    }

    #[test]
    fn activity_decayed_from_the_injection() {
        assert_eq!(physical_activity(1000.0, false, 3600.0, 6586.2), 1000.0);
        let a = physical_activity(1000.0, true, 6586.2, 6586.2);
        assert!(close(a, 500.0, 1e-12));
    }

    #[test]
    fn dose_of_a_physical_decay_only() {
        // 1 MBq of Ga-68 in 1 g at the injection: Ã = A₀ · T / ln 2.
        let ga = radionuclide("Ga-68").unwrap();
        let d = estimate_dose(&DoseInput {
            activity_bq: 1e6,
            elapsed_s: 0.0,
            physical_half_life_s: ga.half_life_s,
            biological_half_life_s: None,
            mass_kg: 1e-3,
            energy_mev: ga.energy_mev,
        })
        .unwrap();
        let cumulated = 1e6 * 4062.6 / std::f64::consts::LN_2;
        assert!(close(d.cumulated_activity_bq_s, cumulated, 1e-12));
        assert!(close(
            d.absorbed_dose_gy,
            cumulated * 0.7391 * MEV_J / 1e-3,
            1e-12
        ));
        assert!(close(d.absorbed_dose_gy, 0.694, 1e-3));
        assert_eq!(d.effective_half_life_s, 4062.6);
        // Measured one half-life later: the uptake's triangle, then the same tail.
        let later = estimate_dose(&DoseInput {
            activity_bq: 0.5e6,
            elapsed_s: 4062.6,
            ..DoseInput {
                activity_bq: 0.0,
                elapsed_s: 0.0,
                physical_half_life_s: ga.half_life_s,
                biological_half_life_s: None,
                mass_kg: 1e-3,
                energy_mev: ga.energy_mev,
            }
        })
        .unwrap();
        assert!(close(
            later.cumulated_activity_bq_s,
            0.5e6 * 4062.6 / 2.0 + 0.5e6 * 4062.6 / std::f64::consts::LN_2,
            1e-12
        ));
    }

    #[test]
    fn a_biological_clearance_shortens_the_effective_half_life() {
        // Tphys = Tbio: Teff = T/2; measured at t, Ã = A·t/2 + A·Teff/ln 2.
        assert!(close(effective_half_life(100.0, Some(100.0)), 50.0, 1e-12));
        assert_eq!(effective_half_life(100.0, None), 100.0);
        let d = estimate_dose(&DoseInput {
            activity_bq: 1000.0,
            elapsed_s: 50.0,
            physical_half_life_s: 100.0,
            biological_half_life_s: Some(100.0),
            mass_kg: 1.0,
            energy_mev: 1.0,
        })
        .unwrap();
        assert!(close(
            d.cumulated_activity_bq_s,
            1000.0 * 25.0 + 1000.0 * 50.0 / std::f64::consts::LN_2,
            1e-12
        ));
    }

    #[test]
    fn a_faster_clearance_never_gives_a_larger_dose() {
        // The demo's Ga-68 PSMA lesion, measured 3707 s after the injection: extrapolated back
        // along the clearance, Tbio = 0.1 h gave 103 times the dose of Tbio = 100 h.
        let dose = |tbio_h: Option<f64>| {
            estimate_dose(&DoseInput {
                activity_bq: 4.9e6,
                elapsed_s: 3707.0,
                physical_half_life_s: 4062.6,
                biological_half_life_s: tbio_h.map(|h| h * 3600.0),
                mass_kg: 0.356,
                energy_mev: 0.7391,
            })
            .unwrap()
            .absorbed_dose_gy
        };
        let mut previous = dose(None);
        for tbio in [1000.0, 100.0, 10.0, 2.0, 1.0, 0.5, 0.1, 0.01] {
            let d = dose(Some(tbio));
            assert!(d < previous, "Tbio {tbio} h: {d} Gy ≥ {previous} Gy");
            previous = d;
        }
        // Never below the uptake's triangle alone.
        let triangle = 4.9e6 * 3707.0 / 2.0 * 0.7391 * MEV_J / 0.356;
        assert!(previous > triangle && previous < 1.03 * triangle);
    }

    #[test]
    fn unusable_inputs_give_no_dose() {
        let ok = DoseInput {
            activity_bq: 1.0,
            elapsed_s: 0.0,
            physical_half_life_s: 1.0,
            biological_half_life_s: None,
            mass_kg: 1.0,
            energy_mev: 1.0,
        };
        assert!(estimate_dose(&ok).is_some());
        for bad in [
            DoseInput { mass_kg: 0.0, ..ok },
            DoseInput {
                physical_half_life_s: 0.0,
                ..ok
            },
            DoseInput {
                elapsed_s: -1.0,
                ..ok
            },
            DoseInput {
                activity_bq: f64::NAN,
                ..ok
            },
            DoseInput {
                biological_half_life_s: Some(0.0),
                ..ok
            },
        ] {
            assert_eq!(estimate_dose(&bad), None, "{bad:?}");
        }
    }
}
