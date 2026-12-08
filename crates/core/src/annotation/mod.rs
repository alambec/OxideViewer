//! Annotations (points in patient space), measurements and hit-testing.

use serde::{Deserialize, Serialize};

use crate::geometry::{ImagePlane, Vec3};

pub mod roi;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnnotationKind {
    /// Two points.
    Length,
    /// Three points, the vertex in the middle.
    Angle,
    /// Two opposite corners of the bounding box.
    EllipseRoi,
    /// Two opposite corners.
    RectangleRoi,
    /// One point.
    Probe,
    /// Tail then head; the label is the text.
    Arrow,
    // New kinds go last: drafts store the kind by name, older ones stay readable.
    /// Four points: the first segment, then the second.
    CobbAngle,
    /// Three or more vertices of a closed outline (first not repeated).
    PolygonRoi,
    /// A closed outline drawn by hand, simplified (`roi::simplify_ring`).
    FreehandRoi,
    /// Two or more points of an open line.
    Polyline,
}

impl AnnotationKind {
    /// Whether each point is a handle the user may drag; a freehand region
    /// has none and moves whole, grabbed by its outline (`roi::hit_outline`).
    pub fn has_vertex_handles(self) -> bool {
        self != AnnotationKind::FreehandRoi
    }

    /// Whether the kind is a closed region with pixel statistics.
    pub fn is_region(self) -> bool {
        matches!(
            self,
            AnnotationKind::EllipseRoi
                | AnnotationKind::RectangleRoi
                | AnnotationKind::PolygonRoi
                | AnnotationKind::FreehandRoi
        )
    }
}

/// A user annotation; points are in patient space (mm, LPS).
///
/// Fields added after the first drafts are `serde(default)`: a draft
/// written before them still reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u32,
    pub kind: AnnotationKind,
    pub series_uid: String,
    /// Instance and 1-based frame the annotation was drawn on.
    pub sop_uid: String,
    pub frame: u32,
    /// Index of that frame in the displayed stack.
    pub slice: usize,
    pub points: Vec<Vec3>,
    pub label: String,
    /// Tracking UID of its measurement group, created at its first report
    /// and kept (read back from a report): every report of the same
    /// measurement carries the same UID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_uid: Option<String>,
    /// The MPR plane it was drawn on (or read back on). With a native
    /// `series_uid` it is not on a slice of that series but on this plane
    /// of its volume, shown on any coplanar image ([`on_plane`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpr_plane: Option<MprPlaneRef>,
    /// Read back from a report but placed on no image of the study, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unplaced: Option<Unplaced>,
    /// Study of its source series (BF-06), set when it is drawn; `None` in
    /// drafts written before several studies could be open, and resolved
    /// then from its series ([`crate::comparison::annotation_study`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub study_uid: Option<String>,
}

impl Default for Annotation {
    fn default() -> Self {
        Annotation {
            id: 0,
            kind: AnnotationKind::Length,
            series_uid: String::new(),
            sop_uid: String::new(),
            frame: 1,
            slice: 0,
            points: Vec::new(),
            label: String::new(),
            tracking_uid: None,
            mpr_plane: None,
            unplaced: None,
            study_uid: None,
        }
    }
}

impl Annotation {
    /// Whether it lies on an MPR plane of its native series rather than on
    /// one of its slices (read back while the MPR of that series is closed).
    pub fn is_off_slice(&self) -> bool {
        self.unplaced.is_some()
            || (self.mpr_plane.is_some() && !self.series_uid.starts_with("mpr:"))
    }
}

/// The MPR plane a measurement was drawn on, by its vectors (an orthogonal
/// grid plane or an oblique one alike).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MprPlaneRef {
    /// Series the volume was built from.
    pub base_series_uid: String,
    /// `Axial`, `Coronal`, `Sagittal`, or the name of another orientation.
    pub plane_name: String,
    /// Unit normal of the plane (patient space).
    pub normal: Vec3,
    /// Unit direction of the image rows (left → right of the image).
    pub right: Vec3,
    /// Unit direction of the image columns (top → bottom of the image).
    pub down: Vec3,
}

/// Why a measurement read back from a report is placed on no image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unplaced {
    /// No image series of the study is in its frame of reference.
    NoSeries,
    /// No slice of its frame of reference is coplanar with it, and its
    /// points do not span a plane (fewer than 3, or aligned).
    NoPlane,
    /// Its plane crosses no series of its frame of reference.
    Outside,
}

/// Largest angle between the normal of an MPR measurement and that of an
/// image it is shown on (decision 3 of BF-05: 0.1°).
pub const COPLANAR_DEGREES: f64 = 0.1;

/// Distance (mm) from `plane` of the points' centroid; `None` without points.
fn centroid_distance(points: &[Vec3], plane: &ImagePlane) -> Option<f64> {
    let c = centroid(points)?;
    Some((c - plane.position).dot(plane.normal()).abs())
}

/// Mean of `points`; `None` without points or with a non-finite one.
pub fn centroid(points: &[Vec3]) -> Option<Vec3> {
    if points.is_empty() {
        return None;
    }
    let n = points.len() as f64;
    let sum = points.iter().fold(Vec3::default(), |s, &p| s + p);
    let c = sum.scale(1.0 / n);
    (c.x.is_finite() && c.y.is_finite() && c.z.is_finite()).then_some(c)
}

