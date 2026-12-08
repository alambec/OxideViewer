//! 2D viewport camera (image ↔ screen transforms) and mouse interaction math.

use crate::image::VoiWindow;

/// Smallest and largest zoom, in screen pixels per image column.
pub const MIN_SCALE: f64 = 0.05;
pub const MAX_SCALE: f64 = 50.0;

/// Zoom bounds, in screen pixels per image column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleLimits {
    pub min: f64,
    pub max: f64,
}

/// Bounds of image stacks (CT, MR…).
pub const STACK_LIMITS: ScaleLimits = ScaleLimits {
    min: MIN_SCALE,
    max: MAX_SCALE,
};

impl ScaleLimits {
    fn clamp(&self, scale: f64) -> f64 {
        scale.clamp(self.min, self.max.max(self.min))
    }
}

/// How an image is placed in a viewport.
///
/// Image coordinates are continuous: pixel `(c, r)` covers `[c, c+1) × [r, r+1)`.
/// Screen coordinates start at the top-left corner of the view, y pointing down.
/// `screen = view/2 + R·F·S·(p − center)` where `S` scales columns by `scale` and
/// rows by `scale · pixel_aspect`, `F` applies the flips and `R` the clockwise
/// quarter turns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera2D {
    /// Image point displayed at the centre of the view.
    pub center: (f64, f64),
    /// Screen pixels per image column.
    pub scale: f64,
    /// Row spacing / column spacing: height of a pixel relative to its width.
    pub pixel_aspect: f64,
    /// Clockwise quarter turns, `0..4`.
    pub quarter_turns: u8,
    pub flip_h: bool,
    pub flip_v: bool,
}

type Mat2 = [[f64; 2]; 2];

fn mul(a: Mat2, b: Mat2) -> Mat2 {
    [
        [
            a[0][0] * b[0][0] + a[0][1] * b[1][0],
            a[0][0] * b[0][1] + a[0][1] * b[1][1],
        ],
        [
            a[1][0] * b[0][0] + a[1][1] * b[1][0],
            a[1][0] * b[0][1] + a[1][1] * b[1][1],
        ],
    ]
}

fn apply(m: Mat2, v: (f64, f64)) -> (f64, f64) {
    (m[0][0] * v.0 + m[0][1] * v.1, m[1][0] * v.0 + m[1][1] * v.1)
}

fn inverse(m: Mat2) -> Mat2 {
    let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    [
        [m[1][1] / det, -m[0][1] / det],
        [-m[1][0] / det, m[0][0] / det],
    ]
}

impl Camera2D {
    /// Whole image visible and centred, no rotation or flip.
    pub fn fit(image: (u32, u32), view: (f64, f64), pixel_aspect: f64) -> Camera2D {
        Camera2D::fit_limited(image, view, pixel_aspect, STACK_LIMITS)
    }

    /// `fit` within `limits` (e.g. a whole slide far below `MIN_SCALE`).
    pub fn fit_limited(
        image: (u32, u32),
        view: (f64, f64),
        pixel_aspect: f64,
        limits: ScaleLimits,
    ) -> Camera2D {
        let (w, h) = (f64::from(image.0.max(1)), f64::from(image.1.max(1)));
        let scale = (view.0 / w).min(view.1 / (h * pixel_aspect));
        Camera2D {
            center: (w / 2.0, h / 2.0),
            scale: limits.clamp(scale),
            pixel_aspect,
            quarter_turns: 0,
            flip_h: false,
            flip_v: false,
        }
    }

    /// Fits the whole image again, keeping the rotation and flips.
    pub fn refit(&self, image: (u32, u32), view: (f64, f64)) -> Camera2D {
        self.refit_limited(image, view, STACK_LIMITS)
    }

    /// `refit` within `limits`.
    pub fn refit_limited(
        &self,
        image: (u32, u32),
        view: (f64, f64),
        limits: ScaleLimits,
    ) -> Camera2D {
        let (w, h) = (f64::from(image.0.max(1)), f64::from(image.1.max(1)));
        let (screen_w, screen_h) = if self.quarter_turns % 2 == 1 {
            (h * self.pixel_aspect, w)
        } else {
            (w, h * self.pixel_aspect)
        };
        Camera2D {
            center: (w / 2.0, h / 2.0),
            scale: limits.clamp((view.0 / screen_w).min(view.1 / screen_h)),
            ..*self
        }
    }

