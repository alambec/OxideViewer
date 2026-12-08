//! Geometry of the multi-point annotations: closed regions (polygon,
//! freehand), Cobb angles and polylines.
//!
//! Points are continuous image coordinates (pixel `(c, r)` covers
//! `[c, c+1) × [r, r+1)`) unless said otherwise; distances and areas follow
//! the pixel spacing of the image plane when there is one.

use crate::geometry::{ImagePlane, Vec3};
use crate::seg::paint::polygon_pixels;
use crate::zone;

/// Largest number of vertices of a freehand region once simplified.
pub const FREEHAND_MAX_VERTICES: usize = 4096;

/// Tolerance of the simplification of a freehand region (image pixels):
/// small enough not to change its area. Douglas-Peucker cuts every convex
/// part with chords, losing about 4/3 · tolerance / radius of the area (1.7 %
/// for a 0.25 px tolerance on a 20 px radius); the tolerance only grows when
/// the outline would keep more than `FREEHAND_MAX_VERTICES` vertices.
pub const FREEHAND_TOLERANCE_PX: f64 = 0.01;

/// Smallest area of a closed region (image pixels²): below, it is flat.
const MIN_AREA_PX2: f64 = 0.25;

fn finite(points: &[(f64, f64)]) -> bool {
    points.iter().all(|p| p.0.is_finite() && p.1.is_finite())
}

/// `points` without consecutive repeats (nor a last point equal to the
/// first): the vertices of a closed ring.
pub fn ring_vertices(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut ring: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    for &p in points {
        if ring.last() != Some(&p) {
            ring.push(p);
        }
    }
    while ring.len() > 1 && ring.last() == ring.first() {
        ring.pop();
    }
    ring
}

/// Even-odd area of the closed polygon `points` in image pixels² (a
/// self-intersecting outline counts each of its lobes once); 0 for fewer
/// than 3 vertices or a non-finite point.
pub fn closed_area_px2(points: &[(f64, f64)]) -> f64 {
    let ring = ring_vertices(points);
    if ring.len() < 3 || !finite(&ring) {
        return 0.0;
    }
    zone::even_odd(&[ring]).area()
}

/// Even-odd area of the closed polygon `points` in mm² (px² without
/// geometry): the image-plane area scaled by the column and row spacings.
pub fn closed_area_mm2(points: &[(f64, f64)], plane: Option<&ImagePlane>) -> f64 {
    let (sx, sy) = plane.map_or((1.0, 1.0), |p| (p.col_spacing, p.row_spacing));
    closed_area_px2(points) * sx * sy
}

/// Pixels `(col, row)` of a `cols × rows` image whose centre is inside the
/// closed polygon `points` (even-odd rule, as `seg::paint::polygon_pixels`).
pub fn closed_pixels(points: &[(f64, f64)], cols: u32, rows: u32) -> Vec<(u32, u32)> {
    let ring = ring_vertices(points);
    if ring.len() < 3 || !finite(&ring) {
        return Vec::new();
    }
    polygon_pixels(&ring, cols as usize, rows as usize)
        .into_iter()
        .map(|(c, r)| (c as u32, r as u32))
        .collect()
}

/// Whether a closed region is too small to mean anything: fewer than 3
/// distinct vertices, a non-finite point, or less than a quarter of a pixel.
pub fn closed_is_degenerate(points: &[(f64, f64)]) -> bool {
    closed_area_px2(points) < MIN_AREA_PX2
}

/// Unit direction (mm) of the segment `a → b`, flipped when its image
/// direction does not point along `axis` (a positive dot product), or, when
/// it is square to `axis` or without one, along the image: towards
/// increasing columns, or increasing rows for a vertical segment. `image`
/// gives the orientation, `world` the direction measured (mm).
fn oriented(image: [(f64, f64); 2], world: [Vec3; 2], axis: Option<(f64, f64)>) -> Option<Vec3> {
    let (di, dj) = (image[1].0 - image[0].0, image[1].1 - image[0].1);
    let d = world[1] - world[0];
    let n = d.norm();
    if !(n.is_finite() && n > 0.0) || !(di.is_finite() && dj.is_finite()) {
        return None;
    }
    let along = axis.map_or(0.0, |(x, y)| di * x + dj * y);
    let flip = if along != 0.0 {
        along < 0.0
    } else {
        di < 0.0 || (di == 0.0 && dj < 0.0)
    };
    Some(d.scale(if flip { -1.0 / n } else { 1.0 / n }))
}

