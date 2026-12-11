//! Activity in the segments of a PET's segmentation, and the estimate of their absorbed dose
//! (`core::dosimetry`), as the « Activité des segments » block of the Segmentation tab shows
//! them (`components::pet_activity_panel`). Pure, tested natively: what the PET's metadata
//! allows (`PetInfo`, its SUV), the radionuclide recognised or chosen, the biological
//! half-life by default or typed, and one row per segment.

use oxideviewer_core::dosimetry::{
    self, DEFAULT_DENSITY_G_ML, DoseEstimate, DoseInput, Radionuclide, SegmentActivity,
};
use oxideviewer_core::pet::{DecayCorrection, PetInfo, PetUnits, SuvFactor, SuvUnavailable};

/// What the reader set for the dose estimate (kept by the workspace while it is open).
#[derive(Debug, Clone, PartialEq)]
pub struct DosimetrySettings {
    /// A radionuclide chosen in place of the one the half-life names (`F-18`…).
    pub nuclide: Option<&'static str>,
    /// The biological half-life typed, in hours: `None` keeps the tracer's default,
    /// `Some(None)` is « none » (no biological clearance).
    pub biological_h: Option<Option<f64>>,
    /// g/ml.
    pub density: f64,
}

impl Default for DosimetrySettings {
    fn default() -> DosimetrySettings {
        DosimetrySettings {
            nuclide: None,
            biological_h: None,
            density: DEFAULT_DENSITY_G_ML,
        }
    }
}

/// One segment's row.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentRow {
    pub label: u8,
    pub name: String,
    /// `#rrggbb`.
    pub color: String,
    pub volume_ml: f64,
    /// In the PET's values (Bq/ml for `BQML`).
    pub mean: f64,
    pub max: f64,
    pub suv_mean: Option<f64>,
    pub suv_max: Option<f64>,
    /// SUVmean × volume (ml): the total lesion activity (TLG for FDG).
    pub total_suv_ml: Option<f64>,
    /// At the start of the series, in Bq.
    pub activity_bq: Option<f64>,
    /// Of the injected activity decayed to the same time.
    pub injected_percent: Option<f64>,
    pub dose: Option<DoseEstimate>,
}

/// Why no dose is estimated (each said in the block, in French source strings).
#[derive(Debug, Clone, PartialEq)]
pub enum NoDose {
    /// The images are not in Bq/ml.
    Units(String),
    /// No injection time, or a series before it.
    NoElapsedTime,
    /// The half-life names no known radionuclide and none was chosen.
    UnknownNuclide,
}

/// What the block shows for one PET.
#[derive(Debug, Clone, PartialEq)]
pub struct ActivityReport {
    pub rows: Vec<SegmentRow>,
    /// The values' unit, as said (`Bq/ml`, `SUVbw`, `cnts`…).
    pub value_unit: String,
    pub suv: Result<SuvFactor, SuvUnavailable>,
    pub radiopharmaceutical: String,
    /// The radionuclide the half-life names.
    pub detected: Option<&'static Radionuclide>,
    /// The one used: chosen, else detected.
    pub nuclide: Option<&'static Radionuclide>,
    /// From the injection to the start of the series.
    pub elapsed_s: Option<f64>,
    /// The tracer family recognised for the default biological half-life.
    pub tracer: Option<&'static str>,
    pub default_biological_h: Option<f64>,
    /// The one used (typed, else the default), `None`: no clearance.
    pub biological_h: Option<f64>,
    pub effective_half_life_s: Option<f64>,
    pub no_dose: Option<NoDose>,
}

