//! Writes a TID 1500 measurement report holding every kind of measurement
//! the viewer stores, and what a reader should find in it, for the highdicom
//! check: `cargo run -p oxideviewer-core --example measurement_fixture -- <dir>`
//! writes `<dir>/measurements.dcm` and `<dir>/expected.json` (see
//! `scripts/highdicom/check_measurements.py` and `scripts/check-highdicom.sh
//! --measurements`).
//!
//! The report holds:
//! - the ten kinds on a native CT slice (`SCOORD`);
//! - the ten kinds on a coronal MPR plane of that CT (`SCOORD3D`, `MPRPLANE`);
//! - an ellipse with SUVbw statistics measured on a PET instance, a polygon
//!   with dose statistics measured on a frame of an RT Dose instance, and a
//!   polygon on a dose error map (whose statistics are never written);
//! - a length on an image without geometry (no NUM), probes on a PET, an RT
//!   Dose frame and an MR.
//!
//! The source instances are synthetic metadata (UIDs under the root of the
//! fixtures, as `ann_fixture`): the report only refers to them. What
//! `expected.json` says is derived here from the drawn points and the
//! decision table of the BF-05 plan (template, graphic type, closing point,
//! major axis first), not from the encoder's output.

use oxideviewer_core::annotation::{AnnotationKind, Measurement, RoiStats};
use oxideviewer_core::fusion::VolumeStats;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::sr::tid1500::{
    AnnotationRecord, FunctionalQuantity, FunctionalStats, MprPlaneRef, RecordPoints, RegionRef,
    annotation_group, measurement_report,
};
use oxideviewer_core::sr::{Evidence, ImageRef, SrOptions, encode_sr};
use oxideviewer_core::study::InstanceMeta;
use serde_json::{Value, json};

const ROOT: &str = "1.2.826.0.1.3680043.10.511.6";
const CT_CLASS: &str = "1.2.840.10008.5.1.4.1.1.2";
const MR_CLASS: &str = "1.2.840.10008.5.1.4.1.1.4";
const PT_CLASS: &str = "1.2.840.10008.5.1.4.1.1.128";
const RTDOSE_CLASS: &str = "1.2.840.10008.5.1.4.1.1.481.2";
const SC_CLASS: &str = "1.2.840.10008.5.1.4.1.1.7";
const COMPREHENSIVE_3D_SR: &str = "1.2.840.10008.5.1.4.1.1.88.34";
/// Pixel spacing of the CT slices, mm.
const SPACING: f64 = 0.7;
/// Frame of the RT Dose instance the dose statistics were measured on.
const DOSE_FRAME: u32 = 12;

fn uid(suffix: &str) -> String {
    format!("{ROOT}.{suffix}")
}

/// A synthetic source instance: series and SOP UIDs, class, modality.
struct Source {
    series: String,
    image: ImageRef,
}

fn source(series: &str, sop: &str, class: &str, frames: Vec<u32>) -> Source {
    Source {
        series: uid(series),
        image: ImageRef {
            sop_class_uid: class.into(),
            sop_instance_uid: uid(sop),
            frames,
            segment: None,
            presentation: None,
        },
    }
}

// ---------------------------------------------------------------------------
// What a reader should find (expected.json)
// ---------------------------------------------------------------------------

fn image_json(image: &ImageRef) -> Value {
    json!({
        "sop_class_uid": image.sop_class_uid,
        "sop_instance_uid": image.sop_instance_uid,
        "frames": image.frames,
    })
}

fn scoord(graphic_type: &str, points: &[(f64, f64)], image: &ImageRef) -> Value {
    json!({
        "value_type": "SCOORD",
        "graphic_type": graphic_type,
        "points": points.iter().map(|&(x, y)| vec![x, y]).collect::<Vec<_>>(),
        "image": image_json(image),
    })
}

fn scoord3d(graphic_type: &str, points: &[Vec3], frame: &str) -> Value {
    json!({
        "value_type": "SCOORD3D",
        "graphic_type": graphic_type,
        "points": points.iter().map(|p| vec![p.x, p.y, p.z]).collect::<Vec<_>>(),
        "frame_of_reference_uid": frame,
    })
}

