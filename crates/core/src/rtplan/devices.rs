//! Beam limiting devices (jaws, MLC) of an RT Plan beam and its control
//! points resolved by DICOM inheritance (PS3.3 C.8.8.14: a control point
//! only repeats what changes, the first one gives everything). Never a
//! guess: positions that cannot be read are `None` at their point and are
//! never inherited over; a device of a type the viewer does not handle is
//! noted, so that the beam gets no field (`BeamIssue::UnknownDevice`), and
//! so are devices given only in the Enhanced RT Beam Limiting Device
//! Sequence (`BeamIssue::EnhancedDevices`, not read). Besides the six
//! types of PS3.3, the two layers `MLCX1` / `MLCX2` of Varian's dual-layer
//! MLCs (Halcyon, Ethos: values outside the standard, written with
//! Varian's private SOP class) are read whatever the plan's class.
//! Bounded by what the file gives: an inherited position list is shared with
//! the point it comes from, never copied, and the rotation direction is a
//! code, so a small crafted file of many empty control points cannot
//! multiply a large list or a long text by its points.

use std::collections::HashSet;
use std::sync::Arc;

use dicom_core::{Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;

use super::{items, number, text};
use crate::geometry::Vec3;
use crate::seg::encode::{Element, decimals, item, sequence, text as element};

/// RT Beam Limiting Device Type (300A,00B8) the viewer handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceType {
    /// Symmetric jaws along X.
    X,
    /// Symmetric jaws along Y.
    Y,
    /// Asymmetric jaws along X.
    AsymX,
    /// Asymmetric jaws along Y.
    AsymY,
    /// Multileaf collimator whose leaves move along X.
    MlcX,
    /// Multileaf collimator whose leaves move along Y.
    MlcY,
    /// Layer 1 of a dual-layer multileaf collimator whose leaves move along
    /// X (`MLCX1`, a Varian value outside the standard; distal according to
    /// secondary sources only, so never said).
    MlcX1,
    /// Layer 2 of it (`MLCX2`).
    MlcX2,
}

impl DeviceType {
    /// Number of handled types.
    const COUNT: usize = 8;

    /// Index of the type among the handled ones.
    fn slot(self) -> usize {
        self as usize
    }

    /// The handled type of a DICOM value, `None` for any other (`MLCY1`,
    /// which exists nowhere…).
    pub fn parse(value: &str) -> Option<DeviceType> {
        Some(match value.trim().to_ascii_uppercase().as_str() {
            "X" => DeviceType::X,
            "Y" => DeviceType::Y,
            "ASYMX" => DeviceType::AsymX,
            "ASYMY" => DeviceType::AsymY,
            "MLCX" => DeviceType::MlcX,
            "MLCY" => DeviceType::MlcY,
            "MLCX1" => DeviceType::MlcX1,
            "MLCX2" => DeviceType::MlcX2,
            _ => return None,
        })
    }

    /// Whether its jaws or leaves move along the X axis of the beam limiting
    /// device system.
    pub fn along_x(self) -> bool {
        matches!(
            self,
            DeviceType::X
                | DeviceType::AsymX
                | DeviceType::MlcX
                | DeviceType::MlcX1
                | DeviceType::MlcX2
        )
    }

    pub fn is_mlc(self) -> bool {
        matches!(
            self,
            DeviceType::MlcX | DeviceType::MlcY | DeviceType::MlcX1 | DeviceType::MlcX2
        )
    }

    /// The layer of a dual-layer MLC (1 for `MLCX1`, 2 for `MLCX2`); `None`
    /// for jaws and single-layer MLCs.
    pub fn layer(self) -> Option<u8> {
        match self {
            DeviceType::MlcX1 => Some(1),
            DeviceType::MlcX2 => Some(2),
            _ => None,
        }
    }

    /// The DICOM value (`ASYMX`, `MLCY`…).
    pub fn key(self) -> &'static str {
        match self {
            DeviceType::X => "X",
            DeviceType::Y => "Y",
            DeviceType::AsymX => "ASYMX",
            DeviceType::AsymY => "ASYMY",
            DeviceType::MlcX => "MLCX",
            DeviceType::MlcY => "MLCY",
            DeviceType::MlcX1 => "MLCX1",
            DeviceType::MlcX2 => "MLCX2",
        }
    }
}

/// One item of the Beam Limiting Device Sequence (300A,00B6), or of the Ion
/// Beam Limiting Device Sequence (300A,03A4) of an ion beam.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitingDevice {
    pub kind: DeviceType,
    /// Number of Leaf/Jaw Pairs (300A,00BC): 1 for jaws (also when absent),
    /// 0 when not a positive integer.
    pub pairs: usize,
    /// Leaf Position Boundaries (300A,00BE), mm in the isocentre plane:
    /// `pairs + 1` values for an MLC, empty for jaws (or when unreadable).
    pub boundaries: Vec<f64>,
    /// Source to Beam Limiting Device Distance (300A,00BA), mm: read and
    /// shown (each layer of a dual-layer MLC has its own), not used:
    /// positions and boundaries are projected in the isocentre plane (never
    /// read for ions).
    pub source_distance: Option<f64>,
}

impl LimitingDevice {
    /// Jaws, or an MLC whose boundaries are `pairs + 1` finite, strictly
    /// monotonic values (increasing or decreasing).
    pub fn boundaries_valid(&self) -> bool {
        if !self.kind.is_mlc() {
            return true;
        }
        let b = &self.boundaries;
        self.pairs >= 1
            && b.len().checked_sub(1) == Some(self.pairs)
            && b.iter().all(|v| v.is_finite())
            && (b.windows(2).all(|w| w[0] < w[1]) || b.windows(2).all(|w| w[0] > w[1]))
    }
}

/// Leaf/Jaw Positions (300A,011C) of one device at a control point, mm in
/// the isocentre plane, in IEC order 1…N then 2…N: pair `i` is
/// `[p[i], p[N + i]]`.
#[derive(Debug, Clone, PartialEq)]
pub struct DevicePositions {
    pub kind: DeviceType,
    /// `None`: unreadable at this point (a count other than `2 × pairs`, a
    /// value that is not a finite number, a type given twice by the point,
    /// none given by the first point, or beyond `MAX_POSITION_VALUES`), and
    /// so for the next points until one gives it again; positions of a
    /// device the beam does not declare are `None` at their point only,
    /// never inherited. The list is shared (`Arc`) with the points that
    /// inherit it; compared by value.
    pub positions: Option<Arc<[f64]>>,
}

/// Gantry Rotation Direction (300A,011F) of a control point, kept as a code
/// (one byte), never as the text: no point carries a copy of a long value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RotationDirection {
    /// Given by no point so far.
    #[default]
    Absent,
    /// `CW`: clockwise seen from the foot of the table (IEC 61217).
    Cw,
    /// `CC`: counter-clockwise.
    Cc,
    /// `NONE`: the gantry does not turn.
    None,
    /// Any other value.
    Other,
}

impl RotationDirection {
    /// The direction a DICOM value gives (case and surrounding spaces
    /// ignored): `CW`, `CC`, `NONE`, else `Other`.
    pub fn parse(value: &str) -> RotationDirection {
        let value = value.trim();
        if value.eq_ignore_ascii_case("CW") {
            RotationDirection::Cw
        } else if value.eq_ignore_ascii_case("CC") {
            RotationDirection::Cc
        } else if value.eq_ignore_ascii_case("NONE") {
            RotationDirection::None
        } else {
            RotationDirection::Other
        }
    }
}

impl From<&str> for RotationDirection {
    fn from(value: &str) -> RotationDirection {
        RotationDirection::parse(value)
    }
}

