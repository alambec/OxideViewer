//! The cut of a structure by an image plane, in the continuous image
//! coordinates of that image (pixel `(c, r)` covers `[c, c+1) × [r, r+1)`).
//!
//! Each contour plane stands for a slab `offset ± half_thickness` of its
//! normal (half-open: neighbouring slabs never claim the same image plane):
//!
//! - on a parallel image plane, the slab holding the plane (the nearest one)
//!   shows its region as is: a contour only shows on the slice that carries
//!   it;
//! - on a secant plane (reformatted, oblique), each slab cuts the plane
//!   along a band; the region of the contour plane is clipped to the
//!   projection of that band, mapped back to the image plane, and the
//!   pieces of every slab are united into one staircase outline.

use super::geometry::{ContourPlane, RoiGeometry, RoiStatus};
use crate::annotation::world_to_image;
use crate::geometry::{ImagePlane, Vec3};
use crate::zone::{self, MultiPolygon, Point, Polygon};

/// Image planes within this angle (sine) of a contour plane are parallel to it.
pub const PARALLEL_SIN: f64 = 0.001_745_328_4; // sin 0.1°
/// Below this, the band of a slab is cut along its middle line (image
/// plane perpendicular to the contours, the usual MPR case).
pub const PERPENDICULAR_SIN: f64 = 1e-3;

/// What a structure shows on one image.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RoiSection {
    /// Filled region of the closed contours, clipped to the image.
    pub fill: MultiPolygon,
    /// Open contours lying in the image's slab.
    pub lines: Vec<Vec<Point>>,
    /// Points lying in the image's slab.
    pub points: Vec<Point>,
}

impl RoiSection {
    pub fn is_empty(&self) -> bool {
        self.fill.is_empty() && self.lines.is_empty() && self.points.is_empty()
    }

    /// Area of the fill in image pixels.
    pub fn area_px(&self) -> f64 {
        self.fill.area()
    }
}

/// Area of a section in mm².
pub fn section_area_mm2(section: &RoiSection, plane: &ImagePlane) -> f64 {
    section.area_px() * plane.row_spacing * plane.col_spacing
}

/// Signed distance of `p` along `plane`'s normal, half-open slab test.
fn in_slab(distance: f64, half: f64) -> bool {
    distance >= -half && distance < half
}

/// The cut of `roi` by the image of geometry `plane` and size `(cols, rows)`.
pub fn section(roi: &RoiGeometry, plane: &ImagePlane, size: (u32, u32)) -> RoiSection {
    let mut out = RoiSection::default();
    if roi.status != RoiStatus::Shown {
        return out;
    }
    let m = plane.normal();
    let pos = plane.position;
    let to_image = |w: Vec3| world_to_image(Some(plane), w);

    // Quick rejection: the whole structure, thickened, on one side.
    if let Some((lo, hi)) = roi.bounds {
        let h = roi.max_half_thickness() + 1e-9;
        let corners = (0..8).map(|i| {
            Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            )
        });
        let (mut below, mut above) = (true, true);
        for c in corners {
            let d = m.dot(c - pos);
            below &= d < -h;
            above &= d > h;
        }
        if below || above {
            return out;
        }
    }

    let mut parts: Vec<Polygon> = Vec::new();
    let mut parallel: Option<(f64, &ContourPlane)> = None;
    for p in &roi.planes {
        if p.normal.cross(m).norm() < PARALLEL_SIN {
            let d = p.normal.dot(pos) - p.offset;
            if in_slab(d, p.half_thickness) && parallel.is_none_or(|(best, _)| d.abs() < best) {
                parallel = Some((d.abs(), p));
            }
        } else {
            secant(p, plane, &mut parts);
        }
    }
    if let Some((_, p)) = parallel {
        for poly in &p.region.0 {
            let map = |ring: &Vec<Point>| ring.iter().map(|&q| to_image(p.to_world(q))).collect();
            parts.push(Polygon {
                exterior: map(&poly.exterior),
                holes: poly.holes.iter().map(map).collect(),
            });
        }
    }
    if !parts.is_empty() {
        let united = zone::union_all(parts);
        out.fill = if size.0 > 0 && size.1 > 0 {
            zone::intersection(
                &united,
                &zone::rect(0.0, 0.0, f64::from(size.0), f64::from(size.1)),
            )
        } else {
            united
        };
    }

    for line in &roi.lines {
        if line.normal.cross(m).norm() < PARALLEL_SIN
            && in_slab(line.normal.dot(pos) - line.offset, roi.half_thickness)
        {
            out.lines
                .push(line.points.iter().map(|&w| to_image(w)).collect());
        }
    }
    for &p in &roi.points {
        if in_slab(m.dot(p - pos), roi.half_thickness) {
            out.points.push(to_image(p));
        }
    }
    out
}