/// A NUM: concept `[value, scheme]`, value, UCUM unit, and for a functional
/// statistic its Derivation and Source of Measurement; `coordinates` are
/// those under the NUM (TID 1501).
fn num(concept: (&str, &str), value: f64, unit: &str) -> Value {
    json!({
        "concept": [concept.0, concept.1],
        "value": value,
        "unit": unit,
        "derivation": null,
        "source": null,
        "coordinates": [],
    })
}

const LENGTH: (&str, &str) = ("410668003", "SCT");
const ANGLE: (&str, &str) = ("1483009", "SCT");
const COBB: (&str, &str) = ("285285000", "SCT");
const AREA: (&str, &str) = ("42798000", "SCT");
const MEAN: (&str, &str) = ("373098007", "SCT");
const STD_DEV: (&str, &str) = ("386136009", "SCT");
const MINIMUM: (&str, &str) = ("255605001", "SCT");
const MAXIMUM: (&str, &str) = ("56851009", "SCT");
const ATTENUATION: (&str, &str) = ("112031", "DCM");
const MR_SIGNAL: (&str, &str) = ("110852", "DCM");
const SUVBW: (&str, &str) = ("126401", "DCM");
const ACTIVITY: (&str, &str) = ("110821", "DCM");
const ABSORBED_DOSE: (&str, &str) = ("128513", "DCM");

/// NUMs of a closed region: area (calibrated), then the statistics of the
/// modality values under their direct concepts.
fn roi_nums(stats: &RoiStats, unit: &str) -> Vec<Value> {
    vec![
        num(AREA, stats.area_mm2, "mm2"),
        num(MEAN, stats.mean, unit),
        num(STD_DEV, stats.std_dev, unit),
        num(MINIMUM, stats.min, unit),
        num(MAXIMUM, stats.max, unit),
    ]
}

/// The four NUMs of functional statistics, each with its Derivation and
/// source image.
fn functional_nums(f: &FunctionalStats) -> Vec<Value> {
    let (concept, unit) = match f.quantity {
        FunctionalQuantity::Suvbw => (SUVBW, "g/ml{SUVbw}"),
        FunctionalQuantity::Activity => (ACTIVITY, "Bq/ml"),
        FunctionalQuantity::Dose => (ABSORBED_DOSE, "Gy"),
        FunctionalQuantity::DoseError => return Vec::new(),
    };
    [
        (MEAN, f.stats.mean),
        (MAXIMUM, f.stats.max),
        (MINIMUM, f.stats.min),
        (STD_DEV, f.stats.std_dev),
    ]
    .into_iter()
    .map(|(derivation, value)| {
        let mut n = num(concept, value, unit);
        n["derivation"] = json!([derivation.0, derivation.1]);
        n["source"] = image_json(&f.source);
        n
    })
    .collect()
}

// ---------------------------------------------------------------------------
// Geometry of the drawn shapes
// ---------------------------------------------------------------------------

fn distance((ax, ay): (f64, f64), (bx, by): (f64, f64)) -> f64 {
    (bx - ax).hypot(by - ay)
}

fn path_length(points: &[(f64, f64)]) -> f64 {
    points.windows(2).map(|w| distance(w[0], w[1])).sum()
}

/// Angle at `b` between `a` and `c`, degrees.
fn angle(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    let (u, v) = ((a.0 - b.0, a.1 - b.1), (c.0 - b.0, c.1 - b.1));
    (u.0 * v.1 - u.1 * v.0)
        .abs()
        .atan2(u.0 * v.0 + u.1 * v.1)
        .to_degrees()
}

/// Angle between the lines of two segments, degrees (≤ 90).
fn cobb(p: &[(f64, f64)]) -> f64 {
    let (u, v) = (
        (p[1].0 - p[0].0, p[1].1 - p[0].1),
        (p[3].0 - p[2].0, p[3].1 - p[2].1),
    );
    let cos = (u.0 * v.0 + u.1 * v.1).abs() / (u.0.hypot(u.1) * v.0.hypot(v.1));
    cos.acos().to_degrees()
}

