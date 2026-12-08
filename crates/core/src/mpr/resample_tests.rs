//! Resampling on MPR grids (BF-04, tasks 2 and 3): images, labels, synthetic stacks, slabs.

use std::f64::consts::FRAC_PI_2;
use std::sync::OnceLock;

use super::*;
use crate::json::DicomJson;
use crate::seg::{History, Labelmap};
use crate::study::InstanceMeta;
use crate::volume::{
    reslice_labels, reslice_labels_grid, reslice_stack, reslice_stack_grid, write_plane_labels,
    write_plane_labels_grid,
};

const X: Vec3 = Vec3::new(1.0, 0.0, 0.0);
const Y: Vec3 = Vec3::new(0.0, 1.0, 0.0);
const Z: Vec3 = Vec3::new(0.0, 0.0, 1.0);

/// The seed phantom (`oxideviewer_seed::hu_at` with `PhantomSpec::default`): the last sphere
/// holding `p` (radius included), else water within 110 mm of the z axis, else air.
pub(super) fn hu_at(p: Vec3) -> f32 {
    let spheres = [
        (Vec3::new(0.0, 0.0, 64.0), 30.0, 300.0),
        (Vec3::new(-50.0, 30.0, 40.0), 20.0, -500.0),
        (Vec3::new(50.0, -30.0, 90.0), 15.0, 1000.0),
    ];
    for &(c, r, hu) in spheres.iter().rev() {
        let d = p - c;
        if d.dot(d) <= r * r {
            return hu;
        }
    }
    if p.x * p.x + p.y * p.y <= 110.0 * 110.0 {
        0.0
    } else {
        -1000.0
    }
}

/// The seed's default CT: 256 × 256 × 64 voxels of 1 × 1 × 2 mm, voxel (c, r, k) at
/// (−128 + c, −128 + r, 2k), built once.
pub(super) fn phantom_ct() -> &'static Volume {
    static CT: OnceLock<Volume> = OnceLock::new();
    CT.get_or_init(|| {
        Volume::from_fn(
            [256, 256, 64],
            Vec3::new(-128.0, -128.0, 0.0),
            [X, Y, Z],
            [1.0, 1.0, 2.0],
            hu_at,
        )
    })
}

/// A unique value per voxel position (exact in `f32`).
fn code(p: Vec3) -> f32 {
    ((p.x * 4.0).round() * 1e4 + (p.y * 4.0).round() * 1e2 + (p.z * 4.0).round()) as f32
}

/// Small volumes of every kind of acquisition: axial, axial listed downwards, sagittal,
/// oblique and anisotropic; voxel values from `value`.
fn small_volumes(value: impl Fn(Vec3) -> f32 + Copy) -> Vec<Volume> {
    let r = {
        let axis = Vec3::new(1.0, 2.0, 3.0).normalized();
        let o = MprOrientation::IDENTITY.rotated_about(axis, 0.4);
        [o.apply(X), o.apply(Y), o.apply(Z)]
    };
    vec![
        Volume::from_fn(
            [24, 20, 12],
            Vec3::new(-12.0, -10.0, 0.0),
            [X, Y, Z],
            [1.0, 1.0, 2.0],
            value,
        ),
        Volume::from_fn(
            [24, 20, 12],
            Vec3::new(-12.0, -10.0, 22.0),
            [X, Y, -Z],
            [1.0, 1.0, 2.0],
            value,
        ),
        Volume::from_fn(
            [18, 14, 16],
            Vec3::new(-8.0, -6.0, 9.0),
            [Y, -Z, X],
            [0.8, 1.2, 1.0],
            value,
        ),
        Volume::from_fn(
            [16, 14, 10],
            Vec3::new(5.0, -7.0, 11.0),
            r,
            [0.8, 0.9, 1.5],
            value,
        ),
    ]
}

fn template() -> InstanceMeta {
    InstanceMeta::from_json(
        &DicomJson::from_value(serde_json::json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3.7"]},
            "00280010": {"vr": "US", "Value": [20]},
            "00280011": {"vr": "US", "Value": [24]},
            "00280100": {"vr": "US", "Value": [16]},
            "00200032": {"vr": "DS", "Value": [-12.0, -10.0, 0.0]},
            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
            "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
        }))
        .unwrap(),
    )
    .unwrap()
}

/// The image of `grid` rebuilt in two row chunks by `reslice_grid_rows`.
fn by_rows(volume: &Volume, grid: &PlaneGrid, index: usize) -> Vec<f32> {
    let (w, h) = grid.size(volume);
    let split = h / 3;
    let mut out = vec![f32::NAN; (w * h) as usize];
    let (top, bottom) = out.split_at_mut((w * split) as usize);
    assert!(volume.reslice_grid_rows(grid, index, 0..split, top));
    assert!(volume.reslice_grid_rows(grid, index, split..h, bottom));
    out
}

