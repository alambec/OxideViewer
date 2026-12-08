//! Times the resampling of an oblique MPR plane and of an oblique slab (BF-04, task 0), on
//! synthetic volumes of the seed phantom's content: 256 × 256 × 64 voxels of 1 × 1 × 2 mm (the
//! seed's default CT) and 512 × 512 × 300 voxels of 0.7 × 0.7 × 1 mm (a large thoracic CT).
//!
//! `cargo run --release -p oxideviewer-core --example mpr_timing -- [--iterations N]` prints,
//! for each volume, the median and 95th percentile in ms of:
//!
//! - `naive`: a coronal plane turned by 30° about z, through the volume's centre, square pixels
//!   at the volume's smallest spacing, covering the projection of its eight corners, each pixel
//!   by `Volume::sample_linear` (`world_to_voxel` and the footprint test per pixel);
//! - `incremental`: the same plane by rows: the voxel indices of the row's first pixel, then a
//!   constant step per pixel, the row's span inside the volume solved once, each pixel by
//!   `Volume::sample_index`;
//! - `inline`: the incremental loop with the trilinear interpolation inlined on the voxel slice
//!   (strides computed once per volume);
//! - the `inline` plane at ½ and ¼ of the resolution (the preview while dragging a handle);
//! - a 20 mm MIP slab of that plane: the `inline` rows of every plane at the smallest spacing
//!   within ±10 mm (bounds included), folded row by row;
//! - the mean of 11 native frames of 512 × 512 (a 20 mm slab of a 2 mm stack), NaN skipped,
//!   frame after frame.
//!
//! The kernels are plain functions so that `target/probe/mpr-wasm` can time the same code in
//! wasm32 (`#[path]` to this file).

use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::volume::{Volume, VolumeBuilder};

/// A synthetic CT: `dims` voxels (columns, rows, slices) of `spacing` mm, centred on x = y = 0,
/// slices going up from z = 0.
pub struct Case {
    pub name: &'static str,
    pub dims: [usize; 3],
    pub spacing: [f64; 3],
}

pub const CASES: [Case; 2] = [
    Case {
        name: "256x256x64 (1 x 1 x 2 mm)",
        dims: [256, 256, 64],
        spacing: [1.0, 1.0, 2.0],
    },
    Case {
        name: "512x512x300 (0.7 x 0.7 x 1 mm)",
        dims: [512, 512, 300],
        spacing: [0.7, 0.7, 1.0],
    },
];

/// Angle of the oblique plane, in degrees.
pub const DEGREES: f64 = 30.0;
/// Thickness of the timed slab, in mm.
pub const SLAB_MM: f64 = 20.0;

