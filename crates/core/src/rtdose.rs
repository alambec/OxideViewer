//! RT Dose: what the RT Dose module of an instance says (units, type,
//! summation, plan), which instance of a series to show, and the default
//! window of a dose wash. The grid geometry comes from
//! `stack::frame_planes` and the doses from the modality LUT
//! (`study::modality_lut`: Dose Grid Scaling).

use dicom_dictionary_std::tags;

use crate::pet::date_time;
use crate::study::InstanceMeta;
pub use crate::study::RTDOSE_SOP_CLASS;

/// Whether an instance is an RT Dose (class, else modality).
pub fn is_rtdose(meta: &InstanceMeta) -> bool {
    meta.sop_class_uid == RTDOSE_SOP_CLASS
        || meta.raw.str(tags::MODALITY).as_deref().map(str::trim) == Some("RTDOSE")
}

/// Dose Units (3004,0002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoseUnits {
    Gy,
    Relative,
    Other(String),
}

impl DoseUnits {
    pub fn parse(value: &str) -> DoseUnits {
        match value.trim().to_ascii_uppercase().as_str() {
            "GY" => DoseUnits::Gy,
            "RELATIVE" => DoseUnits::Relative,
            other => DoseUnits::Other(other.to_owned()),
        }
    }

    /// Unit shown next to dose values: never « Gy » for a relative dose.
    pub fn label(&self) -> String {
        match self {
            DoseUnits::Gy => "Gy".into(),
            DoseUnits::Relative => "rel.".into(),
            DoseUnits::Other(v) if v.is_empty() => "?".into(),
            DoseUnits::Other(v) => v.clone(),
        }
    }

    pub fn is_absolute(&self) -> bool {
        *self == DoseUnits::Gy
    }
}

/// Dose Type (3004,0004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoseType {
    Physical,
    Effective,
    Error,
    Other(String),
}

impl DoseType {
    fn parse(value: &str) -> DoseType {
        match value.trim().to_ascii_uppercase().as_str() {
            "PHYSICAL" => DoseType::Physical,
            "EFFECTIVE" => DoseType::Effective,
            "ERROR" => DoseType::Error,
            other => DoseType::Other(other.to_owned()),
        }
    }

    /// The attribute value.
    pub fn key(&self) -> &str {
        match self {
            DoseType::Physical => "PHYSICAL",
            DoseType::Effective => "EFFECTIVE",
            DoseType::Error => "ERROR",
            DoseType::Other(v) => v,
        }
    }

    /// A dose error (ERROR): signed differences between two doses (planned
    /// and delivered, or computed by two engines), not a dose given to the
    /// patient: never a prescription, an isodose of the plan or a DVH.
    pub fn is_error(&self) -> bool {
        *self == DoseType::Error
    }
}

/// Dose Summation Type (3004,000A).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoseSummation {
    Plan,
    MultiPlan,
    Fraction,
    Beam,
    Brachy,
    ControlPoint,
    Other(String),
}

impl DoseSummation {
    fn parse(value: &str) -> DoseSummation {
        match value.trim().to_ascii_uppercase().as_str() {
            "PLAN" => DoseSummation::Plan,
            "MULTI_PLAN" => DoseSummation::MultiPlan,
            "FRACTION" => DoseSummation::Fraction,
            "BEAM" => DoseSummation::Beam,
            "BRACHY" => DoseSummation::Brachy,
            "CONTROL_POINT" => DoseSummation::ControlPoint,
            other => DoseSummation::Other(other.to_owned()),
        }
    }

    /// The attribute value.
    pub fn key(&self) -> &str {
        match self {
            DoseSummation::Plan => "PLAN",
            DoseSummation::MultiPlan => "MULTI_PLAN",
            DoseSummation::Fraction => "FRACTION",
            DoseSummation::Beam => "BEAM",
            DoseSummation::Brachy => "BRACHY",
            DoseSummation::ControlPoint => "CONTROL_POINT",
            DoseSummation::Other(v) => v,
        }
    }

