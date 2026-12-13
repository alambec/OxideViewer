//! Shape-based interpolation across the images of an oblique MPR plane
//! (`PlaneGrid::Oblique`). A stroke drawn there sets the nearest voxels of a tilted plane:
//! it crosses many slices, rows and columns of the stack, so two strokes a few images apart
//! leave no empty plane of the stack's grid between them (`interpolate::gaps_along` finds
//! nothing). Here the planes are the images of the oblique grid: those that show the segment
//! are found, the shapes of two drawn images with empty images between them are read from
//! the grid as the view shows them, and every voxel whose centre lies between the two images
//! is set when the shape interpolated at its depth (signed distances moved onto the
//! interpolated centroid and blended, as in `interpolate`) holds its projection.

use std::collections::BTreeMap;

use super::interpolate::{centroid, sample, signed_distance};
use super::model::Labelmap;
use super::paint::{PaintContext, PaintMode, apply_pixels};
use crate::geometry::Vec3;
use crate::mpr::PlaneGrid;
use crate::volume::Volume;

/// What an interpolation of a segment across the images of an oblique grid sets
/// (`plan_oblique_interpolation`).
#[derive(Debug, Clone, PartialEq)]
pub struct ObliqueInterpolation {
    /// Pairs of images `(i1, i2)` of the grid whose shapes are interpolated: of two runs of
    /// consecutive images showing the segment with images showing none between them, the
    /// image of each run that shows the most of it.
    pub gaps: Vec<(usize, usize)>,
    /// Images of the grid between those runs (none of which showed the segment).
    pub images: usize,
    /// Voxels `(column, row)` to set, by slice of the stack, slices ascending.
    voxels: Vec<(usize, Vec<(usize, usize)>)>,
}

impl ObliqueInterpolation {
    /// Slices of the stack it may change, ascending.
    pub fn slices(&self) -> Vec<usize> {
        self.voxels.iter().map(|(k, _)| *k).collect()
    }

    /// Paints its voxels with `ctx.active` under `ctx`'s rules (locked segments, other
    /// segments); returns the number of voxels changed.
    pub fn apply(&self, map: &mut Labelmap, ctx: &PaintContext) -> usize {
        self.voxels
            .iter()
            .map(|(k, pixels)| apply_pixels(map, *k, pixels.iter().copied(), PaintMode::Paint, ctx))
            .sum()
    }
}

/// The geometry of an oblique grid.
struct Frame {
    origin: Vec3,
    right: Vec3,
    down: Vec3,
    normal: Vec3,
    spacing: f64,
    step: f64,
    cols: usize,
    rows: usize,
    count: usize,
}

impl Frame {
    fn of(grid: &PlaneGrid) -> Option<Frame> {
        match *grid {
            PlaneGrid::Oblique {
                origin,
                right,
                down,
                normal,
                spacing,
                step,
                cols,
                rows,
                count,
                ..
            } => (spacing > 0.0 && step > 0.0 && count > 0).then_some(Frame {
                origin,
                right,
                down,
                normal,
                spacing,
                step,
                cols: cols as usize,
                rows: rows as usize,
                count,
            }),
            PlaneGrid::Lattice { .. } => None,
        }
    }

    /// Continuous pixel `(x, y)` and image index of a patient point.
    fn project(&self, p: Vec3) -> (f64, f64, f64) {
        let d = p - self.origin;
        (
            d.dot(self.right) / self.spacing,
            d.dot(self.down) / self.spacing,
            d.dot(self.normal) / self.step,
        )
    }

    /// Patient point of continuous pixel `(x, y)` of image `i`.
    fn point(&self, x: f64, y: f64, i: f64) -> Vec3 {
        self.origin
            + self.right.scale(x * self.spacing)
            + self.down.scale(y * self.spacing)
            + self.normal.scale(i * self.step)
    }
}

/// Pixels `x0..x1` × `y0..y1` of the grid's images.
#[derive(Debug, Clone, Copy)]
struct PixelBox {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl PixelBox {
    fn width(&self) -> usize {
        self.x1 - self.x0
    }

    fn height(&self) -> usize {
        self.y1 - self.y0
    }

