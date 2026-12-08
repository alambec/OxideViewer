//! Orbit camera of the 3D view, in patient space (LPS mm): orthographic, or in perspective from
//! an eye (the beam's-eye view, `Camera3D::beam_eye`: spec « vrt-rtplan » §4).
//!
//! `rotation` holds the camera axes expressed in patient space: `[right, up, toward]`, where
//! `toward` points to the observer. The image plane goes through `target`, orthogonal to
//! `toward`; `scale` counts device pixels per mm in it. Sizes and pixels are device pixels; the
//! centre of pixel `i` is `i + 0.5`.

use serde::{Deserialize, Serialize};

use crate::geometry::Vec3;
use crate::rtplan::{Aperture, BeamFrame, EnergyLayer, IonBeam, envelope};
use crate::stack::direction_label;
use crate::volume::Volume;

/// Nearest depth in front of a perspective camera's eye (mm along the viewing axis) at which a
/// line is drawn (`Camera3D::clip_near`).
pub const NEAR_MM: f64 = 1.0;
/// Smallest half width (mm in the isocentre plane) of a beam's-eye view.
pub const BEV_MIN_HALF_MM: f64 = 100.0;
/// A beam's-eye view shows this many times the farthest extent of the field from the isocentre.
pub const BEV_FIELD_MARGIN: f64 = 2.0;
/// Points at this depth in front of the eye (mm) or less are not projected.
const BEHIND_EYE_MM: f64 = 1e-6;

/// Zoom range around the scale that fits the volume: `1/8` to `32`.
const MIN_ZOOM: f64 = 1.0 / 8.0;
const MAX_ZOOM: f64 = 32.0;

/// The six standard views, named by the side the observer looks from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Anterior,
    Posterior,
    Left,
    Right,
    Head,
    Feet,
}

/// A ray in patient space: the points `origin + t × direction` (`direction` a unit vector, `t`
/// in mm) from `t = near` on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
    /// Smallest `t` sampled (step 1 quater of the ray caster): −∞ for an orthographic camera
    /// (its rays start on the image plane, the volume may lie on both sides of it), 0 for a
    /// perspective one (nothing behind the eye).
    pub near: f64,
}

/// Camera looking at `target`, `scale` device pixels per millimetre in the image plane:
/// orthographic, or in perspective from `eye`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Camera3D {
    pub target: Vec3,
    /// Camera axes in patient space: right, up, toward the observer.
    pub rotation: [Vec3; 3],
    pub scale: f64,
    /// Scale that fits the volume (set by `view`), reference of the zoom bounds.
    pub fit: f64,
    /// Eye of a perspective camera (the source of a beam: `beam_eye`), on the observer's side
    /// of the image plane: rays from it through the image plane. `None`: orthographic; absent
    /// from its JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eye: Option<Vec3>,
}

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

fn rows(view: View) -> [Vec3; 3] {
    match view {
        View::Anterior => [v(1.0, 0.0, 0.0), v(0.0, 0.0, 1.0), v(0.0, -1.0, 0.0)],
        View::Posterior => [v(-1.0, 0.0, 0.0), v(0.0, 0.0, 1.0), v(0.0, 1.0, 0.0)],
        View::Left => [v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0), v(1.0, 0.0, 0.0)],
        View::Right => [v(0.0, -1.0, 0.0), v(0.0, 0.0, 1.0), v(-1.0, 0.0, 0.0)],
        View::Head => [v(-1.0, 0.0, 0.0), v(0.0, -1.0, 0.0), v(0.0, 0.0, 1.0)],
        View::Feet => [v(1.0, 0.0, 0.0), v(0.0, -1.0, 0.0), v(0.0, 0.0, -1.0)],
    }
}

/// Scale (px/mm) at which the volume's box diagonal fits the smaller side of the viewport.
pub fn fit_scale(volume: &Volume, size: (f64, f64)) -> f64 {
    let corners = volume.corners();
    let diagonal = (corners[7] - corners[0]).norm();
    if diagonal > 0.0 {
        size.0.min(size.1) / diagonal
    } else {
        1.0
    }
}

impl Camera3D {
    /// Standard `view` of the volume's box, centred and fitted.
    pub fn view(view: View, volume: &Volume, size: (f64, f64)) -> Camera3D {
        let corners = volume.corners();
        let sum = corners.iter().fold(v(0.0, 0.0, 0.0), |a, &c| a + c);
        let fit = fit_scale(volume, size);
        Camera3D {
            target: sum.scale(1.0 / 8.0),
            rotation: rows(view),
            scale: fit,
            fit,
            eye: None,
        }
    }

