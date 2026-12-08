//! Structures as geometry: closed contours grouped by plane into even-odd
//! regions (an inner contour is a hole), each plane standing for a slab one
//! slice thick, plus open contours and points.

use super::{ContourKind, Roi, RtNotice, RtStruct};
use crate::geometry::Vec3;
use crate::zone::{self, MultiPolygon, Point, Ring};

/// A contour whose points all lie within this distance of a plane of the
/// series' normal takes that normal exactly (rounding of DS values).
pub const PLANAR_SNAP_MM: f64 = 0.1;
/// A closed contour farther than this from its best plane is skipped.
pub const NON_PLANAR_MM: f64 = 0.5;
/// Contours whose planes are this close share a plane.
pub const SAME_PLANE_MM: f64 = 0.05;
/// Normals within this angle are the same normal.
pub const SAME_NORMAL_DEG: f64 = 0.5;
/// Half slab thickness when neither the series nor the structure gives one.
pub const FALLBACK_HALF_THICKNESS_MM: f64 = 1.0;

fn same_normal_cos() -> f64 {
    SAME_NORMAL_DEG.to_radians().cos()
}

/// What the referenced image series says about the geometry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GeometryReference {
    pub frame_of_reference_uid: Option<String>,
    /// Normal of the series' images.
    pub normal: Option<Vec3>,
    /// Distance between the series' slices (mm).
    pub spacing: Option<f64>,
}

/// Why a structure is drawn or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoiStatus {
    Shown,
    /// Another frame of reference than the series': never drawn.
    OtherFrame,
    /// No usable contour.
    NoContour,
    /// Only contours of types that are not drawn (`OPEN_NONPLANAR`…).
    Unsupported,
}

impl RoiStatus {
    pub fn key(self) -> &'static str {
        match self {
            RoiStatus::Shown => "shown",
            RoiStatus::OtherFrame => "other-frame",
            RoiStatus::NoContour => "no-contour",
            RoiStatus::Unsupported => "unsupported",
        }
    }

    /// French reason for a structure that is not drawn.
    pub fn reason(self) -> Option<&'static str> {
        match self {
            RoiStatus::Shown => None,
            RoiStatus::OtherFrame => Some("Structure dans un autre repère que la série"),
            RoiStatus::NoContour => Some("Structure sans contour"),
            RoiStatus::Unsupported => Some("Contours non pris en charge"),
        }
    }
}

/// The closed contours of one structure in one plane.
#[derive(Debug, Clone, PartialEq)]
pub struct ContourPlane {
    /// Unit normal, oriented like the series' normal when there is one.
    pub normal: Vec3,
    /// `normal · p` for the points of the plane.
    pub offset: f64,
    /// Origin of the plane coordinates (`normal × offset`).
    pub origin: Vec3,
    pub e1: Vec3,
    pub e2: Vec3,
    /// Even-odd region of the contours, in plane coordinates (mm).
    pub region: MultiPolygon,
    /// The plane stands for the slab `offset ± half_thickness`.
    pub half_thickness: f64,
}

impl ContourPlane {
    pub fn to_world(&self, p: Point) -> Vec3 {
        self.origin + self.e1.scale(p.0) + self.e2.scale(p.1)
    }

    pub fn to_plane(&self, w: Vec3) -> Point {
        let d = w - self.origin;
        (d.dot(self.e1), d.dot(self.e2))
    }

    pub fn area_mm2(&self) -> f64 {
        self.region.area()
    }

    /// Area-weighted centre of the region.
    pub fn centroid(&self) -> Vec3 {
        let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
        for poly in &self.region.0 {
            let rings =
                std::iter::once((&poly.exterior, 1.0)).chain(poly.holes.iter().map(|h| (h, -1.0)));
            for (ring, sign) in rings {
                let (ra, rx, ry) = ring_moments(ring);
                // Exteriors count positive, holes negative, whatever their winding.
                let k = sign * ra.signum();
                a += k * ra;
                cx += k * rx;
                cy += k * ry;
            }
        }
        if a.abs() < 1e-12 {
            let points: Vec<Point> = self
                .region
                .0
                .iter()
                .flat_map(|p| p.exterior.iter().copied())
                .collect();
            let n = points.len().max(1) as f64;
            let (sx, sy) = points
                .iter()
                .fold((0.0, 0.0), |s, p| (s.0 + p.0, s.1 + p.1));
            return self.to_world((sx / n, sy / n));
        }
        self.to_world((cx / a, cy / a))
    }
}