#[test]
fn lattice_grid_reslice_is_byte_identical() {
    for volume in small_volumes(code) {
        let t = template();
        for plane in MprPlane::ALL {
            let grid = plane_grid(&volume, &MprOrientation::IDENTITY, plane, GridScale::Full);
            let count = grid.count(&volume);
            for i in [0, count / 2, count - 1] {
                let expected = volume.reslice(plane, i);
                assert_eq!(volume.reslice_grid(&grid, i), expected, "{plane:?} {i}");
                assert_eq!(by_rows(&volume, &grid, i), expected.0);
            }
            for generation in [0, 7] {
                assert_eq!(
                    reslice_stack_grid(&volume, &grid, &t, generation),
                    reslice_stack(&volume, plane, &t)
                );
            }
        }
        // A quarter turn in the axial view: planes on other (and reversed) volume axes, each
        // pixel the voxel at its centre.
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, FRAC_PI_2);
        let mut reversed = false;
        for plane in MprPlane::ALL {
            let grid = plane_grid(&volume, &turned, plane, GridScale::Full);
            let PlaneGrid::Lattice { axes, .. } = grid else {
                panic!("{plane:?} left the lattice");
            };
            reversed |= axes.flip_fixed;
            let count = grid.count(&volume);
            let stack = reslice_stack_grid(&volume, &grid, &t, 3);
            assert_eq!(stack.len(), count);
            for i in [0, count / 2, count - 1] {
                let (values, w, h) = volume.reslice_grid(&grid, i);
                assert_eq!(by_rows(&volume, &grid, i), values);
                let g = plane_geometry(&volume, &grid, i, None);
                assert_eq!(stack.meta(i).plane, Some(g));
                // A plane that keeps the identity's grid keeps its images' names.
                let identity =
                    grid == plane_grid(&volume, &MprOrientation::IDENTITY, plane, GridScale::Full);
                let name = if identity {
                    String::new()
                } else {
                    "g3.".into()
                };
                assert_eq!(
                    stack.meta(i).sop_instance_uid,
                    format!("3.7.mpr.{plane:?}.{name}{i}")
                );
                let pixel = stack.meta(i).pixel.as_ref().unwrap();
                assert_eq!((u32::from(pixel.columns), u32::from(pixel.rows)), (w, h));
                for (x, y) in [
                    (0, 0),
                    (w - 1, 0),
                    (w / 2, h / 3),
                    (0, h - 1),
                    (w - 1, h - 1),
                ] {
                    let p = g.pixel_to_world(f64::from(x), f64::from(y));
                    assert_eq!(
                        values[(y * w + x) as usize],
                        volume.sample_nearest(p).unwrap().1,
                        "{plane:?} {i} ({x}, {y})"
                    );
                }
            }
        }
        assert!(reversed, "no plane follows a volume axis backwards");
        // Past the last image: the background, never a panic.
        let grid = plane_grid(
            &volume,
            &MprOrientation::IDENTITY,
            MprPlane::Axial,
            GridScale::Full,
        );
        let (values, _, _) = volume.reslice_grid(&grid, grid.count(&volume));
        assert!(values.iter().all(|&v| v == volume.minimum()));
    }
}

#[test]
fn oblique_reslice_reproduces_a_linear_field() {
    let f = |p: Vec3| (2.0 * p.x - 3.0 * p.y + 0.5 * p.z + 7.0) as f32;
    for volume in small_volumes(f) {
        let o = MprOrientation::IDENTITY
            .rotated(&volume, MprPlane::Axial, 30f64.to_radians())
            .rotated(&volume, MprPlane::Coronal, 15f64.to_radians());
        for plane in MprPlane::ALL {
            let grid = plane_grid(&volume, &o, plane, GridScale::Full);
            assert!(!grid.is_lattice(), "{plane:?}");
            let count = grid.count(&volume);
            let mut inside = 0;
            for i in [count / 3, count / 2] {
                let (values, w, h) = volume.reslice_grid(&grid, i);
                assert_eq!(by_rows(&volume, &grid, i), values);
                let g = plane_geometry(&volume, &grid, i, None);
                for y in 0..h {
                    for x in 0..w {
                        let p = g.pixel_to_world(f64::from(x), f64::from(y));
                        let (c, r, k) = volume.world_to_voxel(p);
                        let within = |v: f64, n: usize| v >= 0.0 && v <= n as f64 - 1.0;
                        let v = values[(y * w + x) as usize];
                        if within(c, volume.cols)
                            && within(r, volume.rows)
                            && within(k, volume.slices)
                        {
                            inside += 1;
                            assert!(
                                (v - f(p)).abs() < 1e-4,
                                "{plane:?} ({x}, {y}): {v} vs {}",
                                f(p)
                            );
                            let oracle = volume.sample_linear(p).unwrap();
                            assert!((v - oracle).abs() < 1e-4, "{v} vs {oracle}");
                        }
                    }
                }
            }
            assert!(inside > 50, "{plane:?}: {inside} inner pixels");
        }
    }
}

/// Image pixel of `grid` image `index` nearest the patient point `p` (projected on the image).
fn pixel_at(volume: &Volume, grid: &PlaneGrid, index: usize, p: Vec3) -> (u32, u32) {
    let g = plane_geometry(volume, grid, index, None);
    let d = p - g.position;
    (
        (d.dot(g.row_cosines) / g.col_spacing).round() as u32,
        (d.dot(g.col_cosines) / g.row_spacing).round() as u32,
    )
}

#[test]
fn oblique_reslice_of_a_sphere_is_a_disc() {
    let volume = phantom_ct();
    let centre = Vec3::new(0.0, 0.0, 64.0);
    let o = MprOrientation::IDENTITY.rotated(volume, MprPlane::Axial, 30f64.to_radians());
    let grid = plane_grid(volume, &o, MprPlane::Coronal, GridScale::Full);
    assert!(!grid.is_lattice());
    let index = index_of(volume, &grid, centre).unwrap();
    let (values, w, _) = volume.reslice_grid(&grid, index);
    let g = plane_geometry(volume, &grid, index, None);
    // The coronal plane turned by 30° about z, through A's centre (within half a step).
    assert!(
        g.normal()
            .dot(Vec3::new(-0.5, 3f64.sqrt() / 2.0, 0.0))
            .abs()
            > 1.0 - 1e-9
    );
    assert!((centre - g.position).dot(g.normal()).abs() <= 0.5 + 1e-9);
    let at = |p: Vec3| {
        let (x, y) = pixel_at(volume, &grid, index, p);
        values[(y * w + x) as usize]
    };
    for axis in [g.row_cosines, g.col_cosines] {
        for sign in [1.0, -1.0] {
            assert_eq!(at(centre + axis.scale(25.0 * sign)), 300.0);
            assert_eq!(at(centre + axis.scale(35.0 * sign)), 0.0);
        }
    }
}

