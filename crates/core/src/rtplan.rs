//! RT Plan: what the plan says (header, prescription and dose references,
//! fraction groups, patient setups, photon and ion beams with a summary of
//! their control points, their beam limiting devices and every control
//! point resolved by inheritance (`devices`), their applicator and blocks
//! (`accessories`), an ion beam's energy layers and scan spots (`ion`; RT Ion
//! Plan class too), isocentres), where each beam lies (IEC 61217 frame,
//! `frame`; an ion beam's source at its virtual source-axis distance) and
//! what it lets through (jaws ∩ MLC, both layers of a
//! dual-layer MLC; an electron beam's applicator ∩ insert, `aperture`), and
//! the reference dose isodoses and the dose wash are expressed against. The writer only serves the seed and tests.

use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::InMemDicomObject;
use thiserror::Error;

use crate::geometry::Vec3;
use crate::rtdose::{DoseInfo, DoseSummation, DoseType};
use crate::seg::encode::{decimals, item, lo, sequence, text as element};

pub mod accessories;
pub mod aperture;
pub mod devices;
pub mod frame;
pub mod ion;

pub use accessories::{
    Accessories, Applicator, ApplicatorShape, ApplicatorType, Block, BlockType, CIRCLE_SIDES,
};
pub use aperture::{
    Aperture, ApertureRefusal, ApplicatorField, CLOSED_GAP_MM, ElectronField, ElectronRefusal,
    Field, FieldRefusal, LayerOutlines, MlcSummary, aperture, electron_field, field,
};
pub use devices::{
    BeamIssue, ControlPoint, DevicePositions, DeviceType, LimitingDevice, RotationDirection,
};
pub use frame::{
    BeamAxes, BeamFrame, DEFAULT_SAD_MM, FrameRefusal, IonSource, TableTop, beam_axes,
    beam_axes_on, beam_frame, beam_frame_at, patient_axes,
};
pub use ion::{
    DosimeterUnit, EnergyLayer, IonBeam, IonBlock, IonDevice, MAX_SPOTS, Particle, RangeShifter,
    RangeShifterSetting, ScanMode, Snout, Spot, envelope,
};

/// SOP Class UID of RT Plan Storage.
pub const RTPLAN_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.481.5";

/// Varian's private « Halcyon RT Plan » SOP Class UID, under which plans of
/// dual-layer MLCs (Halcyon, Ethos; `MLCX1` / `MLCX2`) are written
/// (RayPlan, VisionRT conformance statements): an RT Plan for all the
/// viewer reads, said in the « Plan » tab.
pub const HALCYON_RTPLAN_SOP_CLASS: &str = "1.2.246.352.70.1.70";

/// SOP Class UID of RT Ion Plan Storage (modality RTPLAN, Ion Beam
/// Sequence).
pub const RT_ION_PLAN_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.481.8";

/// The SOP class of a plan the viewer reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlanClass {
    /// RT Plan Storage.
    #[default]
    RtPlan,
    /// Varian's private Halcyon RT Plan (`HALCYON_RTPLAN_SOP_CLASS`), read
    /// as an RT Plan.
    VarianHalcyon,
    /// RT Ion Plan Storage (`RT_ION_PLAN_SOP_CLASS`).
    RtIonPlan,
}

impl PlanClass {
    /// The class of a SOP Class UID the viewer reads as a plan, `None` for
    /// any other.
    pub fn from_uid(uid: &str) -> Option<PlanClass> {
        match uid.trim_end_matches(['\0', ' ']) {
            RTPLAN_SOP_CLASS => Some(PlanClass::RtPlan),
            HALCYON_RTPLAN_SOP_CLASS => Some(PlanClass::VarianHalcyon),
            RT_ION_PLAN_SOP_CLASS => Some(PlanClass::RtIonPlan),
            _ => None,
        }
    }

    pub fn uid(self) -> &'static str {
        match self {
            PlanClass::RtPlan => RTPLAN_SOP_CLASS,
            PlanClass::VarianHalcyon => HALCYON_RTPLAN_SOP_CLASS,
            PlanClass::RtIonPlan => RT_ION_PLAN_SOP_CLASS,
        }
    }

    /// Whether it is a private class, read as an RT Plan.
    pub fn is_private(self) -> bool {
        self == PlanClass::VarianHalcyon
    }
}

/// Why a plan could not be read or written.
#[derive(Debug, Error, PartialEq)]
pub enum RtPlanError {
    #[error("Lecture du DICOM impossible : {0}")]
    Parse(String),
    #[error("Ce n'est pas un RTPLAN (classe {0})")]
    NotRtPlan(String),
    #[error("Le RTPLAN n'a pas d'identifiant d'instance")]
    MissingUid,
    #[error("Écriture du RTPLAN impossible : {0}")]
    Write(String),
}

/// One item of the Dose Reference Sequence.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DoseReference {
    pub number: Option<i32>,
    /// Dose Reference Type: `TARGET`, `ORGAN_AT_RISK`.
    pub kind: String,
    pub description: String,
    /// Target Prescription Dose, in Gy.
    pub target_prescription_dose: Option<f64>,
    /// Dose Reference Structure Type: `POINT`, `VOLUME`, `COORDINATES`, `SITE`.
    pub structure_type: String,
    /// ROI of the referenced structure set it applies to.
    pub referenced_roi: Option<i32>,
    /// Target Minimum Dose, Delivery Maximum Dose, Organ at Risk Maximum
    /// Dose, in Gy.
    pub target_minimum_dose: Option<f64>,
    pub delivery_maximum_dose: Option<f64>,
    pub organ_at_risk_maximum_dose: Option<f64>,
}

/// A beam of a fraction group: its meterset (in the Primary Dosimeter Unit of
/// the beam, `Beam::dosimeter_unit`) and dose per fraction.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReferencedBeam {
    pub number: Option<i32>,
    pub meterset: Option<f64>,
    /// Beam Dose, in Gy.
    pub dose: Option<f64>,
}

/// One item of the Fraction Group Sequence.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FractionGroup {
    pub number: Option<i32>,
    pub fractions_planned: Option<u32>,
    pub description: String,
    pub beams: Vec<ReferencedBeam>,
    pub brachy_setups: u32,
}

/// One item of the Patient Setup Sequence.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PatientSetup {
    pub number: Option<i32>,
    /// Patient Position (`HFS`, `FFP`…), else Patient Additional Position.
    pub position: String,
}

/// A treatment or setup beam (Beam Sequence or Ion Beam Sequence), with
/// what its control points say.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Beam {
    pub number: Option<i32>,
    pub name: String,
    pub description: String,
    /// Beam Type: `STATIC`, `DYNAMIC`.
    pub kind: String,
    /// Radiation Type: `PHOTON`, `ELECTRON`, `PROTON`, `ION`…
    pub radiation: String,
    /// From the Ion Beam Sequence.
    pub ion: bool,
    /// What an ion beam says beyond the common beam (particle, scan mode,
    /// virtual source-axis distances, energy layers and spots…); `None` for
    /// a photon or electron beam (and a hand-made ion beam without it).
    pub ion_beam: Option<IonBeam>,
    pub machine: String,
    /// Treatment Delivery Type: `TREATMENT`, `SETUP`…
    pub delivery: String,
    pub patient_setup: Option<i32>,
    /// Source-Axis Distance, in mm (photons and electrons; an ion beam's
    /// virtual source-axis distances are `IonBeam::virtual_sad`).
    pub source_axis_distance: Option<f64>,
    pub control_points: usize,
    /// Nominal Beam Energy (MeV) of the first control point that has one.
    pub energy: Option<f64>,
    /// Fluence Mode ID (3002,0052) of a beam whose Primary Fluence Mode
    /// Sequence (3002,0050) says `NON_STANDARD` (`FFF`, `SRS`…; empty when it
    /// gives no ID); `None` for a standard fluence or without the sequence.
    pub fluence_mode: Option<String>,
    /// Gantry angle of the first and the last control points (degrees).
    pub gantry_start: Option<f64>,
    pub gantry_stop: Option<f64>,
    /// Gantry Rotation Direction: `CW`, `CC`, `NONE`.
    pub gantry_direction: String,
    /// Beam Limiting Device (collimator) and Patient Support (couch) angles.
    pub collimator: Option<f64>,
    pub couch: Option<f64>,
    /// Isocenter Position, in patient coordinates (mm).
    pub isocenter: Option<Vec3>,
    /// Source to Surface Distance of the first control point, in mm.
    pub ssd: Option<f64>,
    /// Dose Rate Set (MU/min).
    pub dose_rate: Option<f64>,
    pub final_meterset_weight: Option<f64>,
    /// Primary Dosimeter Unit: the unit of the meterset of a photon or
    /// electron beam (an ion beam's is `IonBeam::dosimeter_unit`).
    pub dosimeter_unit: DosimeterUnit,
    pub wedges: u32,
    pub blocks: u32,
    pub boli: u32,
    pub compensators: u32,
    /// Its applicator and its blocks (`accessories`): what shapes an electron field.
    pub accessories: Accessories,
    /// Beam Limiting Device Sequence: the handled devices, in order.
    pub devices: Vec<LimitingDevice>,
    /// Every control point, attributes and device positions inherited from
    /// the previous point when it does not give them (the summary above
    /// keeps its « first point that gives a value » rule).
    pub points: Vec<ControlPoint>,
    /// What in the devices cannot be used (unhandled type, boundaries,
    /// unreadable positions), each once.
    pub issues: Vec<BeamIssue>,
}