/// A control point with every attribute resolved: given by the point, else
/// inherited from the previous one. An attribute given but unreadable is
/// `None` at that point and stays `None` until a point gives it again.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ControlPoint {
    /// Position in the Control Point Sequence (0 = the first).
    pub index: usize,
    /// Cumulative Meterset Weight (300A,0134).
    pub weight: Option<f64>,
    /// Gantry Angle (300A,011E) and Gantry Rotation Direction (300A,011F).
    pub gantry: Option<f64>,
    pub gantry_direction: RotationDirection,
    /// Beam Limiting Device Angle (300A,0120).
    pub collimator: Option<f64>,
    /// Patient Support Angle (300A,0122).
    pub couch: Option<f64>,
    /// Table Top Eccentric Angle (300A,0125).
    pub eccentric: Option<f64>,
    /// Table Top Pitch Angle (300A,0140) and Roll Angle (300A,0144).
    pub table_pitch: Option<f64>,
    pub table_roll: Option<f64>,
    /// Gantry Pitch Angle (300A,014A).
    pub gantry_pitch: Option<f64>,
    /// Isocenter Position (300A,012C), patient coordinates (mm).
    pub isocenter: Option<Vec3>,
    /// Nominal Beam Energy (300A,0114).
    pub energy: Option<f64>,
    /// Beam Limiting Device Position Sequence (300A,011A), one entry per
    /// device type: those given by this point replace the inherited ones of
    /// their type.
    pub devices: Vec<DevicePositions>,
    /// Angles of `frame_angles` that some control point of the beam gives
    /// (readable or not) but that this point has no value for: absent
    /// before the first point that gives them, or unreadable here or at the
    /// point it inherits from. `beam_frame` refuses them, never takes them
    /// as 0°. Empty in a hand-made point: its `None` angles are absent from
    /// every point.
    pub unknown_angles: Vec<&'static str>,
}

/// Tags of the angles of `ControlPoint::frame_angles`, in its order.
const FRAME_ANGLE_TAGS: [Tag; 6] = [
    tags::TABLE_TOP_PITCH_ANGLE,
    tags::TABLE_TOP_ROLL_ANGLE,
    tags::GANTRY_PITCH_ANGLE,
    tags::BEAM_LIMITING_DEVICE_ANGLE,
    tags::PATIENT_SUPPORT_ANGLE,
    tags::TABLE_TOP_ECCENTRIC_ANGLE,
];

impl ControlPoint {
    /// Positions of the device of type `kind` at this point.
    pub fn device(&self, kind: DeviceType) -> Option<&DevicePositions> {
        self.devices.iter().find(|d| d.kind == kind)
    }

    /// The angles `beam_frame` takes as level or 0° when no control point
    /// of the beam gives them, by name, in the order it checks them: table
    /// top pitch and roll, gantry pitch, beam limiting device, patient
    /// support, table top eccentric.
    pub fn frame_angles(&self) -> [(&'static str, Option<f64>); 6] {
        [
            ("table_pitch", self.table_pitch),
            ("table_roll", self.table_roll),
            ("gantry_pitch", self.gantry_pitch),
            ("collimator", self.collimator),
            ("couch", self.couch),
            ("eccentric", self.eccentric),
        ]
    }
}

/// What in the devices of a beam cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BeamIssue {
    /// A device of a type the viewer does not handle (`MLCY1`…), declared
    /// or given at a control point: the beam has no field.
    UnknownDevice(String),
    /// No Beam Limiting Device Sequence, the devices being given by the
    /// Enhanced RT Beam Limiting Device Sequence (3008,00A1; or its flag
    /// (3008,00A3) is `YES`), which is not read: the beam has no field.
    EnhancedDevices,
    /// MLC boundaries that are not `pairs + 1` finite, strictly monotonic
    /// values: the MLC cannot be used.
    Boundaries(DeviceType),
    /// Positions of `kind` unreadable at control point `point`.
    Positions { kind: DeviceType, point: usize },
    /// An ion beam whose control points are not the pairs of PS3.3 C.8.8.25.7 (an odd count,
    /// two energies or two spot maps within a pair, weights at its second point…): its layers
    /// are its segments, point by point (`ion::IonBeam::paired`).
    LayersOutOfPairs,
    /// The spots of control point `point` of an ion beam are unreadable (a position count that
    /// is not twice the weights, a value that is not a number, a Number of Scan Spot Positions
    /// that differs, positions without weights): its layer has none.
    Spots { point: usize },
    /// The spots of an ion beam go beyond what is left of the plan's `ion::MAX_SPOTS`: its
    /// layers are kept without their spots.
    TooManySpots,
}

/// Most position values the beams of one plan keep in all (32 MiB), each list
/// a control point gives counted once (the points that inherit it share it):
/// far beyond any real plan (a sliding-window beam of 320 points and 80 leaf
/// pairs gives ~52 000), it bounds what a decoded plan holds whatever the
/// file; positions beyond it are `None`, as unreadable.
pub(super) const MAX_POSITION_VALUES: usize = 1 << 22;

/// What a control point says about one attribute.
enum Given<T> {
    Absent,
    Unreadable,
    Value(T),
}

/// The value of a point: its own, else the previous point's.
fn resolve<T>(given: Given<T>, previous: Option<T>) -> Option<T> {
    match given {
        Given::Absent => previous,
        Given::Unreadable => None,
        Given::Value(v) => Some(v),
    }
}