#[test]
fn outside_samples_take_the_volume_minimum() {
    let volume = phantom_ct();
    assert_eq!(volume.minimum(), -1000.0);
    let o = MprOrientation::IDENTITY.rotated(volume, MprPlane::Axial, 30f64.to_radians());
    let grid = plane_grid(volume, &o, MprPlane::Coronal, GridScale::Full);
    let index = grid.count(volume) / 2;
    let (values, w, h) = volume.reslice_grid(&grid, index);
    let g = plane_geometry(volume, &grid, index, None);
    let mut outside = 0;
    for (i, &v) in values.iter().enumerate() {
        let p = g.pixel_to_world((i as u32 % w).into(), (i as u32 / w).into());
        if !volume.contains(p) {
            outside += 1;
            assert_eq!(v, -1000.0);
        }
    }
    // The corners of the grid lie beyond the volume.
    assert!(outside > 1000, "{outside}");
    assert_eq!(values[0], volume.minimum());
    assert_eq!(values[(w * h - 1) as usize], volume.minimum());
    // Past the last image, or beyond the volume along the normal: all background.
    for i in [grid.count(volume), grid.count(volume) + 100] {
        let (values, _, _) = volume.reslice_grid(&grid, i);
        assert!(values.iter().all(|&v| v == -1000.0));
    }
    // A volume without air: its own smallest value; rows that do not fit are refused.
    let warm = Volume::from_fn([8, 8, 4], Vec3::default(), [X, Y, Z], [1.0; 3], |p| {
        (p.x + 5.0) as f32
    });
    assert_eq!(warm.minimum(), 5.0);
    let grid = plane_grid(&warm, &o, MprPlane::Coronal, GridScale::Full);
    let (values, _, _) = warm.reslice_grid(&grid, 0);
    assert_eq!(values[0], 5.0);
    let (w, h) = grid.size(&warm);
    assert!(!warm.reslice_grid_rows(&grid, 0, 0..h + 1, &mut vec![0.0; (w * (h + 1)) as usize]));
    assert!(!warm.reslice_grid_rows(&grid, 0, 0..1, &mut vec![0.0; w as usize + 1]));
}

/// Pixels of a disc of radius `r` pixels about `(cx, cy)`.
fn disc(w: u32, h: u32, (cx, cy): (f64, f64), r: f64) -> Vec<usize> {
    (0..w * h)
        .filter(|&i| {
            let (x, y) = (f64::from(i % w) - cx, f64::from(i / w) - cy);
            x * x + y * y <= r * r
        })
        .map(|i| i as usize)
        .collect()
}

#[test]
fn oblique_labels_round_trip() {
    for volume in small_volumes(|_| 0.0) {
        let o = MprOrientation::IDENTITY
            .rotated(&volume, MprPlane::Axial, 30f64.to_radians())
            .rotated(&volume, MprPlane::Coronal, 20f64.to_radians());
        for plane in MprPlane::ALL {
            let grid = plane_grid(&volume, &o, plane, GridScale::Full);
            assert!(!grid.is_lattice());
            let mut map = Labelmap::new(volume.cols, volume.rows, volume.slices);
            map.set(1, 1, 1, 9);
            let before = map.clone();
            let index = grid.count(&volume) / 2;
            let (w, h) = grid.size(&volume);
            let mut labels = reslice_labels_grid(&map, &volume, &grid, index);
            assert_eq!(labels.len(), (w * h) as usize);
            let painted = disc(w, h, (f64::from(w) / 2.0, f64::from(h) / 2.0), 3.5);
            for &i in &painted {
                labels[i] = 3;
            }
            let changes = write_plane_labels_grid(&mut map, &volume, &grid, index, &labels);
            assert!(!changes.is_empty());
            let mut voxels: Vec<_> = changes.iter().map(|c| (c.col, c.row, c.slice)).collect();
            voxels.sort_unstable();
            voxels.dedup();
            assert_eq!(
                voxels.len(),
                changes.len(),
                "{plane:?}: a voxel changed twice"
            );
            assert!(changes.iter().all(|c| c.before == 0 && c.after == 3));
            // Every painted pixel reads back as painted: no hole in the plane.
            let read = reslice_labels_grid(&map, &volume, &grid, index);
            assert!(painted.iter().all(|&i| read[i] == 3), "{plane:?}");
            // Writing what was read back changes nothing.
            assert!(write_plane_labels_grid(&mut map, &volume, &grid, index, &read).is_empty());
            // Undone, the labelmap is as it was.
            let mut history = History::default();
            history.record_voxels(&changes);
            history.undo(&mut map);
            assert_eq!(map, before, "{plane:?}");
            history.redo(&mut map);
            assert_eq!(reslice_labels_grid(&map, &volume, &grid, index), read);
            // One painted pixel changes its voxel alone, whatever its neighbours say.
            let mut map = before.clone();
            let mut one = reslice_labels_grid(&map, &volume, &grid, index);
            let centre = painted[painted.len() / 2];
            one[centre] = 5;
            let changes = write_plane_labels_grid(&mut map, &volume, &grid, index, &one);
            assert_eq!(changes.len(), 1);
            assert_eq!(reslice_labels_grid(&map, &volume, &grid, index)[centre], 5);
        }
        // Lattice grids keep the identity's labels exactly.
        let mut map = Labelmap::new(volume.cols, volume.rows, volume.slices);
        for plane in MprPlane::ALL {
            let grid = plane_grid(&volume, &MprOrientation::IDENTITY, plane, GridScale::Full);
            let mut labels = reslice_labels(&map, &volume, plane, 1);
            assert_eq!(reslice_labels_grid(&map, &volume, &grid, 1), labels);
            labels[3] = 4;
            let mut copy = map.clone();
            assert_eq!(
                write_plane_labels_grid(&mut map, &volume, &grid, 1, &labels),
                write_plane_labels(&mut copy, &volume, plane, 1, &labels)
            );
            assert_eq!(map, copy);
        }
    }
}

