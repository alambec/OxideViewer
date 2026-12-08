//! Lines of the beams of an RT Plan in the 3D view, in patient space (LPS mm): the central axis
//! from the source to the exit of the CT's box, the divergent edges of the field, the aperture
//! outline, each layer of a dual-layer MLC and the jaws in the isocentre plane, the fan and the
//! source trajectory of an arc; for an electron beam, the outline of its field (applicator ∩
//! insert) in the isocentre plane and approximate divergent edges from a virtual source at the
//! source-axis distance (`electron_drawing`); for an ion beam, its axis and the convex envelope
//! of all its spots in the isocentre plane, in the gantry's X and Y (`ion_drawing`; nothing but
//! the axis for a passive beam; snouts, range shifters, modulators and ion blocks are named,
//! never drawn: PS3.3 gives a snout no size).
//! Geometry only: the viewer projects the segments (`Camera3D::project`), cuts them at the
//! isocentre's depth (`split_at_depth`) and styles them.

use crate::geometry::Vec3;
use crate::rtplan::{
    Aperture, Beam, BeamFrame, ElectronField, Field, IonBeam, RotationDirection, envelope,
};
use crate::volume::Volume;

use super::camera::Camera3D;
use super::raycast::CropBox;

/// Largest gantry step between two samples of an arc's fan (degrees).
pub const FAN_STEP_DEG: f64 = 5.0;

/// Reach of an axis that misses the CT's box, in source-axis distances.
const MISSED_REACH_SADS: f64 = 1.2;

/// How far (mm) a segment must go past the cut of `split_at_depth` to be cut there: a segment
/// ending at the isocentre, or a side of the outline seen nearly edge on, stays whole.
const DEPTH_TOLERANCE_MM: f64 = 0.5;

/// Path lengths along an arc closer than this (degrees) are the same: the rounding of the
/// summed intervals, so that a sample on a control point belongs to the interval starting there.
const SAME_ANGLE_DEG: f64 = 1e-9;

/// Most divergent edges of an electron field per outline: through vertices evenly spaced along
/// it (all of them up to this many), a sketch of the divergence, not a model of it.
pub const ELECTRON_EDGES: usize = 8;

/// Most gantry steps of a fan: 20 turns at `FAN_STEP_DEG`; a crafted file sweeping more gets
/// coarser steps, never millions of segments.
const MAX_FAN_STEPS: usize = 1440;

/// What a segment of a beam drawing stands for (the viewer styles each).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    /// Central axis from the source to the isocentre.
    AxisIn,
    /// Central axis from the isocentre to the reach.
    AxisOut,
    /// Divergent edge of the field, from the source through a corner of the rectangle.
    Edge,
    /// Approximate divergent edge of an electron field, from the virtual source at the
    /// source-axis distance through a vertex of its outline (drawn dashed).
    ElectronEdge,
    /// Outline of the aperture in the isocentre plane.
    Outline,
    /// What one layer (1 or 2) of a dual-layer MLC lets through alone, in the isocentre plane
    /// (`Aperture::layers`, drawn thin under the aperture).
    Layer(u8),
    /// Rectangle of the jaws in the isocentre plane (drawn with an MLC).
    Jaws,
    /// Convex envelope of all the spots of an ion beam in the isocentre plane (`ion_drawing`).
    IonEnvelope,
    /// Axis of an arc's fan at one gantry angle, from the source to the isocentre.
    Spoke,
    /// Source trajectory of an arc, from one sample's source to the next.
    Trajectory,
}

/// A straight line from `a` to `b` (patient mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeamSegment {
    pub a: Vec3,
    pub b: Vec3,
    pub part: Part,
}

/// The lines of one beam at one control point (`field_drawing`).
#[derive(Debug, Clone, PartialEq)]
pub struct BeamDrawing {
    /// The axis (`AxisIn`, `AxisOut`), then the edges, the outlines, the layers and the jaws.
    pub segments: Vec<BeamSegment>,
    /// Where the beam's name goes: where its axis enters the CT's box.
    pub label_at: Vec3,
    pub source: Vec3,
    pub isocenter: Vec3,
    /// Distance from the source to the end of the axis and of the edges (mm).
    pub reach_mm: f64,
    /// Corners of the aperture's rectangle (`Aperture::rect`) in the isocentre plane,
    /// counter-clockwise from (X1, Y1); the isocentre four times without aperture.
    pub corners: [Vec3; 4],
}

fn segment(a: Vec3, b: Vec3, part: Part) -> BeamSegment {
    BeamSegment { a, b, part }
}

/// The sides of the closed polygon `points`.
fn closed(points: &[Vec3], part: Part) -> impl Iterator<Item = BeamSegment> + '_ {
    let n = if points.len() >= 2 { points.len() } else { 0 };
    (0..n).map(move |k| segment(points[k], points[(k + 1) % n], part))
}

/// Where the line `origin + t · direction` crosses the whole box of `volume` (the outer faces
/// of its voxels): `(t_in, t_out)`, `t` in units of `direction` (mm for a unit direction),
/// negative behind `origin`; `None` when the line misses the box or only touches it. The slab
/// method of the ray caster's step 1, on the uncropped box.
pub fn box_interval(volume: &Volume, origin: Vec3, direction: Vec3) -> Option<(f64, f64)> {
    let axes = [volume.row_cosines, volume.col_cosines, volume.normal];
    let spacing = [volume.col_spacing, volume.row_spacing, volume.slice_spacing];
    let extent = CropBox::full(volume).max;
    let corner = (0..3).fold(volume.origin, |c, i| c - axes[i].scale(spacing[i] / 2.0));
    let (mut t_in, mut t_out) = (f64::NEG_INFINITY, f64::INFINITY);
    for i in 0..3 {
        let o = (origin - corner).dot(axes[i]);
        let d = direction.dot(axes[i]);
        if !o.is_finite() || !d.is_finite() {
            return None;
        }
        if d.abs() < 1e-12 {
            if o < 0.0 || o > extent[i] {
                return None;
            }
            continue;
        }
        let (a, b) = ((0.0 - o) / d, (extent[i] - o) / d);
        t_in = t_in.max(a.min(b));
        t_out = t_out.min(a.max(b));
    }
    (t_in.is_finite() && t_out.is_finite() && t_in < t_out).then_some((t_in, t_out))
}

/// The lines of a beam placed by `frame` (spec §6): its central axis from the source to the
/// isocentre (`AxisIn`) and on to the reach (`AxisOut`); with an aperture, the four divergent
/// edges from the source through the corners of its rectangle to the reach (`Edge`, when the
/// rectangle is not empty and the field is open: a closed field, without outline, has no
/// pyramid of its jaws), its outlines in the isocentre plane (`Outline`), with a dual-layer
/// MLC the outlines of each layer alone (`Layer(1)`, then `Layer(2)`) and, with an MLC, the
/// rectangle of the jaws (`Jaws`). Without aperture (refused, or an electron beam): the axis
/// only, never the jaws for a field.
///
/// The reach is where the axis leaves the whole box of `volume` (`box_interval` from the
/// source), at least the source-axis distance so that the edges meet the outline;
/// `1.2 × SAD` when the axis misses the box or the box lies behind the source. The name goes
/// where the axis enters the box (the source when it lies inside), else at the isocentre.
pub fn field_drawing(
    frame: &BeamFrame,
    aperture: Option<&Aperture>,
    volume: &Volume,
) -> BeamDrawing {
    let mut drawing = axis_drawing(frame, volume);
    let Some(a) = aperture else {
        return drawing;
    };
    let (source, sad, reach) = (frame.source, frame.sad, drawing.reach_mm);
    let at_iso = |x: f64, y: f64| at_isocenter(frame, x, y);
    let corners = rect_corners(frame, a.rect);
    let [x1, x2, y1, y2] = a.rect;
    let segments = &mut drawing.segments;
    if x2 > x1 && y2 > y1 && !a.outlines.is_empty() {
        let k = reach / sad;
        segments.extend(
            corners
                .iter()
                .map(|&c| segment(source, source + (c - source).scale(k), Part::Edge)),
        );
    }
    for ring in &a.outlines {
        let points: Vec<Vec3> = ring.iter().map(|&[x, y]| at_iso(x, y)).collect();
        segments.extend(closed(&points, Part::Outline));
    }
    for layer in &a.layers {
        for ring in &layer.outlines {
            let points: Vec<Vec3> = ring.iter().map(|&[x, y]| at_iso(x, y)).collect();
            segments.extend(closed(&points, Part::Layer(layer.layer)));
        }
    }
    if a.jaws && !a.mlc.is_empty() {
        segments.extend(closed(&corners, Part::Jaws));
    }
    drawing.corners = corners;
    drawing
}

