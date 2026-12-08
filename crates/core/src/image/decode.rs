//! Decoding of native (uncompressed, little-endian) pixel data.

use super::{ModalityLut, color};
use crate::study::PixelModule;

/// Decoded samples of one frame.
#[derive(Debug, Clone, PartialEq)]
pub enum PixelData {
    U8(Vec<u8>),
    U16(Vec<u16>),
    I16(Vec<i16>),
    /// 32-bit samples (RT Dose grids).
    U32(Vec<u32>),
    I32(Vec<i32>),
    /// Interleaved RGB triplets.
    Rgb8(Vec<u8>),
}

/// One decoded frame.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageFrame {
    pub width: u32,
    pub height: u32,
    pub data: PixelData,
}

/// Pixel data that cannot be decoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("pixel data too short: expected {expected} bytes, got {actual}")]
    ShortBuffer { expected: usize, actual: usize },
    #[error("unsupported pixel format: {0}")]
    Unsupported(String),
    #[error("frame dimensions exceed addressable memory")]
    TooLarge,
    /// A frame of a video transfer syntax (`crate::video`): the stream is
    /// read whole by the video cell, never asked frame by frame nor
    /// transcoded.
    #[error("video transfer syntax {0}: played as a video, not frame by frame")]
    Video(String),
}

impl ImageFrame {
    /// Stored (pre-modality-LUT) value of a monochrome pixel.
    pub fn stored_value(&self, x: u32, y: u32) -> Option<f64> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y * self.width + x) as usize;
        match &self.data {
            PixelData::U8(v) => Some(f64::from(v[i])),
            PixelData::U16(v) => Some(f64::from(v[i])),
            PixelData::I16(v) => Some(f64::from(v[i])),
            PixelData::U32(v) => Some(f64::from(v[i])),
            PixelData::I32(v) => Some(f64::from(v[i])),
            PixelData::Rgb8(_) => None,
        }
    }

    /// Smallest and largest stored values of a monochrome frame.
    pub fn min_max(&self) -> Option<(f64, f64)> {
        fn fold<T: Copy + Into<f64>>(v: &[T]) -> Option<(f64, f64)> {
            v.iter().map(|&x| x.into()).fold(None, |acc, x| match acc {
                None => Some((x, x)),
                Some((lo, hi)) => Some((f64::min(lo, x), f64::max(hi, x))),
            })
        }
        match &self.data {
            PixelData::U8(v) => fold(v),
            PixelData::U16(v) => fold(v),
            PixelData::I16(v) => fold(v),
            PixelData::U32(v) => fold(v),
            PixelData::I32(v) => fold(v),
            PixelData::Rgb8(_) => None,
        }
    }

    /// Monochrome samples after the modality LUT (empty for colour frames).
    pub fn modality_values(&self, lut: &ModalityLut) -> Vec<f32> {
        fn map<T: Copy + Into<f64>>(v: &[T], lut: &ModalityLut) -> Vec<f32> {
            v.iter().map(|&x| lut.apply(x.into()) as f32).collect()
        }
        match &self.data {
            PixelData::U8(v) => map(v, lut),
            PixelData::U16(v) => map(v, lut),
            PixelData::I16(v) => map(v, lut),
            PixelData::U32(v) => map(v, lut),
            PixelData::I32(v) => map(v, lut),
            PixelData::Rgb8(_) => Vec::new(),
        }
    }
}

/// Size in bytes of one native frame, or `None` if it does not fit in `usize`
/// (32 bits on wasm). A 4:2:2 frame has two samples per pixel (`Y1 Y2 Cb
/// Cr` per pair).
pub fn frame_byte_len(pm: &PixelModule) -> Option<usize> {
    let samples = if pm.samples_per_pixel == 3 && pm.photometric.is_422() {
        2
    } else {
        usize::from(pm.samples_per_pixel)
    };
    usize::from(pm.rows)
        .checked_mul(usize::from(pm.columns))?
        .checked_mul(samples)?
        .checked_mul(usize::from(pm.bits_allocated))
        .map(|bits| bits / 8)
}