/// Whether the closed image segments `a b` and `c d` have a common point.
fn segments_meet(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let cross = |o: (f64, f64), p: (f64, f64), q: (f64, f64)| {
        (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0)
    };
    let within = |o: (f64, f64), p: (f64, f64), q: (f64, f64)| {
        q.0 >= o.0.min(p.0) && q.0 <= o.0.max(p.0) && q.1 >= o.1.min(p.1) && q.1 <= o.1.max(p.1)
    };
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    (d1 == 0.0 && within(c, d, a))
        || (d2 == 0.0 && within(c, d, b))
        || (d3 == 0.0 && within(a, b, c))
        || (d4 == 0.0 && within(a, b, d))
}

/// Cobb angle (degrees, in `[0, 180)`) between the segments `points[0..2]`
/// and `points[2..4]`, measured on their patient directions (`world`, mm)
/// once each is oriented in the image, whatever the camera:
///
/// - when the segments stand apart, along the spine: the step `s` from the
///   middle of segment 1 to that of segment 2 is at least half their mean
///   image length, or the segments do not meet, each points along
///   `(−s.y, s.x)`, square to that step (two parallel endplates give 0°,
///   and the angle does not jump to its supplement when the endplates turn
///   past the vertical of the image);
/// - otherwise (crossing or overlapping segments), each points towards
///   increasing columns of the image (increasing rows when vertical).
///
/// `None` for an empty segment.
pub fn cobb_angle(image: &[(f64, f64)], world: &[Vec3]) -> Option<f64> {
    let ([a, b, c, d], [wa, wb, wc, wd]) = (image, world) else {
        return None;
    };
    let mid = |p: &(f64, f64), q: &(f64, f64)| ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
    let (m1, m2) = (mid(a, b), mid(c, d));
    let s = (m2.0 - m1.0, m2.1 - m1.1);
    let length = |p: &(f64, f64), q: &(f64, f64)| (q.0 - p.0).hypot(q.1 - p.1);
    let mean = (length(a, b) + length(c, d)) / 2.0;
    let apart = s.0.hypot(s.1) >= 0.5 * mean || !segments_meet(*a, *b, *c, *d);
    let axis = (apart && (s.0 != 0.0 || s.1 != 0.0)).then_some((-s.1, s.0));
    let u = oriented([*a, *b], [*wa, *wb], axis)?;
    let v = oriented([*c, *d], [*wc, *wd], axis)?;
    let cos = u.dot(v).clamp(-1.0, 1.0);
    let angle = cos.acos().to_degrees();
    angle.is_finite().then_some(angle)
}

/// Total length of the open polyline `world` (mm, or px when the points are
/// image coordinates): the sum of its segments, empty ones adding nothing;
/// `None` for fewer than 2 points or a non-finite one.
pub fn polyline_length(world: &[Vec3]) -> Option<f64> {
    if world.len() < 2 {
        return None;
    }
    let length: f64 = world.windows(2).map(|w| (w[1] - w[0]).norm()).sum();
    length.is_finite().then_some(length)
}

/// Number of non-empty segments of a polyline.
pub fn polyline_segments(world: &[Vec3]) -> usize {
    world
        .windows(2)
        .filter(|w| (w[1] - w[0]).norm() > 0.0)
        .count()
}

/// A freehand outline closed and simplified (Douglas-Peucker on the ring)
/// within `tolerance` image pixels, the tolerance doubled until at most
/// `max_vertices` remain; empty if the outline has a non-finite point.
pub fn simplify_ring(
    points: &[(f64, f64)],
    tolerance: f64,
    max_vertices: usize,
) -> Vec<(f64, f64)> {
    let ring = ring_vertices(points);
    if !finite(&ring) {
        return Vec::new();
    }
    let mut tolerance = tolerance.max(f64::MIN_POSITIVE);
    loop {
        let simplified = zone::simplify_ring(&ring, tolerance);
        // Douglas-Peucker always keeps at least the two halves' ends.
        if simplified.len() <= max_vertices.max(4) || !tolerance.is_finite() {
            return simplified;
        }
        tolerance *= 2.0;
    }
}

