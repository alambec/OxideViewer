//! Shape-based interpolation of a segment between the slices where it was
//! drawn: the signed distance maps of the two bounding contours are blended
//! linearly across the gap.

use super::model::Labelmap;
use super::paint::{PaintContext, PaintMode, apply_pixels};

/// Pairs of consecutive slices `(k1, k2)` holding `segment` with empty
/// slices between them (`k2 > k1 + 1`).
pub fn interpolation_gaps(map: &Labelmap, segment: u8) -> Vec<(usize, usize)> {
    let keys: Vec<usize> = (0..map.slices)
        .filter(|&k| map.slice_has(segment, k))
        .collect();
    keys.windows(2)
        .map(|w| (w[0], w[1]))
        .filter(|(a, b)| b - a > 1)
        .collect()
}

/// Slices an interpolation of `segment` may change.
pub fn interpolated_slices(map: &Labelmap, segment: u8) -> Vec<usize> {
    interpolation_gaps(map, segment)
        .into_iter()
        .flat_map(|(a, b)| a + 1..b)
        .collect()
}

/// Fills every gap between slices drawn with `ctx.active` (see
/// `interpolation_gaps`). `spacing` is (column spacing, row spacing) in mm.
/// Returns the number of pixels changed.
pub fn interpolate_segment(map: &mut Labelmap, spacing: (f64, f64), ctx: &PaintContext) -> usize {
    interpolation_gaps(map, ctx.active)
        .into_iter()
        .map(|(a, b)| interpolate_between(map, a, b, spacing, ctx))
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
    let (cols, rows) = (map.cols, map.rows);
    let mask = |k: usize| -> Vec<bool> { map.slice(k).iter().map(|&v| v == ctx.active).collect() };
    let (m1, m2) = (mask(k1), mask(k2));
    let (Some(c1), Some(c2)) = (centroid(&m1, cols), centroid(&m2, cols)) else {
        return 0;
    };
    let d1 = signed_distance(&m1, cols, rows, spacing);
    let d2 = signed_distance(&m2, cols, rows, spacing);
    let mut changed = 0;
    for k in k1 + 1..k2 {
        let t = (k - k1) as f64 / (k2 - k1) as f64;
        let c = (c1.0 + (c2.0 - c1.0) * t, c1.1 + (c2.1 - c1.1) * t);
        let inside = (0..cols * rows)
            .map(|i| (i % cols, i / cols))
            .filter(|&(x, y)| {
                let (x, y) = (x as f64, y as f64);
                let a = sample(&d1, cols, rows, x - c.0 + c1.0, y - c.1 + c1.1);
                let b = sample(&d2, cols, rows, x - c.0 + c2.0, y - c.1 + c2.1);
                (1.0 - t) * a + t * b > 0.0
            })
            .collect::<Vec<_>>();
        changed += apply_pixels(map, k, inside.into_iter(), PaintMode::Paint, ctx);
    }
    changed
}

/// Mean pixel index (column, row) of a non-empty mask.
fn centroid(mask: &[bool], cols: usize) -> Option<(f64, f64)> {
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
fn sample(grid: &[f64], cols: usize, rows: usize, x: f64, y: f64) -> f64 {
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