impl Beam {
    /// Whether the gantry turns during the beam.
    pub fn is_arc(&self) -> bool {
        let direction = self.gantry_direction.trim().to_ascii_uppercase();
        (direction == "CW" || direction == "CC")
            && matches!((self.gantry_start, self.gantry_stop), (Some(a), Some(b)) if (a - b).abs() > 1e-6)
    }

    /// Whether it treats (not a setup beam).
    pub fn is_treatment(&self) -> bool {
        let d = self.delivery.trim().to_ascii_uppercase();
        d.is_empty() || d == "TREATMENT" || d.starts_with("CONTINUATION")
    }

    /// The table top of the beam's summary, for its 2D axis: the couch
    /// (`couch`, 0° without one) and the eccentric, pitch and roll angles of
    /// the first control point that gives a finite value of each (0° when
    /// none does: the summary's « first point that gives a value » rule).
    pub fn table_top(&self) -> TableTop {
        let first = |angle: fn(&ControlPoint) -> Option<f64>| {
            self.points
                .iter()
                .find_map(|p| angle(p).filter(|v| v.is_finite()))
                .unwrap_or(0.0)
        };
        TableTop {
            support: self.couch.unwrap_or(0.0),
            eccentric: first(|p| p.eccentric),
            pitch: first(|p| p.table_pitch),
            roll: first(|p| p.table_roll),
        }
    }

    /// The first Gantry Pitch Angle of its control points that is not level
    /// (beyond `frame::LEVEL_TOLERANCE_DEG`, as the 3D's `FrameRefusal::GantryPitch`);
    /// `None` for a gantry that stays level. Its 2D axis, computed from the
    /// summary without the pitch, would be wrong: it has none.
    pub fn tilted_gantry(&self) -> Option<f64> {
        self.points
            .iter()
            .filter_map(|p| p.gantry_pitch)
            .find(|&v| v.is_finite() && frame::tilted(v))
    }

    /// Name shown: name, else « Faisceau n ».
    pub fn display_name(&self) -> String {
        match self.name.trim() {
            "" => format!("Faisceau {}", self.number.unwrap_or(0)),
            name => name.to_owned(),
        }
    }
}

/// Unit vector from the isocentre toward the source, in patient coordinates
/// (LPS), for gantry angle `gantry` in degrees over the table top `table`
/// (IEC 61217: gantry 0 above the patient, 90 on the right of an observer
/// facing the gantry; support and eccentric turning anticlockwise seen from
/// above, then the table top pitch and roll, `TableTop`), with the patient
/// lying `position`. `None` for a position other than HFS, HFP, FFS, FFP,
/// HFDL, HFDR, FFDL, FFDR (never a guess). The Z column of the full IEC 61217
/// chain (`frame::beam_axes_on`, the collimator does not move it); the 2D
/// axes take it with the beam's summary (`Beam::table_top`), ions included.
pub fn source_direction(position: &str, gantry: f64, table: TableTop) -> Option<Vec3> {
    beam_axes_on(position, gantry, 0.0, table).map(|axes| axes.z)
}

/// Gantry angles of a beam from its first to its last control point: the
/// start angle for a static beam, every 5° (and the stop angle) along the
/// rotation for an arc.
pub fn gantry_samples(beam: &Beam) -> Vec<f64> {
    let Some(start) = beam.gantry_start else {
        return Vec::new();
    };
    if !beam.is_arc() {
        return vec![start];
    }
    let stop = beam.gantry_stop.unwrap_or(start);
    let d = (stop - start).rem_euclid(360.0);
    let span = if beam.gantry_direction.trim().eq_ignore_ascii_case("CC") {
        -(360.0 - d) % 360.0
    } else {
        d
    };
    let n = ((span.abs() / 5.0).ceil() as usize).max(1);
    (0..=n)
        .map(|k| (start + span * k as f64 / n as f64).rem_euclid(360.0))
        .collect()
}

/// An isocentre of a plan and the beams aimed at it.
#[derive(Debug, Clone, PartialEq)]
pub struct Isocenter {
    pub position: Vec3,
    pub beams: Vec<String>,
}

/// Isocentres closer than this are one (mm).
const SAME_ISOCENTER_MM: f64 = 0.5;

/// What the viewer reads from an RT Plan.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RtPlan {
    pub sop_uid: String,
    /// Its SOP class: RT Plan, or a private class read as one (said).
    pub class: PlanClass,
    pub series_uid: String,
    pub study_uid: String,
    pub label: String,
    pub name: String,
    pub date: String,
    pub dose_references: Vec<DoseReference>,
    pub fraction_groups: Vec<FractionGroup>,
    /// Referenced Structure Set (SOP Instance UID).
    pub referenced_structure_set: Option<String>,
    pub description: String,
    pub time: String,
    /// Plan Intent: `CURATIVE`, `PALLIATIVE`…
    pub intent: String,
    /// RT Plan Geometry: `PATIENT`, `TREATMENT_DEVICE`.
    pub geometry: String,
    /// Approval Status: `APPROVED`, `UNAPPROVED`, `REJECTED`.
    pub approval_status: String,
    pub review_date: String,
    pub reviewer: String,
    pub frame_of_reference_uid: Option<String>,
    pub patient_setups: Vec<PatientSetup>,
    pub beams: Vec<Beam>,
    /// Items of the Application Setup Sequence (brachytherapy).
    pub brachy_setups: usize,
}

impl RtPlan {
    /// Prescription: the largest Target Prescription Dose of the TARGET
    /// dose references.
    pub fn prescription(&self) -> Option<f64> {
        self.targets().into_iter().reduce(f64::max)
    }

    /// Target Prescription Doses of the TARGET references, in plan order.
    pub fn targets(&self) -> Vec<f64> {
        self.dose_references
            .iter()
            .filter(|r| r.kind.trim().eq_ignore_ascii_case("TARGET"))
            .filter_map(|r| r.target_prescription_dose)
            .filter(|d| d.is_finite() && *d > 0.0)
            .collect()
    }

    /// Name shown: label, else name, else « RT Plan ».
    pub fn display_label(&self) -> String {
        [&self.label, &self.name]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .map_or_else(|| "RT Plan".to_owned(), |s| s.trim().to_owned())
    }

    /// Distinct isocentres of the treatment beams, in beam order.
    pub fn isocenters(&self) -> Vec<Isocenter> {
        let mut out: Vec<Isocenter> = Vec::new();
        for beam in self.beams.iter().filter(|b| b.is_treatment()) {
            let Some(p) = beam.isocenter else { continue };
            match out
                .iter_mut()
                .find(|i| (i.position - p).norm() <= SAME_ISOCENTER_MM)
            {
                Some(iso) => iso.beams.push(beam.display_name()),
                None => out.push(Isocenter {
                    position: p,
                    beams: vec![beam.display_name()],
                }),
            }
        }
        out
    }

    /// Meterset (in the beam's dosimeter unit) and dose per fraction of beam `number`, from the fraction
    /// group that references it.
    pub fn beam_meterset(&self, number: Option<i32>) -> Option<&ReferencedBeam> {
        let number = number?;
        self.fraction_groups
            .iter()
            .flat_map(|g| g.beams.iter())
            .find(|b| b.number == Some(number))
    }

    /// Patient position of the setup of `beam`, else of the only setup.
    pub fn position_of(&self, beam: &Beam) -> Option<&str> {
        let setup = match beam.patient_setup {
            Some(n) => self.patient_setups.iter().find(|s| s.number == Some(n)),
            None if self.patient_setups.len() == 1 => self.patient_setups.first(),
            None => None,
        };
        setup.map(|s| s.position.as_str()).filter(|p| !p.is_empty())
    }

    /// Fractions planned of group `number`, else of the only group.
    pub fn fractions(&self, number: Option<i32>) -> Option<u32> {
        let group = match number {
            Some(n) => self.fraction_groups.iter().find(|g| g.number == Some(n)),
            None if self.fraction_groups.len() == 1 => self.fraction_groups.first(),
            None => None,
        };
        group.and_then(|g| g.fractions_planned).filter(|n| *n > 0)
    }
}

// `get`, not `element`: the error of a missing element captures a backtrace
// (~30 µs natively), many times per control point.
fn text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.get(tag)?.to_str().ok()?;
    let value = value.trim_end_matches(['\0', ' ']).trim_start();
    Some(value.to_string()).filter(|v| !v.is_empty())
}

fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.get(tag).and_then(|e| e.items()).unwrap_or(&[])
}