    /// Beam's-eye view of `frame` (spec « vrt-rtplan » §4): the eye at its source, the target
    /// at its isocentre, rows `[X_g, Y_g, Z_g]` (the screen's up is the gantry's Y axis: the
    /// field turns with the collimator, the anatomy stays upright; `Z_g` toward the source, the
    /// observer), `scale = fit = min(w, h) / (2 × half_mm)`: `half_mm` around the isocentre fill
    /// the smaller side (`bev_half_mm`; a half width that is not a positive number:
    /// `BEV_MIN_HALF_MM`).
    pub fn beam_eye(frame: &BeamFrame, half_mm: f64, size: (f64, f64)) -> Camera3D {
        let half = if half_mm.is_finite() && half_mm > 0.0 {
            half_mm
        } else {
            BEV_MIN_HALF_MM
        };
        let fit = size.0.min(size.1) / (2.0 * half);
        let axes = &frame.axes;
        Camera3D {
            target: frame.isocenter,
            rotation: [axes.gantry_x, axes.gantry_y, axes.z],
            scale: fit,
            fit,
            eye: Some(frame.source),
        }
    }

    /// Switches to a standard view, keeping target and scale (the viewer leaves a beam's-eye
    /// view first: a perspective camera keeps its eye).
    pub fn set_view(&mut self, view: View) {
        self.rotation = rows(view);
    }

    fn orthonormalize(&mut self) {
        let right = self.rotation[0].normalized();
        let up = (self.rotation[1] - right.scale(right.dot(self.rotation[1]))).normalized();
        self.rotation = [right, up, right.cross(up)];
    }

    /// Orbit drag: half the viewport width is a quarter turn about the screen-up axis, half the
    /// height a quarter turn about the screen-right axis. The object follows the pointer.
    /// Nothing in perspective: the eye stays at its source, looking along the beam.
    pub fn rotate(&mut self, dx: f64, dy: f64, size: (f64, f64)) {
        if self.eye.is_some() {
            return;
        }
        let [right, up, toward] = self.rotation;
        let theta = -std::f64::consts::PI * dx / size.0;
        let (s, c) = theta.sin_cos();
        let (right, toward) = (
            right.scale(c) - toward.scale(s),
            toward.scale(c) + right.scale(s),
        );
        let phi = std::f64::consts::PI * dy / size.1;
        let (s, c) = phi.sin_cos();
        let (up, toward) = (up.scale(c) - toward.scale(s), toward.scale(c) + up.scale(s));
        self.rotation = [right, up, toward];
        self.orthonormalize();
    }

    /// Turns the view about the viewing axis; nothing in perspective (the screen's up stays the
    /// gantry's).
    pub fn roll(&mut self, radians: f64) {
        if self.eye.is_some() {
            return;
        }
        let [right, up, _] = self.rotation;
        let (s, c) = radians.sin_cos();
        self.rotation[0] = right.scale(c) + up.scale(s);
        self.rotation[1] = up.scale(c) - right.scale(s);
        self.orthonormalize();
    }

    /// Zooms by `factor` keeping the patient point of the image plane under `point` (pixels) in
    /// place (in perspective, the eye stays where it is).
    pub fn zoom_at(&mut self, factor: f64, point: (f64, f64), size: (f64, f64)) {
        let scale = (self.scale * factor).clamp(self.fit * MIN_ZOOM, self.fit * MAX_ZOOM);
        let (u, w) = (point.0 - size.0 / 2.0, point.1 - size.1 / 2.0);
        let shift = self.rotation[0].scale(u) - self.rotation[1].scale(w);
        self.target = self.target + shift.scale(1.0 / self.scale - 1.0 / scale);
        self.scale = scale;
    }

    /// Moves the target by a drag of `(dx, dy)` pixels: the image plane follows the pointer (in
    /// perspective, the eye stays where it is: an off-centre field of view, as a cropped
    /// radiograph).
    pub fn pan(&mut self, dx: f64, dy: f64) {
        let shift = self.rotation[0].scale(-dx) + self.rotation[1].scale(dy);
        self.target = self.target + shift.scale(1.0 / self.scale);
    }

    /// Ray through the continuous pixel position `(px, py)`, whose point of the image plane is
    /// `q = target + right × u − up × w` (`u`, `w` in mm): orthographic, from `q` along
    /// `−toward` (`near` = −∞); in perspective, from the eye toward `q` (`near` = 0).
    pub fn ray(&self, px: f64, py: f64, size: (f64, f64)) -> Ray {
        let (u, w) = (
            (px - size.0 / 2.0) / self.scale,
            (py - size.1 / 2.0) / self.scale,
        );
        let q = self.target + self.rotation[0].scale(u) - self.rotation[1].scale(w);
        match self.eye {
            None => Ray {
                origin: q,
                direction: -self.rotation[2],
                near: f64::NEG_INFINITY,
            },
            Some(eye) => Ray {
                origin: eye,
                direction: (q - eye).normalized(),
                near: 0.0,
            },
        }
    }

