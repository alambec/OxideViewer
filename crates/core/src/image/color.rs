//! Colour samples: YCbCr → RGB (PS3.3 C.7.6.3.1.2), 4:2:2 expansion, and
//! what the samples a server delivers really are once it has transcoded
//! them.
//!
//! The conversions are the inverse of the formulas of PS3.3, computed in
//! `f32` and rounded half up then clamped, as pydicom's
//! `convert_color_space` does.

use super::DecodeError;
use super::codec::ts;
use crate::study::{Photometric, PixelModule};

/// Inverse of YBR_FULL (PS3.3 C.7.6.3.1.2, the JPEG File Interchange Format
/// coefficients): R = Y + 1.402 Cr', G = Y − 0.344136 Cb' − 0.714136 Cr',
/// B = Y + 1.772 Cb', where Cb' = Cb − 128 and Cr' = Cr − 128.
const CR_TO_R: f32 = 1.402;
const CB_TO_G: f32 = 0.114 * 1.772 / 0.587;
const CR_TO_G: f32 = 0.299 * 1.402 / 0.587;
const CB_TO_B: f32 = 1.772;
/// YBR_PARTIAL: Y in [16, 235], Cb and Cr in [16, 240] (PS3.3 C.7.6.3.1.2).
const PARTIAL_Y_OFFSET: f32 = 16.0;
const PARTIAL_Y_SCALE: f32 = 255.0 / 219.0;
const PARTIAL_C_SCALE: f32 = 255.0 / 224.0;

fn byte(v: f32) -> u8 {
    (v + 0.5).floor().clamp(0.0, 255.0) as u8
}

fn full_to_rgb(y: f32, cb: f32, cr: f32) -> [u8; 3] {
    [
        byte(y + CR_TO_R * cr),
        byte(y - CB_TO_G * cb - CR_TO_G * cr),
        byte(y + CB_TO_B * cb),
    ]
}

/// Interleaved YBR_FULL triplets → RGB, in place.
pub fn ybr_full_to_rgb(samples: &mut [u8]) {
    for px in samples.as_chunks_mut::<3>().0 {
        let [y, cb, cr] = px.map(f32::from);
        *px = full_to_rgb(y, cb - 128.0, cr - 128.0);
    }
}

/// Interleaved YBR_PARTIAL triplets → RGB, in place: the offsets of 16
/// and 128 removed, the ranges stretched to full, then as YBR_FULL.
pub fn ybr_partial_to_rgb(samples: &mut [u8]) {
    for px in samples.as_chunks_mut::<3>().0 {
        let [y, cb, cr] = px.map(f32::from);
        *px = full_to_rgb(
            (y - PARTIAL_Y_OFFSET) * PARTIAL_Y_SCALE,
            (cb - 128.0) * PARTIAL_C_SCALE,
            (cr - 128.0) * PARTIAL_C_SCALE,
        );
    }
}

/// Native 4:2:2 samples (`Y1 Y2 Cb Cr` per pair of pixels of a row) →
/// interleaved YCbCr triplets, each pair's chroma on both its pixels
/// (nearest neighbour, as pydicom). An odd number of columns is refused.
pub fn expand_422(bytes: &[u8], columns: u16, rows: u16) -> Result<Vec<u8>, DecodeError> {
    if columns % 2 == 1 {
        return Err(DecodeError::Unsupported(format!(
            "4:2:2 avec {columns} colonnes (nombre impair)"
        )));
    }
    let pixels = usize::from(columns)
        .checked_mul(usize::from(rows))
        .ok_or(DecodeError::TooLarge)?;
    let expected = pixels.checked_mul(2).ok_or(DecodeError::TooLarge)?;
    if bytes.len() < expected {
        return Err(DecodeError::ShortBuffer {
            expected,
            actual: bytes.len(),
        });
    }
    let mut out = Vec::with_capacity(pixels.checked_mul(3).ok_or(DecodeError::TooLarge)?);
    for &[y1, y2, cb, cr] in bytes[..expected].as_chunks::<4>().0 {
        out.extend_from_slice(&[y1, cb, cr, y2, cb, cr]);
    }
    Ok(out)
}