    /// Rank when choosing the instance shown: whole plan first.
    fn rank(&self) -> u8 {
        match self {
            DoseSummation::Plan => 0,
            DoseSummation::MultiPlan => 1,
            DoseSummation::Fraction => 2,
            _ => 3,
        }
    }
}

/// How the frames of the grid are placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridOffsets {
    /// Grid Frame Offset Vector relative to Image Position (first = 0).
    Relative,
    /// Absolute z coordinates.
    Absolute,
    /// Several frames and no usable offsets.
    Missing,
    /// Offsets not equally spaced.
    Irregular,
}

/// Why a dose instance makes no grid that can be overlaid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DoseGridError {
    #[error("dose sans grille (histogrammes dose-volume seulement)")]
    NoPixelData,
    #[error("grille de dose sans positions de plans (GridFrameOffsetVector)")]
    MissingOffsets,
    #[error("grille de dose irrégulière (plans inégalement espacés)")]
    Irregular,
    #[error("RT Dose « Enhanced » non prise en charge")]
    Enhanced,
}

/// SOP Class UID of Enhanced RT Dose Storage.
const ENHANCED_RTDOSE_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.481.22";

/// The RT Dose module of one instance.
#[derive(Debug, Clone, PartialEq)]
pub struct DoseInfo {
    pub sop_uid: String,
    pub sop_class_uid: String,
    pub instance_number: Option<i32>,
    pub units: DoseUnits,
    pub dose_type: DoseType,
    pub summation: DoseSummation,
    /// Dose Grid Scaling, when given.
    pub scaling: Option<f64>,
    /// Referenced RT Plan (SOP Instance UID).
    pub referenced_plan: Option<String>,
    pub referenced_fraction_group: Option<i32>,
    pub referenced_beams: Vec<i32>,
    pub offsets: GridOffsets,
    pub frames: u32,
    pub rows: u16,
    pub cols: u16,
    pub has_pixels: bool,
    pub comment: String,
    /// Content date and time, in seconds (for the newest instance).
    pub content: Option<f64>,
}

impl DoseInfo {
    pub fn from_instance(meta: &InstanceMeta) -> DoseInfo {
        let ds = &meta.raw;
        let text = |tag| ds.str(tag).unwrap_or_default();
        let plan = ds.sequence(tags::REFERENCED_RT_PLAN_SEQUENCE);
        let plan_item = plan.first();
        let fraction_group = plan_item.and_then(|p| {
            p.sequence(tags::REFERENCED_FRACTION_GROUP_SEQUENCE)
                .into_iter()
                .next()
        });
        let referenced_beams = fraction_group
            .as_ref()
            .map(|g| {
                g.sequence(tags::REFERENCED_BEAM_SEQUENCE)
                    .iter()
                    .filter_map(|b| b.i32(tags::REFERENCED_BEAM_NUMBER))
                    .collect()
            })
            .unwrap_or_default();
        let frames = meta.pixel.as_ref().map_or(1, |p| p.number_of_frames);
        let offsets = ds.f64s(tags::GRID_FRAME_OFFSET_VECTOR);
        let content =
            date_time(&text(tags::CONTENT_DATE), &text(tags::CONTENT_TIME)).or_else(|| {
                date_time(
                    &text(tags::INSTANCE_CREATION_DATE),
                    &text(tags::INSTANCE_CREATION_TIME),
                )
            });
        DoseInfo {
            sop_uid: meta.sop_instance_uid.clone(),
            sop_class_uid: meta.sop_class_uid.clone(),
            instance_number: meta.instance_number,
            units: DoseUnits::parse(&text(tags::DOSE_UNITS)),
            dose_type: DoseType::parse(&text(tags::DOSE_TYPE)),
            summation: DoseSummation::parse(&text(tags::DOSE_SUMMATION_TYPE)),
            scaling: ds.f64(tags::DOSE_GRID_SCALING),
            referenced_plan: plan_item
                .and_then(|p| p.str(tags::REFERENCED_SOP_INSTANCE_UID))
                .filter(|s| !s.trim().is_empty()),
            referenced_fraction_group: fraction_group
                .as_ref()
                .and_then(|g| g.i32(tags::REFERENCED_FRACTION_GROUP_NUMBER)),
            referenced_beams,
            offsets: grid_offsets(&offsets, frames),
            frames,
            rows: meta.pixel.as_ref().map_or(0, |p| p.rows),
            cols: meta.pixel.as_ref().map_or(0, |p| p.columns),
            has_pixels: meta.pixel.is_some(),
            comment: text(tags::DOSE_COMMENT).trim().to_owned(),
            content,
        }
    }

