//! Vector zones drawn on a slide: multipolygons in base-level pixels of the
//! slide, edited with brush, eraser and contour strokes through boolean
//! operations (`i_overlay`, pure Rust), then simplified with a tolerance
//! tied to the zoom so that the precision follows the drawing scale.

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::simplify::SimplifyShape;
use i_overlay::float::single::SingleFloatOverlay;

use crate::seg::Code;
use crate::uid::generate_uid;

pub type Point = (f64, f64);
/// A closed ring, without repeating its first point.
pub type Ring = Vec<Point>;

/// Sides of the discs of the brush.
const DISC_SIDES: usize = 32;

/// An outer ring with its holes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Polygon {
    pub exterior: Ring,
    pub holes: Vec<Ring>,
}

/// Disjoint polygons.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MultiPolygon(pub Vec<Polygon>);

type Shape = Vec<Vec<[f64; 2]>>;

fn to_contour(ring: &Ring) -> Vec<[f64; 2]> {
    ring.iter().map(|&(x, y)| [x, y]).collect()
}

fn to_ring(contour: &[[f64; 2]]) -> Ring {
    contour.iter().map(|p| (p[0], p[1])).collect()
}

fn shape_of(p: &Polygon) -> Shape {
    std::iter::once(&p.exterior)
        .chain(&p.holes)
        .map(to_contour)
        .collect()
}

fn from_shapes(shapes: Vec<Shape>) -> MultiPolygon {
    MultiPolygon(
        shapes
            .into_iter()
            .filter_map(|shape| {
                let mut contours = shape.iter().map(|c| to_ring(c));
                let exterior = contours.next()?;
                let polygon = Polygon {
                    exterior,
                    holes: contours.filter(|h| h.len() >= 3).collect(),
                };
                (polygon.exterior.len() >= 3 && polygon.area() > 0.0).then_some(polygon)
            })
            .collect(),
    )
}

/// Signed area of a ring (shoelace), positive for one orientation.
fn signed_area(ring: &[Point]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
        / 2.0
}

/// Even-odd crossing test of `p` against `ring`.
fn crosses(ring: &[Point], p: Point) -> bool {
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + n - 1) % n]);
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
    }
    inside
}

impl Polygon {
    pub fn area(&self) -> f64 {
        signed_area(&self.exterior).abs()
            - self.holes.iter().map(|h| signed_area(h).abs()).sum::<f64>()
    }
}

impl MultiPolygon {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn area(&self) -> f64 {
        self.0.iter().map(Polygon::area).sum()
    }

    pub fn vertex_count(&self) -> usize {
        self.0
            .iter()
            .map(|p| p.exterior.len() + p.holes.iter().map(Vec::len).sum::<usize>())
            .sum()
    }

    /// Whether `p` is inside a part and outside its holes.
    pub fn contains(&self, p: Point) -> bool {
        self.0
            .iter()
            .any(|poly| crosses(&poly.exterior, p) && !poly.holes.iter().any(|h| crosses(h, p)))
    }

    /// Bounding box `(min, max)`.
    pub fn bounds(&self) -> Option<(Point, Point)> {
        let mut points = self.0.iter().flat_map(|p| p.exterior.iter());
        let first = *points.next()?;
        Some(points.fold((first, first), |(lo, hi), &(x, y)| {
            ((lo.0.min(x), lo.1.min(y)), (hi.0.max(x), hi.1.max(y)))
        }))
    }

    fn shapes(&self) -> Vec<Shape> {
        self.0.iter().map(shape_of).collect()
    }
}

/// The brush footprint from `a` to `b`: two discs of `radius` and the band
/// joining them (a disc when `a == b`).
pub fn capsule(a: Point, b: Point, radius: f64) -> Polygon {
    let radius = radius.abs().max(1e-6);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let step = std::f64::consts::TAU / DISC_SIDES as f64;
    let arc = |c: Point, from: f64, count: usize| -> Vec<Point> {
        (0..count)
            .map(|i| {
                let t = from + step * i as f64;
                (c.0 + radius * t.cos(), c.1 + radius * t.sin())
            })
            .collect::<Vec<_>>()
    };
    if dx.hypot(dy) < 1e-9 {
        return Polygon {
            exterior: arc(a, 0.0, DISC_SIDES),
            holes: Vec::new(),
        };
    }
    // Half disc around `b` facing away from `a`, then around `a`.
    let heading = dy.atan2(dx);
    let half = DISC_SIDES / 2 + 1;
    let mut exterior = arc(b, heading - std::f64::consts::FRAC_PI_2, half);
    exterior.extend(arc(a, heading + std::f64::consts::FRAC_PI_2, half));
    Polygon {
        exterior,
        holes: Vec::new(),
    }
}

