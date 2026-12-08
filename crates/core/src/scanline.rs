//! Even-odd scanlines of a set of rings (the region of a contoured plane of
//! an RT structure, its inner rings holes): on each row, the sorted
//! abscissas where the row crosses an edge of any ring. Between the first
//! and the second crossing, the third and the fourth… the row is inside.
//!
//! An edge `a → b` crosses the row of ordinate `y` when
//! `(a.y ≤ y) ≠ (b.y ≤ y)` — half-open, so a vertex on a row counts once
//! where the outline passes through it, and twice or never at a peak — at
//! `x = a.x + (y − a.y)(b.x − a.x) / (b.y − a.y)`.
//!
//! The edges are sorted by the first row they may cross (edge table) and
//! the rows walked in order with the edges they cross (active list): a
//! cost of `O(edges + crossings + rows)` instead of `O(rows × edges)` for
//! testing every edge on every row, with the same crossings bit for bit —
//! each row's ordinate, the crossing test and the abscissa are computed as
//! that loop does, from the edge as its ring lists it.

use crate::dvh::MAX_SCANLINES;
use crate::zone::Point;

/// An edge of a ring, `a → b` as the ring lists it.
#[derive(Clone, Copy)]
struct Edge {
    a: Point,
    b: Point,
}

impl Edge {
    fn crosses(&self, y: f64) -> bool {
        (self.a.1 <= y) != (self.b.1 <= y)
    }

    fn x_at(&self, y: f64) -> f64 {
        let (a, b) = (self.a, self.b);
        a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1)
    }
}

/// Calls `f(j, crossings)` for every row `j < rows` (at most
/// `MAX_SCANLINES`), of ordinate `first_y + (j + ½) × step`, with the
/// sorted abscissas of the edges of all `rings` that the row crosses
/// (pairs of them are the inside spans). Every ring is scanned as given
/// (dropping degenerate rings is the caller's choice). Nothing is scanned
/// unless `first_y` is finite and `step` finite and positive.
pub fn scan_rings(
    rings: &[&[Point]],
    first_y: f64,
    step: f64,
    rows: usize,
    mut f: impl FnMut(usize, &[f64]),
) {
    if !(first_y.is_finite() && step.is_finite() && step > 0.0) {
        return;
    }
    let rows = rows.min(MAX_SCANLINES);
    // Non-decreasing in `j` (each operation rounds monotonically): the rows
    // an edge crosses are consecutive, from the first at or above its
    // lower end to the last below its upper end.
    let row_y = |j: usize| first_y + (j as f64 + 0.5) * step;
    let mut table: Vec<(usize, Edge)> = Vec::new();
    for ring in rings {
        let n = ring.len();
        for i in 0..n {
            let edge = Edge {
                a: ring[i],
                b: ring[(i + 1) % n],
            };
            // `min` skips a NaN end: such an edge crosses every row at or
            // above its other end, as the crossing test says.
            let low = edge.a.1.min(edge.b.1);
            if edge.a.1 == edge.b.1 || low.is_nan() {
                continue; // horizontal, or both ends NaN: never crossed
            }
            let first = first_row_at_or_above(low, rows, first_y, step, row_y);
            if first < rows {
                table.push((first, edge));
            }
        }
    }
    table.sort_unstable_by_key(|&(row, _)| row);
    let mut next = 0;
    let mut active: Vec<Edge> = Vec::new();
    let mut crossings: Vec<f64> = Vec::new();
    for j in 0..rows {
        let y = row_y(j);
        while let Some(&(row, edge)) = table.get(next)
            && row <= j
        {
            active.push(edge);
            next += 1;
        }
        crossings.clear();
        // An edge no longer crossed lies below every later row: dropped (one
        // lying between two rows goes at the row it entered on, uncrossed).
        active.retain(|edge| {
            let crossed = edge.crosses(y);
            if crossed {
                crossings.push(edge.x_at(y));
            }
            crossed
        });
        crossings.sort_by(f64::total_cmp);
        f(j, &crossings);
    }
}

