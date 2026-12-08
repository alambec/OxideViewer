//! Isodose lines of a dose volume in the plane of any image: marching
//! squares on the grid the dose wash is drawn from (`fusion::fused_slice`),
//! levels in % of a reference dose, colours as a function of the level.
//!
//! Outside the dose grid the dose is unknown, not zero: the regions
//! `dose ≥ threshold` are closed along the footprint of the grid (so that
//! their area is right), but those border edges are never drawn.

use std::collections::HashMap;

use crate::fusion::{fused_slice, unproject};
use crate::geometry::ImagePlane;
use crate::volume::Volume;

/// One isodose level, in % of the reference dose.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IsodoseLevel {
    pub percent: f64,
    pub visible: bool,
}

/// Levels of the usual display.
pub const PRESET_STANDARD: [f64; 8] = [107.0, 100.0, 95.0, 90.0, 80.0, 70.0, 50.0, 30.0];
/// High-dose levels (target coverage, hot spots).
pub const PRESET_HIGH: [f64; 6] = [110.0, 107.0, 105.0, 100.0, 95.0, 90.0];
/// Low-dose levels (organs at risk).
pub const PRESET_LOW: [f64; 5] = [50.0, 40.0, 30.0, 20.0, 10.0];
/// Levels of a dose error, in % of its largest difference: each drawn on
/// both sides, `+p` (overdose) and `−p` (underdose).
pub const PRESET_ERROR: [f64; 3] = [75.0, 50.0, 25.0];
/// Small differences of a dose error, on both sides.
pub const PRESET_ERROR_FINE: [f64; 3] = [20.0, 10.0, 5.0];
/// Most levels shown at once.
pub const MAX_LEVELS: usize = 12;

/// Visible levels of a preset.
pub fn levels(preset: &[f64]) -> Vec<IsodoseLevel> {
    preset
        .iter()
        .take(MAX_LEVELS)
        .map(|&percent| IsodoseLevel {
            percent,
            visible: true,
        })
        .collect()
}

/// Colours of the standard levels.
const COLORS: [(f64, [u8; 3]); 14] = [
    (110.0, [255, 255, 255]),
    (107.0, [255, 0, 255]),
    (105.0, [255, 105, 180]),
    (100.0, [255, 0, 0]),
    (95.0, [255, 128, 0]),
    (90.0, [255, 255, 0]),
    (80.0, [0, 255, 0]),
    (70.0, [0, 255, 255]),
    (60.0, [0, 160, 255]),
    (50.0, [0, 64, 255]),
    (40.0, [128, 0, 255]),
    (30.0, [180, 160, 255]),
    (20.0, [200, 200, 200]),
    (10.0, [128, 128, 128]),
];

/// Colour of a level: that of the nearest standard level (the higher one
/// on a tie).
pub fn isodose_color(percent: f64) -> [u8; 3] {
    COLORS
        .iter()
        .min_by(|a, b| {
            (a.0 - percent)
                .abs()
                .total_cmp(&(b.0 - percent).abs())
                .then(b.0.total_cmp(&a.0))
        })
        .map_or([255, 255, 255], |c| c.1)
}

/// Colours of the levels of a dose error by magnitude (in % of the
/// reference): reds for an overdose, blues for an underdose, deeper as the
/// difference grows.
const ERROR_COLORS: [(f64, [u8; 3], [u8; 3]); 5] = [
    (100.0, [255, 0, 0], [0, 40, 255]),
    (75.0, [255, 80, 0], [0, 120, 255]),
    (50.0, [255, 150, 0], [0, 190, 255]),
    (25.0, [255, 220, 0], [0, 255, 255]),
    (10.0, [255, 255, 150], [170, 255, 255]),
];