/// Whether `a`, drawn on an MPR plane, lies on the image `plane`: normals
/// within [`COPLANAR_DEGREES`], its centroid at most `half_step` mm away.
/// Without an MPR plane: every point at most `half_step` away (a
/// measurement read from another software, its plane unknown).
pub fn on_plane(a: &Annotation, plane: &ImagePlane, half_step: f64) -> bool {
    let normal = plane.normal();
    match &a.mpr_plane {
        Some(p) => {
            let (u, v) = (p.normal, normal);
            let cos = u.dot(v) / (u.norm() * v.norm());
            cos.abs() >= COPLANAR_DEGREES.to_radians().cos()
                && centroid_distance(&a.points, plane).is_some_and(|d| d <= half_step)
        }
        None => {
            !a.points.is_empty()
                && a.points
                    .iter()
                    .all(|&q| (q - plane.position).dot(normal).abs() <= half_step)
        }
    }
}

/// Unit normal of the plane through `points` if they span one: the first
/// point, the farthest from it, and the farthest from their line.
pub fn plane_normal(points: &[Vec3]) -> Option<Vec3> {
    let &p0 = points.first()?;
    let far = |from: &dyn Fn(Vec3) -> f64| {
        points
            .iter()
            .copied()
            .max_by(|a, b| from(*a).total_cmp(&from(*b)))
    };
    let p1 = far(&|q| (q - p0).norm())?;
    let axis = p1 - p0;
    if axis.norm().is_nan() || axis.norm() <= 1e-6 {
        return None;
    }
    let off_axis = |q: Vec3| axis.cross(q - p0).norm();
    let p2 = far(&off_axis)?;
    let n = axis.cross(p2 - p0);
    // Aligned within a micrometre over the measurement's extent.
    (n.norm() / axis.norm() > 1e-3).then(|| n.scale(1.0 / n.norm()))
}

/// Patient-space point of a continuous image point (pixel `(c, r)` covers
/// `[c, c+1) × [r, r+1)`). Without geometry the image plane is used as is.
pub fn image_to_world(plane: Option<&ImagePlane>, p: (f64, f64)) -> Vec3 {
    match plane {
        // pixel_to_world addresses pixel centres; continuous coordinates are offset by half a pixel.
        Some(plane) => plane.pixel_to_world(p.0 - 0.5, p.1 - 0.5),
        None => Vec3::new(p.0, p.1, 0.0),
    }
}

/// Continuous image point of a patient-space point projected on the plane.
pub fn world_to_image(plane: Option<&ImagePlane>, w: Vec3) -> (f64, f64) {
    match plane {
        Some(plane) => {
            let d = w - plane.position;
            (
                d.dot(plane.row_cosines) / plane.col_spacing + 0.5,
                d.dot(plane.col_cosines) / plane.row_spacing + 0.5,
            )
        }
        None => (w.x, w.y),
    }
}

/// Statistics of the modality values inside a region.
#[derive(Debug, Clone, PartialEq)]
pub struct RoiStats {
    /// Geometric area of the shape (mm², or px² without geometry).
    pub area_mm2: f64,
    /// Pixels whose centre is inside the shape and the image.
    pub pixels: usize,
    pub mean: f64,
    /// Population standard deviation.
    pub std_dev: f64,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Measurement {
    Length(f64),
    Angle(f64),
    Roi(RoiStats),
    Probe { value: f64, col: usize, row: usize },
    None,
}

fn spacing(plane: Option<&ImagePlane>) -> (f64, f64) {
    plane.map_or((1.0, 1.0), |p| (p.col_spacing, p.row_spacing))
}

/// Pixels `(col, row)` of an image of `cols × rows` whose centre is inside
/// the ellipse or rectangle with opposite corners `a` and `b` (continuous
/// image coordinates).
fn shape_pixels(
    a: (f64, f64),
    b: (f64, f64),
    ellipse: bool,
    cols: u32,
    rows: u32,
) -> Vec<(u32, u32)> {
    let (lo, hi) = ((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1)));
    let (w, h) = (hi.0 - lo.0, hi.1 - lo.1);
    let center = ((lo.0 + hi.0) / 2.0, (lo.1 + hi.1) / 2.0);
    let inside = |c: f64, r: f64| {
        if ellipse {
            let dx = (c - center.0) / (w / 2.0);
            let dy = (r - center.1) / (h / 2.0);
            w > 0.0 && h > 0.0 && dx * dx + dy * dy <= 1.0
        } else {
            (lo.0..=hi.0).contains(&c) && (lo.1..=hi.1).contains(&r)
        }
    };
    let first = |v: f64| (v - 0.5).ceil().max(0.0) as u32;
    let (c0, r0) = (first(lo.0), first(lo.1));
    let c1 = ((hi.0 - 0.5).floor() + 1.0).clamp(0.0, f64::from(cols)) as u32;
    let r1 = ((hi.1 - 0.5).floor() + 1.0).clamp(0.0, f64::from(rows)) as u32;
    let mut pixels = Vec::new();
    for r in r0..r1 {
        for c in c0..c1 {
            if inside(f64::from(c) + 0.5, f64::from(r) + 0.5) {
                pixels.push((c, r));
            }
        }
    }
    pixels
}

/// Pixels of an image of `cols × rows` inside a closed region (ellipse,
/// rectangle, polygon, freehand; empty for other annotations), as used by
/// its statistics.
pub fn roi_pixels(
    a: &Annotation,
    plane: Option<&ImagePlane>,
    cols: u32,
    rows: u32,
) -> Vec<(u32, u32)> {
    let image: Vec<(f64, f64)> = a.points.iter().map(|&w| world_to_image(plane, w)).collect();
    match (a.kind, image.as_slice()) {
        (AnnotationKind::EllipseRoi, [p, q]) => shape_pixels(*p, *q, true, cols, rows),
        (AnnotationKind::RectangleRoi, [p, q]) => shape_pixels(*p, *q, false, cols, rows),
        (AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi, _) => {
            roi::closed_pixels(&image, cols, rows)
        }
        _ => Vec::new(),
    }
}