/// The area enclosed by a freehand contour (closed between its last and
/// first points); a self-crossing path keeps every enclosed loop. `None`
/// below 3 points or for a null area.
pub fn contour(points: &[Point]) -> Option<Polygon> {
    if points.len() < 3 {
        return None;
    }
    let parts = from_shapes(to_contour(&points.to_vec()).simplify_shape(FillRule::NonZero)).0;
    match parts.len() {
        0 => None,
        1 => parts.into_iter().next(),
        // Several loops (a self-crossing path): one ring through zero-width cuts.
        _ => Some(Polygon {
            exterior: join_parts(&parts),
            holes: Vec::new(),
        }),
    }
}

/// Several disjoint parts as one ring through zero-width cuts from the first
/// point of each part to the first point of the first part (filled by
/// non-zero or even-odd alike).
fn join_parts(parts: &[Polygon]) -> Ring {
    let mut ring = Vec::new();
    let anchor = parts[0].exterior[0];
    for (i, part) in parts.iter().enumerate() {
        let r = keyhole(part);
        if i == 0 {
            ring.extend(r);
            ring.push(anchor);
        } else {
            ring.extend(r.iter().copied());
            ring.push(r[0]);
            ring.push(anchor);
        }
    }
    ring
}

/// Union of a zone with a polygon (brush, contour).
pub fn union(a: &MultiPolygon, b: &Polygon) -> MultiPolygon {
    if a.is_empty() {
        return from_shapes(shape_of(b).simplify_shape(FillRule::EvenOdd));
    }
    from_shapes(
        a.shapes()
            .overlay(&shape_of(b), OverlayRule::Union, FillRule::EvenOdd),
    )
}

/// The region covered by an odd number of `rings` (even-odd across all of
/// them: a ring inside another is a hole, as for the contours of one plane
/// of an RT structure).
pub fn even_odd(rings: &[Ring]) -> MultiPolygon {
    let shape: Shape = rings
        .iter()
        .filter(|r| r.len() >= 3)
        .map(to_contour)
        .collect();
    if shape.is_empty() {
        return MultiPolygon::default();
    }
    from_shapes(shape.simplify_shape(FillRule::EvenOdd))
}

/// Union of many polygons in one pass (pieces of an RT section). Each
/// polygon's exterior is counted +1 and its holes −1 whatever their
/// orientation, so that overlapping pieces unite under the non-zero rule.
pub fn union_all(parts: Vec<Polygon>) -> MultiPolygon {
    let mut shapes: Vec<Shape> = Vec::with_capacity(parts.len());
    for p in parts {
        if p.exterior.len() < 3 {
            continue;
        }
        let mut exterior = p.exterior;
        if signed_area(&exterior) < 0.0 {
            exterior.reverse();
        }
        let mut shape = vec![to_contour(&exterior)];
        for mut hole in p.holes.into_iter().filter(|h| h.len() >= 3) {
            if signed_area(&hole) > 0.0 {
                hole.reverse();
            }
            shape.push(to_contour(&hole));
        }
        shapes.push(shape);
    }
    if shapes.is_empty() {
        return MultiPolygon::default();
    }
    from_shapes(shapes.simplify_shape(FillRule::NonZero))
}

/// Intersection of a zone with a polygon (clipping).
pub fn intersection(a: &MultiPolygon, b: &Polygon) -> MultiPolygon {
    if a.is_empty() || b.exterior.len() < 3 {
        return MultiPolygon::default();
    }
    from_shapes(
        a.shapes()
            .overlay(&shape_of(b), OverlayRule::Intersect, FillRule::EvenOdd),
    )
}

/// Axis-aligned rectangle `[x0, x1] × [y0, y1]`.
pub fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Polygon {
    Polygon {
        exterior: vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)],
        holes: Vec::new(),
    }
}