/// Signed area and first moments of a ring (shoelace).
fn ring_moments(ring: &[Point]) -> (f64, f64, f64) {
    let n = ring.len();
    let (mut a, mut x, mut y) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        let cross = p.0 * q.1 - q.0 * p.1;
        a += cross;
        x += (p.0 + q.0) * cross;
        y += (p.1 + q.1) * cross;
    }
    (a / 2.0, x / 6.0, y / 6.0)
}

/// An open planar contour (polyline).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaneLine {
    pub normal: Vec3,
    pub offset: f64,
    pub points: Vec<Vec3>,
}

/// One structure ready to be cut by image planes.
#[derive(Debug, Clone, PartialEq)]
pub struct RoiGeometry {
    pub number: i32,
    pub name: String,
    pub color: [u8; 3],
    pub interpreted_type: Option<String>,
    pub status: RoiStatus,
    /// Sorted by offset.
    pub planes: Vec<ContourPlane>,
    pub lines: Vec<PlaneLine>,
    pub points: Vec<Vec3>,
    /// Half slab of lines and points.
    pub half_thickness: f64,
    /// Bounding box of every point.
    pub bounds: Option<(Vec3, Vec3)>,
}

impl RoiGeometry {
    pub fn is_external(&self) -> bool {
        self.interpreted_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("EXTERNAL"))
    }

    pub fn is_empty(&self) -> bool {
        self.planes.is_empty() && self.lines.is_empty() && self.points.is_empty()
    }

    /// The middle contoured plane: element `len / 2` of the planes sorted
    /// by offset, so always a plane that carries a contour.
    pub fn middle_plane(&self) -> Option<&ContourPlane> {
        self.planes.get(self.planes.len() / 2)
    }

    /// Where the target button takes the view: centre of the middle plane,
    /// else the first point, else the first point of the first line.
    pub fn target_point(&self) -> Option<Vec3> {
        self.middle_plane()
            .map(ContourPlane::centroid)
            .or_else(|| self.points.first().copied())
            .or_else(|| self.lines.first().and_then(|l| l.points.first().copied()))
    }

    /// Largest half slab of the structure (for a quick rejection).
    pub fn max_half_thickness(&self) -> f64 {
        self.planes
            .iter()
            .map(|p| p.half_thickness)
            .fold(self.half_thickness, f64::max)
    }
}

/// Every structure of a structure set, ready to be cut by image planes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StructureGeometry {
    pub rois: Vec<RoiGeometry>,
    /// Normal of the referenced series, if known.
    pub normal: Option<Vec3>,
    /// Contours skipped while building (non planar, unsupported type).
    pub notices: Vec<RtNotice>,
}

/// Unit normal with a stable sign: like `reference` if given, else with its
/// largest component positive.
fn orient(n: Vec3, reference: Option<Vec3>) -> Vec3 {
    let flip = match reference {
        Some(r) => n.dot(r) < 0.0,
        None => {
            let c = [n.x, n.y, n.z];
            let big = c
                .iter()
                .copied()
                .fold(0.0f64, |m, v| if v.abs() > m.abs() { v } else { m });
            big < 0.0
        }
    };
    if flip { -n } else { n }
}

fn newell(points: &[Vec3]) -> Vec3 {
    let n = points.len();
    let mut v = Vec3::default();
    for i in 0..n {
        let (a, b) = (points[i], points[(i + 1) % n]);
        v.x += (a.y - b.y) * (a.z + b.z);
        v.y += (a.z - b.z) * (a.x + b.x);
        v.z += (a.x - b.x) * (a.y + b.y);
    }
    v
}