impl Measurement {
    /// The same measurement with its values (probe, ROI statistics)
    /// multiplied by `k`; lengths, angles and areas are unchanged.
    pub fn scaled(&self, k: f64) -> Measurement {
        match self {
            Measurement::Roi(s) => Measurement::Roi(RoiStats {
                mean: s.mean * k,
                std_dev: s.std_dev * k.abs(),
                min: (s.min * k).min(s.max * k),
                max: (s.min * k).max(s.max * k),
                ..s.clone()
            }),
            Measurement::Probe { value, col, row } => Measurement::Probe {
                value: value * k,
                col: *col,
                row: *row,
            },
            other => other.clone(),
        }
    }
}

/// Area of the ellipse or rectangle with opposite corners `a` and `b`.
fn box_area_mm2(a: (f64, f64), b: (f64, f64), ellipse: bool, plane: Option<&ImagePlane>) -> f64 {
    let (w, h) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
    let (sx, sy) = spacing(plane);
    if ellipse {
        std::f64::consts::PI * (w / 2.0 * sx) * (h / 2.0 * sy)
    } else {
        w * sx * h * sy
    }
}

/// Statistics of the modality values of `pixels` (`values` of an image of
/// `cols` columns), for a region of `area_mm2`.
fn roi_stats(area_mm2: f64, pixels: &[(u32, u32)], values: Option<(&[f32], u32)>) -> RoiStats {
    let samples: Vec<f64> = match values {
        Some((data, cols)) => pixels
            .iter()
            .filter_map(|&(c, r)| data.get(r as usize * cols as usize + c as usize))
            .map(|&v| f64::from(v))
            .collect(),
        None => Vec::new(),
    };
    let n = samples.len();
    let mean = if n == 0 {
        0.0
    } else {
        samples.iter().sum::<f64>() / n as f64
    };
    let variance = if n == 0 {
        0.0
    } else {
        samples.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64
    };
    RoiStats {
        area_mm2,
        pixels: n,
        mean,
        std_dev: variance.sqrt(),
        min: if n == 0 {
            0.0
        } else {
            samples.iter().copied().fold(f64::INFINITY, f64::min)
        },
        max: if n == 0 {
            0.0
        } else {
            samples.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        },
    }
}

/// Measurement of an annotation; `values` are the modality values of its
/// frame (`values, columns, rows`), needed for ROI statistics and probes.
pub fn measure(
    a: &Annotation,
    plane: Option<&ImagePlane>,
    values: Option<(&[f32], u32, u32)>,
) -> Measurement {
    let image: Vec<(f64, f64)> = a.points.iter().map(|&w| world_to_image(plane, w)).collect();
    // Without geometry, points live in image space; with it, distances are in mm.
    let distance = |i: usize, j: usize| match plane {
        Some(_) => (a.points[i] - a.points[j]).norm(),
        None => ((image[i].0 - image[j].0).powi(2) + (image[i].1 - image[j].1).powi(2)).sqrt(),
    };
    match (a.kind, image.as_slice()) {
        (AnnotationKind::Length | AnnotationKind::Arrow, [_, _]) => {
            Measurement::Length(distance(0, 1))
        }
        (AnnotationKind::Angle, [_, _, _]) => {
            let (u, v) = (a.points[0] - a.points[1], a.points[2] - a.points[1]);
            let cos = u.dot(v) / (u.norm() * v.norm());
            if cos.is_finite() {
                Measurement::Angle(cos.clamp(-1.0, 1.0).acos().to_degrees())
            } else {
                Measurement::None
            }
        }
        (AnnotationKind::CobbAngle, [_, _, _, _]) => {
            roi::cobb_angle(&image, &a.points).map_or(Measurement::None, Measurement::Angle)
        }
        (AnnotationKind::Polyline, _) => {
            // Without geometry the points are image coordinates: pixels.
            roi::polyline_length(&a.points).map_or(Measurement::None, Measurement::Length)
        }
        (AnnotationKind::EllipseRoi | AnnotationKind::RectangleRoi, [p, q]) => {
            let ellipse = a.kind == AnnotationKind::EllipseRoi;
            let pixels = values.map_or_else(Vec::new, |(_, cols, rows)| {
                shape_pixels(*p, *q, ellipse, cols, rows)
            });
            let area = box_area_mm2(*p, *q, ellipse, plane);
            Measurement::Roi(roi_stats(area, &pixels, values.map(|(d, c, _)| (d, c))))
        }
        (AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi, _) if image.len() >= 3 => {
            let pixels = values.map_or_else(Vec::new, |(_, cols, rows)| {
                roi::closed_pixels(&image, cols, rows)
            });
            let area = roi::closed_area_mm2(&image, plane);
            Measurement::Roi(roi_stats(area, &pixels, values.map(|(d, c, _)| (d, c))))
        }
        (AnnotationKind::Probe, [p]) => {
            let Some((data, cols, rows)) = values else {
                return Measurement::None;
            };
            if p.0 < 0.0 || p.1 < 0.0 || p.0 >= f64::from(cols) || p.1 >= f64::from(rows) {
                return Measurement::None;
            }
            let (col, row) = (p.0 as usize, p.1 as usize);
            data.get(row * cols as usize + col)
                .map_or(Measurement::None, |&v| Measurement::Probe {
                    value: f64::from(v),
                    col,
                    row,
                })
        }
        _ => Measurement::None,
    }
}