/// A zone minus a polygon (eraser).
pub fn difference(a: &MultiPolygon, b: &Polygon) -> MultiPolygon {
    if a.is_empty() {
        return MultiPolygon::default();
    }
    from_shapes(
        a.shapes()
            .overlay(&shape_of(b), OverlayRule::Difference, FillRule::EvenOdd),
    )
}

/// Douglas–Peucker on an open polyline, keeping its ends.
fn douglas_peucker(points: &[Point], tolerance: f64, out: &mut Vec<Point>) {
    let (a, b) = (points[0], points[points.len() - 1]);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx.hypot(dy);
    let distance = |p: Point| {
        if length < 1e-12 {
            (p.0 - a.0).hypot(p.1 - a.1)
        } else {
            ((p.0 - a.0) * dy - (p.1 - a.1) * dx).abs() / length
        }
    };
    let (index, max) = points[1..points.len() - 1]
        .iter()
        .enumerate()
        .map(|(i, &p)| (i + 1, distance(p)))
        .fold(
            (0, 0.0),
            |best, cur| if cur.1 > best.1 { cur } else { best },
        );
    if max > tolerance && index > 0 {
        douglas_peucker(&points[..=index], tolerance, out);
        out.pop();
        douglas_peucker(&points[index..], tolerance, out);
    } else {
        out.push(a);
        out.push(b);
    }
}

pub(crate) fn simplify_ring(ring: &Ring, tolerance: f64) -> Ring {
    if ring.len() <= 4 || tolerance <= 0.0 {
        return ring.clone();
    }
    // Split at the vertex farthest from the first one.
    let far = (1..ring.len())
        .max_by(|&i, &j| {
            let d = |k: usize| (ring[k].0 - ring[0].0).hypot(ring[k].1 - ring[0].1);
            d(i).total_cmp(&d(j))
        })
        .unwrap_or(1);
    let mut first = Vec::new();
    douglas_peucker(&ring[..=far], tolerance, &mut first);
    let mut second_half: Vec<Point> = ring[far..].to_vec();
    second_half.push(ring[0]);
    let mut second = Vec::new();
    douglas_peucker(&second_half, tolerance, &mut second);
    first.pop();
    second.pop();
    first.extend(second);
    first
}

/// Fewer vertices: each ring simplified within `tolerance` (base pixels;
/// half a screen pixel at the drawing zoom), degenerate rings dropped.
pub fn simplify(m: &MultiPolygon, tolerance: f64) -> MultiPolygon {
    let shapes: Vec<Shape> =
        m.0.iter()
            .map(|p| {
                std::iter::once(&p.exterior)
                    .chain(&p.holes)
                    .map(|r| simplify_ring(r, tolerance))
                    .filter(|r| r.len() >= 3 && signed_area(r).abs() > tolerance * tolerance)
                    .map(|r| to_contour(&r))
                    .collect::<Shape>()
            })
            .filter(|s: &Shape| !s.is_empty())
            .collect();
    // Simplification may make rings touch: clean them up.
    from_shapes(shapes.simplify_shape(FillRule::EvenOdd))
}

/// One ring for a polygon with holes: each hole joined to the exterior by
/// a zero-width cut there and back ("keyhole"), so that a format without
/// holes (ANN `POLYGON`) keeps them under the even-odd and non-zero rules.
pub fn keyhole(p: &Polygon) -> Ring {
    let mut ring = p.exterior.clone();
    for hole in &p.holes {
        if hole.is_empty() {
            continue;
        }
        // Closest pair: an exterior vertex of the current ring, a hole vertex.
        let (mut best, mut bi, mut bj) = (f64::MAX, 0, 0);
        for (i, a) in ring.iter().enumerate() {
            for (j, b) in hole.iter().enumerate() {
                let d = (a.0 - b.0).hypot(a.1 - b.1);
                if d < best {
                    (best, bi, bj) = (d, i, j);
                }
            }
        }
        // The hole runs the other way round from the exterior.
        let mut h: Ring = hole[bj..].iter().chain(&hole[..bj]).copied().collect();
        if (signed_area(&h) > 0.0) == (signed_area(&p.exterior) > 0.0) {
            h[1..].reverse();
        }
        let mut cut = Vec::with_capacity(ring.len() + h.len() + 2);
        cut.extend_from_slice(&ring[..=bi]);
        cut.extend(h.iter().copied());
        cut.push(h[0]);
        cut.push(ring[bi]);
        cut.extend_from_slice(&ring[bi + 1..]);
        ring = cut;
    }
    ring
}