fn shoelace(points: &[(f64, f64)]) -> f64 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
        .abs()
        / 2.0
}

/// The rectangle of opposite corners `a` and `b` as a closed outline from
/// its first corner: `a`, `(b.x, a.y)`, `b`, `(a.x, b.y)`, `a`.
fn rectangle_outline(a: (f64, f64), b: (f64, f64)) -> Vec<(f64, f64)> {
    vec![a, (b.0, a.1), b, (a.0, b.1), a]
}

/// The axes of the ellipse inscribed in the box of corners `a` and `b`,
/// major axis first (each from its `a` side to its `b` side).
fn ellipse_axes(a: (f64, f64), b: (f64, f64)) -> Vec<(f64, f64)> {
    let c = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let horizontal = [(a.0, c.1), (b.0, c.1)];
    let vertical = [(c.0, a.1), (c.0, b.1)];
    if (b.0 - a.0).abs() >= (b.1 - a.1).abs() {
        [horizontal, vertical].concat()
    } else {
        [vertical, horizontal].concat()
    }
}

fn closed(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = points.to_vec();
    out.push(points[0]);
    out
}

/// One drawn shape, in plane coordinates: image pixels on the native
/// slice, mm along `right` and `down` on the MPR plane.
struct Shape {
    kind: AnnotationKind,
    label: &'static str,
    points: Vec<(f64, f64)>,
    stats: Option<RoiStats>,
    probe: f64,
}

fn shapes() -> Vec<Shape> {
    let shape = |kind, label, points: &[(f64, f64)]| Shape {
        kind,
        label,
        points: points.to_vec(),
        stats: None,
        probe: 0.0,
    };
    let stats = |mean, std_dev, min, max| RoiStats {
        area_mm2: 0.0,
        pixels: 100,
        mean,
        std_dev,
        min,
        max,
    };
    vec![
        shape(
            AnnotationKind::Length,
            "Longueur « lésion 1 »",
            &[(100.25, 200.5), (180.75, 260.0)],
        ),
        shape(
            AnnotationKind::Arrow,
            "Regarder ici",
            &[(50.0, 50.0), (80.0, 90.0)],
        ),
        shape(
            AnnotationKind::Polyline,
            "Trajet",
            &[(10.0, 10.0), (40.0, 50.0), (70.0, 10.0), (72.5, 3.0)],
        ),
        shape(
            AnnotationKind::Angle,
            "Angle",
            &[(130.0, 110.0), (100.0, 100.0), (110.0, 140.0)],
        ),
        shape(
            AnnotationKind::CobbAngle,
            "Cobb",
            &[(10.0, 210.0), (90.0, 250.0), (10.0, 250.0), (90.0, 215.0)],
        ),
        Shape {
            probe: 42.0,
            ..shape(AnnotationKind::Probe, "Sonde", &[(256.5, 300.5)])
        },
        Shape {
            stats: Some(stats(41.37, 12.25, -3.0, 88.0)),
            ..shape(
                AnnotationKind::RectangleRoi,
                "Rectangle",
                &[(260.0, 150.0), (200.0, 190.0)],
            )
        },
        Shape {
            stats: Some(stats(-512.125, 30.5, -620.0, -401.0)),
            ..shape(
                AnnotationKind::EllipseRoi,
                "Ellipse",
                &[(300.0, 300.0), (340.0, 360.0)],
            )
        },
        Shape {
            stats: Some(stats(1000.5, 4.75, 990.0, 1012.0)),
            ..shape(
                AnnotationKind::PolygonRoi,
                "Polygone",
                &[(400.0, 100.0), (450.0, 110.0), (430.0, 160.0)],
            )
        },
        Shape {
            stats: Some(stats(299.875, 1.5, 296.0, 303.0)),
            ..shape(
                AnnotationKind::FreehandRoi,
                "Main levée",
                &[
                    (300.0, 50.0),
                    (320.5, 48.25),
                    (340.0, 60.0),
                    (338.0, 85.5),
                    (315.0, 90.0),
                    (298.0, 72.0),
                ],
            )
        },
    ]
}