fn span(points: &[Vec3], n: Vec3) -> (f64, f64) {
    points
        .iter()
        .map(|p| n.dot(*p))
        .fold((f64::MAX, f64::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)))
}

/// Plane of a set of points: the series' normal if they lie on one of its
/// planes, else Newell's normal; `None` if degenerate or not planar.
fn fit_plane(points: &[Vec3], reference: Option<Vec3>) -> Option<(Vec3, f64)> {
    if let Some(r) = reference {
        let (lo, hi) = span(points, r);
        if hi - lo <= 2.0 * PLANAR_SNAP_MM {
            return Some((r, (lo + hi) / 2.0));
        }
    }
    if points.len() < 3 {
        return None;
    }
    let v = newell(points);
    if v.norm() < 1e-9 {
        return None;
    }
    let n = orient(v.normalized(), reference);
    let mean = points.iter().map(|p| n.dot(*p)).sum::<f64>() / points.len() as f64;
    let (lo, hi) = span(points, n);
    (hi - mean <= NON_PLANAR_MM && mean - lo <= NON_PLANAR_MM).then_some((n, mean))
}

/// An orthonormal basis `(e1, e2)` of the plane of normal `n`.
fn basis(n: Vec3) -> (Vec3, Vec3) {
    let axes = [
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
    ];
    let axis = axes
        .into_iter()
        .min_by(|a, b| n.dot(*a).abs().total_cmp(&n.dot(*b).abs()))
        .expect("three axes");
    let e1 = (axis - n.scale(n.dot(axis))).normalized();
    (e1, n.cross(e1))
}

fn parallel(a: Vec3, b: Vec3) -> bool {
    a.dot(b).abs() > same_normal_cos()
}

struct PlaneGroup {
    normal: Vec3,
    offset: f64,
    rings: Vec<Vec<Vec3>>,
}

impl StructureGeometry {
    /// Geometry of every structure of `rt`, drawn on the series described
    /// by `reference`.
    pub fn build(rt: &RtStruct, reference: &GeometryReference) -> StructureGeometry {
        let normal = reference.normal.map(Vec3::normalized);
        let mut notices = Vec::new();
        let rois = rt
            .rois
            .iter()
            .enumerate()
            .map(|(rank, roi)| roi_geometry(rt, roi, rank, reference, normal, &mut notices))
            .collect();
        StructureGeometry {
            rois,
            normal,
            notices,
        }
    }

    pub fn roi(&self, number: i32) -> Option<&RoiGeometry> {
        self.rois.iter().find(|r| r.number == number)
    }

    /// Where opening the structure set takes the view: the median of the
    /// distinct positions (along the series' normal) of the contoured planes,
    /// lines and points of the drawn structures, external contour aside
    /// unless it is all there is. Returns the point and the normal.
    pub fn middle_point(&self) -> Option<(Vec3, Vec3)> {
        let n = self
            .normal
            .or_else(|| {
                self.rois
                    .iter()
                    .flat_map(|r| r.planes.first())
                    .map(|p| p.normal)
                    .next()
            })
            .unwrap_or(Vec3::new(0.0, 0.0, 1.0));
        let entries = |external: bool| -> Vec<(f64, Vec3)> {
            let mut list = Vec::new();
            for roi in self
                .rois
                .iter()
                .filter(|r| r.status == RoiStatus::Shown && r.is_external() == external)
            {
                for p in roi.planes.iter().filter(|p| parallel(p.normal, n)) {
                    let c = p.centroid();
                    list.push((n.dot(c), c));
                }
                for l in &roi.lines {
                    if let Some(&p) = l.points.first() {
                        list.push((n.dot(p), p));
                    }
                }
                for &p in &roi.points {
                    list.push((n.dot(p), p));
                }
            }
            list
        };
        let mut list = entries(false);
        if list.is_empty() {
            list = entries(true);
        }
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        list.dedup_by(|b, a| (b.0 - a.0).abs() <= SAME_PLANE_MM);
        list.get(list.len() / 2).map(|&(_, p)| (p, n))
    }
}

