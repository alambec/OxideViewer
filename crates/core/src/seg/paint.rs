//! 2D painting operations on one slice of a labelmap.

use std::collections::VecDeque;

use super::model::Labelmap;

/// Inclusive range of modality values a threshold brush may paint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThresholdRange {
    pub min: f32,
    pub max: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaintMode {
    /// Writes the active segment over unlocked labels.
    Paint,
    /// Clears pixels of the active segment.
    Erase,
}

/// What a tool may change.
#[derive(Debug, Clone, Copy)]
pub struct PaintContext<'a> {
    pub active: u8,
    pub locked: &'a [bool; 256],
    pub threshold: Option<ThresholdRange>,
    /// Modality values of the slice, required by `threshold`.
    pub values: Option<&'a [f32]>,
}

impl PaintContext<'_> {
    fn in_threshold(&self, index: usize) -> bool {
        match (self.threshold, self.values) {
            (Some(t), Some(values)) => values
                .get(index)
                .is_some_and(|v| (t.min..=t.max).contains(v)),
            (Some(_), None) => false,
            (None, _) => true,
        }
    }

    /// New label of a pixel, or `None` to leave it.
    fn apply(&self, current: u8, index: usize, mode: PaintMode) -> Option<u8> {
        if !self.in_threshold(index) {
            return None;
        }
        match mode {
            PaintMode::Paint if current != self.active && !self.locked[usize::from(current)] => {
                Some(self.active)
            }
            PaintMode::Erase if current == self.active && current != 0 => Some(0),
            _ => None,
        }
    }
}

/// Applies `mode` to every pixel `(col, row)` yielded by `pixels`.
pub(crate) fn apply_pixels(
    map: &mut Labelmap,
    slice: usize,
    pixels: impl Iterator<Item = (usize, usize)>,
    mode: PaintMode,
    ctx: &PaintContext,
) -> usize {
    let cols = map.cols;
    let data = map.slice_mut(slice);
    let mut changed = 0;
    for (c, r) in pixels {
        let i = r * cols + c;
        if let Some(label) = ctx.apply(data[i], i, mode) {
            data[i] = label;
            changed += 1;
        }
    }
    changed
}

/// Pixel index range `[lo, hi)` covering `[from, to]` in continuous
/// coordinates, clipped to `[0, len)`.
fn span(from: f64, to: f64, len: usize) -> std::ops::Range<usize> {
    let lo = from.floor().max(0.0);
    let hi = to.ceil().min(len as f64);
    if hi <= lo {
        0..0
    } else {
        lo as usize..hi as usize
    }
}

/// Paints the pixels whose centre lies in the ellipse; returns how many changed.
pub fn paint_ellipse(
    map: &mut Labelmap,
    slice: usize,
    center: (f64, f64),
    radii: (f64, f64),
    mode: PaintMode,
    ctx: &PaintContext,
) -> usize {
    if radii.0 <= 0.0 || radii.1 <= 0.0 {
        return 0;
    }
    let cols = span(center.0 - radii.0 - 0.5, center.0 + radii.0, map.cols);
    let rows = span(center.1 - radii.1 - 0.5, center.1 + radii.1, map.rows);
    let inside = |c: usize, r: usize| {
        let dx = (c as f64 + 0.5 - center.0) / radii.0;
        let dy = (r as f64 + 0.5 - center.1) / radii.1;
        dx * dx + dy * dy <= 1.0
    };
    let pixels = rows
        .flat_map(|r| cols.clone().map(move |c| (c, r)))
        .filter(|&(c, r)| inside(c, r));
    apply_pixels(map, slice, pixels, mode, ctx)
}

