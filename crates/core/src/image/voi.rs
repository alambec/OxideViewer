//! VOI LUT functions (PS3.3 C.11.2.1.2).

use super::{VoiFunction, VoiWindow};

impl VoiWindow {
    /// Maps a modality value to a display intensity in `[0, 1]`.
    pub fn apply(&self, x: f64) -> f64 {
        let c = self.center;
        match self.function {
            VoiFunction::Linear => {
                let w = self.width.max(1.0);
                let low = c - 0.5 - (w - 1.0) / 2.0;
                let high = c - 0.5 + (w - 1.0) / 2.0;
                if x <= low {
                    0.0
                } else if x > high {
                    1.0
                } else {
                    (x - (c - 0.5)) / (w - 1.0) + 0.5
                }
            }
            VoiFunction::LinearExact => {
                let w = self.width.max(f64::MIN_POSITIVE);
                if x <= c - w / 2.0 {
                    0.0
                } else if x > c + w / 2.0 {
                    1.0
                } else {
                    (x - c) / w + 0.5
                }
            }
            VoiFunction::Sigmoid => {
                let w = self.width.max(f64::MIN_POSITIVE);
                1.0 / (1.0 + (-4.0 * (x - c) / w).exp())
            }
        }
    }

    /// A linear window spanning `[min, max]`, used when the dataset has none.
    pub fn from_min_max(min: f64, max: f64) -> VoiWindow {
        VoiWindow {
            center: (min + max) / 2.0,
            width: (max - min).max(1.0),
            function: VoiFunction::Linear,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{VoiFunction, VoiWindow};

    fn window(center: f64, width: f64, function: VoiFunction) -> VoiWindow {
        VoiWindow {
            center,
            width,
            function,
        }
    }

    #[test]
    fn voi_linear_matches_ps3_3_c_11_2_1_2_1() {
        let w = window(40.0, 400.0, VoiFunction::Linear);
        assert_eq!(w.apply(-160.0), 0.0);
        assert_eq!(w.apply(-1000.0), 0.0);
        assert_eq!(w.apply(239.5), 1.0);
        assert_eq!(w.apply(39.5), 0.5);
    }

    #[test]
    fn voi_linear_exact_and_sigmoid() {
        let exact = window(0.0, 100.0, VoiFunction::LinearExact);
        assert_eq!(exact.apply(-50.0), 0.0);
        assert_eq!(exact.apply(0.0), 0.5);
        assert_eq!(exact.apply(51.0), 1.0);
        let sigmoid = window(0.0, 100.0, VoiFunction::Sigmoid);
        assert_eq!(sigmoid.apply(0.0), 0.5);
        assert!(sigmoid.apply(1000.0) > 0.99);
    }

    #[test]
    fn voi_linear_tolerates_tiny_width() {
        let w = window(10.0, 0.0, VoiFunction::Linear);
        assert_eq!(w.apply(9.0), 0.0);
        assert_eq!(w.apply(10.0), 1.0);
    }

    #[test]
    fn from_min_max_covers_full_range() {
        let w = VoiWindow::from_min_max(-1024.0, 3071.0);
        assert_eq!((w.center, w.width), (1023.5, 4095.0));
        assert_eq!(w.function, VoiFunction::Linear);
        assert_eq!(VoiWindow::from_min_max(5.0, 5.0).width, 1.0);
    }
}
