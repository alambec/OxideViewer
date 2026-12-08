//! Geometry of a presentation state: displayed area and DISPLAY-unit conversion.

use super::resolve::ImagePresentation;
use super::{DisplayedArea, PixelRect, SizeMode, Spatial};
use crate::camera::{Camera2D, STACK_LIMITS};

/// The displayed area as a rectangle of the continuous image frame.
/// Corners are 1-based (column, row) pixel indices, in either order.
pub fn displayed_rect(area: &DisplayedArea) -> PixelRect {
    let (c0, r0) = area.top_left;
    let (c1, r1) = area.bottom_right;
    // Subtract in f64: `c0.min(c1) - 1` would wrap for i32::MIN in a release
    // build (a crafted displayed area).
    PixelRect {
        left: f64::from(c0.min(c1)) - 1.0,
        top: f64::from(r0.min(r1)) - 1.0,
        right: f64::from(c0.max(c1)),
        bottom: f64::from(r0.max(r1)),
    }
}

/// A DISPLAY point (u, v), in 0..1 over the displayed area after the spatial
/// transformation (clockwise rotation, then horizontal flip), as continuous
/// image coordinates: the transformation is inverted about `rect`.
pub fn display_to_image(point: (f64, f64), rect: PixelRect, spatial: Spatial) -> (f64, f64) {
    let (mut u, v) = point;
    if spatial.flip {
        u = 1.0 - u;
    }
    // (p, q): position in 0..1 over `rect` before the rotation.
    let (p, q) = match spatial.rotation % 360 {
        90 => (v, 1.0 - u),
        180 => (1.0 - u, 1.0 - v),
        270 => (1.0 - v, u),
        _ => (u, v),
    };
    (
        rect.left + p * (rect.right - rect.left),
        rect.top + q * (rect.bottom - rect.top),
    )
}

/// Camera quarter turns and horizontal flip equivalent to a DICOM spatial
/// transformation (clockwise rotation, then mirror). The camera flips first
/// and rotates after, so a mirrored state turns the other way.
pub fn camera_rotation(spatial: Spatial) -> (u8, bool) {
    let k = ((spatial.rotation % 360) / 90) as u8;
    if spatial.flip {
        ((4 - k) % 4, true)
    } else {
        (k, false)
    }
}

/// The camera a state asks for. `view` is in device pixels; `orientation`
/// (quarter turns, flip_h, flip_v), when given, replaces the state's own.
pub fn pr_camera(
    p: &ImagePresentation,
    image: (u32, u32),
    image_aspect: f64,
    view: (f64, f64),
    dpr: f64,
    orientation: Option<(u8, bool, bool)>,
) -> Camera2D {
    let (quarter_turns, flip_h, flip_v) = orientation.unwrap_or_else(|| {
        let (k, flip) = camera_rotation(p.spatial);
        (k, flip, false)
    });
    let rect = p
        .displayed_area
        .as_ref()
        .map(displayed_rect)
        .unwrap_or(PixelRect {
            left: 0.0,
            top: 0.0,
            right: f64::from(image.0),
            bottom: f64::from(image.1),
        });
    let area = p.displayed_area.as_ref();
    let aspect = area
        .and_then(|a| a.pixel_aspect)
        .or_else(|| match area.map(|a| a.size_mode) {
            Some(SizeMode::TrueSize { spacing_mm }) if spacing_mm.1 > 0.0 => {
                Some(spacing_mm.0 / spacing_mm.1)
            }
            _ => None,
        })
        .filter(|a| *a > 0.0)
        .unwrap_or(image_aspect);
    let (w, h) = (
        (rect.right - rect.left).max(1e-6),
        (rect.bottom - rect.top).max(1e-6),
    );
    let scale = match area.map(|a| a.size_mode) {
        Some(SizeMode::Magnify(m)) => m * dpr,
        Some(SizeMode::TrueSize { spacing_mm }) if spacing_mm.1 > 0.0 => {
            spacing_mm.1 * 96.0 / 25.4 * dpr
        }
        _ => {
            let (sw, sh) = if quarter_turns % 2 == 1 {
                (h * aspect, w)
            } else {
                (w, h * aspect)
            };
            (view.0 / sw).min(view.1 / sh)
        }
    };
    Camera2D {
        center: (
            (rect.left + rect.right) / 2.0,
            (rect.top + rect.bottom) / 2.0,
        ),
        scale: scale.clamp(STACK_LIMITS.min, STACK_LIMITS.max),
        pixel_aspect: aspect,
        quarter_turns: quarter_turns % 4,
        flip_h,
        flip_v,
    }
}