/// Pieces of the slab of `p` cut by the secant image `plane`, in image
/// coordinates.
fn secant(p: &ContourPlane, plane: &ImagePlane, parts: &mut Vec<Polygon>) {
    let n = p.normal;
    let m = plane.normal();
    let pos = plane.position;
    // Direction of the intersection line, the image direction across it and
    // the contour-plane direction across it.
    let dir = n.cross(m).normalized();
    let q = m.cross(dir);
    let r = n.cross(dir);
    let nq = n.dot(q);
    if nq.abs() < 1e-12 {
        return;
    }
    // On the intersection line: x0 = pos + t0 q with n · x0 = offset.
    let x0 = pos + q.scale((p.offset - n.dot(pos)) / nq);
    // A point x0 + s·dir + t·q of the image is in the slab when
    // t·(n·q) ∈ [−h, h), and projects on the contour plane at
    // x0 + s·dir + t·σ·r.
    let sigma = q.dot(r);
    let t_half = p.half_thickness / nq.abs();
    let to_image = |s: f64, t: f64| world_to_image(Some(plane), x0 + dir.scale(s) + q.scale(t));

    let c = p.to_plane(x0);
    let u = (dir.dot(p.e1), dir.dot(p.e2));
    let v = (r.dot(p.e1), r.dot(p.e2));
    let Some((lo, hi)) = p.region.bounds() else {
        return;
    };
    // Distance (along v) of the region's box to the line: nothing to cut.
    let band = p.half_thickness * sigma.abs() / nq.abs();
    let across: Vec<f64> = [(lo.0, lo.1), (hi.0, lo.1), (hi.0, hi.1), (lo.0, hi.1)]
        .iter()
        .map(|k| (k.0 - c.0) * v.0 + (k.1 - c.1) * v.1)
        .collect();
    if across.iter().all(|d| *d > band + 1e-9) || across.iter().all(|d| *d < -band - 1e-9) {
        return;
    }

    if sigma.abs() < PERPENDICULAR_SIN {
        for (a, b) in line_intervals(&p.region, c, u, v) {
            parts.push(Polygon {
                exterior: vec![
                    to_image(a, -t_half),
                    to_image(b, -t_half),
                    to_image(b, t_half),
                    to_image(a, t_half),
                ],
                holes: Vec::new(),
            });
        }
        return;
    }

    // The band |b| ≤ band around the line, long enough to cover the region.
    let reach = [(lo.0, lo.1), (hi.0, hi.1)]
        .iter()
        .map(|k| (k.0 - c.0).hypot(k.1 - c.1))
        .fold(0.0, f64::max)
        + 1.0;
    let at = |s: f64, b: f64| (c.0 + u.0 * s + v.0 * b, c.1 + u.1 * s + v.1 * b);
    let strip = Polygon {
        exterior: vec![
            at(-reach, -band),
            at(reach, -band),
            at(reach, band),
            at(-reach, band),
        ],
        holes: Vec::new(),
    };
    let back = |w: Point| {
        let d = (w.0 - c.0, w.1 - c.1);
        let s = d.0 * u.0 + d.1 * u.1;
        let b = d.0 * v.0 + d.1 * v.1;
        to_image(s, b / sigma)
    };
    for poly in zone::intersection(&p.region, &strip).0 {
        parts.push(Polygon {
            exterior: poly.exterior.iter().map(|&w| back(w)).collect(),
            holes: poly
                .holes
                .iter()
                .map(|h| h.iter().map(|&w| back(w)).collect())
                .collect(),
        });
    }
}

