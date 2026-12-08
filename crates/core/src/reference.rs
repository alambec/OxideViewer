//! Reference lines: where the image shown in one viewport cuts the image
//! shown in another one.

use crate::annotation::{image_to_world, world_to_image};
use crate::geometry::{ImagePlane, Vec3};
use crate::stack::ImageStack;

/// Planes closer to parallel than this (|cos| of the angle between normals)
/// do not intersect usefully, and synchronise their slices.
pub const PARALLEL_COS: f64 = 0.999;

/// Whether two normals are parallel within [`PARALLEL_COS`] (either sense).
pub fn are_parallel(a: Vec3, b: Vec3) -> bool {
    a.normalized().dot(b.normalized()).abs() > PARALLEL_COS
}

/// An image in patient space: its plane and its size in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageRect {
    pub plane: ImagePlane,
    pub cols: usize,
    pub rows: usize,
}

impl ImageRect {
    /// Patient-space corners, in order around the image.
    fn corners(&self) -> [Vec3; 4] {
        let (w, h) = (self.cols as f64, self.rows as f64);
        [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|p| image_to_world(Some(&self.plane), p))
    }
}

/// Segment where `source` cuts `target`, clipped to both images, as two
/// patient-space points on the target plane. `None` when the planes are
/// (nearly) parallel or the images do not overlap.
pub fn reference_line(source: &ImageRect, target: &ImageRect) -> Option<(Vec3, Vec3)> {
    let normal = target.plane.normal();
    if source.plane.normal().dot(normal).abs() > PARALLEL_COS {
        return None;
    }
    // Where the edges of the source image cross the target plane.
    let corners = source.corners();
    let distance = |p: Vec3| (p - target.plane.position).dot(normal);
    let mut crossings: Vec<Vec3> = Vec::with_capacity(2);
    for i in 0..4 {
        let (a, b) = (corners[i], corners[(i + 1) % 4]);
        let (da, db) = (distance(a), distance(b));
        if da == 0.0 {
            crossings.push(a);
        } else if da * db < 0.0 {
            crossings.push(a + (b - a).scale(da / (da - db)));
        }
    }
    let (first, last) = (*crossings.first()?, *crossings.last()?);
    if (first - last).norm() < 1e-9 {
        return None;
    }
    // Clip to the target image (continuous pixel coordinates).
    let p0 = world_to_image(Some(&target.plane), first);
    let p1 = world_to_image(Some(&target.plane), last);
    let (t0, t1) = clip(p0, p1, (0.0, 0.0), (target.cols as f64, target.rows as f64))?;
    let at = |t: f64| {
        image_to_world(
            Some(&target.plane),
            (p0.0 + (p1.0 - p0.0) * t, p0.1 + (p1.1 - p0.1) * t),
        )
    };
    Some((at(t0), at(t1)))
}

/// The two lines bounding a `thickness` mm slab of `source` on `target` (BF-04): where the
/// source image moved by `−thickness / 2` and `+thickness / 2` along its normal cuts the
/// target, as `reference_line` (each `None` when it misses the target); both `None` for a
/// thickness that is not finite and positive.
pub fn reference_slab_lines(
    source: &ImageRect,
    thickness: f64,
    target: &ImageRect,
) -> [Option<(Vec3, Vec3)>; 2] {
    if !(thickness.is_finite() && thickness > 0.0) {
        return [None, None];
    }
    let normal = source.plane.normal();
    [-0.5, 0.5].map(|side| {
        let moved = ImageRect {
            plane: ImagePlane {
                position: source.plane.position + normal.scale(side * thickness),
                ..source.plane
            },
            ..*source
        };
        reference_line(&moved, target)
    })
}