/// The seed phantom (`tools/seed`): the last sphere holding `p`, else water within 110 mm of
/// the z axis, else air.
fn phantom_hu(p: Vec3) -> f32 {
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

fn instance(k: usize, case: &Case, position: Vec3) -> InstanceMeta {
    let json = serde_json::json!({
        "0020000D": {"vr": "UI", "Value": ["1"]},
        "0020000E": {"vr": "UI", "Value": ["2"]},
        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
        "00280010": {"vr": "US", "Value": [case.dims[1]]},
        "00280011": {"vr": "US", "Value": [case.dims[0]]},
        "00280100": {"vr": "US", "Value": [16]},
        "00200032": {"vr": "DS", "Value": [position.x, position.y, position.z]},
        "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]},
        "00280030": {"vr": "DS", "Value": [case.spacing[1], case.spacing[0]]}
    });
    InstanceMeta::from_json(&DicomJson::from_value(json).expect("JSON")).expect("instance")
}

/// The volume of `case`, built slice by slice (one frame buffer reused).
pub fn build_volume(case: &Case) -> Volume {
    let [cols, rows, slices] = case.dims;
    let first = |n: usize, s: f64| -((n - 1) as f64) / 2.0 * s;
    let (x0, y0) = (first(cols, case.spacing[0]), first(rows, case.spacing[1]));
    let instances = (0..slices)
        .map(|k| instance(k, case, Vec3::new(x0, y0, k as f64 * case.spacing[2])))
        .collect();
    let stack = ImageStack::from_series(instances);
    let mut builder = VolumeBuilder::new(&stack, usize::MAX).expect("volume");
    let mut frame = vec![0.0f32; cols * rows];
    for k in 0..slices {
        let z = k as f64 * case.spacing[2];
        for (i, v) in frame.iter_mut().enumerate() {
            let p = Vec3::new(
                x0 + (i % cols) as f64 * case.spacing[0],
                y0 + (i / cols) as f64 * case.spacing[1],
                z,
            );
            *v = phantom_hu(p);
        }
        assert!(builder.insert(k, &frame));
    }
    builder.finish().expect("volume")
}

/// An image plane: the centre of its top-left pixel, its unit axes, square pixels.
#[derive(Debug, Clone, Copy)]
pub struct Plane {
    pub origin: Vec3,
    pub right: Vec3,
    pub down: Vec3,
    pub normal: Vec3,
    pub spacing: f64,
    pub cols: usize,
    pub rows: usize,
}

/// The coronal plane turned by `degrees` about z, through the volume's centre, at `factor` times
/// the smallest spacing, covering the projection of the eight corners.
pub fn oblique_plane(volume: &Volume, degrees: f64, factor: f64) -> Plane {
    let t = degrees.to_radians();
    let right = Vec3::new(t.cos(), t.sin(), 0.0);
    let normal = Vec3::new(-t.sin(), t.cos(), 0.0);
    let down = Vec3::new(0.0, 0.0, -1.0);
    let corners = volume.corners();
    let centre = corners
        .iter()
        .fold(Vec3::default(), |a, &c| a + c)
        .scale(1.0 / 8.0);
    let extent = |d: Vec3| {
        corners
            .iter()
            .map(|&c| (c - centre).dot(d))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
                (lo.min(x), hi.max(x))
            })
    };
    let spacing = volume.min_spacing() * factor;
    let size = |(lo, hi): (f64, f64)| (((hi - lo) / spacing).ceil() as usize).max(1);
    let (cols, rows) = (size(extent(right)), size(extent(down)));
    let start = |n: usize| -(n as f64) * spacing / 2.0 + spacing / 2.0;
    Plane {
        origin: centre + right.scale(start(cols)) + down.scale(start(rows)),
        right,
        down,
        normal,
        spacing,
        cols,
        rows,
    }
}

fn row_start(plane: &Plane, offset: f64, y: usize) -> Vec3 {
    plane.origin + plane.normal.scale(offset) + plane.down.scale(y as f64 * plane.spacing)
}

/// Each pixel by `sample_linear`; `fill` outside the volume.
pub fn naive(volume: &Volume, plane: &Plane, offset: f64, fill: f32, out: &mut [f32]) {
    for (y, row) in out.chunks_exact_mut(plane.cols).enumerate() {
        let start = row_start(plane, offset, y);
        for (x, v) in row.iter_mut().enumerate() {
            let p = start + plane.right.scale(x as f64 * plane.spacing);
            *v = volume.sample_linear(p).unwrap_or(fill);
        }
    }
}

/// Continuous voxel indices of the volume's linear part applied to `d`.
fn voxel_step(volume: &Volume, d: Vec3) -> [f64; 3] {
    [
        d.dot(volume.row_cosines) / volume.col_spacing,
        d.dot(volume.col_cosines) / volume.row_spacing,
        d.dot(volume.normal) / volume.slice_spacing,
    ]
}

/// Pixels `lo..hi` of a row starting at voxel indices `v0`, of step `s` per pixel, that lie
/// within the voxels' footprint (half a voxel beyond the outer centres).
fn row_span(volume: &Volume, v0: [f64; 3], s: [f64; 3], cols: usize) -> (usize, usize) {
    let n = [volume.cols, volume.rows, volume.slices];
    let (mut lo, mut hi) = (0.0f64, cols as f64 - 1.0);
    for a in 0..3 {
        let (min, max) = (-0.5, n[a] as f64 - 0.5);
        if s[a].abs() < 1e-12 {
            if v0[a] < min || v0[a] > max {
                return (0, 0);
            }
            continue;
        }
        let (t0, t1) = ((min - v0[a]) / s[a], (max - v0[a]) / s[a]);
        lo = lo.max(t0.min(t1));
        hi = hi.min(t0.max(t1));
    }
    if hi < lo {
        return (0, 0);
    }
    let (lo, hi) = (
        lo.ceil().max(0.0) as usize,
        (hi.floor() as usize + 1).min(cols),
    );
    (lo.min(hi), hi)
}