    /// Image → screen linear part `R·F·S`.
    fn matrix(&self) -> Mat2 {
        let s = [[self.scale, 0.0], [0.0, self.scale * self.pixel_aspect]];
        let f = [
            [if self.flip_h { -1.0 } else { 1.0 }, 0.0],
            [0.0, if self.flip_v { -1.0 } else { 1.0 }],
        ];
        // One clockwise quarter turn with y pointing down: (x, y) → (−y, x).
        let r = match self.quarter_turns % 4 {
            0 => [[1.0, 0.0], [0.0, 1.0]],
            1 => [[0.0, -1.0], [1.0, 0.0]],
            2 => [[-1.0, 0.0], [0.0, -1.0]],
            _ => [[0.0, 1.0], [-1.0, 0.0]],
        };
        mul(r, mul(f, s))
    }

    pub fn image_to_screen(&self, p: (f64, f64), view: (f64, f64)) -> (f64, f64) {
        let d = apply(self.matrix(), (p.0 - self.center.0, p.1 - self.center.1));
        (view.0 / 2.0 + d.0, view.1 / 2.0 + d.1)
    }

    pub fn screen_to_image(&self, s: (f64, f64), view: (f64, f64)) -> (f64, f64) {
        let d = apply(
            inverse(self.matrix()),
            (s.0 - view.0 / 2.0, s.1 - view.1 / 2.0),
        );
        (self.center.0 + d.0, self.center.1 + d.1)
    }

    /// Multiplies the zoom by `factor`, keeping the image point under `screen` fixed.
    pub fn zoom_at(&mut self, screen: (f64, f64), factor: f64, view: (f64, f64)) {
        self.zoom_at_limited(screen, factor, view, STACK_LIMITS);
    }

    /// `zoom_at` within `limits`.
    pub fn zoom_at_limited(
        &mut self,
        screen: (f64, f64),
        factor: f64,
        view: (f64, f64),
        limits: ScaleLimits,
    ) {
        let anchor = self.screen_to_image(screen, view);
        self.scale = limits.clamp(self.scale * factor);
        let d = apply(
            inverse(self.matrix()),
            (screen.0 - view.0 / 2.0, screen.1 - view.1 / 2.0),
        );
        self.center = (anchor.0 - d.0, anchor.1 - d.1);
    }

    /// Moves the image by a screen-space displacement.
    pub fn pan(&mut self, d_screen: (f64, f64)) {
        let d = apply(inverse(self.matrix()), d_screen);
        self.center = (self.center.0 - d.0, self.center.1 - d.1);
    }

    pub fn rotate_right(&mut self) {
        self.quarter_turns = (self.quarter_turns + 1) % 4;
    }

    pub fn rotate_left(&mut self) {
        self.quarter_turns = (self.quarter_turns + 3) % 4;
    }

    /// Mirrors the displayed image left ↔ right, whatever the rotation.
    pub fn flip_horizontal(&mut self) {
        if self.quarter_turns.is_multiple_of(2) {
            self.flip_h = !self.flip_h;
        } else {
            self.flip_v = !self.flip_v;
        }
    }

    /// Mirrors the displayed image top ↔ bottom, whatever the rotation.
    pub fn flip_vertical(&mut self) {
        if self.quarter_turns.is_multiple_of(2) {
            self.flip_v = !self.flip_v;
        } else {
            self.flip_h = !self.flip_h;
        }
    }

    /// Column-major 3×3 matrix taking texture coordinates `(u, v) ∈ [0,1]²`
    /// (u rightwards, v downwards in the image) to WebGL clip space.
    pub fn clip_matrix(&self, image: (u32, u32), view: (f64, f64)) -> [f32; 9] {
        self.tile_clip_matrix((0.0, 0.0), (f64::from(image.0), f64::from(image.1)), view)
    }

    /// Like `clip_matrix` for a quad covering the image rectangle at
    /// `origin` of `size` (e.g. a slide tile, in base pixels).
    pub fn tile_clip_matrix(
        &self,
        origin: (f64, f64),
        size: (f64, f64),
        view: (f64, f64),
    ) -> [f32; 9] {
        let (w, h) = size;
        let m = self.matrix();
        // screen = view/2 + m·(origin + (u·w, v·h) − center); clip = (2·sx/vw − 1, 1 − 2·sy/vh).
        let (kx, ky) = (2.0 / view.0, -2.0 / view.1);
        let a = [
            [kx * m[0][0] * w, kx * m[0][1] * h],
            [ky * m[1][0] * w, ky * m[1][1] * h],
        ];
        let c = apply(m, (origin.0 - self.center.0, origin.1 - self.center.1));
        let t = (
            kx * (view.0 / 2.0 + c.0) - 1.0,
            ky * (view.1 / 2.0 + c.1) + 1.0,
        );
        [
            a[0][0] as f32,
            a[1][0] as f32,
            0.0,
            a[0][1] as f32,
            a[1][1] as f32,
            0.0,
            t.0 as f32,
            t.1 as f32,
            1.0,
        ]
    }
}

