//! A segmentation of one series drawn on the images of another series of the same frame of
//! reference: a SEG made on a PET shown over the CT the PET is fused onto. Each pixel of the
//! target image takes the label of the voxel of the labelmap's grid nearest its centre (the
//! labelmap is never interpolated), 0 outside that grid.

use crate::geometry::ImagePlane;
use crate::seg::Labelmap;
use crate::vrt::mask::NativeGrid;

/// Labels of a `width × height` image lying on `target`, from `map`, a labelmap aligned on the
/// stack whose grid is `grid` (`vrt::mask::native_grid`): one per pixel, row-major. Empty
/// labels (all 0) when the labelmap does not match the grid. Pixel `(x, y)` lies at
/// `target.pixel_to_world(x, y)`; its voxel is found by stepping the affine map from the image
/// to the grid, so the cost is a few additions per pixel, and a row crossing no allocated
/// slice of the labelmap is skipped.
pub fn labels_on_plane(
    map: &Labelmap,
    grid: &NativeGrid,
    target: &ImagePlane,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut labels = vec![0u8; w * h];
    let [cols, rows, slices] = grid.dims;
    if (map.cols, map.rows, map.slices) != (cols, rows, slices)
        || cols == 0
        || rows == 0
        || slices == 0
        || map.allocated_slices() == 0
    {
        return labels;
    }
    // Continuous voxel indices of a world point: (p − origin) · axis / spacing.
    let index_of = |p: crate::geometry::Vec3| -> [f64; 3] {
        let d = p - grid.origin;
        [
            d.dot(grid.axes[0]) / grid.spacing[0],
            d.dot(grid.axes[1]) / grid.spacing[1],
            d.dot(grid.axes[2]) / grid.spacing[2],
        ]
    };
    let origin = index_of(target.pixel_to_world(0.0, 0.0));
    let along_x = {
        let p = index_of(target.pixel_to_world(1.0, 0.0));
        [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]]
    };
    let along_y = {
        let p = index_of(target.pixel_to_world(0.0, 1.0));
        [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]]
    };
    // The nearest voxel along one axis, or `None` beyond half a voxel past the outer centres
    // (as `Volume::nearest_voxel`: halves round up).
    let nearest = |x: f64, n: usize| -> Option<usize> {
        if !(-0.5..=n as f64 - 0.5).contains(&x) {
            return None;
        }
        Some(((x + 0.5).floor().max(0.0) as usize).min(n - 1))
    };
    for y in 0..h {
        let start = [
            origin[0] + along_y[0] * y as f64,
            origin[1] + along_y[1] * y as f64,
            origin[2] + along_y[2] * y as f64,
        ];
        // The slices the row crosses: nothing to read when none is allocated.
        let end = start[2] + along_x[2] * w.saturating_sub(1) as f64;
        let (lo, hi) = (start[2].min(end), start[2].max(end));
        let first = (lo + 0.5).floor().max(0.0) as usize;
        let last = ((hi + 0.5).floor().max(-1.0)) as isize;
        if last < 0 || first >= slices {
            continue;
        }
        let last = (last as usize).min(slices - 1);
        if !(first..=last).any(|k| map.is_allocated(k)) {
            continue;
        }
        let row = &mut labels[y * w..(y + 1) * w];
        for (x, label) in row.iter_mut().enumerate() {
            let x = x as f64;
            let v = [
                start[0] + along_x[0] * x,
                start[1] + along_x[1] * x,
                start[2] + along_x[2] * x,
            ];
            if let (Some(c), Some(r), Some(k)) = (
                nearest(v[0], cols),
                nearest(v[1], rows),
                nearest(v[2], slices),
            ) && map.is_allocated(k)
            {
                *label = map.get(c, r, k);
            }
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Vec3;

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    /// A PET-like grid: 10 × 10 × 5 voxels of 4 × 4 × 3 mm, voxel 0 at (0, 0, 0).
    fn pet_grid() -> NativeGrid {
        NativeGrid {
            dims: [10, 10, 5],
            origin: v(0.0, 0.0, 0.0),
            axes: [v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)],
            spacing: [4.0, 4.0, 3.0],
        }
    }

    /// An axial CT-like image of 1 mm pixels at height `z`, its first pixel at (−2, −2, z).
    fn ct_plane(z: f64) -> ImagePlane {
        ImagePlane {
            position: v(-2.0, -2.0, z),
            row_cosines: v(1.0, 0.0, 0.0),
            col_cosines: v(0.0, 1.0, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        }
    }

    #[test]
    fn each_pixel_takes_its_nearest_voxel() {
        let mut map = Labelmap::new(10, 10, 5);
        // Voxel (2, 3) of slice 1 (z = 3): x ∈ [6, 10), y ∈ [10, 14), halves rounding up.
        map.set(2, 3, 1, 7);
        let labels = labels_on_plane(&map, &pet_grid(), &ct_plane(3.0), 48, 48);
        let at = |x: f64, y: f64| labels[(y + 2.0) as usize * 48 + (x + 2.0) as usize];
        assert_eq!(at(6.0, 10.0), 7);
        assert_eq!(at(9.0, 13.0), 7);
        assert_eq!(at(5.0, 10.0), 0);
        assert_eq!(at(10.0, 10.0), 0);
        assert_eq!(at(6.0, 14.0), 0);
        assert_eq!(labels.iter().filter(|&&l| l == 7).count(), 16);
        // Half a slice away it is the next slice's (none); within it, the same.
        assert_eq!(
            labels_on_plane(&map, &pet_grid(), &ct_plane(4.4), 48, 48)
                .iter()
                .filter(|&&l| l == 7)
                .count(),
            16
        );
        assert!(
            labels_on_plane(&map, &pet_grid(), &ct_plane(4.6), 48, 48)
                .iter()
                .all(|&l| l == 0)
        );
    }

    #[test]
    fn outside_the_grid_or_a_wrong_map_gives_nothing() {
        let mut map = Labelmap::new(10, 10, 5);
        map.set(0, 0, 0, 1);
        // Below the first slice by more than half a voxel.
        assert!(
            labels_on_plane(&map, &pet_grid(), &ct_plane(-2.0), 8, 8)
                .iter()
                .all(|&l| l == 0)
        );
        // Within half a voxel of the first centre: the corner voxel.
        let labels = labels_on_plane(&map, &pet_grid(), &ct_plane(-1.4), 8, 8);
        assert_eq!(labels[0], 1, "(−2, −2) is exactly half a voxel out");
        assert_eq!(labels[2 * 8 + 2], 1);
        let wrong = Labelmap::new(9, 10, 5);
        assert!(
            labels_on_plane(&wrong, &pet_grid(), &ct_plane(0.0), 8, 8)
                .iter()
                .all(|&l| l == 0)
        );
        assert_eq!(
            labels_on_plane(&map, &pet_grid(), &ct_plane(0.0), 8, 8).len(),
            64
        );
    }

    #[test]
    fn a_coronal_image_crosses_the_slices() {
        let mut map = Labelmap::new(10, 10, 5);
        for k in 0..5 {
            map.set(5, 5, k, k as u8 + 1);
        }
        // Coronal plane y = 20 (row 5 of the grid), rows going down in z: pixel (x, row) is at
        // (x − 2, 20, 12 − row).
        let coronal = ImagePlane {
            position: v(-2.0, 20.0, 12.0),
            row_cosines: v(1.0, 0.0, 0.0),
            col_cosines: v(0.0, 0.0, -1.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        let labels = labels_on_plane(&map, &pet_grid(), &coronal, 48, 16);
        // x = 20 is column 22; z = 12 is slice 4, z = 0 slice 0.
        assert_eq!(labels[22], 5);
        assert_eq!(labels[12 * 48 + 22], 1);
        assert_eq!(labels[6 * 48 + 22], 3);
    }
}
