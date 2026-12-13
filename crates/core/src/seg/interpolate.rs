//! Shape-based interpolation of a segment between the planes where it was
//! drawn: the signed distance maps of the two bounding contours are blended
//! linearly across the gap. The planes are the stack's slices, or the planes
//! of constant row or column of its grid (a coronal or sagittal MPR view of an
//! axial stack), whichever the segment was drawn on.

use super::model::Labelmap;
use super::paint::{PaintContext, PaintMode, apply_pixels};
use crate::geometry::{ImagePlane, Vec3};

/// The grid axis across which drawn planes are interpolated: the stack's
/// slices (its native images), its rows (planes of constant row: coronal for
/// an axial stack) or its columns (sagittal for an axial stack).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterpolationAxis {
    Slices,
    Rows,
    Columns,
}

impl InterpolationAxis {
    pub const ALL: [InterpolationAxis; 3] = [
        InterpolationAxis::Slices,
        InterpolationAxis::Rows,
        InterpolationAxis::Columns,
    ];

    /// Direction (patient space) across which the planes follow one another, for a stack
    /// whose images lie on `native`: its normal, its column direction (down the rows) or
    /// its row direction (along the columns).
    pub fn direction(self, native: &ImagePlane) -> Vec3 {
        match self {
            InterpolationAxis::Slices => native.normal(),
            InterpolationAxis::Rows => native.col_cosines,
            InterpolationAxis::Columns => native.row_cosines,
        }
    }

    /// The axis whose planes are those of a view of normal `view_normal` on a stack whose
    /// images lie on `native` (within about 1°), `None` for an oblique view.
    pub fn of_view(native: &ImagePlane, view_normal: Vec3) -> Option<InterpolationAxis> {
        InterpolationAxis::ALL
            .into_iter()
            .find(|axis| axis.direction(native).dot(view_normal).abs() > 0.9998)
    }

    /// Number of planes across this axis.
    fn len(self, map: &Labelmap) -> usize {
        match self {
            InterpolationAxis::Slices => map.slices,
            InterpolationAxis::Rows => map.rows,
            InterpolationAxis::Columns => map.cols,
        }
    }

    /// `(width, height)` of one plane: its pixels `(x, y)` are (column, row) of a slice,
    /// (column, slice) of a row, (row, slice) of a column.
    fn plane_size(self, map: &Labelmap) -> (usize, usize) {
        match self {
            InterpolationAxis::Slices => (map.cols, map.rows),
            InterpolationAxis::Rows => (map.cols, map.slices),
            InterpolationAxis::Columns => (map.rows, map.slices),
        }
    }

    /// Voxel `(column, row, slice)` of pixel `(x, y)` of plane `i`.
    fn voxel(self, i: usize, x: usize, y: usize) -> (usize, usize, usize) {
        match self {
            InterpolationAxis::Slices => (x, y, i),
            InterpolationAxis::Rows => (x, i, y),
            InterpolationAxis::Columns => (i, x, y),
        }
    }

    /// In-plane `(x, y)` spacing (mm) from the grid's `(column, row, slice)` spacing.
    fn plane_spacing(self, spacing: (f64, f64, f64)) -> (f64, f64) {
        match self {
            InterpolationAxis::Slices => (spacing.0, spacing.1),
            InterpolationAxis::Rows => (spacing.0, spacing.2),
            InterpolationAxis::Columns => (spacing.1, spacing.2),
        }
    }
}

/// Whether each plane across `axis` holds `segment` (one pass over the
/// allocated slices).
pub fn occupied_planes(map: &Labelmap, segment: u8, axis: InterpolationAxis) -> Vec<bool> {
    let mut out = vec![false; axis.len(map)];
    let cols = map.cols;
    for k in (0..map.slices).filter(|&k| map.is_allocated(k)) {
        let slice = map.slice(k);
        match axis {
            InterpolationAxis::Slices => out[k] = slice.contains(&segment),
            InterpolationAxis::Rows => {
                for (r, row) in slice.chunks_exact(cols).enumerate() {
                    out[r] = out[r] || row.contains(&segment);
                }
            }
            InterpolationAxis::Columns => {
                for (i, &v) in slice.iter().enumerate() {
                    if v == segment {
                        out[i % cols] = true;
                    }
                }
            }
        }
    }
    out
}