/// Colour of a signed level of a dose error (`percent` < 0: an
/// underdose): that of the nearest magnitude of `ERROR_COLORS` (the larger
/// on a tie), red for a positive level, blue for a negative one.
pub fn error_color(percent: f64) -> [u8; 3] {
    let magnitude = percent.abs();
    ERROR_COLORS
        .iter()
        .min_by(|a, b| {
            (a.0 - magnitude)
                .abs()
                .total_cmp(&(b.0 - magnitude).abs())
                .then(b.0.total_cmp(&a.0))
        })
        .map_or([255, 255, 255], |c| if percent < 0.0 { c.2 } else { c.1 })
}

/// A drawn piece of an isodose line, in continuous image coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct IsoPath {
    pub points: Vec<(f64, f64)>,
    /// A closed ring; `false` where the grid border cuts the line.
    pub closed: bool,
}

/// The isodose line of one threshold on an image.
#[derive(Debug, Clone, PartialEq)]
pub struct Isoline {
    pub threshold: f64,
    pub paths: Vec<IsoPath>,
    /// Area of the region `dose ≥ threshold` within the grid, in mm².
    pub area_mm2: f64,
}

/// Isodose lines of an image, one per threshold (same order).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IsodoseSlice {
    pub lines: Vec<Isoline>,
}

/// Samples to trace: `values[j * width + i]` at continuous image point
/// `(x0 + (i + ½)·sx, y0 + (j + ½)·sy)`, `None` outside the dose grid.
#[derive(Debug, Clone)]
pub(crate) struct Grid {
    pub width: usize,
    pub height: usize,
    pub origin: (f64, f64),
    pub step: (f64, f64),
    pub values: Vec<Option<f32>>,
}

impl Grid {
    /// Value at `(i, j)`, `None` outside the grid (the padding) or the dose.
    fn at(&self, i: i64, j: i64) -> Option<f32> {
        if i < 0 || j < 0 || i >= self.width as i64 || j >= self.height as i64 {
            return None;
        }
        self.values[j as usize * self.width + i as usize]
    }

    fn point(&self, i: i64, j: i64) -> (f64, f64) {
        (
            self.origin.0 + (i as f64 + 0.5) * self.step.0,
            self.origin.1 + (j as f64 + 0.5) * self.step.1,
        )
    }
}

/// An edge of the padded grid: from sample `(i, j)` to its right
/// neighbour (`horizontal`) or the one below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Edge {
    i: i64,
    j: i64,
    horizontal: bool,
}

impl Edge {
    fn ends(self) -> ((i64, i64), (i64, i64)) {
        let b = if self.horizontal {
            (self.i + 1, self.j)
        } else {
            (self.i, self.j + 1)
        };
        ((self.i, self.j), b)
    }
}

struct Segment {
    from: Edge,
    to: Edge,
    drawn: bool,
}

/// Where the line crosses `edge`: linear between two dose samples, half way
/// when one end is outside the grid (its footprint, on a voxel lattice).
fn crossing(grid: &Grid, edge: Edge, threshold: f64) -> (f64, f64) {
    let (a, b) = edge.ends();
    let (pa, pb) = (grid.point(a.0, a.1), grid.point(b.0, b.1));
    let t = match (grid.at(a.0, a.1), grid.at(b.0, b.1)) {
        (Some(va), Some(vb)) if va != vb => {
            ((threshold - f64::from(va)) / f64::from(vb - va)).clamp(0.0, 1.0)
        }
        _ => 0.5,
    };
    (pa.0 + (pb.0 - pa.0) * t, pa.1 + (pb.1 - pa.1) * t)
}