/// Intervals of the line `c + s·u` (plane coordinates, `v` across it) inside
/// `region`, by even-odd crossings.
fn line_intervals(region: &MultiPolygon, c: Point, u: Point, v: Point) -> Vec<(f64, f64)> {
    let mut crossings = Vec::new();
    for poly in &region.0 {
        for ring in std::iter::once(&poly.exterior).chain(&poly.holes) {
            let n = ring.len();
            for i in 0..n {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                let da = (a.0 - c.0) * v.0 + (a.1 - c.1) * v.1;
                let db = (b.0 - c.0) * v.0 + (b.1 - c.1) * v.1;
                if (da > 0.0) != (db > 0.0) {
                    let k = da / (da - db);
                    let x = (a.0 + (b.0 - a.0) * k - c.0, a.1 + (b.1 - a.1) * k - c.1);
                    crossings.push(x.0 * u.0 + x.1 * u.1);
                }
            }
        }
    }
    crossings.sort_by(f64::total_cmp);
    crossings
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[a, b]| (a, b))
        .filter(|(a, b)| b > a)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtstruct::testing::*;
    use crate::rtstruct::{GeometryReference, Roi, RtStruct, StructureGeometry};

    fn phantom_section(roi: i32, plane: &ImagePlane, size: (u32, u32)) -> RoiSection {
        section(phantom_geometry().roi(roi).unwrap(), plane, size)
    }

    fn area(roi: i32, plane: &ImagePlane, size: (u32, u32)) -> f64 {
        section_area_mm2(&phantom_section(roi, plane, size), plane)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.05
    }

    #[test]
    fn native_slice_shows_the_contour_it_carries() {
        let a = area(2, &ct_plane(32), CT_SIZE);
        assert!(close(a, 2822.89), "{a}");
        let a = area(2, &ct_plane(45), CT_SIZE);
        assert!(close(a, 702.59), "{a}");
        assert!(phantom_section(2, &ct_plane(17), CT_SIZE).is_empty());
        assert!(phantom_section(2, &ct_plane(47), CT_SIZE).is_empty());
    }

    #[test]
    fn section_edges_fall_on_pixel_boundaries() {
        let s = phantom_section(3, &ct_plane(10), CT_SIZE);
        let ((x0, y0), (x1, y1)) = s.fill.bounds().unwrap();
        assert_eq!((x0, y0, x1, y1), (168.0, 168.0, 208.0, 208.0));
    }

    #[test]
    fn pixel_centres_inside_the_ring_are_1200() {
        let s = phantom_section(3, &ct_plane(12), CT_SIZE);
        let inside = (0..256)
            .flat_map(|r| (0..256).map(move |c| (c as f64 + 0.5, r as f64 + 0.5)))
            .filter(|p| s.fill.contains(*p))
            .count();
        assert_eq!(inside, 1200);
        assert!(close(area(3, &ct_plane(12), CT_SIZE), 1200.0));
    }

    #[test]
    fn sparse_contours_are_not_copied_to_other_slices() {
        let shown: Vec<usize> = (40..64)
            .filter(|&k| !phantom_section(5, &ct_plane(k), CT_SIZE).is_empty())
            .collect();
        assert_eq!(shown, vec![50, 55]);
        assert!(close(area(5, &ct_plane(50), CT_SIZE), 400.0));
    }

    #[test]
    fn neighbouring_slabs_never_claim_the_same_plane() {
        // Contours at z = 0 and z = 2 (half slab 1): the plane z = 1 is in the
        // second slab only, z = 3 in none.
        let rt = RtStruct {
            rois: vec![Roi {
                number: 1,
                contours: vec![
                    closed(square(0.0, 0.0, 10.0)),
                    closed(square(2.0, 0.0, 20.0)),
                ],
                ..Roi::default()
            }],
            ..RtStruct::default()
        };
        let g = StructureGeometry::build(&rt, &axial_reference());
        let mut plane = ct_plane(0);
        plane.position.z = 1.0;
        let s = section(&g.rois[0], &plane, CT_SIZE);
        assert!(close(section_area_mm2(&s, &plane), 400.0));
        plane.position.z = 3.0;
        assert!(section(&g.rois[0], &plane, CT_SIZE).is_empty());
    }

    #[test]
    fn sagittal_section_is_one_staircase_polygon() {
        let plane = sagittal_plane(0.0);
        let s = phantom_section(2, &plane, SAGITTAL_SIZE);
        assert_eq!(s.fill.0.len(), 1, "{:?}", s.fill);
        let a = section_area_mm2(&s, &plane);
        assert!(close(a, 2809.25), "{a}");
        // The body covers the whole slab range: 220 mm × 128 mm.
        let body = area(1, &plane, SAGITTAL_SIZE);
        assert!(close(body, 28160.0), "{body}");
    }

    #[test]
    fn sagittal_section_of_sparse_contours_has_gaps() {
        let plane = sagittal_plane(-70.0);
        let s = phantom_section(5, &plane, SAGITTAL_SIZE);
        assert_eq!(s.fill.0.len(), 2);
        assert!(close(section_area_mm2(&s, &plane), 80.0));
    }

    #[test]
    fn oblique_plane_matches_a_fine_voxelisation() {
        // The GTV cut by a plane through (0, 0, 64) tilted by 30° about y.
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let plane = ImagePlane {
            position: Vec3::new(-100.0 * c, -100.0, 64.0 + 100.0 * s),
            row_cosines: Vec3::new(c, 0.0, -s),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        let geometry = phantom_geometry();
        let gtv = geometry.roi(2).unwrap();
        let got = section_area_mm2(&section(gtv, &plane, (200, 200)), &plane);
        // Sample the image every 0.1 mm: in the slab of a plane, inside its region.
        let step = 0.1;
        let mut count = 0usize;
        let n = (200.0 / step) as usize;
        for j in 0..n {
            for i in 0..n {
                let w = crate::annotation::image_to_world(
                    Some(&plane),
                    ((i as f64 + 0.5) * step, (j as f64 + 0.5) * step),
                );
                if gtv.planes.iter().any(|p| {
                    let d = p.normal.dot(w) - p.offset;
                    d >= -p.half_thickness
                        && d < p.half_thickness
                        && p.region.contains(p.to_plane(w))
                }) {
                    count += 1;
                }
            }
        }
        let expected = count as f64 * step * step;
        assert!(
            (got - expected).abs() / expected < 0.01,
            "{got} vs {expected}"
        );
    }

    #[test]
    fn overlapping_structures_stay_independent() {
        assert!(close(area(1, &ct_plane(32), CT_SIZE), 37998.01));
        assert!(close(area(2, &ct_plane(32), CT_SIZE), 2822.89));
    }

    #[test]
    fn point_shows_on_its_slice_only() {
        assert_eq!(
            phantom_section(4, &ct_plane(32), CT_SIZE).points,
            vec![(128.5, 128.5)]
        );
        assert!(phantom_section(4, &ct_plane(31), CT_SIZE).is_empty());
        assert!(phantom_section(4, &ct_plane(33), CT_SIZE).is_empty());
    }

    #[test]
    fn open_contour_shows_on_its_plane_only() {
        assert_eq!(phantom_section(6, &ct_plane(32), CT_SIZE).lines[0].len(), 3);
        assert!(phantom_section(6, &ct_plane(31), CT_SIZE).is_empty());
        assert!(
            phantom_section(6, &sagittal_plane(-40.0), SAGITTAL_SIZE)
                .lines
                .is_empty()
        );
    }

    #[test]
    fn other_frame_structures_show_nothing() {
        assert!(phantom_section(7, &ct_plane(32), CT_SIZE).is_empty());
    }

    #[test]
    fn section_is_clipped_to_the_image() {
        let s = phantom_section(1, &ct_plane(10), (100, 100));
        let ((x0, y0), (x1, y1)) = s.fill.bounds().unwrap();
        assert!(x0 >= 0.0 && y0 >= 0.0 && x1 <= 100.0 && y1 <= 100.0);
        assert_eq!((x1, y1), (100.0, 100.0));
        // The image's far corner (−28.5, −28.5) is inside the body, its near
        // corner (−128.5, −128.5) outside.
        assert!(s.fill.contains((99.0, 99.0)) && !s.fill.contains((1.0, 1.0)));
    }

    #[test]
    fn plane_missing_the_structure_is_empty() {
        let mut plane = ct_plane(0);
        plane.position.z = 500.0;
        assert!(phantom_section(1, &plane, CT_SIZE).is_empty());
        assert!(phantom_section(2, &sagittal_plane(100.0), SAGITTAL_SIZE).is_empty());
    }

    #[test]
    #[ignore = "timing: cargo test --release -p oxideviewer-core section_of_a_large -- --ignored"]
    fn section_of_a_large_structure_set_is_fast() {
        // 40 structures × 100 planes × 200 vertices, cut by a sagittal plane.
        let rois = (0..40)
            .map(|i| Roi {
                number: i + 1,
                contours: (0..100)
                    .map(|k| closed(polygon(200, 20.0 + i as f64, 2.0 * k as f64)))
                    .collect(),
                ..Roi::default()
            })
            .collect();
        let rt = RtStruct {
            rois,
            ..RtStruct::default()
        };
        let reference = GeometryReference {
            frame_of_reference_uid: None,
            ..axial_reference()
        };
        let g = StructureGeometry::build(&rt, &reference);
        let plane = sagittal_plane(5.0);
        let start = std::time::Instant::now();
        let runs = 20;
        for _ in 0..runs {
            for roi in &g.rois {
                std::hint::black_box(section(roi, &plane, (256, 128)));
            }
        }
        let per_plane = start.elapsed() / runs;
        println!("40 structures, sagittal plane: {per_plane:?}");
        assert!(per_plane.as_millis() < 5, "{per_plane:?}");
    }
}