/// Centripetal Catmull-Rom curve through `points`, `per_segment` samples per
/// segment (the last point is appended when open).
pub fn interpolated_points(
    points: &[(f64, f64)],
    closed: bool,
    per_segment: usize,
) -> Vec<(f64, f64)> {
    let n = points.len();
    if n < 3 || per_segment == 0 {
        return points.to_vec();
    }
    let at = |i: isize| -> (f64, f64) {
        if closed {
            points[i.rem_euclid(n as isize) as usize]
        } else if i < 0 {
            let (a, b) = (points[0], points[1]);
            (2.0 * a.0 - b.0, 2.0 * a.1 - b.1)
        } else if i >= n as isize {
            let (a, b) = (points[n - 1], points[n - 2]);
            (2.0 * a.0 - b.0, 2.0 * a.1 - b.1)
        } else {
            points[i as usize]
        }
    };
    let segments = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(segments * per_segment + 1);
    for s in 0..segments as isize {
        let (p0, p1, p2, p3) = (at(s - 1), at(s), at(s + 1), at(s + 2));
        let knot = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1).sqrt().max(1e-9);
        let t0 = 0.0;
        let t1 = t0 + knot(p0, p1);
        let t2 = t1 + knot(p1, p2);
        let t3 = t2 + knot(p2, p3);
        let lerp = |a: (f64, f64), b: (f64, f64), ta: f64, tb: f64, t: f64| {
            let w = (t - ta) / (tb - ta);
            (a.0 + (b.0 - a.0) * w, a.1 + (b.1 - a.1) * w)
        };
        for i in 0..per_segment {
            let t = t1 + (t2 - t1) * i as f64 / per_segment as f64;
            let a1 = lerp(p0, p1, t0, t1, t);
            let a2 = lerp(p1, p2, t1, t2, t);
            let a3 = lerp(p2, p3, t2, t3, t);
            let b1 = lerp(a1, a2, t0, t2, t);
            let b2 = lerp(a2, a3, t1, t3, t);
            out.push(lerp(b1, b2, t1, t2, t));
        }
    }
    if !closed {
        out.push(points[n - 1]);
    }
    out
}

const ROUND_POINTS: usize = 64;

/// A circle given by its centre and a point on it.
pub fn circle_points(centre: (f64, f64), on: (f64, f64)) -> Vec<(f64, f64)> {
    let r = (on.0 - centre.0).hypot(on.1 - centre.1);
    (0..ROUND_POINTS)
        .map(|i| {
            let t = std::f64::consts::TAU * i as f64 / ROUND_POINTS as f64;
            (centre.0 + r * t.cos(), centre.1 + r * t.sin())
        })
        .collect()
}