/// Decodes one frame of native little-endian pixel data. Colour samples are
/// converted to interleaved RGB from the interpretation `pm.photometric`
/// says they have (4:2:2 expanded first); an interpretation that cannot be
/// converted is refused, never shown as it is.
pub fn decode_native(bytes: &[u8], pm: &PixelModule) -> Result<ImageFrame, DecodeError> {
    // `expected` first: once it fits, the pixel count below cannot overflow.
    let expected = frame_byte_len(pm).ok_or(DecodeError::TooLarge)?;
    let pixels = usize::from(pm.rows) * usize::from(pm.columns);
    let samples = usize::from(pm.samples_per_pixel);
    let unsupported = || {
        DecodeError::Unsupported(format!(
            "{} sample(s) of {} bits",
            pm.samples_per_pixel, pm.bits_allocated
        ))
    };
    if !matches!(
        (samples, pm.bits_allocated),
        (1, 8) | (1, 16) | (1, 32) | (3, 8)
    ) {
        return Err(unsupported());
    }
    let bits_stored = pm.bits_stored;
    if bits_stored == 0
        || bits_stored > pm.bits_allocated
        || pm.high_bit >= pm.bits_allocated
        || pm.high_bit + 1 < bits_stored
    {
        return Err(DecodeError::Unsupported(format!(
            "bits stored {bits_stored} / high bit {} in {} allocated bits",
            pm.high_bit, pm.bits_allocated
        )));
    }
    if pm.signed && pm.bits_allocated == 8 {
        return Err(DecodeError::Unsupported("signed 8-bit pixels".into()));
    }
    // Number of unused low-order bits below the stored value.
    let shift = pm.high_bit + 1 - bits_stored;
    if bytes.len() < expected {
        return Err(DecodeError::ShortBuffer {
            expected,
            actual: bytes.len(),
        });
    }
    let bytes = &bytes[..expected];
    let data = match (samples, pm.bits_allocated) {
        (1, 8) => {
            let mask = (1u16 << bits_stored) - 1;
            PixelData::U8(
                bytes
                    .iter()
                    .map(|&b| ((u16::from(b) >> shift) & mask) as u8)
                    .collect(),
            )
        }
        (1, 16) => decode_16(bytes, bits_stored, shift, pm.signed),
        (1, 32) => decode_32(bytes, bits_stored, shift, pm.signed),
        _ => {
            let mut samples = if pm.photometric.is_422() {
                if pm.planar_configuration == 1 {
                    return Err(DecodeError::Unsupported(
                        "4:2:2 en configuration planaire".into(),
                    ));
                }
                color::expand_422(bytes, pm.columns, pm.rows)?
            } else if pm.planar_configuration == 1 {
                let (r, rest) = bytes.split_at(pixels);
                let (g, b) = rest.split_at(pixels);
                (0..pixels).flat_map(|i| [r[i], g[i], b[i]]).collect()
            } else {
                bytes.to_vec()
            };
            color::to_rgb(&mut samples, &pm.photometric)?;
            PixelData::Rgb8(samples)
        }
    };
    Ok(ImageFrame {
        width: u32::from(pm.columns),
        height: u32::from(pm.rows),
        data,
    })
}

fn decode_16(bytes: &[u8], bits_stored: u16, shift: u16, signed: bool) -> PixelData {
    let mask = if bits_stored == 16 {
        u16::MAX
    } else {
        (1u16 << bits_stored) - 1
    };
    let raw = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(move |&c| (u16::from_le_bytes(c) >> shift) & mask);
    if signed {
        let extend = 16 - bits_stored;
        // Move the sign bit into bit 15, then arithmetic-shift back to extend it.
        PixelData::I16(raw.map(|v| ((v << extend) as i16) >> extend).collect())
    } else {
        PixelData::U16(raw.collect())
    }
}

