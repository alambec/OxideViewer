//! IEC 61217 frame of a beam in patient coordinates (LPS, mm): the chain
//! gantry → beam limiting device (collimator) → patient support → table top
//! eccentric rotation → table top pitch and roll → patient position, and
//! where the source lies: at the source-axis distance, for an ion beam at its
//! virtual source-axis distance (the mean of X and Y when they differ, said:
//! `IonSource`). Never a guess: an unknown patient position, an angle the
//! beam gives but the control point lacks or cannot read, or a tilted gantry
//! has no frame (`FrameRefusal`), and what is assumed (the source-axis
//! distance, a collimator, couch or eccentric angle no control point of the
//! beam gives; RT Ion Beams has no eccentric angle) is said.

use super::{Beam, ControlPoint, RtPlan};
use crate::geometry::Vec3;

/// Source-axis distance assumed when a beam gives none (mm).
pub const DEFAULT_SAD_MM: f64 = 1000.0;

/// A gantry pitch up to this is level (degrees); beyond it the beam has no
/// frame.
const LEVEL_TOLERANCE_DEG: f64 = 0.01;
/// Axes X_t, Y_t, Z_t of the IEC table top system in patient coordinates
/// (LPS) for a patient lying `position` (`M_pos`, a proper rotation): HFS
/// L, H, A; HFP R, H, P; FFS R, F, A; FFP L, F, P; HFDL A, H, R; HFDR P, H,
/// L; FFDL P, F, R; FFDR A, F, L. `None` for any other position (never a
/// guess).
pub fn patient_axes(position: &str) -> Option<[Vec3; 3]> {
    const L: Vec3 = Vec3::new(1.0, 0.0, 0.0);
    const R: Vec3 = Vec3::new(-1.0, 0.0, 0.0);
    const P: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    const A: Vec3 = Vec3::new(0.0, -1.0, 0.0);
    const H: Vec3 = Vec3::new(0.0, 0.0, 1.0);
    const F: Vec3 = Vec3::new(0.0, 0.0, -1.0);
    Some(match position.trim().to_ascii_uppercase().as_str() {
        "HFS" => [L, H, A],
        "HFP" => [R, H, P],
        "FFS" => [R, F, A],
        "FFP" => [L, F, P],
        "HFDL" => [A, H, R],
        "HFDR" => [P, H, L],
        "FFDL" => [P, F, R],
        "FFDR" => [A, F, L],
        _ => return None,
    })
}

/// Unit axes of a beam in patient coordinates (LPS).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeamAxes {
    /// X_b and Y_b of the beam limiting device system: the jaws and leaves
    /// move along them (the gantry's X and Y turned by the collimator angle,
    /// anticlockwise seen from the source).
    pub x: Vec3,
    pub y: Vec3,
    /// Z_b = Z_g: from the isocentre toward the source.
    pub z: Vec3,
    /// X_g and Y_g of the gantry system (Y_g toward the gantry stand).
    pub gantry_x: Vec3,
    pub gantry_y: Vec3,
}

/// Rotations of the table top, in degrees as written (absolute angles, PS3.3
/// C.8.8.14.6; a rotation direction never changes their sign): Patient
/// Support Angle θs and Table Top Eccentric Angle θe about the vertical
/// (anticlockwise seen from above), Table Top Pitch Angle ψt about X_t and
/// Table Top Roll Angle φt about the pitched Y_t (each clockwise seen from
/// the table top origin along its positive axis, pitch before roll: PS3.3
/// C.8.8.14.12, CP-1966). The pitch and roll turn with the support and the
/// eccentric rotation (they are applied after them).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TableTop {
    pub support: f64,
    pub eccentric: f64,
    pub pitch: f64,
    pub roll: f64,
}

impl TableTop {
    /// A level table top turned by `support` about the vertical, without
    /// eccentric rotation.
    pub const fn turned(support: f64) -> TableTop {
        TableTop {
            support,
            eccentric: 0.0,
            pitch: 0.0,
            roll: 0.0,
        }
    }
}

/// The axes of a beam at gantry angle `gantry`, beam limiting device angle
/// `collimator` and a level table top turned by `table` (patient support +
/// table top eccentric angles) in degrees, for a patient lying `position`:
/// `beam_axes_on` with `TableTop::turned(table)`, `Q_b = M_pos ·
/// R_z(−table) · R_y(gantry) · R_z(collimator)`. `None` for a position other
/// than the eight of `patient_axes`.
pub fn beam_axes(position: &str, gantry: f64, collimator: f64, table: f64) -> Option<BeamAxes> {
    beam_axes_on(position, gantry, collimator, TableTop::turned(table))
}

/// The axes of a beam at gantry angle `gantry` and beam limiting device angle
/// `collimator` (degrees) over the table top `table`, for a patient lying
/// `position` (IEC 61217, every rotation right-handed about its axis: gantry
/// clockwise seen from the foot of the table, collimator anticlockwise seen
/// from the source, support and eccentric anticlockwise seen from above,
/// pitch and roll as `TableTop` says):
/// `Q_b = M_pos · R_y(−φt) · R_x(−ψt) · R_z(−θe) · R_z(−θs) · R_y(gantry) ·
/// R_z(collimator)`, the table top chain support → eccentric → pitch → roll
/// transposed (a fixed vector seen from the table top). A rotation by
/// exactly 0° is skipped, so a level table top without eccentric rotation
/// gives the same bits as `M_pos · R_z(−θs) · …`. `None` for a position
/// other than the eight of `patient_axes`.
pub fn beam_axes_on(
    position: &str,
    gantry: f64,
    collimator: f64,
    table: TableTop,
) -> Option<BeamAxes> {
    let [xt, yt, zt] = patient_axes(position)?;
    let (sg, cg) = gantry.to_radians().sin_cos();
    let (sc, cc) = collimator.to_radians().sin_cos();
    // R_z(−angle) of (x, y, z).
    let turn = |angle: f64, (x, y, z): (f64, f64, f64)| {
        let (s, c) = angle.to_radians().sin_cos();
        (c * x + s * y, -s * x + c * y, z)
    };
    // R_x(−ψ) and R_y(−φ) of (x, y, z).
    let unpitch = |angle: f64, (x, y, z): (f64, f64, f64)| {
        let (s, c) = angle.to_radians().sin_cos();
        (x, c * y + s * z, -s * y + c * z)
    };
    let unroll = |angle: f64, (x, y, z): (f64, f64, f64)| {
        let (s, c) = angle.to_radians().sin_cos();
        (c * x - s * z, y, s * x + c * z)
    };
    // A vector of the IEC fixed system (x to the right of an observer at the
    // foot of the table facing the gantry, y toward the gantry, z up) in
    // patient coordinates: the support, the eccentric rotation, the pitch and
    // the roll turn the patient, so in table top coordinates the vector turns
    // the other way, in the reverse order, then M_pos.
    let to_patient = |x: f64, y: f64, z: f64| {
        let mut v = turn(table.support, (x, y, z));
        if table.eccentric != 0.0 {
            v = turn(table.eccentric, v);
        }
        if table.pitch != 0.0 {
            v = unpitch(table.pitch, v);
        }
        if table.roll != 0.0 {
            v = unroll(table.roll, v);
        }
        let (u, v, w) = v;
        xt.scale(u) + yt.scale(v) + zt.scale(w)
    };
    // Columns of R_y(gantry): the gantry system in the fixed one (gantry 0:
    // source above; 90: on the observer's right).
    let gantry_x = to_patient(cg, 0.0, -sg);
    let gantry_y = to_patient(0.0, 1.0, 0.0);
    let z = to_patient(sg, 0.0, cg);
    // R_z(collimator) about Z_g.
    Some(BeamAxes {
        x: gantry_x.scale(cc) + gantry_y.scale(sc),
        y: gantry_x.scale(-sc) + gantry_y.scale(cc),
        z,
        gantry_x,
        gantry_y,
    })
}