    /// Why this instance cannot be overlaid, if it cannot.
    pub fn grid_problem(&self) -> Option<DoseGridError> {
        if self.sop_class_uid == ENHANCED_RTDOSE_SOP_CLASS {
            return Some(DoseGridError::Enhanced);
        }
        if !self.has_pixels {
            return Some(DoseGridError::NoPixelData);
        }
        match self.offsets {
            GridOffsets::Missing => Some(DoseGridError::MissingOffsets),
            GridOffsets::Irregular => Some(DoseGridError::Irregular),
            GridOffsets::Relative | GridOffsets::Absolute => None,
        }
    }

    /// Short label of the instance (selector of the menu).
    pub fn label(&self) -> String {
        let mut label = self.summation.key().to_owned();
        if !self.referenced_beams.is_empty() {
            let beams: Vec<String> = self.referenced_beams.iter().map(i32::to_string).collect();
            label.push_str(&format!(" {}", beams.join(", ")));
        }
        if !self.comment.is_empty() {
            label.push_str(&format!(" · {}", self.comment));
        }
        label
    }
}

/// Offsets of `frames` frames: relative (first 0) or absolute, equally
/// spaced to 1 %; a single frame needs none.
fn grid_offsets(offsets: &[f64], frames: u32) -> GridOffsets {
    if frames <= 1 {
        return GridOffsets::Relative;
    }
    if offsets.len() != frames as usize || offsets.iter().any(|o| !o.is_finite()) {
        return GridOffsets::Missing;
    }
    let steps: Vec<f64> = offsets.windows(2).map(|w| w[1] - w[0]).collect();
    let mean = steps.iter().sum::<f64>() / steps.len() as f64;
    if mean == 0.0 || steps.iter().any(|s| (s - mean).abs() > 0.01 * mean.abs()) {
        return GridOffsets::Irregular;
    }
    if offsets[0] == 0.0 {
        GridOffsets::Relative
    } else {
        GridOffsets::Absolute
    }
}

/// Index of the instance to show among `infos`: those that make a grid
/// first, then doses before dose errors (an error map is opened only when
/// asked for, or when the series holds nothing else), then doses in Gy
/// before relative ones (or of another unit: only a dose in Gy gets the
/// plan's prescription as its reference), then PLAN, MULTI_PLAN, FRACTION,
/// the rest; at equal rank the newest (content date and time, then
/// instance number).
pub fn choose_instance(infos: &[DoseInfo]) -> Option<usize> {
    infos
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            a.grid_problem()
                .is_some()
                .cmp(&b.grid_problem().is_some())
                .then(a.dose_type.is_error().cmp(&b.dose_type.is_error()))
                .then(b.units.is_absolute().cmp(&a.units.is_absolute()))
                .then(a.summation.rank().cmp(&b.summation.rank()))
                .then(
                    b.content
                        .unwrap_or(f64::NEG_INFINITY)
                        .total_cmp(&a.content.unwrap_or(f64::NEG_INFINITY)),
                )
                .then(
                    b.instance_number
                        .unwrap_or(i32::MIN)
                        .cmp(&a.instance_number.unwrap_or(i32::MIN)),
                )
        })
        .map(|(i, _)| i)
}