#[test]
fn oblique_labels_outside_are_zero_and_never_written() {
    let volume = &small_volumes(|_| 0.0)[0];
    let o = MprOrientation::IDENTITY.rotated(volume, MprPlane::Axial, 30f64.to_radians());
    let grid = plane_grid(volume, &o, MprPlane::Coronal, GridScale::Full);
    let mut map = Labelmap::new(volume.cols, volume.rows, volume.slices);
    for k in 0..volume.slices {
        for r in 0..volume.rows {
            for c in 0..volume.cols {
                map.set(c, r, k, 1);
            }
        }
    }
    let index = grid.count(volume) / 2;
    let g = plane_geometry(volume, &grid, index, None);
    let (w, _) = grid.size(volume);
    let labels = reslice_labels_grid(&map, volume, &grid, index);
    let outside: Vec<bool> = (0..labels.len())
        .map(|i| {
            let p = g.pixel_to_world(f64::from(i as u32 % w), f64::from(i as u32 / w));
            volume.nearest_voxel(p).is_none()
        })
        .collect();
    assert!(outside.iter().any(|&o| o) && outside.iter().any(|&o| !o));
    for (&l, &out) in labels.iter().zip(&outside) {
        assert_eq!(l, if out { 0 } else { 1 });
    }
    // Painting every pixel writes only voxels under the plane.
    let changes = write_plane_labels_grid(&mut map, volume, &grid, index, &vec![7; labels.len()]);
    let inside = outside.iter().filter(|&&o| !o).count();
    assert!(!changes.is_empty() && changes.len() <= inside);
    let after = reslice_labels_grid(&map, volume, &grid, index);
    for (&l, &out) in after.iter().zip(&outside) {
        assert_eq!(l, if out { 0 } else { 7 });
    }
    // Wrong sizes, a labelmap of another volume, an image past the last: nothing.
    assert!(write_plane_labels_grid(&mut map, volume, &grid, index, &[7; 3]).is_empty());
    let count = grid.count(volume);
    assert!(
        write_plane_labels_grid(&mut map, volume, &grid, count, &vec![2; labels.len()]).is_empty()
    );
    assert!(
        reslice_labels_grid(&map, volume, &grid, count)
            .iter()
            .all(|&l| l == 0)
    );
    let mut other = Labelmap::new(3, 3, 3);
    assert!(write_plane_labels_grid(&mut other, volume, &grid, index, &labels).is_empty());
    assert!(
        reslice_labels_grid(&other, volume, &grid, index)
            .iter()
            .all(|&l| l == 0)
    );
}

fn slab(mode: SlabMode, thickness: f64) -> Slab {
    Slab::new(mode, thickness).unwrap()
}

#[test]
fn slab_offsets_are_inclusive() {
    let o = slab_offsets(20.0, 2.0);
    assert_eq!(o.len(), 11);
    assert_eq!((o[0], o[5], o[10]), (-10.0, 0.0, 10.0));
    // Bounds included, within 1e-3 mm.
    assert_eq!(slab_offsets(19.999, 2.0).len(), 11);
    assert_eq!(slab_offsets(19.99, 2.0).len(), 9);
    // No thicker than the step: the central plane alone.
    assert_eq!(slab_offsets(1.0, 2.0), [0.0]);
    assert_eq!(slab_offsets(2.0, 2.0), [0.0]);
    for (t, s) in [
        (f64::NAN, 1.0),
        (10.0, 0.0),
        (10.0, f64::INFINITY),
        (-5.0, 1.0),
    ] {
        assert_eq!(slab_offsets(t, s), [0.0]);
    }
    // At most 2 × 512 + 1 samples, the bounds kept; at most 100 mm.
    let fine = slab_offsets(100.0, 0.01);
    assert_eq!(fine.len(), 2 * MAX_SLAB_HALF_SAMPLES + 1);
    assert!((fine[fine.len() - 1] - 50.0).abs() < 1e-9);
    assert_eq!(slab_offsets(500.0, 10.0).len(), 11);
}

/// A stack of 4 × 3 images of 1 mm at `positions`, each with orientation `iop` (or the
/// default axial one).
fn positioned_stack(positions: &[[f64; 3]], iop: &[Option<[f64; 6]>]) -> ImageStack {
    let instances = positions
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let o = iop
                .get(k)
                .copied()
                .flatten()
                .unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
            InstanceMeta::from_json(
                &DicomJson::from_value(serde_json::json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                    "00280010": {"vr": "US", "Value": [3]},
                    "00280011": {"vr": "US", "Value": [4]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": p},
                    "00200037": {"vr": "DS", "Value": o},
                    "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                }))
                .unwrap(),
            )
            .unwrap()
        })
        .collect();
    ImageStack::from_series(instances)
}