/// The lines of an electron beam placed by `frame`: its axis as `field_drawing`'s, the
/// outlines of its field (`ElectronField::aperture`: applicator ∩ insert − shielding, drawn in
/// the isocentre plane) and, when something passes, approximate divergent edges
/// (`ElectronEdge`) from the source — a virtual source at the source-axis distance (1000 mm
/// assumed and said without one, `BeamFrame::sad_assumed`) — through at most `ELECTRON_EDGES`
/// vertices evenly spaced along each outer outline, to the reach: a sketch of the divergence,
/// no model of the scattering. `corners`: the applicator's bounding box.
pub fn electron_drawing(frame: &BeamFrame, field: &ElectronField, volume: &Volume) -> BeamDrawing {
    let mut drawing = axis_drawing(frame, volume);
    let a = &field.aperture;
    let (source, k) = (frame.source, drawing.reach_mm / frame.sad);
    for ring in &a.outlines {
        let points: Vec<Vec3> = ring
            .iter()
            .map(|&[x, y]| at_isocenter(frame, x, y))
            .collect();
        drawing.segments.extend(closed(&points, Part::Outline));
    }
    for ring in a.outlines.iter().filter(|r| signed_area(r) > 0.0) {
        let n = ring.len();
        let edges = n.min(ELECTRON_EDGES);
        drawing.segments.extend((0..edges).map(|e| {
            let [x, y] = ring[e * n / edges];
            let c = at_isocenter(frame, x, y);
            segment(source, source + (c - source).scale(k), Part::ElectronEdge)
        }));
    }
    drawing.corners = rect_corners(frame, a.rect);
    drawing
}

/// The lines of an ion beam placed by `frame`: its axis as `field_drawing`'s and, for a
/// modulated (scanned) beam, the convex envelope of all its spots (`rtplan::envelope`, every
/// layer) in the isocentre plane along the gantry's X and Y (spots do not turn with the
/// collimator), `IonEnvelope` (one segment for spots on a line, nothing for one spot or
/// none). `corners`: the envelope's bounding box along the gantry's axes, counter-clockwise
/// from its lowest X and Y; the isocentre four times without envelope. A passive beam (`NONE`,
/// `UNIFORM`) gets its axis only.
pub fn ion_drawing(frame: &BeamFrame, ion: &IonBeam, volume: &Volume) -> BeamDrawing {
    if !ion.scan_mode.is_modulated() {
        return axis_drawing(frame, volume);
    }
    envelope_drawing(frame, &envelope(ion), volume)
}