/// Paints a continuous stroke of ellipses from `from` to `to`.
pub fn paint_segment(
    map: &mut Labelmap,
    slice: usize,
    from: (f64, f64),
    to: (f64, f64),
    radii: (f64, f64),
    mode: PaintMode,
    ctx: &PaintContext,
) -> usize {
    let step = radii.0.min(radii.1) / 2.0;
    let distance = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
    let steps = if step > 0.0 {
        (distance / step).ceil().max(1.0) as usize
    } else {
        1
    };
    (0..=steps)
        .map(|i| {
            let t = i as f64 / steps as f64;
            let p = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            paint_ellipse(map, slice, p, radii, mode, ctx)
        })
        .sum()
}

/// Paints the pixels whose centre lies in the rectangle spanned by `a` and `b`.
pub fn fill_rect(
    map: &mut Labelmap,
    slice: usize,
    a: (f64, f64),
    b: (f64, f64),
    mode: PaintMode,
    ctx: &PaintContext,
) -> usize {
    let first = |lo: f64| (lo - 0.5).ceil();
    let last = |hi: f64| (hi - 0.5).floor() + 1.0;
    let cols = span(first(a.0.min(b.0)), last(a.0.max(b.0)), map.cols);
    let rows = span(first(a.1.min(b.1)), last(a.1.max(b.1)), map.rows);
    let pixels = rows.flat_map(|r| cols.clone().map(move |c| (c, r)));
    apply_pixels(map, slice, pixels, mode, ctx)
}

/// Pixels `(col, row)` whose centre lies inside `polygon` (continuous image
/// coordinates, closed implicitly, even-odd rule), clipped to `cols × rows`.
pub fn polygon_pixels(polygon: &[(f64, f64)], cols: usize, rows: usize) -> Vec<(usize, usize)> {
    let mut pixels = Vec::new();
    if polygon.len() < 3 {
        return pixels;
    }
    let (lo, hi) = polygon
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(p.1), hi.max(p.1))
        });
    let mut crossings = Vec::new();
    for r in span(lo - 0.5, hi, rows) {
        let y = r as f64 + 0.5;
        crossings.clear();
        for (i, &(x0, y0)) in polygon.iter().enumerate() {
            let (x1, y1) = polygon[(i + 1) % polygon.len()];
            if (y0 <= y && y < y1) || (y1 <= y && y < y0) {
                crossings.push(x0 + (y - y0) * (x1 - x0) / (y1 - y0));
            }
        }
        crossings.sort_by(f64::total_cmp);
        for [enter, exit] in crossings.as_chunks::<2>().0 {
            // Centres c + 0.5 in [enter, exit).
            let first = (enter - 0.5).ceil().max(0.0);
            let end = (exit - 0.5).ceil().min(cols as f64);
            if end > first {
                pixels.extend((first as usize..end as usize).map(|c| (c, r)));
            }
        }
    }
    pixels
}

/// Paints the pixels whose centre lies inside the closed `polygon`
/// (continuous image coordinates); returns how many changed.
pub fn fill_polygon(
    map: &mut Labelmap,
    slice: usize,
    polygon: &[(f64, f64)],
    mode: PaintMode,
    ctx: &PaintContext,
) -> usize {
    let pixels = polygon_pixels(polygon, map.cols, map.rows);
    apply_pixels(map, slice, pixels.into_iter(), mode, ctx)
}