fn roi_geometry(
    rt: &RtStruct,
    roi: &Roi,
    rank: usize,
    reference: &GeometryReference,
    normal: Option<Vec3>,
    notices: &mut Vec<RtNotice>,
) -> RoiGeometry {
    let mut geometry = RoiGeometry {
        number: roi.number,
        name: roi.name.clone(),
        color: roi.display_color(rank),
        interpreted_type: roi.interpreted_type.clone(),
        status: RoiStatus::Shown,
        planes: Vec::new(),
        lines: Vec::new(),
        points: Vec::new(),
        half_thickness: reference
            .spacing
            .filter(|s| *s > 0.0)
            .map_or(FALLBACK_HALF_THICKNESS_MM, |s| s / 2.0),
        bounds: None,
    };
    if other_frame(rt, roi, reference) {
        geometry.status = RoiStatus::OtherFrame;
        return geometry;
    }

    let mut groups: Vec<PlaneGroup> = Vec::new();
    let mut unsupported: Vec<String> = Vec::new();
    for (index, contour) in roi.contours.iter().enumerate() {
        match &contour.kind {
            kind if kind.is_closed() => {
                if contour.points.len() < 3 {
                    notices.push(RtNotice::NonPlanar {
                        roi: roi.number,
                        index,
                    });
                    continue;
                }
                let Some((n, offset)) = fit_plane(&contour.points, normal) else {
                    notices.push(RtNotice::NonPlanar {
                        roi: roi.number,
                        index,
                    });
                    continue;
                };
                match groups.iter_mut().find(|g| {
                    parallel(g.normal, n)
                        && (g.offset - n.dot(g.normal) * offset).abs() <= SAME_PLANE_MM
                }) {
                    Some(g) => g.rings.push(contour.points.clone()),
                    None => groups.push(PlaneGroup {
                        normal: n,
                        offset,
                        rings: vec![contour.points.clone()],
                    }),
                }
            }
            ContourKind::Point => geometry.points.extend(contour.points.iter().copied()),
            ContourKind::OpenPlanar => match fit_plane(&contour.points, normal) {
                Some((n, offset)) => geometry.lines.push(PlaneLine {
                    normal: n,
                    offset,
                    points: contour.points.clone(),
                }),
                None => notices.push(RtNotice::NonPlanar {
                    roi: roi.number,
                    index,
                }),
            },
            other => {
                let kind = other.as_dicom().to_string();
                if !unsupported.contains(&kind) {
                    notices.push(RtNotice::UnsupportedKind {
                        roi: roi.number,
                        kind: kind.clone(),
                    });
                    unsupported.push(kind);
                }
            }
        }
    }

    groups.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    let offsets: Vec<(Vec3, f64)> = groups.iter().map(|g| (g.normal, g.offset)).collect();
    for g in groups {
        let half_thickness = half_thickness(g.normal, g.offset, &offsets, reference, normal);
        let origin = g.normal.scale(g.offset);
        let (e1, e2) = basis(g.normal);
        let rings: Vec<Ring> = g
            .rings
            .iter()
            .map(|ring| {
                ring.iter()
                    .map(|&p| {
                        let d = p - origin;
                        (d.dot(e1), d.dot(e2))
                    })
                    .collect()
            })
            .collect();
        let region = zone::even_odd(&rings);
        if region.is_empty() {
            continue;
        }
        geometry.planes.push(ContourPlane {
            normal: g.normal,
            offset: g.offset,
            origin,
            e1,
            e2,
            region,
            half_thickness,
        });
    }

    geometry.bounds = bounds(&geometry);
    if geometry.is_empty() {
        geometry.status = if !unsupported.is_empty() {
            RoiStatus::Unsupported
        } else {
            RoiStatus::NoContour
        };
    }
    geometry
}