/// `ion_drawing` of a beam whose envelope `hull` is already known (`rtplan::envelope`, gantry
/// X and Y in the isocentre plane, mm): its axis, `IonEnvelope` (one segment for two points,
/// nothing for fewer) and the corners of its bounding box (the isocentre four times without
/// envelope). The viewer computes the envelope once per plan, not at each drawing.
pub fn envelope_drawing(frame: &BeamFrame, hull: &[[f64; 2]], volume: &Volume) -> BeamDrawing {
    let mut drawing = axis_drawing(frame, volume);
    let at_gantry = |[x, y]: [f64; 2]| {
        frame.isocenter + frame.axes.gantry_x.scale(x) + frame.axes.gantry_y.scale(y)
    };
    let points: Vec<Vec3> = hull.iter().copied().map(at_gantry).collect();
    match points.len() {
        0 | 1 => return drawing,
        2 => drawing
            .segments
            .push(segment(points[0], points[1], Part::IonEnvelope)),
        _ => drawing.segments.extend(closed(&points, Part::IonEnvelope)),
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in hull {
        for i in 0..2 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    drawing.corners = [
        [lo[0], lo[1]],
        [hi[0], lo[1]],
        [hi[0], hi[1]],
        [lo[0], hi[1]],
    ]
    .map(at_gantry);
    drawing
}

/// The lines of a beam placed by `frame` with `field` (`rtplan::field`): `field_drawing` of an
/// aperture, `electron_drawing` of an electron field; for a photon beam's aperture cut by its
/// applicator, `field_drawing` of the cut aperture (the jaws' edges, the cut outlines) with
/// the rectangle of the jaws (`Jaws`) even without MLC, the outline being no longer theirs; the
/// axis alone without field.
pub fn drawing(frame: &BeamFrame, field: Option<&Field>, volume: &Volume) -> BeamDrawing {
    match field {
        Some(Field::Electron(e)) => electron_drawing(frame, e, volume),
        Some(Field::Aperture(a)) => field_drawing(frame, Some(a), volume),
        Some(Field::Applicator(f)) => {
            let a = &f.aperture;
            let mut drawing = field_drawing(frame, Some(a), volume);
            if a.jaws && a.mlc.is_empty() {
                let corners = rect_corners(frame, a.rect);
                drawing.segments.extend(closed(&corners, Part::Jaws));
            }
            drawing
        }
        None => field_drawing(frame, None, volume),
    }
}

/// Counter-clockwise (positive) area of a ring.
fn signed_area(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        / 2.0
}

/// The point `(x, y)` of the beam limiting device system in the isocentre plane.
fn at_isocenter(frame: &BeamFrame, x: f64, y: f64) -> Vec3 {
    frame.isocenter + frame.axes.x.scale(x) + frame.axes.y.scale(y)
}

/// Corners of `[x1, x2, y1, y2]` in the isocentre plane, counter-clockwise from (X1, Y1).
fn rect_corners(frame: &BeamFrame, [x1, x2, y1, y2]: [f64; 4]) -> [Vec3; 4] {
    [(x1, y1), (x2, y1), (x2, y2), (x1, y2)].map(|(x, y)| at_isocenter(frame, x, y))
}

/// The central axis of a beam placed by `frame` (`AxisIn`, `AxisOut`), its reach and where its
/// name goes (`field_drawing`); corners at the isocentre.
fn axis_drawing(frame: &BeamFrame, volume: &Volume) -> BeamDrawing {
    let (source, isocenter, sad) = (frame.source, frame.isocenter, frame.sad);
    let toward = -frame.axes.z;
    let crossing = box_interval(volume, source, toward).filter(|&(_, t_out)| t_out > 0.0);
    let (reach, label_at) = match crossing {
        Some((t_in, t_out)) => (t_out.max(sad), source + toward.scale(t_in.max(0.0))),
        None => (MISSED_REACH_SADS * sad, isocenter),
    };
    BeamDrawing {
        segments: vec![
            segment(source, isocenter, Part::AxisIn),
            segment(isocenter, source + toward.scale(reach), Part::AxisOut),
        ],
        label_at,
        source,
        isocenter,
        reach_mm: reach,
        corners: [isocenter; 4],
    }
}

/// An angle in degrees in [0, 360).
fn normal(angle: f64) -> f64 {
    let a = angle.rem_euclid(360.0);
    if a >= 360.0 { 0.0 } else { a }
}

/// Signed sweep (degrees) of the gantry from `from` to `to` in `direction`: `CW` positive,
/// `CC` negative, each less than a turn; without either while the gantry turns, the shorter
/// way.
fn sweep(from: f64, to: f64, direction: RotationDirection) -> f64 {
    let d = normal(to - from);
    match direction {
        RotationDirection::Cw => d,
        RotationDirection::Cc => -normal(from - to),
        _ if d > 180.0 => d - 360.0,
        _ => d,
    }
}

/// An interval between two control points where the gantry turns.
struct Sweep {
    /// The control point it starts at.
    point: usize,
    from: f64,
    to: f64,
    /// Signed degrees (`sweep`).
    span: f64,
}

/// Gantry angles of the fan of an arc, with the control point each belongs to (spec §6):
/// `(start point of the interval, gantry)`. Each interval between two control points where the
/// gantry turns is swept in the rotation direction of its start point (`CW`, `CC`; the
/// shorter way without either), and the whole swept path is cut in equal steps of at most
/// `FAN_STEP_DEG` (as `gantry_samples`): the seed's arc (36 intervals of 9.944°) gets two
/// steps per interval, 73 samples; a VMAT arc of 178 points one axis every 5° at most. A
/// sample on a control point belongs to the interval starting there; the last angle belongs to
/// the last interval. A gantry that does not turn: its first angle; no angle: nothing. A beam
/// built without control points has its summary (first and last angles, `gantry_direction`).
pub fn arc_samples(beam: &Beam) -> Vec<(usize, f64)> {
    let finite = |g: Option<f64>| g.filter(|g| g.is_finite());
    let points: Vec<(usize, Option<f64>, RotationDirection)> = if beam.points.is_empty() {
        let direction = RotationDirection::parse(&beam.gantry_direction);
        let mut summary = vec![(0, beam.gantry_start, direction)];
        if beam.is_arc() {
            summary.push((0, beam.gantry_stop, RotationDirection::Absent));
        }
        summary
    } else {
        beam.points
            .iter()
            .enumerate()
            .map(|(k, p)| (k, p.gantry, p.gantry_direction))
            .collect()
    };
    let sweeps: Vec<Sweep> = points
        .windows(2)
        .filter_map(|w| {
            let (from, to) = (finite(w[0].1)?, finite(w[1].1)?);
            let span = sweep(from, to, w[0].2);
            (span.abs() > SAME_ANGLE_DEG).then_some(Sweep {
                point: w[0].0,
                from,
                to,
                span,
            })
        })
        .collect();
    let Some(last) = sweeps.last() else {
        return points
            .iter()
            .find_map(|&(k, g, _)| Some((k, normal(finite(g)?))))
            .into_iter()
            .collect();
    };
    let total: f64 = sweeps.iter().map(|s| s.span.abs()).sum();
    let steps = ((total / FAN_STEP_DEG - 1e-9).ceil() as usize).clamp(1, MAX_FAN_STEPS);
    let mut samples = Vec::with_capacity(steps + 1);
    // The interval under the path length `at`, and the path length before it.
    let (mut k, mut before) = (0, 0.0);
    for m in 0..steps {
        let at = total * m as f64 / steps as f64;
        while k + 1 < sweeps.len() && at >= before + sweeps[k].span.abs() - SAME_ANGLE_DEG {
            before += sweeps[k].span.abs();
            k += 1;
        }
        let s = &sweeps[k];
        let offset = (at - before).clamp(0.0, s.span.abs());
        samples.push((s.point, normal(s.from + offset.copysign(s.span))));
    }
    samples.push((last.point, normal(last.to)));
    samples
}

/// The fan of an arc from the frames of its samples (`arc_samples`, `beam_frame_at`): a
/// `Spoke` from each source to its isocentre, then the source trajectory, a `Trajectory`
/// segment from each source to the next.
pub fn arc_drawing(frames: &[BeamFrame]) -> Vec<BeamSegment> {
    let spokes = frames
        .iter()
        .map(|f| segment(f.source, f.isocenter, Part::Spoke));
    let path = frames
        .windows(2)
        .map(|w| segment(w[0].source, w[1].source, Part::Trajectory));
    spokes.chain(path).collect()
}

/// `s` cut where its depth seen by `camera` (the third value of `Camera3D::project`, affine
/// along a segment) is `depth`: `(front, behind)`, the part nearer the observer and the deeper
/// one, each oriented as `s`. A segment that does not go more than `DEPTH_TOLERANCE_MM` (0.5 mm)
/// past `depth` on one side stays whole on the other (`(Some(s), None)` when nothing is deeper
/// by more than that); depths that are not numbers: in front.
pub fn split_at_depth(
    camera: &Camera3D,
    s: &BeamSegment,
    depth: f64,
    size: (f64, f64),
) -> (Option<BeamSegment>, Option<BeamSegment>) {
    let (da, db) = (camera.project(s.a, size).2, camera.project(s.b, size).2);
    if !(da.is_finite() && db.is_finite() && depth.is_finite())
        || da.max(db) <= depth + DEPTH_TOLERANCE_MM
    {
        return (Some(*s), None);
    }
    if da.min(db) >= depth - DEPTH_TOLERANCE_MM {
        return (None, Some(*s));
    }
    // Here one end lies more than the tolerance before `depth` and the other beyond it.
    let cut = s.a + (s.b - s.a).scale((depth - da) / (db - da));
    let (first, second) = (segment(s.a, cut, s.part), segment(cut, s.b, s.part));
    if da < db {
        (Some(first), Some(second))
    } else {
        (Some(second), Some(first))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::rtplan::devices::tests::seed_ap_beam;
    use crate::rtplan::{
        ControlPoint, DevicePositions, DeviceType, LimitingDevice, PatientSetup, RtPlan,
        RtPlanContext, aperture, beam_frame, beam_frame_at, decode_rtplan, encode_rtplan,
    };
    use crate::stack::ImageStack;
    use crate::study::InstanceMeta;
    use crate::vrt::View;
    use crate::vrt::camera::bev_half_mm;
    use serde_json::json;

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    #[track_caller]
    fn assert_near(a: Vec3, b: Vec3, tolerance: f64) {
        assert!((a - b).norm() <= tolerance, "{a:?} ≠ {b:?} (± {tolerance})");
    }

    /// Volume of the default phantom's box (x, y in [-128.5, 127.5], z in [-1, 127]) with 2 x 2 x 4
    /// voxels, as one multi-frame instance (the volume of the camera tests).
    pub(crate) fn phantom() -> Volume {
        let meta = InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]},
                "00280008": {"vr": "IS", "Value": [4]},
                "00280009": {"vr": "AT", "Value": ["3004000C"]},
                "3004000C": {"vr": "DS", "Value": [0.0, 32.0, 64.0, 96.0]},
                "00280010": {"vr": "US", "Value": [2]},
                "00280011": {"vr": "US", "Value": [2]},
                "00280100": {"vr": "US", "Value": [32]},
                "00200032": {"vr": "DS", "Value": [-64.5, -64.5, 15.0]},
                "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                "00280030": {"vr": "DS", "Value": [128.0, 128.0]}
            }))
            .unwrap(),
        )
        .unwrap();
        let stack = ImageStack::from_series(vec![meta]);
        let frames = vec![vec![0.0f32; 4]; 4];
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        Volume::from_stack(&stack, &refs, 1 << 20).unwrap()
    }

    /// Asymmetric jaws `x` and `y`: the devices and their positions at the first point.
    fn jaws(x: [f64; 2], y: [f64; 2]) -> (Vec<LimitingDevice>, Vec<DevicePositions>) {
        let device = |kind| LimitingDevice {
            kind,
            pairs: 1,
            boundaries: Vec::new(),
            source_distance: None,
        };
        let at = |kind, p: [f64; 2]| DevicePositions {
            kind,
            positions: Some(p.into()),
        };
        (
            vec![device(DeviceType::AsymX), device(DeviceType::AsymY)],
            vec![at(DeviceType::AsymX, x), at(DeviceType::AsymY, y)],
        )
    }

    /// The seed's plan read back from its file: HFS, isocentre (0, 0, 64), source-axis distance
    /// 1000; « AP » (gantry 0, jaws and the MLC disc), « LAT G » (gantry 90, collimator 90, jaws
    /// X −50 … 50, Y −30 … 70), « Arc » (181° → 179° clockwise, 37 points, jaws 80 × 80).
    pub(crate) fn seed_plan() -> RtPlan {
        let ap = seed_ap_beam();
        let (devices, positions) = jaws([-50.0, 50.0], [-30.0, 70.0]);
        let lat = Beam {
            number: Some(2),
            name: "LAT G".into(),
            gantry_start: Some(90.0),
            gantry_stop: Some(90.0),
            collimator: Some(90.0),
            devices,
            points: vec![ControlPoint {
                devices: positions,
                ..ControlPoint::default()
            }],
            ..ap.clone()
        };
        let (devices, positions) = jaws([-40.0, 40.0], [-40.0, 40.0]);
        let arc = Beam {
            number: Some(3),
            name: "Arc".into(),
            kind: "DYNAMIC".into(),
            gantry_start: Some(181.0),
            gantry_stop: Some(179.0),
            gantry_direction: "CW".into(),
            devices,
            points: vec![ControlPoint {
                devices: positions,
                ..ControlPoint::default()
            }],
            ..ap.clone()
        };
        let plan = RtPlan {
            sop_uid: "1.2.9.5".into(),
            patient_setups: vec![PatientSetup {
                number: Some(1),
                position: "HFS".into(),
            }],
            beams: vec![ap, lat, arc],
            ..RtPlan::default()
        };
        decode_rtplan(&encode_rtplan(&plan, &RtPlanContext::default()).unwrap()).unwrap()
    }

    fn parts(d: &[BeamSegment], part: Part) -> Vec<BeamSegment> {
        d.iter().copied().filter(|s| s.part == part).collect()
    }

    #[test]
    fn box_interval_of_the_seed() {
        let vol = phantom();
        let plan = seed_plan();
        // AP: from y = −128.5 to y = 127.5 along the axis from the source.
        let ap = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        assert_eq!(
            box_interval(&vol, ap.source, -ap.axes.z),
            Some((871.5, 1127.5))
        );
        // LAT G: from x = 127.5 to x = −128.5.
        let lat = beam_frame(&plan, &plan.beams[1], 0).unwrap();
        assert_eq!(
            box_interval(&vol, lat.source, -lat.axes.z),
            Some((872.5, 1128.5))
        );
        // A line, not a ray: the box behind the origin has negative distances.
        assert_eq!(
            box_interval(&vol, v(0.0, 500.0, 64.0), v(0.0, 1.0, 0.0)),
            Some((-628.5, -372.5))
        );
        // A direction of any length counts in its own units.
        assert_eq!(
            box_interval(&vol, ap.source, v(0.0, 2.0, 0.0)),
            Some((435.75, 563.75))
        );
        // Lines that miss the box: above it, beside it, along a face's plane outside, no
        // direction, not a number.
        for (origin, direction) in [
            (v(0.0, -1000.0, 200.0), v(0.0, 1.0, 0.0)),
            (v(300.0, -1000.0, 64.0), v(0.0, 1.0, 0.0)),
            (v(0.0, -1000.0, 64.0), v(0.6, 0.0, 0.8)),
            (v(0.0, 0.0, 64.0), v(0.0, 0.0, 0.0)),
            (v(0.0, 0.0, 64.0), v(f64::NAN, 1.0, 0.0)),
            (v(f64::NAN, 0.0, 64.0), v(0.0, 1.0, 0.0)),
        ] {
            assert_eq!(
                box_interval(&vol, origin, direction),
                None,
                "{origin:?} {direction:?}"
            );
        }
        // An oblique line through the centre crosses it on both sides.
        let (t_in, t_out) = box_interval(&vol, v(-0.5, -0.5, 63.0), v(0.6, 0.0, 0.8)).unwrap();
        assert!(
            (t_in + 80.0).abs() < 1e-9 && (t_out - 80.0).abs() < 1e-9,
            "{t_in} {t_out}"
        );
    }

    #[test]
    fn field_drawing_of_ap() {
        let vol = phantom();
        let plan = seed_plan();
        let beam = &plan.beams[0];
        let frame = beam_frame(&plan, beam, 0).unwrap();
        let a = aperture(beam, 0).unwrap();
        let d = field_drawing(&frame, Some(&a), &vol);
        let (s, iso) = (v(0.0, -1000.0, 64.0), v(0.0, 0.0, 64.0));
        assert_eq!(d.reach_mm, 1127.5);
        assert_near(d.source, s, 1e-9);
        assert_eq!(d.isocenter, iso);
        // The name where the axis enters the CT.
        assert_near(d.label_at, v(0.0, -128.5, 64.0), 1e-9);
        let axis_in = parts(&d.segments, Part::AxisIn);
        assert_eq!(axis_in.len(), 1);
        assert_near(axis_in[0].a, s, 1e-9);
        assert_near(axis_in[0].b, iso, 1e-9);
        let axis_out = parts(&d.segments, Part::AxisOut);
        assert_eq!(axis_out.len(), 1);
        assert_near(axis_out[0].a, iso, 1e-9);
        assert_near(axis_out[0].b, v(0.0, 127.5, 64.0), 1e-9);
        // The corners of the jaws in the isocentre plane, counter-clockwise from (X1, Y1).
        for (c, e) in d.corners.iter().zip([
            v(-40.0, 0.0, 24.0),
            v(40.0, 0.0, 24.0),
            v(40.0, 0.0, 96.5),
            v(-40.0, 0.0, 96.5),
        ]) {
            assert_near(*c, e, 1e-9);
        }
        // Four edges from the source through the corners to the reach: S + (C − S) × 1127.5
        // / 1000, and through S + (C − S) × d / 1000 at any distance d.
        let edges = parts(&d.segments, Part::Edge);
        assert_eq!(edges.len(), 4);
        for (e, c) in edges.iter().zip(d.corners) {
            assert_near(e.a, s, 1e-9);
            assert_near(e.b, s + (c - s).scale(1.1275), 1e-9);
            let along = (e.b - e.a).normalized();
            assert_near(along, (c - s).normalized(), 1e-12);
        }
        assert_near(edges[2].b, v(45.1, 127.5, 100.64375), 1e-9);
        // The MLC outline: 44 sides closed in the isocentre plane, and the jaws' rectangle.
        let outline = parts(&d.segments, Part::Outline);
        assert_eq!(outline.len(), 44);
        for (k, side) in outline.iter().enumerate() {
            assert!(side.a.y.abs() < 1e-9 && side.b.y.abs() < 1e-9, "{side:?}");
            assert_eq!(side.b, outline[(k + 1) % 44].a);
        }
        for p in [v(18.5, 0.0, 29.0), v(-35.0, 0.0, 74.0), v(-18.5, 0.0, 96.5)] {
            assert!(
                outline.iter().any(|side| (side.a - p).norm() < 1e-9),
                "{p:?}"
            );
        }
        let jaws = parts(&d.segments, Part::Jaws);
        assert_eq!(jaws.len(), 4);
        for (k, side) in jaws.iter().enumerate() {
            assert_eq!((side.a, side.b), (d.corners[k], d.corners[(k + 1) % 4]));
        }
        assert_eq!(d.segments.len(), 2 + 4 + 44 + 4);
    }

    #[test]
    fn field_drawing_of_lat_g() {
        let vol = phantom();
        let plan = seed_plan();
        let beam = &plan.beams[1];
        let frame = beam_frame(&plan, beam, 0).unwrap();
        let a = aperture(beam, 0).unwrap();
        let d = field_drawing(&frame, Some(&a), &vol);
        let s = v(1000.0, 0.0, 64.0);
        assert_eq!(d.reach_mm, 1128.5);
        assert_near(d.label_at, v(127.5, 0.0, 64.0), 1e-9);
        assert_near(
            parts(&d.segments, Part::AxisOut)[0].b,
            v(-128.5, 0.0, 64.0),
            1e-9,
        );
        // Corners in the isocentre plane, and the edges through the table's points at
        // 2000 mm from the source.
        let corners = [
            (v(0.0, 30.0, 14.0), v(-1000.0, 60.0, -36.0)),
            (v(0.0, 30.0, 114.0), v(-1000.0, 60.0, 164.0)),
            (v(0.0, -70.0, 114.0), v(-1000.0, -140.0, 164.0)),
            (v(0.0, -70.0, 14.0), v(-1000.0, -140.0, -36.0)),
        ];
        let edges = parts(&d.segments, Part::Edge);
        assert_eq!(edges.len(), 4);
        for ((c, e), (at_iso, far)) in d.corners.iter().zip(&edges).zip(corners) {
            assert_near(*c, at_iso, 1e-9);
            assert_near(e.a, s, 1e-9);
            assert_near(s + (e.b - s).scale(2000.0 / 1128.5), far, 1e-9);
        }
        // Jaws only: the outline is the rectangle, no separate jaws.
        assert_eq!(parts(&d.segments, Part::Outline).len(), 4);
        assert!(parts(&d.segments, Part::Jaws).is_empty());
    }

    #[test]
    fn no_aperture_draws_the_axis_only() {
        let vol = phantom();
        let plan = seed_plan();
        let frame = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        let d = field_drawing(&frame, None, &vol);
        let kinds: Vec<Part> = d.segments.iter().map(|s| s.part).collect();
        assert_eq!(kinds, [Part::AxisIn, Part::AxisOut]);
        assert_eq!(d.reach_mm, 1127.5);
        assert_eq!(d.corners, [frame.isocenter; 4]);
        assert_near(d.label_at, v(0.0, -128.5, 64.0), 1e-9);
        // A closed field without jaws: no edge, no outline.
        let closed = Aperture {
            rect: [0.0; 4],
            jaws: false,
            outlines: Vec::new(),
            area_mm2: 0.0,
            mlc: Vec::new(),
            layers: Vec::new(),
        };
        let d = field_drawing(&frame, Some(&closed), &vol);
        let kinds: Vec<Part> = d.segments.iter().map(|s| s.part).collect();
        assert_eq!(kinds, [Part::AxisIn, Part::AxisOut]);
    }

    #[test]
    fn bev_draws_each_layer() {
        let vol = phantom();
        let plan = seed_plan();
        let frame = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        // « AP » of the seed: no layer.
        let single = aperture(&plan.beams[0], 0).unwrap();
        let d = field_drawing(&frame, Some(&single), &vol);
        assert!(!d.segments.iter().any(|s| matches!(s.part, Part::Layer(_))));
        // Its MLC as layer 1, and a layer 2 of the same leaves offset by half a leaf.
        let mut beam = plan.beams[0].clone();
        beam.devices[2].kind = DeviceType::MlcX1;
        beam.points[0].devices[2].kind = DeviceType::MlcX1;
        beam.devices.push(LimitingDevice {
            kind: DeviceType::MlcX2,
            boundaries: beam.devices[2].boundaries.iter().map(|b| b - 2.5).collect(),
            ..beam.devices[2].clone()
        });
        let second = DevicePositions {
            kind: DeviceType::MlcX2,
            ..beam.points[0].devices[2].clone()
        };
        beam.points[0].devices.push(second);
        let a = aperture(&beam, 0).unwrap();
        assert_eq!(a.layers.len(), 2);
        assert!(a.area_mm2 < single.area_mm2 && a.area_mm2 > 0.0);
        let d = field_drawing(&frame, Some(&a), &vol);
        let kinds: Vec<Part> = d.segments.iter().map(|s| s.part).collect();
        let count = |part: Part| kinds.iter().filter(|&&k| k == part).count();
        let vertices = |k: usize| a.layers[k].outlines.iter().map(Vec::len).sum::<usize>();
        assert_eq!(count(Part::Layer(1)), vertices(0));
        assert_eq!(count(Part::Layer(2)), vertices(1));
        assert_eq!(
            count(Part::Outline),
            a.outlines.iter().map(Vec::len).sum::<usize>()
        );
        assert_eq!(count(Part::Jaws), 4);
        // In order: axis, edges, the aperture, layer 1, layer 2, the jaws.
        let order: Vec<Part> = kinds.iter().fold(Vec::new(), |mut o, &k| {
            if o.last() != Some(&k) {
                o.push(k);
            }
            o
        });
        assert_eq!(
            order,
            [
                Part::AxisIn,
                Part::AxisOut,
                Part::Edge,
                Part::Outline,
                Part::Layer(1),
                Part::Layer(2),
                Part::Jaws
            ]
        );
        // Each layer's outline in the isocentre plane: its first vertex where it lies.
        let [x, y] = a.layers[1].outlines[0][0];
        let first = d
            .segments
            .iter()
            .find(|s| s.part == Part::Layer(2))
            .unwrap();
        assert_near(
            first.a,
            frame.isocenter + frame.axes.x.scale(x) + frame.axes.y.scale(y),
            1e-9,
        );
    }

    #[test]
    fn closed_field_has_no_edges() {
        let vol = phantom();
        let plan = seed_plan();
        let frame = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        // Every MLC pair of « AP » closed behind its jaws: a field of no area.
        let mut beam = plan.beams[0].clone();
        let mlc = beam.points[0]
            .devices
            .iter_mut()
            .find(|d| d.kind == DeviceType::MlcX)
            .unwrap();
        mlc.positions = Some(vec![0.0; 80].into());
        let a = aperture(&beam, 0).unwrap();
        assert!(
            a.outlines.is_empty() && a.jaws && a.area_mm2 == 0.0,
            "{a:?}"
        );
        // The axis and the jaws' rectangle, never a divergent pyramid of the jaws.
        let d = field_drawing(&frame, Some(&a), &vol);
        let kinds: Vec<Part> = d.segments.iter().map(|s| s.part).collect();
        assert_eq!(
            kinds,
            [
                Part::AxisIn,
                Part::AxisOut,
                Part::Jaws,
                Part::Jaws,
                Part::Jaws,
                Part::Jaws
            ]
        );
        // The corners stay those of the jaws.
        assert_near(d.corners[0], v(-40.0, 0.0, 24.0), 1e-9);
        assert_near(d.corners[2], v(40.0, 0.0, 96.5), 1e-9);
    }

    #[test]
    fn axis_missing_the_box_reaches_1_2_sad() {
        let vol = phantom();
        let plan = seed_plan();
        let ap = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        let moved = |shift: Vec3| BeamFrame {
            isocenter: ap.isocenter + shift,
            source: ap.source + shift,
            ..ap.clone()
        };
        let a = aperture(&plan.beams[0], 0).unwrap();
        // Above the box (z = 300): 1200 mm, the name near the isocentre.
        let high = moved(v(0.0, 0.0, 236.0));
        let d = field_drawing(&high, Some(&a), &vol);
        assert_eq!(d.reach_mm, 1200.0);
        assert_eq!(d.label_at, high.isocenter);
        assert_near(
            parts(&d.segments, Part::AxisOut)[0].b,
            v(0.0, 200.0, 300.0),
            1e-9,
        );
        for (e, c) in parts(&d.segments, Part::Edge).iter().zip(d.corners) {
            assert_near(e.b, high.source + (c - high.source).scale(1.2), 1e-9);
        }
        // The box behind the source: missed too.
        let past = moved(v(0.0, 1500.0, 0.0));
        let d = field_drawing(&past, None, &vol);
        assert_eq!((d.reach_mm, d.label_at), (1200.0, past.isocenter));
        // The box between the source and the isocentre: the lines reach the isocentre plane.
        let short = moved(v(0.0, 400.0, 0.0));
        let d = field_drawing(&short, Some(&a), &vol);
        assert_eq!(d.reach_mm, 1000.0);
        assert_near(d.label_at, v(0.0, -128.5, 64.0), 1e-9);
        assert_near(
            parts(&d.segments, Part::AxisOut)[0].b,
            short.isocenter,
            1e-9,
        );
        // The source inside the box: the name at the source.
        let inside = BeamFrame {
            source: v(0.0, -100.0, 64.0),
            sad: 100.0,
            ..ap.clone()
        };
        let d = field_drawing(&inside, None, &vol);
        assert_eq!(d.reach_mm, 227.5);
        assert_eq!(d.label_at, inside.source);
    }

    /// A photon beam whose control points have these gantry angles and rotation directions.
    fn turning(gantries: &[f64], directions: &[&str]) -> Beam {
        Beam {
            radiation: "PHOTON".into(),
            gantry_start: gantries.first().copied(),
            gantry_stop: gantries.last().copied(),
            gantry_direction: directions[0].into(),
            points: gantries
                .iter()
                .enumerate()
                .map(|(k, &g)| ControlPoint {
                    index: k,
                    gantry: Some(g),
                    gantry_direction: directions[k.min(directions.len() - 1)].into(),
                    isocenter: Some(v(0.0, 0.0, 64.0)),
                    ..ControlPoint::default()
                })
                .collect(),
            ..Beam::default()
        }
    }

    /// Gantry steps between consecutive samples, clockwise (CW) or anticlockwise.
    fn steps(samples: &[(usize, f64)], clockwise: bool) -> Vec<f64> {
        samples
            .windows(2)
            .map(|w| {
                let d = w[1].1 - w[0].1;
                let d = if clockwise { d } else { -d };
                d.rem_euclid(360.0)
            })
            .collect()
    }

    fn per_point(samples: &[(usize, f64)], k: usize) -> usize {
        samples.iter().filter(|s| s.0 == k).count()
    }

    #[test]
    fn arc_samples_of_the_seed() {
        let plan = seed_plan();
        let arc = &plan.beams[2];
        assert_eq!(arc.points.len(), 37);
        let samples = arc_samples(arc);
        assert_eq!(samples.len(), 73);
        assert_eq!(samples[0], (0, 181.0));
        assert_eq!(samples[72], (35, 179.0));
        for step in steps(&samples, true) {
            assert!(step > 4.9 && step <= FAN_STEP_DEG + 1e-9, "{step}");
        }
        // Two steps of each interval of 9.944°, on its start point; the last angle too.
        for k in 0..35 {
            assert_eq!(per_point(&samples, k), 2, "point {k}");
            let g = arc.points[k].gantry.unwrap();
            assert!((samples[2 * k].1 - g).abs() < 1e-9, "point {k}");
        }
        assert_eq!(per_point(&samples, 35), 3);
        assert!(samples.iter().all(|s| (s.1 - 180.0).abs() > 0.9));
        // A static beam: its one angle.
        assert_eq!(arc_samples(&plan.beams[0]), [(0, 0.0)]);
        assert_eq!(arc_samples(&plan.beams[1]), [(0, 90.0)]);
    }

    #[test]
    fn arc_samples_wrap_through_zero() {
        let samples = arc_samples(&turning(&[30.0, 330.0], &["CC"]));
        assert_eq!(samples.len(), 13);
        let expected = [
            30.0, 25.0, 20.0, 15.0, 10.0, 5.0, 0.0, 355.0, 350.0, 345.0, 340.0, 335.0, 330.0,
        ];
        for (s, e) in samples.iter().zip(expected) {
            assert_eq!(s.0, 0);
            assert!((s.1 - e).abs() < 1e-9, "{s:?} ≠ {e}");
        }
        assert!(samples.iter().all(|s| (s.1 - 180.0).abs() > 140.0));
        // Clockwise, the same angles turn the other way, through 180°.
        let cw = arc_samples(&turning(&[30.0, 330.0], &["CW"]));
        assert_eq!(cw.len(), 61);
        assert!(cw.iter().any(|s| (s.1 - 180.0).abs() < 1e-9));
        assert!(
            cw.iter()
                .all(|s| (30.0 - 1e-9..=330.0 + 1e-9).contains(&s.1))
        );
    }

    #[test]
    fn vmat_arc_is_decimated() {
        let gantries: Vec<f64> = (0..178)
            .map(|k| (181.0 + 358.0 * k as f64 / 177.0).rem_euclid(360.0))
            .collect();
        let vmat = turning(&gantries, &["CW"]);
        let samples = arc_samples(&vmat);
        // At most one axis every 5°: no more than the 73 of the arc in 36 points.
        assert!(samples.len() <= 73, "{}", samples.len());
        assert_eq!(samples[0], (0, 181.0));
        assert_eq!(*samples.last().unwrap(), (176, gantries[177]));
        for step in steps(&samples, true) {
            assert!(step > 0.0 && step <= FAN_STEP_DEG + 1e-9, "{step}");
        }
        for k in 0..178 {
            assert!(per_point(&samples, k) <= 2, "point {k}");
        }
        // Each sample lies within the interval it is given to.
        for &(k, g) in &samples {
            let from = gantries[k];
            let span = (gantries[k + 1] - from).rem_euclid(360.0);
            assert!((g - from).rem_euclid(360.0) <= span + 1e-9, "{k} {g}");
        }
    }

    #[test]
    fn each_interval_turns_its_own_way() {
        // 0° → 20° clockwise, then back anticlockwise: through 10° both ways, never 190°.
        let samples = arc_samples(&turning(&[0.0, 20.0, 0.0], &["CW", "CC"]));
        let angles: Vec<f64> = samples.iter().map(|s| s.1).collect();
        let points: Vec<usize> = samples.iter().map(|s| s.0).collect();
        assert_eq!(angles, [0.0, 5.0, 10.0, 15.0, 20.0, 15.0, 10.0, 5.0, 0.0]);
        assert_eq!(points, [0, 0, 0, 0, 1, 1, 1, 1, 1]);
        // A point that does not turn the gantry adds no interval.
        let samples = arc_samples(&turning(&[350.0, 350.0, 0.0], &["CW"]));
        assert_eq!(samples, [(1, 350.0), (1, 355.0), (1, 0.0)]);
        // No direction while the gantry turns: the shorter way.
        let samples = arc_samples(&turning(&[350.0, 0.0], &["NONE"]));
        assert_eq!(samples, [(0, 350.0), (0, 355.0), (0, 0.0)]);
        // No gantry angle: nothing.
        let mut none = turning(&[0.0], &["NONE"]);
        none.points[0].gantry = None;
        assert!(arc_samples(&none).is_empty());
        // A beam without control points: its summary.
        let summary = Beam {
            points: Vec::new(),
            ..turning(&[30.0, 330.0], &["CC"])
        };
        assert_eq!(arc_samples(&summary).len(), 13);
    }

    #[test]
    fn arc_drawing_counts() {
        let plan = seed_plan();
        let arc = &plan.beams[2];
        let frames: Vec<BeamFrame> = arc_samples(arc)
            .into_iter()
            .map(|(k, g)| beam_frame_at(&plan, arc, k, g).unwrap())
            .collect();
        let segments = arc_drawing(&frames);
        let spokes = parts(&segments, Part::Spoke);
        let path = parts(&segments, Part::Trajectory);
        assert_eq!((spokes.len(), path.len()), (73, 72));
        assert_eq!(segments.len(), 73 + 72);
        for (spoke, f) in spokes.iter().zip(&frames) {
            assert_eq!((spoke.a, spoke.b), (f.source, f.isocenter));
            assert!(((spoke.a - spoke.b).norm() - 1000.0).abs() < 1e-9);
        }
        for (step, w) in path.iter().zip(frames.windows(2)) {
            assert_eq!((step.a, step.b), (w[0].source, w[1].source));
        }
        assert_near(spokes[0].a, v(-17.452406, 999.847695, 64.0), 1e-6);
        // Point 18 of the arc is at 0°: the source of AP.
        assert_near(spokes[36].a, v(0.0, -1000.0, 64.0), 1e-3);
        assert!(arc_drawing(&[]).is_empty());
        let one = arc_drawing(&frames[..1]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].part, Part::Spoke);
    }

    fn edge(a: Vec3, b: Vec3) -> BeamSegment {
        segment(a, b, Part::Edge)
    }

    #[test]
    fn split_at_depth_orthographic() {
        let vol = phantom();
        let size = (768.0, 512.0);
        // The anterior view looks along +y: depth = y − target.y.
        let c = Camera3D::view(View::Anterior, &vol, size);
        let t = c.target;
        let depth = |p: Vec3| c.project(p, size).2;
        let (a, b) = (t + v(3.0, -10.0, 4.0), t + v(-5.0, 10.0, 2.0));
        assert_eq!((depth(a), depth(b)), (-10.0, 10.0));
        let s = edge(a, b);
        let (front, behind) = split_at_depth(&c, &s, 0.0, size);
        let (front, behind) = (front.unwrap(), behind.unwrap());
        let middle = t + v(-1.0, 0.0, 3.0);
        assert_eq!(front.part, Part::Edge);
        assert_eq!(behind.part, Part::Edge);
        assert_eq!(front.a, a);
        assert_near(front.b, middle, 1e-12);
        assert_eq!((behind.a, behind.b), (front.b, b));
        // The other way round: each part keeps the segment's direction.
        let (front, behind) = split_at_depth(&c, &edge(b, a), 0.0, size);
        let (front, behind) = (front.unwrap(), behind.unwrap());
        assert_eq!((behind.a, front.b), (b, a));
        assert_near(front.a, middle, 1e-12);
        assert_eq!(behind.b, front.a);
        // Wholly in front, wholly behind.
        assert_eq!(split_at_depth(&c, &s, 15.0, size), (Some(s), None));
        assert_eq!(split_at_depth(&c, &s, -15.0, size), (None, Some(s)));
        // Within 0.5 mm of the cut: whole (an axis ending at the isocentre, a side of the
        // outline in its plane).
        assert_eq!(split_at_depth(&c, &s, 9.6, size), (Some(s), None));
        assert_eq!(split_at_depth(&c, &s, -9.6, size), (None, Some(s)));
        let flat = edge(t + v(-20.0, 0.2, 0.0), t + v(20.0, -0.3, 0.0));
        assert_eq!(split_at_depth(&c, &flat, 0.0, size), (Some(flat), None));
        // A turned camera: the cut lies at the given depth.
        let mut turned = c;
        turned.rotate(123.0, -57.0, size);
        turned.roll(0.7);
        let d = |p: Vec3| turned.project(p, size).2;
        let (front, behind) = split_at_depth(&turned, &s, 1.5, size);
        let (front, behind) = (front.unwrap(), behind.unwrap());
        let cut = if d(a) < d(b) { front.b } else { front.a };
        assert!((d(cut) - 1.5).abs() < 1e-9, "{}", d(cut));
        assert!(d(front.a).max(d(front.b)) < 1.5 + 1e-9);
        assert!(d(behind.a).min(d(behind.b)) > 1.5 - 1e-9);
    }

    #[test]
    fn split_at_depth_perspective() {
        let plan = seed_plan();
        let beam = &plan.beams[0];
        let frame = beam_frame(&plan, beam, 0).unwrap();
        let field = aperture(beam, 0).unwrap();
        let size = (512.0, 512.0);
        // The beam's-eye view of AP: its depth is y (the isocentre plane at 0), affine along a
        // segment in perspective too.
        let c = Camera3D::beam_eye(&frame, bev_half_mm(&frame, Some(&field)), size);
        let iso = c.project(frame.isocenter, size).2;
        assert!(iso.abs() < 1e-12, "{iso}");
        let drawing = field_drawing(&frame, Some(&field), &phantom());
        // The edges from the source (at the eye: no pixel position, a depth): cut at the
        // corners of the rectangle, in the isocentre plane; every point of an edge falls on its
        // corner.
        let edges = parts(&drawing.segments, Part::Edge);
        assert_eq!(edges.len(), 4);
        for (e, corner) in edges.iter().zip(drawing.corners) {
            let (front, behind) = split_at_depth(&c, e, iso, size);
            let (front, behind) = (front.unwrap(), behind.unwrap());
            assert_eq!(front.a, frame.source);
            assert_near(front.b, corner, 1e-9);
            assert_eq!((behind.a, behind.b), (front.b, e.b));
            let (x, y, _) = c.project(corner, size);
            for k in [0.05, 0.5, 0.9, 1.0] {
                let (px, py, _) = c.project(e.a + (e.b - e.a).scale(k), size);
                assert!((px - x).abs() < 1e-6 && (py - y).abs() < 1e-6, "{k}");
            }
        }
        // The outline and the jaws lie in the isocentre plane: whole, in front.
        for s in parts(&drawing.segments, Part::Outline)
            .into_iter()
            .chain(parts(&drawing.segments, Part::Jaws))
        {
            assert_eq!(split_at_depth(&c, &s, iso, size), (Some(s), None));
        }
        // The axis: from the source to the isocentre in front, beyond it behind.
        let axis_in = parts(&drawing.segments, Part::AxisIn)[0];
        let axis_out = parts(&drawing.segments, Part::AxisOut)[0];
        assert_eq!(
            split_at_depth(&c, &axis_in, iso, size),
            (Some(axis_in), None)
        );
        assert_eq!(
            split_at_depth(&c, &axis_out, iso, size),
            (None, Some(axis_out))
        );
        // A segment across the isocentre plane, obliquely: cut where y = 0; wholly in front of,
        // or behind, a depth beyond its ends.
        let s = edge(v(-30.0, -60.0, 40.0), v(25.0, 80.0, 100.0));
        let (front, behind) = split_at_depth(&c, &s, iso, size);
        let (front, behind) = (front.unwrap(), behind.unwrap());
        assert_eq!(front.a, s.a);
        assert!(front.b.y.abs() < 1e-9, "{:?}", front.b);
        assert_eq!((behind.a, behind.b), (front.b, s.b));
        assert_eq!(split_at_depth(&c, &s, 85.0, size), (Some(s), None));
        assert_eq!(split_at_depth(&c, &s, -65.0, size), (None, Some(s)));
    }

    #[test]
    fn photon_cones_are_drawn_cut_with_their_jaws() {
        use crate::rtplan::{Accessories, Applicator, ApplicatorShape, ApplicatorType, field};
        let vol = phantom();
        let mut plan = seed_plan();
        // « LAT G » (jaws only) with a stereotactic cone of 20 mm: the cone's 64 sides, the
        // jaws' edges and rectangle, never the jaws for the field.
        plan.beams[1].accessories = Accessories {
            applicator: Some(Applicator {
                id: "C20".into(),
                kind: ApplicatorType::Stereotactic,
                description: String::new(),
                shape: Some(ApplicatorShape::Circle(20.0)),
                mounting_distance: None,
            }),
            applicator_items: 1,
            blocks: Vec::new(),
        };
        let beam = &plan.beams[1];
        let frame = beam_frame(&plan, beam, 0).unwrap();
        let f = field(beam, 0).unwrap();
        assert!(matches!(f, Field::Applicator(_)));
        let d = drawing(&frame, Some(&f), &vol);
        let outline = parts(&d.segments, Part::Outline);
        assert_eq!(outline.len(), crate::rtplan::accessories::CIRCLE_SIDES);
        for side in &outline {
            assert!(((side.a - frame.isocenter).norm() - 10.0).abs() < 1e-6);
        }
        assert_eq!(parts(&d.segments, Part::Jaws).len(), 4);
        assert_eq!(parts(&d.segments, Part::Edge).len(), 4);
        let jaws = field_drawing(&frame, Some(&aperture(beam, 0).unwrap()), &vol);
        assert_eq!(d.corners, jaws.corners);
        assert_eq!(
            parts(&d.segments, Part::Edge),
            parts(&jaws.segments, Part::Edge)
        );
    }

    #[test]
    fn electron_fields_are_drawn_with_approximate_edges() {
        use crate::rtplan::{
            Accessories, Applicator, ApplicatorShape, ApplicatorType, Block, BlockType,
            electron_field, field,
        };
        let vol = phantom();
        let mut plan = seed_plan();
        // AP as an electron beam: applicator 100 mm, an insert of 60 mm in 32 points; its jaws
        // and MLC kept, never drawn.
        let disc: Vec<[f64; 2]> = (0..32)
            .map(|k| {
                let t = std::f64::consts::TAU * f64::from(k) / 32.0;
                [30.0 * t.cos(), 30.0 * t.sin()]
            })
            .collect();
        let beam = &mut plan.beams[0];
        beam.radiation = "ELECTRON".into();
        beam.accessories = Accessories {
            applicator: Some(Applicator {
                id: "A10".into(),
                kind: ApplicatorType::ElectronSquare,
                description: String::new(),
                shape: Some(ApplicatorShape::Square(100.0)),
                mounting_distance: None,
            }),
            applicator_items: 1,
            blocks: vec![Block {
                number: Some(1),
                name: String::new(),
                kind: BlockType::Aperture,
                divergence: None,
                tray_distance: None,
                outline: disc,
            }],
        };
        let beam = &plan.beams[0];
        let frame = beam_frame(&plan, beam, 0).unwrap();
        let f = electron_field(beam).unwrap();
        let d = electron_drawing(&frame, &f, &vol);
        let s = v(0.0, -1000.0, 64.0);
        // The axis as for photons.
        let photon = field_drawing(&frame, None, &vol);
        assert_eq!(
            parts(&d.segments, Part::AxisIn),
            parts(&photon.segments, Part::AxisIn)
        );
        assert_eq!(
            parts(&d.segments, Part::AxisOut),
            parts(&photon.segments, Part::AxisOut)
        );
        assert_eq!((d.reach_mm, d.label_at), (photon.reach_mm, photon.label_at));
        // The insert's 32 sides in the isocentre plane, within 30 mm of the isocentre.
        let outline = parts(&d.segments, Part::Outline);
        assert_eq!(outline.len(), 32);
        for side in &outline {
            assert!(side.a.y.abs() < 1e-9);
            assert!(((side.a - frame.isocenter).norm() - 30.0).abs() < 1e-6);
        }
        // Eight dashed edges from the source through vertices of the outline, no photon edge
        // nor jaws.
        let edges = parts(&d.segments, Part::ElectronEdge);
        assert_eq!(edges.len(), ELECTRON_EDGES);
        for e in &edges {
            assert_near(e.a, s, 1e-9);
            // Through the outline at the isocentre plane (y = 0, a tenth of 1127.5 mm short of
            // the reach), the vertex 30 mm off the axis.
            let at_iso = e.a + (e.b - e.a).scale(1000.0 / 1127.5);
            assert!(at_iso.y.abs() < 1e-9);
            assert!(((at_iso - frame.isocenter).norm() - 30.0).abs() < 1e-6);
        }
        assert!(parts(&d.segments, Part::Edge).is_empty());
        assert!(parts(&d.segments, Part::Jaws).is_empty());
        // The corners: the applicator's square.
        assert_near(d.corners[0], v(-50.0, 0.0, 14.0), 1e-9);
        assert_near(d.corners[2], v(50.0, 0.0, 114.0), 1e-9);
        // `drawing` takes the one or the other.
        assert_eq!(drawing(&frame, field(beam, 0).ok().as_ref(), &vol), d);
        let ap = seed_plan();
        let a = aperture(&ap.beams[0], 0).unwrap();
        let frame = beam_frame(&ap, &ap.beams[0], 0).unwrap();
        assert_eq!(
            drawing(&frame, Some(&Field::Aperture(a.clone())), &vol),
            field_drawing(&frame, Some(&a), &vol)
        );
        assert_eq!(
            drawing(&frame, None, &vol),
            field_drawing(&frame, None, &vol)
        );
        // A square applicator alone: its four corners, four edges.
        let square = ElectronField {
            inserts: Vec::new(),
            ..electron_field(&{
                let mut b = beam.clone();
                b.accessories.blocks.clear();
                b
            })
            .unwrap()
        };
        let d = electron_drawing(&frame, &square, &vol);
        assert_eq!(parts(&d.segments, Part::ElectronEdge).len(), 4);
        assert_eq!(parts(&d.segments, Part::Outline).len(), 4);
        // Nothing passes: the axis alone.
        let mut closed = square.clone();
        closed.aperture.outlines.clear();
        let d = electron_drawing(&frame, &closed, &vol);
        assert_eq!(d.segments.len(), 2);
    }
}