/// Oriented segments of every cell of the padded grid: the region above
/// the threshold always lies on the same side, so that rings chain up and
/// their signed areas add up to the region's.
fn segments(grid: &Grid, threshold: f64) -> Vec<Segment> {
    let above = |i: i64, j: i64| grid.at(i, j).is_some_and(|v| f64::from(v) >= threshold);
    let mut out = Vec::new();
    for j in -1..grid.height as i64 {
        for i in -1..grid.width as i64 {
            // Corners 0 top-left, 1 top-right, 2 bottom-right, 3 bottom-left.
            let corners = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
            let up = corners.map(|(a, b)| above(a, b));
            let count = up.iter().filter(|u| **u).count();
            if count == 0 || count == 4 {
                continue;
            }
            let edges = [
                Edge {
                    i,
                    j,
                    horizontal: true,
                }, // top: 0–1
                Edge {
                    i: i + 1,
                    j,
                    horizontal: false,
                }, // right: 1–2
                Edge {
                    i,
                    j: j + 1,
                    horizontal: true,
                }, // bottom: 2–3
                Edge {
                    i,
                    j,
                    horizontal: false,
                }, // left: 3–0
            ];
            // Edges next to each corner.
            let around = |k: usize| (edges[(k + 3) % 4], edges[k]);
            let drawn = corners.iter().all(|&(a, b)| grid.at(a, b).is_some());
            // (edge, edge, corner cut off by the segment).
            let mut cuts: Vec<(Edge, Edge, usize)> = Vec::new();
            match count {
                1 | 3 => {
                    let odd = (0..4).find(|&k| up[k] == (count == 1)).unwrap_or(0);
                    let (a, b) = around(odd);
                    cuts.push((a, b, odd));
                }
                _ if up[0] == up[2] => {
                    // Saddle: the mean of the four corners decides.
                    let mean = corners
                        .iter()
                        .filter_map(|&(a, b)| grid.at(a, b))
                        .map(f64::from)
                        .sum::<f64>()
                        / 4.0;
                    let centre_up = drawn && mean >= threshold;
                    for (k, &corner_up) in up.iter().enumerate() {
                        if corner_up != centre_up {
                            let (a, b) = around(k);
                            cuts.push((a, b, k));
                        }
                    }
                }
                _ => {
                    // Two neighbours: the edges away from corner k and k+1.
                    let k = (0..4).find(|&k| up[k] && up[(k + 1) % 4]).unwrap_or(0);
                    cuts.push((edges[(k + 3) % 4], edges[(k + 1) % 4], k));
                }
            }
            for (a, b, k) in cuts {
                let (p, q) = (crossing(grid, a, threshold), crossing(grid, b, threshold));
                let r = grid.point(corners[k].0, corners[k].1);
                let side = (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0);
                // Above on the positive side.
                let forward = (side > 0.0) == up[k];
                let (from, to) = if forward { (a, b) } else { (b, a) };
                out.push(Segment { from, to, drawn });
            }
        }
    }
    out
}

/// Traces the line of `threshold` on `grid`: closed rings chained from the
/// segments, area by the shoelace formula, drawn parts only for the paths.
pub(crate) fn trace(grid: &Grid, threshold: f64) -> (Vec<IsoPath>, f64) {
    let segs = segments(grid, threshold);
    let by_start: HashMap<Edge, usize> =
        segs.iter().enumerate().map(|(k, s)| (s.from, k)).collect();
    let mut seen = vec![false; segs.len()];
    let mut paths = Vec::new();
    let mut area = 0.0;
    for start in 0..segs.len() {
        if seen[start] {
            continue;
        }
        let mut ring: Vec<usize> = Vec::new();
        let mut k = start;
        while !seen[k] {
            seen[k] = true;
            ring.push(k);
            match by_start.get(&segs[k].to) {
                Some(&next) => k = next,
                None => break,
            }
        }
        let points: Vec<(f64, f64)> = ring
            .iter()
            .map(|&k| crossing(grid, segs[k].from, threshold))
            .collect();
        area += points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum::<f64>()
            / 2.0;
        paths.extend(drawn_paths(grid, &segs, &ring, threshold));
    }
    (paths, area.abs())
}