/// Default dose wash window, in % of the reference dose.
pub const DEFAULT_WINDOW_PCT: (f64, f64) = (10.0, 110.0);

/// Presets of the dose wash window, in % of the reference dose.
pub const WINDOW_PRESETS_PCT: [(f64, f64); 4] =
    [(10.0, 110.0), (50.0, 110.0), (80.0, 110.0), (95.0, 107.0)];

/// Default window of a dose error, in % of its reference (the largest
/// difference): symmetric about 0, so that 0 is the middle of the table.
pub const ERROR_WINDOW_PCT: (f64, f64) = (-100.0, 100.0);

/// Presets of the window of a dose error, in % of its reference.
pub const ERROR_WINDOW_PRESETS_PCT: [(f64, f64); 4] =
    [(-100.0, 100.0), (-50.0, 50.0), (-20.0, 20.0), (-10.0, 10.0)];

/// Differences hidden by default in the wash of a dose error, in % of its
/// reference: |error| at or below it is transparent.
pub const DEFAULT_ERROR_BAND_PCT: f64 = 10.0;

/// Largest magnitude of a value range `(min, max)`: the reference of a dose
/// error (its largest under- or overdose); 0 when neither end is finite.
pub fn largest_magnitude((min, max): (f32, f32)) -> f64 {
    [min, max]
        .into_iter()
        .filter(|v| v.is_finite())
        .map(|v| f64::from(v).abs())
        .fold(0.0, f64::max)
}