/// Whether a structure belongs to another frame of reference than the
/// series it is drawn on (both known and different).
fn other_frame(rt: &RtStruct, roi: &Roi, reference: &GeometryReference) -> bool {
    let Some(series) = reference
        .frame_of_reference_uid
        .as_deref()
        .filter(|f| !f.is_empty())
    else {
        return false;
    };
    match roi
        .frame_of_reference_uid
        .as_deref()
        .filter(|f| !f.is_empty())
    {
        Some(own) => own != series,
        None => {
            !rt.frame_of_reference_uids.is_empty()
                && !rt.frame_of_reference_uids.iter().any(|f| f == series)
        }
    }
}

/// Half the series' spacing when the plane is parallel to its images, else
/// half the smallest gap to another plane of the structure, else a default.
fn half_thickness(
    n: Vec3,
    offset: f64,
    planes: &[(Vec3, f64)],
    reference: &GeometryReference,
    normal: Option<Vec3>,
) -> f64 {
    if let (Some(r), Some(s)) = (normal, reference.spacing)
        && s > 0.0
        && parallel(r, n)
    {
        return s / 2.0;
    }
    planes
        .iter()
        .filter(|(m, _)| parallel(*m, n))
        .map(|(_, o)| (o - offset).abs())
        .filter(|gap| *gap > SAME_PLANE_MM)
        .fold(None, |best: Option<f64>, gap| {
            Some(best.map_or(gap, |b| b.min(gap)))
        })
        .map_or(
            reference
                .spacing
                .filter(|s| *s > 0.0)
                .map_or(FALLBACK_HALF_THICKNESS_MM, |s| s / 2.0),
            |gap| gap / 2.0,
        )
}