/// An ellipse given by the end points of its major and minor axes.
pub fn ellipse_points(major: [(f64, f64); 2], minor: [(f64, f64); 2]) -> Vec<(f64, f64)> {
    let c = (
        (major[0].0 + major[1].0) / 2.0,
        (major[0].1 + major[1].1) / 2.0,
    );
    let a = (
        (major[1].0 - major[0].0) / 2.0,
        (major[1].1 - major[0].1) / 2.0,
    );
    let b = (
        (minor[1].0 - minor[0].0) / 2.0,
        (minor[1].1 - minor[0].1) / 2.0,
    );
    (0..ROUND_POINTS)
        .map(|i| {
            let t = std::f64::consts::TAU * i as f64 / ROUND_POINTS as f64;
            (
                c.0 + a.0 * t.cos() + b.0 * t.sin(),
                c.1 + a.1 * t.cos() + b.1 * t.sin(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pr::SizeMode;

    fn area(a: (i32, i32), b: (i32, i32)) -> DisplayedArea {
        DisplayedArea {
            top_left: a,
            bottom_right: b,
            size_mode: SizeMode::ScaleToFit,
            pixel_aspect: None,
        }
    }

    const R: PixelRect = PixelRect {
        left: 0.0,
        top: 0.0,
        right: 100.0,
        bottom: 100.0,
    };

    fn sp(rotation: u16, flip: bool) -> Spatial {
        Spatial { rotation, flip }
    }

    #[test]
    fn displayed_rect_reads_corners_in_either_order() {
        let want = PixelRect {
            left: 98.0,
            top: 98.0,
            right: 158.0,
            bottom: 158.0,
        };
        assert_eq!(displayed_rect(&area((99, 99), (158, 158))), want);
        assert_eq!(displayed_rect(&area((158, 158), (99, 99))), want);
    }

    #[test]
    fn display_units_follow_the_rotation() {
        assert_eq!(display_to_image((0.0, 0.0), R, sp(90, false)), (0.0, 100.0));
        assert_eq!(display_to_image((1.0, 1.0), R, sp(90, false)), (100.0, 0.0));
    }

    #[test]
    fn display_units_cover_every_rotation_and_flip() {
        // 0 degrees: identity.
        assert_eq!(display_to_image((0.25, 0.5), R, sp(0, false)), (25.0, 50.0));
        // 180: the image is upside down, display (0,0) is the bottom right.
        assert_eq!(
            display_to_image((0.0, 0.0), R, sp(180, false)),
            (100.0, 100.0)
        );
        // 270 clockwise: display (0,0) shows the image top right.
        assert_eq!(
            display_to_image((0.0, 0.0), R, sp(270, false)),
            (100.0, 0.0)
        );
        assert_eq!(
            display_to_image((1.0, 1.0), R, sp(270, false)),
            (0.0, 100.0)
        );
        // 90 then flip: display (0,0) is flipped to u=1 before undoing the
        // rotation: (u,v)=(1,0) -> image (0, 0).
        assert_eq!(display_to_image((0.0, 0.0), R, sp(90, true)), (0.0, 0.0));
        assert_eq!(
            display_to_image((1.0, 1.0), R, sp(90, true)),
            (100.0, 100.0)
        );
        // Flip alone mirrors columns.
        assert_eq!(display_to_image((0.0, 0.25), R, sp(0, true)), (100.0, 25.0));
    }

    #[test]
    fn display_units_use_the_rect_offset() {
        let r = PixelRect {
            left: 10.0,
            top: 20.0,
            right: 30.0,
            bottom: 60.0,
        };
        assert_eq!(display_to_image((0.5, 0.5), r, sp(0, false)), (20.0, 40.0));
    }

    fn presentation(area: Option<DisplayedArea>, spatial: Spatial) -> ImagePresentation {
        ImagePresentation {
            voi: None,
            shape: crate::pr::LutShape::Identity,
            shutter: Default::default(),
            displayed_area: area,
            spatial,
            graphics: vec![],
            texts: vec![],
            overlays: vec![],
            shutter_overlay: None,
            palette: None,
        }
    }

    #[test]
    fn rotation_then_flip_matches_dicom_for_every_angle() {
        let view = (100.0, 100.0);
        for rotation in [0u16, 90, 180, 270] {
            for flip in [false, true] {
                let spatial = sp(rotation, flip);
                let p = presentation(None, spatial);
                let cam = pr_camera(&p, (4, 2), 1.0, view, 1.0, None);
                // DICOM by hand: centred point, rotate clockwise (x, y) -> (-y, x), then mirror x.
                let hand = |q: (f64, f64)| {
                    let mut v = (q.0 - 2.0, q.1 - 1.0);
                    for _ in 0..rotation / 90 {
                        v = (-v.1, v.0);
                    }
                    if flip {
                        v.0 = -v.0;
                    }
                    v
                };
                for corner in [(0.0, 0.0), (4.0, 0.0), (0.0, 2.0), (4.0, 2.0)] {
                    let got = cam.image_to_screen(corner, view);
                    let d = hand(corner);
                    let want = (50.0 + d.0 * cam.scale, 50.0 + d.1 * cam.scale);
                    assert!(
                        (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9,
                        "{rotation} {flip} {corner:?}: {got:?} vs {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn scale_to_fit_frames_the_displayed_area() {
        let p = presentation(Some(area((99, 99), (158, 158))), sp(0, false));
        let cam = pr_camera(&p, (256, 256), 1.0, (600.0, 300.0), 1.0, None);
        assert_eq!(cam.center, (128.0, 128.0));
        assert!((cam.scale - 5.0).abs() < 1e-9, "{}", cam.scale);
    }

    #[test]
    fn scale_to_fit_swaps_axes_for_odd_quarter_turns() {
        // 60 columns x 20 rows, rotated 90: shown 20 wide x 60 tall in 300 x 600.
        let p = presentation(Some(area((1, 1), (60, 20))), sp(90, false));
        let cam = pr_camera(&p, (100, 100), 1.0, (300.0, 600.0), 1.0, None);
        assert!((cam.scale - 10.0).abs() < 1e-9, "{}", cam.scale);
    }

    #[test]
    fn true_size_takes_scale_from_column_spacing_and_aspect_from_ratio() {
        let mut a = area((1, 1), (100, 100));
        a.size_mode = SizeMode::TrueSize {
            spacing_mm: (0.5, 0.25),
        };
        let p = presentation(Some(a), sp(0, false));
        let cam = pr_camera(&p, (100, 100), 1.0, (50.0, 50.0), 1.0, None);
        assert!((cam.scale - 0.25 * 96.0 / 25.4).abs() < 1e-9);
        assert_eq!(cam.pixel_aspect, 2.0);
    }

    #[test]
    fn area_pixel_aspect_wins_over_the_image_aspect() {
        let mut a = area((1, 1), (100, 100));
        a.pixel_aspect = Some(2.0);
        let p = presentation(Some(a), sp(0, false));
        let cam = pr_camera(&p, (100, 100), 1.5, (50.0, 50.0), 1.0, None);
        assert_eq!(cam.pixel_aspect, 2.0);
        let p = presentation(Some(area((1, 1), (100, 100))), sp(0, false));
        assert_eq!(
            pr_camera(&p, (100, 100), 1.5, (50.0, 50.0), 1.0, None).pixel_aspect,
            1.5
        );
    }

    #[test]
    fn magnify_and_true_size_scales() {
        let mut a = area((1, 1), (100, 100));
        a.size_mode = SizeMode::Magnify(2.0);
        let p = presentation(Some(a), sp(0, false));
        assert_eq!(
            pr_camera(&p, (100, 100), 1.0, (50.0, 50.0), 2.0, None).scale,
            4.0
        );
        a.size_mode = SizeMode::TrueSize {
            spacing_mm: (0.5, 0.5),
        };
        let p = presentation(Some(a), sp(0, false));
        let cam = pr_camera(&p, (100, 100), 1.0, (50.0, 50.0), 1.0, None);
        assert!((cam.scale - 0.5 * 96.0 / 25.4).abs() < 1e-9);
        assert_eq!(cam.pixel_aspect, 1.0);
    }

    #[test]
    fn user_orientation_replaces_the_pr_one() {
        let p = presentation(None, sp(90, true));
        let own = pr_camera(&p, (4, 2), 1.0, (100.0, 100.0), 1.0, None);
        assert_eq!(
            (own.quarter_turns, own.flip_h, own.flip_v),
            (3, true, false)
        );
        let user = pr_camera(&p, (4, 2), 1.0, (100.0, 100.0), 1.0, Some((1, false, true)));
        assert_eq!(
            (user.quarter_turns, user.flip_h, user.flip_v),
            (1, false, true)
        );
    }

    #[test]
    fn interpolated_curve_passes_through_its_points() {
        let pts = [(0.0, 0.0), (10.0, 5.0), (20.0, 0.0), (25.0, 12.0)];
        for closed in [false, true] {
            let curve = interpolated_points(&pts, closed, 8);
            for (i, p) in pts.iter().enumerate() {
                let q = curve[i * 8];
                assert!((q.0 - p.0).abs() < 1e-9 && (q.1 - p.1).abs() < 1e-9);
            }
            assert_eq!(curve.len(), if closed { 32 } else { 25 });
        }
        assert_eq!(circle_points((0.0, 0.0), (3.0, 4.0)).len(), 64);
        let e = ellipse_points([(-4.0, 0.0), (4.0, 0.0)], [(0.0, -2.0), (0.0, 2.0)]);
        assert!((e[0].0 - 4.0).abs() < 1e-9 && e[0].1.abs() < 1e-9);
        assert!((e[16].1 - 2.0).abs() < 1e-9);
    }
}