/// Fills the 4-connected region of the seed's label with the active segment.
pub fn flood_fill(
    map: &mut Labelmap,
    slice: usize,
    seed: (usize, usize),
    ctx: &PaintContext,
) -> usize {
    let (cols, rows) = (map.cols, map.rows);
    if seed.0 >= cols || seed.1 >= rows {
        return 0;
    }
    let data = map.slice_mut(slice);
    let target = data[seed.1 * cols + seed.0];
    if target == ctx.active || ctx.locked[usize::from(target)] {
        return 0;
    }
    let mut queue = VecDeque::from([seed]);
    let mut changed = 0;
    while let Some((c, r)) = queue.pop_front() {
        let i = r * cols + c;
        if data[i] != target || !ctx.in_threshold(i) {
            continue;
        }
        data[i] = ctx.active;
        changed += 1;
        if c > 0 {
            queue.push_back((c - 1, r));
        }
        if c + 1 < cols {
            queue.push_back((c + 1, r));
        }
        if r > 0 {
            queue.push_back((c, r - 1));
        }
        if r + 1 < rows {
            queue.push_back((c, r + 1));
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNLOCKED: [bool; 256] = [false; 256];

    fn ctx(active: u8) -> PaintContext<'static> {
        PaintContext {
            active,
            locked: &UNLOCKED,
            threshold: None,
            values: None,
        }
    }

    #[test]
    fn paint_ellipse_marks_pixels_inside() {
        let mut m = Labelmap::new(10, 10, 1);
        assert_eq!(
            paint_ellipse(&mut m, 0, (5.0, 5.0), (2.0, 2.0), PaintMode::Paint, &ctx(1)),
            12
        );
        assert_eq!(m.get(3, 4, 0), 1);
        assert_eq!(m.get(3, 3, 0), 0);
        assert_eq!(m.count(1), 12);
        // Painting again changes nothing.
        assert_eq!(
            paint_ellipse(&mut m, 0, (5.0, 5.0), (2.0, 2.0), PaintMode::Paint, &ctx(1)),
            0
        );
    }

    #[test]
    fn paint_disk_clips_at_borders() {
        let mut m = Labelmap::new(10, 10, 1);
        assert_eq!(
            paint_ellipse(&mut m, 0, (0.0, 0.0), (3.0, 3.0), PaintMode::Paint, &ctx(1)),
            8
        );
        assert_eq!(
            paint_ellipse(
                &mut m,
                0,
                (-50.0, -50.0),
                (3.0, 3.0),
                PaintMode::Paint,
                &ctx(2)
            ),
            0
        );
        // Centre outside on the right: the part inside the image is painted.
        assert!(
            paint_ellipse(
                &mut m,
                0,
                (12.0, 5.0),
                (3.0, 3.0),
                PaintMode::Paint,
                &ctx(2)
            ) > 0
        );
    }

    #[test]
    fn paint_respects_locked_segments() {
        let mut m = Labelmap::new(3, 1, 1);
        m.set(1, 0, 0, 2);
        let mut locked = [false; 256];
        locked[2] = true;
        let c = PaintContext {
            active: 1,
            locked: &locked,
            threshold: None,
            values: None,
        };
        paint_ellipse(&mut m, 0, (1.5, 0.5), (5.0, 5.0), PaintMode::Paint, &c);
        assert_eq!(m.slice(0), &[1, 2, 1]);
    }

    #[test]
    fn erase_only_clears_active_segment() {
        let mut m = Labelmap::new(3, 1, 1);
        m.replace_slice(0, &[1, 2, 1]);
        assert_eq!(
            paint_ellipse(&mut m, 0, (1.5, 0.5), (5.0, 5.0), PaintMode::Erase, &ctx(1)),
            2
        );
        assert_eq!(m.slice(0), &[0, 2, 0]);
    }

    #[test]
    fn threshold_limits_painting() {
        let mut m = Labelmap::new(4, 1, 1);
        let values = [50.0, 150.0, 250.0, 120.0];
        let c = PaintContext {
            active: 1,
            locked: &UNLOCKED,
            threshold: Some(ThresholdRange {
                min: 100.0,
                max: 200.0,
            }),
            values: Some(&values),
        };
        paint_ellipse(&mut m, 0, (2.0, 0.5), (5.0, 5.0), PaintMode::Paint, &c);
        assert_eq!(m.slice(0), &[0, 1, 0, 1]);
    }

    #[test]
    fn stroke_has_no_gaps() {
        let mut m = Labelmap::new(10, 10, 1);
        paint_segment(
            &mut m,
            0,
            (1.5, 5.5),
            (8.5, 5.5),
            (0.6, 0.6),
            PaintMode::Paint,
            &ctx(1),
        );
        assert!((1..=8).all(|c| m.get(c, 5, 0) == 1));
        assert_eq!(m.get(0, 5, 0), 0);
        assert_eq!(m.get(9, 5, 0), 0);
    }

    #[test]
    fn fill_rect_any_corner_order() {
        let mut a = Labelmap::new(8, 8, 1);
        let mut b = Labelmap::new(8, 8, 1);
        assert_eq!(
            fill_rect(&mut a, 0, (5.0, 5.0), (2.0, 2.0), PaintMode::Paint, &ctx(1)),
            9
        );
        fill_rect(&mut b, 0, (2.0, 5.0), (5.0, 2.0), PaintMode::Paint, &ctx(1));
        assert_eq!(a, b);
        assert_eq!(a.get(2, 2, 0), 1);
        assert_eq!(a.get(5, 5, 0), 0);
    }

    #[test]
    fn flood_fill_stops_at_other_labels() {
        let mut m = Labelmap::new(5, 5, 1);
        for r in 0..5 {
            m.set(2, r, 0, 2);
        }
        assert_eq!(flood_fill(&mut m, 0, (0, 0), &ctx(1)), 10);
        assert_eq!(m.get(1, 4, 0), 1);
        assert_eq!(m.get(3, 0, 0), 0);
        assert_eq!(flood_fill(&mut m, 0, (9, 9), &ctx(1)), 0);
    }

    #[test]
    fn polygon_pixels_of_a_square_and_a_triangle() {
        let square = [(1.0, 1.0), (4.0, 1.0), (4.0, 4.0), (1.0, 4.0)];
        let pixels = polygon_pixels(&square, 10, 10);
        assert_eq!(pixels.len(), 9);
        assert!(pixels.contains(&(1, 1)) && pixels.contains(&(3, 3)));
        assert!(!pixels.contains(&(4, 4)));
        // Right triangle: row r keeps the centres strictly left of the
        // hypotenuse x = 10 - y, i.e. 9 - r pixels.
        let triangle = [(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)];
        let pixels = polygon_pixels(&triangle, 10, 10);
        assert_eq!(pixels.iter().filter(|p| p.1 == 0).count(), 9);
        assert_eq!(pixels.iter().filter(|p| p.1 == 8).count(), 1);
        assert_eq!(pixels.len(), 45);
    }

    #[test]
    fn polygon_pixels_clip_and_handle_concave_shapes() {
        // A U shape: the notch (columns 2..4, rows 0..3) stays empty.
        let u = [
            (0.0, 0.0),
            (2.0, 0.0),
            (2.0, 3.0),
            (4.0, 3.0),
            (4.0, 0.0),
            (6.0, 0.0),
            (6.0, 5.0),
            (0.0, 5.0),
        ];
        let pixels = polygon_pixels(&u, 10, 10);
        assert_eq!(pixels.len(), 30 - 6);
        assert!(!pixels.contains(&(2, 1)) && pixels.contains(&(2, 4)));
        // Partly outside the image.
        let big = [(-5.0, -5.0), (3.0, -5.0), (3.0, 2.0), (-5.0, 2.0)];
        assert_eq!(polygon_pixels(&big, 10, 10).len(), 6);
        assert!(polygon_pixels(&[(0.0, 0.0), (5.0, 5.0)], 10, 10).is_empty());
    }

    #[test]
    fn fill_polygon_respects_mode_and_locks() {
        let mut m = Labelmap::new(6, 6, 1);
        let square = [(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)];
        m.set(0, 0, 0, 2);
        let mut locked = [false; 256];
        locked[2] = true;
        let ctx = PaintContext {
            active: 1,
            locked: &locked,
            threshold: None,
            values: None,
        };
        assert_eq!(fill_polygon(&mut m, 0, &square, PaintMode::Paint, &ctx), 15);
        assert_eq!(m.get(0, 0, 0), 2);
        let small = [(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)];
        assert_eq!(fill_polygon(&mut m, 0, &small, PaintMode::Erase, &ctx), 3);
        assert_eq!(m.count(1), 12);
    }
}