/// Every value of a multi-valued text, all finite numbers, else `None`.
fn strict_numbers(value: &str) -> Option<Vec<f64>> {
    value
        .split('\\')
        .map(|v| v.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect()
}

fn given_numbers(obj: &InMemDicomObject, tag: Tag, count: usize) -> Given<Vec<f64>> {
    match text(obj, tag) {
        None => Given::Absent,
        Some(t) => match strict_numbers(&t) {
            Some(v) if v.len() == count => Given::Value(v),
            _ => Given::Unreadable,
        },
    }
}

fn given_number(obj: &InMemDicomObject, tag: Tag) -> Given<f64> {
    match given_numbers(obj, tag, 1) {
        Given::Absent => Given::Absent,
        Given::Unreadable => Given::Unreadable,
        Given::Value(v) => Given::Value(v[0]),
    }
}

fn given_vec3(obj: &InMemDicomObject, tag: Tag) -> Given<Vec3> {
    match given_numbers(obj, tag, 3) {
        Given::Absent => Given::Absent,
        Given::Unreadable => Given::Unreadable,
        Given::Value(v) => Given::Value(Vec3::new(v[0], v[1], v[2])),
    }
}

/// Devices, control points and issues of a beam (`ion`: from the Ion Beam
/// Limiting Device Sequence), from its Beam Limiting Device Sequence and its
/// control point items; the position lists it keeps come out of `budget`
/// (the plan's, `MAX_POSITION_VALUES` for all its beams).
pub(super) fn read(
    beam: &InMemDicomObject,
    points: &[InMemDicomObject],
    ion: bool,
    budget: &mut usize,
) -> (Vec<LimitingDevice>, Vec<ControlPoint>, Vec<BeamIssue>) {
    let mut issues = Vec::new();
    let devices = read_devices(beam, ion, &mut issues);
    let points = read_points(points, &devices, budget, &mut issues);
    // Each issue once, in order of appearance (linear even for a crafted
    // file of many items).
    let mut seen = HashSet::new();
    issues.retain(|i| seen.insert(i.clone()));
    (devices, points, issues)
}

/// The handled devices a beam declares, in sequence order; unhandled types
/// and unusable MLC boundaries go to `issues`.
fn read_devices(
    beam: &InMemDicomObject,
    ion: bool,
    issues: &mut Vec<BeamIssue>,
) -> Vec<LimitingDevice> {
    let sequence = if ion {
        tags::ION_BEAM_LIMITING_DEVICE_SEQUENCE
    } else {
        tags::BEAM_LIMITING_DEVICE_SEQUENCE
    };
    let declared = items(beam, sequence);
    // The enhanced way (PS3.3 C.8.8.14.17) replaces the Beam Limiting Device
    // Sequence when its flag is YES: not read, said.
    let enhanced = !items(beam, tags::ENHANCED_RT_BEAM_LIMITING_DEVICE_SEQUENCE).is_empty()
        || text(beam, tags::ENHANCED_RT_BEAM_LIMITING_DEVICE_DEFINITION_FLAG)
            .is_some_and(|f| f.trim().eq_ignore_ascii_case("YES"));
    if declared.is_empty() && enhanced {
        issues.push(BeamIssue::EnhancedDevices);
    }
    let mut devices = Vec::new();
    for d in declared {
        let raw = text(d, tags::RT_BEAM_LIMITING_DEVICE_TYPE).unwrap_or_default();
        let Some(kind) = DeviceType::parse(&raw) else {
            issues.push(BeamIssue::UnknownDevice(raw.trim().to_owned()));
            continue;
        };
        let pairs = match given_number(d, tags::NUMBER_OF_LEAF_JAW_PAIRS) {
            Given::Absent if !kind.is_mlc() => 1,
            Given::Value(n) if n >= 1.0 && n.fract() == 0.0 && n <= f64::from(i32::MAX) => {
                n as usize
            }
            _ => 0,
        };
        let boundaries = if kind.is_mlc() {
            text(d, tags::LEAF_POSITION_BOUNDARIES)
                .and_then(|t| strict_numbers(&t))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let device = LimitingDevice {
            kind,
            pairs,
            boundaries,
            source_distance: if ion {
                None
            } else {
                number(d, tags::SOURCE_TO_BEAM_LIMITING_DEVICE_DISTANCE)
            },
        };
        if !device.boundaries_valid() {
            issues.push(BeamIssue::Boundaries(kind));
        }
        devices.push(device);
    }
    devices
}

/// Positions of a Beam Limiting Device Position Sequence item for the
/// declared `device`: `2 × pairs` finite values, else `None`.
fn read_positions(item: &InMemDicomObject, device: &LimitingDevice) -> Option<Vec<f64>> {
    let values = strict_numbers(&text(item, tags::LEAF_JAW_POSITIONS)?)?;
    (device.pairs >= 1 && values.len() % 2 == 0 && values.len() / 2 == device.pairs)
        .then_some(values)
}

/// Sets the positions of `kind` among `devices` (in place, else appended).
fn set_positions(
    devices: &mut Vec<DevicePositions>,
    kind: DeviceType,
    positions: Option<Arc<[f64]>>,
) {
    match devices.iter_mut().find(|d| d.kind == kind) {
        Some(d) => d.positions = positions,
        None => devices.push(DevicePositions { kind, positions }),
    }
}

/// The control points of a beam, each attribute given by the point or
/// inherited from the previous one, device positions by type; the position
/// lists the points give come out of `budget`.
fn read_points(
    points: &[InMemDicomObject],
    devices: &[LimitingDevice],
    budget: &mut usize,
    issues: &mut Vec<BeamIssue>,
) -> Vec<ControlPoint> {
    // The first declaration of each type (positions are given by type).
    let mut declared: [Option<&LimitingDevice>; DeviceType::COUNT] = [None; DeviceType::COUNT];
    for d in devices {
        declared[d.kind.slot()].get_or_insert(d);
    }
    let mut out: Vec<ControlPoint> = Vec::with_capacity(points.len());
    // Whether some point gives each angle of `frame_angles`, readable or not.
    let mut given_angles = [false; FRAME_ANGLE_TAGS.len()];
    for (k, p) in points.iter().enumerate() {
        let previous = out.last();
        let inherit =
            |given, of: fn(&ControlPoint) -> Option<f64>| resolve(given, previous.and_then(of));
        let num = |tag, of| inherit(given_number(p, tag), of);
        // The angles of `frame_angles`, each read once: whether the point
        // gives it (readable or not), then its value.
        let angles = FRAME_ANGLE_TAGS.map(|tag| given_number(p, tag));
        for (seen, angle) in given_angles.iter_mut().zip(&angles) {
            *seen |= !matches!(angle, Given::Absent);
        }
        let [
            table_pitch,
            table_roll,
            gantry_pitch,
            collimator,
            couch,
            eccentric,
        ] = angles;
        let mut point = ControlPoint {
            index: k,
            weight: num(tags::CUMULATIVE_METERSET_WEIGHT, |q| q.weight),
            gantry: num(tags::GANTRY_ANGLE, |q| q.gantry),
            gantry_direction: match text(p, tags::GANTRY_ROTATION_DIRECTION) {
                Some(value) => RotationDirection::parse(&value),
                None => previous.map_or(RotationDirection::Absent, |q| q.gantry_direction),
            },
            collimator: inherit(collimator, |q| q.collimator),
            couch: inherit(couch, |q| q.couch),
            eccentric: inherit(eccentric, |q| q.eccentric),
            table_pitch: inherit(table_pitch, |q| q.table_pitch),
            table_roll: inherit(table_roll, |q| q.table_roll),
            gantry_pitch: inherit(gantry_pitch, |q| q.gantry_pitch),
            isocenter: resolve(
                given_vec3(p, tags::ISOCENTER_POSITION),
                previous.and_then(|q| q.isocenter),
            ),
            energy: num(tags::NOMINAL_BEAM_ENERGY, |q| q.energy),
            devices: Vec::new(),
            unknown_angles: Vec::new(),
        };
        // Inherited positions of the declared types (one entry per type, so
        // at most eight), shared with the previous point; those of a type the
        // beam does not declare stay at their point.
        for d in previous.map_or(&[][..], |q| q.devices.as_slice()) {
            if declared[d.kind.slot()].is_some() {
                point.devices.push(d.clone());
            }
        }
        // Positions given by the point replace those of their type, within
        // what is left of the plan's budget.
        let mut given = [false; DeviceType::COUNT];
        for item in items(p, tags::BEAM_LIMITING_DEVICE_POSITION_SEQUENCE) {
            let raw = text(item, tags::RT_BEAM_LIMITING_DEVICE_TYPE).unwrap_or_default();
            let Some(kind) = DeviceType::parse(&raw) else {
                issues.push(BeamIssue::UnknownDevice(raw.trim().to_owned()));
                continue;
            };
            // Twice the same type at one point: which one is meant is unknown.
            let twice = std::mem::replace(&mut given[kind.slot()], true);
            let positions = declared[kind.slot()]
                .filter(|_| !twice)
                .and_then(|d| read_positions(item, d))
                .filter(|v| v.len() <= *budget);
            *budget -= positions.as_ref().map_or(0, Vec::len);
            if positions.is_none() {
                issues.push(BeamIssue::Positions { kind, point: k });
            }
            set_positions(&mut point.devices, kind, positions.map(Arc::from));
        }
        // The first point gives every declared device.
        if k == 0 {
            for d in devices {
                if point.device(d.kind).is_none() {
                    issues.push(BeamIssue::Positions {
                        kind: d.kind,
                        point: 0,
                    });
                    set_positions(&mut point.devices, d.kind, None);
                }
            }
        }
        out.push(point);
    }
    // An angle some point gives is unknown, never 0°, where a point has no
    // value for it.
    for point in &mut out {
        point.unknown_angles = point
            .frame_angles()
            .into_iter()
            .zip(given_angles)
            .filter(|&((_, value), given)| given && value.is_none())
            .map(|((name, _), _)| name)
            .collect();
    }
    out
}

/// The Beam Limiting Device Sequence of `devices` (none when empty).
pub(super) fn device_sequence(devices: &[LimitingDevice]) -> Option<Element> {
    (!devices.is_empty()).then(|| {
        sequence(
            tags::BEAM_LIMITING_DEVICE_SEQUENCE,
            devices
                .iter()
                .map(|d| {
                    let mut e = vec![
                        element(tags::RT_BEAM_LIMITING_DEVICE_TYPE, VR::CS, d.kind.key()),
                        element(tags::NUMBER_OF_LEAF_JAW_PAIRS, VR::IS, &d.pairs.to_string()),
                    ];
                    if d.kind.is_mlc() {
                        e.push(decimals(tags::LEAF_POSITION_BOUNDARIES, &d.boundaries));
                    }
                    if let Some(distance) = d.source_distance {
                        e.push(decimals(
                            tags::SOURCE_TO_BEAM_LIMITING_DEVICE_DISTANCE,
                            &[distance],
                        ));
                    }
                    item(e)
                })
                .collect(),
        )
    })
}

/// The Beam Limiting Device Position Sequence of the readable `positions`
/// (none when there are none).
pub(super) fn position_sequence(positions: &[DevicePositions]) -> Option<Element> {
    let items: Vec<InMemDicomObject> = positions
        .iter()
        .filter_map(|d| {
            let values = d.positions.as_ref()?;
            Some(item([
                element(tags::RT_BEAM_LIMITING_DEVICE_TYPE, VR::CS, d.kind.key()),
                decimals(tags::LEAF_JAW_POSITIONS, values),
            ]))
        })
        .collect();
    (!items.is_empty()).then(|| sequence(tags::BEAM_LIMITING_DEVICE_POSITION_SEQUENCE, items))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rtplan::{
        ApertureRefusal, Beam, RTPLAN_SOP_CLASS, RtPlan, RtPlanContext, aperture, decode_rtplan,
        encode_rtplan,
    };
    use DeviceType::*;
    use dicom_dictionary_std::uids;

    /// Devices of the seed's « AP » beam: `ASYMX` [−40, 40], `ASYMY`
    /// [−40, 32.5], `MLCX` of 40 pairs of 5 mm (boundaries −100 + 5k), pairs
    /// 13 to 26 open on the disc of 35 mm, the others closed at 0 / 0.
    pub(crate) fn seed_ap_devices() -> (Vec<LimitingDevice>, Vec<DevicePositions>) {
        let half = [
            18.5, 24.5, 29.0, 32.0, 34.0, 35.0, 35.0, 35.0, 35.0, 34.0, 32.0, 29.0, 24.5, 18.5,
        ];
        let (mut bank1, mut bank2) = (vec![0.0; 40], vec![0.0; 40]);
        for (j, w) in half.iter().enumerate() {
            bank1[13 + j] = -w;
            bank2[13 + j] = *w;
        }
        let jaw = |kind| LimitingDevice {
            kind,
            pairs: 1,
            boundaries: Vec::new(),
            source_distance: None,
        };
        let devices = vec![
            jaw(AsymX),
            jaw(AsymY),
            LimitingDevice {
                kind: MlcX,
                pairs: 40,
                boundaries: (0..=40).map(|k| -100.0 + 5.0 * f64::from(k)).collect(),
                source_distance: None,
            },
        ];
        let at = |kind, values: Vec<f64>| DevicePositions {
            kind,
            positions: Some(values.into()),
        };
        let positions = vec![
            at(AsymX, vec![-40.0, 40.0]),
            at(AsymY, vec![-40.0, 32.5]),
            at(MlcX, bank1.into_iter().chain(bank2).collect()),
        ];
        (devices, positions)
    }

    /// The seed's « AP » beam with its devices (positions at the first
    /// control point).
    pub(crate) fn seed_ap_beam() -> Beam {
        let (devices, positions) = seed_ap_devices();
        Beam {
            number: Some(1),
            name: "AP".into(),
            kind: "STATIC".into(),
            radiation: "PHOTON".into(),
            machine: "OxideLinac".into(),
            delivery: "TREATMENT".into(),
            patient_setup: Some(1),
            source_axis_distance: Some(1000.0),
            energy: Some(6.0),
            gantry_start: Some(0.0),
            gantry_stop: Some(0.0),
            gantry_direction: "NONE".into(),
            collimator: Some(0.0),
            couch: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            devices,
            points: vec![ControlPoint {
                devices: positions,
                ..ControlPoint::default()
            }],
            ..Beam::default()
        }
    }

    /// A plan file holding `beams` (Beam Sequence items).
    fn file(beams: Vec<InMemDicomObject>) -> Vec<u8> {
        let mut obj = InMemDicomObject::from_element_iter([
            element(tags::SOP_CLASS_UID, VR::UI, RTPLAN_SOP_CLASS),
            element(tags::SOP_INSTANCE_UID, VR::UI, "1.2.3"),
        ]);
        obj.put(sequence(tags::BEAM_SEQUENCE, beams));
        let mut bytes = Vec::new();
        obj.with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
            .unwrap()
            .write_all(&mut bytes)
            .unwrap();
        bytes
    }

    /// The beam read back from a file declaring `declared` devices, with one
    /// control point per element list of `points`.
    pub(crate) fn beam_of(declared: Vec<InMemDicomObject>, points: Vec<Vec<Element>>) -> Beam {
        let mut e = vec![
            element(tags::BEAM_NUMBER, VR::IS, "1"),
            element(tags::RADIATION_TYPE, VR::CS, "PHOTON"),
            sequence(
                tags::CONTROL_POINT_SEQUENCE,
                points.into_iter().map(item).collect(),
            ),
        ];
        if !declared.is_empty() {
            e.push(sequence(tags::BEAM_LIMITING_DEVICE_SEQUENCE, declared));
        }
        decode_rtplan(&file(vec![item(e)])).unwrap().beams.remove(0)
    }

    pub(crate) fn ds(values: &[f64]) -> String {
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\\")
    }

    pub(crate) fn jaw(kind: &str) -> InMemDicomObject {
        item([
            element(tags::RT_BEAM_LIMITING_DEVICE_TYPE, VR::CS, kind),
            element(tags::NUMBER_OF_LEAF_JAW_PAIRS, VR::IS, "1"),
        ])
    }

    pub(crate) fn mlc(kind: &str, pairs: &str, boundaries: &str) -> InMemDicomObject {
        item([
            element(tags::RT_BEAM_LIMITING_DEVICE_TYPE, VR::CS, kind),
            element(tags::NUMBER_OF_LEAF_JAW_PAIRS, VR::IS, pairs),
            element(tags::LEAF_POSITION_BOUNDARIES, VR::DS, boundaries),
        ])
    }

    /// Boundaries −100 + 5k of a 40-pair MLC.
    pub(crate) fn boundaries_40() -> String {
        ds(&(0..=40)
            .map(|k| -100.0 + 5.0 * f64::from(k))
            .collect::<Vec<_>>())
    }

    /// A Beam Limiting Device Position Sequence item (raw DS text).
    pub(crate) fn at(kind: &str, values: &str) -> InMemDicomObject {
        item([
            element(tags::RT_BEAM_LIMITING_DEVICE_TYPE, VR::CS, kind),
            element(tags::LEAF_JAW_POSITIONS, VR::DS, values),
        ])
    }

    pub(crate) fn positions(items: Vec<InMemDicomObject>) -> Element {
        sequence(tags::BEAM_LIMITING_DEVICE_POSITION_SEQUENCE, items)
    }

    pub(crate) fn angle(tag: Tag, value: &str) -> Element {
        element(tag, VR::DS, value)
    }

    /// Positions of `kind` at point `k`.
    fn pos(beam: &Beam, k: usize, kind: DeviceType) -> Option<Vec<f64>> {
        beam.points[k]
            .device(kind)
            .and_then(|d| d.positions.as_deref().map(<[f64]>::to_vec))
    }

    #[test]
    fn device_types_parse_and_key() {
        let all = [X, Y, AsymX, AsymY, MlcX, MlcY, MlcX1, MlcX2];
        for kind in all {
            assert_eq!(DeviceType::parse(kind.key()), Some(kind));
        }
        assert_eq!(DeviceType::parse(" asymx "), Some(AsymX));
        assert_eq!(DeviceType::parse("mlcx2"), Some(MlcX2));
        // MLCY1 / MLCY2 exist nowhere, not even among Varian's values.
        for other in ["MLCY1", "MLCY2", "MLCX3", "XYZ", ""] {
            assert_eq!(DeviceType::parse(other), None, "{other}");
        }
        let along_x: Vec<bool> = all.map(DeviceType::along_x).to_vec();
        assert_eq!(along_x, [true, false, true, false, true, false, true, true]);
        let mlc: Vec<bool> = all.map(DeviceType::is_mlc).to_vec();
        assert_eq!(mlc, [false, false, false, false, true, true, true, true]);
        let layers: Vec<Option<u8>> = all.map(DeviceType::layer).to_vec();
        assert_eq!(
            layers,
            [None, None, None, None, None, None, Some(1), Some(2)]
        );
    }

    /// Boundaries `start + 10k` of `pairs` pairs, as DS text.
    fn boundaries(start: f64, pairs: usize) -> String {
        ds(&(0..=pairs)
            .map(|k| start + 10.0 * k as f64)
            .collect::<Vec<_>>())
    }

    #[test]
    fn mlcx1_and_mlcx2_are_read() {
        // A Halcyon-like beam: fixed jaws, 28 pairs of 10 mm in layer 1,
        // 29 pairs offset by half a leaf in layer 2.
        let layer1 = ds(&[[-20.0; 28], [20.0; 28]].concat());
        let layer2 = ds(&[[-30.0; 29], [30.0; 29]].concat());
        let b = beam_of(
            vec![
                jaw("ASYMX"),
                jaw("ASYMY"),
                mlc("MLCX1", "28", &boundaries(-140.0, 28)),
                mlc("MLCX2", "29", &boundaries(-145.0, 29)),
            ],
            vec![
                vec![positions(vec![
                    at("ASYMX", "-140\\140"),
                    at("ASYMY", "-140\\140"),
                    at("MLCX1", &layer1),
                    at("MLCX2", &layer2),
                ])],
                // The second point moves layer 2 only: layer 1 is inherited.
                vec![positions(vec![at(
                    "MLCX2",
                    &ds(&[[-5.0; 29], [5.0; 29]].concat()),
                )])],
            ],
        );
        assert_eq!(b.issues, []);
        let kinds: Vec<DeviceType> = b.devices.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, [AsymX, AsymY, MlcX1, MlcX2]);
        let pairs: Vec<usize> = b.devices.iter().map(|d| d.pairs).collect();
        assert_eq!(pairs, [1, 1, 28, 29]);
        assert!(b.devices.iter().all(LimitingDevice::boundaries_valid));
        assert_eq!(
            (b.devices[2].boundaries[0], b.devices[3].boundaries[29]),
            (-140.0, 145.0)
        );
        assert_eq!(pos(&b, 0, MlcX1).map(|p| p.len()), Some(56));
        assert_eq!(pos(&b, 1, MlcX1), pos(&b, 0, MlcX1));
        assert_eq!(pos(&b, 1, MlcX2).map(|p| p[0]), Some(-5.0));
        assert_eq!(pos(&b, 0, MlcX2).map(|p| p[0]), Some(-30.0));
        // Wrong counts are unreadable as for any MLC.
        let b = beam_of(
            vec![mlc("MLCX1", "28", &boundaries(-140.0, 28))],
            vec![vec![positions(vec![at("MLCX1", &ds(&[0.0; 54]))])]],
        );
        assert_eq!(
            b.issues,
            [BeamIssue::Positions {
                kind: MlcX1,
                point: 0
            }]
        );
    }

    #[test]
    fn layers_keep_their_source_distance() {
        let with_distance = |kind: &str, pairs: &str, start: f64, n: usize, d: &str| {
            let mut item = mlc(kind, pairs, &boundaries(start, n));
            item.put(element(
                tags::SOURCE_TO_BEAM_LIMITING_DEVICE_DISTANCE,
                VR::DS,
                d,
            ));
            item
        };
        let b = beam_of(
            vec![
                with_distance("MLCX1", "28", -140.0, 28, "500"),
                with_distance("MLCX2", "29", -145.0, 29, "410.5"),
            ],
            vec![vec![positions(vec![
                at("MLCX1", &ds(&[0.0; 56])),
                at("MLCX2", &ds(&[0.0; 58])),
            ])]],
        );
        let distances: Vec<Option<f64>> = b.devices.iter().map(|d| d.source_distance).collect();
        assert_eq!(distances, [Some(500.0), Some(410.5)]);
        // Written and read back.
        let plan = RtPlan {
            sop_uid: "1.2.9.5".into(),
            beams: vec![b.clone()],
            ..RtPlan::default()
        };
        let back =
            decode_rtplan(&encode_rtplan(&plan, &RtPlanContext::default()).unwrap()).unwrap();
        assert_eq!(back.beams[0].devices, b.devices);
        assert_eq!(back.beams[0].points[0].devices, b.points[0].devices);
    }

    #[test]
    fn enhanced_devices_are_said() {
        // No Beam Limiting Device Sequence, the Enhanced RT Beam Limiting
        // Device Sequence instead: not read, said.
        let enhanced = || {
            let mut e = vec![
                element(tags::BEAM_NUMBER, VR::IS, "1"),
                element(tags::RADIATION_TYPE, VR::CS, "PHOTON"),
                sequence(
                    tags::CONTROL_POINT_SEQUENCE,
                    vec![item([angle(tags::GANTRY_ANGLE, "0")])],
                ),
                sequence(
                    tags::ENHANCED_RT_BEAM_LIMITING_DEVICE_SEQUENCE,
                    vec![item([element(tags::DEVICE_LABEL, VR::LO, "MLC")])],
                ),
            ];
            e.push(element(
                tags::ENHANCED_RT_BEAM_LIMITING_DEVICE_DEFINITION_FLAG,
                VR::CS,
                "YES",
            ));
            e
        };
        let b = decode_rtplan(&file(vec![item(enhanced())]))
            .unwrap()
            .beams
            .remove(0);
        assert!(b.devices.is_empty());
        assert_eq!(b.issues, [BeamIssue::EnhancedDevices]);
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::EnhancedDevices));
        // The flag alone says it too; neither: no device.
        let mut flag_only = enhanced();
        flag_only.remove(3);
        let b = decode_rtplan(&file(vec![item(flag_only)]))
            .unwrap()
            .beams
            .remove(0);
        assert_eq!(b.issues, [BeamIssue::EnhancedDevices]);
        let b = beam_of(Vec::new(), vec![vec![angle(tags::GANTRY_ANGLE, "0")]]);
        assert_eq!(b.issues, []);
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::NoDevice));
        // A flag NO with a Beam Limiting Device Sequence: read as usual.
        let mut e = enhanced();
        e.truncate(3);
        e.push(element(
            tags::ENHANCED_RT_BEAM_LIMITING_DEVICE_DEFINITION_FLAG,
            VR::CS,
            "NO",
        ));
        e.push(sequence(
            tags::BEAM_LIMITING_DEVICE_SEQUENCE,
            vec![jaw("ASYMX")],
        ));
        let b = decode_rtplan(&file(vec![item(e)])).unwrap().beams.remove(0);
        assert!(!b.issues.contains(&BeamIssue::EnhancedDevices));
        assert_eq!(b.devices.len(), 1);
    }

    #[test]
    fn devices_and_positions_round_trip() {
        let mut ap = seed_ap_beam();
        ap.devices[2].source_distance = Some(480.0);
        let plan = RtPlan {
            sop_uid: "1.2.9.2".into(),
            beams: vec![ap.clone()],
            ..RtPlan::default()
        };
        let bytes = encode_rtplan(&plan, &RtPlanContext::default()).unwrap();
        let back = decode_rtplan(&bytes).unwrap();
        let b = &back.beams[0];
        let kinds: Vec<DeviceType> = b.devices.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, [AsymX, AsymY, MlcX]);
        let pairs: Vec<usize> = b.devices.iter().map(|d| d.pairs).collect();
        assert_eq!(pairs, [1, 1, 40]);
        let boundaries = &b.devices[2].boundaries;
        assert_eq!(
            (boundaries.len(), boundaries[0], boundaries[40]),
            (41, -100.0, 100.0)
        );
        assert_eq!(b.devices[2].source_distance, Some(480.0));
        assert_eq!(b.devices, ap.devices);
        assert!(b.devices.iter().all(LimitingDevice::boundaries_valid));
        assert_eq!(b.issues, []);
        // Two control points: the second inherits everything.
        assert_eq!(b.points.len(), 2);
        assert_eq!(b.points[0].devices, ap.points[0].devices);
        assert_eq!(b.points[1].devices, b.points[0].devices);
        assert_eq!(b.points[1].gantry, Some(0.0));
        let p0 = &b.points[0];
        assert_eq!(
            (p0.index, p0.weight, p0.collimator, p0.couch, p0.energy),
            (0, Some(0.0), Some(0.0), Some(0.0), Some(6.0))
        );
        assert_eq!(p0.isocenter, Some(Vec3::new(0.0, 0.0, 64.0)));
        assert_eq!(p0.gantry_direction, RotationDirection::None);
        assert_eq!((b.points[1].index, b.points[1].weight), (1, Some(1.0)));
        assert_eq!(b.points[1].isocenter, p0.isocenter);
        // The summary is unchanged.
        assert_eq!(
            (
                b.gantry_start,
                b.gantry_stop,
                b.collimator,
                b.control_points
            ),
            (Some(0.0), Some(0.0), Some(0.0), 2)
        );
        // The positions are written at the first control point only.
        let obj = dicom_object::from_reader(&bytes[128..]).unwrap();
        let written = items(&obj, tags::BEAM_SEQUENCE)[0].clone();
        let cps = items(&written, tags::CONTROL_POINT_SEQUENCE);
        assert_eq!(
            items(&cps[0], tags::BEAM_LIMITING_DEVICE_POSITION_SEQUENCE).len(),
            3
        );
        assert!(
            cps[1]
                .element(tags::BEAM_LIMITING_DEVICE_POSITION_SEQUENCE)
                .is_err()
        );
    }

    #[test]
    fn absent_attributes_are_inherited() {
        let b = beam_of(
            vec![
                jaw("ASYMX"),
                jaw("ASYMY"),
                mlc("MLCX", "3", "-10\\0\\10\\20"),
            ],
            vec![
                vec![
                    element(tags::CONTROL_POINT_INDEX, VR::IS, "0"),
                    angle(tags::CUMULATIVE_METERSET_WEIGHT, "0"),
                    angle(tags::NOMINAL_BEAM_ENERGY, "6"),
                    angle(tags::GANTRY_ANGLE, "10"),
                    element(tags::GANTRY_ROTATION_DIRECTION, VR::CS, "CW"),
                    angle(tags::BEAM_LIMITING_DEVICE_ANGLE, "5"),
                    angle(tags::PATIENT_SUPPORT_ANGLE, "0"),
                    angle(tags::TABLE_TOP_ECCENTRIC_ANGLE, "30"),
                    angle(tags::TABLE_TOP_PITCH_ANGLE, "1.5"),
                    angle(tags::TABLE_TOP_ROLL_ANGLE, "0.5"),
                    angle(tags::GANTRY_PITCH_ANGLE, "2"),
                    angle(tags::ISOCENTER_POSITION, "1\\2\\3"),
                    positions(vec![
                        at("ASYMX", "-50\\50"),
                        at("ASYMY", "-60\\60"),
                        at("MLCX", "-5\\-6\\-7\\5\\6\\7"),
                    ]),
                ],
                vec![
                    element(tags::CONTROL_POINT_INDEX, VR::IS, "1"),
                    angle(tags::GANTRY_ANGLE, "20"),
                    positions(vec![at("MLCX", "-1\\-2\\-3\\1\\2\\3")]),
                ],
                vec![
                    element(tags::CONTROL_POINT_INDEX, VR::IS, "2"),
                    angle(tags::CUMULATIVE_METERSET_WEIGHT, "1"),
                ],
            ],
        );
        assert_eq!(b.issues, []);
        assert_eq!(b.points.len(), 3);
        // Point 1: the jaws of point 0, its own MLC.
        assert_eq!(pos(&b, 1, AsymX), Some(vec![-50.0, 50.0]));
        assert_eq!(pos(&b, 1, AsymY), Some(vec![-60.0, 60.0]));
        assert_eq!(
            pos(&b, 1, MlcX),
            Some(vec![-1.0, -2.0, -3.0, 1.0, 2.0, 3.0])
        );
        assert_eq!(b.points[1].weight, Some(0.0));
        // Point 2: the gantry and MLC of point 1, the rest of point 0.
        let p2 = &b.points[2];
        assert_eq!((p2.gantry, p2.weight), (Some(20.0), Some(1.0)));
        assert_eq!(p2.devices, b.points[1].devices);
        assert_eq!(p2.gantry_direction, RotationDirection::Cw);
        assert_eq!(
            (p2.collimator, p2.couch, p2.eccentric, p2.energy),
            (Some(5.0), Some(0.0), Some(30.0), Some(6.0))
        );
        assert_eq!(
            (p2.table_pitch, p2.table_roll, p2.gantry_pitch),
            (Some(1.5), Some(0.5), Some(2.0))
        );
        assert_eq!(p2.isocenter, Some(Vec3::new(1.0, 2.0, 3.0)));
        // The summary keeps its rules.
        assert_eq!(
            (
                b.gantry_start,
                b.gantry_stop,
                b.collimator,
                b.control_points
            ),
            (Some(10.0), Some(20.0), Some(5.0), 3)
        );
    }

    #[test]
    fn vmat_mlc_only_points_keep_the_jaws() {
        let leaves = |k: usize| {
            let w = 1.0 + (k % 20) as f64;
            ds(&[-w, -w, w, w])
        };
        let mut points = vec![vec![
            angle(tags::GANTRY_ANGLE, "181"),
            element(tags::GANTRY_ROTATION_DIRECTION, VR::CS, "CW"),
            positions(vec![
                at("ASYMX", "-40\\40"),
                at("ASYMY", "-30\\30"),
                at("MLCX", &leaves(0)),
            ]),
        ]];
        for k in 1..178 {
            points.push(vec![
                angle(
                    tags::GANTRY_ANGLE,
                    &(181.0 + 2.0 * k as f64).rem_euclid(360.0).to_string(),
                ),
                positions(vec![at("MLCX", &leaves(k))]),
            ]);
        }
        let b = beam_of(
            vec![jaw("ASYMX"), jaw("ASYMY"), mlc("MLCX", "2", "-5\\0\\5")],
            points,
        );
        assert_eq!((b.points.len(), b.issues.len()), (178, 0));
        for (k, p) in b.points.iter().enumerate() {
            assert_eq!(pos(&b, k, AsymX), Some(vec![-40.0, 40.0]), "point {k}");
            assert_eq!(pos(&b, k, AsymY), Some(vec![-30.0, 30.0]), "point {k}");
            let w = 1.0 + (k % 20) as f64;
            assert_eq!(pos(&b, k, MlcX), Some(vec![-w, -w, w, w]), "point {k}");
            assert_eq!(p.gantry_direction, RotationDirection::Cw);
        }
    }

    #[test]
    fn bad_positions_are_unknown_not_inherited() {
        let open = ds(&[[-10.0; 40], [10.0; 40]].concat());
        let short = ds(&[&[-10.0; 40][..], &[10.0; 39]].concat());
        let b = beam_of(
            vec![
                jaw("ASYMX"),
                jaw("ASYMY"),
                mlc("MLCX", "40", &boundaries_40()),
            ],
            vec![
                vec![
                    angle(tags::GANTRY_ANGLE, "0"),
                    angle(tags::BEAM_LIMITING_DEVICE_ANGLE, "0"),
                    positions(vec![
                        at("ASYMX", "-40\\40"),
                        at("ASYMY", "-40\\40"),
                        at("MLCX", &open),
                    ]),
                ],
                // 79 values for 40 pairs; a collimator that is not a number.
                vec![
                    angle(tags::BEAM_LIMITING_DEVICE_ANGLE, "x"),
                    positions(vec![at("MLCX", &short)]),
                ],
                vec![angle(tags::CUMULATIVE_METERSET_WEIGHT, "0.5")],
                // Given again: readable again.
                vec![
                    angle(tags::BEAM_LIMITING_DEVICE_ANGLE, "15"),
                    positions(vec![at("MLCX", &open)]),
                ],
                // A value that is not finite.
                vec![positions(vec![at("ASYMX", "-40\\NaN")])],
                // Positions of an MLCY that is not declared.
                vec![positions(vec![at("MLCY", &open)])],
                // A value that is not a number; twice the same type.
                vec![positions(vec![
                    at("ASYMY", "1\\abc"),
                    at("MLCX", &open),
                    at("MLCX", &open),
                ])],
            ],
        );
        assert_eq!(pos(&b, 0, MlcX).map(|p| p.len()), Some(80));
        assert_eq!(pos(&b, 1, MlcX), None);
        assert_eq!(pos(&b, 2, MlcX), None, "never inherited over");
        assert_eq!(pos(&b, 3, MlcX).map(|p| p.len()), Some(80));
        // The jaws are untouched by a bad MLC.
        assert_eq!(pos(&b, 2, AsymX), Some(vec![-40.0, 40.0]));
        assert_eq!(pos(&b, 4, AsymX), None);
        assert_eq!(pos(&b, 5, AsymX), None, "never inherited over");
        assert_eq!(
            b.points[5].device(MlcY),
            Some(&DevicePositions {
                kind: MlcY,
                positions: None
            })
        );
        assert_eq!(b.points[6].device(MlcY), None, "at its point only");
        assert_eq!(pos(&b, 6, AsymY), None);
        assert_eq!(pos(&b, 6, MlcX), None, "two MLCX at one point");
        let collimators: Vec<Option<f64>> = b.points.iter().map(|p| p.collimator).collect();
        assert_eq!(
            collimators[..4],
            [Some(0.0), None, None, Some(15.0)],
            "an unreadable angle is not inherited over either"
        );
        assert_eq!(
            b.issues,
            [
                BeamIssue::Positions {
                    kind: MlcX,
                    point: 1
                },
                BeamIssue::Positions {
                    kind: AsymX,
                    point: 4
                },
                BeamIssue::Positions {
                    kind: MlcY,
                    point: 5
                },
                BeamIssue::Positions {
                    kind: AsymY,
                    point: 6
                },
                BeamIssue::Positions {
                    kind: MlcX,
                    point: 6
                },
            ]
        );
        // The summary keeps the first readable collimator.
        assert_eq!(b.collimator, Some(0.0));
    }

    #[test]
    fn undeclared_positions_stay_at_their_point() {
        let b = beam_of(
            vec![jaw("ASYMX"), jaw("ASYMY")],
            vec![
                vec![positions(vec![
                    at("ASYMX", "-40\\40"),
                    at("ASYMY", "-30\\30"),
                ])],
                // An MLCY the beam does not declare: unreadable at this point.
                vec![positions(vec![at("MLCY", "0\\0")])],
                vec![angle(tags::CUMULATIVE_METERSET_WEIGHT, "1")],
                vec![positions(vec![at("ASYMX", "-20\\20")])],
            ],
        );
        assert_eq!(
            b.points[1].device(MlcY),
            Some(&DevicePositions {
                kind: MlcY,
                positions: None
            })
        );
        assert_eq!(pos(&b, 1, AsymX), Some(vec![-40.0, 40.0]));
        // The next points keep the jaws and know nothing of it.
        assert_eq!(b.points[2].device(MlcY), None);
        assert_eq!(b.points[2].devices, b.points[0].devices);
        assert_eq!(b.points[3].device(MlcY), None);
        assert_eq!(pos(&b, 3, AsymX), Some(vec![-20.0, 20.0]));
        assert_eq!(pos(&b, 3, AsymY), Some(vec![-30.0, 30.0]));
        assert_eq!(
            b.issues,
            [BeamIssue::Positions {
                kind: MlcY,
                point: 1
            }]
        );
        // So the field is refused at that point only.
        assert_eq!(aperture(&b, 1), Err(ApertureRefusal::Unreadable(MlcY)));
        assert_eq!(aperture(&b, 2).unwrap().rect, [-40.0, 40.0, -30.0, 30.0]);
        assert_eq!(aperture(&b, 3).unwrap().rect, [-20.0, 20.0, -30.0, 30.0]);
    }

    /// Position values the points of `plan` keep, each stored list counted
    /// once however many points share it.
    fn stored_values(plan: &RtPlan) -> usize {
        let mut seen = HashSet::new();
        plan.beams
            .iter()
            .flat_map(|b| &b.points)
            .flat_map(|p| &p.devices)
            .filter_map(|d| d.positions.as_ref())
            .filter(|v| seen.insert(v.as_ptr()))
            .map(|v| v.len())
            .sum()
    }

    #[test]
    fn crafted_plans_stay_small() {
        // The review's file: 8 beams, each an MLC of 2048 pairs given at the
        // first of 1024 control points, which the other 1023 inherit.
        let pairs = 2048;
        let values = ds(&vec![0.0; 2 * pairs]);
        let boundaries = ds(&(0..=pairs).map(|k| k as f64).collect::<Vec<_>>());
        let beam = |n: usize| {
            let mut points = vec![item([positions(vec![at("MLCX", &values)])])];
            points.extend((1..1024).map(|_| InMemDicomObject::new_empty()));
            item([
                element(tags::BEAM_NUMBER, VR::IS, &n.to_string()),
                element(tags::RADIATION_TYPE, VR::CS, "PHOTON"),
                sequence(
                    tags::BEAM_LIMITING_DEVICE_SEQUENCE,
                    vec![mlc("MLCX", &pairs.to_string(), &boundaries)],
                ),
                sequence(tags::CONTROL_POINT_SEQUENCE, points),
            ])
        };
        let bytes = file((1..=8).map(beam).collect());
        assert!(bytes.len() < 300_000, "{} bytes", bytes.len());
        let plan = decode_rtplan(&bytes).unwrap();
        for b in &plan.beams {
            assert_eq!((b.points.len(), b.issues.len()), (1024, 0));
            for k in [0, 1, 1023] {
                assert_eq!(pos(b, k, MlcX).map(|p| p.len()), Some(4096), "point {k}");
            }
        }
        // One list per beam, shared by its points: what the file gives, not
        // 8 × 1024 copies of it (256 MiB).
        assert_eq!(stored_values(&plan), 8 * 4096);
        // A rotation direction of 65 000 characters at the first of 4000
        // points: no point keeps a copy of the text.
        let long = "C".repeat(65_000);
        let mut points = vec![vec![
            angle(tags::GANTRY_ANGLE, "0"),
            element(tags::GANTRY_ROTATION_DIRECTION, VR::CS, &long),
        ]];
        points.extend((1..4000).map(|_| Vec::new()));
        let b = beam_of(Vec::new(), points);
        assert_eq!(b.points.len(), 4000);
        assert!(
            b.points
                .iter()
                .all(|p| p.gantry_direction == RotationDirection::Other)
        );
        assert_eq!(std::mem::size_of::<RotationDirection>(), 1);
    }

    #[test]
    fn first_point_gives_every_declared_device() {
        let b = beam_of(
            vec![jaw("ASYMX"), jaw("ASYMY")],
            vec![
                vec![positions(vec![at("ASYMX", "-40\\40")])],
                vec![positions(vec![at("ASYMY", "-30\\30")])],
            ],
        );
        assert_eq!(pos(&b, 0, AsymY), None);
        assert_eq!(pos(&b, 1, AsymY), Some(vec![-30.0, 30.0]));
        assert_eq!(pos(&b, 1, AsymX), Some(vec![-40.0, 40.0]));
        assert_eq!(
            b.issues,
            [BeamIssue::Positions {
                kind: AsymY,
                point: 0
            }]
        );
    }

    #[test]
    fn boundaries_must_be_n_plus_1_monotonic() {
        let issues = |pairs: &str, boundaries: &str| {
            beam_of(
                vec![mlc("MLCX", pairs, boundaries)],
                vec![vec![angle(tags::GANTRY_ANGLE, "0")]],
            )
            .issues
        };
        let bad = [
            BeamIssue::Boundaries(MlcX),
            BeamIssue::Positions {
                kind: MlcX,
                point: 0,
            },
        ];
        // 40 boundaries for 40 pairs.
        let forty = ds(&(0..40)
            .map(|k| -100.0 + 5.0 * f64::from(k))
            .collect::<Vec<_>>());
        assert_eq!(issues("40", &forty), bad);
        // A repeated boundary, one that is not finite, no pair count.
        let mut repeated: Vec<f64> = (0..=40).map(|k| -100.0 + 5.0 * f64::from(k)).collect();
        repeated[10] = repeated[9];
        assert_eq!(issues("40", &ds(&repeated)), bad);
        let not_finite = boundaries_40().replacen("-100", "NaN", 1);
        assert_eq!(issues("40", &not_finite), bad);
        assert_eq!(issues("", &boundaries_40()), bad);
        assert_eq!(issues("0", "0"), bad);
        // Decreasing boundaries are accepted.
        let decreasing = ds(&(0..=40)
            .map(|k| 100.0 - 5.0 * f64::from(k))
            .collect::<Vec<_>>());
        let b = beam_of(
            vec![mlc("MLCX", "40", &decreasing)],
            vec![vec![positions(vec![at(
                "MLCX",
                &ds(&[[0.0; 40], [0.0; 40]].concat()),
            )])]],
        );
        assert_eq!(b.issues, []);
        assert!(b.devices[0].boundaries_valid());
    }

    #[test]
    fn unhandled_device_types_are_noted() {
        let b = beam_of(
            vec![
                jaw("ASYMY"),
                mlc("MLCY1", "28", "-140\\140"),
                mlc("MLCY2", "29", "-145\\145"),
            ],
            vec![vec![positions(vec![
                at("ASYMY", "-140\\140"),
                at("MLCY1", "0\\0"),
                at("MLCY2", "0\\0"),
            ])]],
        );
        assert_eq!(
            b.issues,
            [
                BeamIssue::UnknownDevice("MLCY1".into()),
                BeamIssue::UnknownDevice("MLCY2".into())
            ]
        );
        assert_eq!(
            b.devices,
            [LimitingDevice {
                kind: AsymY,
                pairs: 1,
                boundaries: Vec::new(),
                source_distance: None
            }]
        );
        assert_eq!(
            b.points[0].devices,
            [DevicePositions {
                kind: AsymY,
                positions: Some(vec![-140.0, 140.0].into())
            }]
        );
        // Any other type, declared or only given at a control point.
        let b = beam_of(
            vec![jaw("XYZ")],
            vec![vec![positions(vec![at("XYZ", "0\\0"), at("ABC", "0\\0")])]],
        );
        assert_eq!(
            b.issues,
            [
                BeamIssue::UnknownDevice("XYZ".into()),
                BeamIssue::UnknownDevice("ABC".into())
            ]
        );
        assert!(b.devices.is_empty() && b.points[0].devices.is_empty());
    }

    #[test]
    fn ion_beams_resolve_devices_and_points() {
        let mut beam = InMemDicomObject::from_element_iter([
            element(tags::BEAM_NUMBER, VR::IS, "1"),
            element(tags::RADIATION_TYPE, VR::CS, "PROTON"),
            sequence(
                tags::ION_CONTROL_POINT_SEQUENCE,
                vec![
                    item([
                        angle(tags::GANTRY_ANGLE, "90"),
                        positions(vec![at("ASYMX", "-50\\50")]),
                    ]),
                    item([angle(tags::NOMINAL_BEAM_ENERGY, "140")]),
                ],
            ),
        ]);
        beam.put(sequence(
            tags::ION_BEAM_LIMITING_DEVICE_SEQUENCE,
            vec![item([
                element(tags::RT_BEAM_LIMITING_DEVICE_TYPE, VR::CS, "ASYMX"),
                element(tags::NUMBER_OF_LEAF_JAW_PAIRS, VR::IS, "1"),
                angle(tags::ISOCENTER_TO_BEAM_LIMITING_DEVICE_DISTANCE, "300"),
            ])],
        ));
        let mut obj = InMemDicomObject::from_element_iter([
            element(tags::SOP_CLASS_UID, VR::UI, RTPLAN_SOP_CLASS),
            element(tags::SOP_INSTANCE_UID, VR::UI, "1.2.3"),
        ]);
        obj.put(sequence(tags::ION_BEAM_SEQUENCE, vec![beam]));
        let mut bytes = Vec::new();
        obj.with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
            .unwrap()
            .write_all(&mut bytes)
            .unwrap();
        let b = decode_rtplan(&bytes).unwrap().beams.remove(0);
        assert!(b.ion);
        assert_eq!(
            (
                b.devices.len(),
                b.devices[0].kind,
                b.devices[0].source_distance
            ),
            (1, AsymX, None)
        );
        assert_eq!(pos(&b, 1, AsymX), Some(vec![-50.0, 50.0]));
        assert_eq!(
            (b.points[1].gantry, b.points[1].energy),
            (Some(90.0), Some(140.0))
        );
    }

    #[test]
    fn inherited_positions_are_shared() {
        // 4096 values given at the first point, which 1099 points inherit:
        // more than the budget would hold copies of (1024), one list kept.
        let pairs = 2048;
        let boundaries = ds(&(0..=pairs).map(f64::from).collect::<Vec<_>>());
        let values = ds(&vec![0.0; 2 * pairs as usize]);
        let mut points = vec![vec![positions(vec![at("MLCX", &values)])]];
        points.extend((1..1100).map(|_| vec![angle(tags::CUMULATIVE_METERSET_WEIGHT, "0")]));
        let b = beam_of(vec![mlc("MLCX", &pairs.to_string(), &boundaries)], points);
        assert_eq!(b.issues, []);
        let list = |k: usize| b.points[k].device(MlcX).unwrap().positions.clone().unwrap();
        assert_eq!(list(0).len(), 4096);
        assert!((1..1100).all(|k| Arc::ptr_eq(&list(k), &list(0))));
        assert_eq!(MAX_POSITION_VALUES / 4096, 1024);
    }

    #[test]
    fn position_lists_share_the_plan_budget() {
        // Jaws and an MLC of two pairs; `budget` values left for the plan.
        let beam = |points: Vec<Vec<Element>>| {
            item([
                sequence(
                    tags::BEAM_LIMITING_DEVICE_SEQUENCE,
                    vec![jaw("ASYMX"), jaw("ASYMY"), mlc("MLCX", "2", "-5\\0\\5")],
                ),
                sequence(
                    tags::CONTROL_POINT_SEQUENCE,
                    points.into_iter().map(item).collect(),
                ),
            ])
        };
        let read_beam = |obj: &InMemDicomObject, budget: &mut usize| {
            read(obj, items(obj, tags::CONTROL_POINT_SEQUENCE), false, budget).1
        };
        let at_point = |points: &[ControlPoint], k: usize, kind| {
            points[k]
                .device(kind)
                .and_then(|d| d.positions.as_deref().map(<[f64]>::to_vec))
        };
        let mut budget = 10;
        // 8 values at the first point; 4 more do not fit at the second, and
        // the third inherits nothing over them.
        let first = beam(vec![
            vec![positions(vec![
                at("ASYMX", "-5\\5"),
                at("ASYMY", "-5\\5"),
                at("MLCX", "-1\\-1\\1\\1"),
            ])],
            vec![positions(vec![at("MLCX", "-2\\-2\\2\\2")])],
            Vec::new(),
        ]);
        let points = read_beam(&first, &mut budget);
        assert_eq!(budget, 2);
        assert_eq!(at_point(&points, 0, MlcX), Some(vec![-1.0, -1.0, 1.0, 1.0]));
        assert_eq!(at_point(&points, 1, MlcX), None);
        assert_eq!(at_point(&points, 2, MlcX), None);
        assert_eq!(at_point(&points, 2, AsymY), Some(vec![-5.0, 5.0]));
        // The next beam of the plan has what is left: one pair of jaws.
        let second = beam(vec![vec![positions(vec![
            at("ASYMX", "-5\\5"),
            at("ASYMY", "-5\\5"),
            at("MLCX", "-1\\-1\\1\\1"),
        ])]]);
        let (_, points, issues) = read(
            &second,
            items(&second, tags::CONTROL_POINT_SEQUENCE),
            false,
            &mut budget,
        );
        assert_eq!(budget, 0);
        assert_eq!(at_point(&points, 0, AsymX), Some(vec![-5.0, 5.0]));
        assert_eq!(at_point(&points, 0, AsymY), None);
        assert_eq!(at_point(&points, 0, MlcX), None);
        assert_eq!(
            issues,
            [
                BeamIssue::Positions {
                    kind: AsymY,
                    point: 0
                },
                BeamIssue::Positions {
                    kind: MlcX,
                    point: 0
                }
            ]
        );
    }
}