/// Interleaved samples of interpretation `photometric` → RGB, in place
/// (RGB and the JPEG 2000 transforms, already undone, are left as they are).
pub fn to_rgb(samples: &mut [u8], photometric: &Photometric) -> Result<(), DecodeError> {
    match photometric {
        Photometric::YbrFull | Photometric::YbrFull422 => ybr_full_to_rgb(samples),
        Photometric::YbrPartial422 => ybr_partial_to_rgb(samples),
        Photometric::Rgb | Photometric::YbrIct | Photometric::YbrRct => {}
        other => {
            return Err(DecodeError::Unsupported(format!(
                "couleur {}",
                other.as_dicom()
            )));
        }
    }
    Ok(())
}

/// Whether `uid` is one of the native (uncompressed) syntaxes.
pub fn is_native_syntax(uid: &str) -> bool {
    matches!(uid, ts::IMPLICIT_LE | ts::EXPLICIT_LE | ts::DEFLATED_LE)
}

/// What the colour samples of a frame delivered in native syntax
/// `delivered_syntax`, `len` bytes long, really are, when the instance is
/// stored in `stored_syntax` with interpretation `pm.photometric` (the
/// metadata keep the stored interpretation even when the server converted
/// the samples while transcoding, PS3.5 8.2):
/// - 4:2:2 is told by the length: 2 bytes per pixel are still 4:2:2, 3
///   bytes per pixel were converted to RGB (what Orthanc delivers of a JPEG
///   `YBR_FULL_422`);
/// - transcoded from a compressed syntax, `YBR_ICT` and `YBR_RCT` are RGB
///   (PS3.5 8.2.4), and `YBR_FULL` is RGB when stored as JPEG or JPEG 2000
///   (their decoders convert it), still YCbCr otherwise (JPEG-LS);
/// - otherwise the stored interpretation.
pub fn effective_photometric(
    pm: &PixelModule,
    stored_syntax: Option<&str>,
    delivered_syntax: &str,
    len: usize,
) -> Photometric {
    let stored = &pm.photometric;
    if !is_native_syntax(delivered_syntax) || pm.samples_per_pixel != 3 {
        return stored.clone();
    }
    let pixels = usize::from(pm.rows).saturating_mul(usize::from(pm.columns));
    if stored.is_422() {
        return if pixels > 0 && len >= pixels.saturating_mul(3) {
            Photometric::Rgb
        } else {
            stored.clone()
        };
    }
    let Some(stored_syntax) = stored_syntax.filter(|s| !is_native_syntax(s)) else {
        return stored.clone();
    };
    match stored {
        Photometric::YbrIct | Photometric::YbrRct => Photometric::Rgb,
        Photometric::YbrFull
            if matches!(
                stored_syntax,
                ts::JPEG_BASELINE
                    | ts::JPEG_EXTENDED
                    | ts::JPEG_LOSSLESS
                    | ts::JPEG_LOSSLESS_SV1
                    | ts::J2K_LOSSLESS
                    | ts::J2K
            ) =>
        {
            Photometric::Rgb
        }
        other => other.clone(),
    }
}

/// Brightness and contrast of a colour image, distinct from the window of
/// grey images: each channel `c` in [0, 1] becomes
/// `clamp((c − 0.5) · contrast + 0.5 + brightness, 0, 1)`, then the
/// inversion. The shader's `u_color` branch is its mirror.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorAdjust {
    /// In [−1, 1].
    pub brightness: f32,
    /// In [0.1, 8].
    pub contrast: f32,
}

impl Default for ColorAdjust {
    fn default() -> Self {
        ColorAdjust::IDENTITY
    }
}

/// CSS pixels of horizontal drag that multiply the contrast by e.
const CONTRAST_DRAG_PX: f64 = 200.0;
/// CSS pixels of vertical drag for the whole brightness range (−1 to 1).
const BRIGHTNESS_DRAG_PX: f64 = 800.0;

impl ColorAdjust {
    pub const IDENTITY: ColorAdjust = ColorAdjust {
        brightness: 0.0,
        contrast: 1.0,
    };
    pub const MIN_CONTRAST: f32 = 0.1;
    pub const MAX_CONTRAST: f32 = 8.0;