/// Pairs of consecutive planes across `axis` `(i1, i2)` holding `segment`
/// with empty planes between them (`i2 > i1 + 1`).
pub fn gaps_along(map: &Labelmap, segment: u8, axis: InterpolationAxis) -> Vec<(usize, usize)> {
    let keys: Vec<usize> = occupied_planes(map, segment, axis)
        .iter()
        .enumerate()
        .filter_map(|(i, &o)| o.then_some(i))
        .collect();
    keys.windows(2)
        .map(|w| (w[0], w[1]))
        .filter(|(a, b)| b - a > 1)
        .collect()
}

/// The axis to interpolate `segment` across: `preferred` (that of the view
/// the reader works in) when the segment has gaps across it, else the first
/// of slices, rows, columns that has some; `None` when none has.
pub fn choose_axis(
    map: &Labelmap,
    segment: u8,
    preferred: Option<InterpolationAxis>,
) -> Option<InterpolationAxis> {
    preferred
        .into_iter()
        .chain(InterpolationAxis::ALL)
        .find(|&axis| !gaps_along(map, segment, axis).is_empty())
}

/// Planes across `axis` an interpolation of `segment` fills (those inside its gaps).
pub fn interpolated_planes(map: &Labelmap, segment: u8, axis: InterpolationAxis) -> Vec<usize> {
    gaps_along(map, segment, axis)
        .into_iter()
        .flat_map(|(a, b)| a + 1..b)
        .collect()
}

/// Slices of the stack an interpolation of `segment` across `axis` may
/// change: the planes of its gaps for slices; across rows or columns, the
/// slices the two bounding shapes of each gap span, widened by the shift of
/// their centroids.
pub fn slices_changed_by(map: &Labelmap, segment: u8, axis: InterpolationAxis) -> Vec<usize> {
    if axis == InterpolationAxis::Slices {
        return interpolated_planes(map, segment, axis);
    }
    let (w, _) = axis.plane_size(map);
    let mut changed = vec![false; map.slices];
    for (a, b) in gaps_along(map, segment, axis) {
        let (m1, m2) = (
            plane_mask(map, axis, a, segment),
            plane_mask(map, axis, b, segment),
        );
        let span = |m: &[bool]| {
            let ys = m
                .iter()
                .enumerate()
                .filter(|(_, v)| **v)
                .map(|(i, _)| i / w);
            ys.fold((usize::MAX, 0), |(lo, hi), y| (lo.min(y), hi.max(y)))
        };
        let ((lo1, hi1), (lo2, hi2)) = (span(&m1), span(&m2));
        let (Some(c1), Some(c2)) = (centroid(&m1, w), centroid(&m2, w)) else {
            continue;
        };
        let shift = (c2.1 - c1.1).abs().ceil() as usize + 1;
        let lo = lo1.min(lo2).saturating_sub(shift);
        let hi = (hi1.max(hi2) + shift).min(map.slices - 1);
        changed[lo..=hi].fill(true);
    }
    (0..map.slices).filter(|&k| changed[k]).collect()
}

/// Pairs of consecutive slices `(k1, k2)` holding `segment` with empty
/// slices between them (`k2 > k1 + 1`).
pub fn interpolation_gaps(map: &Labelmap, segment: u8) -> Vec<(usize, usize)> {
    gaps_along(map, segment, InterpolationAxis::Slices)
}

/// Slices an interpolation of `segment` may change.
pub fn interpolated_slices(map: &Labelmap, segment: u8) -> Vec<usize> {
    interpolated_planes(map, segment, InterpolationAxis::Slices)
}

/// Fills every gap between slices drawn with `ctx.active` (see
/// `interpolation_gaps`). `spacing` is (column spacing, row spacing) in mm.
/// Returns the number of pixels changed.
pub fn interpolate_segment(map: &mut Labelmap, spacing: (f64, f64), ctx: &PaintContext) -> usize {
    interpolate_along(
        map,
        InterpolationAxis::Slices,
        (spacing.0, spacing.1, 1.0),
        ctx,
    )
}

