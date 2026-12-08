//! Measurements of a segment: volume, axes, mean diameter, density and solid component.
//!
//! A pixel `(c, r)` covers `[c, c+1) × [r, r+1)`. Axes are measured between pixel corners, on the
//! convex hull of the corners of the extreme pixels of each row, in mm when the pixel spacing is
//! known and in pixels otherwise. [`slice_metrics`] scans one slice for every label at once;
//! [`combine`] merges the slices of one segment.

use std::collections::BTreeMap;

use crate::geometry::ImagePlane;
use crate::seg::Code;
use crate::sr::{ContentItem, ContentValue, Relationship, codes, tid1500};

/// Voxels at or above this value (HU) make the solid component of a CT segment.
pub const SOLID_COMPONENT_HU: f32 = -300.0;

/// Running sums of modality values.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Moments {
    pub n: usize,
    pub sum: f64,
    pub sum_sq: f64,
    pub min: f64,
    pub max: f64,
}

impl Moments {
    fn add(&mut self, v: f64) {
        if self.n == 0 {
            self.min = v;
            self.max = v;
        } else {
            self.min = self.min.min(v);
            self.max = self.max.max(v);
        }
        self.n += 1;
        self.sum += v;
        self.sum_sq += v * v;
    }

    fn merge(&mut self, o: &Moments) {
        if o.n == 0 {
            return;
        }
        if self.n == 0 {
            *self = o.clone();
            return;
        }
        self.n += o.n;
        self.sum += o.sum;
        self.sum_sq += o.sum_sq;
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
    }
}

/// What one slice says about one label.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceMetrics {
    pub pixels: usize,
    /// Convex hull of the pixel corners, in mm (pixels without geometry).
    pub hull: Vec<(f64, f64)>,
    /// 4-connected components of the label on the slice.
    pub components: usize,
    /// Modality values of the labelled pixels; `None` when the frame is not decoded.
    pub values: Option<Moments>,
    pub solid_pixels: usize,
    pub solid_hull: Vec<(f64, f64)>,
    /// Area of one pixel (mm², 1 without geometry), to turn pixels into a volume.
    pub pixel_area: f64,
}

#[derive(Default)]
struct Acc {
    pixels: usize,
    corners: Vec<(f64, f64)>,
    values: Option<Moments>,
    solid_pixels: usize,
    solid_corners: Vec<(f64, f64)>,
}

fn find(parent: &mut [u32], mut i: usize) -> usize {
    while parent[i] as usize != i {
        parent[i] = parent[parent[i] as usize];
        i = parent[i] as usize;
    }
    i
}

fn push_corners(
    out: &mut Vec<(f64, f64)>,
    first: usize,
    last: usize,
    row: usize,
    sx: f64,
    sy: f64,
) {
    let (x0, x1) = (first as f64 * sx, (last + 1) as f64 * sx);
    let (y0, y1) = (row as f64 * sy, (row + 1) as f64 * sy);
    out.extend([(x0, y0), (x0, y1), (x1, y0), (x1, y1)]);
}

fn extend_extent(map: &mut BTreeMap<u8, (usize, usize)>, label: u8, col: usize) {
    map.entry(label)
        .and_modify(|e| e.1 = col)
        .or_insert((col, col));
}