/// The first row (`rows` if none) whose ordinate `row_y` is at least `low`:
/// guessed from the step, then settled on the rows' own ordinates, which
/// rounding may put a row away from the guess.
fn first_row_at_or_above(
    low: f64,
    rows: usize,
    first_y: f64,
    step: f64,
    row_y: impl Fn(usize) -> f64,
) -> usize {
    let guess = ((low - first_y) / step - 0.5).ceil();
    let mut j = if guess >= rows as f64 {
        rows
    } else if guess > 0.0 {
        guess as usize
    } else {
        0
    };
    while j > 0 && row_y(j - 1) >= low {
        j -= 1;
    }
    while j < rows && row_y(j) < low {
        j += 1;
    }
    j
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvh::{plane_samples, sampling_step};
    use crate::geometry::Vec3;
    use crate::rtstruct::ContourPlane;
    use crate::rtstruct::testing::phantom_geometry;
    use crate::zone::{MultiPolygon, Polygon};

    /// The loop `dvh::plane_samples` used before the edge table: every edge
    /// of every ring tested on every row.
    fn naive_crossings(rings: &[&[Point]], first_y: f64, step: f64, rows: usize) -> Vec<Vec<u64>> {
        let mut out = Vec::new();
        let mut crossings = Vec::new();
        for j in 0..rows {
            let y = first_y + (j as f64 + 0.5) * step;
            crossings.clear();
            for ring in rings {
                let n = ring.len();
                for i in 0..n {
                    let (a, b) = (ring[i], ring[(i + 1) % n]);
                    if (a.1 <= y) != (b.1 <= y) {
                        crossings.push(a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1));
                    }
                }
            }
            crossings.sort_by(f64::total_cmp);
            out.push(crossings.iter().map(|x| x.to_bits()).collect());
        }
        out
    }

    fn scanned(rings: &[&[Point]], first_y: f64, step: f64, rows: usize) -> Vec<Vec<u64>> {
        let mut out = Vec::new();
        scan_rings(rings, first_y, step, rows, |j, crossings| {
            assert_eq!(j, out.len(), "rows in order, each once");
            out.push(crossings.iter().map(|x| x.to_bits()).collect());
        });
        out
    }

    /// `dvh::plane_samples` before the edge table, word for word.
    fn old_plane_samples(plane: &ContourPlane, step: f64, mut f: impl FnMut(Vec3)) {
        let rings: Vec<&Vec<(f64, f64)>> = plane
            .region
            .0
            .iter()
            .flat_map(|p| std::iter::once(&p.exterior).chain(p.holes.iter()))
            .filter(|r| r.len() >= 3)
            .collect();
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for &(x, y) in rings.iter().flat_map(|r| r.iter()) {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        if !(x0 < x1 && y0 < y1) || step <= 0.0 {
            return;
        }
        let (rows, cols) = (((y1 - y0) / step).ceil(), ((x1 - x0) / step).ceil());
        if !(rows <= MAX_SCANLINES as f64 && cols <= MAX_SCANLINES as f64) {
            return;
        }
        let rows = rows as usize;
        let mut crossings = Vec::new();
        for j in 0..rows {
            let y = y0 + (j as f64 + 0.5) * step;
            crossings.clear();
            for ring in &rings {
                let n = ring.len();
                for i in 0..n {
                    let (a, b) = (ring[i], ring[(i + 1) % n]);
                    if (a.1 <= y) != (b.1 <= y) {
                        crossings.push(a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1));
                    }
                }
            }
            crossings.sort_by(f64::total_cmp);
            for span in crossings.as_chunks::<2>().0 {
                let first = ((span[0] - x0) / step - 0.5).ceil().max(0.0) as usize;
                let last = (span[1] - x0) / step - 0.5;
                if last < 0.0 {
                    continue;
                }
                for i in first..=(last.floor() as usize) {
                    let x = x0 + (i as f64 + 0.5) * step;
                    f(plane.to_world((x, y)));
                }
            }
        }
    }

    /// SplitMix64: reproducible draws without a dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }

        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * self.unit()
        }

        /// In `lo..=hi`.
        fn int(&mut self, lo: usize, hi: usize) -> usize {
            lo + (self.next() % (hi - lo + 1) as u64) as usize
        }

        fn chance(&mut self, one_in: u64) -> bool {
            self.next().is_multiple_of(one_in)
        }
    }

    /// A star-shaped ring of `n` vertices around `(cx, cy)`, radii in
    /// `[r_min, r_max]`, in either winding.
    fn star(rng: &mut Rng, (cx, cy): Point, r_min: f64, r_max: f64, n: usize) -> Vec<Point> {
        let mut angles: Vec<f64> = (0..n)
            .map(|_| rng.range(0.0, std::f64::consts::TAU))
            .collect();
        angles.sort_by(f64::total_cmp);
        if rng.chance(2) {
            angles.reverse();
        }
        angles
            .iter()
            .map(|&t| {
                let r = rng.range(r_min, r_max);
                (cx + r * t.cos(), cy + r * t.sin())
            })
            .collect()
    }

    fn square(x0: f64, y0: f64, side: f64) -> Vec<Point> {
        vec![
            (x0, y0),
            (x0 + side, y0),
            (x0 + side, y0 + side),
            (x0, y0 + side),
        ]
    }

    fn axial_plane(region: Vec<Polygon>) -> ContourPlane {
        ContourPlane {
            normal: Vec3::new(0.0, 0.0, 1.0),
            offset: 12.0,
            origin: Vec3::new(0.0, 0.0, 12.0),
            e1: Vec3::new(1.0, 0.0, 0.0),
            e2: Vec3::new(0.0, 1.0, 0.0),
            region: MultiPolygon(region),
            half_thickness: 1.0,
        }
    }

    #[test]
    fn scan_rings_match_the_naive_loop() {
        let mut rng = Rng(0x5CA7_11E5);
        let mut crossings = 0;
        for case in 0..500 {
            let centre = (rng.range(-100.0, 100.0), rng.range(-100.0, 100.0));
            let radius = rng.range(1.0, 80.0);
            let n = rng.int(3, 40);
            let mut rings = vec![star(&mut rng, centre, 0.3 * radius, radius, n)];
            for _ in 0..rng.int(0, 2) {
                let hole_centre = (
                    centre.0 + rng.range(-0.05, 0.05) * radius,
                    centre.1 + rng.range(-0.05, 0.05) * radius,
                );
                let n = rng.int(3, 40);
                rings.push(star(&mut rng, hole_centre, 0.05 * radius, 0.2 * radius, n));
            }
            // Coordinates on a half-millimetre grid: many vertices and
            // horizontal edges on the rows.
            let on_grid = rng.chance(4);
            if on_grid {
                for p in rings.iter_mut().flatten() {
                    *p = ((p.0 * 2.0).round() / 2.0, (p.1 * 2.0).round() / 2.0);
                }
            }
            let y0 = rings[0].iter().map(|p| p.1).fold(f64::MAX, f64::min);
            let y1 = rings[0].iter().map(|p| p.1).fold(f64::MIN, f64::max);
            let rows = rng.int(1, 200);
            let (first_y, step) = if on_grid {
                (
                    y0 - 0.5 * rng.int(0, 4) as f64,
                    [0.25, 0.5, 1.0][rng.int(0, 2)],
                )
            } else {
                let height = (y1 - y0).max(1.0);
                (
                    y0 + rng.range(-0.3, 0.3) * height,
                    height * rng.range(0.5, 1.5) / rows as f64,
                )
            };
            let row_y = |j: usize| first_y + (j as f64 + 0.5) * step;
            for ring in &mut rings {
                for i in 0..ring.len() {
                    if rng.chance(4) {
                        // A vertex exactly on its nearest row.
                        let k = ((ring[i].1 - first_y) / step - 0.5).round();
                        ring[i].1 = row_y(k.clamp(0.0, (rows - 1) as f64) as usize);
                    } else if i > 0 && rng.chance(8) {
                        // A horizontal edge.
                        ring[i].1 = ring[i - 1].1;
                    } else if i > 0 && rng.chance(16) {
                        // An edge of length 0.
                        ring[i] = ring[i - 1];
                    }
                }
            }
            let slices: Vec<&[Point]> = rings.iter().map(Vec::as_slice).collect();
            let expected = naive_crossings(&slices, first_y, step, rows);
            assert_eq!(
                scanned(&slices, first_y, step, rows),
                expected,
                "case {case}: {rings:?}, first_y {first_y}, step {step}, rows {rows}"
            );
            crossings += expected.iter().map(Vec::len).sum::<usize>();
        }
        assert!(crossings > 10_000, "{crossings} crossings only");
    }

    #[test]
    fn square_with_a_hole_gives_four_crossings() {
        let outer = square(0.0, 0.0, 10.0);
        let mut hole = square(3.0, 3.0, 4.0);
        hole.reverse();
        let rings = [outer.as_slice(), hole.as_slice()];
        // Rows at y = 0.5, 1.5 … 9.5.
        let rows = scanned(&rings, 0.0, 1.0, 10);
        assert_eq!(rows.len(), 10);
        let bits = |xs: &[f64]| xs.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        for (j, row) in rows.iter().enumerate() {
            if (3..7).contains(&j) {
                assert_eq!(row, &bits(&[0.0, 3.0, 7.0, 10.0]), "row {j}");
            } else {
                assert_eq!(row, &bits(&[0.0, 10.0]), "row {j}");
            }
        }
    }

    #[test]
    fn a_vertex_on_a_row_counts_once() {
        let diamond = [(5.0, 0.0), (10.0, 5.0), (5.0, 10.0), (0.0, 5.0)];
        let rings = [diamond.as_slice()];
        let at = |y: f64| {
            let mut out = Vec::new();
            scan_rings(&rings, y - 0.5, 1.0, 1, |_, c| out = c.to_vec());
            out
        };
        // The outline passes through (10, 5) and (0, 5): one crossing each.
        assert_eq!(at(5.0), vec![0.0, 10.0]);
        // At a peak, never (the top) or twice (the bottom): an even count.
        assert_eq!(at(10.0), Vec::<f64>::new());
        assert_eq!(at(0.0), vec![5.0, 5.0]);
        // Rows outside the ring.
        assert_eq!(at(-1.0), Vec::<f64>::new());
        assert_eq!(at(11.0), Vec::<f64>::new());
    }

    #[test]
    fn rows_beyond_the_limit_are_not_scanned() {
        let ring = square(0.0, 0.0, 1.0);
        let mut n = 0;
        scan_rings(&[ring.as_slice()], 0.0, 1.0e-9, usize::MAX, |_, _| n += 1);
        assert_eq!(n, MAX_SCANLINES);
        for (first_y, step) in [
            (f64::NAN, 1.0),
            (0.0, 0.0),
            (0.0, -1.0),
            (0.0, f64::INFINITY),
        ] {
            scan_rings(&[ring.as_slice()], first_y, step, 4, |_, _| n += 1);
        }
        assert_eq!(n, MAX_SCANLINES);
    }

    #[test]
    fn plane_samples_are_unchanged() {
        let polygon = (0..64)
            .map(|k| {
                let t = std::f64::consts::TAU * k as f64 / 64.0;
                (30.0 * t.cos(), 30.0 * t.sin())
            })
            .collect();
        let synthetic = [
            axial_plane(vec![Polygon {
                exterior: polygon,
                holes: Vec::new(),
            }]),
            axial_plane(vec![Polygon {
                exterior: square(-20.0, -20.0, 40.0),
                holes: vec![square(-10.0, -10.0, 20.0)],
            }]),
        ];
        let bits = |p: Vec3| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()];
        let mut total = 0;
        let mut compare = |plane: &ContourPlane, step: f64| {
            let (mut before, mut after) = (Vec::new(), Vec::new());
            old_plane_samples(plane, step, |p| before.push(bits(p)));
            plane_samples(plane, step, |p| after.push(bits(p)));
            assert_eq!(after, before, "step {step}");
            total += before.len();
        };
        for plane in &synthetic {
            for step in [1.0, 0.25, 0.7, sampling_step(plane.area_mm2())] {
                compare(plane, step);
            }
        }
        // And every closed plane of the seed's structures, at the step of
        // their DVH.
        for roi in &phantom_geometry().rois {
            let area: f64 = roi.planes.iter().map(ContourPlane::area_mm2).sum();
            for plane in &roi.planes {
                for step in [1.0, sampling_step(area)] {
                    compare(plane, step);
                }
            }
        }
        assert!(total > 100_000, "{total} samples only");
    }
}
