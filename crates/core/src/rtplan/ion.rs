//! Ion beams of an RT Ion Plan (PS3.3 C.8.8.25): the particle, the scan mode, the virtual
//! source-axis distances (X then Y of the gantry), the snout, range shifters, lateral spreading
//! devices, range modulators and ion blocks (read and named, never drawn), the unit of the
//! meterset (Primary Dosimeter Unit: MU or NP, type 1 for ions), and the energy layers with
//! their scan spots.
//!
//! Layers: one per pair of control points (2k, 2k + 1) of the same energy and the same spot
//! positions, the weights at the first, zeros at the second (C.8.8.25.7); pairs of the same
//! energy stay separate layers. A beam outside that scheme (an odd count, positions that differ
//! within a pair, weights at the second point…) is read segment by segment (point i and the
//! weights of point i, up to point i + 1; segments that deliver nothing dropped) and says so
//! (`BeamIssue::LayersOutOfPairs`): never a guessed merge. A point without Scan Spot Meterset
//! Weights (1C, required in a modulated beam) delivers nothing when nothing follows it (the
//! last point, or an unchanged cumulative weight up to the next point: the weights of a point
//! sum to that difference), as the second point of a pair; else its spots are unreadable.
//! Attributes absent from a point are
//! inherited from the previous one as for photons, except the spot weights, which describe the
//! interval up to the next point. Spot positions are in the IEC GANTRY system (they do not turn
//! with the collimator), projected onto the isocentre plane, mm; the meterset of a spot is
//! Beam Meterset × its weight / Final Cumulative Meterset Weight, in the Primary Dosimeter
//! Unit.
//!
//! Budget: the plan keeps at most `MAX_SPOTS` spots in all (positions and weights); a beam
//! whose layers would hold more keeps its layers without their spots (`BeamIssue::TooManySpots`),
//! counted before any spot is read: those are never converted nor allocated. Reading is linear
//! in the file: pairs are compared on the stored values, without copies. The
//! writer only serves the seed and tests.

use std::sync::Arc;

use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;

use super::accessories::BlockType;
use super::devices::{BeamIssue, ControlPoint};
use super::{Beam, int, items, number, text};
use crate::seg::encode::{Element, decimals, item, lo, sequence, text as element};

/// Most scan spots a plan keeps, all its ion beams together (positions and weights): far beyond
/// a real plan (10⁵ spots read in 0.6 ms, BF-16 probes), it bounds what a crafted file costs.
pub const MAX_SPOTS: usize = 1 << 20;

/// The particle of an ion beam (Radiation Type, 300A,00C6).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Particle {
    /// `PROTON`: hydrogen ions.
    #[default]
    Proton,
    /// `ION`: a single non-hydrogen species, with its Radiation Atomic Number (Z), Mass Number
    /// (A) and Charge State when given (required by PS3.3 for `ION`, never guessed).
    Ion {
        atomic_number: Option<i32>,
        mass_number: Option<i32>,
        charge_state: Option<i32>,
    },
    /// `MIXED_ION`: protons and ions, or several ions (the species are given per control point,
    /// not read).
    MixedIon,
    /// Any other value, as written (`PHOTON`, empty when absent…).
    Other(String),
}

impl Particle {
    fn read(beam: &InMemDicomObject) -> Particle {
        let radiation = text(beam, tags::RADIATION_TYPE).unwrap_or_default();
        match radiation.trim().to_ascii_uppercase().as_str() {
            "PROTON" => Particle::Proton,
            "ION" => Particle::Ion {
                atomic_number: int(beam, tags::RADIATION_ATOMIC_NUMBER),
                mass_number: int(beam, tags::RADIATION_MASS_NUMBER),
                charge_state: int(beam, tags::RADIATION_CHARGE_STATE),
            },
            "MIXED_ION" => Particle::MixedIon,
            _ => Particle::Other(radiation.trim().to_owned()),
        }
    }

    /// Its Radiation Type.
    pub fn key(&self) -> &str {
        match self {
            Particle::Proton => "PROTON",
            Particle::Ion { .. } => "ION",
            Particle::MixedIon => "MIXED_ION",
            Particle::Other(other) => other,
        }
    }
}

/// Scan Mode (300A,0308) of an ion beam.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ScanMode {
    /// `NONE`: no beam scanning (passive).
    None,
    /// `UNIFORM`: uniform scanning (passive in effect: no spot map).
    Uniform,
    /// `MODULATED`: pencil beam scanning, spots and weights per control point.
    #[default]
    Modulated,
    /// `MODULATED_SPEC`: modulated, of the Modulated Scan Mode Type (300A,0309) given
    /// (`STATIONARY`, `LEAPING`, `LINEAR`; empty when absent).
    ModulatedSpec(String),
    /// Any other value, as written (empty when absent).
    Other(String),
}

impl ScanMode {
    fn read(beam: &InMemDicomObject) -> ScanMode {
        let mode = text(beam, tags::SCAN_MODE).unwrap_or_default();
        match mode.trim().to_ascii_uppercase().as_str() {
            "NONE" => ScanMode::None,
            "UNIFORM" => ScanMode::Uniform,
            "MODULATED" => ScanMode::Modulated,
            "MODULATED_SPEC" => ScanMode::ModulatedSpec(
                text(beam, tags::MODULATED_SCAN_MODE_TYPE)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
            ),
            _ => ScanMode::Other(mode.trim().to_owned()),
        }
    }

    pub fn key(&self) -> &str {
        match self {
            ScanMode::None => "NONE",
            ScanMode::Uniform => "UNIFORM",
            ScanMode::Modulated => "MODULATED",
            ScanMode::ModulatedSpec(_) => "MODULATED_SPEC",
            ScanMode::Other(other) => other,
        }
    }

    /// Whether the beam is scanned spot by spot (`MODULATED`, `MODULATED_SPEC`): only then are
    /// its spots drawn.
    pub fn is_modulated(&self) -> bool {
        matches!(self, ScanMode::Modulated | ScanMode::ModulatedSpec(_))
    }
}

/// Primary Dosimeter Unit (300A,00B3) of a beam: the unit of its meterset
/// (`MU` or `MINUTE` for photons and electrons, `MU` or `NP` for ions).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DosimeterUnit {
    /// `MU`: monitor units.
    #[default]
    Mu,
    /// `MINUTE`: treatment time, in minutes (photons: Gamma Knife, cobalt).
    Minute,
    /// `NP`: number of particles.
    Np,
    /// Any other value, as written (empty when absent): the meterset has no unit (said).
    Other(String),
}

impl DosimeterUnit {
    /// The unit of `beam`, from the Ion Beam Sequence when `ion`.
    pub(super) fn read(beam: &InMemDicomObject, ion: bool) -> DosimeterUnit {
        let unit = text(beam, tags::PRIMARY_DOSIMETER_UNIT).unwrap_or_default();
        match unit.trim().to_ascii_uppercase().as_str() {
            "MU" => DosimeterUnit::Mu,
            "MINUTE" if !ion => DosimeterUnit::Minute,
            "NP" if ion => DosimeterUnit::Np,
            _ => DosimeterUnit::Other(unit.trim().to_owned()),
        }
    }

    /// `MU`, `min`, `NP`, else `None` (no unit).
    pub fn unit(&self) -> Option<&'static str> {
        match self {
            DosimeterUnit::Mu => Some("MU"),
            DosimeterUnit::Minute => Some("min"),
            DosimeterUnit::Np => Some("NP"),
            DosimeterUnit::Other(_) => None,
        }
    }

    /// The value written in the file.
    pub(super) fn code(&self) -> &str {
        match self {
            DosimeterUnit::Mu => "MU",
            DosimeterUnit::Minute => "MINUTE",
            DosimeterUnit::Np => "NP",
            DosimeterUnit::Other(other) => other,
        }
    }
}

/// An item of the Snout Sequence (300A,030C). PS3.3 gives it no size: named, never drawn.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snout {
    pub id: String,
    pub accessory_code: String,
}

/// An item of the Range Shifter Sequence (300A,0314).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RangeShifter {
    pub number: Option<i32>,
    pub id: String,
    /// Range Shifter Type: `ANALOG`, `BINARY`, as written.
    pub kind: String,
    /// Material ID (300A,00E1).
    pub material: String,
    pub description: String,
}

/// An item of the Lateral Spreading Device Sequence (300A,0332) or of the Range Modulator
/// Sequence (300A,0342).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IonDevice {
    pub number: Option<i32>,
    pub id: String,
    /// Its type as written: `SCATTERER`, `MAGNET`; `FIXED`, `WHL_FIXEDWEIGHTS`,
    /// `WHL_MODWEIGHTS`.
    pub kind: String,
    pub description: String,
}

/// An item of the Ion Block Sequence (300A,03A6): named, its outline not read nor drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct IonBlock {
    pub number: Option<i32>,
    pub name: String,
    pub kind: BlockType,
}

/// An item of the Range Shifter Settings Sequence (300A,0360) of a control point.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RangeShifterSetting {
    /// Referenced Range Shifter Number (300C,0100).
    pub number: Option<i32>,
    /// Range Shifter Setting (300A,0362), machine specific, as written.
    pub setting: String,
    /// Isocenter to Range Shifter Distance (300A,0364), mm.
    pub isocenter_distance: Option<f64>,
    /// Range Shifter Water Equivalent Thickness (300A,0366), mm.
    pub water_equivalent_thickness: Option<f64>,
}

/// A scan spot of an energy layer: its position in the IEC GANTRY system projected onto the
/// isocentre plane (mm), its meterset weight, and its meterset (Beam Meterset × weight / Final
/// Cumulative Meterset Weight, in the beam's unit; `None` without either).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f64,
    pub y: f64,
    pub weight: f64,
    pub meterset: Option<f64>,
}

/// An energy layer: a pair of control points (2k, 2k + 1), or one segment (i, i + 1) of a beam
/// outside the pairs scheme (`IonBeam::paired`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EnergyLayer {
    /// Nominal Beam Energy (MeV per nucleon, at the nozzle entrance).
    pub energy_mev: Option<f64>,
    /// The control points it spans (indices in the Ion Control Point Sequence).
    pub control_points: [usize; 2],
    /// Scan Spot Tune ID (300A,0390).
    pub tune_id: Option<Arc<str>>,
    /// Scanning Spot Size (300A,0398): FWHM in air at the isocentre along X then Y of the
    /// gantry, mm.
    pub spot_size: Option<[f64; 2]>,
    /// Number of Paintings (300A,039A).
    pub paintings: Option<u32>,
    /// Snout Position (300A,030D) at its first point: mm from the isocentre to the downstream
    /// side of the snout.
    pub snout_position: Option<f64>,
    /// Range shifter settings at its first point.
    pub range_shifter_settings: Arc<[RangeShifterSetting]>,
    /// Number of spots its first point gives (0 when unreadable), its spots dropped or not
    /// (dropped beyond `MAX_SPOTS`: counted on the shape of the data, the values not read).
    pub spot_count: usize,
    /// Its spots (empty when unreadable, passive, or dropped beyond `MAX_SPOTS`).
    pub spots: Vec<Spot>,
    /// Beam Meterset × (Cumulative Meterset Weight of its last point − of its first) / Final
    /// Cumulative Meterset Weight, in the beam's unit; `None` without either.
    pub meterset: Option<f64>,
}