/// The report of one PET whose segments hold `activities` (`segments`: number, name and colour
/// of each label).
pub fn report(
    info: &PetInfo,
    suv: Result<SuvFactor, SuvUnavailable>,
    activities: &[SegmentActivity],
    segments: &[(u8, String, String)],
    settings: &DosimetrySettings,
) -> ActivityReport {
    // Bq/ml per value: a BQML PET, or counts with Philips' factor.
    let to_bqml = info.bqml_factor();
    let bqml = to_bqml.is_some();
    let to_bqml = to_bqml.unwrap_or(1.0);
    let detected = info.half_life_s.and_then(dosimetry::identify);
    let nuclide = settings
        .nuclide
        .and_then(dosimetry::radionuclide)
        .or(detected);
    let default = dosimetry::default_biological_half_life(&info.radiopharmaceutical);
    let biological_h = settings.biological_h.unwrap_or(default.half_life_h);
    let elapsed_s = match &suv {
        Ok(f) => Some(f.decay_s),
        Err(_) => info
            .series_time
            .zip(info.injection)
            .map(|(series, injection)| series - injection),
    }
    .filter(|t| t.is_finite() && *t >= 0.0);
    let no_dose = if !bqml {
        Some(NoDose::Units(value_unit(&info.units)))
    } else if elapsed_s.is_none() {
        Some(NoDose::NoElapsedTime)
    } else if nuclide.is_none() {
        Some(NoDose::UnknownNuclide)
    } else {
        None
    };
    let effective_half_life_s = nuclide
        .map(|n| dosimetry::effective_half_life(n.half_life_s, biological_h.map(|h| h * 3600.0)));
    let factor = suv.as_ref().ok().map(|f| f.factor);
    let admin = info.decay_correction == DecayCorrection::Admin;
    let rows = activities
        .iter()
        .map(|a| {
            let (name, color) = segments
                .iter()
                .find(|(n, ..)| *n == a.label)
                .map(|(_, name, color)| (name.clone(), color.clone()))
                .unwrap_or_else(|| (format!("{}", a.label), "#888888".into()));
            let total = bqml.then(|| a.total() * to_bqml);
            let injected_percent = total
                .zip(suv.as_ref().ok())
                .filter(|(_, f)| f.decayed_dose_bq > 0.0)
                .map(|(t, f)| 100.0 * t / f.decayed_dose_bq);
            let activity_bq = total.zip(elapsed_s).map(|(t, elapsed)| {
                dosimetry::physical_activity(
                    t,
                    admin,
                    elapsed,
                    info.half_life_s
                        .or(nuclide.map(|n| n.half_life_s))
                        .unwrap_or(f64::INFINITY),
                )
            });
            let dose = match (no_dose.is_none(), activity_bq, elapsed_s, nuclide) {
                (true, Some(activity), Some(elapsed), Some(n)) => {
                    dosimetry::estimate_dose(&DoseInput {
                        activity_bq: activity,
                        elapsed_s: elapsed,
                        physical_half_life_s: n.half_life_s,
                        biological_half_life_s: biological_h.map(|h| h * 3600.0),
                        mass_kg: a.volume_ml * settings.density / 1000.0,
                        energy_mev: n.energy_mev,
                    })
                }
                _ => None,
            };
            let suv_mean = factor.map(|f| a.mean * f);
            SegmentRow {
                label: a.label,
                name,
                color,
                volume_ml: a.volume_ml,
                mean: a.mean * to_bqml,
                max: a.max * to_bqml,
                suv_mean,
                suv_max: factor.map(|f| a.max * f),
                total_suv_ml: suv_mean.map(|m| m * a.volume_ml),
                // At the start of the series: as summed when the PET is decay corrected
                // to it, decayed from the injection when it is corrected to the injection.
                activity_bq: if admin { activity_bq } else { total },
                injected_percent,
                dose,
            }
        })
        .collect();
    ActivityReport {
        rows,
        value_unit: if bqml {
            "Bq/ml".into()
        } else {
            value_unit(&info.units)
        },
        suv,
        radiopharmaceutical: info.radiopharmaceutical.clone(),
        detected,
        nuclide,
        elapsed_s,
        tracer: default.tracer,
        default_biological_h: default.half_life_h,
        biological_h,
        effective_half_life_s,
        no_dose,
    }
}

fn value_unit(units: &PetUnits) -> String {
    match units {
        PetUnits::BqMl => "Bq/ml".into(),
        PetUnits::Counts => "cnts".into(),
        PetUnits::Gml => "SUVbw".into(),
        PetUnits::Other(u) => u.clone(),
    }
}

/// An activity in Bq as shown: `(value, unit)` in MBq from 1 MBq, else kBq, else Bq.
pub fn activity_parts(bq: f64) -> (f64, &'static str) {
    if bq.abs() >= 1e6 {
        (bq / 1e6, "MBq")
    } else if bq.abs() >= 1e3 {
        (bq / 1e3, "kBq")
    } else {
        (bq, "Bq")
    }
}

/// A dose in Gy as shown: `(value, unit)` in Gy from 1 Gy, else mGy, else µGy.
pub fn dose_parts(gy: f64) -> (f64, &'static str) {
    if gy.abs() >= 1.0 {
        (gy, "Gy")
    } else if gy.abs() >= 1e-3 {
        (gy * 1e3, "mGy")
    } else {
        (gy * 1e6, "µGy")
    }
}

/// A half-life in seconds as shown: `(value, unit)` in h from 1 h, else min.
pub fn half_life_parts(s: f64) -> (f64, &'static str) {
    if s >= 3600.0 {
        (s / 3600.0, "h")
    } else {
        (s / 60.0, "min")
    }
}