/// Measures every label of one slice in a single scan. `spacing` is `(col_spacing, row_spacing)`.
/// `values` (modality values of the slice) enables statistics; `solid_threshold` the solid part.
/// A spacing that is not finite and positive counts as no geometry (pixels).
pub fn slice_metrics(
    labels: &[u8],
    cols: usize,
    rows: usize,
    spacing: Option<(f64, f64)>,
    values: Option<&[f32]>,
    solid_threshold: Option<f32>,
) -> BTreeMap<u8, SliceMetrics> {
    let total = cols.saturating_mul(rows);
    if total == 0 || labels.len() < total {
        return BTreeMap::new();
    }
    let values = values.filter(|v| v.len() >= total);
    let usable = |d: f64| d.is_finite() && d > 0.0;
    let (sx, sy) = spacing
        .filter(|&(x, y)| usable(x) && usable(y))
        .unwrap_or((1.0, 1.0));
    let mut accs: BTreeMap<u8, Acc> = BTreeMap::new();
    let mut parent: Vec<u32> = (0..total as u32).collect();
    for r in 0..rows {
        let mut extent: BTreeMap<u8, (usize, usize)> = BTreeMap::new();
        let mut solid_extent: BTreeMap<u8, (usize, usize)> = BTreeMap::new();
        for c in 0..cols {
            let i = r * cols + c;
            let l = labels[i];
            if l == 0 {
                continue;
            }
            let acc = accs.entry(l).or_default();
            acc.pixels += 1;
            extend_extent(&mut extent, l, c);
            if let Some(v) = values {
                let v = v[i];
                acc.values
                    .get_or_insert_with(Moments::default)
                    .add(v as f64);
                if solid_threshold.is_some_and(|t| v >= t) {
                    acc.solid_pixels += 1;
                    extend_extent(&mut solid_extent, l, c);
                }
            }
            if c > 0 && labels[i - 1] == l {
                let (a, b) = (find(&mut parent, i), find(&mut parent, i - 1));
                parent[a] = b as u32;
            }
            if r > 0 && labels[i - cols] == l {
                let (a, b) = (find(&mut parent, i), find(&mut parent, i - cols));
                parent[a] = b as u32;
            }
        }
        for (l, (a, b)) in extent {
            if let Some(acc) = accs.get_mut(&l) {
                push_corners(&mut acc.corners, a, b, r, sx, sy);
            }
        }
        for (l, (a, b)) in solid_extent {
            if let Some(acc) = accs.get_mut(&l) {
                push_corners(&mut acc.solid_corners, a, b, r, sx, sy);
            }
        }
    }
    let mut components: BTreeMap<u8, usize> = BTreeMap::new();
    for (i, &l) in labels.iter().enumerate().take(total) {
        if l != 0 && find(&mut parent, i) == i {
            *components.entry(l).or_default() += 1;
        }
    }
    accs.into_iter()
        .map(|(l, acc)| {
            let m = SliceMetrics {
                pixels: acc.pixels,
                hull: convex_hull(acc.corners),
                components: components.get(&l).copied().unwrap_or(0),
                values: acc.values,
                solid_pixels: acc.solid_pixels,
                solid_hull: convex_hull(acc.solid_corners),
                pixel_area: sx * sy,
            };
            (l, m)
        })
        .collect()
}