fn split(row: &mut [f32], (lo, hi): (usize, usize), fill: f32) -> &mut [f32] {
    row[..lo].fill(fill);
    row[hi..].fill(fill);
    &mut row[lo..hi]
}

/// One row by `sample_index` with incremental voxel indices.
fn incremental_row(volume: &Volume, plane: &Plane, start: Vec3, fill: f32, row: &mut [f32]) {
    let v = volume.world_to_voxel(start);
    let v0 = [v.0, v.1, v.2];
    let s = voxel_step(volume, plane.right.scale(plane.spacing));
    let span = row_span(volume, v0, s, row.len());
    let lo = span.0;
    for (i, out) in split(row, span, fill).iter_mut().enumerate() {
        let x = (lo + i) as f64;
        *out = volume.sample_index((v0[0] + x * s[0], v0[1] + x * s[1], v0[2] + x * s[2]));
    }
}

pub fn incremental(volume: &Volume, plane: &Plane, offset: f64, fill: f32, out: &mut [f32]) {
    for (y, row) in out.chunks_exact_mut(plane.cols).enumerate() {
        incremental_row(volume, plane, row_start(plane, offset, y), fill, row);
    }
}

/// Clamped index, its neighbour's offset (0 or 1) and the fraction, as `sample_index` does.
#[inline(always)]
fn axis(x: f64, n: usize) -> (usize, usize, f32) {
    let x = x.clamp(0.0, (n - 1) as f64);
    let i = (x as usize).min(n.saturating_sub(2));
    let next = usize::from(i + 1 < n);
    (i, next, (x - i as f64) as f32)
}

/// One row with incremental voxel indices and the trilinear interpolation inlined.
fn inline_row(volume: &Volume, plane: &Plane, start: Vec3, fill: f32, row: &mut [f32]) {
    let data = volume.values();
    let (nc, nr, nk) = (volume.cols, volume.rows, volume.slices);
    let plane_stride = nc * nr;
    let v = volume.world_to_voxel(start);
    let v0 = [v.0, v.1, v.2];
    let s = voxel_step(volume, plane.right.scale(plane.spacing));
    let span = row_span(volume, v0, s, row.len());
    let lo = span.0;
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    for (i, out) in split(row, span, fill).iter_mut().enumerate() {
        let x = (lo + i) as f64;
        let (c, dc, fc) = axis(v0[0] + x * s[0], nc);
        let (r, dr, fr) = axis(v0[1] + x * s[1], nr);
        let (k, dk, fk) = axis(v0[2] + x * s[2], nk);
        let base = (k * nr + r) * nc + c;
        let (dr, dk) = (dr * nc, dk * plane_stride);
        let at = |o: usize| data[base + o];
        let p0 = lerp(lerp(at(0), at(dc), fc), lerp(at(dr), at(dr + dc), fc), fr);
        let p1 = lerp(
            lerp(at(dk), at(dk + dc), fc),
            lerp(at(dk + dr), at(dk + dr + dc), fc),
            fr,
        );
        *out = lerp(p0, p1, fk);
    }
}

pub fn inline(volume: &Volume, plane: &Plane, offset: f64, fill: f32, out: &mut [f32]) {
    for (y, row) in out.chunks_exact_mut(plane.cols).enumerate() {
        inline_row(volume, plane, row_start(plane, offset, y), fill, row);
    }
}

/// Offsets along the normal of a `thickness` slab at `step`, bounds included.
pub fn slab_offsets(thickness: f64, step: f64) -> Vec<f64> {
    let half = thickness / 2.0;
    let n = ((half + 1e-3) / step).floor() as i64;
    (-n..=n).map(|i| i as f64 * step).collect()
}

/// MIP of the `inline` rows at `offsets`, row by row (`tmp`: one row).
pub fn slab_mip(
    volume: &Volume,
    plane: &Plane,
    offsets: &[f64],
    fill: f32,
    out: &mut [f32],
    tmp: &mut [f32],
) {
    for (y, row) in out.chunks_exact_mut(plane.cols).enumerate() {
        row.fill(f32::NEG_INFINITY);
        for &d in offsets {
            inline_row(volume, plane, row_start(plane, d, y), fill, tmp);
            for (o, &v) in row.iter_mut().zip(tmp.iter()) {
                *o = o.max(v);
            }
        }
    }
}