/// What an Ion Beam Sequence item says beyond the common beam (`Beam::ion_beam`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IonBeam {
    pub particle: Particle,
    pub scan_mode: ScanMode,
    /// Virtual Source-Axis Distances (300A,030A): along X then Y of the gantry, mm; `None`
    /// unless two finite positive values.
    pub virtual_sad: Option<[f64; 2]>,
    pub snouts: Vec<Snout>,
    pub range_shifters: Vec<RangeShifter>,
    pub lateral_spreading: Vec<IonDevice>,
    pub range_modulators: Vec<IonDevice>,
    pub blocks: Vec<IonBlock>,
    /// Primary Dosimeter Unit: the unit of `meterset` and of the layers' and spots' metersets.
    pub dosimeter_unit: DosimeterUnit,
    /// Beam Meterset (300A,0086) of the fraction group that references the beam.
    pub meterset: Option<f64>,
    /// Whether the layers are the pairs of control points of PS3.3 C.8.8.25.7 (else segments,
    /// said by `BeamIssue::LayersOutOfPairs`).
    pub paired: bool,
    pub layers: Vec<EnergyLayer>,
}

impl IonBeam {
    /// Spots its layers keep.
    pub fn spots(&self) -> impl Iterator<Item = &Spot> {
        self.layers.iter().flat_map(|l| l.spots.iter())
    }

    /// Spots its control points give (kept or dropped).
    pub fn spot_count(&self) -> usize {
        self.layers.iter().map(|l| l.spot_count).sum()
    }

    /// Lowest and highest layer energies (MeV per nucleon).
    pub fn energy_range(&self) -> Option<(f64, f64)> {
        self.layers
            .iter()
            .filter_map(|l| l.energy_mev)
            .fold(None, |r, e| match r {
                None => Some((e, e)),
                Some((lo, hi)) => Some((lo.min(e), hi.max(e))),
            })
    }

    /// The source distance drawn: the virtual source-axis distance, the mean of X and Y when
    /// they differ (`BeamFrame::ion_source` says it).
    pub fn mean_virtual_sad(&self) -> Option<f64> {
        self.virtual_sad
            .map(|[x, y]| if x == y { x } else { (x + y) / 2.0 })
    }
}

/// The values of an element (`None` when absent; `get`, not `element`: a missing element's
/// error captures a backtrace, ~30 µs).
fn value(obj: &InMemDicomObject, tag: Tag) -> Option<&PrimitiveValue> {
    obj.get(tag).and_then(|e| e.value().primitive())
}

/// Every value of an element, all finite numbers, else `None`.
fn floats(value: &PrimitiveValue) -> Option<Vec<f64>> {
    let v = value.to_multi_float64().ok()?;
    v.iter().all(|x| x.is_finite()).then_some(v)
}

/// Whether every value is 0 (a value that is not a number is not 0).
fn all_zero(value: &PrimitiveValue) -> bool {
    match value {
        PrimitiveValue::F32(v) => v.iter().all(|w| *w == 0.0),
        PrimitiveValue::F64(v) => v.iter().all(|w| *w == 0.0),
        other => other
            .to_multi_float64()
            .is_ok_and(|v| v.iter().all(|w| *w == 0.0)),
    }
}

/// Whether two points give the same values (the same element when inherited).
fn same(a: Option<&PrimitiveValue>, b: Option<&PrimitiveValue>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => std::ptr::eq(a, b) || a == b,
        (None, None) => true,
        _ => false,
    }
}

/// The spot data of one control point, borrowed from the file.
#[derive(Clone, Copy, Default)]
struct RawPoint<'a> {
    /// Scan Spot Position Map: the point's, else inherited.
    positions: Option<&'a PrimitiveValue>,
    /// Scan Spot Meterset Weights of the point only (never inherited).
    weights: Option<&'a PrimitiveValue>,
    /// Number of Scan Spot Positions: the point's, else inherited.
    count: Option<&'a PrimitiveValue>,
}

/// A value an attribute takes at a point: its own, else the previous point's.
fn inherit<T: Clone>(own: Option<T>, previous: Option<&T>) -> Option<T> {
    own.or_else(|| previous.cloned())
}

/// What the layers of a beam take from each control point (inherited).
#[derive(Clone, Default)]
struct PointSettings {
    tune_id: Option<Arc<str>>,
    spot_size: Option<[f64; 2]>,
    paintings: Option<u32>,
    snout_position: Option<f64>,
    range_shifters: Arc<[RangeShifterSetting]>,
}

fn range_shifter_settings(point: &InMemDicomObject) -> Option<Arc<[RangeShifterSetting]>> {
    point
        .get(tags::RANGE_SHIFTER_SETTINGS_SEQUENCE)
        .and_then(|e| e.items())
        .map(|settings| {
            settings
                .iter()
                .map(|s| RangeShifterSetting {
                    number: int(s, tags::REFERENCED_RANGE_SHIFTER_NUMBER),
                    setting: text(s, tags::RANGE_SHIFTER_SETTING).unwrap_or_default(),
                    isocenter_distance: number(s, tags::ISOCENTER_TO_RANGE_SHIFTER_DISTANCE),
                    water_equivalent_thickness: number(
                        s,
                        tags::RANGE_SHIFTER_WATER_EQUIVALENT_THICKNESS,
                    ),
                })
                .collect()
        })
}