fn number(obj: &InMemDicomObject, tag: Tag) -> Option<f64> {
    text(obj, tag)?
        .split('\\')
        .next()?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

fn int(obj: &InMemDicomObject, tag: Tag) -> Option<i32> {
    number(obj, tag)
        .filter(|v| v.fract() == 0.0 && v.abs() < f64::from(i32::MAX))
        .map(|v| v as i32)
}

/// Reads an RT Plan (Part 10 file or bare data set), never panicking.
pub fn decode_rtplan(part10: &[u8]) -> Result<RtPlan, RtPlanError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| RtPlanError::Parse(e.to_string()))?;
    let obj = dicom_object::from_reader(body).map_err(|e| RtPlanError::Parse(e.to_string()))?;
    let uid = text(&obj, tags::SOP_CLASS_UID).unwrap_or_default();
    let class = PlanClass::from_uid(&uid).ok_or(RtPlanError::NotRtPlan(uid))?;
    let sop_uid = text(&obj, tags::SOP_INSTANCE_UID).ok_or(RtPlanError::MissingUid)?;
    let fraction_groups: Vec<FractionGroup> = items(&obj, tags::FRACTION_GROUP_SEQUENCE)
        .iter()
        .map(|g| FractionGroup {
            number: int(g, tags::FRACTION_GROUP_NUMBER),
            fractions_planned: int(g, tags::NUMBER_OF_FRACTIONS_PLANNED)
                .and_then(|n| u32::try_from(n).ok()),
            description: text(g, tags::FRACTION_GROUP_DESCRIPTION).unwrap_or_default(),
            beams: items(g, tags::REFERENCED_BEAM_SEQUENCE)
                .iter()
                .map(|b| ReferencedBeam {
                    number: int(b, tags::REFERENCED_BEAM_NUMBER),
                    meterset: number(b, tags::BEAM_METERSET),
                    dose: number(b, tags::BEAM_DOSE),
                })
                .collect(),
            brachy_setups: count(g, tags::NUMBER_OF_BRACHY_APPLICATION_SETUPS),
        })
        .collect();
    // One budget of position values, and one of ion spots, for every beam
    // of the plan.
    let mut budget = devices::MAX_POSITION_VALUES;
    let mut spots = ion::MAX_SPOTS;
    let mut beams = Vec::new();
    for (sequence, ion) in [
        (tags::BEAM_SEQUENCE, false),
        (tags::ION_BEAM_SEQUENCE, true),
    ] {
        for b in items(&obj, sequence) {
            beams.push(read_beam(b, ion, &fraction_groups, &mut budget, &mut spots));
        }
    }
    Ok(RtPlan {
        sop_uid,
        class,
        series_uid: text(&obj, tags::SERIES_INSTANCE_UID).unwrap_or_default(),
        study_uid: text(&obj, tags::STUDY_INSTANCE_UID).unwrap_or_default(),
        label: text(&obj, tags::RT_PLAN_LABEL).unwrap_or_default(),
        name: text(&obj, tags::RT_PLAN_NAME).unwrap_or_default(),
        date: text(&obj, tags::RT_PLAN_DATE).unwrap_or_default(),
        dose_references: items(&obj, tags::DOSE_REFERENCE_SEQUENCE)
            .iter()
            .map(|r| DoseReference {
                number: int(r, tags::DOSE_REFERENCE_NUMBER),
                kind: text(r, tags::DOSE_REFERENCE_TYPE).unwrap_or_default(),
                description: text(r, tags::DOSE_REFERENCE_DESCRIPTION).unwrap_or_default(),
                target_prescription_dose: number(r, tags::TARGET_PRESCRIPTION_DOSE),
                structure_type: text(r, tags::DOSE_REFERENCE_STRUCTURE_TYPE).unwrap_or_default(),
                referenced_roi: int(r, tags::REFERENCED_ROI_NUMBER),
                target_minimum_dose: number(r, tags::TARGET_MINIMUM_DOSE),
                delivery_maximum_dose: number(r, tags::DELIVERY_MAXIMUM_DOSE),
                organ_at_risk_maximum_dose: number(r, tags::ORGAN_AT_RISK_MAXIMUM_DOSE),
            })
            .collect(),
        fraction_groups,
        referenced_structure_set: items(&obj, tags::REFERENCED_STRUCTURE_SET_SEQUENCE)
            .first()
            .and_then(|s| text(s, tags::REFERENCED_SOP_INSTANCE_UID)),
        description: text(&obj, tags::RT_PLAN_DESCRIPTION).unwrap_or_default(),
        time: text(&obj, tags::RT_PLAN_TIME).unwrap_or_default(),
        intent: text(&obj, tags::PLAN_INTENT).unwrap_or_default(),
        geometry: text(&obj, tags::RT_PLAN_GEOMETRY).unwrap_or_default(),
        approval_status: text(&obj, tags::APPROVAL_STATUS).unwrap_or_default(),
        review_date: text(&obj, tags::REVIEW_DATE).unwrap_or_default(),
        reviewer: text(&obj, tags::REVIEWER_NAME).unwrap_or_default(),
        frame_of_reference_uid: text(&obj, tags::FRAME_OF_REFERENCE_UID),
        patient_setups: items(&obj, tags::PATIENT_SETUP_SEQUENCE)
            .iter()
            .map(|p| PatientSetup {
                number: int(p, tags::PATIENT_SETUP_NUMBER),
                position: text(p, tags::PATIENT_POSITION)
                    .or_else(|| text(p, tags::PATIENT_ADDITIONAL_POSITION))
                    .unwrap_or_default(),
            })
            .collect(),
        beams,
        brachy_setups: items(&obj, tags::APPLICATION_SETUP_SEQUENCE).len(),
    })
}