/// A zone from simple rings (possibly keyholes), united: even-odd within a
/// ring, so that a keyhole gives back its holes.
pub fn from_rings(rings: &[Ring]) -> MultiPolygon {
    rings
        .iter()
        .filter(|r| r.len() >= 3)
        .map(|r| from_shapes(to_contour(r).simplify_shape(FillRule::EvenOdd)))
        .fold(MultiPolygon::default(), |acc, m| {
            m.0.iter().fold(acc, |acc, p| union(&acc, p))
        })
}

/// One delimited region of a slide.
#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    /// Stable identifier (the ANN annotation group UID).
    pub uid: String,
    pub label: String,
    pub color: [u8; 3],
    pub category: Code,
    pub kind: Code,
    pub visible: bool,
    pub locked: bool,
    pub geometry: MultiPolygon,
}

impl Zone {
    pub fn new(label: &str, color: [u8; 3]) -> Zone {
        Zone {
            uid: generate_uid(),
            label: label.to_owned(),
            color,
            category: Code::tissue(),
            kind: Code::tissue(),
            visible: true,
            locked: false,
            geometry: MultiPolygon::default(),
        }
    }
}

/// Undo/redo of zone geometries: snapshots of the zone edited.
#[derive(Debug, Clone, Default)]
pub struct ZoneHistory {
    undo: Vec<(String, MultiPolygon)>,
    redo: Vec<(String, MultiPolygon)>,
}

impl ZoneHistory {
    /// Snapshots kept at most.
    pub const MAX_DEPTH: usize = 50;

    /// Zone `uid` is about to change from `before`.
    pub fn record(&mut self, uid: &str, before: MultiPolygon) {
        self.undo.push((uid.to_owned(), before));
        if self.undo.len() > Self::MAX_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn swap(
        from: &mut Vec<(String, MultiPolygon)>,
        to: &mut Vec<(String, MultiPolygon)>,
        zones: &mut [Zone],
    ) -> bool {
        while let Some((uid, geometry)) = from.pop() {
            // A zone removed since: skip its snapshots.
            if let Some(zone) = zones.iter_mut().find(|z| z.uid == uid) {
                let current = std::mem::replace(&mut zone.geometry, geometry);
                to.push((uid, current));
                return true;
            }
        }
        false
    }

    pub fn undo(&mut self, zones: &mut [Zone]) -> bool {
        Self::swap(&mut self.undo, &mut self.redo, zones)
    }

    pub fn redo(&mut self, zones: &mut [Zone]) -> bool {
        Self::swap(&mut self.redo, &mut self.undo, zones)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn near(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs()
    }

    #[test]
    fn brush_click_adds_a_disc() {
        let disc = capsule((50.0, 50.0), (50.0, 50.0), 10.0);
        assert_eq!(disc.exterior.len(), DISC_SIDES);
        assert!(near(disc.area(), PI * 100.0, 0.01), "{}", disc.area());
        let zone = union(&MultiPolygon::default(), &disc);
        assert_eq!(zone.0.len(), 1);
    }

    #[test]
    fn brush_stroke_unions_capsules() {
        let a = capsule((0.0, 0.0), (100.0, 0.0), 10.0);
        let b = capsule((50.0, -50.0), (50.0, 50.0), 10.0);
        let zone = union(&union(&MultiPolygon::default(), &a), &b);
        assert_eq!(zone.0.len(), 1);
        assert!(zone.area() < a.area() + b.area());
        assert!(near(a.area(), 2000.0 + PI * 100.0, 0.01), "{}", a.area());
    }

    #[test]
    fn short_contour_is_ignored() {
        assert_eq!(contour(&[(0.0, 0.0), (1.0, 1.0)]), None);
        assert_eq!(contour(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0)]), None);
        assert!(contour(&[(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)]).is_some());
    }