/// Fills every gap between planes across `axis` drawn with `ctx.active`
/// (see `gaps_along`). `spacing` is the grid's (column, row, slice) spacing
/// in mm. Returns the number of voxels changed.
pub fn interpolate_along(
    map: &mut Labelmap,
    axis: InterpolationAxis,
    spacing: (f64, f64, f64),
    ctx: &PaintContext,
) -> usize {
    gaps_along(map, ctx.active, axis)
        .into_iter()
        .map(|(a, b)| interpolate_planes(map, axis, a, b, axis.plane_spacing(spacing), ctx))
        .sum()
}

/// Fills slices `k1 + 1 .. k2` with the shape interpolated between the
/// segment `ctx.active` on slices `k1` and `k2`: both shapes are moved onto
/// the interpolated centroid, then their signed distances are blended.
pub fn interpolate_between(
    map: &mut Labelmap,
    k1: usize,
    k2: usize,
    spacing: (f64, f64),
    ctx: &PaintContext,
) -> usize {
    interpolate_planes(map, InterpolationAxis::Slices, k1, k2, spacing, ctx)
}

/// The pixels of plane `i` across `axis` that hold `segment`.
fn plane_mask(map: &Labelmap, axis: InterpolationAxis, i: usize, segment: u8) -> Vec<bool> {
    let (w, h) = axis.plane_size(map);
    match axis {
        InterpolationAxis::Slices => map.slice(i).iter().map(|&v| v == segment).collect(),
        _ => {
            let mut mask = vec![false; w * h];
            for y in (0..h).filter(|&k| map.is_allocated(k)) {
                for x in 0..w {
                    let (c, r, k) = axis.voxel(i, x, y);
                    mask[y * w + x] = map.get(c, r, k) == segment;
                }
            }
            mask
        }
    }
}

/// Fills planes `i1 + 1 .. i2` across `axis` with the shape interpolated
/// between the segment `ctx.active` on planes `i1` and `i2` (`spacing`: the
/// planes' (x, y) spacing in mm).
fn interpolate_planes(
    map: &mut Labelmap,
    axis: InterpolationAxis,
    i1: usize,
    i2: usize,
    spacing: (f64, f64),
    ctx: &PaintContext,
) -> usize {
    let (cols, rows) = axis.plane_size(map);
    let (m1, m2) = (
        plane_mask(map, axis, i1, ctx.active),
        plane_mask(map, axis, i2, ctx.active),
    );
    let (Some(c1), Some(c2)) = (centroid(&m1, cols), centroid(&m2, cols)) else {
        return 0;
    };
    let d1 = signed_distance(&m1, cols, rows, spacing);
    let d2 = signed_distance(&m2, cols, rows, spacing);
    let mut changed = 0;
    for i in i1 + 1..i2 {
        let t = (i - i1) as f64 / (i2 - i1) as f64;
        let c = (c1.0 + (c2.0 - c1.0) * t, c1.1 + (c2.1 - c1.1) * t);
        let inside = (0..cols * rows)
            .map(|p| (p % cols, p / cols))
            .filter(|&(x, y)| {
                let (x, y) = (x as f64, y as f64);
                let a = sample(&d1, cols, rows, x - c.0 + c1.0, y - c.1 + c1.1);
                let b = sample(&d2, cols, rows, x - c.0 + c2.0, y - c.1 + c2.1);
                (1.0 - t) * a + t * b > 0.0
            });
        changed += match axis {
            InterpolationAxis::Slices => apply_pixels(map, i, inside, PaintMode::Paint, ctx),
            _ => {
                // Grouped by slice of the stack: (x, y) = (column or row, slice).
                let mut by_slice: Vec<Vec<(usize, usize)>> = vec![Vec::new(); map.slices];
                for (x, y) in inside {
                    let (c, r, k) = axis.voxel(i, x, y);
                    by_slice[k].push((c, r));
                }
                by_slice
                    .into_iter()
                    .enumerate()
                    .filter(|(_, pixels)| !pixels.is_empty())
                    .map(|(k, pixels)| {
                        apply_pixels(map, k, pixels.into_iter(), PaintMode::Paint, ctx)
                    })
                    .sum()
            }
        };
    }
    changed
}