/// The drawn runs of a ring: the whole ring when no segment lies on the
/// grid border, else the open runs between border segments.
fn drawn_paths(grid: &Grid, segs: &[Segment], ring: &[usize], threshold: f64) -> Vec<IsoPath> {
    let tolerance = 0.05 * grid.step.0.abs().min(grid.step.1.abs());
    let Some(cut) = ring.iter().position(|&k| !segs[k].drawn) else {
        let mut points: Vec<(f64, f64)> = ring
            .iter()
            .map(|&k| crossing(grid, segs[k].from, threshold))
            .collect();
        if let Some(&first) = points.first() {
            points.push(first);
        }
        let mut points = simplify(&points, tolerance);
        points.pop();
        return vec![IsoPath {
            points,
            closed: true,
        }];
    };
    let mut out = Vec::new();
    let mut run: Vec<(f64, f64)> = Vec::new();
    let n = ring.len();
    for step in 1..=n {
        let s = &segs[ring[(cut + step) % n]];
        if s.drawn {
            if run.is_empty() {
                run.push(crossing(grid, s.from, threshold));
            }
            run.push(crossing(grid, s.to, threshold));
        } else if run.len() >= 2 {
            out.push(IsoPath {
                points: simplify(&run, tolerance),
                closed: false,
            });
            run.clear();
        } else {
            run.clear();
        }
    }
    if run.len() >= 2 {
        out.push(IsoPath {
            points: simplify(&run, tolerance),
            closed: false,
        });
    }
    out
}