/// Measured value of a shape whose plane coordinates are `scale` mm apart.
fn measurement(shape: &Shape, scale: f64) -> Measurement {
    let p = &shape.points;
    match shape.kind {
        AnnotationKind::Length | AnnotationKind::Arrow | AnnotationKind::Polyline => {
            Measurement::Length(path_length(p) * scale)
        }
        AnnotationKind::Angle => Measurement::Angle(angle(p[0], p[1], p[2])),
        AnnotationKind::CobbAngle => Measurement::Angle(cobb(p)),
        AnnotationKind::Probe => Measurement::Probe {
            value: shape.probe,
            col: p[0].0 as usize,
            row: p[0].1 as usize,
        },
        AnnotationKind::RectangleRoi | AnnotationKind::EllipseRoi => {
            let (w, h) = ((p[1].0 - p[0].0).abs(), (p[1].1 - p[0].1).abs());
            let area = if shape.kind == AnnotationKind::EllipseRoi {
                std::f64::consts::PI * w * h / 4.0
            } else {
                w * h
            };
            Measurement::Roi(RoiStats {
                area_mm2: area * scale * scale,
                ..shape.stats.clone().expect("statistics")
            })
        }
        AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi => Measurement::Roi(RoiStats {
            area_mm2: shoelace(p) * scale * scale,
            ..shape.stats.clone().expect("statistics")
        }),
    }
}