#[test]
fn stack_slab_frames_by_distance() {
    let at = |zs: &[f64]| zs.iter().map(|&z| [0.0, 0.0, z]).collect::<Vec<_>>();
    // Regular, 2 mm apart: 8 mm holds ±4 mm.
    let regular = positioned_stack(&at(&[0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 12.0]), &[]);
    assert_eq!(
        stack_slab_frames(&regular, 3, slab(SlabMode::Mip, 8.0)),
        [1, 2, 3, 4, 5]
    );
    assert_eq!(
        stack_slab_frames(&regular, 0, slab(SlabMode::Mip, 8.0)),
        [0, 1, 2]
    );
    assert_eq!(
        stack_slab_frames(&regular, 3, slab(SlabMode::Mip, 1.0)),
        [3]
    );
    assert!(stack_slab_frames(&regular, 7, slab(SlabMode::Mip, 8.0)).is_empty());
    // Irregular (steps 2, 2, 3, 2): by real distance, not by index.
    let irregular = positioned_stack(&at(&[0.0, 2.0, 4.0, 7.0, 9.0]), &[]);
    assert_eq!(
        stack_slab_frames(&irregular, 2, slab(SlabMode::Mean, 6.0)),
        [1, 2, 3]
    );
    assert_eq!(
        stack_slab_frames(&irregular, 3, slab(SlabMode::Mean, 6.0)),
        [2, 3, 4]
    );
    assert_eq!(
        stack_slab_frames(&irregular, 4, slab(SlabMode::Mean, 4.0)),
        [3, 4]
    );
    // Tilted by 20° (rows x, columns in the y-z plane): the table moves along z, so frames
    // 2 mm apart in z are 2 cos 20° = 1.879 mm apart along the normal.
    let t = 20f64.to_radians();
    let tilted_iop = Some([1.0, 0.0, 0.0, 0.0, t.cos(), t.sin()]);
    let tilted = positioned_stack(&at(&[0.0, 2.0, 4.0, 6.0, 8.0]), &[tilted_iop; 5]);
    let thick = 2.0 * 2.0 * t.cos();
    assert_eq!(
        stack_slab_frames(&tilted, 2, slab(SlabMode::Mip, thick)),
        [1, 2, 3]
    );
    assert_eq!(
        stack_slab_frames(&tilted, 2, slab(SlabMode::Mip, thick - 0.01)),
        [2]
    );
    // A frame of another orientation, even on the central plane, never enters.
    let sagittal = Some([0.0, 1.0, 0.0, 0.0, 0.0, -1.0]);
    let mixed = positioned_stack(
        &at(&[0.0, 2.0, 4.0, 4.0, 6.0]),
        &[None, None, None, sagittal, None],
    );
    assert_eq!(
        stack_slab_frames(&mixed, 2, slab(SlabMode::Mip, 4.0)),
        [1, 2, 4]
    );
}

#[test]
fn combine_frames_mip_minip_mean() {
    let nan = f32::NAN;
    let a: &[f32] = &[1.0, nan, 3.0, 4.0];
    let b: &[f32] = &[5.0, nan, -1.0, 2.0];
    let c: &[f32] = &[2.0, nan, nan];
    let frames = [a, b, c];
    let mut out = [0.0; 4];
    combine_frames(&frames, SlabMode::Mip, &mut out);
    assert_eq!((out[0], out[2], out[3]), (5.0, 3.0, 4.0));
    assert!(out[1].is_nan());
    combine_frames(&frames, SlabMode::MinIp, &mut out);
    assert_eq!((out[0], out[2], out[3]), (1.0, -1.0, 2.0));
    combine_frames(&frames, SlabMode::Mean, &mut out);
    assert_eq!((out[0], out[2], out[3]), (8.0 / 3.0, 1.0, 3.0));
    assert!(out[1].is_nan());
    combine_frames(&[], SlabMode::Mean, &mut out);
    assert!(out.iter().all(|v| v.is_nan()));
}

/// Pixel `(x, y)` of `values`, `w` wide.
fn px(values: &[f32], w: u32, (x, y): (u32, u32)) -> f32 {
    values[(y * w + x) as usize]
}

#[test]
fn phantom_axial_slab_matches_the_analytic_values() {
    let volume = phantom_ct();
    let grid = plane_grid(
        volume,
        &MprOrientation::IDENTITY,
        MprPlane::Axial,
        GridScale::Full,
    );
    let index = index_of(volume, &grid, Vec3::new(0.0, 0.0, 64.0)).unwrap();
    assert_eq!(index, 32);
    let (w, _) = grid.size(volume);
    // (x, y) at column x + 128, row y + 128.
    let points = [(128, 128), (78, 158), (128, 157)];
    let expected = [
        (SlabMode::Mip, [300.0, 0.0, 300.0]),
        (SlabMode::MinIp, [300.0, -500.0, 0.0]),
        (SlabMode::Mean, [300.0, -2000.0 / 11.0, 2100.0 / 11.0]),
    ];
    // The native stack of the same slices: k = 27 to 37.
    let stack = reslice_stack(volume, MprPlane::Axial, &template());
    let frames = stack_slab_frames(&stack, index, slab(SlabMode::Mip, 20.0));
    assert_eq!(frames, (27..=37).collect::<Vec<_>>());
    let images: Vec<Vec<f32>> = frames
        .iter()
        .map(|&k| volume.reslice_grid(&grid, k).0)
        .collect();
    let refs: Vec<&[f32]> = images.iter().map(Vec::as_slice).collect();
    for (mode, values) in expected {
        let s = slab(mode, 20.0);
        let projected = volume.slab_plane(&grid, index, s);
        let mut native = vec![0.0; projected.len()];
        combine_frames(&refs, mode, &mut native);
        for (&p, want) in points.iter().zip(values) {
            for got in [px(&projected, w, p), px(&native, w, p)] {
                assert!(
                    (got - want as f32).abs() < 1e-3,
                    "{mode:?} {p:?}: {got} vs {want}"
                );
            }
        }
    }
}