/// Index of the image of `stack` passing closest to `point`, if its images
/// are parallel to `normal` (slice synchronisation between series of one
/// frame of reference).
pub fn nearest_parallel_slice(stack: &ImageStack, normal: Vec3, point: Vec3) -> Option<usize> {
    (0..stack.len())
        .filter_map(|i| {
            let plane = stack.plane(i)?;
            (plane.normal().dot(normal).abs() > PARALLEL_COS)
                .then(|| (i, (point - plane.position).dot(plane.normal()).abs()))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Liang–Barsky: parameter range of segment `p0 → p1` inside the box
/// `min..max`, if any.
fn clip(p0: (f64, f64), p1: (f64, f64), min: (f64, f64), max: (f64, f64)) -> Option<(f64, f64)> {
    let d = (p1.0 - p0.0, p1.1 - p0.1);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [
        (-d.0, p0.0 - min.0),
        (d.0, max.0 - p0.0),
        (-d.1, p0.1 - min.1),
        (d.1, max.1 - p0.1),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    (t0 < t1).then_some((t0, t1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).norm() < 1e-6
    }

    /// 256 × 256 axial image at height `z`, 1 mm pixels, centred on the z axis.
    fn axial(z: f64) -> ImageRect {
        ImageRect {
            plane: ImagePlane {
                position: Vec3::new(-127.5, -127.5, z),
                row_cosines: Vec3::new(1.0, 0.0, 0.0),
                col_cosines: Vec3::new(0.0, 1.0, 0.0),
                row_spacing: 1.0,
                col_spacing: 1.0,
                slice_thickness: None,
            },
            cols: 256,
            rows: 256,
        }
    }

    /// Sagittal image at `x`: 256 columns going posterior (1 mm), 64 rows
    /// going down from z = 127 (2 mm).
    fn sagittal(x: f64) -> ImageRect {
        ImageRect {
            plane: ImagePlane {
                position: Vec3::new(x, -127.5, 127.0),
                row_cosines: Vec3::new(0.0, 1.0, 0.0),
                col_cosines: Vec3::new(0.0, 0.0, -1.0),
                row_spacing: 2.0,
                col_spacing: 1.0,
                slice_thickness: None,
            },
            cols: 256,
            rows: 64,
        }
    }

    fn sorted_by_y(line: (Vec3, Vec3)) -> (Vec3, Vec3) {
        if line.0.y <= line.1.y {
            line
        } else {
            (line.1, line.0)
        }
    }

    #[test]
    fn sagittal_image_cuts_axial_image_along_the_antero_posterior_axis() {
        let (a, b) = sorted_by_y(reference_line(&sagittal(20.0), &axial(64.0)).unwrap());
        assert!(close(a, Vec3::new(20.0, -128.0, 64.0)), "{a:?}");
        assert!(close(b, Vec3::new(20.0, 128.0, 64.0)), "{b:?}");
    }

    #[test]
    fn axial_image_cuts_sagittal_image_horizontally() {
        let (a, b) = sorted_by_y(reference_line(&axial(64.0), &sagittal(20.0)).unwrap());
        assert!(close(a, Vec3::new(20.0, -128.0, 64.0)), "{a:?}");
        assert!(close(b, Vec3::new(20.0, 128.0, 64.0)), "{b:?}");
        // On the sagittal image: row 32 (z = 64 is 63 mm below the top + half a 2 mm pixel).
        let (_, row) = world_to_image(Some(&sagittal(20.0).plane), a);
        assert!((row - 32.0).abs() < 1e-9, "{row}");
    }

    #[test]
    fn line_is_clipped_to_the_smaller_image() {
        // A 20 mm wide sagittal image only covers part of the axial one.
        let mut narrow = sagittal(0.0);
        narrow.cols = 20;
        let (a, b) = sorted_by_y(reference_line(&narrow, &axial(64.0)).unwrap());
        assert!(close(a, Vec3::new(0.0, -128.0, 64.0)));
        assert!(close(b, Vec3::new(0.0, -108.0, 64.0)));
    }

    #[test]
    fn parallel_or_disjoint_images_have_no_line() {
        assert_eq!(reference_line(&axial(10.0), &axial(64.0)), None);
        // The sagittal image spans z ∈ [0, 128]: an axial image above it is not cut.
        assert_eq!(reference_line(&axial(200.0), &sagittal(0.0)), None);
        assert_eq!(reference_line(&sagittal(200.0), &axial(64.0)), None);
    }

    #[test]
    fn clip_keeps_the_part_inside_the_box() {
        assert_eq!(
            clip((-1.0, 1.0), (3.0, 1.0), (0.0, 0.0), (2.0, 2.0)),
            Some((0.25, 0.75))
        );
        assert_eq!(clip((-1.0, 3.0), (3.0, 3.0), (0.0, 0.0), (2.0, 2.0)), None);
    }

    #[test]
    fn nearest_parallel_slice_matches_positions() {
        use crate::json::DicomJson;
        use crate::study::InstanceMeta;
        let meta = |k: usize, z: f64, iop: [f64; 6]| {
            InstanceMeta::from_json(
                &DicomJson::from_value(serde_json::json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                    "00280010": {"vr": "US", "Value": [4]},
                    "00280011": {"vr": "US", "Value": [4]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [0.0, 0.0, z]},
                    "00200037": {"vr": "DS", "Value": iop},
                    "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                }))
                .unwrap(),
            )
            .unwrap()
        };
        let axial = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let stack =
            ImageStack::from_series((0..5).map(|k| meta(k, 3.0 * k as f64, axial)).collect());
        let z = Vec3::new(0.0, 0.0, 1.0);
        let at = |h: f64| nearest_parallel_slice(&stack, z, Vec3::new(10.0, 5.0, h));
        assert_eq!(
            at(6.9).map(|i| stack.meta(i).plane.unwrap().position.z),
            Some(6.0)
        );
        assert_eq!(
            at(100.0).map(|i| stack.meta(i).plane.unwrap().position.z),
            Some(12.0)
        );
        // Images perpendicular to the normal do not synchronise.
        assert_eq!(
            nearest_parallel_slice(&stack, Vec3::new(1.0, 0.0, 0.0), Vec3::default()),
            None
        );
    }
}