/// Graphic type and plane points of coordinate items.
type Sets = Vec<(&'static str, Vec<(f64, f64)>)>;

/// Template, graphic type and plane points of each coordinate item a kind
/// is written with (decision 1 of the plan): open shapes under their NUM
/// (TID 1501), closed regions and probes as the group's region (TID 1410).
/// `in_3d`: on an MPR plane, where a closed outline is a POLYGON.
fn coordinate_sets(shape: &Shape, in_3d: bool) -> (bool, Sets) {
    let p = &shape.points;
    let outline = if in_3d { "POLYGON" } else { "POLYLINE" };
    match shape.kind {
        AnnotationKind::Length
        | AnnotationKind::Arrow
        | AnnotationKind::Polyline
        | AnnotationKind::Angle => (false, vec![("POLYLINE", p.clone())]),
        AnnotationKind::CobbAngle => (
            false,
            vec![("POLYLINE", p[..2].to_vec()), ("POLYLINE", p[2..].to_vec())],
        ),
        AnnotationKind::Probe => (true, vec![("POINT", p.clone())]),
        AnnotationKind::RectangleRoi => (true, vec![(outline, rectangle_outline(p[0], p[1]))]),
        AnnotationKind::EllipseRoi => (true, vec![("ELLIPSE", ellipse_axes(p[0], p[1]))]),
        AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi => {
            (true, vec![(outline, closed(p))])
        }
    }
}

/// The NUMs a shape's group should hold, without coordinates.
fn shape_nums(
    shape: &Shape,
    m: &Measurement,
    unit: &str,
    probe: Option<((&str, &str), &str)>,
) -> Vec<Value> {
    match (shape.kind, m) {
        (AnnotationKind::CobbAngle, Measurement::Angle(a)) => vec![num(COBB, *a, "deg")],
        (_, Measurement::Angle(a)) => vec![num(ANGLE, *a, "deg")],
        (_, Measurement::Length(l)) => vec![num(LENGTH, *l, "mm")],
        (_, Measurement::Roi(stats)) => roi_nums(stats, unit),
        (_, Measurement::Probe { value, .. }) => probe
            .map(|(concept, unit)| vec![num(concept, *value, unit)])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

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

/// A record and what its group should hold.
struct Case {
    record: AnnotationRecord,
    expected: Value,
}

struct Builder {
    cases: Vec<Case>,
}

impl Builder {
    fn tracking_uid(&self) -> String {
        uid(&format!("100.{}", self.cases.len() + 1))
    }

    /// Adds `record` (its tracking UID set here) and the group it should
    /// give: template, region or NUM coordinates, NUMs, MPR plane.
    fn push(
        &mut self,
        mut record: AnnotationRecord,
        planar: bool,
        coordinates: Vec<Value>,
        mut nums: Vec<Value>,
        mpr_plane: Option<&MprPlaneRef>,
    ) {
        let tracking_uid = self.tracking_uid();
        record.tracking_uid = Some(tracking_uid.clone());
        let region = if planar {
            assert_eq!(coordinates.len(), 1, "one region per TID 1410 group");
            coordinates.into_iter().next()
        } else {
            let first = nums.first_mut().expect("an open shape has its NUM");
            first["coordinates"] = Value::Array(coordinates);
            None
        };
        nums.extend(record.functional.iter().flat_map(functional_nums));
        let expected = json!({
            "tracking_identifier": format!("oxideviewer:{}", kind_name(record.kind)),
            "tracking_uid": tracking_uid,
            "template": if planar { "planar_roi" } else { "measurement" },
            "comment": record.label,
            "region": region,
            "measurements": nums,
            "mpr_plane": mpr_plane.map(|p| json!({
                "base": p.base_series_uid,
                "plane": p.plane_name,
                "normal": [p.normal.x, p.normal.y, p.normal.z],
                "right": [p.right.x, p.right.y, p.right.z],
                "down": [p.down.x, p.down.y, p.down.z],
            })),
        });
        self.cases.push(Case { record, expected });
    }
}

fn record(
    kind: AnnotationKind,
    label: &str,
    region: RegionRef,
    points: RecordPoints,
    measurement: Measurement,
    modality: &str,
    value_units: Option<&str>,
) -> AnnotationRecord {
    AnnotationRecord {
        kind,
        label: label.into(),
        region,
        points,
        measurement: Some(measurement),
        calibrated: true,
        modality: modality.into(),
        value_units: value_units.map(str::to_owned),
        dose_type: None,
        functional: Vec::new(),
        tracking_uid: None,
    }
}

fn main() {
    let dir = std::path::PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("usage: measurement_fixture <dir>"),
    );
    let study = uid("1");
    let frame_of_reference = uid("2");
    let ct = source("10", "10.1", CT_CLASS, Vec::new());
    let ct2 = source("10", "10.2", CT_CLASS, Vec::new());
    let mr = source("11", "11.1", MR_CLASS, Vec::new());
    let pt = source("12", "12.1", PT_CLASS, Vec::new());
    let dose = source("13", "13.1", RTDOSE_CLASS, vec![DOSE_FRAME]);
    let dose_error = source("14", "14.1", RTDOSE_CLASS, vec![DOSE_FRAME]);
    let capture = source("15", "15.1", SC_CLASS, Vec::new());
    let meta = InstanceMeta::from_json(
        &DicomJson::from_value(json!({
            "0020000D": {"vr": "UI", "Value": [study]},
            "0020000E": {"vr": "UI", "Value": [ct.series]},
            "00080018": {"vr": "UI", "Value": [ct.image.sop_instance_uid]},
            "00080016": {"vr": "UI", "Value": [CT_CLASS]},
            "00200052": {"vr": "UI", "Value": [frame_of_reference]},
            "00080060": {"vr": "CS", "Value": ["CT"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Phantom^OxideViewer"}]},
            "00100020": {"vr": "LO", "Value": ["OXIDEVIEWER-MEASUREMENTS"]},
            "00080020": {"vr": "DA", "Value": ["20261120"]},
            "00080030": {"vr": "TM", "Value": ["101500"]},
        }))
        .expect("object"),
    )
    .expect("instance");

    let mut builder = Builder { cases: Vec::new() };
    let image_region = |s: &Source| RegionRef::Image(s.image.clone());

    // The ten kinds on a native CT slice.
    for shape in shapes() {
        let m = measurement(&shape, SPACING);
        let (planar, sets) = coordinate_sets(&shape, false);
        let coordinates = sets.iter().map(|(g, p)| scoord(g, p, &ct.image)).collect();
        let nums = shape_nums(&shape, &m, "[hnsf'U]", Some((ATTENUATION, "[hnsf'U]")));
        let r = record(
            shape.kind,
            shape.label,
            image_region(&ct),
            RecordPoints::Image(shape.points.clone()),
            m,
            "CT",
            Some("HU"),
        );
        builder.push(r, planar, coordinates, nums, None);
    }

    // The ten kinds on a coronal MPR plane of the CT, in patient space.
    let right = Vec3::new(1.0, 0.0, 0.0);
    let down = Vec3::new(0.0, 0.0, -1.0);
    let plane = MprPlaneRef {
        base_series_uid: ct.series.clone(),
        plane_name: "Coronal".into(),
        normal: right.cross(down),
        right,
        down,
    };
    let origin = Vec3::new(-89.6, 12.5, 40.0);
    let on_plane =
        |&(u, v): &(f64, f64)| origin + right.scale(u * SPACING) + down.scale(v * SPACING);
    for shape in shapes() {
        let m = measurement(&shape, SPACING);
        let (planar, sets) = coordinate_sets(&shape, true);
        let coordinates = sets
            .iter()
            .map(|(g, p)| {
                let points: Vec<Vec3> = p.iter().map(on_plane).collect();
                scoord3d(g, &points, &frame_of_reference)
            })
            .collect();
        let nums = shape_nums(&shape, &m, "[hnsf'U]", Some((ATTENUATION, "[hnsf'U]")));
        let r = record(
            shape.kind,
            &format!("{} (MPR)", shape.label),
            RegionRef::Patient {
                frame_of_reference_uid: frame_of_reference.clone(),
                plane: Some(plane.clone()),
            },
            RecordPoints::Patient(shape.points.iter().map(on_plane).collect()),
            m,
            "CT",
            Some("HU"),
        );
        builder.push(r, planar, coordinates, nums, Some(&plane));
    }

    // Closed regions on the second CT slice with PET and dose statistics.
    let functional_cases = [
        (
            AnnotationKind::EllipseRoi,
            "Fixation",
            vec![(120.0, 220.0), (180.0, 250.0)],
            FunctionalStats {
                quantity: FunctionalQuantity::Suvbw,
                stats: VolumeStats {
                    min: 0.912,
                    max: 4.375,
                    mean: 2.731_806_25,
                    std_dev: 0.6180339887,
                    voxels: 57,
                },
                source: pt.image.clone(),
            },
        ),
        (
            AnnotationKind::PolygonRoi,
            "Dose cible",
            vec![
                (200.0, 200.0),
                (260.0, 205.0),
                (250.0, 262.0),
                (195.0, 255.0),
            ],
            FunctionalStats {
                quantity: FunctionalQuantity::Dose,
                stats: VolumeStats {
                    min: 58.25,
                    max: 66.0,
                    mean: 63.123456789,
                    std_dev: 1.427_683_91,
                    voxels: 312,
                },
                source: dose.image.clone(),
            },
        ),
        (
            AnnotationKind::PolygonRoi,
            "Écart de dose",
            vec![(300.0, 200.0), (340.0, 200.0), (320.0, 240.0)],
            FunctionalStats {
                quantity: FunctionalQuantity::DoseError,
                stats: VolumeStats {
                    min: -1.5,
                    max: 1.5,
                    mean: 0.25,
                    std_dev: 0.9,
                    voxels: 80,
                },
                source: dose_error.image.clone(),
            },
        ),
    ];
    for (kind, label, points, functional) in functional_cases {
        let shape = Shape {
            kind,
            label,
            points,
            stats: Some(RoiStats {
                area_mm2: 0.0,
                pixels: 250,
                mean: 35.5,
                std_dev: 8.25,
                min: 12.0,
                max: 61.0,
            }),
            probe: 0.0,
        };
        let m = measurement(&shape, SPACING);
        let (planar, sets) = coordinate_sets(&shape, false);
        let coordinates = sets.iter().map(|(g, p)| scoord(g, p, &ct2.image)).collect();
        let nums = shape_nums(&shape, &m, "[hnsf'U]", None);
        let mut r = record(
            kind,
            label,
            image_region(&ct2),
            RecordPoints::Image(shape.points.clone()),
            m,
            "CT",
            Some("HU"),
        );
        r.functional = vec![functional];
        builder.push(r, planar, coordinates, nums, None);
    }

    // A length on an image without geometry: an open TID 1410 region, no NUM.
    let uncalibrated = vec![(12.0, 30.5), (140.25, 96.0)];
    let mut r = record(
        AnnotationKind::Length,
        "Sans étalonnage",
        image_region(&capture),
        RecordPoints::Image(uncalibrated.clone()),
        Measurement::Length(path_length(&uncalibrated)),
        "OT",
        None,
    );
    r.calibrated = false;
    builder.push(
        r,
        true,
        vec![scoord("POLYLINE", &uncalibrated, &capture.image)],
        Vec::new(),
        None,
    );

    // Probes on a PET (Bq/ml), an RT Dose frame (Gy) and an MR (no units).
    let probes = [
        (&pt, "PT", Some("BQML"), 12345.678, (ACTIVITY, "Bq/ml")),
        (&dose, "RTDOSE", Some("GY"), 61.875, (ABSORBED_DOSE, "Gy")),
        (&mr, "MR", None, 1187.5, (MR_SIGNAL, "1")),
    ];
    for (s, modality, units, value, (concept, unit)) in probes {
        let point = vec![(32.5, 40.25)];
        let r = record(
            AnnotationKind::Probe,
            &format!("Sonde {modality}"),
            image_region(s),
            RecordPoints::Image(point.clone()),
            Measurement::Probe {
                value,
                col: 32,
                row: 40,
            },
            modality,
            units,
        );
        builder.push(
            r,
            true,
            vec![scoord("POINT", &point, &s.image)],
            vec![num(concept, value, unit)],
            None,
        );
    }

    // The report: groups, image library, evidence of every source.
    let groups = builder
        .cases
        .iter()
        .map(|c| annotation_group(&c.record).expect("group"))
        .collect();
    let mut images: Vec<ImageRef> = Vec::new();
    for image in builder.cases.iter().flat_map(|c| c.record.images()) {
        if !images.contains(&image) {
            images.push(image);
        }
    }
    let root = measurement_report(Some("Fixture^OxideViewer"), &images, groups);
    let sources = [&ct, &ct2, &mr, &pt, &dose, &dose_error, &capture];
    let evidence: Vec<Evidence> = sources
        .iter()
        .map(|s| Evidence {
            study_uid: study.clone(),
            series_uid: s.series.clone(),
            sop_class_uid: s.image.sop_class_uid.clone(),
            sop_instance_uid: s.image.sop_instance_uid.clone(),
        })
        .collect();
    let options = SrOptions {
        series_description: "Mesures (fixture)".into(),
        series_number: 9002,
        ..SrOptions::default()
    };
    let encoded = encode_sr(&root, &meta, &evidence, &options).expect("SR");
    std::fs::create_dir_all(&dir).expect("output directory");
    std::fs::write(dir.join("measurements.dcm"), &encoded.part10).expect("write measurements.dcm");

    let expected = json!({
        "sop_class_uid": COMPREHENSIVE_3D_SR,
        "sop_instance_uid": encoded.sop_uid,
        "study_instance_uid": study,
        "evidence": sources.iter().map(|s| &s.image.sop_instance_uid).collect::<Vec<_>>(),
        "groups": builder.cases.iter().map(|c| &c.expected).collect::<Vec<_>>(),
    });
    std::fs::write(
        dir.join("expected.json"),
        serde_json::to_string_pretty(&expected).expect("JSON"),
    )
    .expect("write expected.json");
    println!("{}", dir.join("measurements.dcm").display());
}