#[test]
fn lattice_slab_equals_combined_lattice_slices() {
    let mut volumes = small_volumes(code);
    volumes.push(phantom_ct().clone());
    for volume in &volumes {
        let turned = MprOrientation::IDENTITY.rotated(volume, MprPlane::Axial, FRAC_PI_2);
        for o in [MprOrientation::IDENTITY, turned] {
            for plane in MprPlane::ALL {
                let grid = plane_grid(volume, &o, plane, GridScale::Full);
                assert!(grid.is_lattice());
                let step = grid.step(volume);
                let count = grid.count(volume);
                for mode in [SlabMode::Mip, SlabMode::MinIp, SlabMode::Mean] {
                    let s = slab(mode, 4.0 * step + 0.5);
                    for index in [0, count / 2, count - 1] {
                        let images: Vec<Vec<f32>> = (index.saturating_sub(2)
                            ..=(index + 2).min(count - 1))
                            .map(|j| volume.reslice_grid(&grid, j).0)
                            .collect();
                        let refs: Vec<&[f32]> = images.iter().map(Vec::as_slice).collect();
                        let mut expected = vec![0.0; images[0].len()];
                        combine_frames(&refs, mode, &mut expected);
                        let got = volume.slab_plane(&grid, index, s);
                        assert_eq!(got, expected, "{plane:?} {index} {mode:?}");
                        // Rows in two steps give the same image.
                        let (w, h) = grid.size(volume);
                        let mut rows = vec![0.0; got.len()];
                        let (top, bottom) = rows.split_at_mut((w * (h / 2)) as usize);
                        assert!(volume.slab_plane_rows(&grid, index, s, 0..h / 2, top));
                        assert!(volume.slab_plane_rows(&grid, index, s, h / 2..h, bottom));
                        assert_eq!(rows, got);
                    }
                }
                // No thicker than the step: the image itself.
                let thin = slab(SlabMode::Mip, step);
                assert_eq!(
                    volume.slab_plane(&grid, 1, thin),
                    volume.reslice_grid(&grid, 1).0
                );
            }
        }
    }
}

#[test]
fn oblique_slab_of_a_linear_field_is_its_mean_at_the_centre() {
    let gradient = Vec3::new(2.0, -3.0, 0.5);
    let f = |p: Vec3| (gradient.dot(p) + 7.0) as f32;
    let volume = Volume::from_fn(
        [40, 40, 20],
        Vec3::new(-20.0, -20.0, 0.0),
        [X, Y, Z],
        [1.0, 1.0, 2.0],
        f,
    );
    let o = MprOrientation::IDENTITY
        .rotated(&volume, MprPlane::Axial, 30f64.to_radians())
        .rotated(&volume, MprPlane::Coronal, 15f64.to_radians());
    let grid = plane_grid(&volume, &o, MprPlane::Sagittal, GridScale::Full);
    assert!(!grid.is_lattice());
    let index = grid.count(&volume) / 2;
    let (w, h) = grid.size(&volume);
    let g = plane_geometry(&volume, &grid, index, None);
    let n = g.normal();
    let thickness = 6.0;
    let half = *slab_offsets(thickness, grid.step(&volume)).last().unwrap();
    assert!((half - 3.0).abs() < 1e-9);
    let mean = volume.slab_plane(&grid, index, slab(SlabMode::Mean, thickness));
    let mip = volume.slab_plane(&grid, index, slab(SlabMode::Mip, thickness));
    let minip = volume.slab_plane(&grid, index, slab(SlabMode::MinIp, thickness));
    let rise = gradient.dot(n).abs() * half;
    let mut checked = 0;
    for y in 0..h {
        for x in 0..w {
            let p = g.pixel_to_world(f64::from(x), f64::from(y));
            let inner = |q: Vec3| {
                let (c, r, k) = volume.world_to_voxel(q);
                let within = |v: f64, n: usize| v >= 0.0 && v <= n as f64 - 1.0;
                within(c, volume.cols) && within(r, volume.rows) && within(k, volume.slices)
            };
            if !(inner(p + n.scale(half)) && inner(p - n.scale(half))) {
                continue;
            }
            checked += 1;
            let i = (y * w + x) as usize;
            let centre = f(p) as f64;
            assert!(
                (f64::from(mean[i]) - centre).abs() < 1e-3,
                "{} vs {centre}",
                mean[i]
            );
            assert!((f64::from(mip[i]) - (centre + rise)).abs() < 1e-3);
            assert!((f64::from(minip[i]) - (centre - rise)).abs() < 1e-3);
        }
    }
    assert!(checked > 100, "{checked}");
}