/// Window in dose units of `pct` (in % of `reference`).
pub fn dose_window(reference: f64, pct: (f64, f64)) -> (f64, f64) {
    (reference * pct.0 / 100.0, reference * pct.1 / 100.0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::json::DicomJson;
    use serde_json::{Value, json};

    /// An RT Dose instance with the given extra attributes.
    pub(crate) fn dose_meta(sop: &str, extra: Value) -> InstanceMeta {
        let mut v = json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00080016": {"vr": "UI", "Value": [RTDOSE_SOP_CLASS]},
            "00080060": {"vr": "CS", "Value": ["RTDOSE"]},
            "00280008": {"vr": "IS", "Value": [3]},
            "00280009": {"vr": "AT", "Value": ["3004000C"]},
            "3004000C": {"vr": "DS", "Value": [0.0, 3.0, 6.0]},
            "3004000E": {"vr": "DS", "Value": [1e-5]},
            "30040002": {"vr": "CS", "Value": ["GY"]},
            "30040004": {"vr": "CS", "Value": ["PHYSICAL"]},
            "3004000A": {"vr": "CS", "Value": ["PLAN"]},
            "00280010": {"vr": "US", "Value": [2]},
            "00280011": {"vr": "US", "Value": [3]},
            "00280100": {"vr": "US", "Value": [32]},
            "00200032": {"vr": "DS", "Value": [0.0, 0.0, 4.0]},
            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
            "00280030": {"vr": "DS", "Value": [3.0, 3.0]},
            "300C0002": {"vr": "SQ", "Value": [{
                "00081150": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.481.5"]},
                "00081155": {"vr": "UI", "Value": ["1.2.9.1"]},
                "300C0020": {"vr": "SQ", "Value": [{
                    "300C0022": {"vr": "IS", "Value": [1]},
                    "300C0004": {"vr": "SQ", "Value": [{"300C0006": {"vr": "IS", "Value": [2]}}]}
                }]}
            }]}
        });
        for (key, value) in extra.as_object().unwrap() {
            if value.is_null() {
                v.as_object_mut().unwrap().remove(key);
            } else {
                v[key] = value.clone();
            }
        }
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    pub(crate) fn info(sop: &str, extra: Value) -> DoseInfo {
        DoseInfo::from_instance(&dose_meta(sop, extra))
    }

    #[test]
    fn dose_info_reads_the_rt_dose_module() {
        let d = info("d", json!({"30040006": {"vr": "LO", "Value": ["Somme"]}}));
        assert!(is_rtdose(&dose_meta("d", json!({}))));
        assert_eq!(d.units, DoseUnits::Gy);
        assert_eq!(d.units.label(), "Gy");
        assert_eq!(d.dose_type, DoseType::Physical);
        assert_eq!(d.summation, DoseSummation::Plan);
        assert_eq!(d.scaling, Some(1e-5));
        assert_eq!(d.referenced_plan.as_deref(), Some("1.2.9.1"));
        assert_eq!(d.referenced_fraction_group, Some(1));
        assert_eq!(d.referenced_beams, vec![2]);
        assert_eq!(d.offsets, GridOffsets::Relative);
        assert_eq!((d.frames, d.rows, d.cols), (3, 2, 3));
        assert_eq!(d.comment, "Somme");
        assert_eq!(d.grid_problem(), None);
        assert_eq!(d.label(), "PLAN 2 · Somme");
        let absolute = info(
            "a",
            json!({"3004000C": {"vr": "DS", "Value": [4.0, 7.0, 10.0]}}),
        );
        assert_eq!(absolute.offsets, GridOffsets::Absolute);
    }

    #[test]
    fn dose_without_pixel_data_is_a_dvh_only_dose() {
        let d = info(
            "d",
            json!({"00280100": null, "00280010": null, "00280011": null}),
        );
        assert_eq!(d.grid_problem(), Some(DoseGridError::NoPixelData));
    }

    #[test]
    fn irregular_offsets_are_a_grid_problem() {
        let d = info(
            "d",
            json!({"3004000C": {"vr": "DS", "Value": [0.0, 3.0, 7.0]}}),
        );
        assert_eq!(d.grid_problem(), Some(DoseGridError::Irregular));
        let d = info("d", json!({"3004000C": null}));
        assert_eq!(d.grid_problem(), Some(DoseGridError::MissingOffsets));
        let d = info(
            "d",
            json!({"00080016": {"vr": "UI", "Value": [ENHANCED_RTDOSE_SOP_CLASS]}}),
        );
        assert_eq!(d.grid_problem(), Some(DoseGridError::Enhanced));
    }

    #[test]
    fn relative_units_are_never_grays() {
        let d = info(
            "d",
            json!({"30040002": {"vr": "CS", "Value": ["RELATIVE"]}}),
        );
        assert_eq!(d.units, DoseUnits::Relative);
        assert_eq!(d.units.label(), "rel.");
        assert!(!d.units.is_absolute());
    }

    fn summed(sop: &str, summation: &str, number: i32) -> DoseInfo {
        info(
            sop,
            json!({
                "3004000A": {"vr": "CS", "Value": [summation]},
                "00200013": {"vr": "IS", "Value": [number]}
            }),
        )
    }

    #[test]
    fn plan_dose_is_chosen_before_beam_dose() {
        let list = [
            summed("beam", "BEAM", 3),
            summed("fraction", "FRACTION", 2),
            summed("plan", "PLAN", 1),
        ];
        assert_eq!(choose_instance(&list), Some(2));
        assert_eq!(choose_instance(&list[..2]), Some(1));
        assert_eq!(choose_instance(&[]), None);
    }

    #[test]
    fn dose_type_is_read_and_errors_are_flagged() {
        let kind = |v: &str| info("d", json!({"30040004": {"vr": "CS", "Value": [v]}})).dose_type;
        assert_eq!(kind("EFFECTIVE"), DoseType::Effective);
        assert_eq!(kind(" error "), DoseType::Error);
        assert_eq!(kind("OTHER"), DoseType::Other("OTHER".into()));
        assert!(kind("ERROR").is_error());
        assert!(!kind("PHYSICAL").is_error() && !kind("EFFECTIVE").is_error());
        assert_eq!(
            info("d", json!({"30040004": null})).dose_type,
            DoseType::Other(String::new())
        );
    }

    #[test]
    fn a_dose_is_chosen_before_a_dose_error() {
        let error = |sop: &str, n: i32| {
            info(
                sop,
                json!({
                    "30040004": {"vr": "CS", "Value": ["ERROR"]},
                    "00200013": {"vr": "IS", "Value": [n]}
                }),
            )
        };
        // The error is a newer PLAN; the BEAM dose still comes first.
        let list = [error("error", 9), summed("beam", "BEAM", 1)];
        assert_eq!(choose_instance(&list), Some(1));
        // A series of errors only opens its newest.
        assert_eq!(choose_instance(&[error("a", 1), error("b", 2)]), Some(1));
    }

    #[test]
    fn a_dose_in_gy_is_chosen_before_a_relative_one() {
        let dose = |sop: &str, units: &str, summation: &str, n: i32| {
            info(
                sop,
                json!({
                    "30040002": {"vr": "CS", "Value": [units]},
                    "3004000A": {"vr": "CS", "Value": [summation]},
                    "00200013": {"vr": "IS", "Value": [n]}
                }),
            )
        };
        // The relative dose is newer: the dose in Gy still comes first.
        let list = [
            dose("relative", "RELATIVE", "PLAN", 9),
            dose("gy", "GY", "PLAN", 1),
        ];
        assert_eq!(choose_instance(&list), Some(1));
        // Even a BEAM dose in Gy comes before a relative PLAN dose.
        let list = [
            dose("relative", "RELATIVE", "PLAN", 1),
            dose("beam", "GY", "BEAM", 1),
        ];
        assert_eq!(choose_instance(&list), Some(1));
        // Relative doses alone: the usual order.
        let list = [
            dose("beam", "RELATIVE", "BEAM", 1),
            dose("plan", "RELATIVE", "PLAN", 1),
        ];
        assert_eq!(choose_instance(&list), Some(1));
        // A dose error in Gy still comes after a relative dose.
        let error = info(
            "error",
            json!({"30040002": {"vr": "CS", "Value": ["GY"]}, "30040004": {"vr": "CS", "Value": ["ERROR"]}}),
        );
        let list = [error, dose("relative", "RELATIVE", "PLAN", 1)];
        assert_eq!(choose_instance(&list), Some(1));
    }

    #[test]
    fn the_largest_magnitude_takes_either_sign() {
        assert_eq!(largest_magnitude((-2.5, 1.0)), 2.5);
        assert_eq!(largest_magnitude((0.5, 3.0)), 3.0);
        assert_eq!(largest_magnitude((f32::INFINITY, f32::NEG_INFINITY)), 0.0);
        assert_eq!(dose_window(2.0, ERROR_WINDOW_PCT), (-2.0, 2.0));
    }

    #[test]
    fn newest_instance_wins_at_equal_rank() {
        let old = info(
            "old",
            json!({"00080023": {"vr": "DA", "Value": ["20261101"]}, "00080033": {"vr": "TM", "Value": ["100000"]}}),
        );
        let new = info(
            "new",
            json!({"00080023": {"vr": "DA", "Value": ["20261102"]}, "00080033": {"vr": "TM", "Value": ["090000"]}}),
        );
        assert_eq!(choose_instance(&[new.clone(), old.clone()]), Some(0));
        assert_eq!(choose_instance(&[old, new]), Some(1));
        assert_eq!(
            choose_instance(&[summed("a", "PLAN", 1), summed("b", "PLAN", 4)]),
            Some(1)
        );
    }

    #[test]
    fn instances_with_grid_problems_are_skipped() {
        let broken = info(
            "broken",
            json!({"3004000C": {"vr": "DS", "Value": [0.0, 3.0, 7.0]}}),
        );
        assert_eq!(
            choose_instance(&[broken, summed("beam", "BEAM", 1)]),
            Some(1)
        );
    }

    #[test]
    fn default_window_is_10_to_110_percent() {
        let (lo, hi) = dose_window(60.0, DEFAULT_WINDOW_PCT);
        assert!((lo - 6.0).abs() < 1e-12 && (hi - 66.0).abs() < 1e-12);
    }
}