fn format_value(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn with_unit(text: String, unit: &str) -> String {
    if unit.is_empty() {
        text
    } else {
        format!("{text} {unit}")
    }
}

/// Words of a measurement label, in the reader's language (the viewer
/// translates them; the core only knows `FRENCH`, for its tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasureWords {
    /// Before an area: « A ».
    pub area: &'static str,
    /// Before a mean: « moy ».
    pub mean: &'static str,
    pub min: &'static str,
    pub max: &'static str,
    /// Before a Cobb angle: « Cobb ».
    pub cobb: &'static str,
    /// After the number of segments of a polyline: one, several.
    pub segment: &'static str,
    pub segments: &'static str,
    /// After the values of a region or a probe measured on the central plane of a thick
    /// image (BF-04): « plan central ».
    pub central_plane: &'static str,
}

impl MeasureWords {
    pub const FRENCH: MeasureWords = MeasureWords {
        area: "A",
        mean: "moy",
        min: "min",
        max: "max",
        cobb: "Cobb",
        segment: "segment",
        segments: "segments",
        central_plane: "plan central",
    };
}

/// Text of a measurement. `unit` is the modality value unit (`HU` for CT);
/// `calibrated` is false for images without geometry.
pub fn format_measurement(
    m: &Measurement,
    unit: &str,
    calibrated: bool,
    words: &MeasureWords,
) -> String {
    let length_unit = if calibrated { "mm" } else { "px" };
    match m {
        Measurement::Length(l) => format!("{l:.1} {length_unit}"),
        Measurement::Angle(d) => format!("{d:.1}°"),
        Measurement::Roi(s) => {
            let area = if calibrated && s.area_mm2 >= 100.0 {
                format!("{:.1} cm²", s.area_mm2 / 100.0)
            } else {
                format!("{:.1} {length_unit}²", s.area_mm2)
            };
            let MeasureWords {
                area: a,
                mean,
                min,
                max,
                ..
            } = words;
            // No pixel inside (or values not available): no statistics, not zeros.
            if s.pixels == 0 {
                return format!("{a} {area} · {mean} —");
            }
            format!(
                "{a} {area} · {mean} {} · {min} {} · {max} {}",
                with_unit(format!("{:.1} ± {:.1}", s.mean, s.std_dev), unit),
                format_value(s.min),
                format_value(s.max),
            )
        }
        Measurement::Probe { value, .. } => with_unit(format_value(*value), unit),
        Measurement::None => String::new(),
    }
}

/// Text shown next to annotation `a` measuring `m`: `format_measurement`,
/// a Cobb angle named (« Cobb 53.1° ») and a polyline with its segments
/// (« 123.4 mm (3 segments) »).
pub fn measurement_label(
    a: &Annotation,
    m: &Measurement,
    unit: &str,
    calibrated: bool,
    words: &MeasureWords,
) -> String {
    let text = format_measurement(m, unit, calibrated, words);
    if text.is_empty() {
        return text;
    }
    match a.kind {
        AnnotationKind::CobbAngle => format!("{} {text}", words.cobb),
        AnnotationKind::Polyline => match roi::polyline_segments(&a.points) {
            1 => format!("{text} (1 {})", words.segment),
            n => format!("{text} ({n} {})", words.segments),
        },
        _ => text,
    }
}

/// Whether a just-drawn annotation is too small to mean anything: a
/// two-point shape shorter than half a pixel, a ROI flat on one axis, an
/// angle or Cobb angle with an empty arm, a polyline shorter than half a
/// pixel, or a closed outline of less than a quarter of a pixel.
pub fn is_degenerate(a: &Annotation, plane: Option<&ImagePlane>) -> bool {
    let p: Vec<(f64, f64)> = a.points.iter().map(|&w| world_to_image(plane, w)).collect();
    let short =
        |i: usize, j: usize| ((p[i].0 - p[j].0).powi(2) + (p[i].1 - p[j].1).powi(2)).sqrt() < 0.5;
    match (a.kind, p.len()) {
        (AnnotationKind::Length | AnnotationKind::Arrow, 2) => short(0, 1),
        (AnnotationKind::EllipseRoi | AnnotationKind::RectangleRoi, 2) => {
            (p[0].0 - p[1].0).abs() < 0.5 || (p[0].1 - p[1].1).abs() < 0.5
        }
        (AnnotationKind::Angle, 3) => short(0, 1) || short(1, 2),
        (AnnotationKind::Angle, 2) => short(0, 1),
        (AnnotationKind::CobbAngle, 4) => short(0, 1) || short(2, 3),
        (AnnotationKind::CobbAngle, 2) => short(0, 1),
        (AnnotationKind::Polyline, n) if n >= 2 => {
            let length: f64 = p
                .windows(2)
                .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
                .sum();
            length.is_nan() || length < 0.5
        }
        (AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi, n) if n >= 3 => {
            roi::closed_is_degenerate(&p)
        }
        (AnnotationKind::Probe, 1) => false,
        _ => true,
    }
}