/// Douglas–Peucker simplification, keeping both ends.
fn simplify(points: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = (points[a], points[b]);
        let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
        let len = (dx * dx + dy * dy).sqrt();
        let mut worst = (0.0, a);
        for (k, p) in points.iter().enumerate().take(b).skip(a + 1) {
            let d = if len < 1e-12 {
                ((p.0 - pa.0).powi(2) + (p.1 - pa.1).powi(2)).sqrt()
            } else {
                ((p.0 - pa.0) * dy - (p.1 - pa.1) * dx).abs() / len
            };
            if d > worst.0 {
                worst = (d, k);
            }
        }
        if worst.0 > tolerance {
            keep[worst.1] = true;
            stack.push((a, worst.1));
            stack.push((worst.1, b));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

/// The isodose lines of `thresholds` (dose units) on a `target_size` image
/// of plane `target`, from the grid the dose wash uses.
pub fn isolines(
    volume: &Volume,
    target: &ImagePlane,
    target_size: (u32, u32),
    thresholds: &[f64],
) -> IsodoseSlice {
    let empty = || IsodoseSlice {
        lines: thresholds
            .iter()
            .map(|&threshold| Isoline {
                threshold,
                paths: Vec::new(),
                area_mm2: 0.0,
            })
            .collect(),
    };
    let Some(slice) = fused_slice(volume, target, target_size) else {
        return empty();
    };
    let (width, height) = (slice.width as usize, slice.height as usize);
    let step = (
        slice.size.0 / slice.width as f64,
        slice.size.1 / slice.height as f64,
    );
    let mut values = Vec::with_capacity(width * height);
    for j in 0..height {
        for i in 0..width {
            let p = (
                slice.origin.0 + (i as f64 + 0.5) * step.0,
                slice.origin.1 + (j as f64 + 0.5) * step.1,
            );
            let covered = volume.contains(unproject(target, p));
            values.push(covered.then(|| slice.values[j * width + i]));
        }
    }
    let grid = Grid {
        width,
        height,
        origin: slice.origin,
        step,
        values,
    };
    let pixel_mm2 = target.col_spacing * target.row_spacing;
    IsodoseSlice {
        lines: thresholds
            .iter()
            .map(|&threshold| {
                let (paths, area) = trace(&grid, threshold);
                Isoline {
                    threshold,
                    paths,
                    area_mm2: area * pixel_mm2,
                }
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Vec3;
    use crate::json::DicomJson;
    use crate::stack::ImageStack;
    use crate::study::{InstanceMeta, sort_instances};
    use serde_json::json;
    use std::f64::consts::PI;

    /// Axial stack: `n × n` pixels of `spacing` mm centred on (0, 0),
    /// `slices` slices `slice_spacing` apart from `z0`.
    fn stack(n: u16, spacing: f64, slices: usize, slice_spacing: f64, z0: f64) -> ImageStack {
        let first = -(f64::from(n) - 1.0) * spacing / 2.0;
        let mut instances: Vec<InstanceMeta> = (0..slices)
            .map(|k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00280010": {"vr": "US", "Value": [n]},
                        "00280011": {"vr": "US", "Value": [n]},
                        "00280100": {"vr": "US", "Value": [32]},
                        "00200032": {"vr": "DS", "Value": [first, first, z0 + slice_spacing * k as f64]},
                        "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                        "00280030": {"vr": "DS", "Value": [spacing, spacing]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    fn volume(stack: &ImageStack, dose: impl Fn(Vec3) -> f32) -> Volume {
        let frames: Vec<Vec<f32>> = (0..stack.len())
            .map(|k| {
                let p = stack.plane(k).unwrap();
                let n = stack.meta(k).pixel.as_ref().unwrap().columns;
                (0..n)
                    .flat_map(|r| (0..n).map(move |c| (c, r)))
                    .map(|(c, r)| dose(p.pixel_to_world(f64::from(c), f64::from(r))))
                    .collect()
            })
            .collect();
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        Volume::from_stack(stack, &refs, 1 << 30).unwrap()
    }

    /// The dose of the seed: a cone of 66 Gy on (0, 0, 64), −0.5 Gy/mm.
    fn seed_dose() -> Volume {
        let centre = Vec3::new(0.0, 0.0, 64.0);
        volume(&stack(80, 3.0, 40, 3.0, 4.0), |p| {
            (66.0 - 0.5 * (p - centre).norm()).max(0.0) as f32
        })
    }

    /// The CT of the seed at z: 256 × 256 pixels of 1 mm, centres from −128.
    fn ct_plane(z: f64) -> ImagePlane {
        ImagePlane {
            position: Vec3::new(-128.0, -128.0, z),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        }
    }

    fn drawn_points(line: &Isoline) -> Vec<(f64, f64)> {
        line.paths.iter().flat_map(|p| p.points.clone()).collect()
    }

    #[test]
    fn a_dose_error_has_lines_on_both_sides() {
        // A signed error: +2 Gy at the centre of a ball of 30 mm, −2 Gy at
        // its mirror, 0 far from both.
        let (hot, cold) = (Vec3::new(30.0, 0.0, 64.0), Vec3::new(-30.0, 0.0, 64.0));
        let v = volume(&stack(80, 3.0, 40, 3.0, 4.0), |p| {
            let bump = |c: Vec3| (2.0 - 0.1 * (p - c).norm()).max(0.0);
            (bump(hot) - bump(cold)) as f32
        });
        let plane = ct_plane(64.0);
        let iso = isolines(&v, &plane, (256, 256), &[1.0, -1.0]);
        for (line, centre) in iso.lines.iter().zip([hot, cold]) {
            assert!(!line.paths.is_empty(), "{}", line.threshold);
            for (x, y) in drawn_points(line) {
                let w = unproject(&plane, (x, y));
                let r = ((w.x - centre.x).powi(2) + w.y.powi(2)).sqrt();
                assert!((r - 10.0).abs() < 0.6, "r = {r} at {}", line.threshold);
            }
        }
    }

    #[test]
    fn error_levels_are_red_above_and_blue_below() {
        assert_eq!(error_color(50.0), [255, 150, 0]);
        assert_eq!(error_color(-50.0), [0, 190, 255]);
        assert_eq!(error_color(-120.0), [0, 40, 255]);
        assert_eq!(error_color(3.0), [255, 255, 150]);
        // A tie goes to the larger magnitude.
        assert_eq!(error_color(-62.5), error_color(-75.0));
    }

    #[test]
    fn isoline_of_a_cone_is_a_circle_of_the_expected_radius() {
        let v = seed_dose();
        let plane = ct_plane(64.0);
        let iso = isolines(&v, &plane, (256, 256), &[57.0, 30.0]);
        for (line, radius) in iso.lines.iter().zip([18.0, 72.0]) {
            assert!(!line.paths.is_empty());
            assert!(line.paths.iter().all(|p| p.closed));
            for (x, y) in drawn_points(line) {
                let w = unproject(&plane, (x, y));
                let r = (w.x * w.x + w.y * w.y).sqrt();
                assert!((r - radius).abs() < 0.5, "r = {r}, expected {radius}");
            }
            let expected = PI * radius * radius;
            assert!(
                (line.area_mm2 - expected).abs() < 0.01 * expected,
                "area {} vs {expected}",
                line.area_mm2
            );
        }
    }

    #[test]
    fn lines_stop_at_the_grid_border() {
        let v = seed_dose();
        let plane = ct_plane(64.0);
        let line = &isolines(&v, &plane, (256, 256), &[3.0]).lines[0];
        assert!(!line.paths.is_empty());
        assert!(line.paths.iter().all(|p| !p.closed));
        for (x, y) in drawn_points(line) {
            let w = unproject(&plane, (x, y));
            assert!(w.x.abs() <= 120.01 && w.y.abs() <= 120.01, "{w:?}");
        }
        // Disc of radius 126 within the square of ±120 mm.
        let (r, d): (f64, f64) = (126.0, 120.0);
        let segment = r * r * (d / r).acos() - d * (r * r - d * d).sqrt();
        let expected = PI * r * r - 4.0 * segment;
        assert!(
            (line.area_mm2 - expected).abs() < 0.01 * expected,
            "area {} vs {expected}",
            line.area_mm2
        );
    }

    #[test]
    fn region_touching_nothing_has_no_line() {
        let v = seed_dose();
        let iso = isolines(&v, &ct_plane(64.0), (256, 256), &[100.0]);
        assert!(iso.lines[0].paths.is_empty());
        assert_eq!(iso.lines[0].area_mm2, 0.0);
        let zero = volume(&stack(4, 3.0, 4, 3.0, 0.0), |_| 0.0);
        let iso = isolines(&zero, &ct_plane(3.0), (256, 256), &[0.5]);
        assert!(iso.lines[0].paths.is_empty());
        // A plane away from the grid has no line at all.
        let iso = isolines(&v, &ct_plane(500.0), (256, 256), &[30.0]);
        assert_eq!(iso.lines.len(), 1);
        assert!(iso.lines[0].paths.is_empty());
    }

    /// 4 × 4 samples, 0 except a diagonal pair of 1s in the middle.
    fn checkerboard() -> Grid {
        let mut values = vec![Some(0.0f32); 16];
        values[5] = Some(1.0);
        values[10] = Some(1.0);
        Grid {
            width: 4,
            height: 4,
            origin: (0.0, 0.0),
            step: (1.0, 1.0),
            values,
        }
    }

    #[test]
    fn saddle_points_are_resolved_by_the_mean() {
        let grid = checkerboard();
        // Mean 0.5: the above corners are joined through the centre.
        let (joined, area_joined) = trace(&grid, 0.5);
        // Mean below 0.6: two separate peaks.
        let (apart, area_apart) = trace(&grid, 0.6);
        let rings = |paths: &[IsoPath]| {
            assert!(paths.iter().all(|p| p.closed));
            paths.len()
        };
        assert_eq!(rings(&joined), 1);
        assert_eq!(rings(&apart), 2);
        assert!(area_joined > area_apart);
        // Deterministic.
        assert_eq!(trace(&grid, 0.5).0, joined);
    }

    #[test]
    fn ring_with_a_hole_has_the_area_of_the_annulus() {
        // 5 × 5 samples, a ring of 1s around a 0 centre, 0 border.
        let mut values = vec![Some(0.0f32); 25];
        for (i, j) in [
            (1, 1),
            (2, 1),
            (3, 1),
            (1, 2),
            (3, 2),
            (1, 3),
            (2, 3),
            (3, 3),
        ] {
            values[j * 5 + i] = Some(1.0);
        }
        let grid = Grid {
            width: 5,
            height: 5,
            origin: (0.0, 0.0),
            step: (1.0, 1.0),
            values,
        };
        let (paths, area) = trace(&grid, 0.5);
        assert_eq!(paths.len(), 2);
        // Outer ring: square of side 3 with cut corners (area 9 − 4 × 1/8);
        // inner hole: a diamond of half-diagonal 0.5 (area 0.5).
        assert!((area - (9.0 - 0.5 - 0.5)).abs() < 1e-9, "area {area}");
    }

    #[test]
    fn isolines_follow_an_oblique_target() {
        let v = seed_dose();
        // Sagittal plane x = 0: rows towards posterior, columns towards the feet.
        let plane = ImagePlane {
            position: Vec3::new(0.0, -128.0, 127.0),
            row_cosines: Vec3::new(0.0, 1.0, 0.0),
            col_cosines: Vec3::new(0.0, 0.0, -1.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        let line = &isolines(&v, &plane, (256, 128), &[57.0]).lines[0];
        assert!(!line.paths.is_empty());
        for (x, y) in drawn_points(line) {
            let w = unproject(&plane, (x, y));
            let r = (w.y * w.y + (w.z - 64.0).powi(2)).sqrt();
            assert!((r - 18.0).abs() < 0.5, "r = {r}");
        }
    }

    #[test]
    fn half_pixel_is_respected() {
        // One hot voxel of a 5 × 5 × 5 grid of 4 mm, centre (4, 4, 8).
        let s = stack(5, 4.0, 5, 4.0, 0.0);
        let v = volume(&s, |p| {
            if (p - Vec3::new(4.0, 4.0, 8.0)).norm() < 0.1 {
                10.0
            } else {
                0.0
            }
        });
        let plane = ImagePlane {
            position: Vec3::new(-10.0, -10.0, 8.0),
            ..ct_plane(0.0)
        };
        let line = &isolines(&v, &plane, (21, 21), &[5.0]).lines[0];
        let points = drawn_points(line);
        assert!(!points.is_empty());
        let n = points.len() as f64;
        let centre = (
            points.iter().map(|p| p.0).sum::<f64>() / n,
            points.iter().map(|p| p.1).sum::<f64>() / n,
        );
        // World (4, 4) is the centre of pixel (14, 14): continuous (14.5, 14.5).
        assert!(
            (centre.0 - 14.5).abs() < 0.01 && (centre.1 - 14.5).abs() < 0.01,
            "{centre:?}"
        );
    }

    #[test]
    fn colors_follow_the_nearest_standard_level() {
        assert_eq!(isodose_color(107.0), [255, 0, 255]);
        assert_eq!(isodose_color(96.0), [255, 128, 0]);
        assert_eq!(isodose_color(33.0), [180, 160, 255]);
        assert_eq!(isodose_color(5.0), [128, 128, 128]);
        assert_eq!(isodose_color(200.0), [255, 255, 255]);
    }

    #[test]
    fn presets_have_at_most_twelve_levels() {
        for preset in [&PRESET_STANDARD[..], &PRESET_HIGH[..], &PRESET_LOW[..]] {
            assert!(preset.len() <= MAX_LEVELS);
            assert!(levels(preset).iter().all(|l| l.visible));
        }
        assert_eq!(levels(&[1.0; 20]).len(), MAX_LEVELS);
    }

    #[test]
    #[ignore]
    fn isolines_of_a_512_ct_are_fast() {
        let centre = Vec3::new(0.0, 0.0, 0.0);
        let v = volume(&stack(200, 2.5, 150, 2.5, -186.25), |p| {
            (70.0 - 0.3 * (p - centre).norm()).max(0.0) as f32
        });
        let plane = ImagePlane {
            position: Vec3::new(-250.0, -250.0, 0.0),
            row_spacing: 0.98,
            col_spacing: 0.98,
            ..ct_plane(0.0)
        };
        let thresholds: Vec<f64> = PRESET_STANDARD.iter().map(|p| p * 0.6).collect();
        let start = std::time::Instant::now();
        let runs = 20;
        for _ in 0..runs {
            std::hint::black_box(isolines(&v, &plane, (512, 512), &thresholds));
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);
        eprintln!("isolines: {ms:.2} ms");
        assert!(ms < 5.0, "{ms} ms");
    }
}
