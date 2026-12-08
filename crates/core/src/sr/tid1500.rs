//! TID 1500 Measurement Report: one measurement group per annotation, and
//! the way back.
//!
//! - Closed regions (rectangle, ellipse, polygon, freehand) and probes are
//!   TID 1410 groups: an `Image Region` at the group level, then the NUMs.
//! - Open shapes (length, arrow, polyline, angle, Cobb angle) are TID 1501
//!   groups: their coordinates are `INFERRED FROM` children (concept
//!   « Source ») of their NUM, two POLYLINEs for a Cobb angle.
//! - A region is either 2D on a referenced image (`SCOORD` › `SELECTED FROM
//!   IMAGE`) or in patient space (`SCOORD3D` in a frame of reference), the
//!   latter for measurements drawn on an MPR plane, whose plane is described
//!   by a private `MPRPLANE` TEXT (JSON).
//! - PET and dose statistics are NUMs of their quantity, each with its
//!   Derivation and the image it was measured on (TID 300).

use serde::Deserialize;

use super::codes;
use super::{ContentItem, ContentValue, ImageRef, Relationship};
use crate::annotation::{AnnotationKind, Measurement};
use crate::fusion::VolumeStats;
use crate::geometry::Vec3;
use crate::rtdose::DoseType;
use crate::seg::Code;
use crate::uid::{MAX_UID_LEN, generate_uid};

/// Prefix of the tracking identifier of annotations written by OxideViewer,
/// followed by the annotation kind (as cornerstone tools do).
const TRACKING_PREFIX: &str = "oxideviewer:";

/// Who wrote a report: a person if a name is known (written in DICOM form,
/// `Family^Given`, see `crate::person`), else this software.
pub fn observer_context(person: Option<&str>) -> Vec<ContentItem> {
    let ctx = Relationship::HasObsContext;
    match person.and_then(crate::person::dicom_person_name) {
        Some(name) => vec![
            ContentItem::new(
                ctx,
                codes::observer_type(),
                ContentValue::Code(codes::person()),
            ),
            ContentItem::new(
                ctx,
                codes::person_observer_name(),
                ContentValue::PersonName(name),
            ),
        ],
        None => vec![
            ContentItem::new(
                ctx,
                codes::observer_type(),
                ContentValue::Code(codes::device()),
            ),
            ContentItem::new(
                ctx,
                codes::device_observer_uid(),
                ContentValue::UidRef(generate_uid()),
            ),
            ContentItem::new(
                ctx,
                codes::device_observer_name(),
                ContentValue::Text("OxideViewer".into()),
            ),
        ],
    }
}

/// Root of a Measurement Report holding `groups`, with an image library
/// listing `images`.
pub fn measurement_report(
    person: Option<&str>,
    images: &[ImageRef],
    groups: Vec<ContentItem>,
) -> ContentItem {
    report(
        person,
        images,
        ContentItem::container(
            Relationship::Contains,
            codes::imaging_measurements(),
            groups,
        ),
    )
}

/// Root of a Measurement Report without measurement: its Qualitative
/// Evaluations hold `evaluations` (TID 1500 needs measurements or
/// evaluations; an empty Imaging Measurements container would not do).
pub fn qualitative_report(person: Option<&str>, evaluations: Vec<ContentItem>) -> ContentItem {
    report(
        person,
        &[],
        ContentItem::container(
            Relationship::Contains,
            codes::qualitative_evaluations(),
            evaluations,
        ),
    )
}

/// Evaluations of a report (under Qualitative Evaluations).
pub fn qualitative_evaluations(root: &ContentItem) -> &[ContentItem] {
    root.child(&codes::qualitative_evaluations())
        .map_or(&[], |e| e.children.as_slice())
}

/// Measurement Report root: header items, image library of `images`, then
/// `content` (Imaging Measurements or Qualitative Evaluations).
fn report(person: Option<&str>, images: &[ImageRef], content: ContentItem) -> ContentItem {
    let mut library: Vec<ImageRef> = Vec::new();
    for image in images {
        if !library.contains(image) {
            library.push(image.clone());
        }
    }
    let library_items = library.into_iter().map(image_item).collect();
    let mut children = vec![ContentItem::new(
        Relationship::HasConceptMod,
        codes::language(),
        ContentValue::Code(codes::french()),
    )];
    children.extend(observer_context(person));
    children.push(ContentItem::new(
        Relationship::HasConceptMod,
        codes::procedure_reported(),
        ContentValue::Code(codes::imaging_procedure()),
    ));
    children.push(ContentItem::container(
        Relationship::Contains,
        codes::image_library(),
        vec![ContentItem::container(
            Relationship::Contains,
            codes::image_library_group(),
            library_items,
        )],
    ));
    children.push(content);
    ContentItem::container(
        Relationship::Contains,
        codes::measurement_report(),
        children,
    )
}

/// Unnamed IMAGE item of the image library.
fn image_item(r: ImageRef) -> ContentItem {
    ContentItem {
        relationship: Relationship::Contains,
        concept: None,
        value: ContentValue::Image(r),
        continuous: false,
        children: Vec::new(),
    }
}

/// Measurement groups of a report (under Imaging Measurements).
pub fn measurement_groups(root: &ContentItem) -> Vec<&ContentItem> {
    root.child(&codes::imaging_measurements())
        .map(|m| m.children_named(codes::measurement_group()).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

/// Where a measurement was drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum RegionRef {
    /// On a stored image: 2D `SCOORD` on it (frames empty for a
    /// single-frame image).
    Image(ImageRef),
    /// In patient space (`SCOORD3D`): a measurement drawn on an MPR plane,
    /// whose reconstructed images are not on the PACS, or read from another
    /// software.
    Patient {
        frame_of_reference_uid: String,
        /// The MPR plane it was drawn on (`MPRPLANE`); `None` when read from
        /// a report that does not say it.
        plane: Option<MprPlaneRef>,
    },
}

pub use crate::annotation::MprPlaneRef;

/// Points of a measurement, in the space of its region.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordPoints {
    /// Continuous image coordinates `(column, row)` (pixel `(c, r)` covers
    /// `[c, c+1) × [r, r+1)`, as in DICOM graphic data).
    Image(Vec<(f64, f64)>),
    /// Patient space, LPS mm.
    Patient(Vec<Vec3>),
}

impl RecordPoints {
    pub fn len(&self) -> usize {
        match self {
            RecordPoints::Image(p) => p.len(),
            RecordPoints::Patient(p) => p.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Functional quantity measured over a region on a fused PET or dose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionalQuantity {
    /// Body-weight SUV (`core::pet`).
    Suvbw,
    /// Activity concentration in Bq/ml (a PET without a usable SUV).
    Activity,
    /// Absorbed dose in Gy.
    Dose,
    /// A dose error map (Dose Type ERROR): not an absorbed dose and PS3.16
    /// has no concept for it, so never written.
    DoseError,
}

impl FunctionalQuantity {
    /// Concept name (CID 7180) and UCUM unit; `None` if never written.
    pub fn concept_and_unit(self) -> Option<(Code, Code)> {
        Some(match self {
            FunctionalQuantity::Suvbw => (codes::suvbw(), suv_unit()),
            FunctionalQuantity::Activity => (codes::nm_tomographic_activity(), bq_per_ml()),
            FunctionalQuantity::Dose => (codes::absorbed_dose(), gray()),
            FunctionalQuantity::DoseError => return None,
        })
    }

    /// Whether statistics of this quantity are written in a report.
    pub fn is_written(self) -> bool {
        self.concept_and_unit().is_some()
    }
}

/// Statistics of a functional quantity over a region, and the instance
/// (with its frame for a multi-frame RT Dose) they were measured on.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionalStats {
    pub quantity: FunctionalQuantity,
    pub stats: VolumeStats,
    pub source: ImageRef,
}

/// Everything a measurement group says about one annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationRecord {
    pub kind: AnnotationKind,
    pub label: String,
    /// Where it was drawn; `points` must be in the same space.
    pub region: RegionRef,
    pub points: RecordPoints,
    /// Measured values; `None` when not available.
    pub measurement: Option<Measurement>,
    /// Lengths are in mm (calibrated image).
    pub calibrated: bool,
    /// Modality of the measured image (`CT`, `MR`, `PT`, `RTDOSE`…).
    pub modality: String,
    /// What the image says of the unit of its values: Rescale Type
    /// (0028,1054), Units (0054,1001) for a PET, Dose Units (3004,0002) for
    /// an RT Dose; see [`unit_of`].
    pub value_units: Option<String>,
    /// Dose Type (3004,0004) of an RT Dose: an `ERROR` map is a signed
    /// difference, not an absorbed dose, so its values are written under no
    /// quantity (see [`AnnotationRecord::values_are_dose_error`]).
    pub dose_type: Option<DoseType>,
    /// PET and dose statistics of the region (written in this order).
    pub functional: Vec<FunctionalStats>,
    /// Tracking UID kept from an earlier report; one is created if absent.
    pub tracking_uid: Option<String>,
}

impl AnnotationRecord {
    /// Whether its values are those of a dose error map (an RT Dose of Dose
    /// Type `ERROR`): no quantity of PS3.16 describes them, so neither a
    /// probe value nor native statistics are written (the region and its
    /// area are), as [`FunctionalQuantity::DoseError`].
    pub fn values_are_dose_error(&self) -> bool {
        self.modality.trim() == "RTDOSE" && self.dose_type.as_ref().is_some_and(DoseType::is_error)
    }

    /// Image of a 2D region.
    pub fn image(&self) -> Option<&ImageRef> {
        match &self.region {
            RegionRef::Image(image) => Some(image),
            RegionRef::Patient { .. } => None,
        }
    }

    /// Every image the group refers to (for the image library): that of
    /// the region, then the sources of the functional statistics written.
    pub fn images(&self) -> Vec<ImageRef> {
        let mut out: Vec<ImageRef> = self.image().cloned().into_iter().collect();
        for f in self.functional.iter().filter(|f| f.quantity.is_written()) {
            if !out.contains(&f.source) {
                out.push(f.source.clone());
            }
        }
        out
    }
}

/// Why an annotation could not be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupError {
    /// Wrong number of points for the kind, or a non-finite point.
    PointsDoNotFit,
    /// Image points for a patient region, or the reverse.
    RegionMismatch,
    /// A patient region without a frame of reference.
    NoFrameOfReference,
    /// A rectangle or an ellipse in patient space needs the axes of its plane.
    NoPlane,
    /// An open shape in patient space needs its measured value (its
    /// coordinates go under the NUM).
    NoMeasurement,
}

impl std::fmt::Display for GroupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            GroupError::PointsDoNotFit => "the points do not fit the measurement kind",
            GroupError::RegionMismatch => "the points are not in the space of the region",
            GroupError::NoFrameOfReference => "the series has no patient frame of reference",
            GroupError::NoPlane => "a rectangle or an ellipse in patient space needs its plane",
            GroupError::NoMeasurement => "an open shape in patient space needs its measured value",
        })
    }
}

impl std::error::Error for GroupError {}

/// An annotation read back from a report.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportedAnnotation {
    pub kind: AnnotationKind,
    pub label: String,
    pub region: RegionRef,
    /// In the space of `region`; a closed region without its closing point.
    pub points: RecordPoints,
    pub tracking_uid: Option<String>,
}

impl ReportedAnnotation {
    /// Image of a 2D region.
    pub fn image(&self) -> Option<&ImageRef> {
        match &self.region {
            RegionRef::Image(image) => Some(image),
            RegionRef::Patient { .. } => None,
        }
    }
}

/// Why a measurement group was not read as an annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// No coordinates (a volume, a qualitative finding, a segment…).
    NoRegion,
    /// `SCOORD3D` without a frame of reference.
    NoFrameOfReference,
    /// Neither the tracking identifier nor the shape gives a known kind.
    UnknownKind,
    /// Points that do not fit the kind, or non-finite.
    Malformed,
}

/// A group of the report that gave no annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkippedGroup {
    /// Index among the measurement groups.
    pub index: usize,
    pub reason: SkipReason,
}

/// What a report holds as annotations.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReportReading {
    pub annotations: Vec<ReportedAnnotation>,
    pub skipped: Vec<SkippedGroup>,
}

// ---------------------------------------------------------------------------
// Units and quantities
// ---------------------------------------------------------------------------