/// Index of the handle closest to `at` within `tolerance` (screen pixels).
pub fn hit_handle(points_screen: &[(f64, f64)], at: (f64, f64), tolerance: f64) -> Option<usize> {
    points_screen
        .iter()
        .enumerate()
        .map(|(i, p)| (i, ((p.0 - at.0).powi(2) + (p.1 - at.1).powi(2)).sqrt()))
        .filter(|(_, d)| *d <= tolerance)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane() -> ImagePlane {
        ImagePlane {
            position: Vec3::new(-10.0, -20.0, 5.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 0.5,
            col_spacing: 0.8,
            slice_thickness: None,
        }
    }

    fn annotation(
        kind: AnnotationKind,
        plane: Option<&ImagePlane>,
        points: &[(f64, f64)],
    ) -> Annotation {
        Annotation {
            id: 1,
            kind,
            series_uid: "s".into(),
            sop_uid: "i".into(),
            frame: 1,
            slice: 0,
            points: points.iter().map(|&p| image_to_world(plane, p)).collect(),
            label: String::new(),
            ..Default::default()
        }
    }

    /// 10×10 image whose value is the column index.
    fn ramp() -> Vec<f32> {
        (0..100).map(|i| (i % 10) as f32).collect()
    }

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    #[test]
    fn world_image_roundtrip() {
        let p = (2.5, 3.25);
        assert!(close(
            world_to_image(Some(&plane()), image_to_world(Some(&plane()), p)),
            p
        ));
        let oblique = ImagePlane {
            row_cosines: Vec3::new(0.6, 0.8, 0.0),
            col_cosines: Vec3::new(0.0, 0.0, -1.0),
            ..plane()
        };
        assert!(close(
            world_to_image(Some(&oblique), image_to_world(Some(&oblique), p)),
            p
        ));
        assert_eq!(image_to_world(None, p), Vec3::new(2.5, 3.25, 0.0));
        assert!(close(world_to_image(None, Vec3::new(2.5, 3.25, 0.0)), p));
    }

    #[test]
    fn length_and_area_use_pixel_spacing() {
        let p = plane();
        let horizontal = annotation(AnnotationKind::Length, Some(&p), &[(0.0, 0.0), (10.0, 0.0)]);
        let vertical = annotation(AnnotationKind::Length, Some(&p), &[(0.0, 0.0), (0.0, 10.0)]);
        assert!(
            matches!(measure(&horizontal, Some(&p), None), Measurement::Length(l) if (l - 8.0).abs() < 1e-9)
        );
        assert!(
            matches!(measure(&vertical, Some(&p), None), Measurement::Length(l) if (l - 5.0).abs() < 1e-9)
        );
        let rect = annotation(
            AnnotationKind::RectangleRoi,
            Some(&p),
            &[(0.0, 0.0), (10.0, 10.0)],
        );
        let Measurement::Roi(stats) = measure(&rect, Some(&p), None) else {
            panic!()
        };
        assert!((stats.area_mm2 - 40.0).abs() < 1e-9);
        let ellipse = annotation(
            AnnotationKind::EllipseRoi,
            Some(&p),
            &[(0.0, 0.0), (10.0, 10.0)],
        );
        let Measurement::Roi(stats) = measure(&ellipse, Some(&p), None) else {
            panic!()
        };
        assert!((stats.area_mm2 - std::f64::consts::PI * 4.0 * 2.5).abs() < 1e-9);
    }

    #[test]
    fn angle_in_degrees() {
        let a = annotation(
            AnnotationKind::Angle,
            None,
            &[(10.0, 0.0), (0.0, 0.0), (0.0, 10.0)],
        );
        assert!(
            matches!(measure(&a, None, None), Measurement::Angle(d) if (d - 90.0).abs() < 1e-9)
        );
        let b = annotation(
            AnnotationKind::Angle,
            None,
            &[(10.0, 0.0), (0.0, 0.0), (10.0, 10.0)],
        );
        assert!(
            matches!(measure(&b, None, None), Measurement::Angle(d) if (d - 45.0).abs() < 1e-9)
        );
    }

    #[test]
    fn ellipse_stats_on_known_values() {
        let values = ramp();
        let a = annotation(AnnotationKind::EllipseRoi, None, &[(3.0, 3.0), (7.0, 7.0)]);
        let Measurement::Roi(s) = measure(&a, None, Some((&values, 10, 10))) else {
            panic!()
        };
        assert_eq!(s.pixels, 12);
        assert!((s.mean - 4.5).abs() < 1e-9);
        assert_eq!((s.min, s.max), (3.0, 6.0));
        assert!((s.std_dev - (11.0f64 / 12.0).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn rectangle_stats_any_corner_order() {
        let values = ramp();
        let a = annotation(
            AnnotationKind::RectangleRoi,
            None,
            &[(2.0, 2.0), (5.0, 5.0)],
        );
        let b = annotation(
            AnnotationKind::RectangleRoi,
            None,
            &[(5.0, 5.0), (2.0, 2.0)],
        );
        let ma = measure(&a, None, Some((&values, 10, 10)));
        assert_eq!(ma, measure(&b, None, Some((&values, 10, 10))));
        let Measurement::Roi(s) = ma else { panic!() };
        assert_eq!(s.pixels, 9);
        assert!((s.mean - 3.0).abs() < 1e-9);
    }

    #[test]
    fn roi_stats_clip_to_image() {
        let values = ramp();
        let a = annotation(
            AnnotationKind::RectangleRoi,
            None,
            &[(-5.0, -5.0), (2.0, 2.0)],
        );
        let Measurement::Roi(s) = measure(&a, None, Some((&values, 10, 10))) else {
            panic!()
        };
        assert_eq!(s.pixels, 4);
        let outside = annotation(
            AnnotationKind::RectangleRoi,
            None,
            &[(-5.0, -5.0), (-1.0, -1.0)],
        );
        let Measurement::Roi(s) = measure(&outside, None, Some((&values, 10, 10))) else {
            panic!()
        };
        assert_eq!(s.pixels, 0);
    }

    #[test]
    fn probe_reads_pixel_value() {
        let values = ramp();
        let a = annotation(AnnotationKind::Probe, None, &[(3.7, 2.2)]);
        assert_eq!(
            measure(&a, None, Some((&values, 10, 10))),
            Measurement::Probe {
                value: 3.0,
                col: 3,
                row: 2
            }
        );
        let outside = annotation(AnnotationKind::Probe, None, &[(30.0, 2.0)]);
        assert_eq!(
            measure(&outside, None, Some((&values, 10, 10))),
            Measurement::None
        );
    }

    #[test]
    fn format_measurement_units() {
        assert_eq!(
            format_measurement(
                &Measurement::Length(12.34),
                "HU",
                true,
                &MeasureWords::FRENCH
            ),
            "12.3 mm"
        );
        assert_eq!(
            format_measurement(
                &Measurement::Length(12.34),
                "",
                false,
                &MeasureWords::FRENCH
            ),
            "12.3 px"
        );
        assert_eq!(
            format_measurement(&Measurement::Angle(45.0), "", true, &MeasureWords::FRENCH),
            "45.0°"
        );
        let stats = RoiStats {
            area_mm2: 1260.0,
            pixels: 10,
            mean: 40.2,
            std_dev: 3.1,
            min: 30.0,
            max: 55.0,
        };
        assert_eq!(
            format_measurement(
                &Measurement::Roi(stats.clone()),
                "HU",
                true,
                &MeasureWords::FRENCH
            ),
            "A 12.6 cm² · moy 40.2 ± 3.1 HU · min 30 · max 55"
        );
        let small = RoiStats {
            area_mm2: 50.0,
            ..stats
        };
        assert!(
            format_measurement(&Measurement::Roi(small), "", true, &MeasureWords::FRENCH)
                .starts_with("A 50.0 mm² · moy 40.2 ± 3.1 · ")
        );
        assert_eq!(
            format_measurement(
                &Measurement::Probe {
                    value: 300.0,
                    col: 1,
                    row: 2
                },
                "HU",
                true,
                &MeasureWords::FRENCH
            ),
            "300 HU"
        );
        assert_eq!(
            format_measurement(
                &Measurement::Probe {
                    value: 2.26,
                    col: 1,
                    row: 2
                },
                "",
                true,
                &MeasureWords::FRENCH
            ),
            "2.3"
        );
        assert_eq!(
            format_measurement(&Measurement::None, "", true, &MeasureWords::FRENCH),
            ""
        );
    }

    #[test]
    fn format_measurement_uses_the_given_words() {
        const ENGLISH: MeasureWords = MeasureWords {
            area: "A",
            mean: "mean",
            min: "min",
            max: "max",
            cobb: "Cobb",
            segment: "segment",
            segments: "segments",
            central_plane: "central plane",
        };
        let stats = RoiStats {
            area_mm2: 400.0,
            pixels: 16,
            mean: 300.0,
            std_dev: 0.0,
            min: 300.0,
            max: 300.0,
        };
        let roi = Measurement::Roi(stats.clone());
        assert_eq!(
            format_measurement(&roi, "HU", true, &MeasureWords::FRENCH),
            "A 4.0 cm² · moy 300.0 ± 0.0 HU · min 300 · max 300"
        );
        assert_eq!(
            format_measurement(&roi, "HU", true, &ENGLISH),
            "A 4.0 cm² · mean 300.0 ± 0.0 HU · min 300 · max 300"
        );
        let empty = Measurement::Roi(RoiStats { pixels: 0, ..stats });
        assert_eq!(
            format_measurement(&empty, "HU", true, &ENGLISH),
            "A 4.0 cm² · mean —"
        );
        let german = MeasureWords {
            mean: "Mittel",
            segments: "Segmente",
            ..ENGLISH
        };
        let mut a = annotation(AnnotationKind::CobbAngle, None, &[]);
        assert_eq!(
            measurement_label(&a, &Measurement::Angle(53.1301), "", true, &german),
            "Cobb 53.1°"
        );
        a.kind = AnnotationKind::Polyline;
        a.points = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            // An empty segment is not counted.
            Vec3::new(3.0, 4.0, 0.0),
            Vec3::new(3.0, 10.0, 0.0),
            Vec3::new(9.0, 10.0, 0.0),
        ];
        let length = Measurement::Length(17.0);
        assert_eq!(
            measurement_label(&a, &length, "", true, &MeasureWords::FRENCH),
            "17.0 mm (3 segments)"
        );
        assert_eq!(
            measurement_label(&a, &length, "", true, &german),
            "17.0 mm (3 Segmente)"
        );
        a.points.truncate(2);
        assert_eq!(
            measurement_label(&a, &Measurement::Length(5.0), "", true, &german),
            "5.0 mm (1 segment)"
        );
        assert_eq!(
            measurement_label(&a, &Measurement::None, "", true, &german),
            ""
        );
    }

    #[test]
    fn roi_without_samples_shows_no_values() {
        let empty = RoiStats {
            area_mm2: 20.0,
            pixels: 0,
            mean: 0.0,
            std_dev: 0.0,
            min: 0.0,
            max: 0.0,
        };
        assert_eq!(
            format_measurement(&Measurement::Roi(empty), "HU", true, &MeasureWords::FRENCH),
            "A 20.0 mm² · moy —"
        );
        let a = annotation(
            AnnotationKind::RectangleRoi,
            None,
            &[(1.0, 1.0), (4.0, 4.0)],
        );
        let Measurement::Roi(s) = measure(&a, None, None) else {
            panic!()
        };
        assert_eq!(s.pixels, 0, "no frame values: no samples");
    }

    #[test]
    fn degenerate_shapes_are_detected() {
        let flat = annotation(
            AnnotationKind::RectangleRoi,
            None,
            &[(1.0, 1.0), (9.0, 1.0)],
        );
        assert!(is_degenerate(&flat, None));
        let fine = annotation(
            AnnotationKind::RectangleRoi,
            None,
            &[(1.0, 1.0), (9.0, 3.0)],
        );
        assert!(!is_degenerate(&fine, None));
        let point = annotation(AnnotationKind::Length, None, &[(1.0, 1.0), (1.0, 1.0)]);
        assert!(is_degenerate(&point, None));
    }

    /// 60 × 60 image of 1 mm pixels: 300 inside the 20 mm square centred on
    /// (30, 30), 0 elsewhere (sphere A of the phantom, in small).
    fn sphere_a() -> Vec<f32> {
        (0..3600)
            .map(|i| {
                let (c, r) = (i % 60, i / 60);
                if (20..40).contains(&c) && (20..40).contains(&r) {
                    300.0
                } else {
                    0.0
                }
            })
            .collect()
    }

    #[test]
    fn polygon_stats_on_the_phantom() {
        let p = ImagePlane {
            row_spacing: 1.0,
            col_spacing: 1.0,
            ..plane()
        };
        let values = sphere_a();
        let square = [(20.0, 20.0), (40.0, 20.0), (40.0, 40.0), (20.0, 40.0)];
        for kind in [AnnotationKind::PolygonRoi, AnnotationKind::FreehandRoi] {
            let a = annotation(kind, Some(&p), &square);
            let Measurement::Roi(s) = measure(&a, Some(&p), Some((&values, 60, 60))) else {
                panic!("{kind:?}")
            };
            assert_eq!(s.pixels, 400);
            assert!((s.area_mm2 - 400.0).abs() < 1e-6);
            assert_eq!(
                (s.mean, s.std_dev, s.min, s.max),
                (300.0, 0.0, 300.0, 300.0)
            );
            assert_eq!(roi_pixels(&a, Some(&p), 60, 60).len(), 400);
        }
        // Half in, half out: mean 150, population standard deviation 150.
        let a = annotation(
            AnnotationKind::PolygonRoi,
            Some(&p),
            &[(10.0, 20.0), (30.0, 20.0), (30.0, 40.0), (10.0, 40.0)],
        );
        let Measurement::Roi(s) = measure(&a, Some(&p), Some((&values, 60, 60))) else {
            panic!()
        };
        assert_eq!((s.mean, s.std_dev), (150.0, 150.0));
    }

    #[test]
    fn new_kinds_measure() {
        let p = plane();
        // Plane of 0.8 × 0.5 mm pixels: a Cobb of two segments drawn in pixels.
        let cobb = annotation(
            AnnotationKind::CobbAngle,
            Some(&p),
            &[(0.0, 0.0), (10.0, 16.0), (0.0, 16.0), (10.0, 0.0)],
        );
        // In mm: (8, 8) and (8, -8), 90°.
        assert!(
            matches!(measure(&cobb, Some(&p), None), Measurement::Angle(d) if (d - 90.0).abs() < 1e-9)
        );
        let polyline = annotation(
            AnnotationKind::Polyline,
            None,
            &[(0.0, 0.0), (3.0, 4.0), (3.0, 4.0), (6.0, 8.0)],
        );
        assert!(
            matches!(measure(&polyline, None, None), Measurement::Length(l) if (l - 10.0).abs() < 1e-9)
        );
        let short = annotation(AnnotationKind::Polyline, None, &[(1.0, 1.0)]);
        assert_eq!(measure(&short, None, None), Measurement::None);
        let triangle = annotation(
            AnnotationKind::PolygonRoi,
            Some(&p),
            &[(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)],
        );
        let Measurement::Roi(s) = measure(&triangle, Some(&p), None) else {
            panic!()
        };
        assert!((s.area_mm2 - 50.0 * 0.8 * 0.5).abs() < 1e-6);
        assert_eq!(s.pixels, 0, "no frame values: no samples");
        let two = annotation(AnnotationKind::PolygonRoi, None, &[(0.0, 0.0), (1.0, 1.0)]);
        assert_eq!(measure(&two, None, None), Measurement::None);
    }

    #[test]
    fn new_degenerate_shapes_are_detected() {
        let check =
            |kind, points: &[(f64, f64)]| is_degenerate(&annotation(kind, None, points), None);
        assert!(check(
            AnnotationKind::CobbAngle,
            &[(0.0, 0.0), (5.0, 0.0), (1.0, 1.0), (1.2, 1.0)]
        ));
        assert!(!check(
            AnnotationKind::CobbAngle,
            &[(0.0, 0.0), (5.0, 0.0), (1.0, 1.0), (4.0, 3.0)]
        ));
        assert!(check(
            AnnotationKind::CobbAngle,
            &[(0.0, 0.0), (5.0, 0.0), (1.0, 1.0)]
        ));
        assert!(check(
            AnnotationKind::Polyline,
            &[(0.0, 0.0), (0.2, 0.0), (0.2, 0.2)]
        ));
        assert!(!check(
            AnnotationKind::Polyline,
            &[(0.0, 0.0), (0.4, 0.0), (0.4, 0.4)]
        ));
        assert!(check(AnnotationKind::Polyline, &[(0.0, 0.0)]));
        assert!(check(
            AnnotationKind::Polyline,
            &[(0.0, 0.0), (f64::NAN, 1.0)]
        ));
        assert!(check(
            AnnotationKind::PolygonRoi,
            &[(0.0, 0.0), (5.0, 5.0), (10.0, 10.0)]
        ));
        assert!(!check(
            AnnotationKind::FreehandRoi,
            &[(0.0, 0.0), (5.0, 0.0), (5.0, 5.0)]
        ));
        assert!(check(
            AnnotationKind::FreehandRoi,
            &[(0.0, 0.0), (5.0, 0.0)]
        ));
    }

    #[test]
    fn kinds_have_handles_and_regions() {
        assert!(!AnnotationKind::FreehandRoi.has_vertex_handles());
        assert!(AnnotationKind::PolygonRoi.has_vertex_handles());
        assert!(AnnotationKind::CobbAngle.has_vertex_handles());
        assert!(AnnotationKind::FreehandRoi.is_region() && AnnotationKind::PolygonRoi.is_region());
        assert!(!AnnotationKind::Polyline.is_region() && !AnnotationKind::CobbAngle.is_region());
    }

    #[test]
    fn older_kinds_keep_their_serialised_names() {
        // Drafts store the kind by name: the new kinds add names, never rename.
        let names: Vec<String> = [
            AnnotationKind::Length,
            AnnotationKind::Arrow,
            AnnotationKind::CobbAngle,
            AnnotationKind::FreehandRoi,
        ]
        .iter()
        .map(|k| serde_json::to_string(k).unwrap())
        .collect();
        assert_eq!(
            names,
            [
                r#""Length""#,
                r#""Arrow""#,
                r#""CobbAngle""#,
                r#""FreehandRoi""#
            ]
        );
    }

    #[test]
    fn hit_handle_picks_nearest_within_tolerance() {
        let points = [(10.0, 10.0), (14.0, 10.0), (100.0, 100.0)];
        assert_eq!(hit_handle(&points, (13.0, 10.0), 6.0), Some(1));
        assert_eq!(hit_handle(&points, (11.0, 10.0), 6.0), Some(0));
        assert_eq!(hit_handle(&points, (50.0, 50.0), 6.0), None);
    }

    #[test]
    fn scaled_measurement_keeps_lengths_and_areas() {
        let roi = Measurement::Roi(RoiStats {
            area_mm2: 50.0,
            pixels: 4,
            mean: 2.0,
            std_dev: 1.0,
            min: 1.0,
            max: 3.0,
        });
        let Measurement::Roi(s) = roi.scaled(0.5) else {
            panic!()
        };
        assert_eq!(
            (s.area_mm2, s.pixels, s.mean, s.std_dev, s.min, s.max),
            (50.0, 4, 1.0, 0.5, 0.5, 1.5)
        );
        assert_eq!(
            Measurement::Length(3.0).scaled(2.0),
            Measurement::Length(3.0)
        );
        assert_eq!(
            Measurement::Probe {
                value: 4.0,
                col: 1,
                row: 2
            }
            .scaled(0.25),
            Measurement::Probe {
                value: 1.0,
                col: 1,
                row: 2
            }
        );
    }

    fn coronal(base: &str) -> MprPlaneRef {
        MprPlaneRef {
            base_series_uid: base.into(),
            plane_name: "Coronal".into(),
            normal: Vec3::new(0.0, 1.0, 0.0),
            right: Vec3::new(1.0, 0.0, 0.0),
            down: Vec3::new(0.0, 0.0, -1.0),
        }
    }

    /// Coronal image at y = `y`, 1 mm pixels.
    fn coronal_image(y: f64, tilt_degrees: f64) -> ImagePlane {
        let t = tilt_degrees.to_radians();
        ImagePlane {
            position: Vec3::new(-100.0, y, 100.0),
            // Tilted about the z axis: the normal turns by `t`.
            row_cosines: Vec3::new(t.cos(), t.sin(), 0.0),
            col_cosines: Vec3::new(0.0, 0.0, -1.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        }
    }

    #[test]
    fn an_mpr_measurement_is_on_coplanar_images_only() {
        let a = Annotation {
            kind: AnnotationKind::Length,
            series_uid: "1.2".into(),
            points: vec![Vec3::new(-20.0, 10.0, 60.0), Vec3::new(20.0, 10.0, 60.0)],
            mpr_plane: Some(coronal("1.2")),
            ..Annotation::default()
        };
        assert!(a.is_off_slice());
        // Same plane, and within half a step of 1 mm.
        assert!(on_plane(&a, &coronal_image(10.0, 0.0), 0.5));
        assert!(on_plane(&a, &coronal_image(10.4, 0.0), 0.5));
        assert!(!on_plane(&a, &coronal_image(10.6, 0.0), 0.5));
        // Within 0.1° only.
        assert!(on_plane(&a, &coronal_image(10.0, 0.09), 0.5));
        assert!(!on_plane(&a, &coronal_image(10.0, 0.11), 0.5));
        // The normal's sign does not matter (a plane seen from behind).
        let flipped = ImagePlane {
            row_cosines: Vec3::new(-1.0, 0.0, 0.0),
            ..coronal_image(10.0, 0.0)
        };
        assert!(on_plane(&a, &flipped, 0.5));
        // An axial image through its points is not its plane.
        let axial = ImagePlane {
            position: Vec3::new(-100.0, -100.0, 60.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            ..coronal_image(0.0, 0.0)
        };
        assert!(!on_plane(&a, &axial, 0.5));
        // Without its plane (another software): every point near the image.
        let other = Annotation {
            mpr_plane: None,
            ..a.clone()
        };
        assert!(on_plane(&other, &axial, 0.5));
        assert!(!other.is_off_slice());
        let placed = Annotation {
            series_uid: "mpr:Coronal:1.2".into(),
            ..a
        };
        assert!(!placed.is_off_slice());
    }

    #[test]
    fn points_span_a_plane_unless_aligned() {
        let n = plane_normal(&[
            Vec3::new(0.0, 5.0, 0.0),
            Vec3::new(10.0, 5.0, 0.0),
            Vec3::new(0.0, 5.0, 10.0),
            Vec3::new(3.0, 5.0, 4.0),
        ])
        .unwrap();
        assert!((n.dot(Vec3::new(0.0, 1.0, 0.0)).abs() - 1.0).abs() < 1e-12);
        assert!(
            plane_normal(&[
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 1.0),
                Vec3::new(2.0, 2.0, 2.0)
            ])
            .is_none()
        );
        assert!(plane_normal(&[Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0)]).is_none());
        assert!(plane_normal(&[]).is_none());
        assert!(plane_normal(&[Vec3::new(f64::NAN, 0.0, 0.0); 3]).is_none());
        assert_eq!(
            centroid(&[Vec3::new(0.0, 2.0, 4.0), Vec3::new(2.0, 0.0, 0.0)]),
            Some(Vec3::new(1.0, 1.0, 2.0))
        );
    }
}