#[test]
fn oblique_mip_of_the_phantom() {
    let volume = phantom_ct();
    let centre = Vec3::new(0.0, 0.0, 64.0);
    let o = MprOrientation::IDENTITY.rotated(volume, MprPlane::Axial, 30f64.to_radians());
    let grid = plane_grid(volume, &o, MprPlane::Coronal, GridScale::Full);
    let index = index_of(volume, &grid, centre).unwrap();
    let (w, _) = grid.size(volume);
    let g = plane_geometry(volume, &grid, index, None);
    let mip = volume.slab_plane(&grid, index, slab(SlabMode::Mip, 20.0));
    let (thin, _, _) = volume.reslice_grid(&grid, index);
    let at = |values: &[f32], p: Vec3| px(values, w, pixel_at(volume, &grid, index, p));
    for axis in [g.row_cosines, g.col_cosines] {
        for sign in [1.0, -1.0] {
            // Within A, 5 mm from its edge: 300; beyond A (and far from B and C): water.
            assert_eq!(at(&mip, centre + axis.scale(25.0 * sign)), 300.0);
            assert_eq!(at(&mip, centre + axis.scale(35.0 * sign)), 0.0);
        }
    }
    // At B's centre (−500 HU, radius 20), the whole 20 mm slab lies in B.
    let b = Vec3::new(-50.0, 30.0, 40.0);
    let b_index = index_of(volume, &grid, b).unwrap();
    let minip = volume.slab_plane(&grid, b_index, slab(SlabMode::MinIp, 20.0));
    let mip_b = volume.slab_plane(&grid, b_index, slab(SlabMode::Mip, 20.0));
    let at_b = |values: &[f32]| px(values, w, pixel_at(volume, &grid, b_index, b));
    assert_eq!((at_b(&minip), at_b(&mip_b)), (-500.0, -500.0));
    // Outside the volume: the background, as the thin image.
    assert_eq!(mip[0], thin[0]);
    assert_eq!(mip[0], -1000.0);
}

#[test]
fn reference_slab_lines_are_offset_by_half_the_thickness() {
    use crate::reference::{ImageRect, reference_line, reference_slab_lines};
    let volume = phantom_ct();
    let rect = |plane: MprPlane, index: usize| {
        let (w, h) = volume.plane_size(plane);
        ImageRect {
            plane: volume.plane_geometry(plane, index),
            cols: w,
            rows: h,
        }
    };
    let (axial, sagittal) = (rect(MprPlane::Axial, 32), rect(MprPlane::Sagittal, 128));
    let centre = reference_line(&axial, &sagittal).unwrap();
    assert!((centre.0.z - 64.0).abs() < 1e-9 && (centre.1.z - 64.0).abs() < 1e-9);
    let [low, high] = reference_slab_lines(&axial, 20.0, &sagittal);
    let (low, high) = (low.unwrap(), high.unwrap());
    for (line, z) in [(low, 54.0), (high, 74.0)] {
        assert!(
            (line.0.z - z).abs() < 1e-9 && (line.1.z - z).abs() < 1e-9,
            "{line:?}"
        );
        // Along the same direction, over the same width.
        assert!(((line.1 - line.0).norm() - (centre.1 - centre.0).norm()).abs() < 1e-9);
    }
    assert_eq!(reference_slab_lines(&axial, 0.0, &sagittal), [None, None]);
    assert_eq!(
        reference_slab_lines(&axial, f64::NAN, &sagittal),
        [None, None]
    );
    // Parallel images: no line.
    assert_eq!(
        reference_slab_lines(&axial, 20.0, &rect(MprPlane::Axial, 3)),
        [None, None]
    );
    // A slab half outside the target: only the line that falls on it.
    let [below, above] = reference_slab_lines(&rect(MprPlane::Axial, 2), 20.0, &sagittal);
    assert!(below.is_none() && above.is_some());
}

/// The seed's PET (`PetSpec::default`): 64 × 64 × 32 voxels of 4 mm from (−126, −126, 1), SUV
/// 3 in A, a lesion of SUV 4 of radius 12 at (40, 40, 64), SUV 1 in the body, 0 in the air.
fn seed_pet() -> Volume {
    let suv = |p: Vec3| {
        let spheres = [
            (Vec3::new(0.0, 0.0, 64.0), 30.0, 3.0),
            (Vec3::new(40.0, 40.0, 64.0), 12.0, 4.0),
        ];
        for &(c, r, s) in spheres.iter().rev() {
            if (p - c).dot(p - c) <= r * r {
                return s;
            }
        }
        if p.x * p.x + p.y * p.y <= 110.0 * 110.0 {
            1.0
        } else {
            0.0
        }
    };
    Volume::from_fn(
        [64, 64, 32],
        Vec3::new(-126.0, -126.0, 1.0),
        [X, Y, Z],
        [4.0, 4.0, 4.0],
        suv,
    )
}

#[test]
fn fused_slab_takes_the_pet_maximum() {
    use crate::fusion::{fused_slab, fused_slice, fusion_sample};
    let pet = seed_pet();
    let ct = phantom_ct();
    // The CT's axial image at z = 84 (index 42): (40, 40) is pixel (168, 168).
    let plane = ct.plane_geometry(MprPlane::Axial, 42);
    assert_eq!(plane.position.z, 84.0);
    let lesion = (168.5, 168.5);
    let thin = fused_slice(&pet, &plane, (256, 256)).unwrap();
    let body = fusion_sample(&thin, lesion).unwrap();
    assert!((body - 1.0).abs() < 1e-4, "{body}");
    let mip = fused_slab(&pet, &plane, (256, 256), slab(SlabMode::Mip, 40.0)).unwrap();
    assert_eq!(
        (mip.width, mip.height, mip.origin, mip.size),
        (thin.width, thin.height, thin.origin, thin.size)
    );
    let hot = fusion_sample(&mip, lesion).unwrap();
    assert!((hot - 4.0).abs() < 1e-4, "{hot}");
    let narrow = fused_slab(&pet, &plane, (256, 256), slab(SlabMode::Mip, 10.0)).unwrap();
    let value = fusion_sample(&narrow, lesion).unwrap();
    assert!((value - 1.0).abs() < 1e-4, "{value}");
    // Thinner than the PET's step: the thin slice exactly.
    assert_eq!(
        fused_slab(&pet, &plane, (256, 256), slab(SlabMode::Mip, 4.0)),
        Some(thin)
    );
    // A slab reaching the PET from beyond its last slice.
    let above = crate::geometry::ImagePlane {
        position: Vec3::new(-128.0, -128.0, 140.0),
        ..plane
    };
    assert!(fused_slice(&pet, &above, (256, 256)).is_none());
    let reach = fused_slab(&pet, &above, (256, 256), slab(SlabMode::Mip, 40.0)).unwrap();
    assert!(reach.values.contains(&1.0));
}