fn bounds(g: &RoiGeometry) -> Option<(Vec3, Vec3)> {
    let mut points: Vec<Vec3> = g.points.clone();
    points.extend(g.lines.iter().flat_map(|l| l.points.iter().copied()));
    for p in &g.planes {
        for poly in &p.region.0 {
            points.extend(poly.exterior.iter().map(|&q| p.to_world(q)));
        }
    }
    let first = *points.first()?;
    Some(points.iter().fold((first, first), |(lo, hi), p| {
        (
            Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z)),
            Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z)),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtstruct::testing::*;
    use crate::rtstruct::{Contour, ContourKind, Roi};

    fn build(rois: Vec<Roi>) -> StructureGeometry {
        let rt = RtStruct {
            frame_of_reference_uids: vec!["F".into()],
            rois,
            ..RtStruct::default()
        };
        StructureGeometry::build(&rt, &axial_reference())
    }

    fn roi(number: i32, contours: Vec<Contour>) -> Roi {
        Roi {
            number,
            name: format!("R{number}"),
            frame_of_reference_uid: Some("F".into()),
            contours,
            ..Roi::default()
        }
    }

    #[test]
    fn contours_of_one_slice_share_a_plane() {
        let g = build(vec![roi(
            1,
            vec![
                closed(square(10.0, 0.0, 5.0)),
                closed(square(10.0, 20.0, 30.0)),
            ],
        )]);
        let r = &g.rois[0];
        assert_eq!(r.planes.len(), 1);
        assert_eq!(r.planes[0].offset, 10.0);
        assert_eq!(r.planes[0].normal, Vec3::new(0.0, 0.0, 1.0));
        assert!((r.planes[0].area_mm2() - 125.0).abs() < 1e-6);
    }

    #[test]
    fn inner_contour_is_a_hole() {
        let g = build(vec![roi(
            1,
            vec![
                closed(square(0.0, 39.5, 79.5)),
                closed(square(0.0, 49.5, 69.5)),
            ],
        )]);
        assert!((g.rois[0].planes[0].area_mm2() - 1200.0).abs() < 1e-6);
    }

    #[test]
    fn rounding_noise_snaps_to_the_series_normal() {
        let mut ring = square(10.0, 0.0, 5.0);
        ring[0].z = 10.00004;
        ring[2].z = 9.99997;
        let g = build(vec![roi(
            1,
            vec![closed(ring), closed(square(10.0, 20.0, 30.0))],
        )]);
        assert_eq!(g.rois[0].planes.len(), 1);
        assert_eq!(g.rois[0].planes[0].normal, Vec3::new(0.0, 0.0, 1.0));
    }

    #[test]
    fn oblique_contours_use_their_own_normal() {
        // A square in the plane tilted by 30° about y.
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let tilt = |x: f64, y: f64| Vec3::new(x * c, y, 50.0 - x * s);
        let ring = vec![
            tilt(0.0, 0.0),
            tilt(10.0, 0.0),
            tilt(10.0, 10.0),
            tilt(0.0, 10.0),
        ];
        let g = build(vec![roi(1, vec![closed(ring)])]);
        let n = g.rois[0].planes[0].normal;
        assert!((n - Vec3::new(s, 0.0, c)).norm() < 1e-9, "{n:?}");
        assert!((g.rois[0].planes[0].area_mm2() - 100.0).abs() < 1e-6);
    }

    #[test]
    fn non_planar_contour_is_skipped_with_a_notice() {
        // One corner 4 mm off: the best plane misses every corner by 1 mm.
        let mut ring = square(10.0, 0.0, 10.0);
        ring[1].z = 14.0;
        let g = build(vec![roi(
            1,
            vec![closed(ring), closed(square(20.0, 0.0, 5.0))],
        )]);
        assert_eq!(g.rois[0].planes.len(), 1);
        assert_eq!(g.notices, vec![RtNotice::NonPlanar { roi: 1, index: 0 }]);
    }

    #[test]
    fn half_thickness_is_half_the_series_spacing() {
        let g = build(vec![roi(
            1,
            vec![
                closed(square(0.0, 0.0, 5.0)),
                closed(square(10.0, 0.0, 5.0)),
            ],
        )]);
        assert!(g.rois[0].planes.iter().all(|p| p.half_thickness == 1.0));
    }

    #[test]
    fn half_thickness_without_series_uses_the_smallest_gap() {
        let rt = RtStruct {
            rois: vec![roi(
                1,
                vec![
                    closed(square(0.0, 0.0, 5.0)),
                    closed(square(3.0, 0.0, 5.0)),
                    closed(square(10.0, 0.0, 5.0)),
                ],
            )],
            ..RtStruct::default()
        };
        let g = StructureGeometry::build(&rt, &GeometryReference::default());
        let h: Vec<f64> = g.rois[0].planes.iter().map(|p| p.half_thickness).collect();
        assert_eq!(h, vec![1.5, 1.5, 3.5]);
        let single = RtStruct {
            rois: vec![roi(1, vec![closed(square(0.0, 0.0, 5.0))])],
            ..RtStruct::default()
        };
        let g = StructureGeometry::build(&single, &GeometryReference::default());
        assert_eq!(
            g.rois[0].planes[0].half_thickness,
            FALLBACK_HALF_THICKNESS_MM
        );
    }

    #[test]
    fn other_frame_of_reference_is_never_drawn() {
        let mut other = roi(1, vec![closed(square(0.0, 0.0, 5.0))]);
        other.frame_of_reference_uid = Some("G".into());
        let g = build(vec![other]);
        assert_eq!(g.rois[0].status, RoiStatus::OtherFrame);
        assert!(g.rois[0].is_empty() && g.rois[0].bounds.is_none());
        // Without its own frame, the structure set's frames decide.
        let rt = RtStruct {
            frame_of_reference_uids: vec!["G".into()],
            rois: vec![Roi {
                frame_of_reference_uid: None,
                ..roi(1, vec![closed(square(0.0, 0.0, 5.0))])
            }],
            ..RtStruct::default()
        };
        let g = StructureGeometry::build(&rt, &axial_reference());
        assert_eq!(g.rois[0].status, RoiStatus::OtherFrame);
    }

    #[test]
    fn missing_frame_of_reference_on_either_side_is_accepted() {
        let rt = RtStruct {
            rois: vec![Roi {
                frame_of_reference_uid: None,
                ..roi(1, vec![closed(square(0.0, 0.0, 5.0))])
            }],
            ..RtStruct::default()
        };
        assert_eq!(
            StructureGeometry::build(&rt, &axial_reference()).rois[0].status,
            RoiStatus::Shown
        );
        let reference = GeometryReference {
            frame_of_reference_uid: None,
            ..axial_reference()
        };
        let g = build(vec![roi(1, vec![closed(square(0.0, 0.0, 5.0))])]);
        assert_eq!(g.rois[0].status, RoiStatus::Shown);
        let rt = RtStruct {
            rois: vec![roi(1, vec![closed(square(0.0, 0.0, 5.0))])],
            ..RtStruct::default()
        };
        assert_eq!(
            StructureGeometry::build(&rt, &reference).rois[0].status,
            RoiStatus::Shown
        );
    }

    #[test]
    fn points_and_open_contours_are_kept_apart() {
        let g = build(vec![
            roi(
                1,
                vec![
                    Contour {
                        kind: ContourKind::Point,
                        points: vec![Vec3::new(0.0, 0.0, 64.0)],
                        image: None,
                    },
                    Contour {
                        kind: ContourKind::OpenPlanar,
                        points: vec![Vec3::new(-100.0, 0.0, 64.0), Vec3::new(-40.0, 0.0, 64.0)],
                        image: None,
                    },
                ],
            ),
            roi(
                2,
                vec![Contour {
                    kind: ContourKind::OpenNonplanar,
                    points: vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 9.0)],
                    image: None,
                }],
            ),
        ]);
        assert_eq!(g.rois[0].points.len(), 1);
        assert_eq!(g.rois[0].lines.len(), 1);
        assert_eq!(g.rois[0].lines[0].offset, 64.0);
        assert_eq!(g.rois[1].status, RoiStatus::Unsupported);
        assert_eq!(
            g.notices,
            vec![RtNotice::UnsupportedKind {
                roi: 2,
                kind: "OPEN_NONPLANAR".into()
            }]
        );
        assert_eq!(
            build(vec![roi(3, Vec::new())]).rois[0].status,
            RoiStatus::NoContour
        );
    }

    #[test]
    fn middle_plane_is_a_contoured_plane() {
        let phantom = phantom_geometry();
        let z = |n: i32| phantom.roi(n).unwrap().middle_plane().unwrap().offset;
        assert_eq!(z(3), 26.0);
        assert_eq!(z(5), 110.0);
        assert_eq!(z(2), 64.0);
    }

    #[test]
    fn middle_point_skips_the_external_structure() {
        let (p, n) = phantom_geometry().middle_point().unwrap();
        assert_eq!(n, Vec3::new(0.0, 0.0, 1.0));
        assert!((p.z - 60.0).abs() < 1e-9, "{p:?}");
        // Only the body: its middle.
        let body_only = build(vec![Roi {
            interpreted_type: Some("EXTERNAL".into()),
            ..roi(
                1,
                (0..5)
                    .map(|k| closed(square(2.0 * k as f64, 0.0, 5.0)))
                    .collect(),
            )
        }]);
        assert_eq!(body_only.middle_point().unwrap().0.z, 4.0);
    }

    #[test]
    fn target_point_of_a_disc_is_its_centre() {
        let phantom = phantom_geometry();
        let gtv = phantom.roi(2).unwrap().target_point().unwrap();
        assert!((gtv - Vec3::new(0.0, 0.0, 64.0)).norm() < 1e-9, "{gtv:?}");
        let ring = phantom.roi(3).unwrap().target_point().unwrap();
        assert!(
            (ring - Vec3::new(59.5, 59.5, 26.0)).norm() < 1e-9,
            "{ring:?}"
        );
        assert_eq!(
            phantom.roi(4).unwrap().target_point(),
            Some(Vec3::new(0.0, 0.0, 64.0))
        );
    }
}