fn hounsfield() -> Code {
    codes::ucum("[hnsf'U]", "Hounsfield unit")
}
fn no_units() -> Code {
    codes::ucum("1", "no units")
}
fn suv_unit() -> Code {
    codes::ucum("g/ml{SUVbw}", "Standardized Uptake Value body weight")
}
fn bq_per_ml() -> Code {
    codes::ucum("Bq/ml", "Becquerels/milliliter")
}
fn gray() -> Code {
    codes::ucum("Gy", "Gray")
}
fn millimetre() -> Code {
    codes::ucum("mm", "millimeter")
}
fn square_millimetre() -> Code {
    codes::ucum("mm2", "square millimeter")
}
fn degree() -> Code {
    codes::ucum("deg", "degree")
}

/// Units of modality values: Hounsfield units for CT, none otherwise.
pub fn value_unit(modality_unit: &str) -> Code {
    if modality_unit == "HU" {
        hounsfield()
    } else {
        no_units()
    }
}

/// Quantity (CID 7180) and unit of the values of an image of `modality`,
/// `value_units` as in [`AnnotationRecord::value_units`]; `None` when
/// PS3.16 has no quantity for them (or the unit is not known).
pub fn modality_quantity(modality: &str, value_units: Option<&str>) -> Option<(Code, Code)> {
    let units = value_units.map(|u| u.trim().to_ascii_uppercase());
    match (modality.trim(), units.as_deref()) {
        ("CT", _) => Some((codes::attenuation_coefficient(), hounsfield())),
        ("MR", _) => Some((codes::mr_signal_intensity(), no_units())),
        ("PT", Some("BQML")) => FunctionalQuantity::Activity.concept_and_unit(),
        ("PT", Some("GML")) => FunctionalQuantity::Suvbw.concept_and_unit(),
        // Dose Units is type 1; the viewer's values are in Gy (Dose Grid Scaling).
        ("RTDOSE", None | Some("GY")) => FunctionalQuantity::Dose.concept_and_unit(),
        _ => None,
    }
}

/// UCUM unit of values: those of a functional `quantity` if given, else
/// those of the modality values of the image (Hounsfield units for CT,
/// Bq/ml or SUV for a PET by its Units, Gy for an RT Dose, no units
/// otherwise, an MR included).
pub fn unit_of(
    modality: &str,
    value_units: Option<&str>,
    quantity: Option<FunctionalQuantity>,
) -> Code {
    quantity
        .and_then(FunctionalQuantity::concept_and_unit)
        .or_else(|| modality_quantity(modality, value_units))
        .map_or_else(no_units, |(_, unit)| unit)
}

// ---------------------------------------------------------------------------
// MPRPLANE
// ---------------------------------------------------------------------------

/// JSON of `MPRPLANE` as read.
#[derive(Deserialize)]
struct PlaneJson {
    v: u32,
    base: String,
    plane: String,
    normal: [f64; 3],
    right: [f64; 3],
    down: [f64; 3],
}

/// Version of the `MPRPLANE` JSON this code writes and reads.
const MPR_PLANE_VERSION: u32 = 1;

/// A JSON number at 9 decimals, without trailing zeros (`0`, `-1`,
/// `0.707106781`).
fn json_number(v: f64) -> String {
    let fixed = format!("{v:.9}");
    let trimmed = fixed.trim_end_matches('0').trim_end_matches('.');
    match trimmed {
        "-0" | "" => "0".to_owned(),
        t => t.to_owned(),
    }
}

fn json_vector(v: Vec3) -> String {
    format!(
        "[{},{},{}]",
        json_number(v.x),
        json_number(v.y),
        json_number(v.z)
    )
}

fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
}

impl MprPlaneRef {
    /// Compact JSON of the `MPRPLANE` item, vectors at 9 decimals:
    /// `{"v":1,"base":…,"plane":…,"normal":[…],"right":[…],"down":[…]}`.
    pub fn to_json(&self) -> String {
        format!(
            r#"{{"v":{MPR_PLANE_VERSION},"base":{},"plane":{},"normal":{},"right":{},"down":{}}}"#,
            json_string(&self.base_series_uid),
            json_string(&self.plane_name),
            json_vector(self.normal),
            json_vector(self.right),
            json_vector(self.down),
        )
    }

    /// Plane of an `MPRPLANE` item; `None` if invalid (a vector not finite
    /// or null) or of an unknown version.
    pub fn from_json(text: &str) -> Option<MprPlaneRef> {
        let json: PlaneJson = serde_json::from_str(text).ok()?;
        if json.v != MPR_PLANE_VERSION {
            return None;
        }
        let vector = |[x, y, z]: [f64; 3]| {
            let v = Vec3::new(x, y, z);
            (v.norm().is_finite() && v.norm() > 0.0).then_some(v)
        };
        Some(MprPlaneRef {
            base_series_uid: json.base,
            plane_name: json.plane,
            normal: vector(json.normal)?,
            right: vector(json.right)?,
            down: vector(json.down)?,
        })
    }
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

fn kind_name(kind: AnnotationKind) -> &'static str {
    match kind {
        AnnotationKind::Length => "Length",
        AnnotationKind::Angle => "Angle",
        AnnotationKind::EllipseRoi => "EllipseRoi",
        AnnotationKind::RectangleRoi => "RectangleRoi",
        AnnotationKind::Probe => "Probe",
        AnnotationKind::Arrow => "Arrow",
        AnnotationKind::CobbAngle => "CobbAngle",
        AnnotationKind::PolygonRoi => "PolygonRoi",
        AnnotationKind::FreehandRoi => "FreehandRoi",
        AnnotationKind::Polyline => "Polyline",
    }
}

/// Kind from a tool name (ours, or cornerstone's for OHIF reports;
/// `PlanarFreehandROI` depends on the shape, see `group_kind`).
fn kind_from_name(name: &str) -> Option<AnnotationKind> {
    Some(match name {
        "Length" => AnnotationKind::Length,
        "Angle" => AnnotationKind::Angle,
        "EllipseRoi" | "EllipticalRoi" | "EllipticalROI" => AnnotationKind::EllipseRoi,
        "RectangleRoi" | "RectangleROI" => AnnotationKind::RectangleRoi,
        "Probe" => AnnotationKind::Probe,
        "Arrow" | "ArrowAnnotate" => AnnotationKind::Arrow,
        "CobbAngle" => AnnotationKind::CobbAngle,
        "PolygonRoi" => AnnotationKind::PolygonRoi,
        "FreehandRoi" => AnnotationKind::FreehandRoi,
        "Polyline" => AnnotationKind::Polyline,
        _ => return None,
    })
}

/// Distance under which the last point of a closed outline is its first.
const CLOSING_TOLERANCE: f64 = 1e-4;

/// A 2D (image) or 3D (patient) point, for the shapes common to both.
trait Point: Copy + PartialEq + std::fmt::Debug {
    fn finite(self) -> bool;
    fn plus(self, o: Self) -> Self;
    fn minus(self, o: Self) -> Self;
    fn times(self, k: f64) -> Self;
    fn length(self) -> f64;
    /// Whether the closed ring `vertices` is a rectangle along the image
    /// axes (never for patient points: their plane is not known).
    fn is_axis_rectangle(vertices: &[Self]) -> bool;
    /// Two opposite corners of the box of an ELLIPSE's axes.
    fn ellipse_box(axes: [Self; 4]) -> [Self; 2];
    /// Two opposite corners of the box of a CIRCLE (centre, point on it);
    /// 2D only.
    fn circle_box(centre: Self, on: Self) -> Option<[Self; 2]>;
}

impl Point for (f64, f64) {
    fn finite(self) -> bool {
        self.0.is_finite() && self.1.is_finite()
    }
    fn plus(self, o: Self) -> Self {
        (self.0 + o.0, self.1 + o.1)
    }
    fn minus(self, o: Self) -> Self {
        (self.0 - o.0, self.1 - o.1)
    }
    fn times(self, k: f64) -> Self {
        (self.0 * k, self.1 * k)
    }
    fn length(self) -> f64 {
        self.0.hypot(self.1)
    }
    fn is_axis_rectangle(vertices: &[Self]) -> bool {
        let flat = |v: f64| v.abs() <= CLOSING_TOLERANCE;
        vertices.len() == 4
            && (0..4).all(|i| {
                let (a, b, c) = (vertices[i], vertices[(i + 1) % 4], vertices[(i + 2) % 4]);
                let (e, f) = (b.minus(a), c.minus(b));
                // Each side along one axis, the next along the other.
                e.length() > CLOSING_TOLERANCE
                    && ((flat(e.0) && flat(f.1)) || (flat(e.1) && flat(f.0)))
            })
    }
    fn ellipse_box(axes: [Self; 4]) -> [Self; 2] {
        let [m0, m1, n0, n1] = axes;
        let (a, b) = (m1.minus(m0).times(0.5), n1.minus(n0).times(0.5));
        let tolerance = CLOSING_TOLERANCE * a.length().max(b.length()).max(1.0);
        let aligned = (a.1.abs() <= tolerance && b.0.abs() <= tolerance)
            || (a.0.abs() <= tolerance && b.1.abs() <= tolerance);
        if aligned {
            // Corners in the order they were drawn.
            let c = m0.plus(m1).times(0.5);
            [c.minus(a).minus(b), c.plus(a).plus(b)]
        } else {
            // A rotated ellipse: the box of its axes.
            let xs = axes.map(|p| p.0);
            let ys = axes.map(|p| p.1);
            let lo = (
                xs.into_iter().fold(f64::INFINITY, f64::min),
                ys.into_iter().fold(f64::INFINITY, f64::min),
            );
            let hi = (
                xs.into_iter().fold(f64::NEG_INFINITY, f64::max),
                ys.into_iter().fold(f64::NEG_INFINITY, f64::max),
            );
            [lo, hi]
        }
    }
    fn circle_box(centre: Self, on: Self) -> Option<[Self; 2]> {
        let r = on.minus(centre).length();
        (r > 0.0).then(|| [centre.minus((r, r)), centre.plus((r, r))])
    }
}

impl Point for Vec3 {
    fn finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
    fn plus(self, o: Self) -> Self {
        self + o
    }
    fn minus(self, o: Self) -> Self {
        self - o
    }
    fn times(self, k: f64) -> Self {
        self.scale(k)
    }
    fn length(self) -> f64 {
        self.norm()
    }
    fn is_axis_rectangle(_: &[Self]) -> bool {
        false
    }
    fn ellipse_box(axes: [Self; 4]) -> [Self; 2] {
        let [m0, m1, n0, n1] = axes;
        let c = m0.plus(m1).times(0.5);
        let (a, b) = (m1.minus(m0).times(0.5), n1.minus(n0).times(0.5));
        [c - a - b, c + a + b]
    }
    fn circle_box(_: Self, _: Self) -> Option<[Self; 2]> {
        None
    }
}

fn same<P: Point>(a: P, b: P) -> bool {
    a.minus(b).length() <= CLOSING_TOLERANCE
}

/// Vertices of a closed outline: without its closing point(s).
fn ring<P: Point>(points: &[P]) -> Vec<P> {
    let mut ring = points.to_vec();
    while ring.len() > 1 && same(ring[0], ring[ring.len() - 1]) {
        ring.pop();
    }
    ring
}

/// The outline closed: its first vertex repeated at the end.
fn closed<P: Point>(points: &[P]) -> Vec<P> {
    let mut out = ring(points);
    if let Some(&first) = out.first() {
        out.push(first);
    }
    out
}

/// Whether a POLYLINE is closed (last point on the first).
fn is_closed<P: Point>(points: &[P]) -> bool {
    points.len() >= 4 && same(points[0], points[points.len() - 1])
}