/// Convex hull by monotone chain, counter-clockwise, without repeated points.
fn convex_hull(mut pts: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let mut hull: Vec<(f64, f64)> = Vec::with_capacity(pts.len() * 2);
    for &p in &pts {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    let lower = hull.len() + 1;
    for &p in pts.iter().rev().skip(1) {
        while hull.len() >= lower && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    hull.pop();
    hull
}

/// Thickness of each slice: the mean distance along the slice normal to its neighbours
/// (one neighbour at the ends); a single slice gives its `slice_thickness`, else 1; a slice
/// without a plane or a neighbour counts 1.
pub fn slice_thicknesses(planes: &[Option<ImagePlane>]) -> Vec<f64> {
    let n = planes.len();
    planes
        .iter()
        .enumerate()
        .map(|(i, plane)| {
            let Some(p) = plane else { return 1.0 };
            let normal = p.normal();
            let dist = |j: usize| {
                planes[j]
                    .as_ref()
                    .map(|q| (q.position - p.position).dot(normal).abs())
            };
            let ds: Vec<f64> = [i.checked_sub(1), (i + 1 < n).then_some(i + 1)]
                .into_iter()
                .flatten()
                .filter_map(dist)
                .filter(|d| *d > 0.0)
                .collect();
            if ds.is_empty() {
                p.slice_thickness.filter(|t| *t > 0.0).unwrap_or(1.0)
            } else {
                ds.iter().sum::<f64>() / ds.len() as f64
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValueStats {
    pub mean: f64,
    /// Population standard deviation.
    pub std_dev: f64,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SolidMetrics {
    pub volume_mm3: f64,
    pub mean_diameter_mm: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SegmentMetrics {
    pub voxels: usize,
    pub volume_mm3: f64,
    pub long_axis_mm: f64,
    pub short_axis_mm: f64,
    /// (long + short) / 2, rounded to 0.1.
    pub mean_diameter_mm: f64,
    /// Index of the slice where the long axis is longest (the smallest on a tie).
    pub axis_slice: usize,
    pub components_on_axis_slice: usize,
    pub values: Option<ValueStats>,
    pub solid: Option<SolidMetrics>,
    pub in_pixels: bool,
}

/// NUM items of a segment's measurement group (volume, axes, mean diameter,
/// density statistics and solid component when known), in UCUM units.
/// Nothing for a measurement in pixels. `modality` and `unit` are those of
/// the series' values (`CT` / `HU` give `[hnsf'U]`).
pub fn report_items(metrics: &SegmentMetrics, modality: &str, unit: &str) -> Vec<ContentItem> {
    if metrics.in_pixels {
        return Vec::new();
    }
    let num = |concept: Code, value: f64, unit: Code| {
        ContentItem::new(
            Relationship::Contains,
            concept,
            ContentValue::Num(value, unit),
        )
    };
    let mm = || codes::ucum("mm", "millimeter");
    let mm3 = || codes::ucum("mm3", "cubic millimeter");
    let mut items = vec![
        num(codes::volume(), metrics.volume_mm3, mm3()),
        num(codes::long_axis(), metrics.long_axis_mm, mm()),
        num(codes::short_axis(), metrics.short_axis_mm, mm()),
        num(codes::mean_diameter(), metrics.mean_diameter_mm, mm()),
    ];
    if let Some(v) = &metrics.values {
        let unit = if modality == "CT" {
            codes::ucum("[hnsf'U]", "Hounsfield unit")
        } else {
            tid1500::value_unit(unit)
        };
        items.push(num(codes::mean(), v.mean, unit.clone()));
        items.push(num(codes::standard_deviation(), v.std_dev, unit));
    }
    if let Some(s) = &metrics.solid {
        items.push(num(codes::solid_volume(), s.volume_mm3, mm3()));
        items.push(num(codes::solid_mean_diameter(), s.mean_diameter_mm, mm()));
    }
    items
}

fn round_tenth(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Longest distance between two hull vertices and the unit direction of that pair.
pub fn hull_diameter(hull: &[(f64, f64)]) -> (f64, (f64, f64)) {
    let (mut best, mut dir) = (0.0f64, (1.0, 0.0));
    for (i, a) in hull.iter().enumerate() {
        for b in &hull[i + 1..] {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let d = dx.hypot(dy);
            if d > best {
                best = d;
                dir = (dx / d, dy / d);
            }
        }
    }
    (best, dir)
}

/// Extent of the hull projected on the perpendicular of `direction` (a unit vector).
pub fn hull_width(hull: &[(f64, f64)], direction: (f64, f64)) -> f64 {
    let perp = (-direction.1, direction.0);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in hull {
        let t = p.0 * perp.0 + p.1 * perp.1;
        lo = lo.min(t);
        hi = hi.max(t);
    }
    if hi >= lo { hi - lo } else { 0.0 }
}

type Longest<'a> = (f64, (f64, f64), usize, &'a [(f64, f64)]);

/// Long axis, short axis and slice of the longest hull among `(index, hull)`.
fn axes<'a>(hulls: impl Iterator<Item = (usize, &'a [(f64, f64)])>) -> Option<(f64, f64, usize)> {
    let mut best: Option<Longest> = None;
    for (i, h) in hulls {
        let (len, dir) = hull_diameter(h);
        let better = match &best {
            None => true,
            Some((l, _, bi, _)) => len > *l || (len == *l && i < *bi),
        };
        if better {
            best = Some((len, dir, i, h));
        }
    }
    best.map(|(len, dir, i, h)| (len, hull_width(h, dir), i))
}

/// Merges the slices of one segment: `(slice index, thickness, metrics)`. `None` without a
/// pixel. `values` stay `None` while a slice has none; `solid` is `None` unless `solid`, and
/// while `values` are pending (a solid part measured on some slices only is never reported).
pub fn combine(
    slices: &[(usize, f64, &SliceMetrics)],
    in_pixels: bool,
    solid: bool,
) -> Option<SegmentMetrics> {
    let used: Vec<&(usize, f64, &SliceMetrics)> =
        slices.iter().filter(|s| s.2.pixels > 0).collect();
    if used.is_empty() {
        return None;
    }
    let voxels = used.iter().map(|s| s.2.pixels).sum();
    let volume_mm3 = used
        .iter()
        .map(|s| s.2.pixels as f64 * s.2.pixel_area * s.1)
        .sum();
    let (long, short, axis_slice) = axes(used.iter().map(|s| (s.0, s.2.hull.as_slice())))?;
    let components_on_axis_slice = used
        .iter()
        .find(|s| s.0 == axis_slice)
        .map_or(0, |s| s.2.components);
    let values = if used.iter().all(|s| s.2.values.is_some()) {
        let mut all = Moments::default();
        for s in &used {
            if let Some(m) = &s.2.values {
                all.merge(m);
            }
        }
        (all.n > 0).then(|| {
            let n = all.n as f64;
            let mean = all.sum / n;
            ValueStats {
                mean,
                std_dev: (all.sum_sq / n - mean * mean).max(0.0).sqrt(),
                min: all.min,
                max: all.max,
            }
        })
    } else {
        None
    };
    let solid = (solid && values.is_some()).then(|| {
        let volume_mm3 = used
            .iter()
            .map(|s| s.2.solid_pixels as f64 * s.2.pixel_area * s.1)
            .sum();
        let mean_diameter_mm = axes(
            used.iter()
                .filter(|s| s.2.solid_pixels > 0)
                .map(|s| (s.0, s.2.solid_hull.as_slice())),
        )
        .map_or(0.0, |(l, s, _)| round_tenth((l + s) / 2.0));
        SolidMetrics {
            volume_mm3,
            mean_diameter_mm,
        }
    });
    Some(SegmentMetrics {
        voxels,
        volume_mm3,
        long_axis_mm: long,
        short_axis_mm: short,
        mean_diameter_mm: round_tenth((long + short) / 2.0),
        axis_slice,
        components_on_axis_slice,
        values,
        solid,
        in_pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{ImagePlane, Vec3};

    const N: usize = 32;

    fn disc(cols: usize, rows: usize, cx: f64, cy: f64, r: f64, label: u8, buf: &mut [u8]) {
        for y in 0..rows {
            for x in 0..cols {
                let (dx, dy) = (x as f64 - cx, y as f64 - cy);
                if dx * dx + dy * dy <= r * r {
                    buf[y * cols + x] = label;
                }
            }
        }
    }

    fn one(
        labels: &[u8],
        cols: usize,
        rows: usize,
        spacing: Option<(f64, f64)>,
        values: Option<&[f32]>,
        thr: Option<f32>,
    ) -> SegmentMetrics {
        let all = slice_metrics(labels, cols, rows, spacing, values, thr);
        let m = all.get(&1).expect("label 1");
        combine(&[(0, 1.0, m)], spacing.is_none(), thr.is_some()).expect("metrics")
    }

    #[test]
    fn disc_of_radius_five_has_ten_mm_axes() {
        let mut b = vec![0u8; N * N];
        disc(N, N, 16.0, 16.0, 5.0, 1, &mut b);
        let m = one(&b, N, N, Some((1.0, 1.0)), None, None);
        assert!((m.long_axis_mm - 11.0).abs() <= 1.0);
        assert!((m.short_axis_mm - 11.0).abs() <= 1.0);
        assert_eq!(
            m.mean_diameter_mm,
            (m.mean_diameter_mm * 10.0).round() / 10.0
        );
    }

    #[test]
    fn voxelized_sphere_volume_within_five_percent() {
        let n = 48;
        let mut slices = Vec::new();
        for k in 0..20 {
            let z = k as f64 * 2.0;
            let dz = z - 20.0;
            let r2 = 15.0 * 15.0 - dz * dz;
            let mut b = vec![0u8; n * n];
            if r2 >= 0.0 {
                disc(n, n, 24.0, 24.0, r2.sqrt(), 1, &mut b);
            }
            slices.push(slice_metrics(&b, n, n, Some((1.0, 1.0)), None, None));
        }
        let items: Vec<(usize, f64, &SliceMetrics)> = slices
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.get(&1).map(|m| (i, 2.0, m)))
            .collect();
        let m = combine(&items, false, false).expect("metrics");
        let expected = 4.0 / 3.0 * std::f64::consts::PI * 15f64.powi(3);
        assert!(
            (m.volume_mm3 - expected).abs() / expected < 0.05,
            "{}",
            m.volume_mm3
        );
        // corner-to-corner axes read up to one pixel (and a diagonal) above 2r
        assert!((m.long_axis_mm - 30.0).abs() <= 1.5, "{}", m.long_axis_mm);
        assert_eq!(m.axis_slice, 10);
    }

    #[test]
    fn rectangle_long_and_short_axes() {
        let mut b = vec![0u8; N * N];
        for y in 5..11 {
            for x in 3..23 {
                b[y * N + x] = 1;
            }
        }
        let m = one(&b, N, N, Some((1.0, 1.0)), None, None);
        let diag = (20.0f64 * 20.0 + 6.0 * 6.0).sqrt();
        assert!((m.long_axis_mm - diag).abs() < 0.01);
        assert!((m.short_axis_mm - 2.0 * 120.0 / diag).abs() < 0.01);
    }

    #[test]
    fn anisotropic_pixels_measure_in_mm() {
        let mut b = vec![0u8; N * N];
        for y in 4..14 {
            for x in 4..14 {
                b[y * N + x] = 1;
            }
        }
        let m = one(&b, N, N, Some((0.7, 0.9)), None, None);
        assert!((m.long_axis_mm - (49.0f64 + 81.0).sqrt()).abs() < 0.01);
        assert!((m.volume_mm3 - 100.0 * 0.7 * 0.9).abs() < 1e-9);
    }

    #[test]
    fn no_geometry_measures_in_pixels() {
        let mut b = vec![0u8; N * N];
        for y in 4..8 {
            for x in 4..8 {
                b[y * N + x] = 1;
            }
        }
        let m = one(&b, N, N, None, None, None);
        assert!(m.in_pixels);
        assert_eq!(m.volume_mm3, 16.0);
        assert!((m.long_axis_mm - 32f64.sqrt()).abs() < 0.01);
    }

    #[test]
    fn values_and_solid_component() {
        let mut b = vec![0u8; N * N];
        let mut v = vec![0f32; N * N];
        for y in 4..14 {
            for x in 4..14 {
                b[y * N + x] = 1;
                v[y * N + x] = if x < 9 { -500.0 } else { 100.0 };
            }
        }
        let m = one(
            &b,
            N,
            N,
            Some((1.0, 1.0)),
            Some(&v),
            Some(SOLID_COMPONENT_HU),
        );
        let s = m.values.clone().expect("values");
        assert!((s.mean + 200.0).abs() < 1e-9);
        assert!((s.std_dev - 300.0).abs() < 1e-9);
        assert_eq!((s.min, s.max), (-500.0, 100.0));
        let solid = m.solid.expect("solid");
        assert!((solid.volume_mm3 - m.volume_mm3 / 2.0).abs() < 1e-9);
        let m = one(&b, N, N, Some((1.0, 1.0)), Some(&v), None);
        assert!(m.solid.is_none());
    }

    #[test]
    fn missing_frame_values_leave_values_pending() {
        let mut b = vec![0u8; N * N];
        let v = vec![10f32; N * N];
        for y in 4..8 {
            for x in 4..8 {
                b[y * N + x] = 1;
            }
        }
        let a = slice_metrics(&b, N, N, Some((1.0, 1.0)), Some(&v), None);
        let c = slice_metrics(&b, N, N, Some((1.0, 1.0)), None, None);
        let m = combine(&[(0, 1.0, &a[&1]), (1, 1.0, &c[&1])], false, false).unwrap();
        assert!(m.values.is_none());
        assert!((m.long_axis_mm - 32f64.sqrt()).abs() < 0.01);
    }

    #[test]
    fn solid_component_waits_for_every_slice_values() {
        let mut b = vec![0u8; N * N];
        let v = vec![100f32; N * N];
        for y in 4..8 {
            for x in 4..8 {
                b[y * N + x] = 1;
            }
        }
        let thr = Some(SOLID_COMPONENT_HU);
        let a = slice_metrics(&b, N, N, Some((1.0, 1.0)), Some(&v), thr);
        let c = slice_metrics(&b, N, N, Some((1.0, 1.0)), None, thr);
        let m = combine(&[(0, 1.0, &a[&1]), (1, 1.0, &c[&1])], false, true).unwrap();
        assert!(m.values.is_none());
        assert!(m.solid.is_none(), "{:?}", m.solid);
        let items = report_items(&m, "CT", "HU");
        assert!(!items.iter().any(|i| i.is(&codes::solid_volume())));
        let m = combine(&[(0, 1.0, &a[&1]), (1, 1.0, &a[&1])], false, true).unwrap();
        assert!(m.solid.is_some());
    }

    #[test]
    fn non_finite_or_non_positive_spacing_counts_as_no_geometry() {
        let mut b = vec![0u8; N * N];
        disc(N, N, 16.0, 16.0, 5.0, 1, &mut b);
        let pixels = slice_metrics(&b, N, N, None, None, None);
        for spacing in [
            (f64::NAN, 1.0),
            (1.0, f64::NAN),
            (f64::INFINITY, 1.0),
            (0.0, 1.0),
            (1.0, -0.5),
        ] {
            let all = slice_metrics(&b, N, N, Some(spacing), None, None);
            assert_eq!(all, pixels, "{spacing:?}");
        }
    }

    #[test]
    fn hull_of_nan_points_does_not_panic() {
        let pts = vec![
            (f64::NAN, 0.0),
            (1.0, 1.0),
            (0.0, f64::NAN),
            (2.0, 0.0),
            (0.0, 2.0),
            (f64::NAN, f64::NAN),
        ];
        let _ = convex_hull(pts);
    }

    #[test]
    fn two_blobs_on_one_slice_are_flagged() {
        let mut b = vec![0u8; N * N];
        disc(N, N, 8.0, 8.0, 3.0, 1, &mut b);
        disc(N, N, 24.0, 24.0, 3.0, 1, &mut b);
        let m = one(&b, N, N, Some((1.0, 1.0)), None, None);
        assert_eq!(m.components_on_axis_slice, 2);
    }

    fn plane(z: f64, thickness: Option<f64>) -> Option<ImagePlane> {
        Some(ImagePlane {
            position: Vec3::new(0.0, 0.0, z),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: thickness,
        })
    }

    #[test]
    fn thicknesses_follow_the_neighbours() {
        let p: Vec<_> = [0.0, 2.0, 4.0, 7.0]
            .iter()
            .map(|&z| plane(z, None))
            .collect();
        assert_eq!(slice_thicknesses(&p), vec![2.0, 2.0, 2.5, 3.0]);
        assert_eq!(slice_thicknesses(&[plane(0.0, Some(1.25))]), vec![1.25]);
    }

    #[test]
    fn several_labels_in_one_pass() {
        let mut b = vec![0u8; N * N];
        disc(N, N, 8.0, 8.0, 3.0, 1, &mut b);
        disc(N, N, 24.0, 24.0, 5.0, 2, &mut b);
        let all = slice_metrics(&b, N, N, Some((1.0, 1.0)), None, None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[&1].pixels, b.iter().filter(|&&l| l == 1).count());
        assert_eq!(all[&2].pixels, b.iter().filter(|&&l| l == 2).count());
        assert_eq!(all[&1].components, 1);
    }

    fn sample_metrics() -> SegmentMetrics {
        SegmentMetrics {
            voxels: 1000,
            volume_mm3: 1413.7,
            long_axis_mm: 30.0,
            short_axis_mm: 30.0,
            mean_diameter_mm: 30.0,
            axis_slice: 3,
            components_on_axis_slice: 1,
            values: Some(ValueStats {
                mean: 1000.0,
                std_dev: 12.5,
                min: 900.0,
                max: 1100.0,
            }),
            solid: Some(SolidMetrics {
                volume_mm3: 500.0,
                mean_diameter_mm: 9.9,
            }),
            in_pixels: false,
        }
    }

    fn num(items: &[ContentItem], code: &Code) -> (f64, String) {
        let item = items.iter().find(|i| i.is(code)).expect("item");
        match &item.value {
            ContentValue::Num(v, u) => (*v, u.value.clone()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn report_items_are_num_items_in_ucum() {
        let items = report_items(&sample_metrics(), "CT", "HU");
        assert!(
            items
                .iter()
                .all(|i| matches!(i.value, ContentValue::Num(..)))
        );
        assert!(
            items
                .iter()
                .all(|i| i.relationship == Relationship::Contains)
        );
        assert_eq!(num(&items, &codes::volume()), (1413.7, "mm3".into()));
        assert_eq!(num(&items, &codes::long_axis()), (30.0, "mm".into()));
        assert_eq!(num(&items, &codes::short_axis()), (30.0, "mm".into()));
        assert_eq!(num(&items, &codes::mean_diameter()), (30.0, "mm".into()));
        assert_eq!(num(&items, &codes::mean()), (1000.0, "[hnsf'U]".into()));
        assert_eq!(
            num(&items, &codes::standard_deviation()),
            (12.5, "[hnsf'U]".into())
        );
        assert_eq!(num(&items, &codes::solid_volume()), (500.0, "mm3".into()));
        assert_eq!(
            num(&items, &codes::solid_mean_diameter()),
            (9.9, "mm".into())
        );
        assert_eq!(items.len(), 8);
    }

    #[test]
    fn items_without_values_or_solid_part_are_left_out() {
        let mut m = sample_metrics();
        m.values = None;
        m.solid = None;
        let items = report_items(&m, "CT", "HU");
        assert_eq!(items.len(), 4);
        assert!(items.iter().all(|i| !i.is(&codes::mean())));
    }

    #[test]
    fn non_ct_values_use_the_modality_unit() {
        let items = report_items(&sample_metrics(), "PT", "");
        assert_eq!(num(&items, &codes::mean()).1, "1");
    }

    #[test]
    fn pixel_measurements_write_no_item() {
        let mut m = sample_metrics();
        m.in_pixels = true;
        assert!(report_items(&m, "CT", "HU").is_empty());
    }
}