fn count(obj: &InMemDicomObject, tag: Tag) -> u32 {
    int(obj, tag)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

fn numbers(obj: &InMemDicomObject, tag: Tag) -> Vec<f64> {
    text(obj, tag)
        .map(|t| {
            t.split('\\')
                .filter_map(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .collect()
        })
        .unwrap_or_default()
}

/// The Beam Meterset of beam `number` in the first fraction group that
/// references it.
fn meterset_of(groups: &[FractionGroup], number: Option<i32>) -> Option<f64> {
    let number = number?;
    groups
        .iter()
        .flat_map(|g| g.beams.iter())
        .find(|b| b.number == Some(number))
        .and_then(|b| b.meterset)
}

/// A beam of the Beam or Ion Beam Sequence, its position lists out of the
/// plan's `budget`, an ion beam's spots out of `spots`, its Beam Meterset
/// from `groups`.
fn read_beam(
    b: &InMemDicomObject,
    ion: bool,
    groups: &[FractionGroup],
    budget: &mut usize,
    spots: &mut usize,
) -> Beam {
    let points = items(
        b,
        if ion {
            tags::ION_CONTROL_POINT_SEQUENCE
        } else {
            tags::CONTROL_POINT_SEQUENCE
        },
    );
    // The first control point that gives a value (later ones only repeat
    // what changes).
    let first = |tag| points.iter().find_map(|p| number(p, tag));
    let first_text = |tag| points.iter().find_map(|p| text(p, tag));
    let gantry: Vec<f64> = points
        .iter()
        .filter_map(|p| number(p, tags::GANTRY_ANGLE))
        .collect();
    // An ion beam's virtual source-axis distances are its `IonBeam`'s.
    let sad = if ion {
        None
    } else {
        number(b, tags::SOURCE_AXIS_DISTANCE)
    };
    let (devices, resolved, mut issues) = devices::read(b, points, ion, budget);
    let accessories = accessories::read(b, ion, budget);
    let beam_number = int(b, tags::BEAM_NUMBER);
    let ion_beam = ion.then(|| {
        ion::read(
            b,
            points,
            &resolved,
            meterset_of(groups, beam_number),
            spots,
            &mut issues,
        )
    });
    Beam {
        number: beam_number,
        name: text(b, tags::BEAM_NAME).unwrap_or_default(),
        description: text(b, tags::BEAM_DESCRIPTION).unwrap_or_default(),
        kind: text(b, tags::BEAM_TYPE).unwrap_or_default(),
        radiation: text(b, tags::RADIATION_TYPE).unwrap_or_default(),
        ion,
        ion_beam,
        machine: text(b, tags::TREATMENT_MACHINE_NAME).unwrap_or_default(),
        delivery: text(b, tags::TREATMENT_DELIVERY_TYPE).unwrap_or_default(),
        patient_setup: int(b, tags::REFERENCED_PATIENT_SETUP_NUMBER),
        source_axis_distance: sad,
        control_points: points.len(),
        energy: first(tags::NOMINAL_BEAM_ENERGY),
        fluence_mode: items(b, tags::PRIMARY_FLUENCE_MODE_SEQUENCE)
            .first()
            .filter(|f| {
                text(f, tags::FLUENCE_MODE)
                    .is_some_and(|m| m.trim().eq_ignore_ascii_case("NON_STANDARD"))
            })
            .map(|f| {
                text(f, tags::FLUENCE_MODE_ID)
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            }),
        gantry_start: gantry.first().copied(),
        gantry_stop: gantry.last().copied(),
        gantry_direction: first_text(tags::GANTRY_ROTATION_DIRECTION).unwrap_or_default(),
        collimator: first(tags::BEAM_LIMITING_DEVICE_ANGLE),
        couch: first(tags::PATIENT_SUPPORT_ANGLE),
        isocenter: points.iter().find_map(|p| {
            let v = numbers(p, tags::ISOCENTER_POSITION);
            (v.len() == 3).then(|| Vec3::new(v[0], v[1], v[2]))
        }),
        ssd: first(tags::SOURCE_TO_SURFACE_DISTANCE),
        dose_rate: first(tags::DOSE_RATE_SET),
        final_meterset_weight: number(b, tags::FINAL_CUMULATIVE_METERSET_WEIGHT),
        dosimeter_unit: DosimeterUnit::read(b, ion),
        wedges: count(b, tags::NUMBER_OF_WEDGES),
        blocks: count(b, tags::NUMBER_OF_BLOCKS),
        boli: count(b, tags::NUMBER_OF_BOLI),
        compensators: count(b, tags::NUMBER_OF_COMPENSATORS),
        accessories,
        devices,
        points: resolved,
        issues,
    }
}

/// Patient and study attributes of a written plan.
#[derive(Debug, Clone, Default)]
pub struct RtPlanContext {
    pub patient_name: String,
    pub patient_id: String,
    pub study_date: String,
    pub study_time: String,
    pub study_id: String,
    pub frame_of_reference_uid: String,
    pub series_number: i32,
    /// Series Description, « Plan » when empty.
    pub series_description: String,
}

/// RT Structure Set Storage, the class of the referenced structure set.
const RTSTRUCT_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.481.3";

/// Part 10 file of a minimal plan (seed, tests) of class `plan.class`: dose
/// references, fraction groups, structure set, patient setups and photon
/// beams (their summary, beam limiting devices, and the device positions and
/// table top angles of their first control point) in the Beam Sequence, ion
/// beams (`ion::beam_item`: energy layers, spots, virtual source-axis
/// distances, snout, range shifters) in the Ion Beam Sequence.
pub fn encode_rtplan(plan: &RtPlan, ctx: &RtPlanContext) -> Result<Vec<u8>, RtPlanError> {
    encode(plan, ctx, plan.class)
}

/// `encode_rtplan` as an RT Ion Plan (`RT_ION_PLAN_SOP_CLASS`), whatever
/// `plan.class` says (seed, tests).
pub fn encode_ion_plan(plan: &RtPlan, ctx: &RtPlanContext) -> Result<Vec<u8>, RtPlanError> {
    encode(plan, ctx, PlanClass::RtIonPlan)
}

fn encode(plan: &RtPlan, ctx: &RtPlanContext, class: PlanClass) -> Result<Vec<u8>, RtPlanError> {
    let references = plan
        .dose_references
        .iter()
        .map(|r| {
            let mut e = vec![
                element(
                    tags::DOSE_REFERENCE_NUMBER,
                    VR::IS,
                    &r.number.unwrap_or(1).to_string(),
                ),
                element(tags::DOSE_REFERENCE_STRUCTURE_TYPE, VR::CS, "SITE"),
                lo(tags::DOSE_REFERENCE_DESCRIPTION, &r.description),
                element(tags::DOSE_REFERENCE_TYPE, VR::CS, &r.kind),
            ];
            if let Some(d) = r.target_prescription_dose {
                e.push(decimals(tags::TARGET_PRESCRIPTION_DOSE, &[d]));
            }
            item(e)
        })
        .collect();
    let groups = plan
        .fraction_groups
        .iter()
        .map(|g| {
            let mut e = vec![
                element(
                    tags::FRACTION_GROUP_NUMBER,
                    VR::IS,
                    &g.number.unwrap_or(1).to_string(),
                ),
                element(tags::NUMBER_OF_BEAMS, VR::IS, &g.beams.len().to_string()),
                element(tags::NUMBER_OF_BRACHY_APPLICATION_SETUPS, VR::IS, "0"),
            ];
            if !g.beams.is_empty() {
                e.push(sequence(
                    tags::REFERENCED_BEAM_SEQUENCE,
                    g.beams
                        .iter()
                        .map(|b| {
                            let mut f = vec![element(
                                tags::REFERENCED_BEAM_NUMBER,
                                VR::IS,
                                &b.number.unwrap_or(1).to_string(),
                            )];
                            if let Some(m) = b.meterset {
                                f.push(decimals(tags::BEAM_METERSET, &[m]));
                            }
                            if let Some(d) = b.dose {
                                f.push(decimals(tags::BEAM_DOSE, &[d]));
                            }
                            item(f)
                        })
                        .collect(),
                ));
            }
            if let Some(n) = g.fractions_planned {
                e.push(element(
                    tags::NUMBER_OF_FRACTIONS_PLANNED,
                    VR::IS,
                    &n.to_string(),
                ));
            }
            item(e)
        })
        .collect();
    let mut elements = vec![
        element(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 192"),
        element(tags::SOP_CLASS_UID, VR::UI, class.uid()),
        element(tags::SOP_INSTANCE_UID, VR::UI, &plan.sop_uid),
        element(tags::STUDY_DATE, VR::DA, &ctx.study_date),
        element(tags::STUDY_TIME, VR::TM, &ctx.study_time),
        element(tags::MODALITY, VR::CS, "RTPLAN"),
        lo(tags::MANUFACTURER, "OxideViewer"),
        lo(
            tags::SERIES_DESCRIPTION,
            match ctx.series_description.as_str() {
                "" => "Plan",
                description => description,
            },
        ),
        element(tags::PATIENT_NAME, VR::PN, &ctx.patient_name),
        lo(tags::PATIENT_ID, &ctx.patient_id),
        element(tags::STUDY_INSTANCE_UID, VR::UI, &plan.study_uid),
        element(tags::SERIES_INSTANCE_UID, VR::UI, &plan.series_uid),
        element(tags::STUDY_ID, VR::SH, &ctx.study_id),
        element(tags::SERIES_NUMBER, VR::IS, &ctx.series_number.to_string()),
        element(tags::INSTANCE_NUMBER, VR::IS, "1"),
        element(
            tags::FRAME_OF_REFERENCE_UID,
            VR::UI,
            &ctx.frame_of_reference_uid,
        ),
        element(tags::RT_PLAN_LABEL, VR::SH, &plan.label),
        element(tags::RT_PLAN_DATE, VR::DA, &plan.date),
        element(tags::RT_PLAN_GEOMETRY, VR::CS, "PATIENT"),
        element(tags::APPROVAL_STATUS, VR::CS, "UNAPPROVED"),
        sequence(tags::DOSE_REFERENCE_SEQUENCE, references),
        sequence(tags::FRACTION_GROUP_SEQUENCE, groups),
    ];
    if !plan.name.is_empty() {
        elements.push(lo(tags::RT_PLAN_NAME, &plan.name));
    }
    if !plan.description.is_empty() {
        elements.push(element(
            tags::RT_PLAN_DESCRIPTION,
            VR::ST,
            &plan.description,
        ));
    }
    if !plan.intent.is_empty() {
        elements.push(element(tags::PLAN_INTENT, VR::CS, &plan.intent));
    }
    if !plan.patient_setups.is_empty() {
        elements.push(sequence(
            tags::PATIENT_SETUP_SEQUENCE,
            plan.patient_setups
                .iter()
                .map(|p| {
                    item([
                        element(
                            tags::PATIENT_SETUP_NUMBER,
                            VR::IS,
                            &p.number.unwrap_or(1).to_string(),
                        ),
                        element(tags::PATIENT_POSITION, VR::CS, &p.position),
                    ])
                })
                .collect(),
        ));
    }
    let (ions, photons): (Vec<&Beam>, Vec<&Beam>) = plan.beams.iter().partition(|b| b.ion);
    if !photons.is_empty() {
        elements.push(sequence(
            tags::BEAM_SEQUENCE,
            photons.into_iter().map(beam_item).collect(),
        ));
    }
    if !ions.is_empty() {
        elements.push(sequence(
            tags::ION_BEAM_SEQUENCE,
            ions.into_iter().map(ion::beam_item).collect(),
        ));
    }
    if let Some(rs) = &plan.referenced_structure_set {
        elements.push(sequence(
            tags::REFERENCED_STRUCTURE_SET_SEQUENCE,
            vec![item([
                element(tags::REFERENCED_SOP_CLASS_UID, VR::UI, RTSTRUCT_SOP_CLASS),
                element(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, rs),
            ])],
        ));
    }
    let file = InMemDicomObject::from_element_iter(elements)
        .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .map_err(|e| RtPlanError::Write(e.to_string()))?;
    let mut bytes = Vec::new();
    file.write_all(&mut bytes)
        .map_err(|e| RtPlanError::Write(e.to_string()))?;
    Ok(bytes)
}

/// A Beam Sequence item: a static beam has two control points, an arc one
/// per 10° of gantry rotation (at least two); the Beam Limiting Device
/// Sequence from `devices`, the positions and the table top angles
/// (eccentric, pitch, roll; 0 when not given) of `points[0]` at the first
/// control point only (the others inherit them), the applicator and the
/// blocks of `accessories`.
fn beam_item(b: &Beam) -> InMemDicomObject {
    let start = b.gantry_start.unwrap_or(0.0);
    let stop = b.gantry_stop.unwrap_or(start);
    let span = if b.is_arc() {
        let d = (stop - start).rem_euclid(360.0);
        if b.gantry_direction.eq_ignore_ascii_case("CC") {
            -(360.0 - d)
        } else {
            d
        }
    } else {
        0.0
    };
    let n = ((span.abs() / 10.0).ceil() as usize).max(1) + 1;
    let points = (0..n)
        .map(|k| {
            let t = k as f64 / (n - 1) as f64;
            let mut e = vec![
                element(tags::CONTROL_POINT_INDEX, VR::IS, &k.to_string()),
                decimals(tags::CUMULATIVE_METERSET_WEIGHT, &[t]),
                decimals(tags::GANTRY_ANGLE, &[(start + span * t).rem_euclid(360.0)]),
            ];
            if k == 0 {
                if let Some(energy) = b.energy {
                    e.push(decimals(tags::NOMINAL_BEAM_ENERGY, &[energy]));
                }
                e.push(element(
                    tags::GANTRY_ROTATION_DIRECTION,
                    VR::CS,
                    if b.gantry_direction.is_empty() {
                        "NONE"
                    } else {
                        &b.gantry_direction
                    },
                ));
                e.push(decimals(
                    tags::BEAM_LIMITING_DEVICE_ANGLE,
                    &[b.collimator.unwrap_or(0.0)],
                ));
                e.push(element(
                    tags::BEAM_LIMITING_DEVICE_ROTATION_DIRECTION,
                    VR::CS,
                    "NONE",
                ));
                e.push(decimals(
                    tags::PATIENT_SUPPORT_ANGLE,
                    &[b.couch.unwrap_or(0.0)],
                ));
                e.push(element(
                    tags::PATIENT_SUPPORT_ROTATION_DIRECTION,
                    VR::CS,
                    "NONE",
                ));
                // Required at the first control point: the table top angles
                // of `points[0]`, else level (0).
                let first = b.points.first();
                let table =
                    |of: fn(&ControlPoint) -> Option<f64>| first.and_then(of).unwrap_or(0.0);
                e.push(decimals(
                    tags::TABLE_TOP_ECCENTRIC_ANGLE,
                    &[table(|p| p.eccentric)],
                ));
                e.push(element(
                    tags::TABLE_TOP_ECCENTRIC_ROTATION_DIRECTION,
                    VR::CS,
                    "NONE",
                ));
                for (angle, direction, value) in [
                    (
                        tags::TABLE_TOP_PITCH_ANGLE,
                        tags::TABLE_TOP_PITCH_ROTATION_DIRECTION,
                        table(|p| p.table_pitch),
                    ),
                    (
                        tags::TABLE_TOP_ROLL_ANGLE,
                        tags::TABLE_TOP_ROLL_ROTATION_DIRECTION,
                        table(|p| p.table_roll),
                    ),
                ] {
                    e.push(DataElement::new(
                        angle,
                        VR::FL,
                        PrimitiveValue::from(value as f32),
                    ));
                    e.push(element(direction, VR::CS, "NONE"));
                }
                if let Some(iso) = b.isocenter {
                    e.push(decimals(tags::ISOCENTER_POSITION, &[iso.x, iso.y, iso.z]));
                }
                if let Some(ssd) = b.ssd {
                    e.push(decimals(tags::SOURCE_TO_SURFACE_DISTANCE, &[ssd]));
                }
                if let Some(positions) = b
                    .points
                    .first()
                    .and_then(|p| devices::position_sequence(&p.devices))
                {
                    e.push(positions);
                }
            }
            item(e)
        })
        .collect();
    let mut e = vec![
        element(
            tags::BEAM_NUMBER,
            VR::IS,
            &b.number.unwrap_or(1).to_string(),
        ),
        lo(tags::BEAM_NAME, &b.name),
        element(tags::BEAM_TYPE, VR::CS, &b.kind),
        element(tags::RADIATION_TYPE, VR::CS, &b.radiation),
        element(tags::TREATMENT_MACHINE_NAME, VR::SH, &b.machine),
        element(
            tags::PRIMARY_DOSIMETER_UNIT,
            VR::CS,
            b.dosimeter_unit.code(),
        ),
        element(
            tags::TREATMENT_DELIVERY_TYPE,
            VR::CS,
            if b.delivery.is_empty() {
                "TREATMENT"
            } else {
                &b.delivery
            },
        ),
        element(tags::NUMBER_OF_WEDGES, VR::IS, &b.wedges.to_string()),
        element(
            tags::NUMBER_OF_COMPENSATORS,
            VR::IS,
            &b.compensators.to_string(),
        ),
        element(tags::NUMBER_OF_BOLI, VR::IS, &b.boli.to_string()),
        element(
            tags::NUMBER_OF_BLOCKS,
            VR::IS,
            &match b.accessories.blocks.len() {
                0 => b.blocks,
                n => n as u32,
            }
            .to_string(),
        ),
        decimals(tags::FINAL_CUMULATIVE_METERSET_WEIGHT, &[1.0]),
        element(tags::NUMBER_OF_CONTROL_POINTS, VR::IS, &n.to_string()),
        sequence(tags::CONTROL_POINT_SEQUENCE, points),
    ];
    if let Some(sad) = b.source_axis_distance {
        e.push(decimals(tags::SOURCE_AXIS_DISTANCE, &[sad]));
    }
    if let Some(setup) = b.patient_setup {
        e.push(element(
            tags::REFERENCED_PATIENT_SETUP_NUMBER,
            VR::IS,
            &setup.to_string(),
        ));
    }
    if let Some(devices) = devices::device_sequence(&b.devices) {
        e.push(devices);
    }
    if let Some(id) = &b.fluence_mode {
        e.push(sequence(
            tags::PRIMARY_FLUENCE_MODE_SEQUENCE,
            vec![item([
                element(tags::FLUENCE_MODE, VR::CS, "NON_STANDARD"),
                element(tags::FLUENCE_MODE_ID, VR::SH, id),
            ])],
        ));
    }
    if let Some(applicator) = &b.accessories.applicator {
        e.push(accessories::applicator_sequence(applicator));
    }
    if let Some(blocks) = accessories::block_sequence(&b.accessories.blocks) {
        e.push(blocks);
    }
    item(e)
}

/// Why the plan referenced by a dose could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanUnavailable {
    /// The dose references no plan.
    NoReference,
    /// Not found in the study.
    NotFound,
    Unreadable(String),
}

/// Why the reference dose is the maximum of the dose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaximumWhy {
    NoPlanReference,
    PlanNotFound,
    PlanUnreadable(String),
    /// The plan gives no TARGET prescription.
    NoPrescription,
    /// The summation (BEAM, BRACHY…) does not match a plan prescription.
    Summation(String),
    /// A FRACTION dose whose plan does not say how many fractions.
    FractionsUnknown,
    /// Relative dose.
    NotAbsolute,
    /// A dose error (Dose Type ERROR): its 100 % is its largest difference.
    DoseError,
    /// The plan given is not the one the dose references.
    PlanMismatch,
}

/// Where the reference dose comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum ReferenceSource {
    Prescription {
        plan_label: String,
        per_fraction: bool,
    },
    Maximum(MaximumWhy),
    User,
}