    #[test]
    fn self_intersecting_contour_is_filled() {
        // A figure eight: two loops crossing at (50, 50).
        let eight = [(0.0, 0.0), (100.0, 100.0), (100.0, 0.0), (0.0, 100.0)];
        let polygon = contour(&eight).unwrap();
        let zone = union(&MultiPolygon::default(), &polygon);
        assert_eq!(zone.0.len(), 2, "{zone:?}");
        assert!(near(zone.area(), 5000.0, 0.01), "{}", zone.area());
    }

    #[test]
    fn eraser_splits_a_zone() {
        let zone = union(&MultiPolygon::default(), &rect(0.0, 0.0, 100.0, 20.0));
        let cut = difference(&zone, &rect(45.0, -5.0, 55.0, 25.0));
        assert_eq!(cut.0.len(), 2);
        assert!(near(cut.area(), 1800.0, 1e-6));
    }

    #[test]
    fn eraser_makes_a_hole() {
        let zone = union(&MultiPolygon::default(), &rect(0.0, 0.0, 100.0, 100.0));
        let disc = capsule((50.0, 50.0), (50.0, 50.0), 10.0);
        let holed = difference(&zone, &disc);
        assert_eq!(holed.0.len(), 1);
        assert_eq!(holed.0[0].holes.len(), 1);
        assert!(near(holed.area(), 10000.0 - disc.area(), 1e-6));
        assert!(!holed.contains((50.0, 50.0)));
        assert!(holed.contains((5.0, 5.0)));
    }

    #[test]
    fn simplify_follows_the_tolerance() {
        let circle: Ring = (0..1000)
            .map(|i| {
                let t = std::f64::consts::TAU * f64::from(i) / 1000.0;
                (500.0 + 400.0 * t.cos(), 500.0 + 400.0 * t.sin())
            })
            .collect();
        let zone = MultiPolygon(vec![Polygon {
            exterior: circle,
            holes: Vec::new(),
        }]);
        let fine = simplify(&zone, 0.05);
        let coarse = simplify(&zone, 5.0);
        assert!(fine.vertex_count() > 200, "{}", fine.vertex_count());
        assert!(coarse.vertex_count() < 60, "{}", coarse.vertex_count());
        assert!(near(coarse.area(), zone.area(), 0.01));
        assert!(near(fine.area(), zone.area(), 0.001));
    }

    #[test]
    fn keyhole_ring_has_the_same_area() {
        let holed = difference(
            &union(&MultiPolygon::default(), &rect(0.0, 0.0, 100.0, 100.0)),
            &rect(30.0, 30.0, 60.0, 70.0),
        );
        let polygon = &holed.0[0];
        let ring = keyhole(polygon);
        // Even-odd area of the single ring: rebuilt by the overlay.
        let rebuilt = from_shapes(to_contour(&ring).simplify_shape(FillRule::EvenOdd));
        assert!(
            near(rebuilt.area(), polygon.area(), 1e-9),
            "{} {}",
            rebuilt.area(),
            polygon.area()
        );
        let nonzero = from_shapes(to_contour(&ring).simplify_shape(FillRule::NonZero));
        assert!(near(nonzero.area(), polygon.area(), 1e-9));
    }

    #[test]
    fn from_rings_rebuilds_a_keyhole() {
        let holed = difference(
            &union(&MultiPolygon::default(), &rect(0.0, 0.0, 100.0, 100.0)),
            &capsule((50.0, 50.0), (50.0, 50.0), 10.0),
        );
        let zone = from_rings(&[keyhole(&holed.0[0])]);
        assert_eq!(zone.0.len(), 1);
        assert_eq!(zone.0[0].holes.len(), 1);
        assert!(near(zone.area(), holed.area(), 1e-6));
        // Two separate rings stay two parts.
        let two = from_rings(&[
            rect(0.0, 0.0, 10.0, 10.0).exterior,
            rect(20.0, 0.0, 30.0, 10.0).exterior,
        ]);
        assert_eq!(two.0.len(), 2);
    }

    #[test]
    fn history_undoes_and_redoes_a_zone_edit() {
        let mut zones = vec![Zone::new("Zone 1", [255, 0, 0])];
        let mut history = ZoneHistory::default();
        let uid = zones[0].uid.clone();
        history.record(&uid, zones[0].geometry.clone());
        zones[0].geometry = union(&zones[0].geometry, &rect(0.0, 0.0, 10.0, 10.0));
        assert!(history.undo(&mut zones));
        assert!(zones[0].geometry.is_empty());
        assert!(history.redo(&mut zones));
        assert!(near(zones[0].geometry.area(), 100.0, 1e-9));
        assert!(!history.redo(&mut zones));
        for _ in 0..60 {
            history.record(&uid, MultiPolygon::default());
        }
        let mut undone = 0;
        while history.undo(&mut zones) {
            undone += 1;
        }
        assert_eq!(undone, ZoneHistory::MAX_DEPTH);
    }