    /// Pixel position of a patient point and its distance along the viewing direction
    /// (relative to the target plane, positive away from the observer). In perspective, the
    /// point where the line from the eye through `p` crosses the image plane; a point at most
    /// 10⁻⁶ mm in front of the eye (or behind it) has no pixel position (NaN), its distance
    /// stays.
    pub fn project(&self, p: Vec3, size: (f64, f64)) -> (f64, f64, f64) {
        let Some(eye) = self.eye else {
            let d = p - self.target;
            return (
                size.0 / 2.0 + d.dot(self.rotation[0]) * self.scale,
                size.1 / 2.0 - d.dot(self.rotation[1]) * self.scale,
                -d.dot(self.rotation[2]),
            );
        };
        let toward = self.rotation[2];
        let d = p - eye;
        // Depth of p in front of the eye, and of the image plane.
        let s = -d.dot(toward);
        let plane = (eye - self.target).dot(toward);
        if s <= BEHIND_EYE_MM {
            return (f64::NAN, f64::NAN, s - plane);
        }
        let q = eye + d.scale(plane / s) - self.target;
        (
            size.0 / 2.0 + q.dot(self.rotation[0]) * self.scale,
            size.1 / 2.0 - q.dot(self.rotation[1]) * self.scale,
            s - plane,
        )
    }

    /// The part of the segment `a`–`b` at least `NEAR_MM` in front of a perspective camera's
    /// eye (the depth is affine along it), oriented as the segment; `None` when nothing of it
    /// is (or a point is not a number). Orthographic: the whole segment.
    pub fn clip_near(&self, a: Vec3, b: Vec3) -> Option<(Vec3, Vec3)> {
        let Some(eye) = self.eye else {
            return Some((a, b));
        };
        let toward = self.rotation[2];
        let (sa, sb) = (-(a - eye).dot(toward), -(b - eye).dot(toward));
        if !(sa.is_finite() && sb.is_finite()) {
            return None;
        }
        match (sa >= NEAR_MM, sb >= NEAR_MM) {
            (true, true) => Some((a, b)),
            (false, false) => None,
            (a_in_front, _) => {
                let cut = a + (b - a).scale((NEAR_MM - sa) / (sb - sa));
                Some(if a_in_front { (a, cut) } else { (cut, b) })
            }
        }
    }
}

/// Half width (mm in the isocentre plane) of the beam's-eye view of `frame`:
/// `max(BEV_MIN_HALF_MM, BEV_FIELD_MARGIN × e)`, `e` the largest of the screen components
/// (along the gantry's X and Y axes) of the corners of the aperture's rectangle
/// (`Aperture::rect`, from the isocentre); `BEV_MIN_HALF_MM` without aperture. Components that
/// are not numbers count for nothing.
pub fn bev_half_mm(frame: &BeamFrame, aperture: Option<&Aperture>) -> f64 {
    let Some(aperture) = aperture else {
        return BEV_MIN_HALF_MM;
    };
    let axes = &frame.axes;
    let [x1, x2, y1, y2] = aperture.rect;
    let extent = [(x1, y1), (x2, y1), (x2, y2), (x1, y2)]
        .into_iter()
        .flat_map(|(x, y)| {
            let c = axes.x.scale(x) + axes.y.scale(y);
            [c.dot(axes.gantry_x), c.dot(axes.gantry_y)]
        })
        .filter(|e| e.is_finite())
        .fold(0.0f64, |m, e| m.max(e.abs()));
    BEV_MIN_HALF_MM.max(BEV_FIELD_MARGIN * extent)
}

/// Half width (mm in the isocentre plane) of the beam's-eye view of an ion beam:
/// `max(BEV_MIN_HALF_MM, BEV_FIELD_MARGIN × e)`, `e` the largest gantry X or Y component of the
/// vertices of its spots' envelope (`rtplan::envelope`; components that are not numbers count
/// for nothing); `BEV_MIN_HALF_MM` without spots.
pub fn ion_bev_half_mm(ion: &IonBeam) -> f64 {
    envelope_half_mm(&envelope(ion))
}

/// `ion_bev_half_mm` of a beam whose envelope `hull` is already known (`rtplan::envelope`).
pub fn envelope_half_mm(hull: &[[f64; 2]]) -> f64 {
    let extent = hull
        .iter()
        .flatten()
        .copied()
        .filter(|e| e.is_finite())
        .fold(0.0f64, |m, e| m.max(e.abs()));
    BEV_MIN_HALF_MM.max(BEV_FIELD_MARGIN * extent)
}