    /// Clamped to the ranges; a NaN part is the identity's.
    pub fn new(brightness: f32, contrast: f32) -> ColorAdjust {
        ColorAdjust {
            brightness: if brightness.is_nan() {
                0.0
            } else {
                brightness.clamp(-1.0, 1.0)
            },
            contrast: if contrast.is_nan() {
                1.0
            } else {
                contrast.clamp(Self::MIN_CONTRAST, Self::MAX_CONTRAST)
            },
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == ColorAdjust::IDENTITY
    }

    /// After a drag of `delta` CSS pixels with the window tool: to the
    /// right more contrast (× e every `CONTRAST_DRAG_PX`), up brighter.
    pub fn after_drag(&self, delta: (f64, f64)) -> ColorAdjust {
        ColorAdjust::new(
            self.brightness - (2.0 * delta.1 / BRIGHTNESS_DRAG_PX) as f32,
            self.contrast * (delta.0 / CONTRAST_DRAG_PX).exp() as f32,
        )
    }

    /// One channel, `invert` after the adjustment.
    pub fn apply(&self, v: u8, invert: bool) -> u8 {
        if self.is_identity() {
            return if invert { 255 - v } else { v };
        }
        let c = f32::from(v) / 255.0;
        let mut c = ((c - 0.5) * self.contrast + 0.5 + self.brightness).clamp(0.0, 1.0);
        if invert {
            c = 1.0 - c;
        }
        (c * 255.0).round() as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb_of(ybr: [u8; 3]) -> [u8; 3] {
        let mut px = ybr;
        ybr_full_to_rgb(&mut px);
        px
    }

    #[test]
    fn ybr_full_primaries() {
        // The YBR_FULL of white, black, red, green and blue (PS3.3 formulas).
        assert_eq!(rgb_of([255, 128, 128]), [255, 255, 255]);
        assert_eq!(rgb_of([0, 128, 128]), [0, 0, 0]);
        assert_eq!(rgb_of([76, 85, 255]), [254, 0, 0]);
        assert_eq!(rgb_of([150, 44, 21]), [0, 255, 1]);
        assert_eq!(rgb_of([29, 255, 107]), [0, 0, 254]);
        // Out-of-gamut YCbCr saturates instead of wrapping.
        assert_eq!(rgb_of([255, 255, 255]), [255, 121, 255]);
        assert_eq!(rgb_of([0, 0, 0]), [0, 135, 0]);
    }

    #[test]
    fn ybr_partial_offsets_are_removed() {
        let mut px = [16, 128, 128, 235, 128, 128, 126, 128, 128];
        ybr_partial_to_rgb(&mut px);
        assert_eq!(px, [0, 0, 0, 255, 255, 255, 128, 128, 128]);
    }

    #[test]
    fn expand_422_repeats_the_chroma_of_each_pair() {
        let packed = [10, 20, 101, 201, 30, 40, 50, 60];
        assert_eq!(
            expand_422(&packed, 4, 1).unwrap(),
            vec![10, 101, 201, 20, 101, 201, 30, 50, 60, 40, 50, 60]
        );
        assert_eq!(
            expand_422(&packed[..6], 4, 1),
            Err(DecodeError::ShortBuffer {
                expected: 8,
                actual: 6
            })
        );
    }

    #[test]
    fn odd_columns_in_422_are_refused() {
        assert!(matches!(
            expand_422(&[0; 12], 3, 2),
            Err(DecodeError::Unsupported(_))
        ));
    }

    fn colour(photometric: Photometric) -> PixelModule {
        PixelModule {
            rows: 2,
            columns: 4,
            samples_per_pixel: 3,
            photometric,
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            signed: false,
            planar_configuration: 0,
            number_of_frames: 1,
        }
    }

    #[test]
    fn server_transcoded_ybr_ict_is_rgb() {
        let pm = colour(Photometric::YbrIct);
        assert_eq!(
            effective_photometric(&pm, Some(ts::J2K), ts::EXPLICIT_LE, 24),
            Photometric::Rgb
        );
        // Delivered compressed: the codec decides.
        assert_eq!(
            effective_photometric(&pm, Some(ts::J2K), ts::J2K, 100),
            Photometric::YbrIct
        );
    }

    #[test]
    fn server_transcoded_ybr_full_422_of_rgb_length_is_rgb() {
        let pm = colour(Photometric::YbrFull422);
        for stored in [Some(ts::JPEG_BASELINE), None] {
            assert_eq!(
                effective_photometric(&pm, stored, ts::EXPLICIT_LE, 24),
                Photometric::Rgb
            );
        }
    }

    #[test]
    fn server_transcoded_ybr_full_422_of_422_length_is_expanded() {
        let pm = colour(Photometric::YbrFull422);
        assert_eq!(
            effective_photometric(&pm, Some(ts::JPEG_BASELINE), ts::EXPLICIT_LE, 16),
            Photometric::YbrFull422
        );
    }

    #[test]
    fn server_transcoded_ybr_full_depends_on_the_stored_codec() {
        let pm = colour(Photometric::YbrFull);
        let jpeg_ls = "1.2.840.10008.1.2.4.80";
        for (stored, expected) in [
            (Some(ts::JPEG_BASELINE), Photometric::Rgb),
            (Some(ts::J2K), Photometric::Rgb),
            (Some(jpeg_ls), Photometric::YbrFull),
            (Some(ts::EXPLICIT_LE), Photometric::YbrFull),
            (None, Photometric::YbrFull),
        ] {
            assert_eq!(
                effective_photometric(&pm, stored, ts::EXPLICIT_LE, 24),
                expected,
                "{stored:?}"
            );
        }
    }

    #[test]
    fn contrast_2_doubles_distance_to_mid_grey() {
        // 255 · ((v / 255 − 0.5) · 2 + 0.5) = 2v − 127.5.
        let a = ColorAdjust::new(0.0, 2.0);
        assert_eq!(a.apply(100, false), 73);
        assert_eq!(a.apply(150, false), 173);
        assert_eq!(a.apply(250, false), 255);
        assert_eq!(a.apply(10, false), 0);
        // 1.5v − 63.75.
        let a = ColorAdjust::new(0.0, 1.5);
        assert_eq!(a.apply(150, false), 161);
        assert_eq!(a.apply(100, false), 86);
    }

    #[test]
    fn brightness_saturates() {
        let a = ColorAdjust::new(0.5, 1.0);
        assert_eq!(a.apply(200, false), 255);
        assert_eq!(a.apply(0, false), 128);
        assert_eq!(ColorAdjust::new(-1.0, 1.0).apply(255, false), 0);
    }

    #[test]
    fn invert_after_adjust() {
        let a = ColorAdjust::new(0.25, 1.0);
        assert_eq!(a.apply(200, true), 0);
        assert_eq!(a.apply(0, true), 191);
        assert_eq!(ColorAdjust::IDENTITY.apply(10, true), 245);
    }

    #[test]
    fn adjust_bounds_are_clamped() {
        assert_eq!(ColorAdjust::new(3.0, 100.0), ColorAdjust::new(1.0, 8.0));
        assert_eq!(ColorAdjust::new(-3.0, 0.0), ColorAdjust::new(-1.0, 0.1));
        assert_eq!(ColorAdjust::new(f32::NAN, f32::NAN), ColorAdjust::IDENTITY);
        assert!(ColorAdjust::default().is_identity());
    }

    #[test]
    fn color_drag_right_increases_contrast() {
        let a = ColorAdjust::IDENTITY.after_drag((200.0, 0.0));
        assert!((a.contrast - std::f32::consts::E).abs() < 1e-5);
        assert_eq!(a.brightness, 0.0);
        let back = a.after_drag((-200.0, 0.0));
        assert!((back.contrast - 1.0).abs() < 1e-5);
    }

    #[test]
    fn color_drag_up_brightens() {
        let a = ColorAdjust::IDENTITY.after_drag((0.0, -40.0));
        assert!((a.brightness - 0.1).abs() < 1e-6);
        assert_eq!(a.contrast, 1.0);
        assert!(ColorAdjust::IDENTITY.after_drag((0.0, 40.0)).brightness < 0.0);
    }
}