/// Mean of `frames` per pixel, NaN skipped (`NaN` where none is valid); `count`: one per pixel.
pub fn combine_mean(frames: &[Vec<f32>], out: &mut [f32], count: &mut [u16]) {
    out.fill(0.0);
    count.fill(0);
    for frame in frames {
        for ((o, n), &v) in out.iter_mut().zip(count.iter_mut()).zip(frame) {
            if !v.is_nan() {
                *o += v;
                *n += 1;
            }
        }
    }
    for (o, &n) in out.iter_mut().zip(count.iter()) {
        *o = if n == 0 { f32::NAN } else { *o / f32::from(n) };
    }
}

/// 11 frames of 512 × 512 values.
pub fn native_frames() -> Vec<Vec<f32>> {
    (0..11)
        .map(|k| {
            (0..512 * 512)
                .map(|i| ((i * 7 + k * 13) % 2000) as f32 - 1000.0)
                .collect()
        })
        .collect()
}

/// Median and 95th percentile of `samples`, in the same unit.
pub fn stats(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(f64::total_cmp);
    let at = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    (at(0.5), at(0.95))
}

#[allow(dead_code)]
fn time(iterations: usize, mut f: impl FnMut()) -> (f64, f64) {
    f();
    let mut samples: Vec<f64> = (0..iterations)
        .map(|_| {
            let start = std::time::Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    stats(&mut samples)
}

#[allow(dead_code)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let iterations = args
        .iter()
        .position(|a| a == "--iterations")
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .unwrap_or(30usize);
    let frames = native_frames();
    let (mut mean, mut count) = (vec![0.0; 512 * 512], vec![0; 512 * 512]);
    let (median, p95) = time(iterations, || combine_mean(&frames, &mut mean, &mut count));
    println!("mean of 11 frames of 512 x 512: median {median:.2} ms   p95 {p95:.2} ms");
    for case in &CASES {
        let volume = build_volume(case);
        let fill = volume.value_range().0;
        let plane = oblique_plane(&volume, DEGREES, 1.0);
        let n = plane.cols * plane.rows;
        println!(
            "{}: oblique plane {} x {} ({n} px), spacing {} mm",
            case.name, plane.cols, plane.rows, plane.spacing
        );
        let (mut a, mut b, mut c) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
        let report = |label: &str, (median, p95): (f64, f64)| {
            println!("  {label:<22} median {median:8.2} ms   p95 {p95:8.2} ms");
        };
        report(
            "naive",
            time(iterations, || naive(&volume, &plane, 0.0, fill, &mut a)),
        );
        report(
            "incremental",
            time(iterations, || {
                incremental(&volume, &plane, 0.0, fill, &mut b)
            }),
        );
        report(
            "inline",
            time(iterations, || inline(&volume, &plane, 0.0, fill, &mut c)),
        );
        let diff = |x: &[f32], y: &[f32]| {
            x.iter()
                .zip(y)
                .map(|(p, q)| (p - q).abs())
                .fold(0.0f32, f32::max)
        };
        println!(
            "  largest difference with naive: incremental {}, inline {}",
            diff(&a, &b),
            diff(&a, &c)
        );
        for factor in [2.0, 4.0] {
            let reduced = oblique_plane(&volume, DEGREES, factor);
            let mut out = vec![0.0; reduced.cols * reduced.rows];
            report(
                &format!("inline 1/{factor} ({}x{})", reduced.cols, reduced.rows),
                time(iterations, || {
                    inline(&volume, &reduced, 0.0, fill, &mut out)
                }),
            );
        }
        let offsets = slab_offsets(SLAB_MM, volume.min_spacing());
        let mut tmp = vec![0.0; plane.cols];
        report(
            &format!("MIP {SLAB_MM} mm ({} planes)", offsets.len()),
            time(iterations.div_ceil(3).max(3), || {
                slab_mip(&volume, &plane, &offsets, fill, &mut c, &mut tmp)
            }),
        );
    }
}