/// Significant decimals for a value shown with 3 significant digits at most (0 to 2).
pub fn decimals(v: f64) -> usize {
    match v.abs() {
        a if a >= 100.0 => 0,
        a if a >= 10.0 => 1,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::pet::ScanReference;

    /// The demo's PSMA PET (AutoPET): BQML decay corrected to the start, Ga-68, 293 MBq,
    /// 65 kg, the series 1 h 1 min 47 s after the injection.
    fn psma() -> PetInfo {
        PetInfo {
            units: PetUnits::BqMl,
            attenuation_corrected: true,
            decay_corrected: true,
            decay_correction: DecayCorrection::Start,
            weight_kg: Some(65.0),
            dose_bq: Some(293e6),
            half_life_s: Some(4062.6),
            injection: Some(0.0),
            injection_time_only: false,
            series_time: Some(3707.0),
            earliest_acquisition: Some(3707.0),
            ge_scan_time: None,
            philips_suv_factor: None,
            philips_activity_factor: None,
            radiopharmaceutical: "PSMA".into(),
        }
    }

    fn suv_of(info: &PetInfo) -> Result<SuvFactor, SuvUnavailable> {
        info.suv_bw()
    }

    fn lesion() -> SegmentActivity {
        // 100 voxels of 0.05 ml at 20 kBq/ml.
        SegmentActivity {
            label: 1,
            voxels: 100,
            volume_ml: 5.0,
            sum: 100.0 * 20_000.0,
            mean: 20_000.0,
            max: 50_000.0,
        }
    }

    fn names() -> Vec<(u8, String, String)> {
        vec![(1, "Lésion".into(), "#ff0000".into())]
    }

    #[test]
    fn a_psma_lesion_gets_its_suv_activity_and_dose() {
        let info = psma();
        let suv = suv_of(&info);
        let factor = suv.as_ref().unwrap().factor;
        let decayed = suv.as_ref().unwrap().decayed_dose_bq;
        assert_eq!(suv.as_ref().unwrap().reference, ScanReference::Series);
        let r = report(
            &info,
            suv.clone(),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        assert_eq!(r.detected.map(|n| n.id), Some("Ga-68"));
        assert_eq!(r.nuclide.map(|n| n.id), Some("Ga-68"));
        assert_eq!(r.tracer, Some("PSMA"));
        assert_eq!(r.biological_h, Some(100.0));
        assert_eq!(r.elapsed_s, Some(3707.0));
        assert_eq!(r.no_dose, None);
        let row = &r.rows[0];
        assert_eq!(row.name, "Lésion");
        assert!((row.suv_mean.unwrap() - 20_000.0 * factor).abs() < 1e-9);
        assert!((row.suv_max.unwrap() - 50_000.0 * factor).abs() < 1e-9);
        assert!((row.total_suv_ml.unwrap() - 5.0 * 20_000.0 * factor).abs() < 1e-9);
        // 100 voxels × 20 kBq/ml × 0.05 ml = 100 kBq, at the start of the series.
        assert!((row.activity_bq.unwrap() - 100_000.0).abs() < 1e-6);
        assert!((row.injected_percent.unwrap() - 100.0 * 1e5 / decayed).abs() < 1e-12);
        // Teff of Ga-68 with a Tbio of 100 h.
        let teff = 4062.6 * 360_000.0 / (4062.6 + 360_000.0);
        assert!((r.effective_half_life_s.unwrap() - teff).abs() < 1e-6);
        let dose = row.dose.unwrap();
        let lambda = std::f64::consts::LN_2 / teff;
        let expected = 1e5 * (3707.0 / 2.0 + 1.0 / lambda) * 0.7391 * dosimetry::MEV_J / 5e-3;
        assert!((dose.absorbed_dose_gy - expected).abs() < 1e-9 * expected);
    }

    #[test]
    fn the_reader_changes_the_half_life_nuclide_and_density() {
        let info = psma();
        let base = report(
            &info,
            suv_of(&info),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        let none = DosimetrySettings {
            biological_h: Some(None),
            ..DosimetrySettings::default()
        };
        let r = report(&info, suv_of(&info), &[lesion()], &names(), &none);
        assert_eq!(r.biological_h, None);
        assert_eq!(r.effective_half_life_s, Some(4062.6));
        assert!(
            r.rows[0].dose.unwrap().absorbed_dose_gy > base.rows[0].dose.unwrap().absorbed_dose_gy
        );
        let dense = DosimetrySettings {
            density: 2.0,
            ..DosimetrySettings::default()
        };
        let r = report(&info, suv_of(&info), &[lesion()], &names(), &dense);
        let ratio =
            r.rows[0].dose.unwrap().absorbed_dose_gy / base.rows[0].dose.unwrap().absorbed_dose_gy;
        assert!((ratio - 0.5).abs() < 1e-12);
        let f18 = DosimetrySettings {
            nuclide: Some("F-18"),
            ..DosimetrySettings::default()
        };
        let r = report(&info, suv_of(&info), &[lesion()], &names(), &f18);
        assert_eq!(r.nuclide.map(|n| n.id), Some("F-18"));
        assert_eq!(r.detected.map(|n| n.id), Some("Ga-68"));
    }

    #[test]
    fn without_bq_per_ml_or_injection_time_there_is_no_dose() {
        let counts = PetInfo {
            units: PetUnits::Counts,
            ..psma()
        };
        let r = report(
            &counts,
            suv_of(&counts),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        assert_eq!(r.no_dose, Some(NoDose::Units("cnts".into())));
        assert_eq!(r.rows[0].activity_bq, None);
        assert_eq!(r.rows[0].dose, None);
        // Philips counts with their activity concentration factor: in Bq/ml.
        let philips = PetInfo {
            philips_activity_factor: Some(4.0),
            ..counts.clone()
        };
        let bqml = report(
            &psma(),
            suv_of(&psma()),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        let r = report(
            &philips,
            suv_of(&philips),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        assert_eq!(r.no_dose, None);
        assert_eq!(r.value_unit, "Bq/ml");
        assert_eq!(r.rows[0].mean, 4.0 * bqml.rows[0].mean);
        assert_eq!(
            r.rows[0].activity_bq,
            bqml.rows[0].activity_bq.map(|a| 4.0 * a)
        );
        assert_eq!(r.rows[0].suv_mean, bqml.rows[0].suv_mean.map(|s| 4.0 * s));
        let no_time = PetInfo {
            injection: None,
            ..psma()
        };
        let r = report(
            &no_time,
            suv_of(&no_time),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        assert!(r.suv.is_err());
        assert_eq!(r.no_dose, Some(NoDose::NoElapsedTime));
        assert_eq!(r.rows[0].suv_mean, None);
        // The activity is still known (Bq/ml × volume), only not when.
        assert!((r.rows[0].activity_bq.unwrap() - 1e5).abs() < 1e-6);
        let unknown = PetInfo {
            half_life_s: Some(5000.0),
            ..psma()
        };
        let r = report(
            &unknown,
            suv_of(&unknown),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        assert_eq!(r.no_dose, Some(NoDose::UnknownNuclide));
    }

    #[test]
    fn decay_corrected_to_the_injection_the_activity_is_decayed_to_the_scan() {
        let admin = PetInfo {
            decay_correction: DecayCorrection::Admin,
            ..psma()
        };
        let r = report(
            &admin,
            suv_of(&admin),
            &[lesion()],
            &names(),
            &DosimetrySettings::default(),
        );
        let expected = 1e5 * (-3707.0f64 / 4062.6).exp2();
        assert!((r.rows[0].activity_bq.unwrap() - expected).abs() < 1e-6);
        // The same activity at the injection as the PET decay corrected to the start would give.
        let start = report(
            &psma(),
            suv_of(&psma()),
            &[SegmentActivity {
                sum: lesion().sum * (-3707.0f64 / 4062.6).exp2(),
                ..lesion()
            }],
            &names(),
            &DosimetrySettings {
                biological_h: Some(None),
                ..DosimetrySettings::default()
            },
        );
        let admin_none = report(
            &admin,
            suv_of(&admin),
            &[lesion()],
            &names(),
            &DosimetrySettings {
                biological_h: Some(None),
                ..DosimetrySettings::default()
            },
        );
        let (a, b) = (
            start.rows[0].dose.unwrap().absorbed_dose_gy,
            admin_none.rows[0].dose.unwrap().absorbed_dose_gy,
        );
        assert!((a - b).abs() < 1e-9 * a);
    }

    #[test]
    fn units_are_chosen_by_magnitude() {
        assert_eq!(activity_parts(2.5e6), (2.5, "MBq"));
        assert_eq!(activity_parts(2.5e3), (2.5, "kBq"));
        assert_eq!(activity_parts(25.0), (25.0, "Bq"));
        assert_eq!(dose_parts(1.5), (1.5, "Gy"));
        assert!((dose_parts(0.0015).0 - 1.5).abs() < 1e-12);
        assert_eq!(dose_parts(0.0015).1, "mGy");
        assert_eq!(dose_parts(1.5e-6).1, "µGy");
        assert_eq!(half_life_parts(4062.6).1, "h");
        assert_eq!(half_life_parts(1221.8).1, "min");
        assert_eq!((decimals(123.0), decimals(12.3), decimals(1.23)), (0, 1, 2));
    }
}