    /// Cost of one brush step on a large zone (`--ignored --nocapture`, in
    /// release): the target is well under 8 ms per pointer move.
    #[test]
    #[ignore]
    fn brush_step_on_a_large_zone_is_fast() {
        let mut zone = MultiPolygon::default();
        // A long wavy stroke: thousands of vertices.
        let mut prev = (0.0, 0.0);
        for i in 1..2000 {
            let t = f64::from(i);
            let next = (t * 2.0, 100.0 * (t / 15.0).sin());
            zone = union(&zone, &capsule(prev, next, 12.0));
            prev = next;
        }
        zone = simplify(&zone, 0.25);
        let vertices = zone.vertex_count();
        let start = std::time::Instant::now();
        let steps = 200;
        for i in 0..steps {
            let x = 1000.0 + f64::from(i);
            let step = union(&zone, &capsule((x, 0.0), (x + 1.0, 3.0), 12.0));
            std::hint::black_box(simplify(&step, 0.25));
        }
        let per_step = start.elapsed().as_secs_f64() * 1000.0 / f64::from(steps);
        println!("{vertices} vertices: {per_step:.3} ms per brush step (union + simplify)");
    }

    #[test]
    fn zone_defaults() {
        let z = Zone::new("Tumeur", [1, 2, 3]);
        assert!(z.uid.starts_with("2.25."));
        assert!(z.visible && !z.locked && z.geometry.is_empty());
        assert_eq!(z.category, Code::tissue());
    }

    #[test]
    fn even_odd_makes_an_inner_ring_a_hole() {
        let outer = rect(0.0, 0.0, 40.0, 40.0).exterior;
        let inner = rect(10.0, 10.0, 30.0, 30.0).exterior;
        let m = even_odd(&[outer.clone(), inner]);
        assert_eq!(m.0.len(), 1);
        assert_eq!(m.0[0].holes.len(), 1);
        assert!((m.area() - 1200.0).abs() < 1e-6);
        // Two disjoint rings stay two parts; the union rule would agree here.
        let far = rect(100.0, 0.0, 110.0, 10.0).exterior;
        assert!((even_odd(&[outer, far]).area() - 1700.0).abs() < 1e-6);
        assert!(even_odd(&[]).is_empty());
    }

    #[test]
    fn union_all_merges_touching_and_overlapping_pieces() {
        // Strips touching edge to edge, one reversed, one overlapping.
        let mut reversed = rect(0.0, 2.0, 10.0, 4.0);
        reversed.exterior.reverse();
        let parts = vec![
            rect(0.0, 0.0, 10.0, 2.0),
            reversed,
            rect(5.0, 3.0, 15.0, 6.0),
        ];
        let m = union_all(parts);
        assert_eq!(m.0.len(), 1, "{m:?}");
        assert!((m.area() - (40.0 + 30.0 - 5.0)).abs() < 1e-6);
        // A ring with its hole keeps the hole unless another piece covers it.
        let mut ring = rect(0.0, 0.0, 40.0, 40.0);
        ring.holes.push(rect(10.0, 10.0, 30.0, 30.0).exterior);
        assert!((union_all(vec![ring.clone()]).area() - 1200.0).abs() < 1e-6);
        assert!((union_all(vec![ring, rect(10.0, 10.0, 30.0, 30.0)]).area() - 1600.0).abs() < 1e-6);
    }

    #[test]
    fn intersection_clips_to_a_rectangle() {
        let m = MultiPolygon(vec![rect(-10.0, -10.0, 10.0, 10.0)]);
        let clipped = intersection(&m, &rect(0.0, 0.0, 100.0, 100.0));
        assert!((clipped.area() - 100.0).abs() < 1e-6);
        assert!(intersection(&m, &rect(50.0, 50.0, 60.0, 60.0)).is_empty());
    }
}