/// A beam placed in patient space at one of its control points.
#[derive(Debug, Clone, PartialEq)]
pub struct BeamFrame {
    pub axes: BeamAxes,
    /// Isocenter Position of the control point (LPS mm).
    pub isocenter: Vec3,
    /// `isocenter + sad · axes.z`.
    pub source: Vec3,
    /// Source-axis distance (mm): the beam's, else `DEFAULT_SAD_MM`
    /// (`sad_assumed`).
    pub sad: f64,
    pub sad_assumed: bool,
    /// The control point (the last one for a point beyond it).
    pub point: usize,
    /// Angles used (degrees): gantry, beam limiting device, and table top
    /// turn about the vertical (patient support + table top eccentric).
    pub gantry: f64,
    pub collimator: f64,
    pub couch: f64,
    /// Table top pitch and roll used (degrees as written; 0 when no control
    /// point of the beam gives them).
    pub pitch: f64,
    pub roll: f64,
    /// Angles no control point of the beam gives, taken as 0°:
    /// `"collimator"`, `"couch"`, `"eccentric"`, in that order (never
    /// `"eccentric"` for an ion beam: RT Ion Beams has no such angle).
    pub assumed_zero: Vec<&'static str>,
    /// Where the source of an ion beam is (`None` for any other beam).
    pub ion_source: Option<IonSource>,
}

/// Where the source of an ion beam lies (PS3.3 C.8.8.25: Virtual Source-Axis
/// Distances, X then Y of the gantry).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IonSource {
    /// Both virtual source-axis distances equal: the source there.
    Virtual,
    /// They differ (`[x, y]`): the source at their mean, an approximation
    /// of a drawing (said); spots in the isocentre plane stay exact.
    Mean([f64; 2]),
    /// None given: the axis drawn from `DEFAULT_SAD_MM` (`sad_assumed`), no
    /// beam's-eye view.
    Absent,
}

impl BeamFrame {
    /// Whether the beam can be looked from: not an ion beam without virtual
    /// source-axis distances.
    pub fn has_beam_eye(&self) -> bool {
        self.ion_source != Some(IonSource::Absent)
    }
}

/// Why a beam has no frame, in the order the rules apply.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameRefusal {
    /// A patient position other than the eight IEC ones (as written, trimmed;
    /// empty without a patient setup).
    UnknownPosition(String),
    /// No gantry angle at the control point.
    NoGantry,
    /// No isocentre at the control point.
    NoIsocenter,
    /// An angle some control point of the beam gives (readable or not) that
    /// this point has no value for (`ControlPoint::unknown_angles`: absent
    /// before the first point that gives it, or unreadable), or a value that
    /// is not a finite number: `"table_pitch"`, `"table_roll"`,
    /// `"gantry_pitch"`, `"collimator"`, `"couch"` or `"eccentric"`, the
    /// first in that order (`ControlPoint::frame_angles`). Never taken as 0°.
    UnknownAngle(&'static str),
    /// Gantry pitch beyond 0.01° (degrees, as written).
    GantryPitch(f64),
}

/// The frame of `beam` of `plan` at control point `point` (inherited values,
/// `Beam::points`), at the gantry angle of that point.
pub fn beam_frame(plan: &RtPlan, beam: &Beam, point: usize) -> Result<BeamFrame, FrameRefusal> {
    frame(plan, beam, point, None)
}

/// The frame of `beam` of `plan` at control point `point` but gantry angle
/// `gantry` (the fan of an arc between two control points).
pub fn beam_frame_at(
    plan: &RtPlan,
    beam: &Beam,
    point: usize,
    gantry: f64,
) -> Result<BeamFrame, FrameRefusal> {
    frame(plan, beam, point, Some(gantry))
}

/// Whether an angle (degrees) is beyond `LEVEL_TOLERANCE_DEG` of 0 (modulo
/// 360°).
pub(super) fn tilted(angle: f64) -> bool {
    ((angle + 180.0).rem_euclid(360.0) - 180.0).abs() > LEVEL_TOLERANCE_DEG
}