/// Graphic type and points of each coordinate item.
type Sets<P> = Vec<(&'static str, Vec<P>)>;

/// Coordinates of an open shape (TID 1501, under its NUM); `None` for
/// another kind or points that do not fit it.
fn open_sets<P: Point>(kind: AnnotationKind, points: &[P]) -> Option<Sets<P>> {
    match (kind, points.len()) {
        (AnnotationKind::Length | AnnotationKind::Arrow, 2) | (AnnotationKind::Angle, 3) => {
            Some(vec![("POLYLINE", points.to_vec())])
        }
        (AnnotationKind::Polyline, n) if n >= 2 => Some(vec![("POLYLINE", points.to_vec())]),
        (AnnotationKind::CobbAngle, 4) => Some(vec![
            ("POLYLINE", points[..2].to_vec()),
            ("POLYLINE", points[2..].to_vec()),
        ]),
        _ => None,
    }
}

/// Image region (TID 1410) of an annotation in image points: closed
/// regions and probes, and open shapes without a NUM to hold them (an
/// uncalibrated length), as one POLYLINE.
fn image_region(
    kind: AnnotationKind,
    points: &[(f64, f64)],
) -> Option<(&'static str, Vec<(f64, f64)>)> {
    Some(match (kind, points) {
        (AnnotationKind::Probe, [p]) => ("POINT", vec![*p]),
        (AnnotationKind::RectangleRoi, [a, b]) => {
            ("POLYLINE", vec![*a, (b.0, a.1), *b, (a.0, b.1), *a])
        }
        (AnnotationKind::EllipseRoi, [a, b]) => {
            let c = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let horizontal = [(a.0, c.1), (b.0, c.1)];
            let vertical = [(c.0, a.1), (c.0, b.1)];
            // Major axis first.
            let (major, minor) = if (b.0 - a.0).abs() >= (b.1 - a.1).abs() {
                (horizontal, vertical)
            } else {
                (vertical, horizontal)
            };
            ("ELLIPSE", [major, minor].concat())
        }
        (AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi, _)
            if ring(points).len() >= 3 =>
        {
            ("POLYLINE", closed(points))
        }
        _ => {
            let sets = open_sets(kind, points)?;
            ("POLYLINE", sets.into_iter().flat_map(|(_, p)| p).collect())
        }
    })
}

/// Unit axes of a plane in patient space.
fn plane_axes(plane: Option<&MprPlaneRef>) -> Result<(Vec3, Vec3), GroupError> {
    let plane = plane.ok_or(GroupError::NoPlane)?;
    let (r, d) = (plane.right.normalized(), plane.down.normalized());
    if r.finite() && d.finite() && r.norm() > 0.0 && d.norm() > 0.0 {
        Ok((r, d))
    } else {
        Err(GroupError::NoPlane)
    }
}

/// Image region (TID 1410) of an annotation in patient space: closed
/// regions (POLYGON closed, ELLIPSE) and probes.
fn patient_region(
    kind: AnnotationKind,
    points: &[Vec3],
    plane: Option<&MprPlaneRef>,
) -> Result<(&'static str, Vec<Vec3>), GroupError> {
    Ok(match (kind, points) {
        (AnnotationKind::Probe, [p]) => ("POINT", vec![*p]),
        (AnnotationKind::RectangleRoi, [a, b]) => {
            let (right, down) = plane_axes(plane)?;
            let d = *b - *a;
            let (across, along) = (right.scale(d.dot(right)), down.scale(d.dot(down)));
            ("POLYGON", vec![*a, *a + across, *b, *a + along, *a])
        }
        (AnnotationKind::EllipseRoi, [a, b]) => {
            let (right, down) = plane_axes(plane)?;
            let (c, d) = ((*a + *b).scale(0.5), *b - *a);
            let (hr, hd) = (
                right.scale(d.dot(right) / 2.0),
                down.scale(d.dot(down) / 2.0),
            );
            let horizontal = [c - hr, c + hr];
            let vertical = [c - hd, c + hd];
            let (major, minor) = if hr.norm() >= hd.norm() {
                (horizontal, vertical)
            } else {
                (vertical, horizontal)
            };
            ("ELLIPSE", [major, minor].concat())
        }
        (AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi, _)
            if ring(points).len() >= 3 =>
        {
            ("POLYGON", closed(points))
        }
        _ => return Err(GroupError::PointsDoNotFit),
    })
}

/// A NUM item, if its value can be written (DS cannot hold NaN).
fn num(concept: Code, value: f64, unit: Code) -> Option<ContentItem> {
    value.is_finite().then(|| {
        ContentItem::new(
            Relationship::Contains,
            concept,
            ContentValue::Num(value, unit),
        )
    })
}

/// The NUM of an open shape (its coordinates go below it); `None` without
/// a value to write.
fn open_num(record: &AnnotationRecord) -> Option<ContentItem> {
    match (record.kind, record.measurement.as_ref()?) {
        (
            AnnotationKind::Length | AnnotationKind::Arrow | AnnotationKind::Polyline,
            Measurement::Length(l),
        ) if record.calibrated => num(codes::length(), *l, millimetre()),
        (AnnotationKind::Angle, Measurement::Angle(a)) => num(codes::angle(), *a, degree()),
        (AnnotationKind::CobbAngle, Measurement::Angle(a)) => {
            num(codes::cobb_angle(), *a, degree())
        }
        _ => None,
    }
}

/// NUMs of a region or probe on its own image: area and statistics of the
/// modality values (direct concepts, as OHIF reads them), or the probe's
/// value under the quantity of the modality; the area only on a dose error
/// map.
fn region_nums(record: &AnnotationRecord) -> Vec<ContentItem> {
    let units = record.value_units.as_deref();
    let values = !record.values_are_dose_error();
    match &record.measurement {
        Some(Measurement::Roi(stats)) => {
            let mut out: Vec<ContentItem> = Vec::new();
            if record.calibrated {
                out.extend(num(codes::area(), stats.area_mm2, square_millimetre()));
            }
            if stats.pixels > 0 && values {
                let unit = unit_of(&record.modality, units, None);
                for (concept, value) in [
                    (codes::mean(), stats.mean),
                    (codes::standard_deviation(), stats.std_dev),
                    (codes::minimum(), stats.min),
                    (codes::maximum(), stats.max),
                ] {
                    out.extend(num(concept, value, unit.clone()));
                }
            }
            out
        }
        Some(Measurement::Probe { value, .. }) => modality_quantity(&record.modality, units)
            .filter(|_| values)
            .and_then(|(concept, unit)| num(concept, *value, unit))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// NUMs of functional statistics: mean, maximum, minimum and standard
/// deviation under the quantity, each with its Derivation and the image it
/// was measured on (TID 300 rows 2 and 4).
fn functional_nums(f: &FunctionalStats) -> Vec<ContentItem> {
    let Some((concept, unit)) = f.quantity.concept_and_unit() else {
        return Vec::new();
    };
    if f.stats.voxels == 0 {
        return Vec::new();
    }
    let s = &f.stats;
    [
        (codes::mean(), s.mean),
        (codes::maximum(), s.max),
        (codes::minimum(), s.min),
        (codes::standard_deviation(), s.std_dev),
    ]
    .into_iter()
    .filter_map(|(derivation, value)| {
        num(concept.clone(), value, unit.clone()).map(|n| {
            n.with_children(vec![
                ContentItem::new(
                    Relationship::HasConceptMod,
                    codes::derivation(),
                    ContentValue::Code(derivation),
                ),
                ContentItem::new(
                    Relationship::InferredFrom,
                    codes::source_of_measurement(),
                    ContentValue::Image(f.source.clone()),
                ),
            ])
        })
    })
    .collect()
}

/// Whether `uid` is a valid DICOM UID (digits and dots, no empty
/// component nor leading zero, 64 characters at most).
fn is_valid_uid(uid: &str) -> bool {
    !uid.is_empty()
        && uid.len() <= MAX_UID_LEN
        && uid.split('.').all(|c| {
            !c.is_empty()
                && c.bytes().all(|b| b.is_ascii_digit())
                && (c == "0" || !c.starts_with('0'))
        })
}

/// The tracking UID a group is written with: `kept` when it is a valid UID,
/// else a new one (the caller keeps it, so that the next report of the same
/// measurement carries the same UID).
pub fn tracking_uid_or_new(kept: Option<&str>) -> String {
    kept.filter(|uid| is_valid_uid(uid))
        .map_or_else(generate_uid, str::to_owned)
}

fn scoord_item(
    relationship: Relationship,
    concept: Code,
    graphic_type: &str,
    points: Vec<(f64, f64)>,
    image: &ImageRef,
) -> ContentItem {
    ContentItem::new(
        relationship,
        concept,
        ContentValue::Scoord {
            graphic_type: graphic_type.into(),
            points,
        },
    )
    .with_children(vec![ContentItem {
        relationship: Relationship::SelectedFrom,
        ..image_item(image.clone())
    }])
}

fn scoord3d_item(
    relationship: Relationship,
    concept: Code,
    graphic_type: &str,
    points: Vec<Vec3>,
    frame_of_reference_uid: &str,
) -> ContentItem {
    ContentItem::new(
        relationship,
        concept,
        ContentValue::Scoord3d {
            graphic_type: graphic_type.into(),
            points,
            frame_of_reference_uid: frame_of_reference_uid.to_owned(),
        },
    )
}

/// Measurement group of one annotation: TID 1410 for closed regions and
/// probes, TID 1501 for open shapes (see the module documentation), with
/// its tracking identifier and UID (kept from `tracking_uid` when valid),
/// its label as a comment, its MPR plane and its functional statistics.
pub fn annotation_group(record: &AnnotationRecord) -> Result<ContentItem, GroupError> {
    let tracking_uid = tracking_uid_or_new(record.tracking_uid.as_deref());
    let mut children = vec![
        ContentItem::new(
            Relationship::HasObsContext,
            codes::tracking_identifier(),
            ContentValue::Text(format!("{TRACKING_PREFIX}{}", kind_name(record.kind))),
        ),
        ContentItem::new(
            Relationship::HasObsContext,
            codes::tracking_uid(),
            ContentValue::UidRef(tracking_uid),
        ),
    ];
    if !record.label.trim().is_empty() {
        children.push(ContentItem::new(
            Relationship::Contains,
            codes::comment(),
            ContentValue::Text(record.label.trim().to_owned()),
        ));
    }
    let open = open_num(record);
    match (&record.region, &record.points) {
        (RegionRef::Image(image), RecordPoints::Image(points)) => {
            if !points.iter().all(|p| p.finite()) {
                return Err(GroupError::PointsDoNotFit);
            }
            if let (Some(sets), Some(n)) = (open_sets(record.kind, points), open) {
                let coordinates = sets
                    .into_iter()
                    .map(|(g, p)| {
                        scoord_item(Relationship::InferredFrom, codes::source(), g, p, image)
                    })
                    .collect();
                children.push(n.with_children(coordinates));
            } else {
                let (g, p) = image_region(record.kind, points).ok_or(GroupError::PointsDoNotFit)?;
                children.push(scoord_item(
                    Relationship::Contains,
                    codes::image_region(),
                    g,
                    p,
                    image,
                ));
                children.extend(region_nums(record));
            }
        }
        (
            RegionRef::Patient {
                frame_of_reference_uid,
                plane,
            },
            RecordPoints::Patient(points),
        ) => {
            let frame = frame_of_reference_uid.trim();
            if frame.is_empty() {
                return Err(GroupError::NoFrameOfReference);
            }
            if !points.iter().all(|p| p.finite()) {
                return Err(GroupError::PointsDoNotFit);
            }
            let plane_item = plane.as_ref().map(|p| {
                ContentItem::new(
                    Relationship::Contains,
                    codes::mpr_plane(),
                    ContentValue::Text(p.to_json()),
                )
            });
            if let Some(sets) = open_sets(record.kind, points) {
                let n = open.ok_or(GroupError::NoMeasurement)?;
                let coordinates = sets
                    .into_iter()
                    .map(|(g, p)| {
                        scoord3d_item(Relationship::InferredFrom, codes::source(), g, p, frame)
                    })
                    .collect();
                children.push(n.with_children(coordinates));
                children.extend(plane_item);
            } else {
                let (g, p) = patient_region(record.kind, points, plane.as_ref())?;
                children.push(scoord3d_item(
                    Relationship::Contains,
                    codes::image_region(),
                    g,
                    p,
                    frame,
                ));
                children.extend(plane_item);
                children.extend(region_nums(record));
            }
        }
        _ => return Err(GroupError::RegionMismatch),
    }
    children.extend(record.functional.iter().flat_map(functional_nums));
    Ok(ContentItem::container(
        Relationship::Contains,
        codes::measurement_group(),
        children,
    ))
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

/// Coordinates of one SCOORD (on its image) or SCOORD3D item.
#[derive(Clone, Copy)]
enum Coordinates<'a> {
    Image {
        graphic_type: &'a str,
        points: &'a [(f64, f64)],
        image: &'a ImageRef,
    },
    Patient {
        graphic_type: &'a str,
        points: &'a [Vec3],
        frame: &'a str,
    },
}

fn coordinates_of(item: &ContentItem) -> Option<Coordinates<'_>> {
    match &item.value {
        ContentValue::Scoord {
            graphic_type,
            points,
        } => item.children.iter().find_map(|c| match &c.value {
            ContentValue::Image(image) => Some(Coordinates::Image {
                graphic_type,
                points,
                image,
            }),
            _ => None,
        }),
        ContentValue::Scoord3d {
            graphic_type,
            points,
            frame_of_reference_uid,
        } => Some(Coordinates::Patient {
            graphic_type,
            points,
            frame: frame_of_reference_uid,
        }),
        _ => None,
    }
}

/// Kind of a group: from its tracking identifier, else from the shape of
/// its coordinate items `sets`.
fn group_kind<P: Point>(name: Option<&str>, sets: &[(&str, Vec<P>)]) -> Option<AnnotationKind> {
    let (graphic_type, points) = sets.first()?;
    let closed_shape = *graphic_type == "POLYGON" || is_closed(points);
    match name {
        Some("PlanarFreehandROI") => {
            return Some(if closed_shape {
                AnnotationKind::FreehandRoi
            } else {
                AnnotationKind::Polyline
            });
        }
        Some(name) => {
            if let Some(kind) = kind_from_name(name) {
                return Some(kind);
            }
        }
        None => {}
    }
    let segments = sets.len() >= 2
        && sets[..2]
            .iter()
            .all(|(g, p)| *g == "POLYLINE" && p.len() == 2);
    if segments {
        return Some(AnnotationKind::CobbAngle);
    }
    Some(match (*graphic_type, points.len()) {
        ("POINT", _) => AnnotationKind::Probe,
        ("MULTIPOINT", 4) => AnnotationKind::CobbAngle,
        ("ELLIPSE", 4) | ("CIRCLE", 2) => AnnotationKind::EllipseRoi,
        ("POLYGON", n) if n >= 3 => AnnotationKind::PolygonRoi,
        ("POLYLINE", _) if closed_shape => {
            if P::is_axis_rectangle(&ring(points)) {
                AnnotationKind::RectangleRoi
            } else {
                AnnotationKind::PolygonRoi
            }
        }
        ("POLYLINE", 2) => AnnotationKind::Length,
        ("POLYLINE", 3) => AnnotationKind::Angle,
        ("POLYLINE", n) if n >= 4 => AnnotationKind::Polyline,
        _ => return None,
    })
}

/// Annotation points of `kind` from its coordinate items; `None` if they
/// do not fit it or are not finite.
fn points_of<P: Point>(kind: AnnotationKind, sets: &[(&str, Vec<P>)]) -> Option<Vec<P>> {
    let all: Vec<P> = sets.iter().flat_map(|(_, p)| p.iter().copied()).collect();
    if all.is_empty() || !all.iter().all(|p| p.finite()) {
        return None;
    }
    let (graphic_type, first) = sets.first()?;
    let some_if = |fits: bool, points: Vec<P>| fits.then_some(points);
    match kind {
        AnnotationKind::Probe => Some(vec![all[0]]),
        AnnotationKind::Length | AnnotationKind::Arrow => {
            some_if(all.len() >= 2, all[..2.min(all.len())].to_vec())
        }
        AnnotationKind::Angle => some_if(all.len() >= 3, all[..3.min(all.len())].to_vec()),
        AnnotationKind::CobbAngle => some_if(all.len() == 4, all),
        AnnotationKind::Polyline => some_if(all.len() >= 2, all),
        AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi => {
            let vertices = ring(first);
            some_if(vertices.len() >= 3, vertices)
        }
        AnnotationKind::RectangleRoi => {
            let vertices = ring(first);
            match vertices.len() {
                2 => Some(vertices),
                n if n >= 3 => Some(vec![vertices[0], vertices[2]]),
                _ => None,
            }
        }
        AnnotationKind::EllipseRoi => match (*graphic_type, first.as_slice()) {
            ("CIRCLE", [c, p]) => P::circle_box(*c, *p).map(Vec::from),
            (_, [m0, m1, n0, n1, ..]) => Some(P::ellipse_box([*m0, *m1, *n0, *n1]).to_vec()),
            _ => None,
        },
    }
}

/// The coordinates of a group: its own region if it has one (TID 1410),
/// else every coordinate item of the first item holding some (a NUM, TID
/// 1501), in order; only those on the image or frame of the first.
fn group_coordinates(group: &ContentItem) -> Vec<Coordinates<'_>> {
    let holds = |i: &&ContentItem| i.children.iter().any(|c| coordinates_of(c).is_some());
    let Some(holder) = group.walk().into_iter().find(holds) else {
        return Vec::new();
    };
    holder.children.iter().filter_map(coordinates_of).collect()
}

fn read_group(group: &ContentItem) -> Result<ReportedAnnotation, SkipReason> {
    let coordinates = group_coordinates(group);
    let first = *coordinates.first().ok_or(SkipReason::NoRegion)?;
    let name = group
        .child(&codes::tracking_identifier())
        .and_then(ContentItem::text)
        .and_then(|id| id.rsplit(':').next());
    let label = group
        .child(&codes::comment())
        .and_then(ContentItem::text)
        .unwrap_or_default()
        .to_owned();
    let tracking_uid = group
        .child(&codes::tracking_uid())
        .and_then(ContentItem::text)
        .map(str::trim)
        .filter(|uid| !uid.is_empty())
        .map(str::to_owned);
    let (kind, region, points) = match first {
        Coordinates::Image { image, .. } => {
            let sets: Vec<(&str, Vec<(f64, f64)>)> = coordinates
                .iter()
                .filter_map(|c| match c {
                    Coordinates::Image {
                        graphic_type,
                        points,
                        image: on,
                    } if on.sop_instance_uid == image.sop_instance_uid => {
                        Some((*graphic_type, points.to_vec()))
                    }
                    _ => None,
                })
                .collect();
            let kind = group_kind(name, &sets).ok_or(SkipReason::UnknownKind)?;
            let points = points_of(kind, &sets).ok_or(SkipReason::Malformed)?;
            (
                kind,
                RegionRef::Image(image.clone()),
                RecordPoints::Image(points),
            )
        }
        Coordinates::Patient { frame, .. } => {
            let frame = frame.trim();
            if frame.is_empty() {
                return Err(SkipReason::NoFrameOfReference);
            }
            let sets: Vec<(&str, Vec<Vec3>)> = coordinates
                .iter()
                .filter_map(|c| match c {
                    Coordinates::Patient {
                        graphic_type,
                        points,
                        frame: on,
                    } if on.trim() == frame => Some((*graphic_type, points.to_vec())),
                    _ => None,
                })
                .collect();
            let kind = group_kind(name, &sets).ok_or(SkipReason::UnknownKind)?;
            let points = points_of(kind, &sets).ok_or(SkipReason::Malformed)?;
            let plane = group
                .child(&codes::mpr_plane())
                .and_then(ContentItem::text)
                .and_then(MprPlaneRef::from_json);
            let region = RegionRef::Patient {
                frame_of_reference_uid: frame.to_owned(),
                plane,
            };
            (kind, region, RecordPoints::Patient(points))
        }
    };
    Ok(ReportedAnnotation {
        kind,
        label,
        region,
        points,
        tracking_uid,
    })
}

/// Annotations of every measurement group with coordinates, at the group
/// level or under a NUM, and why the other groups gave none. The NUMs are
/// not read: the viewer measures again.
pub fn read_annotations(root: &ContentItem) -> ReportReading {
    let mut reading = ReportReading::default();
    for (index, group) in measurement_groups(root).into_iter().enumerate() {
        match read_group(group) {
            Ok(a) => reading.annotations.push(a),
            Err(reason) => reading.skipped.push(SkippedGroup { index, reason }),
        }
    }
    reading
}

/// Annotations of every measurement group with coordinates; other groups
/// (volumes, qualitative findings, malformed ones) are skipped.
pub fn annotations_from_report(root: &ContentItem) -> Vec<ReportedAnnotation> {
    read_annotations(root).annotations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotation::RoiStats;
    use crate::json::DicomJson;
    use crate::sr::encode::Evidence;
    use crate::sr::{SrDocument, SrOptions, decode_sr, encode_sr};
    use crate::study::InstanceMeta;
    use serde_json::json;

    const CT: &str = "1.2.840.10008.5.1.4.1.1.2";
    const PT: &str = "1.2.840.10008.5.1.4.1.1.128";
    const RTDOSE: &str = "1.2.840.10008.5.1.4.1.1.481.2";
    const FRAME: &str = "1.2.3.9";

    const KINDS: [AnnotationKind; 10] = [
        AnnotationKind::Length,
        AnnotationKind::Angle,
        AnnotationKind::EllipseRoi,
        AnnotationKind::RectangleRoi,
        AnnotationKind::Probe,
        AnnotationKind::Arrow,
        AnnotationKind::CobbAngle,
        AnnotationKind::PolygonRoi,
        AnnotationKind::FreehandRoi,
        AnnotationKind::Polyline,
    ];

    fn source() -> InstanceMeta {
        InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
                "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
                "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]},
                "00080016": {"vr": "UI", "Value": [CT]},
                "00200052": {"vr": "UI", "Value": [FRAME]},
                "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^Jane"}]},
                "00100020": {"vr": "LO", "Value": ["PID-1"]},
                "00080020": {"vr": "DA", "Value": ["20261030"]},
                "00080060": {"vr": "CS", "Value": ["CT"]}
            }))
            .unwrap(),
        )
        .unwrap()
    }

    fn image(frames: Vec<u32>) -> ImageRef {
        ImageRef {
            sop_class_uid: CT.into(),
            sop_instance_uid: "1.2.3.4.5".into(),
            frames,
            segment: None,
            presentation: None,
        }
    }

    fn pet_image() -> ImageRef {
        ImageRef {
            sop_class_uid: PT.into(),
            sop_instance_uid: "1.2.3.6.7".into(),
            frames: Vec::new(),
            segment: None,
            presentation: None,
        }
    }

    fn dose_image() -> ImageRef {
        ImageRef {
            sop_class_uid: RTDOSE.into(),
            sop_instance_uid: "1.2.3.8.9".into(),
            frames: vec![12],
            segment: None,
            presentation: None,
        }
    }

    fn stats() -> RoiStats {
        RoiStats {
            area_mm2: 12.5,
            pixels: 10,
            mean: 40.0,
            std_dev: 2.0,
            min: 35.0,
            max: 45.0,
        }
    }

    fn measurement_of(kind: AnnotationKind) -> Measurement {
        match kind {
            AnnotationKind::Length | AnnotationKind::Arrow => Measurement::Length(19.5),
            AnnotationKind::Polyline => Measurement::Length(100.0),
            AnnotationKind::Angle => Measurement::Angle(90.0),
            AnnotationKind::CobbAngle => Measurement::Angle(53.13),
            AnnotationKind::Probe => Measurement::Probe {
                value: 40.0,
                col: 7,
                row: 8,
            },
            _ => Measurement::Roi(stats()),
        }
    }

    /// Points of each kind in plane coordinates (image pixels, or mm along
    /// the MPR plane's right and down vectors).
    fn plane_points(kind: AnnotationKind) -> Vec<(f64, f64)> {
        match kind {
            AnnotationKind::Length => vec![(10.5, 20.0), (30.0, 20.0)],
            AnnotationKind::Arrow => vec![(1.0, 2.0), (3.5, 4.25)],
            AnnotationKind::Angle => vec![(0.0, 0.0), (5.0, 5.0), (10.0, 0.0)],
            AnnotationKind::CobbAngle => {
                vec![(10.0, 10.0), (90.0, 50.0), (10.0, 50.0), (90.0, 10.0)]
            }
            AnnotationKind::Polyline => vec![(10.0, 10.0), (40.0, 50.0), (70.0, 10.0), (72.5, 3.0)],
            AnnotationKind::RectangleRoi => vec![(5.0, 6.0), (1.0, 2.0)],
            AnnotationKind::EllipseRoi => vec![(20.0, 10.0), (10.0, 30.0)],
            AnnotationKind::PolygonRoi => vec![(10.0, 10.0), (30.0, 10.0), (20.0, 30.0)],
            AnnotationKind::FreehandRoi => {
                vec![(10.0, 10.0), (30.0, 10.0), (30.5, 20.25), (20.0, 30.0)]
            }
            AnnotationKind::Probe => vec![(7.5, 8.5)],
        }
    }

    /// An oblique MPR plane (vectors not exact at 9 decimals).
    fn plane() -> MprPlaneRef {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        MprPlaneRef {
            base_series_uid: "1.2.3.4".into(),
            plane_name: "Oblique".into(),
            normal: Vec3::new(-s, s, 0.0),
            right: Vec3::new(s, s, 0.0),
            down: Vec3::new(0.0, 0.0, -1.0),
        }
    }

    fn on_plane(p: &MprPlaneRef, (u, v): (f64, f64)) -> Vec3 {
        Vec3::new(10.0, -5.0, 40.0) + p.right.scale(u) + p.down.scale(v)
    }

    fn image_record(kind: AnnotationKind) -> AnnotationRecord {
        AnnotationRecord {
            kind,
            label: String::new(),
            region: RegionRef::Image(image(Vec::new())),
            points: RecordPoints::Image(plane_points(kind)),
            measurement: Some(measurement_of(kind)),
            calibrated: true,
            modality: "CT".into(),
            value_units: None,
            dose_type: None,
            functional: Vec::new(),
            tracking_uid: None,
        }
    }

    fn patient_record(kind: AnnotationKind) -> AnnotationRecord {
        let p = plane();
        AnnotationRecord {
            region: RegionRef::Patient {
                frame_of_reference_uid: FRAME.into(),
                plane: Some(p.clone()),
            },
            points: RecordPoints::Patient(
                plane_points(kind)
                    .into_iter()
                    .map(|q| on_plane(&p, q))
                    .collect(),
            ),
            ..image_record(kind)
        }
    }

    fn encode_decode(records: &[AnnotationRecord]) -> (SrDocument, ContentItem) {
        let groups = records
            .iter()
            .map(|r| annotation_group(r).unwrap())
            .collect();
        let images: Vec<ImageRef> = records.iter().flat_map(AnnotationRecord::images).collect();
        let root = measurement_report(Some("Martin^Claire"), &images, groups);
        let evidence = [Evidence {
            study_uid: "1.2.3".into(),
            series_uid: "1.2.3.4".into(),
            sop_class_uid: CT.into(),
            sop_instance_uid: "1.2.3.4.5".into(),
        }];
        let encoded = encode_sr(&root, &source(), &evidence, &SrOptions::default()).unwrap();
        (decode_sr(&encoded.part10).unwrap(), root)
    }

    fn close2(a: &[(f64, f64)], b: &[(f64, f64)], tolerance: f64) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(p, q)| (p.0 - q.0).abs() <= tolerance && (p.1 - q.1).abs() <= tolerance)
    }

    fn close3(a: &[Vec3], b: &[Vec3], tolerance: f64) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(p, q)| (*p - *q).norm() <= tolerance)
    }

    fn is_coordinates(item: &ContentItem) -> bool {
        matches!(
            item.value,
            ContentValue::Scoord { .. } | ContentValue::Scoord3d { .. }
        )
    }

    fn nums_named<'a>(group: &'a ContentItem, concept: &Code) -> Vec<&'a ContentItem> {
        group
            .children
            .iter()
            .filter(|c| c.is(concept) && matches!(c.value, ContentValue::Num(..)))
            .collect()
    }

    fn num_value(item: &ContentItem) -> (f64, &str) {
        match &item.value {
            ContentValue::Num(v, unit) => (*v, unit.value.as_str()),
            other => panic!("not a NUM: {other:?}"),
        }
    }

    fn tracking(id: &str) -> ContentItem {
        ContentItem::new(
            Relationship::HasObsContext,
            codes::tracking_identifier(),
            ContentValue::Text(id.into()),
        )
    }

    fn selected_from(image: ImageRef) -> ContentItem {
        ContentItem {
            relationship: Relationship::SelectedFrom,
            ..image_item(image)
        }
    }

    fn scoord(
        relationship: Relationship,
        graphic_type: &str,
        points: Vec<(f64, f64)>,
    ) -> ContentItem {
        ContentItem::new(
            relationship,
            codes::image_region(),
            ContentValue::Scoord {
                graphic_type: graphic_type.into(),
                points,
            },
        )
        .with_children(vec![selected_from(image(Vec::new()))])
    }

    fn scoord3d(
        relationship: Relationship,
        graphic_type: &str,
        points: Vec<Vec3>,
        frame: &str,
    ) -> ContentItem {
        ContentItem::new(
            relationship,
            codes::image_region(),
            ContentValue::Scoord3d {
                graphic_type: graphic_type.into(),
                points,
                frame_of_reference_uid: frame.into(),
            },
        )
    }

    fn group_of(children: Vec<ContentItem>) -> ContentItem {
        ContentItem::container(Relationship::Contains, codes::measurement_group(), children)
    }

    fn length_num(children: Vec<ContentItem>) -> ContentItem {
        ContentItem::new(
            Relationship::Contains,
            codes::length(),
            ContentValue::Num(1.0, millimetre()),
        )
        .with_children(children)
    }

    fn read(groups: Vec<ContentItem>) -> ReportReading {
        read_annotations(&measurement_report(None, &[], groups))
    }

    #[test]
    fn every_kind_round_trips_on_an_image() {
        let records: Vec<AnnotationRecord> = KINDS
            .iter()
            .enumerate()
            .map(|(i, &kind)| AnnotationRecord {
                label: format!("{kind:?} lésion {i}"),
                tracking_uid: Some(format!("2.25.{}", 1000 + i)),
                // A multi-frame image for one of them.
                region: RegionRef::Image(image(if i == 4 { vec![3] } else { Vec::new() })),
                ..image_record(kind)
            })
            .collect();
        let (doc, root) = encode_decode(&records);
        assert_eq!(doc.root, root, "the content tree survives encoding");
        assert_eq!(doc.template.as_deref(), Some("1500"));
        let reading = read_annotations(&doc.root);
        assert!(reading.skipped.is_empty(), "{:?}", reading.skipped);
        assert_eq!(reading.annotations.len(), records.len());
        for (back, record) in reading.annotations.iter().zip(&records) {
            assert_eq!(back.kind, record.kind);
            assert_eq!(back.label, record.label);
            assert_eq!(back.region, record.region);
            assert_eq!(back.tracking_uid, record.tracking_uid);
            let (RecordPoints::Image(p), RecordPoints::Image(q)) = (&back.points, &record.points)
            else {
                panic!("{:?}: image points expected", record.kind);
            };
            assert!(close2(p, q, 1e-3), "{:?}: {p:?} != {q:?}", record.kind);
        }
    }

    #[test]
    fn every_kind_round_trips_on_a_patient_plane() {
        let records: Vec<AnnotationRecord> = KINDS
            .iter()
            .enumerate()
            .map(|(i, &kind)| AnnotationRecord {
                label: format!("{kind:?} MPR"),
                tracking_uid: Some(format!("2.25.{}", 2000 + i)),
                ..patient_record(kind)
            })
            .collect();
        let (doc, _) = encode_decode(&records);
        let reading = read_annotations(&doc.root);
        assert!(reading.skipped.is_empty(), "{:?}", reading.skipped);
        assert_eq!(reading.annotations.len(), records.len());
        let expected = plane();
        for (back, record) in reading.annotations.iter().zip(&records) {
            assert_eq!(back.kind, record.kind);
            assert_eq!(back.label, record.label);
            assert_eq!(back.tracking_uid, record.tracking_uid);
            let RegionRef::Patient {
                frame_of_reference_uid,
                plane: Some(p),
            } = &back.region
            else {
                panic!("{:?}: patient region with its plane expected", record.kind);
            };
            assert_eq!(frame_of_reference_uid, FRAME);
            assert_eq!(p.base_series_uid, expected.base_series_uid);
            assert_eq!(p.plane_name, expected.plane_name);
            for (a, b) in [
                (p.normal, expected.normal),
                (p.right, expected.right),
                (p.down, expected.down),
            ] {
                assert!((a - b).norm() <= 1e-9, "{a:?} != {b:?}");
            }
            let (RecordPoints::Patient(p), RecordPoints::Patient(q)) =
                (&back.points, &record.points)
            else {
                panic!("{:?}: patient points expected", record.kind);
            };
            assert!(close3(p, q, 1e-3), "{:?}: {p:?} != {q:?}", record.kind);
        }
    }

    #[test]
    fn scoord3d_without_frame_of_reference_is_refused() {
        for frame in ["", "  "] {
            let mut record = patient_record(AnnotationKind::Length);
            record.region = RegionRef::Patient {
                frame_of_reference_uid: frame.into(),
                plane: Some(plane()),
            };
            assert_eq!(
                annotation_group(&record),
                Err(GroupError::NoFrameOfReference)
            );
        }
        // Image points for a patient region, and the reverse.
        let mut record = patient_record(AnnotationKind::Probe);
        record.points = RecordPoints::Image(vec![(1.0, 2.0)]);
        assert_eq!(annotation_group(&record), Err(GroupError::RegionMismatch));
        let mut record = image_record(AnnotationKind::Probe);
        record.points = RecordPoints::Patient(vec![Vec3::new(1.0, 2.0, 3.0)]);
        assert_eq!(annotation_group(&record), Err(GroupError::RegionMismatch));
        // Read back: the group is skipped and said, never a panic.
        let points = vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0)];
        let reading = read(vec![
            group_of(vec![
                tracking("oxideviewer:Length"),
                length_num(vec![scoord3d(
                    Relationship::InferredFrom,
                    "POLYLINE",
                    points,
                    "",
                )]),
            ]),
            group_of(vec![tracking("oxideviewer:Probe")]),
        ]);
        assert!(reading.annotations.is_empty());
        assert_eq!(
            reading.skipped,
            vec![
                SkippedGroup {
                    index: 0,
                    reason: SkipReason::NoFrameOfReference
                },
                SkippedGroup {
                    index: 1,
                    reason: SkipReason::NoRegion
                },
            ]
        );
    }

    #[test]
    fn open_shapes_are_tid_1501_with_coordinates_under_the_num() {
        for kind in [
            AnnotationKind::Length,
            AnnotationKind::Arrow,
            AnnotationKind::Polyline,
            AnnotationKind::Angle,
        ] {
            for record in [image_record(kind), patient_record(kind)] {
                let three_d = matches!(record.region, RegionRef::Patient { .. });
                let group = annotation_group(&record).unwrap();
                assert!(
                    !group.children.iter().any(is_coordinates),
                    "{kind:?}: no region at the group level"
                );
                let concept = if kind == AnnotationKind::Angle {
                    codes::angle()
                } else {
                    codes::length()
                };
                let nums = nums_named(&group, &concept);
                assert_eq!(nums.len(), 1, "{kind:?}");
                let unit = if kind == AnnotationKind::Angle {
                    "deg"
                } else {
                    "mm"
                };
                assert_eq!(num_value(nums[0]).1, unit);
                let coordinates: Vec<&ContentItem> = nums[0]
                    .children
                    .iter()
                    .filter(|c| is_coordinates(c))
                    .collect();
                assert_eq!(coordinates.len(), 1, "{kind:?}");
                let c = coordinates[0];
                assert_eq!(c.relationship, Relationship::InferredFrom);
                assert!(c.is(&codes::source()), "{kind:?}: concept « Source »");
                match &c.value {
                    ContentValue::Scoord {
                        graphic_type,
                        points,
                    } => {
                        assert!(!three_d);
                        assert_eq!(graphic_type, "POLYLINE");
                        assert_eq!(points.len(), record.points.len());
                        assert_eq!(c.children, vec![selected_from(image(Vec::new()))]);
                    }
                    ContentValue::Scoord3d {
                        graphic_type,
                        points,
                        frame_of_reference_uid,
                    } => {
                        assert!(three_d);
                        assert_eq!(graphic_type, "POLYLINE");
                        assert_eq!(points.len(), record.points.len());
                        assert_eq!(frame_of_reference_uid, FRAME);
                    }
                    other => panic!("{other:?}"),
                }
                assert_eq!(group.child(&codes::mpr_plane()).is_some(), three_d);
            }
        }
    }

    #[test]
    fn uncalibrated_lengths_keep_an_image_region() {
        // No NUM in mm to hold the coordinates: the TID 1410 form of before.
        let mut record = image_record(AnnotationKind::Length);
        record.calibrated = false;
        let group = annotation_group(&record).unwrap();
        assert!(group.child(&codes::length()).is_none());
        let region = group.child(&codes::image_region()).unwrap();
        assert!(
            matches!(&region.value, ContentValue::Scoord { graphic_type, points }
            if graphic_type == "POLYLINE" && points.len() == 2)
        );
        let back = annotations_from_report(&measurement_report(None, &[], vec![group]));
        assert_eq!(back[0].kind, AnnotationKind::Length);
        // In patient space an open shape needs its value.
        let mut record = patient_record(AnnotationKind::Angle);
        record.measurement = Some(Measurement::None);
        assert_eq!(annotation_group(&record), Err(GroupError::NoMeasurement));
    }

    #[test]
    fn cobb_is_two_polylines_under_its_angle() {
        for record in [
            image_record(AnnotationKind::CobbAngle),
            patient_record(AnnotationKind::CobbAngle),
        ] {
            let group = annotation_group(&record).unwrap();
            assert!(group.child(&codes::angle()).is_none());
            let nums = nums_named(&group, &codes::cobb_angle());
            assert_eq!(nums.len(), 1);
            assert_eq!(num_value(nums[0]), (53.13, "deg"));
            let segments: Vec<usize> = nums[0]
                .children
                .iter()
                .map(|c| match &c.value {
                    ContentValue::Scoord {
                        graphic_type,
                        points,
                    } => {
                        assert_eq!(graphic_type, "POLYLINE");
                        points.len()
                    }
                    ContentValue::Scoord3d {
                        graphic_type,
                        points,
                        ..
                    } => {
                        assert_eq!(graphic_type, "POLYLINE");
                        points.len()
                    }
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(segments, vec![2, 2]);
            // Segment 1, then segment 2.
            if let ContentValue::Scoord { points, .. } = &nums[0].children[1].value {
                assert_eq!(points, &plane_points(AnnotationKind::CobbAngle)[2..]);
            }
        }
    }

    #[test]
    fn closed_regions_and_probes_are_tid_1410() {
        for (kind, graphic_type, count) in [
            (AnnotationKind::RectangleRoi, "POLYLINE", 5),
            (AnnotationKind::EllipseRoi, "ELLIPSE", 4),
            (AnnotationKind::PolygonRoi, "POLYLINE", 4),
            (AnnotationKind::FreehandRoi, "POLYLINE", 5),
            (AnnotationKind::Probe, "POINT", 1),
        ] {
            let group = annotation_group(&image_record(kind)).unwrap();
            let region = group.child(&codes::image_region()).unwrap();
            assert_eq!(region.relationship, Relationship::Contains);
            assert_eq!(region.children, vec![selected_from(image(Vec::new()))]);
            let ContentValue::Scoord {
                graphic_type: g,
                points,
            } = &region.value
            else {
                panic!("{kind:?}: SCOORD expected");
            };
            assert_eq!(
                (g.as_str(), points.len()),
                (graphic_type, count),
                "{kind:?}"
            );
            if graphic_type == "POLYLINE" {
                assert_eq!(points.first(), points.last(), "{kind:?}: closed");
            }
            for item in group.walk().into_iter().skip(1) {
                if matches!(item.value, ContentValue::Num(..)) {
                    assert!(!item.children.iter().any(is_coordinates));
                }
            }
        }
        // The rectangle starts at its first corner, the ellipse's major axis first.
        let group = annotation_group(&image_record(AnnotationKind::RectangleRoi)).unwrap();
        assert!(
            matches!(&group.child(&codes::image_region()).unwrap().value,
            ContentValue::Scoord { points, .. }
            if points == &[(5.0, 6.0), (1.0, 6.0), (1.0, 2.0), (5.0, 2.0), (5.0, 6.0)])
        );
        let group = annotation_group(&image_record(AnnotationKind::EllipseRoi)).unwrap();
        assert!(
            matches!(&group.child(&codes::image_region()).unwrap().value,
            ContentValue::Scoord { points, .. }
            if points == &[(15.0, 10.0), (15.0, 30.0), (20.0, 20.0), (10.0, 20.0)])
        );
    }

    #[test]
    fn closed_regions_are_closed_polygons_in_3d() {
        for (kind, graphic_type, count) in [
            (AnnotationKind::RectangleRoi, "POLYGON", 5),
            (AnnotationKind::EllipseRoi, "ELLIPSE", 4),
            (AnnotationKind::PolygonRoi, "POLYGON", 4),
            (AnnotationKind::FreehandRoi, "POLYGON", 5),
            (AnnotationKind::Probe, "POINT", 1),
        ] {
            let group = annotation_group(&patient_record(kind)).unwrap();
            let region = group.child(&codes::image_region()).unwrap();
            let ContentValue::Scoord3d {
                graphic_type: g,
                points,
                frame_of_reference_uid,
            } = &region.value
            else {
                panic!("{kind:?}: SCOORD3D expected");
            };
            assert_eq!(
                (g.as_str(), points.len()),
                (graphic_type, count),
                "{kind:?}"
            );
            assert_eq!(frame_of_reference_uid, FRAME);
            if graphic_type == "POLYGON" {
                assert_eq!(points.first(), points.last(), "{kind:?}: closed");
            }
            assert!(group.child(&codes::mpr_plane()).is_some());
        }
        // The rectangle's corners lie along the plane's axes.
        let p = plane();
        let group = annotation_group(&patient_record(AnnotationKind::RectangleRoi)).unwrap();
        let ContentValue::Scoord3d { points, .. } =
            &group.child(&codes::image_region()).unwrap().value
        else {
            unreachable!()
        };
        let expected: Vec<Vec3> = [(5.0, 6.0), (1.0, 6.0), (1.0, 2.0), (5.0, 2.0), (5.0, 6.0)]
            .into_iter()
            .map(|q| on_plane(&p, q))
            .collect();
        assert!(close3(points, &expected, 1e-9), "{points:?}");
        // Without the plane, a rectangle or an ellipse cannot be drawn in 3D.
        for kind in [AnnotationKind::RectangleRoi, AnnotationKind::EllipseRoi] {
            let mut record = patient_record(kind);
            record.region = RegionRef::Patient {
                frame_of_reference_uid: FRAME.into(),
                plane: None,
            };
            assert_eq!(annotation_group(&record), Err(GroupError::NoPlane));
        }
    }

    #[test]
    fn cornerstone_cobb_of_one_polyline_reads_back() {
        let points = vec![(1.0, 1.0), (9.0, 5.0), (1.0, 5.0), (9.0, 1.0)];
        let reading = read(vec![group_of(vec![
            tracking("cornerstoneTools@^4.0.0:CobbAngle"),
            ContentItem::new(
                Relationship::Contains,
                codes::cobb_angle(),
                ContentValue::Num(53.13, degree()),
            )
            .with_children(vec![scoord(
                Relationship::InferredFrom,
                "POLYLINE",
                points.clone(),
            )]),
        ])]);
        assert_eq!(reading.annotations.len(), 1);
        let a = &reading.annotations[0];
        assert_eq!(a.kind, AnnotationKind::CobbAngle);
        assert_eq!(a.points, RecordPoints::Image(points));
        // Two POLYLINEs of 2 points under one NUM, without a tracking identifier.
        let reading = read(vec![group_of(vec![length_num(vec![
            scoord(
                Relationship::InferredFrom,
                "POLYLINE",
                vec![(1.0, 1.0), (9.0, 5.0)],
            ),
            scoord(
                Relationship::InferredFrom,
                "POLYLINE",
                vec![(1.0, 5.0), (9.0, 1.0)],
            ),
        ])])]);
        assert_eq!(reading.annotations[0].kind, AnnotationKind::CobbAngle);
        assert_eq!(reading.annotations[0].points.len(), 4);
    }

    #[test]
    fn planar_freehand_roi_reads_as_freehand_or_polyline() {
        let ring = vec![(1.0, 1.0), (9.0, 1.0), (5.0, 8.0), (1.0, 1.0)];
        let open = vec![(1.0, 1.0), (9.0, 1.0), (5.0, 8.0), (2.0, 9.0)];
        let id = "cornerstone3DTools@^0.1.0:PlanarFreehandROI";
        let reading = read(vec![
            group_of(vec![
                tracking(id),
                scoord(Relationship::Contains, "POLYLINE", ring.clone()),
            ]),
            group_of(vec![
                tracking(id),
                length_num(vec![scoord(
                    Relationship::InferredFrom,
                    "POLYLINE",
                    open.clone(),
                )]),
            ]),
        ]);
        let kinds: Vec<AnnotationKind> = reading.annotations.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            vec![AnnotationKind::FreehandRoi, AnnotationKind::Polyline]
        );
        // The closing duplicate is dropped; an open line keeps every point.
        assert_eq!(
            reading.annotations[0].points,
            RecordPoints::Image(ring[..3].to_vec())
        );
        assert_eq!(reading.annotations[1].points, RecordPoints::Image(open));
    }

    fn functional_record(quantity: FunctionalQuantity, source: ImageRef) -> AnnotationRecord {
        AnnotationRecord {
            functional: vec![FunctionalStats {
                quantity,
                stats: VolumeStats {
                    min: 1.0,
                    max: 4.0,
                    mean: 2.5,
                    std_dev: 0.75,
                    voxels: 12,
                },
                source,
            }],
            ..image_record(AnnotationKind::PolygonRoi)
        }
    }

    /// The functional NUMs of `group` named `concept`: derivation, value,
    /// unit and source of each.
    fn functional_nums(group: &ContentItem, concept: &Code) -> Vec<(Code, f64, String, ImageRef)> {
        nums_named(group, concept)
            .into_iter()
            .map(|n| {
                assert_eq!(n.children.len(), 2);
                let derivation = &n.children[0];
                assert_eq!(derivation.relationship, Relationship::HasConceptMod);
                assert!(derivation.is(&codes::derivation()));
                let source = &n.children[1];
                assert_eq!(source.relationship, Relationship::InferredFrom);
                assert!(source.is(&codes::source_of_measurement()));
                let ContentValue::Image(image) = &source.value else {
                    panic!("IMAGE expected: {source:?}");
                };
                let (value, unit) = num_value(n);
                (
                    derivation.code().unwrap().clone(),
                    value,
                    unit.to_owned(),
                    image.clone(),
                )
            })
            .collect()
    }

    fn derivations() -> Vec<Code> {
        vec![
            codes::mean(),
            codes::maximum(),
            codes::minimum(),
            codes::standard_deviation(),
        ]
    }

    #[test]
    fn pet_stats_carry_their_source_and_units() {
        let record = functional_record(FunctionalQuantity::Suvbw, pet_image());
        let group = annotation_group(&record).unwrap();
        let nums = functional_nums(&group, &codes::suvbw());
        assert_eq!(
            nums.iter().map(|n| n.0.clone()).collect::<Vec<_>>(),
            derivations()
        );
        assert_eq!(
            nums.iter().map(|n| n.1).collect::<Vec<_>>(),
            vec![2.5, 4.0, 1.0, 0.75]
        );
        assert!(
            nums.iter()
                .all(|n| n.2 == "g/ml{SUVbw}" && n.3 == pet_image())
        );
        // The native statistics keep their direct concepts, in HU.
        let mean = group.child(&codes::mean()).unwrap();
        assert_eq!(num_value(mean), (40.0, "[hnsf'U]"));
        assert!(mean.children.is_empty());
        // The PET instance goes into the image library; the group survives encoding.
        assert_eq!(record.images(), vec![image(Vec::new()), pet_image()]);
        let (doc, root) = encode_decode(&[record]);
        assert_eq!(doc.root, root);
        assert_eq!(annotations_from_report(&doc.root).len(), 1);
    }

    #[test]
    fn pet_without_suv_is_written_in_bq_per_ml() {
        let group = annotation_group(&functional_record(
            FunctionalQuantity::Activity,
            pet_image(),
        ))
        .unwrap();
        assert!(nums_named(&group, &codes::suvbw()).is_empty());
        let nums = functional_nums(&group, &codes::nm_tomographic_activity());
        assert_eq!(nums.len(), 4);
        assert!(nums.iter().all(|n| n.2 == "Bq/ml"));
    }

    #[test]
    fn dose_stats_carry_their_source_and_frame() {
        let record = functional_record(FunctionalQuantity::Dose, dose_image());
        let group = annotation_group(&record).unwrap();
        let nums = functional_nums(&group, &codes::absorbed_dose());
        assert_eq!(
            nums.iter().map(|n| n.0.clone()).collect::<Vec<_>>(),
            derivations()
        );
        assert!(nums.iter().all(|n| n.2 == "Gy" && n.3.frames == vec![12]));
        let (doc, root) = encode_decode(&[record]);
        assert_eq!(doc.root, root, "the frame number survives encoding");
    }

    #[test]
    fn dose_error_stats_are_not_written() {
        let record = functional_record(FunctionalQuantity::DoseError, dose_image());
        let group = annotation_group(&record).unwrap();
        assert!(
            !group
                .walk()
                .iter()
                .any(|i| i.is(&codes::source_of_measurement()) || i.is(&codes::derivation()))
        );
        assert!(nums_named(&group, &codes::absorbed_dose()).is_empty());
        assert_eq!(record.images(), vec![image(Vec::new())]);
        assert!(!FunctionalQuantity::DoseError.is_written());
    }

    #[test]
    fn ct_units_are_hounsfield_and_others_are_not_no_units() {
        let unit = |modality: &str, units: Option<&str>, q: Option<FunctionalQuantity>| {
            unit_of(modality, units, q).value
        };
        assert_eq!(unit("CT", None, None), "[hnsf'U]");
        assert_eq!(unit("CT", Some("HU"), None), "[hnsf'U]");
        assert_eq!(unit("MR", Some("US"), None), "1");
        assert_eq!(unit("MR", None, None), "1");
        assert_eq!(unit("PT", Some("BQML"), None), "Bq/ml");
        assert_eq!(unit("PT", Some("GML"), None), "g/ml{SUVbw}");
        assert_eq!(unit("PT", Some("CNTS"), None), "1");
        assert_eq!(unit("RTDOSE", Some("GY"), None), "Gy");
        assert_eq!(unit("RTDOSE", None, None), "Gy");
        assert_eq!(unit("RTDOSE", Some("RELATIVE"), None), "1");
        assert_eq!(unit("US", None, None), "1");
        assert_eq!(
            unit("CT", None, Some(FunctionalQuantity::Suvbw)),
            "g/ml{SUVbw}"
        );
        assert_eq!(unit("CT", None, Some(FunctionalQuantity::Dose)), "Gy");
        // In the groups: the native statistics of a ROI drawn on each.
        for (modality, units, expected) in [
            ("CT", None, "[hnsf'U]"),
            ("MR", Some("US"), "1"),
            ("PT", Some("BQML"), "Bq/ml"),
            ("RTDOSE", Some("GY"), "Gy"),
        ] {
            let record = AnnotationRecord {
                modality: modality.into(),
                value_units: units.map(str::to_owned),
                dose_type: None,
                ..image_record(AnnotationKind::EllipseRoi)
            };
            let group = annotation_group(&record).unwrap();
            for concept in derivations() {
                assert_eq!(num_value(group.child(&concept).unwrap()).1, expected);
            }
            assert_eq!(num_value(group.child(&codes::area()).unwrap()).1, "mm2");
        }
    }

    #[test]
    fn probe_value_is_written() {
        for (modality, units, concept, unit) in [
            ("CT", None, codes::attenuation_coefficient(), "[hnsf'U]"),
            ("MR", Some("US"), codes::mr_signal_intensity(), "1"),
            (
                "PT",
                Some("BQML"),
                codes::nm_tomographic_activity(),
                "Bq/ml",
            ),
            ("PT", Some("GML"), codes::suvbw(), "g/ml{SUVbw}"),
            ("RTDOSE", Some("GY"), codes::absorbed_dose(), "Gy"),
        ] {
            for base in [
                image_record(AnnotationKind::Probe),
                patient_record(AnnotationKind::Probe),
            ] {
                let record = AnnotationRecord {
                    modality: modality.into(),
                    value_units: units.map(str::to_owned),
                    dose_type: None,
                    ..base
                };
                let group = annotation_group(&record).unwrap();
                let nums = nums_named(&group, &concept);
                assert_eq!(nums.len(), 1, "{modality}");
                assert_eq!(num_value(nums[0]), (40.0, unit));
            }
        }
    }

    #[test]
    fn a_dose_error_map_has_no_dose_num() {
        // Review of 2026-11-20: an ERROR instance shown alone wrote its
        // probe as an « Absorbed Dose » of −1.5 Gy and its ROI statistics
        // as Mean/Min/Max in Gy.
        for units in [Some("GY"), None] {
            let error = |kind| AnnotationRecord {
                modality: "RTDOSE".into(),
                value_units: units.map(str::to_owned),
                dose_type: Some(DoseType::Error),
                ..image_record(kind)
            };
            let probe = annotation_group(&error(AnnotationKind::Probe)).unwrap();
            assert!(
                !probe
                    .children
                    .iter()
                    .any(|c| matches!(c.value, ContentValue::Num(..))),
                "{units:?}"
            );
            assert!(probe.child(&codes::image_region()).is_some());
            let roi = annotation_group(&error(AnnotationKind::EllipseRoi)).unwrap();
            for concept in derivations() {
                assert!(roi.child(&concept).is_none(), "{units:?}");
            }
            // The region and its area stay.
            assert!(roi.child(&codes::image_region()).is_some());
            assert_eq!(num_value(roi.child(&codes::area()).unwrap()).1, "mm2");
            // A physical dose keeps its quantity.
            for dose_type in [Some(DoseType::Physical), None] {
                let physical = AnnotationRecord {
                    dose_type,
                    ..error(AnnotationKind::Probe)
                };
                let group = annotation_group(&physical).unwrap();
                assert_eq!(nums_named(&group, &codes::absorbed_dose()).len(), 1);
            }
        }
    }

    #[test]
    fn probe_of_another_modality_has_no_num() {
        for (modality, units) in [
            ("US", None),
            ("OT", None),
            ("PT", Some("CNTS")),
            ("RTDOSE", Some("RELATIVE")),
        ] {
            let record = AnnotationRecord {
                modality: modality.into(),
                value_units: units.map(str::to_owned),
                dose_type: None,
                ..image_record(AnnotationKind::Probe)
            };
            let group = annotation_group(&record).unwrap();
            assert!(
                !group
                    .children
                    .iter()
                    .any(|c| matches!(c.value, ContentValue::Num(..))),
                "{modality}"
            );
            assert!(group.child(&codes::image_region()).is_some());
        }
    }

    #[test]
    fn tracking_uid_is_kept_or_created() {
        let uid_of = |record: &AnnotationRecord| {
            annotation_group(record)
                .unwrap()
                .child(&codes::tracking_uid())
                .and_then(ContentItem::text)
                .map(str::to_owned)
                .unwrap()
        };
        let mut record = image_record(AnnotationKind::Length);
        record.tracking_uid = Some("2.25.42".into());
        assert_eq!(uid_of(&record), "2.25.42");
        assert_eq!(uid_of(&record), uid_of(&record), "the same at every save");
        record.tracking_uid = None;
        let created = uid_of(&record);
        assert!(is_valid_uid(&created));
        // An invalid UID is not written.
        for invalid in [
            "",
            "not a uid",
            "1..2",
            "1.02",
            &format!("1.{}", "2".repeat(70)),
        ] {
            record.tracking_uid = Some(invalid.to_owned());
            let written = uid_of(&record);
            assert_ne!(written, invalid);
            assert!(is_valid_uid(&written));
        }
    }

    #[test]
    fn mpr_plane_json_is_compact_and_versioned() {
        let json = plane().to_json();
        assert!(
            json.starts_with(
                r#"{"v":1,"base":"1.2.3.4","plane":"Oblique","normal":[-0.707106781,0.707106781,0"#
            ),
            "{json}"
        );
        assert!(
            json.ends_with(r#""down":[0,0,-1]}"#) || json.ends_with(r#""down":[0.0,0.0,-1.0]}"#),
            "{json}"
        );
        let back = MprPlaneRef::from_json(&json).unwrap();
        assert_eq!(back.base_series_uid, "1.2.3.4");
        assert!((back.right - plane().right).norm() <= 1e-9);
        // Quotes and accents are escaped.
        let odd = MprPlaneRef {
            plane_name: "Coupe \"oblique\" é".into(),
            ..plane()
        };
        assert_eq!(
            MprPlaneRef::from_json(&odd.to_json()).unwrap().plane_name,
            odd.plane_name
        );
    }

    #[test]
    fn foreign_scoord3d_without_mprplane_reads_back() {
        let ring = vec![
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::new(20.0, 0.0, 10.0),
            Vec3::new(10.0, 0.0, 30.0),
            Vec3::new(0.0, 0.0, 10.0),
        ];
        let line = vec![Vec3::new(0.0, 0.0, 10.0), Vec3::new(30.0, 0.0, 50.0)];
        let reading = read(vec![
            group_of(vec![scoord3d(
                Relationship::Contains,
                "POLYGON",
                ring.clone(),
                FRAME,
            )]),
            group_of(vec![length_num(vec![scoord3d(
                Relationship::InferredFrom,
                "POLYLINE",
                line.clone(),
                FRAME,
            )])]),
        ]);
        assert!(reading.skipped.is_empty());
        let region = RegionRef::Patient {
            frame_of_reference_uid: FRAME.into(),
            plane: None,
        };
        let [polygon, length] = reading.annotations.as_slice() else {
            panic!("{reading:?}");
        };
        assert_eq!(polygon.kind, AnnotationKind::PolygonRoi);
        assert_eq!(polygon.region, region);
        assert_eq!(polygon.points, RecordPoints::Patient(ring[..3].to_vec()));
        assert_eq!(polygon.tracking_uid, None);
        assert_eq!(length.kind, AnnotationKind::Length);
        assert_eq!(length.region, region);
        assert_eq!(length.points, RecordPoints::Patient(line));
    }

    /// Whether an annotation read back is one the viewer can hold.
    fn fits(a: &ReportedAnnotation) -> bool {
        let n = a.points.len();
        let finite = match &a.points {
            RecordPoints::Image(p) => p.iter().all(|q| q.0.is_finite() && q.1.is_finite()),
            RecordPoints::Patient(p) => p
                .iter()
                .all(|q| q.x.is_finite() && q.y.is_finite() && q.z.is_finite()),
        };
        finite
            && match a.kind {
                AnnotationKind::Probe => n == 1,
                AnnotationKind::Length | AnnotationKind::Arrow => n == 2,
                AnnotationKind::Angle => n == 3,
                AnnotationKind::CobbAngle => n == 4,
                AnnotationKind::Polyline => n >= 2,
                AnnotationKind::EllipseRoi | AnnotationKind::RectangleRoi => n == 2,
                AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi => n >= 3,
            }
    }

    #[test]
    fn malformed_groups_never_panic() {
        let names = [
            None,
            Some("oxideviewer:Length"),
            Some("oxideviewer:Angle"),
            Some("oxideviewer:EllipseRoi"),
            Some("oxideviewer:RectangleRoi"),
            Some("oxideviewer:Probe"),
            Some("oxideviewer:Arrow"),
            Some("oxideviewer:CobbAngle"),
            Some("oxideviewer:PolygonRoi"),
            Some("oxideviewer:FreehandRoi"),
            Some("oxideviewer:Polyline"),
            Some("rustohif:Length"),
            Some("cornerstone3DTools@^0.1.0:PlanarFreehandROI"),
            Some("cornerstoneTools@^4.0.0:Bogus"),
            Some(""),
            Some(":"),
        ];
        let types = [
            "POINT",
            "MULTIPOINT",
            "POLYLINE",
            "POLYGON",
            "ELLIPSE",
            "CIRCLE",
            "",
            "BOGUS",
        ];
        let mut groups = Vec::new();
        for name in names {
            for graphic_type in types {
                for n in 0..=5 {
                    for nan in [false, true] {
                        let mut p2: Vec<(f64, f64)> = (0..n)
                            .map(|i| (f64::from(i) * 3.0, f64::from(i % 2) * 4.0))
                            .collect();
                        let mut p3: Vec<Vec3> =
                            p2.iter().map(|&(x, y)| Vec3::new(x, y, 1.0)).collect();
                        if nan && n > 0 {
                            p2[0].0 = f64::NAN;
                            p3[n as usize - 1].z = f64::INFINITY;
                        }
                        let id = name.map(tracking).into_iter();
                        groups.push(group_of(
                            id.clone()
                                .chain([scoord(Relationship::Contains, graphic_type, p2.clone())])
                                .collect(),
                        ));
                        groups.push(group_of(
                            id.clone()
                                .chain([length_num(vec![
                                    scoord(Relationship::InferredFrom, graphic_type, p2.clone()),
                                    scoord(Relationship::InferredFrom, graphic_type, p2),
                                ])])
                                .collect(),
                        ));
                        groups.push(group_of(
                            id.clone()
                                .chain([scoord3d(
                                    Relationship::Contains,
                                    graphic_type,
                                    p3.clone(),
                                    FRAME,
                                )])
                                .collect(),
                        ));
                        groups.push(group_of(
                            id.chain([length_num(vec![scoord3d(
                                Relationship::InferredFrom,
                                graphic_type,
                                p3,
                                FRAME,
                            )])])
                            .collect(),
                        ));
                    }
                }
            }
        }
        // A 2D region without its image, a NUM's IMAGE source, an empty group.
        groups.push(group_of(vec![ContentItem::new(
            Relationship::Contains,
            codes::image_region(),
            ContentValue::Scoord {
                graphic_type: "POINT".into(),
                points: vec![(1.0, 1.0)],
            },
        )]));
        groups.push(group_of(vec![length_num(vec![ContentItem {
            relationship: Relationship::InferredFrom,
            ..image_item(pet_image())
        }])]));
        groups.push(group_of(Vec::new()));
        let count = groups.len();
        let reading = read(groups);
        assert_eq!(reading.annotations.len() + reading.skipped.len(), count);
        for a in &reading.annotations {
            assert!(fits(a), "{a:?}");
        }
        assert!(
            reading
                .annotations
                .iter()
                .any(|a| a.kind == AnnotationKind::CobbAngle)
        );
        assert_eq!(
            reading.skipped[reading.skipped.len() - 1].reason,
            SkipReason::NoRegion
        );

        // MPRPLANE invalid or of an unknown version: read without a plane.
        let valid = plane().to_json();
        for text in [
            String::new(),
            "{".into(),
            "null".into(),
            "[1,2,3]".into(),
            valid.replace(r#""v":1"#, r#""v":2"#),
            valid.replace(r#""v":1,"#, ""),
            valid.replace(r#","down":[0,0,-1]"#, ""),
            valid.replace(r#""down":[0,0,-1]"#, r#""down":[0,-1]"#),
            valid.replace(r#""down":[0,0,-1]"#, r#""down":[0,0,0]"#),
            valid.replace(r#""down":[0,0,-1]"#, r#""down":[0,0,1e999]"#),
            valid.replace(r#""base":"1.2.3.4""#, r#""base":12"#),
        ] {
            assert!(MprPlaneRef::from_json(&text).is_none(), "{text}");
            let point = vec![Vec3::new(1.0, 2.0, 3.0)];
            let reading = read(vec![group_of(vec![
                tracking("oxideviewer:Probe"),
                scoord3d(Relationship::Contains, "POINT", point, FRAME),
                ContentItem::new(
                    Relationship::Contains,
                    codes::mpr_plane(),
                    ContentValue::Text(text.clone()),
                ),
            ])]);
            assert_eq!(
                reading.annotations[0].region,
                RegionRef::Patient {
                    frame_of_reference_uid: FRAME.into(),
                    plane: None
                },
                "{text}"
            );
        }

        // Encoding: points that do not fit their kind are refused, never a panic.
        for kind in KINDS {
            for n in 0..=6 {
                for nan in [false, true] {
                    let mut q: Vec<(f64, f64)> = (0..n)
                        .map(|i| (f64::from(i) * 3.0, f64::from(i % 3) * 4.0))
                        .collect();
                    if nan && n > 0 {
                        q[0].1 = f64::NAN;
                    }
                    let p = plane();
                    let three: Vec<Vec3> = q.iter().map(|&x| on_plane(&p, x)).collect();
                    for record in [
                        AnnotationRecord {
                            points: RecordPoints::Image(q.clone()),
                            ..image_record(kind)
                        },
                        AnnotationRecord {
                            points: RecordPoints::Patient(three),
                            ..patient_record(kind)
                        },
                    ] {
                        if let Ok(group) = annotation_group(&record) {
                            assert!(!nan, "{kind:?}: a NaN point is written");
                            let back =
                                read_annotations(&measurement_report(None, &[], vec![group]));
                            assert!(back.annotations.iter().all(fits), "{kind:?} {n}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn groups_hold_coded_measurements() {
        let r = AnnotationRecord {
            points: RecordPoints::Image(vec![(0.0, 0.0), (4.0, 2.0)]),
            measurement: Some(Measurement::Roi(RoiStats {
                area_mm2: 6.5,
                pixels: 5,
                mean: -3.0,
                std_dev: 1.0,
                min: -5.0,
                max: 0.0,
            })),
            ..image_record(AnnotationKind::EllipseRoi)
        };
        let group = annotation_group(&r).unwrap();
        let mean = group.child(&codes::mean()).unwrap();
        assert_eq!(mean.value, ContentValue::Num(-3.0, hounsfield()));
        let area = group.child(&codes::area()).unwrap();
        assert!(matches!(&area.value, ContentValue::Num(v, u) if *v == 6.5 && u.value == "mm2"));
        let region = group.child(&codes::image_region()).unwrap();
        assert!(
            matches!(&region.value, ContentValue::Scoord { graphic_type, points }
            if graphic_type == "ELLIPSE" && points[0] == (0.0, 1.0) && points[1] == (4.0, 1.0))
        );
        // A region without pixels has no statistics.
        let mut empty = r.clone();
        empty.measurement = Some(Measurement::Roi(RoiStats {
            pixels: 0,
            ..stats()
        }));
        let group = annotation_group(&empty).unwrap();
        assert!(group.child(&codes::mean()).is_none());
        assert!(group.child(&codes::area()).is_some());
    }

    #[test]
    fn report_has_tid1500_structure_and_observer() {
        let root = measurement_report(None, &[image(vec![2])], Vec::new());
        assert!(root.is(&codes::measurement_report()));
        assert_eq!(
            root.child(&codes::observer_type())
                .and_then(ContentItem::code),
            Some(&codes::device())
        );
        let library = root.child(&codes::image_library()).unwrap();
        assert_eq!(library.children[0].children.len(), 1);
        assert!(root.child(&codes::imaging_measurements()).is_some());
        let person = measurement_report(Some("Dr Who"), &[], Vec::new());
        assert_eq!(
            person
                .child(&codes::person_observer_name())
                .and_then(ContentItem::text),
            Some("Who^^^Dr")
        );
        // The observer name is always written in DICOM form.
        let person = measurement_report(Some("Jeanne Dupont"), &[], Vec::new());
        assert_eq!(
            person
                .child(&codes::person_observer_name())
                .and_then(ContentItem::text),
            Some("Dupont^Jeanne")
        );
    }

    #[test]
    fn foreign_groups_are_read_by_shape_and_tool_name() {
        // A cornerstone-style group: NUM inferred from a SCOORD.
        let group = group_of(vec![
            tracking("cornerstoneTools@^4.0.0:ArrowAnnotate"),
            length_num(vec![scoord(
                Relationship::InferredFrom,
                "POLYLINE",
                vec![(1.0, 1.0), (2.0, 2.0)],
            )]),
        ]);
        // A legacy rectangle: a closed POLYLINE of 5 points along the image axes.
        let rectangle = group_of(vec![scoord(
            Relationship::Contains,
            "POLYLINE",
            vec![(1.0, 2.0), (5.0, 2.0), (5.0, 6.0), (1.0, 6.0), (1.0, 2.0)],
        )]);
        // A rotated ellipse comes back as the box of its axes.
        let ellipse = group_of(vec![scoord(
            Relationship::Contains,
            "ELLIPSE",
            vec![(0.0, 0.0), (4.0, 4.0), (0.0, 4.0), (4.0, 0.0)],
        )]);
        let back = annotations_from_report(&measurement_report(
            None,
            &[],
            vec![group, rectangle, ellipse],
        ));
        let kinds: Vec<AnnotationKind> = back.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            vec![
                AnnotationKind::Arrow,
                AnnotationKind::RectangleRoi,
                AnnotationKind::EllipseRoi
            ]
        );
        assert_eq!(
            back[1].points,
            RecordPoints::Image(vec![(1.0, 2.0), (5.0, 6.0)])
        );
        assert_eq!(
            back[2].points,
            RecordPoints::Image(vec![(0.0, 0.0), (4.0, 4.0)])
        );
        assert_eq!(back[0].image(), Some(&image(Vec::new())));
    }

    /// FNV-1a 64 of the dataset of an encoded SR (file meta left out: its
    /// implementation UID and version come from dicom-object), its random
    /// SOP Instance and Series Instance UIDs and its Software Versions (the
    /// crate version) replaced by fixed values.
    fn normalized_fnv(part10: &[u8]) -> u64 {
        use dicom_core::{DataElement, PrimitiveValue, VR};
        use dicom_dictionary_std::tags;
        let mut obj = dicom_object::from_reader(&part10[128..])
            .unwrap()
            .into_inner();
        for (tag, vr, value) in [
            (tags::SOP_INSTANCE_UID, VR::UI, "1.2.3.999.1"),
            (tags::SERIES_INSTANCE_UID, VR::UI, "1.2.3.999.2"),
            (tags::SOFTWARE_VERSIONS, VR::LO, "0"),
        ] {
            obj.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
        }
        let mut out = Vec::new();
        obj.write_dataset_with_ts(
            &mut out,
            &dicom_transfer_syntax_registry::entries::EXPLICIT_VR_LITTLE_ENDIAN.erased(),
        )
        .unwrap();
        out.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// The measurement SR the viewer writes keeps every byte through the
    /// factorisation of `encode_sr` shared with the Key Object Selection
    /// encoder (BF-26, review point 2): fingerprints computed before it.
    #[test]
    fn measurement_sr_bytes_unchanged() {
        let mut records: Vec<AnnotationRecord> = KINDS
            .iter()
            .enumerate()
            .map(|(i, &kind)| AnnotationRecord {
                label: format!("{kind:?} lésion {i}"),
                tracking_uid: Some(format!("2.25.{}", 1000 + i)),
                region: RegionRef::Image(image(if i == 4 { vec![3] } else { Vec::new() })),
                ..image_record(kind)
            })
            .collect();
        records.extend(KINDS.iter().enumerate().map(|(i, &kind)| AnnotationRecord {
            tracking_uid: Some(format!("2.25.{}", 2000 + i)),
            ..patient_record(kind)
        }));
        records.push(AnnotationRecord {
            region: RegionRef::Image(pet_image()),
            modality: "PT".into(),
            tracking_uid: Some("2.25.3000".into()),
            ..image_record(AnnotationKind::EllipseRoi)
        });
        records.push(AnnotationRecord {
            region: RegionRef::Image(dose_image()),
            modality: "RTDOSE".into(),
            tracking_uid: Some("2.25.3001".into()),
            ..image_record(AnnotationKind::PolygonRoi)
        });
        let groups = records
            .iter()
            .map(|r| annotation_group(r).unwrap())
            .collect();
        let images: Vec<ImageRef> = records.iter().flat_map(AnnotationRecord::images).collect();
        let root = measurement_report(Some("Martin^Claire"), &images, groups);
        let evidence = [
            Evidence {
                study_uid: "1.2.3".into(),
                series_uid: "1.2.3.4".into(),
                sop_class_uid: CT.into(),
                sop_instance_uid: "1.2.3.4.5".into(),
            },
            Evidence {
                study_uid: "1.2.3".into(),
                series_uid: "1.2.3.6".into(),
                sop_class_uid: PT.into(),
                sop_instance_uid: "1.2.3.6.7".into(),
            },
            Evidence {
                study_uid: "1.2.4".into(),
                series_uid: "1.2.4.8".into(),
                sop_class_uid: RTDOSE.into(),
                sop_instance_uid: "1.2.3.8.9".into(),
            },
        ];
        let fixed = SrOptions {
            content_date: "20261122".into(),
            content_time: "101500".into(),
            ..SrOptions::default()
        };
        let verified = SrOptions {
            series_description: "Caractérisation".into(),
            series_number: 401,
            institution: Some("CHU Exemple".into()),
            completed: false,
            verifier: Some(crate::sr::Verifier {
                name: "Dupont^Jeanne".into(),
                organization: Some("CHU Exemple".into()),
                datetime: Some("20261103101500".into()),
            }),
            ..fixed.clone()
        };
        let untemplated = SrOptions {
            template: None,
            content_date: String::new(),
            content_time: String::new(),
            ..SrOptions::default()
        };
        let fingerprints: Vec<String> = [fixed, verified, untemplated]
            .iter()
            .map(|options| {
                let encoded = encode_sr(&root, &source(), &evidence, options).unwrap();
                format!("{:016x}", normalized_fnv(&encoded.part10))
            })
            .collect();
        // Since BF-06's review, the dose of study 1.2.4 is in the Pertinent
        // Other Evidence Sequence, no longer the current evidence (the
        // fingerprints before: 443f4e3e728db80f, fca876a17d8aab89,
        // e00a4a9fdeb314a4).
        assert_eq!(
            fingerprints,
            ["4863f8f63a547bc5", "5dabb6be220f1daf", "02a0c887427733ea"]
        );
    }
}