/// The beam's-eye view of an ion beam placed by `frame` (`Camera3D::beam_eye`: in perspective
/// from its virtual source, at the mean of the virtual source-axis distances when they differ,
/// the screen's up the gantry's Y axis), `half_mm` around its isocentre (`ion_bev_half_mm`);
/// `None` without virtual source-axis distances (`BeamFrame::has_beam_eye`).
pub fn ion_beam_eye(frame: &BeamFrame, half_mm: f64, size: (f64, f64)) -> Option<Camera3D> {
    frame
        .has_beam_eye()
        .then(|| Camera3D::beam_eye(frame, half_mm, size))
}

/// Device pixel positions (`Camera3D::project`, unfloored) of the spots of `layer` of an ion
/// beam placed by `frame`, seen by `camera`, in the layer's order: each spot at `isocentre +
/// x · X_g + y · Y_g` (the gantry system, projected onto the isocentre plane: the collimator
/// does not turn them).
pub fn project_spots(
    camera: &Camera3D,
    frame: &BeamFrame,
    layer: &EnergyLayer,
    size: (f64, f64),
) -> Vec<(f64, f64)> {
    let axes = &frame.axes;
    layer
        .spots
        .iter()
        .map(|s| {
            let p = frame.isocenter + axes.gantry_x.scale(s.x) + axes.gantry_y.scale(s.y);
            let (x, y, _) = camera.project(p, size);
            (x, y)
        })
        .collect()
}

