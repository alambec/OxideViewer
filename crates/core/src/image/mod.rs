//! Pixel decoding and grayscale transforms (modality LUT, VOI LUT).

pub mod codec;
pub mod color;
mod decode;
pub mod palette;
mod render;
mod voi;

pub use codec::{DecodedImage, decode_frame};
pub use color::ColorAdjust;
pub use decode::{DecodeError, ImageFrame, PixelData, decode_native, frame_byte_len};
pub use render::render_rgba;

/// Linear modality LUT (Rescale Slope / Intercept).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModalityLut {
    pub slope: f64,
    pub intercept: f64,
}

impl Default for ModalityLut {
    fn default() -> Self {
        ModalityLut {
            slope: 1.0,
            intercept: 0.0,
        }
    }
}

impl ModalityLut {
    pub fn apply(&self, stored: f64) -> f64 {
        stored * self.slope + self.intercept
    }
}

/// VOI LUT Function (0028,1056).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiFunction {
    #[default]
    Linear,
    LinearExact,
    Sigmoid,
}

impl VoiFunction {
    /// Parses the attribute value; unknown or absent values fall back to `Linear`.
    pub fn parse(value: &str) -> VoiFunction {
        match value.trim().to_ascii_uppercase().as_str() {
            "LINEAR_EXACT" => VoiFunction::LinearExact,
            "SIGMOID" => VoiFunction::Sigmoid,
            _ => VoiFunction::Linear,
        }
    }
}

/// A window (center/width) applied to modality values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiWindow {
    pub center: f64,
    pub width: f64,
    pub function: VoiFunction,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modality_lut_default_is_identity() {
        assert_eq!(ModalityLut::default().apply(42.0), 42.0);
        let lut = ModalityLut {
            slope: 2.0,
            intercept: -1024.0,
        };
        assert_eq!(lut.apply(1000.0), 976.0);
    }
}