/// `fused_slab_grid` filled a few rows at a time (the viewer's steps) gives `fused_slab`.
#[test]
fn fused_slab_by_rows_equals_the_whole() {
    use crate::fusion::{SlabFusion, fused_slab, fused_slab_grid};
    let pet = seed_pet();
    let plane = phantom_ct().plane_geometry(MprPlane::Axial, 42);
    let slab = slab(SlabMode::Mean, 40.0);
    let whole = fused_slab(&pet, &plane, (256, 256), slab).unwrap();
    let Some(SlabFusion::Grid(grid)) = fused_slab_grid(&pet, &plane, (256, 256), slab) else {
        panic!("a 40 mm slab of a 4 mm PET is a grid");
    };
    assert_eq!(
        grid.samples(),
        grid.samples_per_row() * u64::from(grid.height)
    );
    let width = grid.width as usize;
    let mut values = vec![0.0; width * grid.height as usize];
    for start in (0..grid.height).step_by(7) {
        let end = (start + 7).min(grid.height);
        let rows = &mut values[start as usize * width..end as usize * width];
        grid.fill_rows(&pet, start..end, rows);
    }
    assert_eq!(grid.into_slice(values), whole);
    // One offset: the thin slice.
    assert!(matches!(
        fused_slab_grid(&pet, &plane, (256, 256), self::slab(SlabMode::Mip, 4.0)),
        Some(SlabFusion::Thin(_))
    ));
}

/// Cost of `combine_frames` on 11 native frames of 512 × 512 (a 20 mm slab of a 2 mm stack)
/// and of a 20 mm oblique MIP of the phantom (task 0 of BF-04: 2.4 ms and 14 ms natively).
#[test]
#[ignore = "timing: cargo test -p oxideviewer-core --release slab_timing -- --ignored --nocapture"]
fn slab_timing() {
    use std::time::Instant;
    let frames: Vec<Vec<f32>> = (0..11)
        .map(|k| {
            (0..512 * 512)
                .map(|i| ((i * 7 + k * 13) % 2000) as f32 - 1000.0)
                .collect()
        })
        .collect();
    let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
    let mut out = vec![0.0; 512 * 512];
    for mode in [SlabMode::Mip, SlabMode::Mean] {
        combine_frames(&refs, mode, &mut out);
        let t = Instant::now();
        for _ in 0..20 {
            combine_frames(&refs, mode, &mut out);
        }
        eprintln!(
            "combine_frames {mode:?} 11 x 512²: {:.2} ms",
            t.elapsed().as_secs_f64() * 50.0
        );
    }
    let volume = phantom_ct();
    let o = MprOrientation::IDENTITY.rotated(volume, MprPlane::Axial, 30f64.to_radians());
    let grid = plane_grid(volume, &o, MprPlane::Coronal, GridScale::Full);
    let index = grid.count(volume) / 2;
    let t = Instant::now();
    let _ = volume.reslice_grid(&grid, index);
    eprintln!("oblique plane: {:.2} ms", t.elapsed().as_secs_f64() * 1e3);
    let t = Instant::now();
    let _ = volume.slab_plane(&grid, index, slab(SlabMode::Mip, 20.0));
    eprintln!(
        "oblique MIP 20 mm: {:.2} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
}

#[test]
fn a_lattice_slab_covers_its_whole_thickness_on_fine_slices() {
    // 0.05 mm slices: a 100 mm slab holds 1000 images on each side, more than
    // `MAX_SLAB_HALF_SAMPLES`; its images, one in two, still reach ±50 mm.
    let volume = Volume::from_fn(
        [2, 2, 2101],
        Vec3::new(0.0, 0.0, 0.0),
        [X, Y, Z],
        [1.0, 1.0, 0.05],
        |p| p.z as f32,
    );
    let grid = plane_grid(
        &volume,
        &MprOrientation::IDENTITY,
        MprPlane::Axial,
        GridScale::Full,
    );
    assert!(grid.is_lattice());
    let index = 1050;
    let images = lattice_slab_images(index, grid.count(&volume), grid.step(&volume), 100.0);
    assert!(images.len() <= 2 * MAX_SLAB_HALF_SAMPLES + 1);
    assert_eq!((images[0], *images.last().unwrap()), (50, 2050));
    assert!(images.contains(&index));
    let at = |mode| volume.slab_plane(&grid, index, slab(mode, 100.0))[0];
    assert!(
        (at(SlabMode::Mip) - 102.5).abs() < 1e-3,
        "{}",
        at(SlabMode::Mip)
    );
    assert!(
        (at(SlabMode::MinIp) - 2.5).abs() < 1e-3,
        "{}",
        at(SlabMode::MinIp)
    );
    assert!(
        (at(SlabMode::Mean) - 52.5).abs() < 1e-3,
        "{}",
        at(SlabMode::Mean)
    );
    // Every image while they fit, cut at the volume's ends.
    assert_eq!(lattice_slab_images(1, 10, 2.0, 8.0), vec![0, 1, 2, 3]);
    assert_eq!(lattice_slab_images(4, 10, 2.0, 3.0), vec![4]);
    assert_eq!(lattice_slab_images(4, 10, 2.0, f64::NAN), vec![4]);
    assert!(lattice_slab_images(10, 10, 2.0, 8.0).is_empty());
}