/// Window/level from a mouse drag: horizontal → width, vertical → center.
pub fn drag_window(voi: &VoiWindow, d_screen: (f64, f64)) -> VoiWindow {
    let sensitivity = voi.width.max(1.0) / 512.0;
    VoiWindow {
        center: voi.center + d_screen.1 * sensitivity,
        width: (voi.width + d_screen.0 * sensitivity).max(1.0),
        function: voi.function,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::VoiFunction;

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    fn unit_camera() -> Camera2D {
        Camera2D::fit((100, 100), (100.0, 100.0), 1.0)
    }

    #[test]
    fn fit_limited_allows_scales_below_min_scale() {
        let limits = ScaleLimits {
            min: 0.001,
            max: 4.0,
        };
        let c = Camera2D::fit_limited((78000, 30462), (1500.0, 900.0), 1.0, limits);
        assert!((c.scale - 1500.0 / 78000.0).abs() < 1e-12);
        assert!(c.scale < MIN_SCALE);
        // The stack fit keeps its bounds.
        assert_eq!(
            Camera2D::fit((78000, 30462), (1500.0, 900.0), 1.0).scale,
            MIN_SCALE
        );
        let r = c.refit_limited((78000, 30462), (750.0, 900.0), limits);
        assert!((r.scale - 750.0 / 78000.0).abs() < 1e-12);
    }

    #[test]
    fn zoom_at_limited_respects_the_limits() {
        let limits = ScaleLimits {
            min: 0.01,
            max: 4.0,
        };
        let mut c = Camera2D::fit_limited((1000, 1000), (100.0, 100.0), 1.0, limits);
        c.zoom_at_limited((10.0, 20.0), 1e6, (100.0, 100.0), limits);
        assert_eq!(c.scale, 4.0);
        c.zoom_at_limited((10.0, 20.0), 1e-9, (100.0, 100.0), limits);
        assert_eq!(c.scale, 0.01);
    }

    #[test]
    fn tile_clip_matrix_places_the_tile() {
        let view = (300.0, 200.0);
        let mut c = Camera2D::fit((1000, 800), view, 1.0);
        c.rotate_right();
        c.flip_horizontal();
        c.zoom_at((40.0, 70.0), 1.7, view);
        let (origin, size) = ((256.0, 512.0), (256.0, 128.0));
        let m = c.tile_clip_matrix(origin, size, view);
        let to_clip = |(u, v): (f64, f64)| {
            let x = f64::from(m[0]) * u + f64::from(m[3]) * v + f64::from(m[6]);
            let y = f64::from(m[1]) * u + f64::from(m[4]) * v + f64::from(m[7]);
            (x, y)
        };
        let screen_clip = |p: (f64, f64)| {
            let s = c.image_to_screen(p, view);
            (2.0 * s.0 / view.0 - 1.0, 1.0 - 2.0 * s.1 / view.1)
        };
        let near =
            |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5;
        assert!(near(to_clip((0.0, 0.0)), screen_clip(origin)));
        assert!(near(
            to_clip((1.0, 1.0)),
            screen_clip((origin.0 + size.0, origin.1 + size.1))
        ));
        // The whole-image matrix is the tile matrix of the whole image.
        assert_eq!(
            c.clip_matrix((1000, 800), view),
            c.tile_clip_matrix((0.0, 0.0), (1000.0, 800.0), view)
        );
    }

    #[test]
    fn fit_centers_and_contains_image() {
        let c = Camera2D::fit((512, 256), (800.0, 600.0), 1.0);
        assert_eq!(c.scale, 800.0 / 512.0);
        assert_eq!(c.center, (256.0, 128.0));
        assert_eq!((c.quarter_turns, c.flip_h, c.flip_v), (0, false, false));
    }

    #[test]
    fn fit_respects_pixel_aspect() {
        let c = Camera2D::fit((100, 100), (400.0, 400.0), 2.0);
        assert_eq!(c.scale, 2.0);
        let top = c.image_to_screen((50.0, 0.0), (400.0, 400.0));
        let bottom = c.image_to_screen((50.0, 100.0), (400.0, 400.0));
        assert!((bottom.1 - top.1 - 400.0).abs() < 1e-9);
    }

    #[test]
    fn screen_image_roundtrip_with_rotation_and_flips() {
        let view = (300.0, 200.0);
        for turns in 0..4 {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let c = Camera2D {
                        center: (40.0, 70.0),
                        scale: 1.7,
                        pixel_aspect: 1.3,
                        quarter_turns: turns,
                        flip_h,
                        flip_v,
                    };
                    let p = (12.5, 33.0);
                    assert!(close(
                        c.screen_to_image(c.image_to_screen(p, view), view),
                        p
                    ));
                }
            }
        }
    }

    #[test]
    fn rotate_right_moves_top_right_corner_to_bottom_right() {
        let mut c = unit_camera();
        c.rotate_right();
        assert!(close(
            c.image_to_screen((100.0, 0.0), (100.0, 100.0)),
            (100.0, 100.0)
        ));
        c.rotate_left();
        assert!(close(
            c.image_to_screen((100.0, 0.0), (100.0, 100.0)),
            (100.0, 0.0)
        ));
    }

    #[test]
    fn flip_horizontal_mirrors_columns() {
        let mut c = unit_camera();
        c.flip_horizontal();
        assert!(close(
            c.image_to_screen((0.0, 50.0), (100.0, 100.0)),
            (100.0, 50.0)
        ));
        c.flip_horizontal();
        c.flip_vertical();
        assert!(close(
            c.image_to_screen((50.0, 0.0), (100.0, 100.0)),
            (50.0, 100.0)
        ));
    }

    #[test]
    fn flip_horizontal_after_rotation_still_mirrors_screen_x() {
        let mut c = unit_camera();
        c.rotate_right();
        let before = c.image_to_screen((10.0, 20.0), (100.0, 100.0));
        c.flip_horizontal();
        let after = c.image_to_screen((10.0, 20.0), (100.0, 100.0));
        assert!(close(after, (100.0 - before.0, before.1)));
    }

    #[test]
    fn refit_keeps_orientation_and_fits_rotated_image() {
        let mut c = Camera2D::fit((512, 256), (800.0, 600.0), 1.0);
        c.rotate_right();
        c.flip_horizontal();
        c.zoom_at((10.0, 10.0), 3.0, (800.0, 600.0));
        let r = c.refit((512, 256), (800.0, 600.0));
        assert_eq!(
            (r.quarter_turns, r.flip_h, r.flip_v),
            (c.quarter_turns, c.flip_h, c.flip_v)
        );
        // Rotated, the image is 256 wide and 512 tall on screen.
        assert_eq!(r.scale, (800.0f64 / 256.0).min(600.0 / 512.0));
        assert_eq!(r.center, (256.0, 128.0));
    }

    #[test]
    fn zoom_at_keeps_point_under_cursor() {
        let mut c = unit_camera();
        c.rotate_right();
        let view = (100.0, 100.0);
        let cursor = (30.0, 40.0);
        let before = c.screen_to_image(cursor, view);
        c.zoom_at(cursor, 2.0, view);
        assert_eq!(c.scale, 2.0);
        assert!(close(c.screen_to_image(cursor, view), before));
    }

    #[test]
    fn zoom_is_clamped() {
        let mut c = unit_camera();
        for _ in 0..100 {
            c.zoom_at((50.0, 50.0), 2.0, (100.0, 100.0));
        }
        assert_eq!(c.scale, MAX_SCALE);
        for _ in 0..200 {
            c.zoom_at((50.0, 50.0), 0.5, (100.0, 100.0));
        }
        assert_eq!(c.scale, MIN_SCALE);
    }

    #[test]
    fn pan_moves_image_with_cursor() {
        let mut c = unit_camera();
        c.rotate_right();
        let view = (100.0, 100.0);
        let p = (20.0, 30.0);
        let before = c.image_to_screen(p, view);
        c.pan((7.0, -3.0));
        assert!(close(
            c.image_to_screen(p, view),
            (before.0 + 7.0, before.1 - 3.0)
        ));
    }

    #[test]
    fn clip_matrix_maps_texture_corners() {
        let c = unit_camera();
        let m = c.clip_matrix((100, 100), (100.0, 100.0));
        let apply = |u: f32, v: f32| (m[0] * u + m[3] * v + m[6], m[1] * u + m[4] * v + m[7]);
        let (x0, y0) = apply(0.0, 0.0);
        let (x1, y1) = apply(1.0, 1.0);
        assert!((x0 + 1.0).abs() < 1e-6 && (y0 - 1.0).abs() < 1e-6);
        assert!((x1 - 1.0).abs() < 1e-6 && (y1 + 1.0).abs() < 1e-6);
    }

    #[test]
    fn drag_window_changes_width_with_x_and_center_with_y() {
        let voi = VoiWindow {
            center: 40.0,
            width: 400.0,
            function: VoiFunction::Linear,
        };
        assert_eq!(drag_window(&voi, (512.0, 0.0)).width, 800.0);
        assert_eq!(drag_window(&voi, (0.0, 512.0)).center, 440.0);
        assert_eq!(drag_window(&voi, (-10_000.0, 0.0)).width, 1.0);
        assert_eq!(drag_window(&voi, (0.0, 0.0)).function, VoiFunction::Linear);
    }
}