/// Patient-direction labels at the `[top, right, bottom, left]` edges.
pub fn orientation_labels(camera: &Camera3D) -> [String; 4] {
    let [right, up, _] = camera.rotation;
    [
        direction_label(up),
        direction_label(right),
        direction_label(-up),
        direction_label(-right),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::rtplan::{aperture, beam_frame};
    use crate::stack::ImageStack;
    use crate::study::InstanceMeta;
    use crate::volume::Volume;
    use crate::vrt::beams::tests::seed_plan;
    use serde_json::json;

    /// Volume of the default phantom's box (x, y in [-128.5, 127.5], z in [-1, 127]) with 2 x 2 x 4
    /// voxels, as one multi-frame instance.
    fn phantom() -> Volume {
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

    const SIZE: (f64, f64) = (768.0, 512.0);

    fn labels(c: &Camera3D) -> Vec<String> {
        orientation_labels(c).to_vec()
    }

    fn expect(c: &Camera3D, e: [&str; 4]) {
        assert_eq!(labels(c), e.map(String::from).to_vec());
    }

    #[test]
    fn standard_views_have_the_radiological_orientation() {
        let vol = phantom();
        let table = [
            (View::Anterior, ["H", "L", "F", "R"]),
            (View::Posterior, ["H", "R", "F", "L"]),
            (View::Left, ["H", "P", "F", "A"]),
            (View::Right, ["H", "A", "F", "P"]),
            (View::Head, ["A", "R", "P", "L"]),
            (View::Feet, ["A", "L", "P", "R"]),
        ];
        for (view, e) in table {
            expect(&Camera3D::view(view, &vol, SIZE), e);
        }
    }

    #[test]
    fn default_view_fits_the_diagonal() {
        let c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        assert!((c.scale - 512.0 / 384.0).abs() < 1e-9, "{}", c.scale);
        let t = c.target;
        assert!((t.x + 0.5).abs() < 1e-9 && (t.y + 0.5).abs() < 1e-9 && (t.z - 63.0).abs() < 1e-9);
    }

    #[test]
    fn project_inverts_ray() {
        let vol = phantom();
        let mut views = vec![Camera3D::view(View::Anterior, &vol, SIZE)];
        let mut turned = views[0];
        turned.rotate(123.0, -57.0, SIZE);
        turned.roll(0.7);
        views.push(turned);
        for c in views {
            for i in 0..20 {
                let (x, y) = (i as f64 * 37.3 + 0.5, i as f64 * 23.1 + 0.5);
                let ray = c.ray(x, y, SIZE);
                let (px, py, _) = c.project(ray.origin, SIZE);
                assert!((px - x).abs() < 1e-9 && (py - y).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn ray_goes_into_the_screen() {
        let c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        let d = c.ray(10.0, 10.0, SIZE).direction;
        assert_eq!((d.x, d.y, d.z), (0.0, 1.0, 0.0));
    }

    #[test]
    fn horizontal_drag_turns_anterior_into_left() {
        let mut c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        c.rotate(-SIZE.0 / 2.0, 0.0, SIZE);
        expect(&c, ["H", "P", "F", "A"]);
    }

    #[test]
    fn vertical_drag_down_brings_the_top_toward_the_viewer() {
        let mut c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        c.rotate(0.0, SIZE.1 / 2.0, SIZE);
        // The top of the object (head) now faces the observer: the Head view's rows.
        expect(&c, ["P", "L", "A", "R"]);
        assert!(c.rotation[2].z > 0.99);
    }

    #[test]
    fn rotation_stays_orthonormal_after_many_drags() {
        let mut c = Camera3D::view(View::Left, &phantom(), SIZE);
        let mut s = 12345u64;
        let mut next = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 33) as f64 / (1u64 << 31) as f64) - 0.5
        };
        for _ in 0..10_000 {
            c.rotate(next() * 20.0, next() * 20.0, SIZE);
            c.roll(next() * 0.1);
        }
        let r = c.rotation;
        for i in 0..3 {
            for j in 0..3 {
                let d = r[i].dot(r[j]) - if i == j { 1.0 } else { 0.0 };
                assert!(d.abs() < 1e-9);
            }
        }
        assert!((r[0].cross(r[1]).dot(r[2]) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn zoom_at_keeps_the_point_under_the_pointer() {
        let mut c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        c.rotate(40.0, 25.0, SIZE);
        let point = (600.5, 120.5);
        let before = c.ray(point.0, point.1, SIZE).origin;
        c.zoom_at(2.5, point, SIZE);
        let after = c.ray(point.0, point.1, SIZE).origin;
        assert!((before - after).norm() < 1e-9);
        assert!((c.scale - 2.5 * c.fit).abs() < 1e-9);
    }

    #[test]
    fn pan_moves_the_target_in_the_screen_plane() {
        let mut c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        let t0 = c.target;
        c.pan(30.0, 0.0);
        let d = c.target - t0;
        assert!((d.x + 30.0 / c.scale).abs() < 1e-9 && d.y.abs() < 1e-9 && d.z.abs() < 1e-9);
        c.pan(0.0, 15.0);
        assert!((c.target.z - t0.z - 15.0 / c.scale).abs() < 1e-9);
    }

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    fn bits(p: Vec3) -> [u64; 3] {
        [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]
    }

    #[track_caller]
    fn assert_near(a: Vec3, b: Vec3, tolerance: f64) {
        assert!((a - b).norm() <= tolerance, "{a:?} ≠ {b:?} (± {tolerance})");
    }

    /// `p` projected by `c` on a `size` canvas lands on `expected` (pixels).
    #[track_caller]
    fn assert_px(c: &Camera3D, p: Vec3, size: (f64, f64), expected: (f64, f64), tolerance: f64) {
        let (x, y, _) = c.project(p, size);
        assert!(
            (x - expected.0).abs() <= tolerance && (y - expected.1).abs() <= tolerance,
            "{p:?} → ({x}, {y}) ≠ {expected:?} ± {tolerance}"
        );
    }

    /// The anterior view of the phantom in perspective, its eye 1000 mm in front of the target.
    fn perspective() -> Camera3D {
        let mut c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        c.eye = Some(c.target + c.rotation[2].scale(1000.0));
        c
    }

    /// The point of the image plane under the continuous pixel position `(px, py)`.
    fn image_point(c: &Camera3D, (px, py): (f64, f64)) -> Vec3 {
        let (u, w) = ((px - SIZE.0 / 2.0) / c.scale, (py - SIZE.1 / 2.0) / c.scale);
        c.target + c.rotation[0].scale(u) - c.rotation[1].scale(w)
    }

    #[test]
    fn orthographic_ray_is_unchanged() {
        let vol = phantom();
        let mut turned = Camera3D::view(View::Anterior, &vol, SIZE);
        turned.rotate(123.0, -57.0, SIZE);
        turned.roll(0.7);
        for c in [Camera3D::view(View::Left, &vol, SIZE), turned] {
            assert_eq!(c.eye, None);
            for i in 0..20 {
                let (px, py) = (i as f64 * 37.3 + 0.5, i as f64 * 23.1 + 0.25);
                // The ray and the projection of the orthographic camera as they were written,
                // copied: bit for bit.
                let (u, w) = ((px - SIZE.0 / 2.0) / c.scale, (py - SIZE.1 / 2.0) / c.scale);
                let origin = c.target + c.rotation[0].scale(u) - c.rotation[1].scale(w);
                let ray = c.ray(px, py, SIZE);
                assert_eq!(bits(ray.origin), bits(origin));
                assert_eq!(bits(ray.direction), bits(-c.rotation[2]));
                assert_eq!(ray.near, f64::NEG_INFINITY);
                let p = origin + c.rotation[2].scale(17.25 - i as f64 * 9.5);
                let d = p - c.target;
                let (x, y, depth) = c.project(p, SIZE);
                let expected = (
                    SIZE.0 / 2.0 + d.dot(c.rotation[0]) * c.scale,
                    SIZE.1 / 2.0 - d.dot(c.rotation[1]) * c.scale,
                    -d.dot(c.rotation[2]),
                );
                assert_eq!(
                    [x.to_bits(), y.to_bits(), depth.to_bits()],
                    [
                        expected.0.to_bits(),
                        expected.1.to_bits(),
                        expected.2.to_bits()
                    ]
                );
            }
        }
        // Its JSON has no `eye` and reads back without one; a perspective camera's has it.
        let c = Camera3D::view(View::Anterior, &vol, SIZE);
        let value = serde_json::to_value(c).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["fit", "rotation", "scale", "target"]);
        assert_eq!(serde_json::from_value::<Camera3D>(value).unwrap(), c);
        let p = perspective();
        let value = serde_json::to_value(p).unwrap();
        assert!(value.get("eye").is_some());
        assert_eq!(serde_json::from_value::<Camera3D>(value).unwrap(), p);
    }

    #[test]
    fn perspective_project_inverts_ray() {
        let c = perspective();
        let eye = c.eye.unwrap();
        for i in 0..20 {
            let (px, py) = (i as f64 * 37.3 + 0.5, i as f64 * 23.1 + 0.25);
            let ray = c.ray(px, py, SIZE);
            assert_eq!(ray.origin, eye);
            assert_eq!(ray.near, 0.0);
            assert!((ray.direction.norm() - 1.0).abs() < 1e-12);
            // Toward the point of the image plane under the pixel.
            let q = image_point(&c, (px, py));
            assert_near(ray.direction, (q - eye).normalized(), 1e-12);
            for t in [1.0, 500.0, 2000.0] {
                let p = ray.origin + ray.direction.scale(t);
                let (x, y, depth) = c.project(p, SIZE);
                assert!(
                    (x - px).abs() < 1e-9 && (y - py).abs() < 1e-9,
                    "t = {t}: ({x}, {y}) ≠ ({px}, {py})"
                );
                // The depth as in orthographic: from the target's plane, away from the
                // observer.
                assert!((depth + (p - c.target).dot(c.rotation[2])).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn behind_the_eye_is_not_projected() {
        let c = perspective();
        let eye = c.eye.unwrap();
        let [right, up, toward] = c.rotation;
        // At the eye, behind it, and less than 10⁻⁶ mm in front of it: no pixel position, the
        // depth kept.
        for p in [
            eye,
            eye + toward.scale(5.0),
            eye + toward.scale(300.0) - up.scale(40.0),
            eye - toward.scale(1e-7) + right.scale(3.0),
        ] {
            let (x, y, depth) = c.project(p, SIZE);
            assert!(x.is_nan() && y.is_nan(), "{p:?}: ({x}, {y})");
            assert!((depth + (p - c.target).dot(toward)).abs() < 1e-9, "{p:?}");
        }
        // Just in front of it: the centre of the screen.
        assert_px(&c, eye - toward.scale(1e-3), SIZE, (384.0, 256.0), 1e-6);
    }

    #[test]
    fn zoom_and_pan_in_perspective() {
        let mut c = perspective();
        let eye = c.eye;
        let point = (600.5, 120.5);
        let q = image_point(&c, point);
        c.zoom_at(2.5, point, SIZE);
        // The point of the image plane under the pointer stays there, the eye too.
        assert_eq!(c.eye, eye);
        assert!((c.scale - 2.5 * c.fit).abs() < 1e-9);
        assert_px(&c, q, SIZE, point, 1e-9);
        assert!((q - c.target).dot(c.rotation[2]).abs() < 1e-9);
        // A pan moves the points of the image plane with the pointer; the eye stays.
        let (x, y, _) = c.project(q, SIZE);
        c.pan(30.0, -12.0);
        assert_eq!(c.eye, eye);
        assert_px(&c, q, SIZE, (x + 30.0, y - 12.0), 1e-9);
    }

    #[test]
    fn no_rotation_in_perspective() {
        let mut c = perspective();
        let before = c;
        c.rotate(123.0, -57.0, SIZE);
        c.roll(0.7);
        assert_eq!(c, before);
        // The same camera without an eye turns.
        let mut flat = Camera3D {
            eye: None,
            ..before
        };
        flat.rotate(123.0, -57.0, SIZE);
        assert_ne!(flat.rotation, before.rotation);
    }

    /// Canvas of the beam's-eye views of the seed table.
    const BEV: (f64, f64) = (512.0, 512.0);

    /// Beam `index` of the seed's plan (`beams::tests::seed_plan`) at its first control point:
    /// its frame and its aperture.
    fn seed_beam(index: usize) -> (BeamFrame, Aperture) {
        let plan = seed_plan();
        let beam = &plan.beams[index];
        (
            beam_frame(&plan, beam, 0).unwrap(),
            aperture(beam, 0).unwrap(),
        )
    }

    /// Distance (pixels, on a `BEV` canvas) between the projections of the centre of a sphere
    /// of radius `r` on the viewing axis of `c` and of its silhouette: where the line from the
    /// eye touching the sphere in the plane of the axis and the screen's right crosses the
    /// image plane.
    fn silhouette_px(c: &Camera3D, centre: Vec3, r: f64) -> f64 {
        let eye = c.eye.unwrap();
        let axis = (centre - eye).normalized();
        let side = (c.rotation[0] - axis.scale(axis.dot(c.rotation[0]))).normalized();
        let sin = r / (centre - eye).norm();
        let cos = (1.0 - sin * sin).sqrt();
        let touch = centre - axis.scale(r * sin) + side.scale(r * cos);
        let (x0, y0, _) = c.project(centre, BEV);
        let (x, y, _) = c.project(touch, BEV);
        (x - x0).hypot(y - y0)
    }

    #[test]
    fn bev_half_mm_of_the_seed() {
        let (ap, ap_field) = seed_beam(0);
        let (lat, lat_field) = seed_beam(1);
        // AP: corners at ±40 along X_g, −40 … 32.5 along Y_g: 2 × 40 < 100.
        assert_eq!(bev_half_mm(&ap, Some(&ap_field)), BEV_MIN_HALF_MM);
        // LAT G (collimator 90): X_b = Y_g, Y_b = −X_g, Y up to 70 along −X_g: 140.
        assert!((bev_half_mm(&lat, Some(&lat_field)) - 140.0).abs() < 1e-9);
        assert_eq!(bev_half_mm(&ap, None), BEV_MIN_HALF_MM);
        // Twice the farthest corner component.
        let wide = Aperture {
            rect: [-80.0, 60.0, -20.0, 90.5],
            ..ap_field.clone()
        };
        assert!((bev_half_mm(&ap, Some(&wide)) - 181.0).abs() < 1e-9);
        // A component that is not a number counts for nothing.
        let broken = Aperture {
            rect: [f64::NAN, 60.0, -20.0, 70.0],
            ..ap_field
        };
        assert!((bev_half_mm(&ap, Some(&broken)) - 140.0).abs() < 1e-9);
    }

    #[test]
    fn beam_eye_views_of_the_seed() {
        // AP: the anterior view's rows, from the source (0, −1000, 64), 100 mm around the
        // isocentre on 512 pixels.
        let (ap, ap_field) = seed_beam(0);
        let c = Camera3D::beam_eye(&ap, bev_half_mm(&ap, Some(&ap_field)), BEV);
        for (row, expected) in c.rotation.iter().zip(rows(View::Anterior)) {
            assert_near(*row, expected, 1e-12);
        }
        assert_near(c.eye.unwrap(), v(0.0, -1000.0, 64.0), 1e-9);
        assert_eq!(c.target, ap.isocenter);
        assert!((c.scale - 2.56).abs() < 1e-12 && c.fit == c.scale);
        expect(&c, ["H", "L", "F", "R"]);
        assert_px(&c, ap.isocenter, BEV, (256.0, 256.0), 1e-9);
        // The corner (X2, Y2) of the jaws in the isocentre plane, and the point of the edge
        // through it 900 mm from the source: on that corner.
        let [_, x2, _, y2] = ap_field.rect;
        let corner = ap.isocenter + ap.axes.x.scale(x2) + ap.axes.y.scale(y2);
        assert_near(corner, v(40.0, 0.0, 96.5), 1e-9);
        assert_px(&c, corner, BEV, (358.4, 172.8), 0.01);
        assert_px(&c, v(36.0, -100.0, 93.25), BEV, (358.4, 172.8), 0.01);
        // The 1000 HU sphere (x = +50, the patient's left; z = 90), 970 mm from the source:
        // on the right and up.
        assert_px(&c, v(50.0, -30.0, 90.0), BEV, (387.96, 187.38), 0.01);
        // The 300 HU sphere's silhouette: 30 × 1000 / √(1000² − 30²) = 30.0135 mm.
        let silhouette = silhouette_px(&c, v(0.0, 0.0, 64.0), 30.0);
        assert!((silhouette - 76.83).abs() < 0.01, "{silhouette}");

        // LAT G: the left view's rows, from (1000, 0, 64), 140 mm around the isocentre.
        let (lat, lat_field) = seed_beam(1);
        let c = Camera3D::beam_eye(&lat, bev_half_mm(&lat, Some(&lat_field)), BEV);
        for (row, expected) in c.rotation.iter().zip(rows(View::Left)) {
            assert_near(*row, expected, 1e-12);
        }
        assert_near(c.eye.unwrap(), v(1000.0, 0.0, 64.0), 1e-9);
        assert!((c.scale - 512.0 / 280.0).abs() < 1e-12, "{}", c.scale);
        expect(&c, ["H", "P", "F", "A"]);
        let [x1, x2, y1, y2] = lat_field.rect;
        let corner = |x: f64, y: f64| lat.isocenter + lat.axes.x.scale(x) + lat.axes.y.scale(y);
        // The corner (X2, Y2) is anterior: on the left.
        assert_near(corner(x2, y2), v(0.0, -70.0, 114.0), 1e-9);
        assert_px(&c, corner(x2, y2), BEV, (128.0, 164.57), 0.01);
        assert_px(&c, corner(x1, y1), BEV, (310.86, 347.43), 0.01);
        assert_px(&c, v(50.0, -30.0, 90.0), BEV, (198.25, 205.96), 0.01);
    }

    #[test]
    fn ffs_beam_eye_labels() {
        // Feet first supine, gantry 0: the source above the patient, the feet at the top of
        // the screen, the patient's right on the right, no mirror.
        let mut plan = seed_plan();
        plan.patient_setups[0].position = "FFS".into();
        let frame = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        let c = Camera3D::beam_eye(&frame, BEV_MIN_HALF_MM, BEV);
        expect(&c, ["F", "R", "H", "L"]);
        let [right, up, toward] = c.rotation;
        assert_near(right.cross(up), toward, 1e-12);
        assert_near(c.eye.unwrap(), v(0.0, -1000.0, 64.0), 1e-9);
        let iso = frame.isocenter;
        let (x, _, _) = c.project(iso + v(-20.0, 0.0, 0.0), BEV);
        let (_, y, _) = c.project(iso + v(0.0, 0.0, -20.0), BEV);
        assert!(x > 256.0 && y < 256.0, "{x} {y}");
    }

    #[test]
    fn clip_near_cases() {
        let c = perspective();
        let eye = c.eye.unwrap();
        let [right, _, toward] = c.rotation;
        // The point `s` mm in front of the eye, `x` mm to the right.
        let at = |s: f64, x: f64| eye - toward.scale(s) + right.scale(x);
        let depth = |p: Vec3| (eye - p).dot(toward);
        let (a, b) = (at(50.0, 3.0), at(400.0, -20.0));
        // Orthographic: the whole segment, wherever it lies.
        let flat = Camera3D { eye: None, ..c };
        assert_eq!(flat.clip_near(at(-50.0, 0.0), b), Some((at(-50.0, 0.0), b)));
        // Wholly in front: whole; behind, or within 1 mm of the eye: nothing.
        assert_eq!(c.clip_near(a, b), Some((a, b)));
        assert_eq!(
            c.clip_near(at(NEAR_MM, 1.0), b),
            Some((at(NEAR_MM, 1.0), b))
        );
        assert_eq!(c.clip_near(at(-5.0, 1.0), at(-80.0, 2.0)), None);
        assert_eq!(c.clip_near(at(0.5, 1.0), at(-3.0, 2.0)), None);
        // Across: cut 1 mm in front of the eye, on the segment, oriented as it.
        let behind = at(-9.0, 10.0);
        let (p, q) = c.clip_near(behind, b).unwrap();
        assert_eq!(q, b);
        assert!((depth(p) - NEAR_MM).abs() < 1e-9, "{}", depth(p));
        assert!((p - behind).cross(b - behind).norm() < 1e-6);
        let (p2, q2) = c.clip_near(b, behind).unwrap();
        assert_eq!(p2, b);
        assert_near(q2, p, 1e-9);
        // From the eye itself (a line of a beam from its source).
        let (p, q) = c.clip_near(eye, a).unwrap();
        assert_eq!(q, a);
        assert!((depth(p) - NEAR_MM).abs() < 1e-9);
        // A point that is not a number: nothing.
        assert_eq!(c.clip_near(v(f64::NAN, 0.0, 0.0), b), None);
    }

    #[test]
    fn scale_is_bounded() {
        let mut c = Camera3D::view(View::Anterior, &phantom(), SIZE);
        let fit = c.fit;
        c.zoom_at(1e6, (10.0, 10.0), SIZE);
        assert!((c.scale - fit * 32.0).abs() < 1e-9);
        c.zoom_at(1e-9, (10.0, 10.0), SIZE);
        assert!((c.scale - fit / 8.0).abs() < 1e-9);
    }
}