/// Mean pixel index (column, row) of a non-empty mask.
pub(super) fn centroid(mask: &[bool], cols: usize) -> Option<(f64, f64)> {
    let (n, sx, sy) = mask
        .iter()
        .enumerate()
        .filter(|(_, m)| **m)
        .fold((0usize, 0.0, 0.0), |(n, sx, sy), (i, _)| {
            (n + 1, sx + (i % cols) as f64, sy + (i / cols) as f64)
        });
    (n > 0).then(|| (sx / n as f64, sy / n as f64))
}

/// Bilinear sample of a `cols × rows` grid at pixel position `(x, y)`,
/// clamped to the grid.
pub(super) fn sample(grid: &[f64], cols: usize, rows: usize, x: f64, y: f64) -> f64 {
    let x = x.clamp(0.0, (cols - 1) as f64);
    let y = y.clamp(0.0, (rows - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(cols - 1), (y0 + 1).min(rows - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let at = |c: usize, r: usize| grid[r * cols + c];
    let lerp = |a: f64, b: f64, t: f64| if t == 0.0 { a } else { a + (b - a) * t };
    lerp(
        lerp(at(x0, y0), at(x1, y0), fx),
        lerp(at(x0, y1), at(x1, y1), fx),
        fy,
    )
}

/// Signed distance (mm) from each pixel centre to the edge of `mask`:
/// positive inside, negative outside, the edge being half a pixel from the
/// boundary pixels.
pub fn signed_distance(mask: &[bool], cols: usize, rows: usize, spacing: (f64, f64)) -> Vec<f64> {
    let to_inside = squared_distance(mask, true, cols, rows, spacing);
    let to_outside = squared_distance(mask, false, cols, rows, spacing);
    let half = spacing.0.min(spacing.1) / 2.0;
    mask.iter()
        .enumerate()
        .map(|(i, &m)| {
            if m {
                to_outside[i].sqrt() - half
            } else {
                half - to_inside[i].sqrt()
            }
        })
        .collect()
}

/// Squared Euclidean distance (mm²) from each pixel to the nearest pixel
/// where `mask == feature` (Felzenszwalb–Huttenlocher, separable).
fn squared_distance(
    mask: &[bool],
    feature: bool,
    cols: usize,
    rows: usize,
    spacing: (f64, f64),
) -> Vec<f64> {
    let mut grid: Vec<f64> = mask
        .iter()
        .map(|&m| if m == feature { 0.0 } else { f64::INFINITY })
        .collect();
    // Down each column, then along each row.
    let mut line = vec![0.0; cols.max(rows)];
    let mut out = vec![0.0; cols.max(rows)];
    let (sx, sy) = (spacing.0 * spacing.0, spacing.1 * spacing.1);
    for c in 0..cols {
        for r in 0..rows {
            line[r] = grid[r * cols + c];
        }
        distance_1d(&line[..rows], sy, &mut out[..rows]);
        for r in 0..rows {
            grid[r * cols + c] = out[r];
        }
    }
    for r in 0..rows {
        let row = &mut grid[r * cols..(r + 1) * cols];
        line[..cols].copy_from_slice(row);
        distance_1d(&line[..cols], sx, &mut out[..cols]);
        row.copy_from_slice(&out[..cols]);
    }
    grid
}

/// Lower envelope of the parabolas `f[q] + w2 (p - q)²` sampled at every
/// `p`; infinite `f[q]` contribute nothing.
fn distance_1d(f: &[f64], w2: f64, out: &mut [f64]) {
    let n = f.len();
    let mut v: Vec<usize> = Vec::with_capacity(n);
    let mut z: Vec<f64> = Vec::with_capacity(n + 1);
    for q in (0..n).filter(|&q| f[q].is_finite()) {
        let qf = q as f64;
        loop {
            let Some(&last) = v.last() else {
                v.push(q);
                z.clear();
                z.push(f64::NEG_INFINITY);
                break;
            };
            let lf = last as f64;
            let s = ((f[q] + w2 * qf * qf) - (f[last] + w2 * lf * lf)) / (2.0 * w2 * (qf - lf));
            if s <= *z.last().expect("one boundary per parabola") {
                v.pop();
                z.pop();
                continue;
            }
            v.push(q);
            z.push(s);
            break;
        }
    }
    if v.is_empty() {
        out.fill(f64::INFINITY);
        return;
    }
    let mut k = 0;
    for (p, o) in out.iter_mut().enumerate() {
        let pf = p as f64;
        while k + 1 < v.len() && z[k + 1] < pf {
            k += 1;
        }
        let d = pf - v[k] as f64;
        *o = f[v[k]] + w2 * d * d;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seg::paint::{PaintContext, paint_ellipse};

    const UNLOCKED: [bool; 256] = [false; 256];

    fn ctx(active: u8) -> PaintContext<'static> {
        PaintContext {
            active,
            locked: &UNLOCKED,
            threshold: None,
            values: None,
        }
    }

    fn disc(map: &mut Labelmap, slice: usize, center: (f64, f64), radius: f64, label: u8) {
        paint_ellipse(
            map,
            slice,
            center,
            (radius, radius),
            PaintMode::Paint,
            &ctx(label),
        );
    }

    #[test]
    fn squared_distance_matches_brute_force() {
        let (cols, rows) = (7, 5);
        let mask: Vec<bool> = (0..cols * rows).map(|i| i == 8 || i == 30).collect();
        let d = squared_distance(&mask, true, cols, rows, (1.0, 2.0));
        for (i, &got) in d.iter().enumerate() {
            let (c, r) = ((i % cols) as f64, (i / cols) as f64);
            let expected = [8usize, 30]
                .iter()
                .map(|&j| {
                    let (jc, jr) = ((j % cols) as f64, (j / cols) as f64);
                    (c - jc).powi(2) + (2.0 * (r - jr)).powi(2)
                })
                .fold(f64::INFINITY, f64::min);
            assert!(
                (got - expected).abs() < 1e-9,
                "pixel {i}: {got} != {expected}"
            );
        }
        let none = squared_distance(&[false; 4], true, 2, 2, (1.0, 1.0));
        assert!(none.iter().all(|v| v.is_infinite()));
    }

    #[test]
    fn signed_distance_is_positive_inside() {
        let mask = [false, true, true, true, false];
        let d = signed_distance(&mask, 5, 1, (1.0, 1.0));
        assert_eq!(d, vec![-0.5, 0.5, 1.5, 0.5, -0.5]);
    }

    #[test]
    fn gaps_are_between_non_adjacent_drawn_slices() {
        let mut m = Labelmap::new(4, 4, 10);
        for k in [2, 3, 7] {
            m.set(1, 1, k, 1);
        }
        m.set(1, 1, 5, 2);
        assert_eq!(interpolation_gaps(&m, 1), vec![(3, 7)]);
        assert_eq!(interpolated_slices(&m, 1), vec![4, 5, 6]);
        assert!(interpolation_gaps(&m, 2).is_empty());
    }

    #[test]
    fn identical_contours_are_copied_across_the_gap() {
        let mut m = Labelmap::new(32, 32, 5);
        disc(&mut m, 0, (16.0, 16.0), 6.0, 1);
        disc(&mut m, 4, (16.0, 16.0), 6.0, 1);
        let changed = interpolate_segment(&mut m, (1.0, 1.0), &ctx(1));
        assert_eq!(changed, 3 * m.slice_labelled(0));
        for k in 1..4 {
            assert_eq!(m.slice(k), m.slice(0), "slice {k}");
        }
    }

    #[test]
    fn interpolated_disc_grows_and_moves_between_the_contours() {
        // Radius 4 at (10, 16) on slice 3, radius 8 at (20, 16) on slice 7.
        let mut m = Labelmap::new(40, 32, 9);
        disc(&mut m, 3, (10.0, 16.0), 4.0, 1);
        disc(&mut m, 7, (20.0, 16.0), 8.0, 1);
        interpolate_segment(&mut m, (1.0, 1.0), &ctx(1));
        let area = |k| m.slice_labelled(k) as f64;
        assert!(area(3) < area(4) && area(4) < area(5) && area(5) < area(6) && area(6) < area(7));
        // Halfway: about a radius-6 disc centred on (15, 16), i.e. between
        // pixels 14 and 15 (pixel centres are at index + 0.5).
        let expected = std::f64::consts::PI * 36.0;
        assert!((area(5) - expected).abs() < 0.15 * expected, "{}", area(5));
        assert_eq!(m.get(14, 15, 5), 1);
        assert_eq!(m.get(14, 10, 5), 1, "5.5 mm above the centre");
        assert_eq!(m.get(14, 9, 5), 0, "6.5 mm above the centre");
        // Outside the key slices nothing changes.
        assert_eq!(m.slice_labelled(0) + m.slice_labelled(8), 0);
    }

    #[test]
    fn interpolation_respects_other_segments_and_locks() {
        let mut m = Labelmap::new(16, 16, 3);
        disc(&mut m, 0, (8.0, 8.0), 5.0, 1);
        disc(&mut m, 2, (8.0, 8.0), 5.0, 1);
        m.set(8, 8, 1, 2);
        let mut locked = [false; 256];
        locked[2] = true;
        let ctx = PaintContext {
            active: 1,
            locked: &locked,
            threshold: None,
            values: None,
        };
        interpolate_segment(&mut m, (1.0, 1.0), &ctx);
        assert_eq!(m.get(8, 8, 1), 2);
        assert_eq!(m.get(7, 8, 1), 1);
    }

    /// A disc of radius `radius` (mm) about `(x, y)` in plane `i` across `axis`, with the
    /// planes' `spacing`.
    fn plane_disc(
        map: &mut Labelmap,
        axis: InterpolationAxis,
        i: usize,
        centre: (f64, f64),
        radius: f64,
        spacing: (f64, f64),
    ) {
        let (w, h) = axis.plane_size(map);
        for y in 0..h {
            for x in 0..w {
                let dx = (x as f64 + 0.5 - centre.0) * spacing.0;
                let dy = (y as f64 + 0.5 - centre.1) * spacing.1;
                if dx * dx + dy * dy <= radius * radius {
                    let (c, r, k) = axis.voxel(i, x, y);
                    map.set(c, r, k, 1);
                }
            }
        }
    }

    #[test]
    fn coronal_planes_are_interpolated_across_the_rows() {
        // Discs drawn on rows 4 and 12 (coronal planes of an axial stack): every slice
        // crosses them, so only the rows have gaps.
        let mut m = Labelmap::new(32, 20, 30);
        let spacing = (1.0, 1.0, 2.0);
        for r in [4, 12] {
            plane_disc(
                &mut m,
                InterpolationAxis::Rows,
                r,
                (16.0, 15.0),
                10.0,
                (1.0, 2.0),
            );
        }
        assert!(gaps_along(&m, 1, InterpolationAxis::Slices).is_empty());
        assert!(gaps_along(&m, 1, InterpolationAxis::Columns).is_empty());
        assert_eq!(gaps_along(&m, 1, InterpolationAxis::Rows), vec![(4, 12)]);
        assert_eq!(choose_axis(&m, 1, None), Some(InterpolationAxis::Rows));
        assert_eq!(
            choose_axis(&m, 1, Some(InterpolationAxis::Columns)),
            Some(InterpolationAxis::Rows)
        );
        assert_eq!(
            interpolated_planes(&m, 1, InterpolationAxis::Rows),
            (5..12).collect::<Vec<_>>()
        );
        let before = m.clone();
        let changed = interpolate_along(&mut m, InterpolationAxis::Rows, spacing, &ctx(1));
        let disc = plane_mask(&m, InterpolationAxis::Rows, 4, 1);
        assert_eq!(changed, 7 * disc.iter().filter(|v| **v).count());
        for r in 5..12 {
            assert_eq!(
                plane_mask(&m, InterpolationAxis::Rows, r, 1),
                disc,
                "row {r}"
            );
        }
        // Nothing beyond the drawn rows, and only the slices said changed.
        for r in (0..4).chain(13..20) {
            assert!(!plane_mask(&m, InterpolationAxis::Rows, r, 1).contains(&true));
        }
        let said = slices_changed_by(&before, 1, InterpolationAxis::Rows);
        for k in 0..30 {
            if m.slice(k) != before.slice(k) {
                assert!(said.contains(&k), "slice {k} changed unsaid");
            }
        }
        // Done: no gap left anywhere.
        assert_eq!(choose_axis(&m, 1, Some(InterpolationAxis::Rows)), None);
    }

    #[test]
    fn sagittal_discs_grow_and_move_across_the_columns() {
        // Radius 8 mm about (row 12, slice 10) on column 3, 16 mm about (row 28, slice 20)
        // on column 11, slices 2 mm apart.
        let mut m = Labelmap::new(16, 48, 40);
        let axis = InterpolationAxis::Columns;
        plane_disc(&mut m, axis, 3, (12.0, 10.0), 8.0, (1.0, 2.0));
        plane_disc(&mut m, axis, 11, (28.0, 20.0), 16.0, (1.0, 2.0));
        let before = m.clone();
        interpolate_along(&mut m, axis, (1.0, 1.0, 2.0), &ctx(1));
        // Areas in mm² (1 × 2 mm pixels).
        let area = |c| plane_mask(&m, axis, c, 1).iter().filter(|v| **v).count() as f64 * 2.0;
        let areas: Vec<f64> = (3..=11).map(area).collect();
        assert!(areas.windows(2).all(|w| w[0] < w[1]), "growing: {areas:?}");
        // Halfway: about a disc of 12 mm about (row 20, slice 15).
        let expected = std::f64::consts::PI * 144.0;
        assert!((area(7) - expected).abs() < 0.1 * expected, "{}", area(7));
        assert_eq!(m.get(7, 20, 15), 1);
        assert_eq!(m.get(7, 20, 21), 0, "12 mm beyond the centre");
        let said = slices_changed_by(&before, 1, axis);
        for k in 0..40 {
            if m.slice(k) != before.slice(k) {
                assert!(said.contains(&k), "slice {k} changed unsaid");
            }
        }
    }

    #[test]
    fn a_view_names_its_axis_on_an_axial_stack() {
        let native = ImagePlane {
            position: Vec3::new(0.0, 0.0, 0.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        let of = |x, y, z| InterpolationAxis::of_view(&native, Vec3::new(x, y, z));
        assert_eq!(of(0.0, 0.0, 1.0), Some(InterpolationAxis::Slices));
        assert_eq!(of(0.0, -1.0, 0.0), Some(InterpolationAxis::Rows));
        assert_eq!(of(1.0, 0.0, 0.0), Some(InterpolationAxis::Columns));
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        assert_eq!(of(0.0, c, s), None);
    }

    #[test]
    fn the_view_s_axis_wins_when_both_have_gaps() {
        // Two lone voxels apart along every axis: gaps across slices, rows and columns.
        let mut m = Labelmap::new(10, 10, 10);
        m.set(1, 1, 1, 1);
        m.set(8, 8, 8, 1);
        assert_eq!(choose_axis(&m, 1, None), Some(InterpolationAxis::Slices));
        assert_eq!(
            choose_axis(&m, 1, Some(InterpolationAxis::Columns)),
            Some(InterpolationAxis::Columns)
        );
        assert_eq!(choose_axis(&m, 2, None), None);
    }

    #[test]
    fn anisotropic_spacing_keeps_the_shape_in_millimetres() {
        // A 2:1 pixel aspect: an ellipse in pixels is a circle in mm.
        let mut m = Labelmap::new(40, 40, 3);
        for k in [0, 2] {
            paint_ellipse(
                &mut m,
                k,
                (20.0, 20.0),
                (10.0, 5.0),
                PaintMode::Paint,
                &ctx(1),
            );
        }
        interpolate_segment(&mut m, (0.5, 1.0), &ctx(1));
        assert_eq!(m.slice(1), m.slice(0));
    }
}