#[cfg(test)]
thread_local! {
    /// Spots `read_spots` converted on this thread (tests: what the budget leaves unread).
    static SPOTS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The spots of a point, `None` when unreadable: `2N` finite positions, `N` finite weights, and
/// `N` = Number of Scan Spot Positions when given. `factor`: Beam Meterset / Final Cumulative
/// Meterset Weight.
fn read_spots(raw: &RawPoint, factor: Option<f64>) -> Option<Vec<Spot>> {
    let n = spot_shape(raw)?;
    let (positions, weights) = (raw.positions?, raw.weights?);
    #[cfg(test)]
    SPOTS_READ.with(|count| count.set(count.get() + n));
    let spot = |x: f64, y: f64, weight: f64| Spot {
        x,
        y,
        weight,
        meterset: factor.map(|f| f * weight),
    };
    let spots: Vec<Spot> = match (positions, weights) {
        // The VR of both (FL): read in place.
        (PrimitiveValue::F32(p), PrimitiveValue::F32(w)) => p
            .as_chunks::<2>()
            .0
            .iter()
            .zip(w.iter())
            .map(|(&[x, y], &w)| spot(f64::from(x), f64::from(y), f64::from(w)))
            .collect(),
        _ => {
            let (p, w) = (floats(positions)?, floats(weights)?);
            if p.len() != 2 * n || w.len() != n {
                return None;
            }
            p.as_chunks::<2>()
                .0
                .iter()
                .zip(w)
                .map(|(&[x, y], w)| spot(x, y, w))
                .collect()
        }
    };
    spots
        .iter()
        .all(|s| s.x.is_finite() && s.y.is_finite() && s.weight.is_finite())
        .then_some(spots)
}

/// How many spots a point gives when its data has the shape of `read_spots` (`2N` positions,
/// `N` weights, `N` = Number of Scan Spot Positions when given), counted without reading the
/// values; `None` otherwise.
fn spot_shape(raw: &RawPoint) -> Option<usize> {
    let (positions, weights) = (raw.positions?, raw.weights?);
    let n = weights.multiplicity() as usize;
    if positions.multiplicity() as usize != 2 * n {
        return None;
    }
    if let Some(count) = raw.count {
        let given = count.to_int::<i64>().ok()?;
        if usize::try_from(given).ok()? != n {
            return None;
        }
    }
    Some(n)
}

/// How many spots a point gives (positions / 2), without reading them.
fn spot_multiplicity(raw: &RawPoint) -> usize {
    raw.positions.map_or(0, |p| p.multiplicity() as usize / 2)
}

fn ion_devices(beam: &InMemDicomObject, sequence: Tag, tags4: [Tag; 4]) -> Vec<IonDevice> {
    let [number, id, kind, description] = tags4;
    items(beam, sequence)
        .iter()
        .map(|d| IonDevice {
            number: int(d, number),
            id: text(d, id).unwrap_or_default(),
            kind: text(d, kind).unwrap_or_default(),
            description: text(d, description).unwrap_or_default(),
        })
        .collect()
}

/// The ion beam of an Ion Beam Sequence item: its Ion Control Point Sequence items `points`,
/// resolved by `devices::read` (`resolved`: energies, cumulative weights), its Beam Meterset
/// `meterset`, the spots it keeps out of the plan's `budget`; its issues appended to `issues`.
pub(super) fn read(
    beam: &InMemDicomObject,
    points: &[InMemDicomObject],
    resolved: &[ControlPoint],
    meterset: Option<f64>,
    budget: &mut usize,
    issues: &mut Vec<BeamIssue>,
) -> IonBeam {
    let virtual_sad = value(beam, tags::VIRTUAL_SOURCE_AXIS_DISTANCES)
        .and_then(floats)
        .and_then(|v| match v[..] {
            [x, y] if x > 0.0 && y > 0.0 => Some([x, y]),
            _ => None,
        });
    let final_weight = number(beam, tags::FINAL_CUMULATIVE_METERSET_WEIGHT);
    let factor = match (meterset, final_weight) {
        (Some(m), Some(w)) if w > 0.0 => Some(m / w),
        _ => None,
    };
    // Spot data and settings of each point, inherited as the other attributes (weights apart).
    let mut raw: Vec<RawPoint> = Vec::with_capacity(points.len());
    let mut settings: Vec<PointSettings> = Vec::with_capacity(points.len());
    for p in points {
        let (previous, before) = (raw.last().copied(), settings.last());
        raw.push(RawPoint {
            positions: value(p, tags::SCAN_SPOT_POSITION_MAP)
                .or(previous.and_then(|q| q.positions)),
            weights: value(p, tags::SCAN_SPOT_METERSET_WEIGHTS),
            count: value(p, tags::NUMBER_OF_SCAN_SPOT_POSITIONS).or(previous.and_then(|q| q.count)),
        });
        let spot_size = value(p, tags::SCANNING_SPOT_SIZE)
            .map(|v| floats(v).and_then(|v| <[f64; 2]>::try_from(v).ok()));
        let current = PointSettings {
            tune_id: inherit(
                text(p, tags::SCAN_SPOT_TUNE_ID).map(Arc::from),
                before.and_then(|s| s.tune_id.as_ref()),
            ),
            // Given but unreadable: unknown, not inherited.
            spot_size: match spot_size {
                Some(given) => given,
                None => before.and_then(|s| s.spot_size),
            },
            paintings: inherit(
                int(p, tags::NUMBER_OF_PAINTINGS).and_then(|n| u32::try_from(n).ok()),
                before.and_then(|s| s.paintings.as_ref()),
            ),
            snout_position: inherit(
                number(p, tags::SNOUT_POSITION),
                before.and_then(|s| s.snout_position.as_ref()),
            ),
            range_shifters: range_shifter_settings(p)
                .or_else(|| before.map(|s| s.range_shifters.clone()))
                .unwrap_or_default(),
        };
        settings.push(current);
    }
    let n = points.len();
    let energy = |k: usize| resolved.get(k).and_then(|p| p.energy);
    let cumulative = |k: usize| resolved.get(k).and_then(|p| p.weight);
    // Whether point `i` delivers nothing up to the next point: its weights all 0 or, without
    // weights (required in a modulated beam, PS3.3), nothing follows it — the last point, or a
    // cumulative weight that does not change up to the next point: by the rule that the sum of
    // a point's weights is that difference, its weights would be zeros. Never guessed from an
    // unknown cumulative weight.
    let silent = |i: usize| match raw[i].weights {
        Some(w) => all_zero(w),
        None => i + 1 == n || cumulative(i).is_some_and(|w| cumulative(i + 1) == Some(w)),
    };
    // The pairs of C.8.8.25.7: same energy, same positions, nothing delivered from the second
    // point (none without spots).
    let paired = n >= 2
        && n % 2 == 0
        && (0..n / 2).all(|k| {
            let (a, b) = (&raw[2 * k], &raw[2 * k + 1]);
            energy(2 * k).is_some()
                && energy(2 * k) == energy(2 * k + 1)
                && same(a.positions, b.positions)
                && match a.positions {
                    None => b.weights.is_none_or(all_zero),
                    Some(_) => silent(2 * k + 1),
                }
        });
    let spans: Vec<[usize; 2]> = if paired {
        (0..n / 2).map(|k| [2 * k, 2 * k + 1]).collect()
    } else if n == 0 {
        Vec::new()
    } else {
        issues.push(BeamIssue::LayersOutOfPairs);
        if n == 1 {
            vec![[0, 0]]
        } else {
            // A segment whose spots deliver nothing is no layer.
            (0..n - 1)
                .filter(|&i| raw[i].positions.is_none() || !silent(i))
                .map(|i| [i, i + 1])
                .collect()
        }
    };
    // Counted on the multiplicity of the values, before any is read: beyond the budget, the
    // spots are neither read nor allocated (their count checked on the shape alone).
    let total: usize = spans.iter().map(|&[i, _]| spot_multiplicity(&raw[i])).sum();
    let keep = total <= *budget;
    if !keep {
        issues.push(BeamIssue::TooManySpots);
    }
    let layers = spans
        .into_iter()
        .map(|[i, j]| {
            let s = &settings[i];
            let (spot_count, spots) = match raw[i].positions {
                Some(_) => {
                    let read = match keep {
                        true => read_spots(&raw[i], factor).map(|s| (s.len(), s)),
                        false => spot_shape(&raw[i]).map(|n| (n, Vec::new())),
                    };
                    read.unwrap_or_else(|| {
                        issues.push(BeamIssue::Spots { point: i });
                        (0, Vec::new())
                    })
                }
                None if raw[i].weights.is_some() => {
                    issues.push(BeamIssue::Spots { point: i });
                    (0, Vec::new())
                }
                None => (0, Vec::new()),
            };
            *budget -= spots.len();
            EnergyLayer {
                energy_mev: energy(i),
                control_points: [i, j],
                tune_id: s.tune_id.clone(),
                spot_size: s.spot_size,
                paintings: s.paintings,
                snout_position: s.snout_position,
                range_shifter_settings: s.range_shifters.clone(),
                spot_count,
                spots,
                meterset: match (factor, cumulative(i), cumulative(j)) {
                    (Some(f), Some(a), Some(b)) => Some(f * (b - a)),
                    _ => None,
                },
            }
        })
        .collect();
    IonBeam {
        particle: Particle::read(beam),
        scan_mode: ScanMode::read(beam),
        virtual_sad,
        snouts: items(beam, tags::SNOUT_SEQUENCE)
            .iter()
            .map(|s| Snout {
                id: text(s, tags::SNOUT_ID).unwrap_or_default(),
                accessory_code: text(s, tags::ACCESSORY_CODE).unwrap_or_default(),
            })
            .collect(),
        range_shifters: items(beam, tags::RANGE_SHIFTER_SEQUENCE)
            .iter()
            .map(|r| RangeShifter {
                number: int(r, tags::RANGE_SHIFTER_NUMBER),
                id: text(r, tags::RANGE_SHIFTER_ID).unwrap_or_default(),
                kind: text(r, tags::RANGE_SHIFTER_TYPE).unwrap_or_default(),
                material: text(r, tags::MATERIAL_ID).unwrap_or_default(),
                description: text(r, tags::RANGE_SHIFTER_DESCRIPTION).unwrap_or_default(),
            })
            .collect(),
        lateral_spreading: ion_devices(
            beam,
            tags::LATERAL_SPREADING_DEVICE_SEQUENCE,
            [
                tags::LATERAL_SPREADING_DEVICE_NUMBER,
                tags::LATERAL_SPREADING_DEVICE_ID,
                tags::LATERAL_SPREADING_DEVICE_TYPE,
                tags::LATERAL_SPREADING_DEVICE_DESCRIPTION,
            ],
        ),
        range_modulators: ion_devices(
            beam,
            tags::RANGE_MODULATOR_SEQUENCE,
            [
                tags::RANGE_MODULATOR_NUMBER,
                tags::RANGE_MODULATOR_ID,
                tags::RANGE_MODULATOR_TYPE,
                tags::RANGE_MODULATOR_DESCRIPTION,
            ],
        ),
        blocks: items(beam, tags::ION_BLOCK_SEQUENCE)
            .iter()
            .map(|b| IonBlock {
                number: int(b, tags::BLOCK_NUMBER),
                name: text(b, tags::BLOCK_NAME).unwrap_or_default(),
                kind: BlockType::parse(&text(b, tags::BLOCK_TYPE).unwrap_or_default()),
            })
            .collect(),
        dosimeter_unit: DosimeterUnit::read(beam, true),
        meterset,
        paired,
        layers,
    }
}

/// Convex hull of every spot of `beam` (all layers), counter-clockwise in the gantry's X, Y of
/// the isocentre plane, without collinear vertices (Andrew's monotone chain); one or two points
/// for fewer distinct spots, empty without spots.
pub fn envelope(beam: &IonBeam) -> Vec<[f64; 2]> {
    let mut points: Vec<[f64; 2]> = beam.spots().map(|s| [s.x, s.y]).collect();
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut hull: Vec<[f64; 2]> = Vec::with_capacity(2 * points.len());
    for &p in &points {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    let lower = hull.len() + 1;
    for &p in points.iter().rev().skip(1) {
        while hull.len() >= lower && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    hull.pop();
    if hull.len() < 3 {
        // Every spot on one line: its two ends.
        return vec![points[0], points[points.len() - 1]];
    }
    hull
}

fn floats_element(tag: Tag, values: impl IntoIterator<Item = f64>) -> Element {
    DataElement::new(
        tag,
        VR::FL,
        PrimitiveValue::F32(values.into_iter().map(|v| v as f32).collect()),
    )
}

/// An Ion Beam Sequence item of `b` (seed, tests): its particle, scan mode, virtual
/// source-axis distances, dosimeter unit, snouts, range shifters, and two control points per
/// energy layer (the spots and weights at the first, zeros at the second; cumulative weights
/// from the spot weights, 1 per layer without spots), the angles and the isocentre of the
/// beam's summary and the table top pitch and roll of `points[0]` at the first point, the snout
/// position and the range shifter settings of each layer at its first point.
pub(super) fn beam_item(b: &Beam) -> InMemDicomObject {
    let ion = b.ion_beam.clone().unwrap_or_default();
    let mut cumulative = 0.0;
    let mut points = Vec::with_capacity(2 * ion.layers.len());
    for (k, layer) in ion.layers.iter().enumerate() {
        let delivered = if layer.spots.is_empty() {
            1.0
        } else {
            layer.spots.iter().map(|s| s.weight).sum()
        };
        for second in [false, true] {
            let index = 2 * k + usize::from(second);
            let mut e = vec![
                element(tags::CONTROL_POINT_INDEX, VR::IS, &index.to_string()),
                decimals(tags::CUMULATIVE_METERSET_WEIGHT, &[cumulative]),
            ];
            if let Some(energy) = layer.energy_mev {
                e.push(decimals(tags::NOMINAL_BEAM_ENERGY, &[energy]));
            }
            if index == 0 {
                e.push(decimals(
                    tags::GANTRY_ANGLE,
                    &[b.gantry_start.unwrap_or(0.0)],
                ));
                e.push(element(tags::GANTRY_ROTATION_DIRECTION, VR::CS, "NONE"));
                e.push(floats_element(tags::GANTRY_PITCH_ANGLE, [0.0]));
                e.push(element(
                    tags::GANTRY_PITCH_ROTATION_DIRECTION,
                    VR::CS,
                    "NONE",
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
                let first = b.points.first();
                let table =
                    |of: fn(&ControlPoint) -> Option<f64>| first.and_then(of).unwrap_or(0.0);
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
                    e.push(floats_element(angle, [value]));
                    e.push(element(direction, VR::CS, "NONE"));
                }
                if let Some(iso) = b.isocenter {
                    e.push(decimals(tags::ISOCENTER_POSITION, &[iso.x, iso.y, iso.z]));
                }
            }
            if !second {
                if let Some(snout) = layer.snout_position {
                    e.push(floats_element(tags::SNOUT_POSITION, [snout]));
                }
                if !layer.range_shifter_settings.is_empty() {
                    e.push(sequence(
                        tags::RANGE_SHIFTER_SETTINGS_SEQUENCE,
                        layer
                            .range_shifter_settings
                            .iter()
                            .map(|s| {
                                let mut f = vec![
                                    element(
                                        tags::REFERENCED_RANGE_SHIFTER_NUMBER,
                                        VR::IS,
                                        &s.number.unwrap_or(1).to_string(),
                                    ),
                                    lo(tags::RANGE_SHIFTER_SETTING, &s.setting),
                                ];
                                if let Some(d) = s.isocenter_distance {
                                    f.push(floats_element(
                                        tags::ISOCENTER_TO_RANGE_SHIFTER_DISTANCE,
                                        [d],
                                    ));
                                }
                                if let Some(t) = s.water_equivalent_thickness {
                                    f.push(floats_element(
                                        tags::RANGE_SHIFTER_WATER_EQUIVALENT_THICKNESS,
                                        [t],
                                    ));
                                }
                                item(f)
                            })
                            .collect(),
                    ));
                }
            }
            if !layer.spots.is_empty() {
                if let Some(tune) = &layer.tune_id {
                    e.push(element(tags::SCAN_SPOT_TUNE_ID, VR::SH, tune));
                }
                e.push(element(
                    tags::NUMBER_OF_SCAN_SPOT_POSITIONS,
                    VR::IS,
                    &layer.spots.len().to_string(),
                ));
                e.push(floats_element(
                    tags::SCAN_SPOT_POSITION_MAP,
                    layer.spots.iter().flat_map(|s| [s.x, s.y]),
                ));
                e.push(floats_element(
                    tags::SCAN_SPOT_METERSET_WEIGHTS,
                    layer
                        .spots
                        .iter()
                        .map(|s| if second { 0.0 } else { s.weight }),
                ));
                if let Some(size) = layer.spot_size {
                    e.push(floats_element(tags::SCANNING_SPOT_SIZE, size));
                }
                e.push(element(
                    tags::NUMBER_OF_PAINTINGS,
                    VR::IS,
                    &layer.paintings.unwrap_or(1).to_string(),
                ));
            }
            points.push(item(e));
            if !second {
                cumulative += delivered;
            }
        }
    }
    let mut radiation = vec![element(tags::RADIATION_TYPE, VR::CS, ion.particle.key())];
    if let Particle::Ion {
        atomic_number,
        mass_number,
        charge_state,
    } = ion.particle
    {
        for (tag, value) in [
            (tags::RADIATION_ATOMIC_NUMBER, atomic_number),
            (tags::RADIATION_MASS_NUMBER, mass_number),
        ] {
            if let Some(v) = value {
                radiation.push(element(tag, VR::IS, &v.to_string()));
            }
        }
        if let Some(v) = charge_state.and_then(|v| i16::try_from(v).ok()) {
            radiation.push(DataElement::new(
                tags::RADIATION_CHARGE_STATE,
                VR::SS,
                PrimitiveValue::from(v),
            ));
        }
    }
    let mut e = vec![
        element(
            tags::BEAM_NUMBER,
            VR::IS,
            &b.number.unwrap_or(1).to_string(),
        ),
        lo(tags::BEAM_NAME, &b.name),
        element(
            tags::BEAM_TYPE,
            VR::CS,
            if b.kind.is_empty() { "STATIC" } else { &b.kind },
        ),
        element(tags::TREATMENT_MACHINE_NAME, VR::SH, &b.machine),
        element(
            tags::PRIMARY_DOSIMETER_UNIT,
            VR::CS,
            ion.dosimeter_unit.code(),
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
        element(tags::SCAN_MODE, VR::CS, ion.scan_mode.key()),
        element(tags::NUMBER_OF_WEDGES, VR::IS, "0"),
        element(tags::NUMBER_OF_COMPENSATORS, VR::IS, "0"),
        element(tags::NUMBER_OF_BOLI, VR::IS, "0"),
        element(tags::NUMBER_OF_BLOCKS, VR::IS, "0"),
        element(
            tags::NUMBER_OF_RANGE_SHIFTERS,
            VR::IS,
            &ion.range_shifters.len().to_string(),
        ),
        element(tags::NUMBER_OF_LATERAL_SPREADING_DEVICES, VR::IS, "0"),
        element(tags::NUMBER_OF_RANGE_MODULATORS, VR::IS, "0"),
        element(tags::PATIENT_SUPPORT_TYPE, VR::CS, "TABLE"),
        decimals(tags::FINAL_CUMULATIVE_METERSET_WEIGHT, &[cumulative]),
        element(
            tags::NUMBER_OF_CONTROL_POINTS,
            VR::IS,
            &points.len().to_string(),
        ),
        sequence(tags::ION_CONTROL_POINT_SEQUENCE, points),
    ];
    e.extend(radiation);
    if let ScanMode::ModulatedSpec(kind) = &ion.scan_mode {
        e.push(element(tags::MODULATED_SCAN_MODE_TYPE, VR::CS, kind));
    }
    if let Some(sad) = ion.virtual_sad {
        e.push(floats_element(tags::VIRTUAL_SOURCE_AXIS_DISTANCES, sad));
    }
    if let Some(setup) = b.patient_setup {
        e.push(element(
            tags::REFERENCED_PATIENT_SETUP_NUMBER,
            VR::IS,
            &setup.to_string(),
        ));
    }
    if !ion.snouts.is_empty() {
        e.push(sequence(
            tags::SNOUT_SEQUENCE,
            ion.snouts
                .iter()
                .map(|s| {
                    let mut f = vec![element(tags::SNOUT_ID, VR::SH, &s.id)];
                    if !s.accessory_code.is_empty() {
                        f.push(lo(tags::ACCESSORY_CODE, &s.accessory_code));
                    }
                    item(f)
                })
                .collect(),
        ));
    }
    if !ion.range_shifters.is_empty() {
        e.push(sequence(
            tags::RANGE_SHIFTER_SEQUENCE,
            ion.range_shifters
                .iter()
                .map(|r| {
                    let mut f = vec![
                        element(
                            tags::RANGE_SHIFTER_NUMBER,
                            VR::IS,
                            &r.number.unwrap_or(1).to_string(),
                        ),
                        element(tags::RANGE_SHIFTER_ID, VR::SH, &r.id),
                        element(tags::RANGE_SHIFTER_TYPE, VR::CS, &r.kind),
                    ];
                    if !r.material.is_empty() {
                        f.push(element(tags::MATERIAL_ID, VR::SH, &r.material));
                    }
                    if !r.description.is_empty() {
                        f.push(lo(tags::RANGE_SHIFTER_DESCRIPTION, &r.description));
                    }
                    item(f)
                })
                .collect(),
        ));
    }
    item(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Vec3;
    use crate::rtplan::devices;
    use crate::rtplan::{
        FractionGroup, IonSource, PatientSetup, PlanClass, RT_ION_PLAN_SOP_CLASS, RTPLAN_SOP_CLASS,
        ReferencedBeam, RtPlan, RtPlanContext, TableTop, beam_axes_on, beam_frame, decode_rtplan,
        encode_ion_plan, encode_rtplan,
    };
    use crate::seg::encode::{decimals, item, sequence, text as element};
    use crate::vrt::beams::{Part, ion_drawing};
    use crate::vrt::{Camera3D, ion_beam_eye, ion_bev_half_mm, project_spots};
    use dicom_dictionary_std::uids;

    const ISO: Vec3 = Vec3::new(0.0, 0.0, 64.0);
    const BEV: (f64, f64) = (512.0, 512.0);

    /// Spots `read_spots` converted on this thread.
    fn spots_read() -> usize {
        SPOTS_READ.with(std::cell::Cell::get)
    }

    #[track_caller]
    fn assert_near(a: Vec3, b: Vec3, tolerance: f64) {
        assert!((a - b).norm() <= tolerance, "{a:?} ≠ {b:?} (± {tolerance})");
    }

    /// A layer of `energy` MeV of spots `(x, y, weight)` (values exact in f32).
    fn layer(energy: f64, spots: &[(f64, f64, f64)]) -> EnergyLayer {
        EnergyLayer {
            energy_mev: Some(energy),
            tune_id: Some(Arc::from("T8")),
            spot_size: Some([8.0, 6.5]),
            paintings: Some(1),
            spot_count: spots.len(),
            spots: spots
                .iter()
                .map(|&(x, y, weight)| Spot {
                    x,
                    y,
                    weight,
                    meterset: None,
                })
                .collect(),
            ..EnergyLayer::default()
        }
    }

    /// The spots of a 5 mm grid within 20 mm of the isocentre, heavier toward the edge.
    fn disc() -> Vec<(f64, f64, f64)> {
        let mut spots = Vec::new();
        for i in -4..=4 {
            for j in -4..=4 {
                let (x, y) = (5.0 * f64::from(i), 5.0 * f64::from(j));
                let r = x.hypot(y);
                if r <= 20.0 {
                    spots.push((x, y, 1.0 + (r / 5.0).floor() / 4.0));
                }
            }
        }
        spots
    }

    /// A proton beam (HFS, isocentre (0, 0, 64)) of `layers`.
    fn proton(number: i32, gantry: f64, collimator: f64, virtual_sad: Option<[f64; 2]>) -> Beam {
        let spots = disc();
        Beam {
            number: Some(number),
            name: format!("P{number}"),
            kind: "STATIC".into(),
            radiation: "PROTON".into(),
            ion: true,
            machine: "Cyclotron".into(),
            patient_setup: Some(1),
            gantry_start: Some(gantry),
            collimator: Some(collimator),
            couch: Some(0.0),
            isocenter: Some(ISO),
            ion_beam: Some(IonBeam {
                virtual_sad,
                snouts: vec![Snout {
                    id: "S30".into(),
                    accessory_code: "SN-30".into(),
                }],
                range_shifters: vec![RangeShifter {
                    number: Some(1),
                    id: "RS40".into(),
                    kind: "BINARY".into(),
                    material: "PMMA".into(),
                    description: "Plaque de 40 mm".into(),
                }],
                layers: [150.0, 140.0, 130.0]
                    .into_iter()
                    .map(|e| EnergyLayer {
                        snout_position: Some(300.0),
                        range_shifter_settings: Arc::from(vec![RangeShifterSetting {
                            number: Some(1),
                            setting: "IN".into(),
                            isocenter_distance: Some(250.0),
                            water_equivalent_thickness: Some(46.5),
                        }]),
                        ..layer(e, &spots)
                    })
                    .collect(),
                ..IonBeam::default()
            }),
            ..Beam::default()
        }
    }

    /// An HFS plan of `beams`, each with the Beam Meterset `metersets` gives it.
    fn plan(beams: Vec<Beam>, metersets: &[f64]) -> RtPlan {
        RtPlan {
            sop_uid: "1.2.9.8".into(),
            label: "Protons".into(),
            patient_setups: vec![PatientSetup {
                number: Some(1),
                position: "HFS".into(),
            }],
            fraction_groups: vec![FractionGroup {
                number: Some(1),
                fractions_planned: Some(30),
                beams: beams
                    .iter()
                    .zip(metersets)
                    .map(|(b, &m)| ReferencedBeam {
                        number: b.number,
                        meterset: Some(m),
                        dose: Some(1.0),
                    })
                    .collect(),
                ..FractionGroup::default()
            }],
            beams,
            ..RtPlan::default()
        }
    }

    fn round_trip(plan: &RtPlan) -> RtPlan {
        decode_rtplan(&encode_ion_plan(plan, &RtPlanContext::default()).unwrap()).unwrap()
    }

    fn seeded() -> RtPlan {
        round_trip(&plan(
            vec![
                proton(1, 90.0, 0.0, Some([2000.0, 1800.0])),
                proton(2, 270.0, 0.0, Some([2000.0, 2000.0])),
            ],
            &[120.0, 80.0],
        ))
    }

    fn ion(b: &Beam) -> &IonBeam {
        b.ion_beam.as_ref().unwrap()
    }

    /// FL values.
    fn fl(tag: Tag, values: &[f64]) -> Element {
        floats_element(tag, values.iter().copied())
    }

    /// An Ion Control Point Sequence item of `energy`, cumulative weight `cumulative`, spot
    /// positions `positions` and weights `weights` (FL; none when empty), and `more`.
    fn cp(energy: f64, cumulative: f64, positions: &[f64], weights: &[f64]) -> Vec<Element> {
        let mut e = vec![
            decimals(tags::NOMINAL_BEAM_ENERGY, &[energy]),
            decimals(tags::CUMULATIVE_METERSET_WEIGHT, &[cumulative]),
        ];
        if !positions.is_empty() {
            e.push(fl(tags::SCAN_SPOT_POSITION_MAP, positions));
        }
        if !weights.is_empty() {
            e.push(fl(tags::SCAN_SPOT_METERSET_WEIGHTS, weights));
        }
        e
    }

    /// The first control point: `cp` with the gantry at 90 and the isocentre.
    fn first(energy: f64, positions: &[f64], weights: &[f64]) -> Vec<Element> {
        let mut e = cp(energy, 0.0, positions, weights);
        e.push(decimals(tags::GANTRY_ANGLE, &[90.0]));
        e.push(decimals(tags::ISOCENTER_POSITION, &[0.0, 0.0, 64.0]));
        e
    }

    /// An RT Ion Plan file (HFS) of one beam of `points` and `beam` elements, meterset 100.
    fn ion_file(beam: Vec<Element>, points: Vec<Vec<Element>>, final_weight: f64) -> RtPlan {
        let mut b = beam;
        b.extend([
            element(tags::BEAM_NUMBER, VR::IS, "1"),
            element(tags::REFERENCED_PATIENT_SETUP_NUMBER, VR::IS, "1"),
            decimals(tags::FINAL_CUMULATIVE_METERSET_WEIGHT, &[final_weight]),
            sequence(
                tags::ION_CONTROL_POINT_SEQUENCE,
                points.into_iter().map(item).collect(),
            ),
        ]);
        let mut obj = InMemDicomObject::from_element_iter([
            element(tags::SOP_CLASS_UID, VR::UI, RT_ION_PLAN_SOP_CLASS),
            element(tags::SOP_INSTANCE_UID, VR::UI, "1.2.3"),
        ]);
        obj.put(sequence(
            tags::PATIENT_SETUP_SEQUENCE,
            vec![item([
                element(tags::PATIENT_SETUP_NUMBER, VR::IS, "1"),
                element(tags::PATIENT_POSITION, VR::CS, "HFS"),
            ])],
        ));
        obj.put(sequence(
            tags::FRACTION_GROUP_SEQUENCE,
            vec![item([
                element(tags::FRACTION_GROUP_NUMBER, VR::IS, "1"),
                sequence(
                    tags::REFERENCED_BEAM_SEQUENCE,
                    vec![item([
                        element(tags::REFERENCED_BEAM_NUMBER, VR::IS, "1"),
                        decimals(tags::BEAM_METERSET, &[100.0]),
                    ])],
                ),
            ])],
        ));
        obj.put(sequence(tags::ION_BEAM_SEQUENCE, vec![item(b)]));
        let mut bytes = Vec::new();
        obj.with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
            .unwrap()
            .write_all(&mut bytes)
            .unwrap();
        decode_rtplan(&bytes).unwrap()
    }

    fn proton_beam() -> Vec<Element> {
        vec![
            element(tags::RADIATION_TYPE, VR::CS, "PROTON"),
            element(tags::SCAN_MODE, VR::CS, "MODULATED"),
            element(tags::PRIMARY_DOSIMETER_UNIT, VR::CS, "MU"),
        ]
    }

    #[test]
    fn an_rt_ion_plan_is_accepted() {
        assert_eq!(
            PlanClass::from_uid("1.2.840.10008.5.1.4.1.1.481.8"),
            Some(PlanClass::RtIonPlan)
        );
        assert_eq!(PlanClass::RtIonPlan.uid(), RT_ION_PLAN_SOP_CLASS);
        // A standard class, not a private one read as an RT Plan.
        assert!(!PlanClass::RtIonPlan.is_private());
        let p = seeded();
        assert_eq!(p.class, PlanClass::RtIonPlan);
        assert_eq!(p.label, "Protons");
        assert_eq!(p.beams.len(), 2);
        for b in &p.beams {
            assert!(b.ion && b.issues.is_empty(), "{:?}", b.issues);
            let ion = ion(b);
            assert_eq!(ion.particle, Particle::Proton);
            assert_eq!(ion.layers.len(), 3);
        }
        assert_eq!(p.beams[0].energy, Some(150.0));
        // Written under the RT Ion Plan class, in the Ion Beam Sequence.
        let bytes = encode_ion_plan(
            &plan(vec![proton(1, 90.0, 0.0, None)], &[1.0]),
            &RtPlanContext::default(),
        )
        .unwrap();
        let obj = dicom_object::from_reader(&bytes[128..]).unwrap();
        assert_eq!(
            text(&obj, tags::SOP_CLASS_UID).as_deref(),
            Some(RT_ION_PLAN_SOP_CLASS)
        );
        assert_eq!(items(&obj, tags::ION_BEAM_SEQUENCE).len(), 1);
        assert!(obj.element(tags::BEAM_SEQUENCE).is_err());
    }

    #[test]
    fn photon_plans_are_unchanged() {
        let mut p = plan(Vec::new(), &[]);
        p.beams = vec![devices::tests::seed_ap_beam()];
        let bytes = encode_rtplan(&p, &RtPlanContext::default()).unwrap();
        let obj = dicom_object::from_reader(&bytes[128..]).unwrap();
        assert_eq!(
            text(&obj, tags::SOP_CLASS_UID).as_deref(),
            Some(RTPLAN_SOP_CLASS)
        );
        assert!(obj.element(tags::ION_BEAM_SEQUENCE).is_err());
        let back = decode_rtplan(&bytes).unwrap();
        assert_eq!(back.class, PlanClass::RtPlan);
        let b = &back.beams[0];
        assert!(!b.ion && b.ion_beam.is_none() && b.issues.is_empty());
        assert_eq!(b.source_axis_distance, Some(1000.0));
        let f = beam_frame(&back, b, 0).unwrap();
        assert_eq!((f.ion_source, f.sad, f.sad_assumed), (None, 1000.0, false));
        assert!(f.has_beam_eye());
        // A photon plan's missing eccentric angle is still said assumed.
        let mut bare = back.clone();
        bare.beams[0].points[0].eccentric = None;
        assert_eq!(
            beam_frame(&bare, &bare.beams[0], 0).unwrap().assumed_zero,
            ["eccentric"]
        );
    }

    #[test]
    fn virtual_sads_are_read_per_axis() {
        let p = seeded();
        assert_eq!(ion(&p.beams[0]).virtual_sad, Some([2000.0, 1800.0]));
        assert_eq!(ion(&p.beams[1]).virtual_sad, Some([2000.0, 2000.0]));
        assert_eq!(ion(&p.beams[0]).mean_virtual_sad(), Some(1900.0));
        // Not two positive finite values: none.
        for values in [
            &[2000.0][..],
            &[2000.0, 0.0][..],
            &[2000.0, -5.0][..],
            &[1.0, 2.0, 3.0][..],
            &[][..],
        ] {
            let mut beam = proton_beam();
            beam.push(fl(tags::VIRTUAL_SOURCE_AXIS_DISTANCES, values));
            let p = ion_file(
                beam,
                vec![first(150.0, &[], &[]), cp(150.0, 1.0, &[], &[])],
                1.0,
            );
            assert_eq!(ion(&p.beams[0]).virtual_sad, None, "{values:?}");
        }
        let mut beam = proton_beam();
        beam.push(element(
            tags::VIRTUAL_SOURCE_AXIS_DISTANCES,
            VR::DS,
            "2300\\2100.5",
        ));
        let p = ion_file(
            beam,
            vec![first(150.0, &[], &[]), cp(150.0, 1.0, &[], &[])],
            1.0,
        );
        assert_eq!(ion(&p.beams[0]).virtual_sad, Some([2300.0, 2100.5]));
    }

    #[test]
    fn scan_mode_snout_and_range_shifter_are_read() {
        let p = seeded();
        let b = ion(&p.beams[0]);
        assert_eq!(b.scan_mode, ScanMode::Modulated);
        assert!(b.scan_mode.is_modulated());
        assert_eq!(
            b.snouts,
            [Snout {
                id: "S30".into(),
                accessory_code: "SN-30".into()
            }]
        );
        assert_eq!(
            b.range_shifters,
            proton(1, 0.0, 0.0, None).ion_beam.unwrap().range_shifters
        );
        for l in &b.layers {
            assert_eq!(l.snout_position, Some(300.0));
            assert_eq!(
                &*l.range_shifter_settings,
                [RangeShifterSetting {
                    number: Some(1),
                    setting: "IN".into(),
                    isocenter_distance: Some(250.0),
                    water_equivalent_thickness: Some(46.5),
                }]
            );
        }
        // Hand-made: a carbon beam, MODULATED_SPEC LINEAR, a lateral spreading device, a range
        // modulator and an ion block, a snout position that changes at the third point and
        // settings inherited by the second layer.
        let mut beam = vec![
            element(tags::RADIATION_TYPE, VR::CS, "ION"),
            element(tags::RADIATION_ATOMIC_NUMBER, VR::IS, "6"),
            element(tags::RADIATION_MASS_NUMBER, VR::IS, "12"),
            DataElement::new(
                tags::RADIATION_CHARGE_STATE,
                VR::SS,
                PrimitiveValue::from(6i16),
            ),
            element(tags::SCAN_MODE, VR::CS, "MODULATED_SPEC"),
            element(tags::MODULATED_SCAN_MODE_TYPE, VR::CS, "LINEAR"),
            element(tags::PRIMARY_DOSIMETER_UNIT, VR::CS, "NP"),
        ];
        beam.push(sequence(
            tags::LATERAL_SPREADING_DEVICE_SEQUENCE,
            vec![item([
                element(tags::LATERAL_SPREADING_DEVICE_NUMBER, VR::IS, "1"),
                element(tags::LATERAL_SPREADING_DEVICE_ID, VR::SH, "MAG"),
                element(tags::LATERAL_SPREADING_DEVICE_TYPE, VR::CS, "MAGNET"),
            ])],
        ));
        beam.push(sequence(
            tags::RANGE_MODULATOR_SEQUENCE,
            vec![item([
                element(tags::RANGE_MODULATOR_NUMBER, VR::IS, "2"),
                element(tags::RANGE_MODULATOR_ID, VR::SH, "RM"),
                element(tags::RANGE_MODULATOR_TYPE, VR::CS, "FIXED"),
                element(tags::RANGE_MODULATOR_DESCRIPTION, VR::LO, "Ridge"),
            ])],
        ));
        beam.push(sequence(
            tags::ION_BLOCK_SEQUENCE,
            vec![item([
                element(tags::BLOCK_NUMBER, VR::IS, "1"),
                element(tags::BLOCK_NAME, VR::LO, "Ouverture"),
                element(tags::BLOCK_TYPE, VR::CS, "APERTURE"),
            ])],
        ));
        let mut p0 = first(290.0, &[0.0, 0.0], &[1.0]);
        p0.push(fl(tags::SNOUT_POSITION, &[350.0]));
        p0.push(sequence(
            tags::RANGE_SHIFTER_SETTINGS_SEQUENCE,
            vec![item([
                element(tags::REFERENCED_RANGE_SHIFTER_NUMBER, VR::IS, "3"),
                element(tags::RANGE_SHIFTER_SETTING, VR::LO, "OUT"),
            ])],
        ));
        let mut p2 = cp(280.0, 1.0, &[0.0, 0.0], &[1.0]);
        p2.push(fl(tags::SNOUT_POSITION, &[320.0]));
        let p = ion_file(
            beam,
            vec![
                p0,
                cp(290.0, 1.0, &[0.0, 0.0], &[0.0]),
                p2,
                cp(280.0, 2.0, &[0.0, 0.0], &[0.0]),
            ],
            2.0,
        );
        let b = ion(&p.beams[0]);
        assert_eq!(
            b.particle,
            Particle::Ion {
                atomic_number: Some(6),
                mass_number: Some(12),
                charge_state: Some(6)
            }
        );
        assert_eq!(b.particle.key(), "ION");
        assert_eq!(b.scan_mode, ScanMode::ModulatedSpec("LINEAR".into()));
        assert_eq!(b.dosimeter_unit, DosimeterUnit::Np);
        assert_eq!(
            (
                b.lateral_spreading[0].id.as_str(),
                b.lateral_spreading[0].kind.as_str()
            ),
            ("MAG", "MAGNET")
        );
        assert_eq!(
            b.range_modulators,
            [IonDevice {
                number: Some(2),
                id: "RM".into(),
                kind: "FIXED".into(),
                description: "Ridge".into()
            }]
        );
        assert_eq!(
            b.blocks,
            [IonBlock {
                number: Some(1),
                name: "Ouverture".into(),
                kind: BlockType::Aperture
            }]
        );
        // Ion blocks are not the photon blocks of an electron field.
        assert!(p.beams[0].accessories.blocks.is_empty());
        assert_eq!(
            b.layers
                .iter()
                .map(|l| l.snout_position)
                .collect::<Vec<_>>(),
            [Some(350.0), Some(320.0)]
        );
        assert_eq!(b.layers[1].range_shifter_settings[0].setting, "OUT");
        assert_eq!(b.layers[1].range_shifter_settings[0].number, Some(3));
        // Passive and unknown scan modes, kept as written.
        for (mode, expected) in [
            ("NONE", ScanMode::None),
            ("UNIFORM", ScanMode::Uniform),
            ("WOBBLING", ScanMode::Other("WOBBLING".into())),
        ] {
            let beam = vec![
                element(tags::RADIATION_TYPE, VR::CS, "PROTON"),
                element(tags::SCAN_MODE, VR::CS, mode),
            ];
            let p = ion_file(
                beam,
                vec![first(150.0, &[], &[]), cp(150.0, 1.0, &[], &[])],
                1.0,
            );
            let b = ion(&p.beams[0]);
            assert!(!b.scan_mode.is_modulated());
            assert_eq!(
                (b.scan_mode.clone(), b.layers.len()),
                (expected, 1),
                "{mode}"
            );
            assert_eq!(b.scan_mode.key(), mode);
        }
    }

    #[test]
    fn control_point_pairs_make_energy_layers() {
        let p = seeded();
        let b = ion(&p.beams[0]);
        assert!(b.paired);
        assert_eq!(p.beams[0].control_points, 6);
        assert_eq!(
            b.layers
                .iter()
                .map(|l| (l.energy_mev, l.control_points))
                .collect::<Vec<_>>(),
            [
                (Some(150.0), [0, 1]),
                (Some(140.0), [2, 3]),
                (Some(130.0), [4, 5])
            ]
        );
        assert_eq!(b.energy_range(), Some((130.0, 150.0)));
        // Two pairs of the same energy stay two layers (no merge).
        let p = ion_file(
            proton_beam(),
            vec![
                first(150.0, &[0.0, 0.0], &[2.0]),
                cp(150.0, 2.0, &[0.0, 0.0], &[0.0]),
                cp(150.0, 2.0, &[5.0, 0.0], &[3.0]),
                cp(150.0, 5.0, &[5.0, 0.0], &[0.0]),
            ],
            5.0,
        );
        let b = ion(&p.beams[0]);
        assert!(b.paired && p.beams[0].issues.is_empty());
        assert_eq!(
            b.layers
                .iter()
                .map(|l| l.control_points)
                .collect::<Vec<_>>(),
            [[0, 1], [2, 3]]
        );
        // Angles are inherited from the first point, as for photons.
        assert_eq!(p.beams[0].points[3].gantry, Some(90.0));
        // Positions inherited by the second point of a pair: the same map.
        let p = ion_file(
            proton_beam(),
            vec![
                first(150.0, &[0.0, 0.0, 5.0, 0.0], &[1.0, 1.0]),
                cp(150.0, 2.0, &[], &[0.0, 0.0]),
            ],
            2.0,
        );
        assert!(ion(&p.beams[0]).paired);
        assert_eq!(ion(&p.beams[0]).layers[0].spots.len(), 2);
    }

    #[test]
    fn second_points_without_weights_deliver_nothing() {
        let layers = |p: &RtPlan| {
            ion(&p.beams[0])
                .layers
                .iter()
                .map(|l| (l.energy_mev, l.control_points, l.spots.len()))
                .collect::<Vec<_>>()
        };
        let (a, b) = ([0.0, 0.0, 5.0, 0.0], [0.0, 5.0, 5.0, 5.0]);
        // Three layers, the second point of each pair without weights (nothing follows it up
        // to the next point: its weights are zeros by the sum rule of PS3.3).
        let p = ion_file(
            proton_beam(),
            vec![
                first(150.0, &a, &[1.0, 1.0]),
                cp(150.0, 2.0, &[], &[]),
                cp(140.0, 2.0, &b, &[2.0, 2.0]),
                cp(140.0, 6.0, &[], &[]),
                cp(130.0, 6.0, &a, &[1.0, 1.0]),
                cp(130.0, 8.0, &[], &[]),
            ],
            8.0,
        );
        assert!(ion(&p.beams[0]).paired);
        assert!(p.beams[0].issues.is_empty(), "{:?}", p.beams[0].issues);
        assert_eq!(
            layers(&p),
            [
                (Some(150.0), [0, 1], 2),
                (Some(140.0), [2, 3], 2),
                (Some(130.0), [4, 5], 2)
            ]
        );
        let total: f64 = ion(&p.beams[0]).spots().map(|s| s.meterset.unwrap()).sum();
        assert!((total - 100.0).abs() < 1e-9, "{total}");
        // Something delivered after a second point without weights: not the pairs; that
        // segment is unreadable, said.
        let p = ion_file(
            proton_beam(),
            vec![
                first(150.0, &a, &[1.0, 1.0]),
                cp(150.0, 2.0, &[], &[]),
                cp(140.0, 3.0, &b, &[2.0, 2.0]),
                cp(140.0, 7.0, &[], &[]),
            ],
            7.0,
        );
        assert!(!ion(&p.beams[0]).paired);
        assert_eq!(
            p.beams[0].issues,
            [BeamIssue::LayersOutOfPairs, BeamIssue::Spots { point: 1 }]
        );
        // Out of pairs (an odd count): a segment from a point that gives no weights and
        // delivers nothing is no layer, and no unreadable spots.
        let p = ion_file(
            proton_beam(),
            vec![
                first(150.0, &a, &[1.0, 1.0]),
                cp(150.0, 2.0, &[], &[]),
                cp(140.0, 2.0, &b, &[2.0, 2.0]),
                cp(140.0, 6.0, &[], &[]),
                cp(140.0, 6.0, &[], &[]),
            ],
            6.0,
        );
        assert_eq!(p.beams[0].issues, [BeamIssue::LayersOutOfPairs]);
        assert_eq!(
            layers(&p),
            [(Some(150.0), [0, 1], 2), (Some(140.0), [2, 3], 2)]
        );
    }

    #[test]
    fn layers_out_of_pairs_are_said() {
        let segments = |p: &RtPlan| {
            ion(&p.beams[0])
                .layers
                .iter()
                .map(|l| (l.energy_mev, l.control_points, l.spots.len()))
                .collect::<Vec<_>>()
        };
        let a = [0.0, 0.0, 5.0, 0.0];
        // An odd count: segment by segment, those delivering nothing dropped.
        let odd = ion_file(
            proton_beam(),
            vec![
                first(150.0, &a, &[1.0, 1.0]),
                cp(150.0, 2.0, &a, &[0.0, 0.0]),
                cp(140.0, 2.0, &a, &[2.0, 2.0]),
            ],
            6.0,
        );
        assert!(!ion(&odd.beams[0]).paired);
        assert_eq!(odd.beams[0].issues, [BeamIssue::LayersOutOfPairs]);
        assert_eq!(segments(&odd), [(Some(150.0), [0, 1], 2)]);
        // Weights at the second point of a pair: each point is a segment.
        let weighted = ion_file(
            proton_beam(),
            vec![
                first(150.0, &a, &[1.0, 1.0]),
                cp(150.0, 2.0, &a, &[1.0, 1.0]),
                cp(140.0, 4.0, &a, &[1.0, 1.0]),
                cp(140.0, 6.0, &a, &[0.0, 0.0]),
            ],
            6.0,
        );
        assert_eq!(weighted.beams[0].issues, [BeamIssue::LayersOutOfPairs]);
        assert_eq!(
            segments(&weighted),
            [
                (Some(150.0), [0, 1], 2),
                (Some(150.0), [1, 2], 2),
                (Some(140.0), [2, 3], 2)
            ]
        );
        // Each segment's meterset: Beam Meterset × its cumulative weight difference / final.
        let metersets: Vec<f64> = ion(&weighted.beams[0])
            .layers
            .iter()
            .map(|l| l.meterset.unwrap())
            .collect();
        for (m, expected) in metersets
            .iter()
            .zip([100.0 / 3.0, 100.0 / 3.0, 100.0 / 3.0])
        {
            assert!((m - expected).abs() < 1e-9, "{metersets:?}");
        }
        // Positions that differ within a pair, or two energies: segments.
        for points in [
            vec![
                first(150.0, &a, &[1.0, 1.0]),
                cp(150.0, 2.0, &[0.0, 0.0, 5.0, 5.0], &[0.0, 0.0]),
            ],
            vec![
                first(150.0, &a, &[1.0, 1.0]),
                cp(149.0, 2.0, &a, &[0.0, 0.0]),
            ],
            vec![first(150.0, &a, &[1.0, 1.0])],
        ] {
            let p = ion_file(proton_beam(), points, 2.0);
            assert_eq!(p.beams[0].issues, [BeamIssue::LayersOutOfPairs]);
            assert!(!ion(&p.beams[0]).paired);
            assert_eq!(ion(&p.beams[0]).layers[0].control_points[0], 0);
            assert_eq!(ion(&p.beams[0]).layers[0].spots.len(), 2);
        }
        // Unreadable spots: said at their point, the layer without spots.
        let p = ion_file(
            proton_beam(),
            vec![first(150.0, &a, &[1.0]), cp(150.0, 1.0, &a, &[0.0])],
            1.0,
        );
        assert_eq!(p.beams[0].issues, [BeamIssue::Spots { point: 0 }]);
        let mut wrong_count = first(150.0, &a, &[1.0, 1.0]);
        wrong_count.push(element(tags::NUMBER_OF_SCAN_SPOT_POSITIONS, VR::IS, "3"));
        let p = ion_file(
            proton_beam(),
            vec![wrong_count, cp(150.0, 2.0, &a, &[0.0, 0.0])],
            2.0,
        );
        assert_eq!(p.beams[0].issues, [BeamIssue::Spots { point: 0 }]);
        let layer = &ion(&p.beams[0]).layers[0];
        assert_eq!((layer.spot_count, layer.spots.len()), (0, 0));
    }

    #[test]
    fn spots_and_weights_are_read() {
        let p = seeded();
        let spots = disc();
        for b in &p.beams {
            for l in &ion(b).layers {
                assert_eq!(l.spot_count, spots.len());
                assert_eq!(
                    l.spots
                        .iter()
                        .map(|s| (s.x, s.y, s.weight))
                        .collect::<Vec<_>>(),
                    spots
                );
                assert_eq!(l.tune_id.as_deref(), Some("T8"));
                assert_eq!((l.spot_size, l.paintings), (Some([8.0, 6.5]), Some(1)));
            }
        }
        assert_eq!(ion(&p.beams[0]).spot_count(), 3 * spots.len());
        assert_eq!(ion(&p.beams[0]).spots().count(), 3 * spots.len());
        // x then y: the map's pairs in order.
        let p = ion_file(
            proton_beam(),
            vec![
                first(150.0, &[1.5, -2.0, 30.0, 40.25], &[0.5, 2.0]),
                cp(150.0, 2.5, &[1.5, -2.0, 30.0, 40.25], &[0.0, 0.0]),
            ],
            2.5,
        );
        let l = &ion(&p.beams[0]).layers[0];
        assert_eq!(
            l.spots,
            [
                Spot {
                    x: 1.5,
                    y: -2.0,
                    weight: 0.5,
                    meterset: Some(20.0)
                },
                Spot {
                    x: 30.0,
                    y: 40.25,
                    weight: 2.0,
                    meterset: Some(80.0)
                }
            ]
        );
    }

    #[test]
    fn weights_sum_to_the_meterset() {
        let p = seeded();
        for (b, meterset) in p.beams.iter().zip([120.0, 80.0]) {
            let ion = ion(b);
            assert_eq!(ion.meterset, Some(meterset));
            let spots: f64 = ion.spots().map(|s| s.meterset.unwrap()).sum();
            assert!((spots - meterset).abs() < 1e-9, "{spots}");
            let layers: f64 = ion.layers.iter().map(|l| l.meterset.unwrap()).sum();
            assert!((layers - meterset).abs() < 1e-9, "{layers}");
            for l in &ion.layers {
                let own: f64 = l.spots.iter().map(|s| s.meterset.unwrap()).sum();
                assert!((own - l.meterset.unwrap()).abs() < 1e-9);
            }
        }
        // Without Beam Meterset, nor a final cumulative weight: no meterset.
        let mut no_meterset = plan(vec![proton(1, 90.0, 0.0, None)], &[1.0]);
        no_meterset.fraction_groups[0].beams[0].meterset = None;
        let b = &round_trip(&no_meterset).beams[0];
        assert_eq!(ion(b).meterset, None);
        assert!(ion(b).spots().all(|s| s.meterset.is_none()));
        assert!(ion(b).layers.iter().all(|l| l.meterset.is_none()));
    }

    #[test]
    fn ion_unit_is_the_primary_dosimeter_unit() {
        let unit = |value: Option<&str>| {
            let mut beam = vec![element(tags::RADIATION_TYPE, VR::CS, "PROTON")];
            if let Some(v) = value {
                beam.push(element(tags::PRIMARY_DOSIMETER_UNIT, VR::CS, v));
            }
            let p = ion_file(
                beam,
                vec![first(150.0, &[], &[]), cp(150.0, 1.0, &[], &[])],
                1.0,
            );
            ion(&p.beams[0]).dosimeter_unit.clone()
        };
        assert_eq!(unit(Some("MU")), DosimeterUnit::Mu);
        assert_eq!(unit(Some("NP")), DosimeterUnit::Np);
        assert_eq!(unit(Some("NP")).unit(), Some("NP"));
        assert_eq!(unit(Some("MU")).unit(), Some("MU"));
        // Another value (the photons' MINUTE) or none: no unit, kept as written.
        assert_eq!(unit(Some("MINUTE")), DosimeterUnit::Other("MINUTE".into()));
        assert_eq!(unit(Some("MINUTE")).unit(), None);
        assert_eq!(unit(None), DosimeterUnit::Other(String::new()));
        assert_eq!(unit(None).unit(), None);
    }

    #[test]
    fn too_many_spots_are_dropped_and_said() {
        assert_eq!(MAX_SPOTS, 1 << 20);
        // Two beams of 4 spots in one layer each, 6 spots left for the plan: the first keeps
        // its spots, the second its layer without them.
        let a = [0.0, 0.0, 5.0, 0.0, 0.0, 5.0, 5.0, 5.0];
        let beam = item(proton_beam().into_iter().chain([
            decimals(tags::FINAL_CUMULATIVE_METERSET_WEIGHT, &[4.0]),
            sequence(
                tags::ION_CONTROL_POINT_SEQUENCE,
                vec![
                    item(first(150.0, &a, &[1.0; 4])),
                    item(cp(150.0, 4.0, &a, &[0.0; 4])),
                ],
            ),
        ]));
        let points = items(&beam, tags::ION_CONTROL_POINT_SEQUENCE);
        let mut budget = 6;
        SPOTS_READ.with(|n| n.set(0));
        let mut values = devices::MAX_POSITION_VALUES;
        let (_, resolved, _) = devices::read(&beam, points, true, &mut values);
        let mut issues = Vec::new();
        let first_beam = read(
            &beam,
            points,
            &resolved,
            Some(40.0),
            &mut budget,
            &mut issues,
        );
        assert_eq!((issues.len(), budget), (0, 2));
        assert_eq!(first_beam.layers[0].spots.len(), 4);
        assert_eq!(spots_read(), 4);
        let second = read(
            &beam,
            points,
            &resolved,
            Some(40.0),
            &mut budget,
            &mut issues,
        );
        assert_eq!(issues, [BeamIssue::TooManySpots]);
        assert_eq!(budget, 2);
        // Counted before reading: the spots beyond the budget are not read at all.
        assert_eq!(spots_read(), 4);
        let l = &second.layers[0];
        assert_eq!((l.energy_mev, l.control_points), (Some(150.0), [0, 1]));
        assert_eq!((l.spot_count, l.spots.len()), (4, 0));
        // Its meterset still comes from the cumulative weights.
        assert_eq!(l.meterset, Some(40.0));
    }

    #[test]
    fn an_ion_beam_has_an_axis_and_isocentre() {
        let p = seeded();
        // P1, gantry 90 (HFS): the source on the patient's left, at the mean virtual SAD.
        let f = beam_frame(&p, &p.beams[0], 0).unwrap();
        assert_eq!(f.isocenter, ISO);
        assert_near(f.axes.z, Vec3::new(1.0, 0.0, 0.0), 1e-12);
        assert_near(f.source, ISO + Vec3::new(1900.0, 0.0, 0.0), 1e-9);
        // No eccentric angle in RT Ion Beams: never said assumed.
        assert!(f.assumed_zero.is_empty(), "{:?}", f.assumed_zero);
        // Its axis in 3D, from the source through the isocentre.
        let vol = crate::vrt::beams::tests::phantom();
        let d = ion_drawing(&f, ion(&p.beams[0]), &vol);
        assert_eq!(d.segments[0].part, Part::AxisIn);
        assert_near(d.segments[0].a, f.source, 1e-9);
        assert_near(d.segments[0].b, ISO, 1e-9);
        assert_eq!(d.segments[1].part, Part::AxisOut);
        // The full chain of task 1: a tilted table top turns it.
        let tilted = ion_file(
            proton_beam(),
            vec![
                {
                    let mut e = first(150.0, &[], &[]);
                    e.push(decimals(tags::PATIENT_SUPPORT_ANGLE, &[20.0]));
                    e.push(decimals(tags::BEAM_LIMITING_DEVICE_ANGLE, &[15.0]));
                    e.push(fl(tags::TABLE_TOP_PITCH_ANGLE, &[3.0]));
                    e.push(fl(tags::TABLE_TOP_ROLL_ANGLE, &[-2.0]));
                    e
                },
                cp(150.0, 1.0, &[], &[]),
            ],
            1.0,
        );
        let f = beam_frame(&tilted, &tilted.beams[0], 1).unwrap();
        let table = TableTop {
            support: 20.0,
            eccentric: 0.0,
            pitch: 3.0,
            roll: -2.0,
        };
        assert_eq!(f.axes, beam_axes_on("HFS", 90.0, 15.0, table).unwrap());
        assert_near(
            f.axes.z,
            Vec3::new(0.939744884721, 0.014905752432, -0.341551416606),
            1e-9,
        );
        // The 2D axis: the same chain.
        assert_eq!(tilted.beams[0].table_top(), table);
    }

    #[test]
    fn ion_source_sits_at_the_mean_virtual_sad() {
        let p = seeded();
        let f = beam_frame(&p, &p.beams[0], 0).unwrap();
        assert_eq!(f.ion_source, Some(IonSource::Mean([2000.0, 1800.0])));
        assert_eq!((f.sad, f.sad_assumed), (1900.0, false));
        assert!(f.has_beam_eye());
        let f = beam_frame(&p, &p.beams[1], 0).unwrap();
        assert_eq!(f.ion_source, Some(IonSource::Virtual));
        assert_eq!(f.sad, 2000.0);
        // Gantry 270: on the patient's right.
        assert_near(f.source, ISO + Vec3::new(-2000.0, 0.0, 0.0), 1e-9);
        // The beam's-eye view looks from there.
        let c = ion_beam_eye(&f, ion_bev_half_mm(ion(&p.beams[1])), BEV).unwrap();
        assert_eq!(c.eye, Some(f.source));
        assert_eq!(c, Camera3D::beam_eye(&f, 100.0, BEV));
    }

    #[test]
    fn without_virtual_sad_no_bev() {
        let p = round_trip(&plan(vec![proton(1, 90.0, 0.0, None)], &[100.0]));
        let b = &p.beams[0];
        assert_eq!(ion(b).virtual_sad, None);
        let f = beam_frame(&p, b, 0).unwrap();
        assert_eq!(f.ion_source, Some(IonSource::Absent));
        assert_eq!(
            (f.sad, f.sad_assumed),
            (crate::rtplan::DEFAULT_SAD_MM, true)
        );
        assert!(!f.has_beam_eye());
        assert_eq!(ion_beam_eye(&f, 100.0, BEV), None);
        // The axis and the spots' envelope are drawn all the same.
        let vol = crate::vrt::beams::tests::phantom();
        let d = ion_drawing(&f, ion(b), &vol);
        assert_eq!(d.segments[0].part, Part::AxisIn);
        assert!(d.segments.iter().any(|s| s.part == Part::IonEnvelope));
    }

    #[test]
    fn envelope_is_the_convex_hull_of_the_spots() {
        let beam = |spots: &[(f64, f64, f64)]| IonBeam {
            layers: vec![layer(150.0, spots)],
            ..IonBeam::default()
        };
        // The disc of 5 mm spots within 20 mm: an octagon-like hull of 12 vertices, counter-
        // clockwise from the lowest x.
        let hull = envelope(&beam(&disc()));
        assert_eq!(
            hull,
            [
                [-20.0, 0.0],
                [-15.0, -10.0],
                [-10.0, -15.0],
                [0.0, -20.0],
                [10.0, -15.0],
                [15.0, -10.0],
                [20.0, 0.0],
                [15.0, 10.0],
                [10.0, 15.0],
                [0.0, 20.0],
                [-10.0, 15.0],
                [-15.0, 10.0]
            ]
        );
        // Every layer counts; collinear points and duplicates are no vertices.
        let two = IonBeam {
            layers: vec![
                layer(150.0, &[(0.0, 0.0, 1.0), (10.0, 0.0, 1.0), (5.0, 0.0, 1.0)]),
                layer(
                    140.0,
                    &[(0.0, 10.0, 1.0), (0.0, 10.0, 1.0), (2.0, 2.0, 1.0)],
                ),
            ],
            ..IonBeam::default()
        };
        assert_eq!(envelope(&two), [[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]]);
        // A line: its ends; one spot; none.
        assert_eq!(
            envelope(&beam(&[(0.0, 0.0, 1.0), (1.0, 1.0, 1.0), (3.0, 3.0, 1.0)])),
            [[0.0, 0.0], [3.0, 3.0]]
        );
        assert_eq!(envelope(&beam(&[(4.0, 5.0, 1.0)])), [[4.0, 5.0]]);
        assert!(envelope(&IonBeam::default()).is_empty());
        // Pseudo-random spots: all inside, the vertices among them, counter-clockwise.
        let mut s = 7u64;
        let mut next = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 33) as f64 / (1u64 << 31) as f64 * 100.0 - 50.0
        };
        let spots: Vec<(f64, f64, f64)> = (0..2000).map(|_| (next(), next(), 1.0)).collect();
        let hull = envelope(&beam(&spots));
        let n = hull.len();
        assert!(n >= 3);
        for k in 0..n {
            let (a, b) = (hull[k], hull[(k + 1) % n]);
            assert!(spots.iter().any(|&(x, y, _)| [x, y] == a));
            for &(x, y, _) in &spots {
                let cross = (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
                assert!(cross >= -1e-9, "{x} {y} outside {a:?} → {b:?}");
            }
        }
        // Drawn in the isocentre plane along the gantry's axes, closed.
        let p = seeded();
        let f = beam_frame(&p, &p.beams[0], 0).unwrap();
        let vol = crate::vrt::beams::tests::phantom();
        let d = ion_drawing(&f, ion(&p.beams[0]), &vol);
        let sides: Vec<_> = d
            .segments
            .iter()
            .filter(|s| s.part == Part::IonEnvelope)
            .collect();
        assert_eq!(sides.len(), 12);
        // Gantry 90, HFS: X_g = P, Y_g = H; (−20, 0) is anterior.
        assert_near(sides[0].a, ISO + Vec3::new(0.0, -20.0, 0.0), 1e-9);
        assert_near(sides[11].b, sides[0].a, 1e-12);
        assert_near(d.corners[0], ISO + Vec3::new(0.0, -20.0, -20.0), 1e-9);
        assert_near(d.corners[2], ISO + Vec3::new(0.0, 20.0, 20.0), 1e-9);
        // A passive beam: its axis only.
        let passive = IonBeam {
            scan_mode: ScanMode::Uniform,
            ..ion(&p.beams[0]).clone()
        };
        let d = ion_drawing(&f, &passive, &vol);
        assert!(
            d.segments
                .iter()
                .all(|s| matches!(s.part, Part::AxisIn | Part::AxisOut))
        );
        assert_eq!(d.corners, [ISO; 4]);
    }

    #[test]
    fn bev_projects_spots_of_one_layer() {
        let mut beam = proton(2, 270.0, 0.0, Some([2000.0, 2000.0]));
        let layers = &mut beam.ion_beam.as_mut().unwrap().layers;
        layers[1].spots = layer(
            140.0,
            &[(10.0, 0.0, 1.0), (0.0, 20.0, 1.0), (-5.0, -5.0, 2.0)],
        )
        .spots;
        let p = round_trip(&plan(vec![beam], &[100.0]));
        let b = &p.beams[0];
        let f = beam_frame(&p, b, 2).unwrap();
        let half = ion_bev_half_mm(ion(b));
        // The disc's 20 mm: twice as much is less than the smallest half width.
        assert_eq!(half, 100.0);
        let c = ion_beam_eye(&f, half, BEV).unwrap();
        // Spots of the isocentre plane fall where the plane meets the screen: 2.56 px/mm from
        // the centre, x to the right, y up.
        let px = project_spots(&c, &f, &ion(b).layers[1], BEV);
        let expected = [(281.6, 256.0), (256.0, 204.8), (243.2, 268.8)];
        assert_eq!(px.len(), 3);
        for (p, e) in px.iter().zip(expected) {
            assert!(
                (p.0 - e.0).abs() < 1e-9 && (p.1 - e.1).abs() < 1e-9,
                "{p:?} ≠ {e:?}"
            );
        }
        // Another layer, its own spots.
        assert_eq!(
            project_spots(&c, &f, &ion(b).layers[0], BEV).len(),
            disc().len()
        );
        // Gantry 270, HFS: X_g anterior, the spot (10, 0) at isocentre + 10 X_g.
        assert_near(f.axes.gantry_x, Vec3::new(0.0, -1.0, 0.0), 1e-12);
        let spot = ISO + f.axes.gantry_x.scale(10.0);
        let (x, y, _) = c.project(spot, BEV);
        assert!((x - 281.6).abs() < 1e-9 && (y - 256.0).abs() < 1e-9);
    }

    #[test]
    fn spots_do_not_turn_with_the_collimator() {
        let straight = round_trip(&plan(
            vec![proton(1, 90.0, 0.0, Some([2000.0, 2000.0]))],
            &[1.0],
        ));
        let turned = round_trip(&plan(
            vec![proton(1, 90.0, 30.0, Some([2000.0, 2000.0]))],
            &[1.0],
        ));
        let fa = beam_frame(&straight, &straight.beams[0], 0).unwrap();
        let fb = beam_frame(&turned, &turned.beams[0], 0).unwrap();
        assert_eq!(fb.collimator, 30.0);
        // The collimator turns X_b, Y_b, never the gantry's axes the spots are given in.
        assert!((fa.axes.x - fb.axes.x).norm() > 0.1);
        assert_eq!(
            (fa.axes.gantry_x, fa.axes.gantry_y),
            (fb.axes.gantry_x, fb.axes.gantry_y)
        );
        let ca = ion_beam_eye(&fa, 100.0, BEV).unwrap();
        let cb = ion_beam_eye(&fb, 100.0, BEV).unwrap();
        for k in 0..3 {
            assert_eq!(
                project_spots(&ca, &fa, &ion(&straight.beams[0]).layers[k], BEV),
                project_spots(&cb, &fb, &ion(&turned.beams[0]).layers[k], BEV)
            );
        }
        let vol = crate::vrt::beams::tests::phantom();
        assert_eq!(
            ion_drawing(&fa, ion(&straight.beams[0]), &vol),
            ion_drawing(&fb, ion(&turned.beams[0]), &vol)
        );
    }

    #[test]
    fn ion_plans_round_trip() {
        let original = plan(
            vec![
                proton(1, 90.0, 0.0, Some([2000.0, 1800.0])),
                proton(2, 270.0, 10.0, Some([2000.0, 2000.0])),
            ],
            &[120.0, 80.0],
        );
        let back = round_trip(&original);
        assert_eq!(back.patient_setups, original.patient_setups);
        assert_eq!(back.fraction_groups, original.fraction_groups);
        for (a, b) in original.beams.iter().zip(&back.beams) {
            assert_eq!(
                (
                    b.number,
                    b.name.as_str(),
                    b.radiation.as_str(),
                    b.machine.as_str()
                ),
                (a.number, a.name.as_str(), "PROTON", "Cyclotron")
            );
            assert_eq!(
                (b.gantry_start, b.collimator, b.couch),
                (a.gantry_start, a.collimator, a.couch)
            );
            assert_eq!(b.isocenter, a.isocenter);
            let (x, y) = (ion(a), ion(b));
            assert_eq!(
                (&y.particle, &y.scan_mode, y.virtual_sad, &y.dosimeter_unit),
                (&x.particle, &x.scan_mode, x.virtual_sad, &x.dosimeter_unit)
            );
            assert_eq!(
                (&y.snouts, &y.range_shifters),
                (&x.snouts, &x.range_shifters)
            );
            assert!(y.paired);
            assert_eq!(y.layers.len(), x.layers.len());
            for (k, (l, m)) in x.layers.iter().zip(&y.layers).enumerate() {
                let without_metersets: Vec<Spot> = m
                    .spots
                    .iter()
                    .map(|s| Spot {
                        meterset: None,
                        ..*s
                    })
                    .collect();
                assert_eq!(without_metersets, l.spots);
                assert_eq!(
                    EnergyLayer {
                        spots: Vec::new(),
                        meterset: None,
                        ..m.clone()
                    },
                    EnergyLayer {
                        spots: Vec::new(),
                        control_points: [2 * k, 2 * k + 1],
                        ..l.clone()
                    }
                );
            }
        }
        // Written again from what was read: the same file.
        let ctx = RtPlanContext::default();
        assert_eq!(
            encode_ion_plan(&back, &ctx).unwrap(),
            encode_ion_plan(&round_trip(&back), &ctx).unwrap()
        );
    }
}