impl ReferenceSource {
    /// Stable key (`data-*` attributes).
    pub fn key(&self) -> &'static str {
        match self {
            ReferenceSource::Prescription { .. } => "prescription",
            ReferenceSource::Maximum(_) => "maximum",
            ReferenceSource::User => "user",
        }
    }
}

/// The dose that is 100 %, and where it comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferenceDose {
    pub gy: f64,
    pub source: ReferenceSource,
}

/// Reference dose of a dose: the user's when typed; else the plan
/// prescription when it matches the summation of the dose (PLAN and
/// MULTI_PLAN as is, FRACTION divided by the fractions planned); else
/// `maximum`, saying why (for a dose error, `maximum` is its largest
/// difference in magnitude, `rtdose::largest_magnitude`). A dose error or a
/// relative dose never uses the prescription.
pub fn reference_dose(
    info: &DoseInfo,
    plan: Result<&RtPlan, PlanUnavailable>,
    maximum: f64,
    user: Option<f64>,
) -> ReferenceDose {
    if let Some(gy) = user.filter(|g| g.is_finite() && *g > 0.0) {
        return ReferenceDose {
            gy,
            source: ReferenceSource::User,
        };
    }
    let max = |why| ReferenceDose {
        gy: maximum,
        source: ReferenceSource::Maximum(why),
    };
    if info.dose_type == DoseType::Error {
        return max(MaximumWhy::DoseError);
    }
    if !info.units.is_absolute() {
        return max(MaximumWhy::NotAbsolute);
    }
    let per_fraction = match &info.summation {
        DoseSummation::Plan | DoseSummation::MultiPlan => false,
        DoseSummation::Fraction => true,
        other => return max(MaximumWhy::Summation(other.key().to_owned())),
    };
    let plan = match plan {
        Ok(plan) => plan,
        Err(PlanUnavailable::NoReference) => return max(MaximumWhy::NoPlanReference),
        Err(PlanUnavailable::NotFound) => return max(MaximumWhy::PlanNotFound),
        Err(PlanUnavailable::Unreadable(e)) => return max(MaximumWhy::PlanUnreadable(e)),
    };
    if info.referenced_plan.as_deref() != Some(plan.sop_uid.as_str()) {
        return max(MaximumWhy::PlanMismatch);
    }
    let Some(prescription) = plan.prescription() else {
        return max(MaximumWhy::NoPrescription);
    };
    let gy = if per_fraction {
        match plan.fractions(info.referenced_fraction_group) {
            Some(n) => prescription / f64::from(n),
            None => return max(MaximumWhy::FractionsUnknown),
        }
    } else {
        prescription
    };
    ReferenceDose {
        gy,
        source: ReferenceSource::Prescription {
            plan_label: plan.display_label(),
            per_fraction,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtdose::tests::info;
    use serde_json::json;

    fn plan(targets: &[(&str, f64)], fractions: Option<u32>) -> RtPlan {
        RtPlan {
            sop_uid: "1.2.9.1".into(),
            series_uid: "9".into(),
            study_uid: "1".into(),
            label: "Plan fantôme".into(),
            date: "20261104".into(),
            dose_references: targets
                .iter()
                .enumerate()
                .map(|(i, (kind, d))| DoseReference {
                    number: Some(i as i32 + 1),
                    kind: (*kind).into(),
                    description: "PTV".into(),
                    target_prescription_dose: Some(*d),
                    ..DoseReference::default()
                })
                .collect(),
            fraction_groups: vec![FractionGroup {
                number: Some(1),
                fractions_planned: fractions,
                ..FractionGroup::default()
            }],
            referenced_structure_set: Some("rs.1".into()),
            ..RtPlan::default()
        }
    }

    fn round_trip(p: &RtPlan) -> RtPlan {
        decode_rtplan(&encode_rtplan(p, &RtPlanContext::default()).unwrap()).unwrap()
    }

    #[test]
    fn rtplan_reads_prescription_and_fractions() {
        let p = round_trip(&plan(&[("TARGET", 60.0)], Some(30)));
        assert_eq!(p.sop_uid, "1.2.9.1");
        assert_eq!(p.display_label(), "Plan fantôme");
        assert_eq!(p.prescription(), Some(60.0));
        assert_eq!(p.fractions(Some(1)), Some(30));
        assert_eq!(p.fractions(None), Some(30));
        assert_eq!(p.referenced_structure_set.as_deref(), Some("rs.1"));
    }

    fn beam(number: i32, name: &str, gantry: (f64, f64), direction: &str) -> Beam {
        Beam {
            number: Some(number),
            name: name.into(),
            kind: if direction == "NONE" {
                "STATIC"
            } else {
                "DYNAMIC"
            }
            .into(),
            radiation: "PHOTON".into(),
            machine: "Linac".into(),
            patient_setup: Some(1),
            source_axis_distance: Some(1000.0),
            energy: Some(6.0),
            gantry_start: Some(gantry.0),
            gantry_stop: Some(gantry.1),
            gantry_direction: direction.into(),
            collimator: Some(10.0),
            couch: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ssd: Some(900.0),
            ..Beam::default()
        }
    }

    #[test]
    fn photon_unit_is_the_primary_dosimeter_unit() {
        let unit = |value: Option<&str>| {
            let mut b = beam_item(&beam(1, "Shot", (0.0, 0.0), "NONE"));
            b.remove_element(tags::PRIMARY_DOSIMETER_UNIT);
            if let Some(v) = value {
                b.put(element(tags::PRIMARY_DOSIMETER_UNIT, VR::CS, v));
            }
            read_beam(&b, false, &[], &mut 1_000, &mut 0)
        };
        let unit = |value| unit(value).dosimeter_unit;
        assert_eq!(unit(Some("MU")), DosimeterUnit::Mu);
        // A Gamma Knife shot: its meterset is a time.
        assert_eq!(unit(Some("MINUTE")), DosimeterUnit::Minute);
        // The ions' NP, another value or none: no unit, never MU by default.
        assert_eq!(unit(Some("NP")), DosimeterUnit::Other("NP".into()));
        assert_eq!(unit(Some("GY")), DosimeterUnit::Other("GY".into()));
        assert_eq!(unit(None), DosimeterUnit::Other(String::new()));
    }

    #[test]
    fn photon_unit_round_trips() {
        for unit in [DosimeterUnit::Mu, DosimeterUnit::Minute] {
            let mut p = plan(&[("TARGET", 13.0)], Some(1));
            p.beams = vec![Beam {
                dosimeter_unit: unit.clone(),
                ..beam(1, "Shot", (0.0, 0.0), "NONE")
            }];
            assert_eq!(round_trip(&p).beams[0].dosimeter_unit, unit);
        }
    }

    #[test]
    fn beams_setups_and_metersets_round_trip() {
        let mut p = plan(&[("TARGET", 60.0)], Some(30));
        p.intent = "CURATIVE".into();
        p.description = "Fantôme".into();
        p.patient_setups = vec![PatientSetup {
            number: Some(1),
            position: "HFS".into(),
        }];
        p.beams = vec![
            beam(1, "AP", (0.0, 0.0), "NONE"),
            beam(2, "Arc", (181.0, 179.0), "CW"),
            Beam {
                isocenter: Some(Vec3::new(30.0, 0.0, 64.0)),
                ..beam(3, "Boost", (90.0, 90.0), "NONE")
            },
        ];
        p.fraction_groups[0].beams = vec![
            ReferencedBeam {
                number: Some(1),
                meterset: Some(120.5),
                dose: Some(0.6),
            },
            ReferencedBeam {
                number: Some(2),
                meterset: Some(240.0),
                dose: Some(1.2),
            },
            ReferencedBeam {
                number: Some(3),
                meterset: Some(30.0),
                dose: Some(0.2),
            },
        ];
        let back = round_trip(&p);
        assert_eq!(
            (back.intent.as_str(), back.description.as_str()),
            ("CURATIVE", "Fantôme")
        );
        assert_eq!(back.patient_setups, p.patient_setups);
        assert_eq!(back.beams.len(), 3);
        let ap = &back.beams[0];
        assert_eq!(
            (ap.name.as_str(), ap.radiation.as_str(), ap.energy),
            ("AP", "PHOTON", Some(6.0))
        );
        assert_eq!(
            (ap.gantry_start, ap.gantry_stop, ap.collimator, ap.couch),
            (Some(0.0), Some(0.0), Some(10.0), Some(0.0))
        );
        assert_eq!(
            (ap.control_points, ap.is_arc(), ap.ssd),
            (2, false, Some(900.0))
        );
        assert_eq!(back.position_of(ap), Some("HFS"));
        let arc = &back.beams[1];
        // 181° → 179° clockwise: 358°, a control point every 10°.
        assert!(arc.is_arc());
        assert_eq!(
            (arc.gantry_start, arc.gantry_stop, arc.control_points),
            (Some(181.0), Some(179.0), 37)
        );
        assert_eq!(
            back.beam_meterset(Some(2)).and_then(|b| b.meterset),
            Some(240.0)
        );
        assert_eq!(back.beam_meterset(Some(1)).and_then(|b| b.dose), Some(0.6));
        let isos = back.isocenters();
        assert_eq!(isos.len(), 2);
        assert_eq!(isos[0].beams, vec!["AP".to_owned(), "Arc".to_owned()]);
        assert_eq!(isos[1].position, Vec3::new(30.0, 0.0, 64.0));
    }

    #[test]
    fn ion_beams_and_setup_beams() {
        use crate::seg::encode::{decimals, item, sequence, text as element};
        let mut file = InMemDicomObject::from_element_iter([
            element(tags::SOP_CLASS_UID, VR::UI, RTPLAN_SOP_CLASS),
            element(tags::SOP_INSTANCE_UID, VR::UI, "1.2.3"),
            element(tags::FRAME_OF_REFERENCE_UID, VR::UI, "1.2.4"),
            element(tags::APPROVAL_STATUS, VR::CS, "APPROVED"),
        ]);
        file.put(sequence(
            tags::ION_BEAM_SEQUENCE,
            vec![
                item([
                    element(tags::BEAM_NUMBER, VR::IS, "1"),
                    element(tags::BEAM_NAME, VR::LO, "G90"),
                    element(tags::RADIATION_TYPE, VR::CS, "PROTON"),
                    element(tags::TREATMENT_DELIVERY_TYPE, VR::CS, "TREATMENT"),
                    decimals(tags::VIRTUAL_SOURCE_AXIS_DISTANCES, &[2000.0, 1900.0]),
                    sequence(
                        tags::ION_CONTROL_POINT_SEQUENCE,
                        vec![
                            item([
                                decimals(tags::NOMINAL_BEAM_ENERGY, &[150.0]),
                                decimals(tags::GANTRY_ANGLE, &[90.0]),
                                decimals(tags::ISOCENTER_POSITION, &[1.0, 2.0, 3.0]),
                            ]),
                            item([decimals(tags::NOMINAL_BEAM_ENERGY, &[140.0])]),
                        ],
                    ),
                ]),
                item([
                    element(tags::BEAM_NUMBER, VR::IS, "2"),
                    element(tags::TREATMENT_DELIVERY_TYPE, VR::CS, "SETUP"),
                    sequence(
                        tags::ION_CONTROL_POINT_SEQUENCE,
                        vec![item([decimals(
                            tags::ISOCENTER_POSITION,
                            &[50.0, 0.0, 0.0],
                        )])],
                    ),
                ]),
            ],
        ));
        let mut bytes = Vec::new();
        file.with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
            .unwrap()
            .write_all(&mut bytes)
            .unwrap();
        let p = decode_rtplan(&bytes).unwrap();
        assert_eq!(p.frame_of_reference_uid.as_deref(), Some("1.2.4"));
        assert_eq!(p.approval_status, "APPROVED");
        let g = &p.beams[0];
        assert!(g.ion);
        // Virtual source-axis distances, X then Y, are the ion beam's, not a
        // source-axis distance.
        assert_eq!(
            (g.radiation.as_str(), g.energy, g.source_axis_distance),
            ("PROTON", Some(150.0), None)
        );
        let ion = g.ion_beam.as_ref().unwrap();
        assert_eq!(ion.virtual_sad, Some([2000.0, 1900.0]));
        assert_eq!(ion.mean_virtual_sad(), Some(1950.0));
        assert_eq!(g.isocenter, Some(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(p.beams[1].display_name(), "Faisceau 2");
        // The setup beam's isocentre is not a treatment isocentre.
        assert_eq!(p.isocenters().len(), 1);
    }

    /// A dual-layer beam (`X`, `Y`, `MLCX1` of 28 pairs at 500 mm from the
    /// source, `MLCX2` of 29 pairs at 400 mm, FFF), a beam on a turned,
    /// eccentric and tilted table top, and an electron beam with its
    /// applicator and insert.
    fn extended_beams() -> Vec<Beam> {
        let device = |kind, pairs: usize, boundaries: Vec<f64>, distance| LimitingDevice {
            kind,
            pairs,
            boundaries,
            source_distance: distance,
        };
        let at = |kind, values: Vec<f64>| DevicePositions {
            kind,
            positions: Some(values.into()),
        };
        let leaves = |pairs: usize, half: f64| -> Vec<f64> {
            (0..2 * pairs)
                .map(|i| if i < pairs { -half } else { half })
                .collect()
        };
        let halcyon = Beam {
            fluence_mode: Some("FFF".into()),
            devices: vec![
                device(DeviceType::X, 1, Vec::new(), None),
                device(DeviceType::Y, 1, Vec::new(), None),
                device(
                    DeviceType::MlcX1,
                    28,
                    (0..=28).map(|k| -140.0 + 10.0 * f64::from(k)).collect(),
                    Some(500.0),
                ),
                device(
                    DeviceType::MlcX2,
                    29,
                    (0..=29).map(|k| -145.0 + 10.0 * f64::from(k)).collect(),
                    Some(400.0),
                ),
            ],
            points: vec![ControlPoint {
                devices: vec![
                    at(DeviceType::X, vec![-140.0, 140.0]),
                    at(DeviceType::Y, vec![-140.0, 140.0]),
                    at(DeviceType::MlcX1, leaves(28, 30.0)),
                    at(DeviceType::MlcX2, leaves(29, 25.5)),
                ],
                ..ControlPoint::default()
            }],
            ..beam(1, "Halcyon", (0.0, 0.0), "NONE")
        };
        let tilted = Beam {
            couch: Some(20.0),
            collimator: Some(15.0),
            points: vec![ControlPoint {
                eccentric: Some(5.0),
                table_pitch: Some(3.0),
                table_roll: Some(-2.0),
                ..ControlPoint::default()
            }],
            ..beam(2, "Incliné", (90.0, 90.0), "NONE")
        };
        let electrons = Beam {
            radiation: "ELECTRON".into(),
            energy: Some(9.0),
            accessories: Accessories {
                applicator: Some(Applicator {
                    id: "A10".into(),
                    kind: ApplicatorType::ElectronSquare,
                    description: "Applicateur 10 × 10 cm".into(),
                    shape: Some(ApplicatorShape::Square(100.0)),
                    mounting_distance: Some(950.0),
                }),
                applicator_items: 1,
                blocks: vec![Block {
                    number: Some(1),
                    name: "Insert".into(),
                    kind: BlockType::Aperture,
                    divergence: Some(true),
                    tray_distance: Some(950.0),
                    outline: vec![[30.0, 0.0], [0.0, 30.0], [-30.0, 0.0], [0.0, -30.0]],
                }],
            },
            ..beam(3, "Électrons", (30.0, 30.0), "NONE")
        };
        vec![halcyon, tilted, electrons]
    }

    #[test]
    fn extended_photon_and_electron_plans_round_trip() {
        let mut p = plan(&[("TARGET", 60.0)], Some(30));
        p.class = PlanClass::VarianHalcyon;
        p.patient_setups = vec![PatientSetup {
            number: Some(1),
            position: "HFS".into(),
        }];
        p.beams = extended_beams();
        let ctx = RtPlanContext {
            series_number: 22,
            series_description: "Plan Halcyon".into(),
            ..RtPlanContext::default()
        };
        let bytes = encode_rtplan(&p, &ctx).unwrap();
        let obj = dicom_object::from_reader(&bytes[128..]).unwrap();
        assert_eq!(
            text(&obj, tags::SERIES_DESCRIPTION).as_deref(),
            Some("Plan Halcyon")
        );
        let back = decode_rtplan(&bytes).unwrap();
        assert_eq!(back.class, PlanClass::VarianHalcyon);
        let [halcyon, tilted, electrons] = &back.beams[..] else {
            panic!("{} beams", back.beams.len());
        };
        // Both layers, their source distances and positions, the fluence.
        assert_eq!(halcyon.devices, p.beams[0].devices);
        assert_eq!(halcyon.points[0].devices, p.beams[0].points[0].devices);
        assert_eq!(halcyon.fluence_mode.as_deref(), Some("FFF"));
        assert_eq!(halcyon.issues, []);
        let field = aperture(halcyon, 0).unwrap();
        // Layer 1 opens ± 30, layer 2 ± 25.5: the intersection is layer 2's
        // width over the 280 mm of the jaws.
        assert!(
            (field.area_mm2 - 51.0 * 280.0).abs() < 1e-6,
            "{}",
            field.area_mm2
        );
        assert_eq!(field.mlc.len(), 2);
        // The table top: support, eccentric, pitch and roll as written.
        assert_eq!((tilted.couch, tilted.collimator), (Some(20.0), Some(15.0)));
        let p0 = &tilted.points[0];
        assert_eq!(
            (p0.eccentric, p0.table_pitch, p0.table_roll),
            (Some(5.0), Some(3.0), Some(-2.0))
        );
        assert_eq!(
            tilted.table_top(),
            TableTop {
                support: 20.0,
                eccentric: 5.0,
                pitch: 3.0,
                roll: -2.0,
            }
        );
        assert_eq!(tilted.fluence_mode, None);
        // The electron beam: its applicator and insert make its field.
        assert_eq!(electrons.accessories, p.beams[2].accessories);
        assert_eq!(electrons.energy, Some(9.0));
        let field = electron_field(electrons).unwrap();
        assert!((field.aperture.area_mm2 - 1800.0).abs() < 1e-6);
        // Written again from what was read: the same file.
        assert_eq!(
            encode_rtplan(&back, &ctx).unwrap(),
            encode_rtplan(
                &decode_rtplan(&encode_rtplan(&back, &ctx).unwrap()).unwrap(),
                &ctx
            )
            .unwrap()
        );
    }

    #[test]
    fn halcyon_private_class_is_read_as_an_rt_plan() {
        // A standard plan says nothing of its class.
        let p = plan(&[("TARGET", 60.0)], Some(30));
        assert_eq!(round_trip(&p).class, PlanClass::RtPlan);
        // Varian's private « Halcyon RT Plan » class: read as an RT Plan, and said.
        let halcyon = RtPlan {
            class: PlanClass::VarianHalcyon,
            ..p.clone()
        };
        let bytes = encode_rtplan(&halcyon, &RtPlanContext::default()).unwrap();
        let obj = dicom_object::from_reader(&bytes[128..]).unwrap();
        assert_eq!(
            text(&obj, tags::SOP_CLASS_UID).as_deref(),
            Some(HALCYON_RTPLAN_SOP_CLASS)
        );
        let back = decode_rtplan(&bytes).unwrap();
        assert_eq!(back.class, PlanClass::VarianHalcyon);
        assert!(back.class.is_private());
        assert_eq!(back.label, p.label);
        assert_eq!(back.prescription(), Some(60.0));
        assert_eq!(
            PlanClass::from_uid("1.2.246.352.70.1.70"),
            Some(PlanClass::VarianHalcyon)
        );
        assert_eq!(
            PlanClass::from_uid(RTPLAN_SOP_CLASS),
            Some(PlanClass::RtPlan)
        );
        // Any other class is still refused (an RT Ion Plan is read: `ion`).
        for other in ["1.2.246.352.70.1.71", "1.2.840.10008.5.1.4.1.1.481.2", ""] {
            assert_eq!(PlanClass::from_uid(other), None, "{other}");
        }
        let mut obj = obj.into_inner();
        obj.put(element(
            tags::SOP_CLASS_UID,
            VR::UI,
            "1.2.840.10008.5.1.4.1.1.481.2",
        ));
        let mut dose = Vec::new();
        obj.with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
            .unwrap()
            .write_all(&mut dose)
            .unwrap();
        assert_eq!(
            decode_rtplan(&dose),
            Err(RtPlanError::NotRtPlan(
                "1.2.840.10008.5.1.4.1.1.481.2".into()
            ))
        );
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).norm() < 1e-9
    }

    #[test]
    fn sources_follow_the_gantry_couch_and_patient_position() {
        let d = |pos, g, c| source_direction(pos, g, TableTop::turned(c)).unwrap();
        // Head first supine: gantry 0 anterior (−y), 90 on the patient's
        // left (+x), 180 posterior, 270 on the right.
        assert!(close(d("HFS", 0.0, 0.0), Vec3::new(0.0, -1.0, 0.0)));
        assert!(close(d("HFS", 90.0, 0.0), Vec3::new(1.0, 0.0, 0.0)));
        assert!(close(d("HFS", 180.0, 0.0), Vec3::new(0.0, 1.0, 0.0)));
        assert!(close(d("HFS", 270.0, 0.0), Vec3::new(-1.0, 0.0, 0.0)));
        // Prone: gantry 0 posterior, 90 on the patient's right.
        assert!(close(d("HFP", 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)));
        assert!(close(d("HFP", 90.0, 0.0), Vec3::new(-1.0, 0.0, 0.0)));
        // Feet first supine: gantry 90 on the patient's right.
        assert!(close(d("FFS", 90.0, 0.0), Vec3::new(-1.0, 0.0, 0.0)));
        assert!(close(d("FFP", 90.0, 0.0), Vec3::new(1.0, 0.0, 0.0)));
        // Lying on the left side: gantry 0 on the patient's right.
        assert!(close(d("HFDL", 0.0, 0.0), Vec3::new(-1.0, 0.0, 0.0)));
        assert!(close(d("HFDR", 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0)));
        // The couch does not move a vertical beam; it turns a lateral one
        // out of the axial plane.
        assert!(close(d("HFS", 0.0, 90.0), Vec3::new(0.0, -1.0, 0.0)));
        assert!(d("HFS", 90.0, 90.0).z.abs() > 0.99);
        let level = TableTop::turned(0.0);
        assert_eq!(source_direction("SITTING", 0.0, level), None);
        assert_eq!(source_direction("", 0.0, level), None);
    }

    #[test]
    fn a_tilted_gantry_is_said_for_the_2d() {
        // The 2D axis comes from the summary, without the gantry pitch: a beam whose gantry
        // tilts at any point has none (the 3D refuses those points, `GantryPitch`).
        let mut beam = devices::tests::seed_ap_beam();
        beam.points.push(beam.points[0].clone());
        assert_eq!(beam.tilted_gantry(), None);
        beam.points[0].gantry_pitch = Some(0.005);
        assert_eq!(beam.tilted_gantry(), None);
        beam.points[0].gantry_pitch = Some(359.995);
        assert_eq!(beam.tilted_gantry(), None);
        beam.points[1].gantry_pitch = Some(5.0);
        assert_eq!(beam.tilted_gantry(), Some(5.0));
        beam.points[0].gantry_pitch = Some(-1.5);
        assert_eq!(beam.tilted_gantry(), Some(-1.5));
    }

    #[test]
    fn arcs_are_sampled_along_their_rotation() {
        let b = beam(1, "Arc", (181.0, 179.0), "CW");
        let g = gantry_samples(&b);
        assert_eq!((g[0], *g.last().unwrap(), g.len()), (181.0, 179.0, 73));
        assert!((g[1] - 185.97).abs() < 0.1);
        let cc = beam(1, "Arc", (30.0, 330.0), "CC");
        let g = gantry_samples(&cc);
        assert_eq!((g[0], *g.last().unwrap()), (30.0, 330.0));
        assert!(g[1] < 30.0);
        assert_eq!(
            gantry_samples(&beam(1, "AP", (0.0, 0.0), "NONE")),
            vec![0.0]
        );
    }

    #[test]
    fn largest_target_prescription_wins() {
        let p = round_trip(&plan(
            &[("TARGET", 50.0), ("ORGAN_AT_RISK", 70.0), ("TARGET", 60.0)],
            Some(30),
        ));
        assert_eq!(p.targets(), vec![50.0, 60.0]);
        assert_eq!(p.prescription(), Some(60.0));
    }

    #[test]
    fn truncated_plan_is_an_error_not_a_panic() {
        let bytes = encode_rtplan(
            &plan(&[("TARGET", 60.0)], Some(30)),
            &RtPlanContext::default(),
        )
        .unwrap();
        for cut in [0, 10, 132, bytes.len() / 2, bytes.len() - 3] {
            let _ = decode_rtplan(&bytes[..cut]);
        }
        assert!(decode_rtplan(&bytes[..bytes.len() / 2]).is_err());
        assert!(matches!(decode_rtplan(b"nope"), Err(RtPlanError::Parse(_))));
        // A plan with beam limiting devices, cut anywhere.
        let mut p = plan(&[("TARGET", 60.0)], Some(30));
        p.beams = vec![devices::tests::seed_ap_beam()];
        let bytes = encode_rtplan(&p, &RtPlanContext::default()).unwrap();
        assert_eq!(decode_rtplan(&bytes).unwrap().beams[0].devices.len(), 3);
        for cut in 0..bytes.len() {
            let _ = decode_rtplan(&bytes[..cut]);
        }
        assert!(decode_rtplan(&bytes[..bytes.len() / 2]).is_err());
    }

    #[test]
    fn first_control_point_gives_the_table_top_angles() {
        // DICOM requires the eccentric, pitch and roll angles of the table top
        // at the first control point: written (0 unless `points[0]` says
        // otherwise), so the frame assumes nothing.
        let mut p = plan(&[("TARGET", 60.0)], Some(30));
        p.patient_setups = vec![PatientSetup {
            number: Some(1),
            position: "HFS".into(),
        }];
        p.beams = vec![beam(1, "AP", (0.0, 0.0), "NONE")];
        let bytes = encode_rtplan(&p, &RtPlanContext::default()).unwrap();
        let back = decode_rtplan(&bytes).unwrap();
        let b = &back.beams[0];
        for cp in &b.points {
            assert_eq!(
                (cp.eccentric, cp.table_pitch, cp.table_roll),
                (Some(0.0), Some(0.0), Some(0.0))
            );
        }
        let f = frame::beam_frame(&back, b, 0).unwrap();
        assert!(f.assumed_zero.is_empty(), "{:?}", f.assumed_zero);
        // At the first control point only, pitch and roll in FL, each with
        // its rotation direction.
        let obj = dicom_object::from_reader(&bytes[128..]).unwrap();
        let written = items(&obj, tags::BEAM_SEQUENCE)[0].clone();
        let cps = items(&written, tags::CONTROL_POINT_SEQUENCE);
        let vr = |tag| cps[0].element(tag).unwrap().header().vr();
        assert_eq!(vr(tags::TABLE_TOP_ECCENTRIC_ANGLE), VR::DS);
        assert_eq!(vr(tags::TABLE_TOP_PITCH_ANGLE), VR::FL);
        assert_eq!(vr(tags::TABLE_TOP_ROLL_ANGLE), VR::FL);
        for direction in [
            tags::TABLE_TOP_ECCENTRIC_ROTATION_DIRECTION,
            tags::TABLE_TOP_PITCH_ROTATION_DIRECTION,
            tags::TABLE_TOP_ROLL_ROTATION_DIRECTION,
        ] {
            assert_eq!(text(&cps[0], direction).as_deref(), Some("NONE"));
        }
        assert!(cps[1].element(tags::TABLE_TOP_PITCH_ANGLE).is_err());
        // Angles given by the first point are written: a tilted table top is
        // read back as tilted, and turns the beam.
        p.beams[0].points = vec![ControlPoint {
            eccentric: Some(30.0),
            table_pitch: Some(1.5),
            table_roll: Some(-0.5),
            ..ControlPoint::default()
        }];
        let back = round_trip(&p);
        let cp = &back.beams[0].points[1];
        assert_eq!(
            (cp.eccentric, cp.table_pitch, cp.table_roll),
            (Some(30.0), Some(1.5), Some(-0.5))
        );
        let f = frame::beam_frame(&back, &back.beams[0], 0).unwrap();
        assert_eq!((f.couch, f.pitch, f.roll), (30.0, 1.5, -0.5));
        let table = TableTop {
            support: 0.0,
            eccentric: 30.0,
            pitch: 1.5,
            roll: -0.5,
        };
        assert_eq!(
            f.axes,
            beam_axes_on("HFS", f.gantry, f.collimator, table).unwrap()
        );
    }

    #[test]
    fn plan_without_dose_references_has_no_prescription() {
        let p = round_trip(&plan(&[], None));
        assert_eq!(p.prescription(), None);
        assert_eq!(p.fractions(None), None);
    }

    fn summed(summation: &str) -> DoseInfo {
        info("d", json!({"3004000A": {"vr": "CS", "Value": [summation]}}))
    }

    #[test]
    fn plan_dose_uses_the_prescription() {
        let p = plan(&[("TARGET", 60.0)], Some(30));
        let r = reference_dose(&summed("PLAN"), Ok(&p), 64.94, None);
        assert_eq!(r.gy, 60.0);
        assert_eq!(
            r.source,
            ReferenceSource::Prescription {
                plan_label: "Plan fantôme".into(),
                per_fraction: false
            }
        );
        assert_eq!(r.source.key(), "prescription");
    }

    #[test]
    fn fraction_dose_is_divided_by_the_fractions() {
        let p = plan(&[("TARGET", 60.0)], Some(30));
        let r = reference_dose(&summed("FRACTION"), Ok(&p), 2.2, None);
        assert!((r.gy - 2.0).abs() < 1e-12);
        assert!(matches!(
            r.source,
            ReferenceSource::Prescription {
                per_fraction: true,
                ..
            }
        ));
    }

    #[test]
    fn fraction_dose_without_fraction_count_falls_back() {
        let p = plan(&[("TARGET", 60.0)], None);
        let r = reference_dose(&summed("FRACTION"), Ok(&p), 2.2, None);
        assert_eq!(r.gy, 2.2);
        assert_eq!(
            r.source,
            ReferenceSource::Maximum(MaximumWhy::FractionsUnknown)
        );
    }

    #[test]
    fn beam_dose_falls_back_to_the_maximum() {
        let p = plan(&[("TARGET", 60.0)], Some(30));
        let r = reference_dose(&summed("BEAM"), Ok(&p), 32.47, None);
        assert_eq!(r.gy, 32.47);
        assert_eq!(
            r.source,
            ReferenceSource::Maximum(MaximumWhy::Summation("BEAM".into()))
        );
    }

    #[test]
    fn relative_dose_falls_back_to_the_maximum() {
        let p = plan(&[("TARGET", 60.0)], Some(30));
        let relative = info(
            "d",
            json!({"30040002": {"vr": "CS", "Value": ["RELATIVE"]}}),
        );
        let r = reference_dose(&relative, Ok(&p), 100.0, None);
        assert_eq!(r.source, ReferenceSource::Maximum(MaximumWhy::NotAbsolute));
        let error = info("d", json!({"30040004": {"vr": "CS", "Value": ["ERROR"]}}));
        let r = reference_dose(&error, Ok(&p), 3.0, None);
        assert_eq!(r.source, ReferenceSource::Maximum(MaximumWhy::DoseError));
    }

    #[test]
    fn plan_of_another_dose_is_ignored() {
        let mut p = plan(&[("TARGET", 60.0)], Some(30));
        p.sop_uid = "other".into();
        let r = reference_dose(&summed("PLAN"), Ok(&p), 64.94, None);
        assert_eq!(r.source, ReferenceSource::Maximum(MaximumWhy::PlanMismatch));
    }

    #[test]
    fn missing_plan_says_why() {
        let d = summed("PLAN");
        for (why, expected) in [
            (PlanUnavailable::NoReference, MaximumWhy::NoPlanReference),
            (PlanUnavailable::NotFound, MaximumWhy::PlanNotFound),
            (
                PlanUnavailable::Unreadable("x".into()),
                MaximumWhy::PlanUnreadable("x".into()),
            ),
        ] {
            let r = reference_dose(&d, Err(why), 64.94, None);
            assert_eq!(r.gy, 64.94);
            assert_eq!(r.source, ReferenceSource::Maximum(expected));
        }
        let p = plan(&[("ORGAN_AT_RISK", 20.0)], Some(30));
        assert_eq!(
            reference_dose(&d, Ok(&p), 64.94, None).source,
            ReferenceSource::Maximum(MaximumWhy::NoPrescription)
        );
    }

    #[test]
    fn user_reference_always_wins() {
        let p = plan(&[("TARGET", 60.0)], Some(30));
        let r = reference_dose(&summed("BEAM"), Ok(&p), 32.0, Some(50.0));
        assert_eq!((r.gy, r.source.key()), (50.0, "user"));
        // A typed value that is not a dose is ignored.
        let r = reference_dose(&summed("PLAN"), Ok(&p), 64.94, Some(f64::NAN));
        assert_eq!(r.gy, 60.0);
    }
}