/// Whether `at` is within `tolerance` of the outline `points` (screen
/// pixels), closed when `closed`: grabbing a freehand region by its edge.
pub fn hit_outline(points: &[(f64, f64)], at: (f64, f64), tolerance: f64, closed: bool) -> bool {
    let n = points.len();
    if n == 0 {
        return false;
    }
    if n == 1 {
        return (points[0].0 - at.0).hypot(points[0].1 - at.1) <= tolerance;
    }
    let segments = if closed { n } else { n - 1 };
    (0..segments).any(|i| {
        let (a, b) = (points[i], points[(i + 1) % n]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((at.0 - a.0) * dx + (at.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (a.0 + t * dx - at.0).hypot(a.1 + t * dy - at.1) <= tolerance
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotation::{image_to_world, world_to_image};

    /// Axial plane of 1 mm pixels, centre of the image at the origin.
    fn axial(spacing: (f64, f64)) -> ImagePlane {
        ImagePlane {
            position: Vec3::new(-100.0, -100.0, 0.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: spacing.1,
            col_spacing: spacing.0,
            slice_thickness: None,
        }
    }

    /// Image points of patient points `(x, y)` of the plane z = 0.
    fn on(plane: &ImagePlane, mm: &[(f64, f64)]) -> (Vec<(f64, f64)>, Vec<Vec3>) {
        let world: Vec<Vec3> = mm.iter().map(|&(x, y)| Vec3::new(x, y, 0.0)).collect();
        let image = world
            .iter()
            .map(|&w| world_to_image(Some(plane), w))
            .collect();
        (image, world)
    }

    fn cobb_mm(plane: &ImagePlane, mm: &[(f64, f64)]) -> Option<f64> {
        let (image, world) = on(plane, mm);
        cobb_angle(&image, &world)
    }

    #[test]
    fn cobb_angle_of_known_lines() {
        let p = axial((1.0, 1.0));
        let expected = 2.0 * 0.5f64.atan().to_degrees();
        let (a, b, c, d) = ((-40.0, -20.0), (40.0, 20.0), (-40.0, 20.0), (40.0, -20.0));
        for segments in [[a, b, c, d], [b, a, c, d], [a, b, d, c], [b, a, d, c]] {
            let angle = cobb_mm(&p, &segments).unwrap();
            assert!((angle - expected).abs() < 1e-6, "{angle} != {expected}");
        }
        assert!((expected - 53.1301).abs() < 1e-4);
    }

    #[test]
    fn cobb_angle_beyond_90_degrees() {
        let p = axial((1.0, 1.0));
        let t = 60f64.to_radians().tan();
        let angle = cobb_mm(
            &p,
            &[(0.0, 0.0), (10.0, 10.0 * t), (0.0, 0.0), (10.0, -10.0 * t)],
        )
        .unwrap();
        assert!((angle - 120.0).abs() < 1e-9, "{angle}");
    }

    #[test]
    fn cobb_of_parallel_segments_is_zero() {
        let p = axial((1.0, 1.0));
        let angle = cobb_mm(
            &p,
            &[(-10.0, 0.0), (10.0, 5.0), (30.0, 20.0), (-10.0, 10.0)],
        )
        .unwrap();
        assert!(angle.abs() < 1e-6, "{angle}");
        // Vertical segments drawn in opposite directions.
        let vertical = cobb_mm(&p, &[(0.0, 0.0), (0.0, 10.0), (5.0, 10.0), (5.0, 0.0)]).unwrap();
        assert!(vertical.abs() < 1e-9);
    }

    #[test]
    fn cobb_of_near_vertical_parallel_endplates_stays_small() {
        // Review of 2026-11-20: oriented by the sign of the column delta,
        // these read 179.4° instead of 0.6°.
        let p = axial((1.0, 1.0));
        let image = [(0.0, 0.0), (0.5, 100.0), (10.0, 0.0), (9.5, 100.0)];
        let world: Vec<Vec3> = image.iter().map(|&(x, y)| Vec3::new(x, y, 0.0)).collect();
        let angle = cobb_angle(&image, &world).unwrap();
        let expected = 2.0 * (0.5f64 / 100.0).atan().to_degrees();
        assert!((angle - expected).abs() < 1e-9, "{angle} != {expected}");
        assert!((angle - 0.573).abs() < 1e-3, "{angle}");
        // Drawn the other way round, the same.
        let image = [(0.5, 100.0), (0.0, 0.0), (9.5, 100.0), (10.0, 0.0)];
        let angle = cobb_angle(&image, &world_of(&p, &image)).unwrap();
        assert!((angle - expected).abs() < 1e-9, "{angle}");
    }

    /// Patient points of image points of `plane`.
    fn world_of(plane: &ImagePlane, image: &[(f64, f64)]) -> Vec<Vec3> {
        image
            .iter()
            .map(|&p| image_to_world(Some(plane), p))
            .collect()
    }

    #[test]
    fn cobb_of_a_horizontal_spine_is_that_of_the_vertical_one() {
        let p = axial((1.0, 1.0));
        // Vertical spine: endplates tilted opposite ways, 80 mm apart.
        let vertical = [(-40.0, -50.0), (40.0, -30.0), (-40.0, 50.0), (40.0, 30.0)];
        let expected = 2.0 * (20.0f64 / 80.0).atan().to_degrees();
        // The same figure turned a quarter: (x, y) → (−y, x).
        let horizontal: Vec<(f64, f64)> = vertical.iter().map(|&(x, y)| (-y, x)).collect();
        for figure in [vertical.to_vec(), horizontal] {
            let angle = cobb_mm(&p, &figure).unwrap();
            assert!((angle - expected).abs() < 1e-9, "{angle} != {expected}");
            // Whatever the drawing direction of each endplate.
            let reversed = [figure[1], figure[0], figure[3], figure[2]];
            let angle = cobb_mm(&p, &reversed).unwrap();
            assert!((angle - expected).abs() < 1e-9, "{angle} != {expected}");
        }
    }

    #[test]
    fn cobb_of_crossing_segments_a_pixel_apart_keeps_the_image_rule() {
        let p = axial((1.0, 1.0));
        let expected = 2.0 * 0.5f64.atan().to_degrees();
        // The crossing pair of `cobb_angle_of_known_lines`, segment 2 moved
        // by one pixel: the middles a pixel apart do not tell a spine.
        let (a, b, c, d) = ((-40.0, -20.0), (40.0, 20.0), (-39.0, 20.0), (41.0, -20.0));
        for segments in [[a, b, c, d], [b, a, c, d], [a, b, d, c], [b, a, d, c]] {
            let angle = cobb_mm(&p, &segments).unwrap();
            assert!((angle - expected).abs() < 1e-6, "{angle} != {expected}");
        }
    }

    #[test]
    fn cobb_with_anisotropic_pixels() {
        // 0.5 mm columns, 1 mm rows: the angle is that of the millimetres.
        let p = axial((0.5, 1.0));
        let expected = 2.0 * 0.5f64.atan().to_degrees();
        let angle = cobb_mm(
            &p,
            &[(-40.0, -20.0), (40.0, 20.0), (-40.0, 20.0), (40.0, -20.0)],
        )
        .unwrap();
        assert!((angle - expected).abs() < 1e-6);
        // In pixels the same segments would give another angle.
        let (image, _) = on(
            &p,
            &[(-40.0, -20.0), (40.0, 20.0), (-40.0, 20.0), (40.0, -20.0)],
        );
        let pixels: Vec<Vec3> = image.iter().map(|&(x, y)| Vec3::new(x, y, 0.0)).collect();
        let in_pixels = cobb_angle(&image, &pixels).unwrap();
        assert!((in_pixels - expected).abs() > 1.0);
    }

    #[test]
    fn cobb_degenerate_segment_is_none() {
        let p = axial((1.0, 1.0));
        assert_eq!(
            cobb_mm(&p, &[(1.0, 1.0), (1.0, 1.0), (0.0, 0.0), (5.0, 5.0)]),
            None
        );
        assert_eq!(cobb_mm(&p, &[(0.0, 0.0), (5.0, 5.0)]), None);
        assert_eq!(
            cobb_mm(&p, &[(f64::NAN, 0.0), (5.0, 5.0), (0.0, 0.0), (5.0, 0.0)]),
            None
        );
    }

    #[test]
    fn polyline_length_sums_3d_segments() {
        let points = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            Vec3::new(3.0, 4.0, 5.0),
            Vec3::new(3.0, 1.0, 9.0),
        ];
        assert!((polyline_length(&points).unwrap() - 15.0).abs() < 1e-12);
        assert_eq!(polyline_length(&points[..1]), None);
        assert_eq!(
            polyline_length(&[Vec3::new(0.0, 0.0, 0.0), Vec3::new(f64::NAN, 0.0, 0.0)]),
            None
        );
    }

    #[test]
    fn polyline_skips_zero_segments() {
        let points = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            Vec3::new(6.0, 8.0, 0.0),
        ];
        assert!((polyline_length(&points).unwrap() - 10.0).abs() < 1e-12);
        assert_eq!(polyline_segments(&points), 2);
    }

    fn square(c: (f64, f64), half: f64) -> Vec<(f64, f64)> {
        vec![
            (c.0 - half, c.1 - half),
            (c.0 + half, c.1 - half),
            (c.0 + half, c.1 + half),
            (c.0 - half, c.1 + half),
        ]
    }

    #[test]
    fn polygon_area_of_a_square() {
        let p = axial((1.0, 1.0));
        let (image, _) = on(&p, &square((0.0, 0.0), 10.0));
        assert!((closed_area_mm2(&image, Some(&p)) - 400.0).abs() < 1e-6);
        assert_eq!(closed_pixels(&image, 256, 256).len(), 400);
        // The same with the first point repeated at the end.
        let mut closed = image.clone();
        closed.push(image[0]);
        assert!((closed_area_mm2(&closed, Some(&p)) - 400.0).abs() < 1e-6);
        assert_eq!(closed_pixels(&closed, 256, 256).len(), 400);
    }

    #[test]
    fn polygon_area_with_anisotropic_pixels() {
        let p = axial((0.5, 2.0));
        let (image, _) = on(&p, &square((0.0, 0.0), 10.0));
        // 40 × 10 pixels of 1 mm².
        assert!((closed_area_px2(&image) - 400.0).abs() < 1e-6);
        assert!((closed_area_mm2(&image, Some(&p)) - 400.0).abs() < 1e-6);
        assert_eq!(closed_pixels(&image, 512, 512).len(), 400);
        assert!((closed_area_mm2(&image, None) - 400.0).abs() < 1e-6);
    }

    #[test]
    fn self_intersecting_polygon_uses_even_odd() {
        // A bow tie of two triangles of 50 px² each (shoelace would give 0).
        let bow_tie = [(0.0, 0.0), (10.0, 10.0), (10.0, 0.0), (0.0, 10.0)];
        assert!((closed_area_px2(&bow_tie) - 50.0).abs() < 1e-6);
        let pixels = closed_pixels(&bow_tie, 20, 20);
        // Centres strictly inside either triangle: symmetric, about 50 pixels.
        assert!((40..=60).contains(&pixels.len()), "{}", pixels.len());
        // Its lobes are left and right of the crossing.
        assert!(pixels.contains(&(1, 5)) && pixels.contains(&(8, 5)));
        assert!(!pixels.contains(&(5, 1)) && !pixels.contains(&(5, 8)));
        // A pentagram: its centre is outside by the even-odd rule.
        let star: Vec<(f64, f64)> = (0..5)
            .map(|k| {
                let a = (k as f64 * 144.0 - 90.0).to_radians();
                (50.0 + 40.0 * a.cos(), 50.0 + 40.0 * a.sin())
            })
            .collect();
        assert!(!closed_pixels(&star, 100, 100).contains(&(49, 49)));
        let lobes = closed_area_px2(&star);
        assert!(lobes > 0.0 && lobes < 0.5 * std::f64::consts::PI * 1600.0);
    }

    #[test]
    fn concave_polygon_pixels() {
        // A "U": 6 × 6 square without its 2 × 4 notch from the top.
        let u = [
            (0.0, 0.0),
            (2.0, 0.0),
            (2.0, 4.0),
            (4.0, 4.0),
            (4.0, 0.0),
            (6.0, 0.0),
            (6.0, 6.0),
            (0.0, 6.0),
        ];
        assert!((closed_area_px2(&u) - 28.0).abs() < 1e-9);
        let pixels = closed_pixels(&u, 10, 10);
        assert_eq!(pixels.len(), 28);
        assert!(!pixels.contains(&(2, 1)) && !pixels.contains(&(3, 3)));
        assert!(pixels.contains(&(3, 4)) && pixels.contains(&(1, 1)));
    }

    #[test]
    fn closed_pixels_match_polygon_pixels() {
        let outline = [(1.3, 2.7), (8.9, 1.1), (7.2, 9.4), (3.3, 6.6)];
        let ours = closed_pixels(&outline, 12, 12);
        let theirs: Vec<(u32, u32)> = polygon_pixels(&outline, 12, 12)
            .into_iter()
            .map(|(c, r)| (c as u32, r as u32))
            .collect();
        assert_eq!(ours, theirs);
        // Clipped to the image.
        assert!(
            closed_pixels(
                &[(-5.0, -5.0), (3.0, -5.0), (3.0, 3.0), (-5.0, 3.0)],
                10,
                10
            )
            .iter()
            .all(|&(c, r)| c < 3 && r < 3)
        );
    }

    fn circle(radius: f64, n: usize, centre: (f64, f64)) -> Vec<(f64, f64)> {
        (0..n)
            .map(|k| {
                let a = k as f64 * std::f64::consts::TAU / n as f64;
                (centre.0 + radius * a.cos(), centre.1 + radius * a.sin())
            })
            .collect()
    }

    #[test]
    fn freehand_circle_area() {
        let disc = std::f64::consts::PI * 400.0;
        let outline = circle(20.0, 360, (50.0, 50.0));
        assert!((closed_area_px2(&outline) - disc).abs() / disc < 0.005);
        let simplified = simplify_ring(&outline, FREEHAND_TOLERANCE_PX, FREEHAND_MAX_VERTICES);
        assert!(simplified.len() <= FREEHAND_MAX_VERTICES && simplified.len() >= 3);
        assert!((closed_area_px2(&simplified) - disc).abs() / disc < 0.005);
        // A small region keeps its area too: radius 5 px drawn every 2 px.
        let small = circle(5.0, 16, (20.0, 20.0));
        let kept = simplify_ring(&small, FREEHAND_TOLERANCE_PX, FREEHAND_MAX_VERTICES);
        assert!((closed_area_px2(&kept) - closed_area_px2(&small)).abs() < 1e-9);
        // Collinear points on a straight edge go.
        let edge = [
            (0.0, 0.0),
            (1.0, 0.0),
            (2.0, 0.0),
            (3.0, 0.0),
            (3.0, 3.0),
            (0.0, 3.0),
        ];
        assert_eq!(
            simplify_ring(&edge, FREEHAND_TOLERANCE_PX, FREEHAND_MAX_VERTICES).len(),
            4
        );
    }

    #[test]
    fn freehand_vertex_cap() {
        // 50 000 noisy points: a ragged circle that no 0.25 px tolerance simplifies enough.
        let mut seed = 12345u64;
        let mut noise = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5
        };
        let outline: Vec<(f64, f64)> = circle(200.0, 50_000, (300.0, 300.0))
            .into_iter()
            .map(|(x, y)| (x + 3.0 * noise(), y + 3.0 * noise()))
            .collect();
        let simplified = simplify_ring(&outline, FREEHAND_TOLERANCE_PX, FREEHAND_MAX_VERTICES);
        assert!(
            simplified.len() <= FREEHAND_MAX_VERTICES,
            "{}",
            simplified.len()
        );
        let disc = std::f64::consts::PI * 200.0 * 200.0;
        assert!((closed_area_px2(&simplified) - disc).abs() / disc < 0.02);
    }

    #[test]
    fn roi_with_nan_point_is_degenerate() {
        let mut outline = square((5.0, 5.0), 3.0);
        outline[2].0 = f64::NAN;
        assert!(closed_is_degenerate(&outline));
        assert_eq!(closed_area_px2(&outline), 0.0);
        assert!(closed_pixels(&outline, 10, 10).is_empty());
        assert!(simplify_ring(&outline, 0.25, 10).is_empty());
    }

    #[test]
    fn two_point_polygon_is_degenerate() {
        assert!(closed_is_degenerate(&[(0.0, 0.0), (5.0, 5.0)]));
        // Three points of which two repeat, or collinear ones.
        assert!(closed_is_degenerate(&[
            (0.0, 0.0),
            (5.0, 5.0),
            (5.0, 5.0),
            (0.0, 0.0)
        ]));
        assert!(closed_is_degenerate(&[
            (0.0, 0.0),
            (5.0, 5.0),
            (10.0, 10.0)
        ]));
        assert!(!closed_is_degenerate(&[(0.0, 0.0), (5.0, 0.0), (5.0, 5.0)]));
        assert!(closed_is_degenerate(&[]));
    }

    #[test]
    fn hit_outline_finds_edges() {
        let outline = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        assert!(hit_outline(&outline, (5.0, 1.0), 2.0, true));
        // The closing edge only when closed.
        assert!(hit_outline(&outline, (5.0, 5.5), 2.0, true));
        assert!(!hit_outline(&outline, (5.0, 5.5), 0.1, false));
        assert!(!hit_outline(&outline, (20.0, 20.0), 2.0, true));
        assert!(!hit_outline(&[], (0.0, 0.0), 2.0, true));
    }

    #[test]
    fn image_points_of_the_world_round_trip() {
        let p = axial((0.7, 0.9));
        let w = image_to_world(Some(&p), (3.25, 4.5));
        let back = world_to_image(Some(&p), w);
        assert!((back.0 - 3.25).abs() < 1e-12 && (back.1 - 4.5).abs() < 1e-12);
    }
}