    /// The box of continuous pixels `[x0, x1] × [y0, y1]` widened by `margin` pixels,
    /// clipped to the `cols × rows` images.
    fn covering(
        (x0, y0): (f64, f64),
        (x1, y1): (f64, f64),
        margin: (f64, f64),
        cols: usize,
        rows: usize,
    ) -> PixelBox {
        let lo = |v: f64, m: f64, n: usize| ((v - m).floor().max(0.0) as usize).min(n);
        let hi = |v: f64, m: f64, n: usize| ((v + m).ceil() + 1.0).clamp(0.0, n as f64) as usize;
        PixelBox {
            x0: lo(x0, margin.0, cols),
            y0: lo(y0, margin.1, rows),
            x1: hi(x1, margin.0, cols),
            y1: hi(y1, margin.1, rows),
        }
    }
}

/// Pixels of `b` in image `i` whose nearest voxel holds `segment`, as the view shows them
/// (`volume::reslice_labels_grid`), row by row.
fn image_mask(
    map: &Labelmap,
    volume: &Volume,
    frame: &Frame,
    i: usize,
    b: PixelBox,
    segment: u8,
) -> Vec<bool> {
    let mut mask = Vec::with_capacity(b.width() * b.height());
    for y in b.y0..b.y1 {
        for x in b.x0..b.x1 {
            let p = frame.point(x as f64, y as f64, i as f64);
            mask.push(
                volume
                    .nearest_voxel(p)
                    .is_some_and(|[c, r, k]| map.get(c, r, k) == segment),
            );
        }
    }
    mask
}

/// Half the extent (mm) of a voxel of `volume` along the unit direction `d`.
fn half_extent(volume: &Volume, d: Vec3) -> f64 {
    0.5 * (d.dot(volume.row_cosines).abs() * volume.col_spacing
        + d.dot(volume.col_cosines).abs() * volume.row_spacing
        + d.dot(volume.normal).abs() * volume.slice_spacing)
}

/// What interpolating `segment` across the images of the oblique `grid` of `volume` sets in
/// `map` (the labelmap of the volume's stack); `None` on a lattice grid, for a labelmap that
/// does not match the volume, or when no two images showing the segment have images showing
/// none between them.
pub fn plan_oblique_interpolation(
    map: &Labelmap,
    volume: &Volume,
    grid: &PlaneGrid,
    segment: u8,
) -> Option<ObliqueInterpolation> {
    let frame = Frame::of(grid)?;
    if segment == 0 || (map.cols, map.rows, map.slices) != (volume.cols, volume.rows, volume.slices)
    {
        return None;
    }
    // The images each voxel of the segment may show on (those within half a voxel of its
    // centre along the normal), and the pixels it may cover.
    let along = half_extent(volume, frame.normal) / frame.step + 1e-6;
    let margin = (
        half_extent(volume, frame.right) / frame.spacing,
        half_extent(volume, frame.down) / frame.spacing,
    );
    let mut candidates = vec![false; frame.count];
    let (mut lo, mut hi) = (
        (f64::INFINITY, f64::INFINITY),
        (f64::NEG_INFINITY, f64::NEG_INFINITY),
    );
    for k in (0..map.slices).filter(|&k| map.is_allocated(k)) {
        for (i, _) in map
            .slice(k)
            .iter()
            .enumerate()
            .filter(|(_, v)| **v == segment)
        {
            let voxel = ((i % map.cols) as f64, (i / map.cols) as f64, k as f64);
            let (x, y, s) = frame.project(volume.voxel_to_world(voxel));
            lo = (lo.0.min(x), lo.1.min(y));
            hi = (hi.0.max(x), hi.1.max(y));
            let first = (s - along).ceil().max(0.0);
            let last = (s + along).floor().min((frame.count - 1) as f64);
            if first <= last {
                candidates[first as usize..=last as usize].fill(true);
            }
        }
    }
    if !lo.0.is_finite() {
        return None;
    }
    let shown = PixelBox::covering(lo, hi, margin, frame.cols, frame.rows);
    let pixels: Vec<usize> = (0..frame.count)
        .map(|i| {
            if candidates[i] {
                image_mask(map, volume, &frame, i, shown, segment)
                    .iter()
                    .filter(|v| **v)
                    .count()
            } else {
                0
            }
        })
        .collect();
    // Runs of consecutive images showing the segment: (first, last, the one showing most).
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    for (i, &n) in pixels.iter().enumerate().filter(|(_, n)| **n > 0) {
        match runs.last_mut() {
            Some((_, last, key)) if *last + 1 == i => {
                *last = i;
                if n > pixels[*key] {
                    *key = i;
                }
            }
            _ => runs.push((i, i, i)),
        }
    }
    if runs.len() < 2 {
        return None;
    }
    let gaps: Vec<(usize, usize)> = runs.windows(2).map(|w| (w[0].2, w[1].2)).collect();
    let images = runs.windows(2).map(|w| w[1].0 - w[0].1 - 1).sum();
    // The shapes are read and their signed distances computed on a crop of the images wide
    // enough for every position sampled: the segment's box widened by its size on each side
    // (the shift of two centroids is smaller than that size) and by a few pixels.
    let size = (
        (hi.0 - lo.0) + 2.0 * margin.0,
        (hi.1 - lo.1) + 2.0 * margin.1,
    );
    let crop = PixelBox::covering(
        lo,
        hi,
        (margin.0 + 2.0 * size.0 + 2.0, margin.1 + 2.0 * size.1 + 2.0),
        frame.cols,
        frame.rows,
    );
    let (w, h) = (crop.width(), crop.height());
    let mut by_slice: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    for &(i1, i2) in &gaps {
        let m1 = image_mask(map, volume, &frame, i1, crop, segment);
        let m2 = image_mask(map, volume, &frame, i2, crop, segment);
        let (Some(c1), Some(c2)) = (centroid(&m1, w), centroid(&m2, w)) else {
            continue;
        };
        let d1 = signed_distance(&m1, w, h, (frame.spacing, frame.spacing));
        let d2 = signed_distance(&m2, w, h, (frame.spacing, frame.spacing));
        // The voxels that may lie in an interpolated shape: those of the box of both shapes
        // widened by the shift of their centroids, between the two images.
        let bounds = |m: &[bool]| {
            m.iter().enumerate().filter(|(_, v)| **v).fold(
                (
                    (f64::INFINITY, f64::INFINITY),
                    (f64::NEG_INFINITY, f64::NEG_INFINITY),
                ),
                |(lo, hi), (p, _)| {
                    let (x, y) = ((p % w) as f64, (p / w) as f64);
                    ((lo.0.min(x), lo.1.min(y)), (hi.0.max(x), hi.1.max(y)))
                },
            )
        };
        let ((a0, a1), (b0, b1)) = (bounds(&m1), bounds(&m2));
        let shift = ((c2.0 - c1.0).abs() + 1.0, (c2.1 - c1.1).abs() + 1.0);
        let (x0, y0) = (
            a0.0.min(b0.0) - shift.0 + crop.x0 as f64,
            a0.1.min(b0.1) - shift.1 + crop.y0 as f64,
        );
        let (x1, y1) = (
            a1.0.max(b1.0) + shift.0 + crop.x0 as f64,
            a1.1.max(b1.1) + shift.1 + crop.y0 as f64,
        );
        let mut vlo = [f64::INFINITY; 3];
        let mut vhi = [f64::NEG_INFINITY; 3];
        for (x, y, i) in [x0, x1]
            .into_iter()
            .flat_map(|x| [y0, y1].into_iter().map(move |y| (x, y)))
            .flat_map(|(x, y)| [i1, i2].into_iter().map(move |i| (x, y, i as f64)))
        {
            let (c, r, k) = volume.world_to_voxel(frame.point(x, y, i));
            for (a, v) in [c, r, k].into_iter().enumerate() {
                vlo[a] = vlo[a].min(v);
                vhi[a] = vhi[a].max(v);
            }
        }
        let range = |a: usize, n: usize| {
            let first = (vlo[a].floor() - 1.0).max(0.0) as usize;
            let last = ((vhi[a].ceil() + 1.0).max(0.0) as usize).min(n - 1);
            first..=last
        };
        let (gap0, gap1) = (i1 as f64, i2 as f64);
        for k in range(2, map.slices) {
            for r in range(1, map.rows) {
                for c in range(0, map.cols) {
                    if map.get(c, r, k) == segment {
                        continue;
                    }
                    let p = volume.voxel_to_world((c as f64, r as f64, k as f64));
                    let (x, y, s) = frame.project(p);
                    if s <= gap0 || s >= gap1 {
                        continue;
                    }
                    let t = (s - gap0) / (gap1 - gap0);
                    let (x, y) = (x - crop.x0 as f64, y - crop.y0 as f64);
                    let centre = (c1.0 + (c2.0 - c1.0) * t, c1.1 + (c2.1 - c1.1) * t);
                    let a = sample(&d1, w, h, x - centre.0 + c1.0, y - centre.1 + c1.1);
                    let b = sample(&d2, w, h, x - centre.0 + c2.0, y - centre.1 + c2.1);
                    if (1.0 - t) * a + t * b > 0.0 {
                        by_slice.entry(k).or_default().push((c, r));
                    }
                }
            }
        }
    }
    Some(ObliqueInterpolation {
        gaps,
        images,
        voxels: by_slice.into_iter().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpr::{GridScale, MprOrientation, plane_grid};
    use crate::seg::choose_axis;
    use crate::volume::{MprPlane, reslice_labels_grid, write_plane_labels_grid};

    const X: Vec3 = Vec3 {
        x: 1.0,
        y: 0.0,
        z: 0.0,
    };

    /// A 64 × 64 × 40 axial volume of 1 × 1 × 2 mm voxels and its coronal grid turned by
    /// `degrees` about x.
    fn tilted(degrees: f64) -> (Volume, PlaneGrid) {
        let volume = Volume::geometry_only(
            [64, 64, 40],
            Vec3::new(-31.5, -31.5, 0.0),
            [X, Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)],
            [1.0, 1.0, 2.0],
        );
        let orientation = MprOrientation::IDENTITY.rotated_about(X, degrees.to_radians());
        let grid = plane_grid(&volume, &orientation, MprPlane::Coronal, GridScale::Full);
        assert!(!grid.is_lattice());
        (volume, grid)
    }

    /// Draws a disc of `radius` mm about the centre of image `i` of `grid`, as a stroke of
    /// the view does (`write_plane_labels_grid`).
    fn draw_disc(map: &mut Labelmap, volume: &Volume, grid: &PlaneGrid, i: usize, radius: f64) {
        let (w, h) = grid.size(volume);
        let (w, h) = (w as usize, h as usize);
        let spacing = match *grid {
            PlaneGrid::Oblique { spacing, .. } => spacing,
            PlaneGrid::Lattice { .. } => unreachable!(),
        };
        let labels: Vec<u8> = (0..w * h)
            .map(|p| {
                let dx = ((p % w) as f64 - (w as f64 - 1.0) / 2.0) * spacing;
                let dy = ((p / w) as f64 - (h as f64 - 1.0) / 2.0) * spacing;
                u8::from(dx * dx + dy * dy <= radius * radius)
            })
            .collect();
        write_plane_labels_grid(map, volume, grid, i, &labels);
    }

    fn shown(map: &Labelmap, volume: &Volume, grid: &PlaneGrid, i: usize) -> usize {
        reslice_labels_grid(map, volume, grid, i)
            .iter()
            .filter(|v| **v == 1)
            .count()
    }

    fn ctx(locked: &[bool; 256]) -> PaintContext<'_> {
        PaintContext {
            active: 1,
            locked,
            threshold: None,
            values: None,
        }
    }

    #[test]
    fn discs_drawn_on_a_tilted_plane_are_interpolated_across_its_images() {
        let (volume, grid) = tilted(40.0);
        let middle = grid.count(&volume) / 2;
        let (i1, i2) = (middle - 6, middle + 6);
        let mut map = Labelmap::new(64, 64, 40);
        draw_disc(&mut map, &volume, &grid, i1, 6.0);
        draw_disc(&mut map, &volume, &grid, i2, 10.0);
        // Each disc crosses the slices, rows and columns the other crosses: the stack's
        // grid has no empty plane between them.
        assert_eq!(choose_axis(&map, 1, None), None);
        let plan = plan_oblique_interpolation(&map, &volume, &grid, 1).expect("a gap");
        assert_eq!(plan.gaps.len(), 1);
        let (k1, k2) = plan.gaps[0];
        assert!(
            k1.abs_diff(i1) <= 1 && k2.abs_diff(i2) <= 1,
            "{:?}",
            plan.gaps
        );
        assert!(plan.images > 0 && plan.images < 11, "{}", plan.images);
        let before = map.clone();
        let locked = [false; 256];
        let changed = plan.apply(&mut map, &ctx(&locked));
        assert!(changed > 0);
        // Only the slices said, only voxels between the two images.
        let said = plan.slices();
        let frame = Frame::of(&grid).unwrap();
        for k in 0..40 {
            for r in 0..64 {
                for c in 0..64 {
                    if map.get(c, r, k) != before.get(c, r, k) {
                        assert!(said.contains(&k));
                        let p = volume.voxel_to_world((c as f64, r as f64, k as f64));
                        let s = frame.project(p).2;
                        assert!(s > k1 as f64 && s < k2 as f64);
                    }
                }
            }
        }
        // Every image between shows the segment, halfway about a disc of 8 mm.
        for i in i1..=i2 {
            assert!(shown(&map, &volume, &grid, i) > 0, "image {i}");
        }
        let expected = std::f64::consts::PI * 64.0;
        let half = shown(&map, &volume, &grid, middle) as f64;
        assert!((half - expected).abs() < 0.15 * expected, "{half}");
        assert!(shown(&map, &volume, &grid, i1 + 2) < shown(&map, &volume, &grid, i2 - 2));
        // Nothing left to interpolate.
        assert_eq!(plan_oblique_interpolation(&map, &volume, &grid, 1), None);
    }

    #[test]
    fn locked_segments_keep_their_voxels() {
        let (volume, grid) = tilted(30.0);
        let middle = grid.count(&volume) / 2;
        let mut map = Labelmap::new(64, 64, 40);
        draw_disc(&mut map, &volume, &grid, middle - 5, 8.0);
        draw_disc(&mut map, &volume, &grid, middle + 5, 8.0);
        let centre = volume
            .nearest_voxel(Frame::of(&grid).unwrap().point(
                (grid.size(&volume).0 as f64 - 1.0) / 2.0,
                (grid.size(&volume).1 as f64 - 1.0) / 2.0,
                middle as f64,
            ))
            .unwrap();
        map.set(centre[0], centre[1], centre[2], 2);
        let mut locked = [false; 256];
        locked[2] = true;
        let plan = plan_oblique_interpolation(&map, &volume, &grid, 1).unwrap();
        assert!(plan.apply(&mut map, &ctx(&locked)) > 0);
        assert_eq!(map.get(centre[0], centre[1], centre[2]), 2);
    }

    #[test]
    fn nothing_to_plan_without_two_separate_drawings() {
        let (volume, grid) = tilted(40.0);
        let middle = grid.count(&volume) / 2;
        let mut map = Labelmap::new(64, 64, 40);
        assert_eq!(plan_oblique_interpolation(&map, &volume, &grid, 1), None);
        draw_disc(&mut map, &volume, &grid, middle, 8.0);
        assert_eq!(plan_oblique_interpolation(&map, &volume, &grid, 1), None);
        // Another labelmap size, or a lattice grid: nothing.
        draw_disc(&mut map, &volume, &grid, middle + 8, 8.0);
        assert!(plan_oblique_interpolation(&map, &volume, &grid, 1).is_some());
        assert_eq!(
            plan_oblique_interpolation(&Labelmap::new(64, 64, 39), &volume, &grid, 1),
            None
        );
        let lattice = plane_grid(
            &volume,
            &MprOrientation::IDENTITY,
            MprPlane::Coronal,
            GridScale::Full,
        );
        assert_eq!(plan_oblique_interpolation(&map, &volume, &lattice, 1), None);
    }
}