fn decode_32(bytes: &[u8], bits_stored: u16, shift: u16, signed: bool) -> PixelData {
    let mask = if bits_stored == 32 {
        u32::MAX
    } else {
        (1u32 << bits_stored) - 1
    };
    let raw = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(move |&c| (u32::from_le_bytes(c) >> shift) & mask);
    if signed {
        let extend = 32 - bits_stored;
        PixelData::I32(raw.map(|v| ((v << extend) as i32) >> extend).collect())
    } else {
        PixelData::U32(raw.collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::study::Photometric;

    fn pm(
        rows: u16,
        columns: u16,
        bits_allocated: u16,
        bits_stored: u16,
        signed: bool,
    ) -> PixelModule {
        PixelModule {
            rows,
            columns,
            samples_per_pixel: 1,
            photometric: Photometric::Monochrome2,
            bits_allocated,
            bits_stored,
            high_bit: bits_stored - 1,
            signed,
            planar_configuration: 0,
            number_of_frames: 1,
        }
    }

    #[test]
    fn decode_unsigned_16_little_endian() {
        let f = decode_native(&[0x34, 0x12, 0xFF, 0x0F], &pm(1, 2, 16, 16, false)).unwrap();
        assert_eq!((f.width, f.height), (2, 1));
        assert_eq!(f.data, PixelData::U16(vec![0x1234, 0x0FFF]));
    }

    #[test]
    fn decode_masks_unused_high_bits() {
        let f = decode_native(&[0x23, 0xF1], &pm(1, 1, 16, 12, false)).unwrap();
        assert_eq!(f.data, PixelData::U16(vec![0x0123]));
    }

    #[test]
    fn decode_signed_12_bits_extends_sign() {
        let bytes = [0xFF, 0x0F, 0x00, 0x08, 0xFF, 0x07];
        let f = decode_native(&bytes, &pm(1, 3, 16, 12, true)).unwrap();
        assert_eq!(f.data, PixelData::I16(vec![-1, -2048, 2047]));
    }

    #[test]
    fn decode_signed_16_bits() {
        let f = decode_native(&[0x00, 0xFC], &pm(1, 1, 16, 16, true)).unwrap();
        assert_eq!(f.data, PixelData::I16(vec![-1024]));
    }

    #[test]
    fn decode_8_bit_mono_and_rgb_planar_to_interleaved() {
        let f = decode_native(&[7, 9], &pm(1, 2, 8, 8, false)).unwrap();
        assert_eq!(f.data, PixelData::U8(vec![7, 9]));

        let mut rgb = pm(1, 2, 8, 8, false);
        rgb.samples_per_pixel = 3;
        rgb.photometric = Photometric::Rgb;
        let interleaved = decode_native(&[1, 2, 3, 4, 5, 6], &rgb).unwrap();
        assert_eq!(interleaved.data, PixelData::Rgb8(vec![1, 2, 3, 4, 5, 6]));
        rgb.planar_configuration = 1;
        let planar = decode_native(&[10, 11, 20, 21, 30, 31], &rgb).unwrap();
        assert_eq!(planar.data, PixelData::Rgb8(vec![10, 20, 30, 11, 21, 31]));
    }

    fn colour(photometric: Photometric, columns: u16) -> PixelModule {
        PixelModule {
            samples_per_pixel: 3,
            photometric,
            ..pm(1, columns, 8, 8, false)
        }
    }

    #[test]
    fn ybr_422_frame_is_two_bytes_per_pixel() {
        assert_eq!(frame_byte_len(&colour(Photometric::YbrFull422, 4)), Some(8));
        assert_eq!(
            frame_byte_len(&colour(Photometric::YbrPartial422, 4)),
            Some(8)
        );
        assert_eq!(frame_byte_len(&colour(Photometric::YbrFull, 4)), Some(12));
        // White and black pairs, expanded and converted.
        let f = decode_native(
            &[255, 255, 128, 128, 0, 0, 128, 128],
            &colour(Photometric::YbrFull422, 4),
        )
        .unwrap();
        assert_eq!(
            f.data,
            PixelData::Rgb8(vec![255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0])
        );
    }

    #[test]
    fn planar_422_is_refused() {
        let mut m = colour(Photometric::YbrFull422, 4);
        m.planar_configuration = 1;
        assert!(matches!(
            decode_native(&[0; 8], &m),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn unknown_colour_interpretations_are_refused() {
        assert!(matches!(
            decode_native(&[0; 6], &colour(Photometric::Other("CMY".into()), 2)),
            Err(DecodeError::Unsupported(_))
        ));
        let f = decode_native(
            &[255, 128, 128, 0, 128, 128],
            &colour(Photometric::YbrFull, 2),
        )
        .unwrap();
        assert_eq!(f.data, PixelData::Rgb8(vec![255, 255, 255, 0, 0, 0]));
    }

    #[test]
    fn decode_rejects_short_buffer() {
        let err = decode_native(&[0; 6], &pm(2, 2, 16, 16, false)).unwrap_err();
        assert_eq!(
            err,
            DecodeError::ShortBuffer {
                expected: 8,
                actual: 6
            }
        );
    }

    #[test]
    fn decode_32_bit_unsigned() {
        let bytes: Vec<u8> = [0u32, 6_600_000, u32::MAX]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let f = decode_native(&bytes, &pm(1, 3, 32, 32, false)).unwrap();
        assert_eq!(f.data, PixelData::U32(vec![0, 6_600_000, u32::MAX]));
        assert_eq!(f.min_max(), Some((0.0, f64::from(u32::MAX))));
        let lut = ModalityLut {
            slope: 1e-5,
            intercept: 0.0,
        };
        assert_eq!(f.modality_values(&lut)[1], 66.0);
    }

    #[test]
    fn decode_32_bit_signed_extends_the_sign() {
        let bytes: Vec<u8> = [0x00FF_FFFFu32, 0x0080_0000, 5]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let f = decode_native(&bytes, &pm(1, 3, 32, 24, true)).unwrap();
        assert_eq!(f.data, PixelData::I32(vec![-1, -8_388_608, 5]));
        assert_eq!(f.stored_value(0, 0), Some(-1.0));
    }

    #[test]
    fn decode_32_bit_short_buffer() {
        assert_eq!(
            decode_native(&[0; 7], &pm(1, 2, 32, 32, false)).unwrap_err(),
            DecodeError::ShortBuffer {
                expected: 8,
                actual: 7
            }
        );
    }

    #[test]
    fn decode_rejects_24_bit_allocation() {
        assert!(matches!(
            decode_native(&[0; 3], &pm(1, 1, 24, 24, false)),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn decode_rejects_dimensions_overflowing_usize() {
        let err = decode_native(&[0; 4], &pm(u16::MAX, u16::MAX, 16, 16, false)).unwrap_err();
        assert!(matches!(
            err,
            DecodeError::TooLarge | DecodeError::ShortBuffer { .. }
        ));
        assert_eq!(
            frame_byte_len(&pm(32768, 32768, 16, 16, false)),
            Some(1 << 31)
        );
    }

    #[test]
    fn decode_honours_high_bit_above_bits_stored() {
        let mut m = pm(1, 1, 16, 12, false);
        m.high_bit = 15;
        let f = decode_native(&0xABC0u16.to_le_bytes(), &m).unwrap();
        assert_eq!(f.data, PixelData::U16(vec![0x0ABC]));
        m.signed = true;
        let f = decode_native(&0xFFF0u16.to_le_bytes(), &m).unwrap();
        assert_eq!(f.data, PixelData::I16(vec![-1]));
    }

    #[test]
    fn decode_rejects_inconsistent_high_bit() {
        let mut m = pm(1, 1, 16, 12, false);
        m.high_bit = 16;
        assert!(matches!(
            decode_native(&[0; 2], &m),
            Err(DecodeError::Unsupported(_))
        ));
        m.high_bit = 10;
        assert!(matches!(
            decode_native(&[0; 2], &m),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn decode_8_bit_masks_and_rejects_signed() {
        let f = decode_native(&[0xF5], &pm(1, 1, 8, 4, false)).unwrap();
        assert_eq!(f.data, PixelData::U8(vec![0x05]));
        assert!(matches!(
            decode_native(&[0xFF], &pm(1, 1, 8, 8, true)),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn stored_value_and_min_max() {
        let f = decode_native(&[0x00, 0xFC, 0x10, 0x00], &pm(1, 2, 16, 16, true)).unwrap();
        assert_eq!(f.stored_value(0, 0), Some(-1024.0));
        assert_eq!(f.stored_value(1, 0), Some(16.0));
        assert_eq!(f.stored_value(2, 0), None);
        assert_eq!(f.min_max(), Some((-1024.0, 16.0)));
    }

    #[test]
    fn modality_values_apply_slope_intercept() {
        let f = decode_native(&[0x00, 0x04], &pm(1, 1, 16, 16, false)).unwrap();
        let lut = ModalityLut {
            slope: 1.0,
            intercept: -1024.0,
        };
        assert_eq!(f.modality_values(&lut), vec![0.0]);
    }
}