/// The frame at `point`, at `gantry` when given, else at the point's: the
/// rules in the order of `FrameRefusal`.
fn frame(
    plan: &RtPlan,
    beam: &Beam,
    point: usize,
    gantry: Option<f64>,
) -> Result<BeamFrame, FrameRefusal> {
    let position = plan.position_of(beam).unwrap_or_default();
    if patient_axes(position).is_none() {
        return Err(FrameRefusal::UnknownPosition(position.trim().to_owned()));
    }
    // The resolved control point (the last one beyond it); a beam built
    // without control points (tests, hand-made plans) has its summary.
    let summary;
    let (point, cp) = match beam.points.len() {
        0 => {
            summary = ControlPoint {
                gantry: beam.gantry_start,
                collimator: beam.collimator,
                couch: beam.couch,
                isocenter: beam.isocenter,
                ..ControlPoint::default()
            };
            (0, &summary)
        }
        n => (point.min(n - 1), &beam.points[point.min(n - 1)]),
    };
    let finite = |v: Option<f64>| v.filter(|v| v.is_finite());
    let gantry = finite(gantry.or(cp.gantry)).ok_or(FrameRefusal::NoGantry)?;
    let isocenter = cp.isocenter.ok_or(FrameRefusal::NoIsocenter)?;
    // Each angle: its value, else `None` when no point of the beam gives it
    // (level, or 0° said); one the beam gives but this point lacks, or a
    // value that is not a number, is unknown.
    let mut angles = [None; 6];
    for (slot, (name, value)) in angles.iter_mut().zip(cp.frame_angles()) {
        *slot = match value {
            Some(v) if v.is_finite() => Some(v),
            None if !cp.unknown_angles.contains(&name) => None,
            _ => return Err(FrameRefusal::UnknownAngle(name)),
        };
    }
    let [pitch, roll, gantry_pitch, collimator, couch, eccentric] = angles;
    // A table top pitch or roll no point gives: level.
    let (pitch, roll) = (pitch.unwrap_or(0.0), roll.unwrap_or(0.0));
    let gantry_pitch = gantry_pitch.unwrap_or(0.0);
    if tilted(gantry_pitch) {
        return Err(FrameRefusal::GantryPitch(gantry_pitch));
    }
    let mut assumed_zero = Vec::new();
    let mut angle = |value: Option<f64>, name| {
        value.unwrap_or_else(|| {
            assumed_zero.push(name);
            0.0
        })
    };
    let collimator = angle(collimator, "collimator");
    let support = angle(couch, "couch");
    // RT Ion Beams has no eccentric angle: never said assumed for an ion.
    let eccentric = match eccentric {
        None if beam.ion => 0.0,
        e => angle(e, "eccentric"),
    };
    let table = TableTop {
        support,
        eccentric,
        pitch,
        roll,
    };
    let axes = beam_axes_on(position, gantry, collimator, table)
        .ok_or_else(|| FrameRefusal::UnknownPosition(position.trim().to_owned()))?;
    let (given_sad, ion_source) = if beam.ion {
        match beam.ion_beam.as_ref().and_then(|i| i.virtual_sad) {
            Some([x, y]) if x == y => (Some(x), Some(IonSource::Virtual)),
            Some([x, y]) => (Some((x + y) / 2.0), Some(IonSource::Mean([x, y]))),
            None => (None, Some(IonSource::Absent)),
        }
    } else {
        (
            beam.source_axis_distance
                .filter(|d| d.is_finite() && *d > 0.0),
            None,
        )
    };
    let sad = given_sad.unwrap_or(DEFAULT_SAD_MM);
    Ok(BeamFrame {
        axes,
        isocenter,
        source: isocenter + axes.z.scale(sad),
        sad,
        sad_assumed: given_sad.is_none(),
        point,
        gantry,
        collimator,
        couch: table.support + table.eccentric,
        pitch,
        roll,
        assumed_zero,
        ion_source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtplan::devices::tests::{angle, beam_of};
    use crate::rtplan::{
        PatientSetup, RtPlanContext, decode_rtplan, encode_rtplan, source_direction,
    };
    use crate::seg::encode::Element;
    use dicom_core::Tag;
    use dicom_dictionary_std::tags;

    const L: Vec3 = Vec3::new(1.0, 0.0, 0.0);
    const R: Vec3 = Vec3::new(-1.0, 0.0, 0.0);
    const P: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    const A: Vec3 = Vec3::new(0.0, -1.0, 0.0);
    const H: Vec3 = Vec3::new(0.0, 0.0, 1.0);
    const F: Vec3 = Vec3::new(0.0, 0.0, -1.0);
    const POSITIONS: [&str; 8] = ["HFS", "HFP", "FFS", "FFP", "HFDL", "HFDR", "FFDL", "FFDR"];

    fn near(a: Vec3, b: Vec3, tolerance: f64) -> bool {
        (a - b).norm() <= tolerance
    }

    #[track_caller]
    fn assert_near(a: Vec3, b: Vec3, tolerance: f64) {
        assert!(near(a, b, tolerance), "{a:?} ≠ {b:?} (± {tolerance})");
    }

    /// Uniform draws in [0, 1) (the generator of the camera tests).
    fn draws(seed: u64) -> impl FnMut() -> f64 {
        let mut s = seed;
        move || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 33) as f64 / (1u64 << 31) as f64
        }
    }

    /// `source_direction` as it was written before `beam_axes` (copied).
    fn source_direction_before(position: &str, gantry: f64, couch: f64) -> Option<Vec3> {
        let (g, c) = (gantry.to_radians(), couch.to_radians());
        let (fx, fy, fz) = (g.sin(), 0.0, g.cos());
        let (x, y, z) = (
            c.cos() * fx + c.sin() * fy,
            -c.sin() * fx + c.cos() * fy,
            fz,
        );
        let (l, p, s) = match position.trim().to_ascii_uppercase().as_str() {
            "HFS" => (x, -z, y),
            "HFP" => (-x, z, y),
            "FFS" => (-x, -z, -y),
            "FFP" => (x, z, -y),
            "HFDL" => (-z, -x, y),
            "HFDR" => (z, x, y),
            "FFDL" => (-z, x, -y),
            "FFDR" => (z, -x, -y),
            _ => return None,
        };
        Some(Vec3::new(l, p, s))
    }

    #[test]
    fn patient_axes_of_the_eight_positions() {
        let table = [
            ("HFS", [L, H, A]),
            ("HFP", [R, H, P]),
            ("FFS", [R, F, A]),
            ("FFP", [L, F, P]),
            ("HFDL", [A, H, R]),
            ("HFDR", [P, H, L]),
            ("FFDL", [P, F, R]),
            ("FFDR", [A, F, L]),
        ];
        for (position, columns) in table {
            let m = patient_axes(position).unwrap();
            assert_eq!(m, columns, "{position}");
            // A proper rotation: determinant +1.
            assert_eq!(m[0].cross(m[1]).dot(m[2]), 1.0, "{position}");
        }
        assert_eq!(patient_axes(" hfs "), Some([L, H, A]));
        for other in ["SITTING", "", "HFSX", "XXX"] {
            assert_eq!(patient_axes(other), None, "{other}");
        }
    }

    #[test]
    fn source_direction_is_the_z_column() {
        let mut next = draws(2026);
        for k in 0..1000 {
            let position = POSITIONS[k % 8];
            let gantry = next() * 1080.0 - 360.0;
            let collimator = next() * 720.0 - 360.0;
            let couch = next() * 360.0 - 180.0;
            let z = beam_axes(position, gantry, collimator, couch).unwrap().z;
            let before = source_direction_before(position, gantry, couch).unwrap();
            let now = source_direction(position, gantry, TableTop::turned(couch)).unwrap();
            assert_near(z, before, 1e-12);
            assert_near(z, now, 1e-12);
        }
        assert!(beam_axes("SITTING", 0.0, 0.0, 0.0).is_none());
        assert_eq!(
            source_direction("SITTING", 0.0, TableTop::turned(0.0)),
            None
        );
    }

    #[test]
    fn axes_are_proper_rotations() {
        let mut next = draws(61217);
        for k in 0..1000 {
            let position = POSITIONS[k % 8];
            let (g, c, t) = (
                next() * 720.0 - 360.0,
                next() * 720.0 - 360.0,
                next() * 720.0 - 360.0,
            );
            let a = beam_axes(position, g, c, t).unwrap();
            for (u, v) in [(a.x, a.y), (a.gantry_x, a.gantry_y)] {
                for (i, w) in [u, v, a.z].iter().enumerate() {
                    assert!((w.norm() - 1.0).abs() < 1e-12, "{position} {i}");
                }
                assert!(u.dot(v).abs() < 1e-12);
                assert!(u.dot(a.z).abs() < 1e-12 && v.dot(a.z).abs() < 1e-12);
                assert_near(u.cross(v), a.z, 1e-12);
            }
            // The collimator turns X_b, Y_b about Z_g by c.
            let (s, cs) = c.to_radians().sin_cos();
            assert_near(a.x, a.gantry_x.scale(cs) + a.gantry_y.scale(s), 1e-12);
        }
    }

    /// The seed's plan: HFS, isocentre (0, 0, 64), source-axis distance
    /// 1000, « AP » (gantry 0), « LAT G » (gantry 90, collimator 90) and
    /// « Arc » (181° → 179° clockwise), read back from its file.
    fn seed_plan() -> RtPlan {
        let beam = |number, name: &str, gantry: (f64, f64), direction: &str, collimator| Beam {
            number: Some(number),
            name: name.into(),
            kind: "STATIC".into(),
            radiation: "PHOTON".into(),
            machine: "OxideLinac".into(),
            patient_setup: Some(1),
            source_axis_distance: Some(1000.0),
            energy: Some(6.0),
            gantry_start: Some(gantry.0),
            gantry_stop: Some(gantry.1),
            gantry_direction: direction.into(),
            collimator: Some(collimator),
            couch: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ..Beam::default()
        };
        let plan = RtPlan {
            sop_uid: "1.2.9.3".into(),
            patient_setups: vec![PatientSetup {
                number: Some(1),
                position: "HFS".into(),
            }],
            beams: vec![
                beam(1, "AP", (0.0, 0.0), "NONE", 0.0),
                beam(2, "LAT G", (90.0, 90.0), "NONE", 90.0),
                beam(3, "Arc", (181.0, 179.0), "CW", 0.0),
            ],
            ..RtPlan::default()
        };
        decode_rtplan(&encode_rtplan(&plan, &RtPlanContext::default()).unwrap()).unwrap()
    }

    /// The point `(x, y)` of the isocentre plane, and where the line from the
    /// source through it is 2000 mm from the source.
    fn corner(f: &BeamFrame, x: f64, y: f64) -> (Vec3, Vec3) {
        let c = f.isocenter + f.axes.x.scale(x) + f.axes.y.scale(y);
        (c, f.source + (c - f.source).scale(2000.0 / f.sad))
    }

    #[test]
    fn beam_frames_of_the_seed() {
        let plan = seed_plan();
        let iso = Vec3::new(0.0, 0.0, 64.0);
        // AP: source anterior, X_b toward the patient's left, Y_b the head.
        let ap = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        assert_near(ap.source, Vec3::new(0.0, -1000.0, 64.0), 1e-6);
        assert_near(ap.axes.x, L, 1e-12);
        assert_near(ap.axes.y, H, 1e-12);
        assert_near(ap.axes.z, A, 1e-12);
        assert_eq!((ap.isocenter, ap.sad, ap.sad_assumed), (iso, 1000.0, false));
        assert_eq!(
            (ap.point, ap.gantry, ap.collimator, ap.couch),
            (0, 0.0, 0.0, 0.0)
        );
        // The writer gives the table top angles: nothing is assumed.
        assert!(ap.assumed_zero.is_empty(), "{:?}", ap.assumed_zero);
        for (x, y, at_iso, far) in [
            (-40.0, -40.0, (-40.0, 0.0, 24.0), (-80.0, 1000.0, -16.0)),
            (40.0, -40.0, (40.0, 0.0, 24.0), (80.0, 1000.0, -16.0)),
            (40.0, 32.5, (40.0, 0.0, 96.5), (80.0, 1000.0, 129.0)),
            (-40.0, 32.5, (-40.0, 0.0, 96.5), (-80.0, 1000.0, 129.0)),
        ] {
            let (c, d) = corner(&ap, x, y);
            assert_near(c, Vec3::new(at_iso.0, at_iso.1, at_iso.2), 1e-6);
            assert_near(d, Vec3::new(far.0, far.1, far.2), 1e-6);
        }
        // The second control point inherits everything.
        assert_eq!(
            beam_frame(&plan, &plan.beams[0], 1).unwrap().source,
            ap.source
        );
        // LAT G (collimator 90): from the patient's left, X_b toward the
        // head, Y_b anterior.
        let lat = beam_frame(&plan, &plan.beams[1], 0).unwrap();
        assert_near(lat.source, Vec3::new(1000.0, 0.0, 64.0), 1e-6);
        assert_near(lat.axes.gantry_x, P, 1e-12);
        assert_near(lat.axes.gantry_y, H, 1e-12);
        assert_near(lat.axes.x, H, 1e-12);
        assert_near(lat.axes.y, A, 1e-12);
        assert_eq!((lat.gantry, lat.collimator), (90.0, 90.0));
        for (x, y, at_iso, far) in [
            (-50.0, -30.0, (0.0, 30.0, 14.0), (-1000.0, 60.0, -36.0)),
            (50.0, -30.0, (0.0, 30.0, 114.0), (-1000.0, 60.0, 164.0)),
            (-50.0, 70.0, (0.0, -70.0, 14.0), (-1000.0, -140.0, -36.0)),
            (50.0, 70.0, (0.0, -70.0, 114.0), (-1000.0, -140.0, 164.0)),
        ] {
            let (c, d) = corner(&lat, x, y);
            assert_near(c, Vec3::new(at_iso.0, at_iso.1, at_iso.2), 1e-6);
            assert_near(d, Vec3::new(far.0, far.1, far.2), 1e-6);
        }
        // Arc, point 0 (gantry 181): posterior, barely on the right.
        let arc = &plan.beams[2];
        assert_eq!(arc.points.len(), 37);
        let first = beam_frame(&plan, arc, 0).unwrap();
        assert_near(first.source, Vec3::new(-17.452406, 999.847695, 64.0), 1e-6);
        assert_near(
            first.axes.gantry_x,
            Vec3::new(-0.999848, -0.017452, 0.0),
            1e-6,
        );
        assert_near(first.axes.x, first.axes.gantry_x, 1e-12);
        assert_near(first.axes.y, H, 1e-12);
        // Point 18: 181 + 358 × 18 / 36 = 360 ≡ 0, the frame of AP.
        let middle = beam_frame(&plan, arc, 18).unwrap();
        assert!(middle.gantry.abs() < 1e-9);
        assert_near(middle.source, ap.source, 1e-6);
        assert_near(middle.axes.x, ap.axes.x, 1e-9);
        assert_near(middle.axes.y, ap.axes.y, 1e-9);
        for (x, y, at_iso, far) in [
            (-40.0, -40.0, (-40.0, 0.0, 24.0), (-80.0, 1000.0, -16.0)),
            (40.0, 40.0, (40.0, 0.0, 104.0), (80.0, 1000.0, 144.0)),
        ] {
            let (c, d) = corner(&middle, x, y);
            assert_near(c, Vec3::new(at_iso.0, at_iso.1, at_iso.2), 1e-3);
            assert_near(d, Vec3::new(far.0, far.1, far.2), 1e-3);
        }
        // The last point is 179°; a point beyond it is the last one.
        let last = beam_frame(&plan, arc, 36).unwrap();
        assert_eq!(last.gantry, 179.0);
        assert_eq!(beam_frame(&plan, arc, 99).unwrap(), last);
    }

    /// A photon beam of an HFS plan whose only control point is `point`.
    fn one_point(point: ControlPoint) -> (RtPlan, Beam) {
        let plan = RtPlan {
            patient_setups: vec![PatientSetup {
                number: Some(1),
                position: "HFS".into(),
            }],
            ..RtPlan::default()
        };
        let beam = Beam {
            number: Some(1),
            radiation: "PHOTON".into(),
            patient_setup: Some(1),
            source_axis_distance: Some(1000.0),
            points: vec![point],
            ..Beam::default()
        };
        (plan, beam)
    }

    /// A control point at the isocentre (0, 0, 64), every angle given.
    fn level(gantry: f64, collimator: f64, couch: f64) -> ControlPoint {
        ControlPoint {
            gantry: Some(gantry),
            collimator: Some(collimator),
            couch: Some(couch),
            eccentric: Some(0.0),
            table_pitch: Some(0.0),
            table_roll: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ..ControlPoint::default()
        }
    }

    fn axes_of(point: ControlPoint) -> BeamAxes {
        let (plan, beam) = one_point(point);
        beam_frame(&plan, &beam, 0).unwrap().axes
    }

    #[test]
    fn couch_and_collimator_senses() {
        // Gantry 90 with the couch at 90 (anticlockwise seen from above):
        // the source goes to the feet.
        let a = axes_of(level(90.0, 0.0, 90.0));
        assert_near(a.z, F, 1e-12);
        assert_near(a.x, P, 1e-12);
        assert_near(a.y, L, 1e-12);
        // Collimator 30, anticlockwise seen from the source (right = X_g = L,
        // up = Y_g = H): Y_b is 30° from the top toward the left.
        let a = axes_of(level(0.0, 30.0, 0.0));
        assert_near(a.x, Vec3::new(0.866025, 0.0, 0.5), 1e-6);
        assert_near(a.y, Vec3::new(-0.5, 0.0, 0.866025), 1e-6);
        assert_near(a.gantry_x, L, 1e-12);
        assert_near(a.gantry_y, H, 1e-12);
        // Support 60 + eccentric 30 = support 90.
        let turned = axes_of(ControlPoint {
            eccentric: Some(30.0),
            ..level(90.0, 15.0, 60.0)
        });
        let straight = axes_of(level(90.0, 15.0, 90.0));
        for (u, v) in [
            (turned.x, straight.x),
            (turned.y, straight.y),
            (turned.z, straight.z),
        ] {
            assert_near(u, v, 1e-12);
        }
        let (plan, beam) = one_point(ControlPoint {
            eccentric: Some(30.0),
            ..level(90.0, 15.0, 60.0)
        });
        assert_eq!(beam_frame(&plan, &beam, 0).unwrap().couch, 90.0);
    }

    #[test]
    fn refusals_come_in_order() {
        let frame = |plan: &RtPlan, beam: &Beam| beam_frame(plan, beam, 0);
        // The patient position first (an ion beam is no longer refused).
        let (mut plan, beam) = one_point(ControlPoint::default());
        plan.patient_setups[0].position = "SITTING".into();
        let ion = Beam {
            ion: true,
            radiation: "PROTON".into(),
            ..beam.clone()
        };
        assert_eq!(
            frame(&plan, &ion),
            Err(FrameRefusal::UnknownPosition("SITTING".into()))
        );
        assert_eq!(
            frame(&plan, &beam),
            Err(FrameRefusal::UnknownPosition("SITTING".into()))
        );
        let no_setup = RtPlan::default();
        assert_eq!(
            frame(&no_setup, &beam),
            Err(FrameRefusal::UnknownPosition(String::new()))
        );
        // Then the gantry, absent from every point.
        let tilted = ControlPoint {
            table_pitch: Some(1.5),
            gantry_pitch: Some(2.0),
            ..ControlPoint::default()
        };
        let (plan, beam) = one_point(tilted.clone());
        assert_eq!(frame(&plan, &beam), Err(FrameRefusal::NoGantry));
        assert_eq!(
            beam_frame_at(&plan, &beam, 0, f64::NAN),
            Err(FrameRefusal::NoGantry)
        );
        let no_points = Beam {
            points: Vec::new(),
            ..beam.clone()
        };
        assert_eq!(frame(&plan, &no_points), Err(FrameRefusal::NoGantry));
        // Then the isocentre.
        let (plan, beam) = one_point(ControlPoint {
            gantry: Some(0.0),
            ..tilted.clone()
        });
        assert_eq!(frame(&plan, &beam), Err(FrameRefusal::NoIsocenter));
        assert_eq!(
            beam_frame_at(&plan, &beam, 0, 90.0),
            Err(FrameRefusal::NoIsocenter)
        );
        // Then the gantry pitch, the table top tilted or not.
        let at = |point: ControlPoint| {
            let (plan, beam) = one_point(point);
            frame(&plan, &beam)
        };
        let with_iso = ControlPoint {
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            gantry: Some(0.0),
            ..tilted
        };
        assert_eq!(at(with_iso.clone()), Err(FrameRefusal::GantryPitch(2.0)));
        let level_table = ControlPoint {
            table_pitch: Some(0.0),
            table_roll: Some(0.0),
            ..with_iso.clone()
        };
        assert_eq!(at(level_table.clone()), Err(FrameRefusal::GantryPitch(2.0)));
        // Within 0.01° the gantry is level.
        let fine = at(ControlPoint {
            gantry_pitch: Some(-0.005),
            ..level_table
        })
        .unwrap();
        assert_near(fine.source, Vec3::new(0.0, -1000.0, 64.0), 1e-9);
    }

    #[test]
    fn assumed_values_are_said() {
        // No source-axis distance, collimator nor couch: 1000 mm and 0°, said.
        let (plan, mut beam) = one_point(ControlPoint {
            collimator: None,
            couch: None,
            ..level(90.0, 0.0, 0.0)
        });
        beam.source_axis_distance = None;
        let f = beam_frame(&plan, &beam, 0).unwrap();
        assert_eq!((f.sad, f.sad_assumed), (DEFAULT_SAD_MM, true));
        assert_eq!((f.collimator, f.couch), (0.0, 0.0));
        assert_eq!(f.assumed_zero, ["collimator", "couch"]);
        assert_near(f.source, Vec3::new(1000.0, 0.0, 64.0), 1e-9);
        // A source-axis distance that is not a distance is not one.
        beam.source_axis_distance = Some(0.0);
        assert!(beam_frame(&plan, &beam, 0).unwrap().sad_assumed);
        // Nothing but the gantry and the isocentre: three angles assumed.
        let (plan, beam) = one_point(ControlPoint {
            gantry: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ..ControlPoint::default()
        });
        let f = beam_frame(&plan, &beam, 0).unwrap();
        assert_eq!(f.assumed_zero, ["collimator", "couch", "eccentric"]);
        assert!(!f.sad_assumed);
        // Everything given: nothing assumed.
        let (plan, beam) = one_point(level(0.0, 0.0, 0.0));
        assert!(beam_frame(&plan, &beam, 0).unwrap().assumed_zero.is_empty());
        // A beam built without control points: its summary.
        let summary = Beam {
            points: Vec::new(),
            gantry_start: Some(90.0),
            collimator: Some(0.0),
            couch: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ..beam
        };
        let f = beam_frame(&plan, &summary, 3).unwrap();
        assert_eq!((f.point, f.assumed_zero), (0, vec!["eccentric"]));
        assert_near(f.source, Vec3::new(1000.0, 0.0, 64.0), 1e-9);
    }

    /// An HFS photon beam read back from a file, with one control point per
    /// element list of `points` (no beam limiting device).
    fn decoded(points: Vec<Vec<Element>>) -> (RtPlan, Beam) {
        let mut beam = beam_of(Vec::new(), points);
        beam.patient_setup = Some(1);
        beam.source_axis_distance = Some(1000.0);
        (one_point(ControlPoint::default()).0, beam)
    }

    /// The gantry and the isocentre of a first control point, and `angles`.
    fn first(angles: &[(Tag, &str)]) -> Vec<Element> {
        let mut e = vec![
            angle(tags::GANTRY_ANGLE, "0"),
            angle(tags::ISOCENTER_POSITION, "0\\0\\64"),
        ];
        e.extend(angles.iter().map(|&(tag, value)| angle(tag, value)));
        e
    }

    fn unknown<T>(name: &'static str) -> Result<T, FrameRefusal> {
        Err(FrameRefusal::UnknownAngle(name))
    }

    #[test]
    fn angles_the_beam_gives_are_never_assumed() {
        use tags::{BEAM_LIMITING_DEVICE_ANGLE as COLLIMATOR, PATIENT_SUPPORT_ANGLE as COUCH};
        let eccentric = (tags::TABLE_TOP_ECCENTRIC_ANGLE, "0");
        // No couch at the first point, 90° at the second: unknown at the
        // first (the 2D summary takes 90), never 0.
        let (plan, beam) = decoded(vec![
            first(&[(COLLIMATOR, "0"), eccentric]),
            vec![angle(COUCH, "90")],
        ]);
        assert_eq!(beam.couch, Some(90.0));
        assert_eq!(beam.points[0].unknown_angles, ["couch"]);
        assert!(beam.points[1].unknown_angles.is_empty());
        assert_eq!(beam_frame(&plan, &beam, 0), unknown("couch"));
        assert_eq!(beam_frame_at(&plan, &beam, 0, 45.0), unknown("couch"));
        let f = beam_frame(&plan, &beam, 1).unwrap();
        assert_eq!((f.couch, f.assumed_zero.len()), (90.0, 0));
        // A collimator of 90°, then unreadable, then inherited from the
        // unreadable value, then given again: never a field turned by 90°.
        let (plan, beam) = decoded(vec![
            first(&[(COLLIMATOR, "90"), (COUCH, "0"), eccentric]),
            vec![angle(COLLIMATOR, "x")],
            vec![angle(tags::CUMULATIVE_METERSET_WEIGHT, "1")],
            vec![angle(COLLIMATOR, "15")],
        ]);
        let collimators: Vec<Result<f64, FrameRefusal>> = (0..4)
            .map(|k| beam_frame(&plan, &beam, k).map(|f| f.collimator))
            .collect();
        assert_eq!(
            collimators,
            [
                Ok(90.0),
                unknown("collimator"),
                unknown("collimator"),
                Ok(15.0)
            ]
        );
        // Angles no point gives: 0°, said.
        let (plan, beam) = decoded(vec![first(&[]), vec![angle(tags::GANTRY_ANGLE, "10")]]);
        assert!(beam.points.iter().all(|p| p.unknown_angles.is_empty()));
        for k in 0..2 {
            let f = beam_frame(&plan, &beam, k).unwrap();
            assert_eq!(f.assumed_zero, ["collimator", "couch", "eccentric"]);
        }
        // A hand-made value that is not a number is not 0 either.
        let (plan, beam) = one_point(ControlPoint {
            collimator: Some(f64::NAN),
            ..level(0.0, 0.0, 0.0)
        });
        assert_eq!(beam_frame(&plan, &beam, 0), unknown("collimator"));
    }

    #[test]
    fn unreadable_tilts_are_refused() {
        let frames = |points| {
            let (plan, beam) = decoded(points);
            (0..beam.points.len())
                .map(|k| beam_frame(&plan, &beam, k).map(|f| f.point))
                .collect::<Vec<_>>()
        };
        // A table top pitch that is not a number: never level.
        assert_eq!(
            frames(vec![first(&[(tags::TABLE_TOP_PITCH_ANGLE, "abc")])]),
            [unknown("table_pitch")]
        );
        // A roll level at the first point, unreadable at the second.
        assert_eq!(
            frames(vec![
                first(&[(tags::TABLE_TOP_ROLL_ANGLE, "0")]),
                vec![angle(tags::TABLE_TOP_ROLL_ANGLE, "NaN")],
            ]),
            [Ok(0), unknown("table_roll")]
        );
        // A gantry pitch the second point gives: unknown at the first.
        assert_eq!(
            frames(vec![first(&[]), vec![angle(tags::GANTRY_PITCH_ANGLE, "0")],]),
            [unknown("gantry_pitch"), Ok(1)]
        );
        // Absent from every point: level.
        assert_eq!(frames(vec![first(&[]), Vec::new()]), [Ok(0), Ok(1)]);
        // A hand-made tilt that is not a number.
        let (plan, beam) = one_point(ControlPoint {
            table_roll: Some(f64::INFINITY),
            ..level(0.0, 0.0, 0.0)
        });
        assert_eq!(beam_frame(&plan, &beam, 0), unknown("table_roll"));
    }

    #[test]
    fn frame_at_a_fan_gantry() {
        let plan = seed_plan();
        let arc = &plan.beams[2];
        let f = beam_frame_at(&plan, arc, 0, 90.0).unwrap();
        assert_near(f.source, Vec3::new(1000.0, 0.0, 64.0), 1e-9);
        assert_eq!((f.point, f.gantry), (0, 90.0));
        assert_eq!(f.axes, beam_axes("HFS", 90.0, 0.0, 0.0).unwrap());
        // At a point's own gantry, the point's frame.
        assert_eq!(
            beam_frame_at(&plan, arc, 18, arc.points[18].gantry.unwrap()),
            beam_frame(&plan, arc, 18)
        );
    }

    /// `beam_axes` as it was written before the table top chain (copied):
    /// `M_pos · R_z(−table) · R_y(gantry) · R_z(collimator)`.
    fn beam_axes_before(position: &str, gantry: f64, collimator: f64, table: f64) -> BeamAxes {
        let [xt, yt, zt] = patient_axes(position).unwrap();
        let (sg, cg) = gantry.to_radians().sin_cos();
        let (sc, cc) = collimator.to_radians().sin_cos();
        let (st, ct) = table.to_radians().sin_cos();
        let to_patient = |x: f64, y: f64, z: f64| {
            let (u, v) = (ct * x + st * y, -st * x + ct * y);
            xt.scale(u) + yt.scale(v) + zt.scale(z)
        };
        let gantry_x = to_patient(cg, 0.0, -sg);
        let gantry_y = to_patient(0.0, 1.0, 0.0);
        let z = to_patient(sg, 0.0, cg);
        BeamAxes {
            x: gantry_x.scale(cc) + gantry_y.scale(sc),
            y: gantry_x.scale(-sc) + gantry_y.scale(cc),
            z,
            gantry_x,
            gantry_y,
        }
    }

    /// A table top from its support, eccentric, pitch and roll angles.
    fn top(support: f64, eccentric: f64, pitch: f64, roll: f64) -> TableTop {
        TableTop {
            support,
            eccentric,
            pitch,
            roll,
        }
    }

    /// The source direction Z_b (isocentre → source) of the reference chain
    /// written from the standards (`target/probe/bf16/chain_reference.py`,
    /// `.out`: « isocentre -> source Zb »).
    fn source_of(position: &str, gantry: f64, collimator: f64, table: TableTop) -> BeamAxes {
        beam_axes_on(position, gantry, collimator, table).unwrap()
    }

    #[test]
    fn a_level_table_gives_the_same_axes() {
        // Bit for bit the formula before the table top chain: the seed's
        // plans do not change.
        let mut next = draws(1966);
        for k in 0..1000 {
            let position = POSITIONS[k % 8];
            let (g, c, t) = (
                next() * 720.0 - 360.0,
                next() * 720.0 - 360.0,
                next() * 720.0 - 360.0,
            );
            let before = beam_axes_before(position, g, c, t);
            assert_eq!(beam_axes(position, g, c, t).unwrap(), before);
            assert_eq!(source_of(position, g, c, top(t, 0.0, 0.0, 0.0)), before);
        }
        // Through `beam_frame`: a point that gives a level table top.
        let (plan, beam) = one_point(level(37.0, -12.0, 21.0));
        let f = beam_frame(&plan, &beam, 0).unwrap();
        assert_eq!(f.axes, beam_axes_before("HFS", 37.0, -12.0, 21.0));
        assert_eq!((f.pitch, f.roll), (0.0, 0.0));
    }

    #[test]
    fn pitch_tilts_the_beam_about_the_lateral_axis() {
        // Case 1: HFS, gantry 0, pitch 3° (the head end raised, C.8.8.14.12):
        // the source stays vertically above the isocentre, so in patient
        // coordinates it leans toward the head (Z_b has a +S part).
        let a = source_of("HFS", 0.0, 0.0, top(0.0, 0.0, 3.0, 0.0));
        assert_near(a.z, Vec3::new(0.0, -0.998629534755, 0.052335956243), 1e-9);
        // The lateral axis does not move.
        assert_near(a.gantry_x, L, 1e-12);
    }

    #[test]
    fn roll_tilts_the_beam_about_the_longitudinal_axis() {
        // Case 2: HFS, gantry 90 (source on the patient's left), roll −2°.
        let a = source_of("HFS", 90.0, 0.0, top(0.0, 0.0, 0.0, -2.0));
        assert_near(a.z, Vec3::new(0.999390827019, 0.034899496703, 0.0), 1e-9);
        // The longitudinal axis does not move.
        assert_near(a.gantry_y, H, 1e-12);
    }

    #[test]
    fn pitch_comes_before_roll() {
        // Case 3: HFS, gantry 90, support 20, pitch 3, roll −2, collimator
        // 15: the roll is about the pitched Y_t (pitch first, CP-1966).
        let a = source_of("HFS", 90.0, 15.0, top(20.0, 0.0, 3.0, -2.0));
        assert_near(
            a.z,
            Vec3::new(0.939744884721, 0.014905752432, -0.341551416606),
            1e-9,
        );
        assert_near(
            a.x,
            Vec3::new(0.054359052399, 0.97982469088, 0.192324383695),
            1e-9,
        );
        assert_near(
            a.y,
            Vec3::new(0.337527250846, -0.199302267137, 0.9199749786),
            1e-9,
        );
        // Source → isocentre of case 3 for the eight positions.
        let expected = [
            ("HFS", (-0.939744884721, -0.014905752432, 0.341551416606)),
            ("HFP", (0.939744884721, 0.014905752432, 0.341551416606)),
            ("FFS", (0.939744884721, -0.014905752432, -0.341551416606)),
            ("FFP", (-0.939744884721, 0.014905752432, -0.341551416606)),
            ("HFDL", (-0.014905752432, 0.939744884721, 0.341551416606)),
            ("HFDR", (0.014905752432, -0.939744884721, 0.341551416606)),
            ("FFDL", (-0.014905752432, -0.939744884721, -0.341551416606)),
            ("FFDR", (0.014905752432, 0.939744884721, -0.341551416606)),
        ];
        for (position, (x, y, z)) in expected {
            let a = source_of(position, 90.0, 15.0, top(20.0, 0.0, 3.0, -2.0));
            assert_near(-a.z, Vec3::new(x, y, z), 1e-9);
        }
        // Roll first would be another beam (1.8e-3 away).
        let [xt, yt, zt] = patient_axes("HFS").unwrap();
        let rolled_first = {
            // R_x(−ψ) · R_y(−φ) of the support-turned gantry source.
            let (sg, cg) = 90f64.to_radians().sin_cos();
            let (ss, cs) = 20f64.to_radians().sin_cos();
            let (x, y, z) = (cs * sg, -ss * sg, cg);
            let (sr, cr) = (-2f64).to_radians().sin_cos();
            let (x, z) = (cr * x - sr * z, sr * x + cr * z);
            let (sp, cp) = 3f64.to_radians().sin_cos();
            let (y, z) = (cp * y + sp * z, -sp * y + cp * z);
            xt.scale(x) + yt.scale(y) + zt.scale(z)
        };
        assert!((rolled_first - a.z).norm() > 1e-3);
    }

    #[test]
    fn the_tilt_turns_with_the_support() {
        // Case 4: HFS, gantry 0, support 90, pitch 3: the pitch is about the
        // table top's own X_t, turned with the support, so the source leans
        // as in case 1 (a tilt applied before the support would lean it
        // sideways).
        let a = source_of("HFS", 0.0, 0.0, top(90.0, 0.0, 3.0, 0.0));
        assert_near(a.z, Vec3::new(0.0, -0.998629534755, 0.052335956243), 1e-9);
    }

    #[test]
    fn eccentric_and_support_compose() {
        // Parallel axes: support 10 then eccentric 15 is support 25, tilted
        // or not (the former addition).
        let mut next = draws(2007);
        for k in 0..500 {
            let position = POSITIONS[k % 8];
            let (g, c, s, e) = (
                next() * 720.0 - 360.0,
                next() * 720.0 - 360.0,
                next() * 720.0 - 360.0,
                next() * 720.0 - 360.0,
            );
            let (p, r) = (next() * 20.0 - 10.0, next() * 20.0 - 10.0);
            let composed = source_of(position, g, c, top(s, e, p, r));
            let added = source_of(position, g, c, top(s + e, 0.0, p, r));
            for (u, v) in [
                (composed.x, added.x),
                (composed.y, added.y),
                (composed.z, added.z),
                (composed.gantry_x, added.gantry_x),
                (composed.gantry_y, added.gantry_y),
            ] {
                assert_near(u, v, 1e-12);
            }
            let level = beam_axes_before(position, g, c, s + e);
            assert_near(
                source_of(position, g, c, top(s, e, 0.0, 0.0)).z,
                level.z,
                1e-12,
            );
        }
        let a = source_of("HFS", 30.0, 0.0, top(10.0, 15.0, 3.0, -2.0));
        let b = source_of("HFS", 30.0, 0.0, top(25.0, 0.0, 3.0, -2.0));
        assert_near(a.z, b.z, 1e-12);
    }

    #[test]
    fn tilted_axes_are_proper_rotations() {
        let mut next = draws(1217);
        for k in 0..1000 {
            let position = POSITIONS[k % 8];
            let mut angle = || next() * 720.0 - 360.0;
            let (g, c) = (angle(), angle());
            let table = top(angle(), angle(), angle(), angle());
            let a = source_of(position, g, c, table);
            for (u, v) in [(a.x, a.y), (a.gantry_x, a.gantry_y)] {
                for w in [u, v, a.z] {
                    assert!((w.norm() - 1.0).abs() < 1e-12);
                }
                assert!(u.dot(v).abs() < 1e-12);
                assert_near(u.cross(v), a.z, 1e-12);
            }
        }
    }

    #[test]
    fn tilted_table_is_no_longer_refused() {
        // A pitch and a roll read back from a file: the frame turns with them.
        let (plan, beam) = decoded(vec![first(&[
            (tags::GANTRY_ANGLE, "90"),
            (tags::BEAM_LIMITING_DEVICE_ANGLE, "15"),
            (tags::PATIENT_SUPPORT_ANGLE, "20"),
            (tags::TABLE_TOP_ECCENTRIC_ANGLE, "0"),
            (tags::TABLE_TOP_PITCH_ANGLE, "3"),
            (tags::TABLE_TOP_ROLL_ANGLE, "-2"),
        ])]);
        let f = beam_frame(&plan, &beam, 0).unwrap();
        assert_eq!(
            (f.gantry, f.collimator, f.couch, f.pitch, f.roll),
            (90.0, 15.0, 20.0, 3.0, -2.0)
        );
        assert!(f.assumed_zero.is_empty());
        let z = Vec3::new(0.939744884721, 0.014905752432, -0.341551416606);
        assert_near(f.axes.z, z, 1e-9);
        assert_near(f.source, Vec3::new(0.0, 0.0, 64.0) + z.scale(1000.0), 1e-6);
        // At a fan gantry too.
        let fan = beam_frame_at(&plan, &beam, 0, 0.0).unwrap();
        assert_eq!(
            fan.axes,
            source_of("HFS", 0.0, 15.0, top(20.0, 0.0, 3.0, -2.0))
        );
        // Hand-made, beyond the former 0.01° tolerance: drawn as written.
        let (plan, beam) = one_point(ControlPoint {
            table_pitch: Some(1.5),
            table_roll: Some(359.995),
            ..level(0.0, 0.0, 0.0)
        });
        let f = beam_frame(&plan, &beam, 0).unwrap();
        assert_eq!((f.pitch, f.roll), (1.5, 359.995));
        assert_eq!(
            f.axes,
            source_of("HFS", 0.0, 0.0, top(0.0, 0.0, 1.5, 359.995))
        );
    }

    #[test]
    fn rotation_directions_do_not_change_the_tilts() {
        // The angles are absolute (C.8.8.14.6): CW, CC or NONE only say how
        // the table moves toward the next point.
        use crate::seg::encode::text;
        use dicom_core::VR;
        let with = |direction: Option<&str>| {
            let mut e = first(&[
                (tags::TABLE_TOP_PITCH_ANGLE, "3"),
                (tags::TABLE_TOP_ROLL_ANGLE, "-2"),
            ]);
            if let Some(d) = direction {
                e.push(text(tags::TABLE_TOP_PITCH_ROTATION_DIRECTION, VR::CS, d));
                e.push(text(tags::TABLE_TOP_ROLL_ROTATION_DIRECTION, VR::CS, d));
            }
            let (plan, beam) = decoded(vec![e, vec![angle(tags::CUMULATIVE_METERSET_WEIGHT, "1")]]);
            (0..2)
                .map(|k| beam_frame(&plan, &beam, k).unwrap().axes)
                .collect::<Vec<_>>()
        };
        let none = with(None);
        assert_eq!(none[0], none[1]);
        for direction in ["CW", "CC", "NONE"] {
            assert_eq!(with(Some(direction)), none, "{direction}");
        }
        assert_eq!(
            none[0],
            source_of("HFS", 0.0, 0.0, top(0.0, 0.0, 3.0, -2.0))
        );
    }

    #[test]
    fn gantry_pitch_is_still_refused() {
        let (plan, beam) = one_point(ControlPoint {
            table_pitch: Some(3.0),
            gantry_pitch: Some(5.0),
            ..level(0.0, 0.0, 0.0)
        });
        assert_eq!(
            beam_frame(&plan, &beam, 0),
            Err(FrameRefusal::GantryPitch(5.0))
        );
        let (plan, beam) = decoded(vec![first(&[(tags::GANTRY_PITCH_ANGLE, "-1")])]);
        assert_eq!(
            beam_frame(&plan, &beam, 0),
            Err(FrameRefusal::GantryPitch(-1.0))
        );
    }

    #[test]
    fn a_tilt_missing_at_a_point_is_unknown() {
        // A pitch the second point gives, absent from the first: unknown at
        // the first (never level), the tilt at the second, inherited after.
        let (plan, beam) = decoded(vec![
            first(&[]),
            vec![angle(tags::TABLE_TOP_PITCH_ANGLE, "3")],
            vec![angle(tags::CUMULATIVE_METERSET_WEIGHT, "1")],
        ]);
        assert_eq!(beam_frame(&plan, &beam, 0), unknown("table_pitch"));
        assert_eq!(beam_frame_at(&plan, &beam, 0, 30.0), unknown("table_pitch"));
        for k in [1, 2] {
            let f = beam_frame(&plan, &beam, k).unwrap();
            assert_eq!((f.pitch, f.roll), (3.0, 0.0));
            assert_eq!(f.axes, source_of("HFS", 0.0, 0.0, top(0.0, 0.0, 3.0, 0.0)));
        }
        // A roll given then unreadable: unknown there.
        let (plan, beam) = decoded(vec![
            first(&[(tags::TABLE_TOP_ROLL_ANGLE, "-2")]),
            vec![angle(tags::TABLE_TOP_ROLL_ANGLE, "x")],
        ]);
        assert_eq!(beam_frame(&plan, &beam, 0).unwrap().roll, -2.0);
        assert_eq!(beam_frame(&plan, &beam, 1), unknown("table_roll"));
    }

    #[test]
    fn source_direction_follows_the_full_chain() {
        let mut next = draws(20261123);
        for k in 0..1000 {
            let position = POSITIONS[k % 8];
            let mut angle = || next() * 720.0 - 360.0;
            let g = angle();
            let table = top(angle(), angle(), angle() / 30.0, angle() / 30.0);
            let z = source_of(position, g, angle(), table).z;
            assert_near(source_direction(position, g, table).unwrap(), z, 1e-12);
        }
        // Case 3, the 2D way: the beam's summary.
        let (plan, beam) = decoded(vec![first(&[
            (tags::GANTRY_ANGLE, "90"),
            (tags::PATIENT_SUPPORT_ANGLE, "20"),
            (tags::TABLE_TOP_PITCH_ANGLE, "3"),
            (tags::TABLE_TOP_ROLL_ANGLE, "-2"),
        ])]);
        assert_eq!(beam.table_top(), top(20.0, 0.0, 3.0, -2.0));
        let position = plan.position_of(&beam).unwrap();
        let d = source_direction(position, 90.0, beam.table_top()).unwrap();
        assert_near(
            d,
            Vec3::new(0.939744884721, 0.014905752432, -0.341551416606),
            1e-9,
        );
        // A level summary: the former 2D rule.
        let seed = seed_plan();
        for b in &seed.beams {
            assert_eq!(b.table_top(), TableTop::turned(0.0));
        }
        assert_eq!(
            source_direction("HFS", 90.0, TableTop::turned(90.0)),
            Some(beam_axes_before("HFS", 90.0, 0.0, 90.0).z)
        );
    }
}
