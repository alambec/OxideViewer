//! Fixtures and pixel modules shared by the codec tests (see
//! `tests/fixtures/codec/README.md`): slice 33 of the phantom (256 × 256,
//! 12 bits stored in 16, unsigned), the same slice with signed 16-bit HU
//! values, a 32 × 16 RGB gradient and the 128 × 128 colour chart of the seed.

use super::{DecodedImage, decode_frame};
use crate::image::{ImageFrame, PixelData, decode_native};
use crate::study::{Photometric, PixelModule};

/// The bytes of fixture `$name.bin`.
macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codec/",
            $name,
            ".bin"
        ))
        .as_slice()
    };
}
pub(crate) use fixture;

/// pydicom's rendering of a colour fixture (`color-*.rgb`).
macro_rules! rendered {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codec/",
            $name,
            ".rgb"
        ))
        .as_slice()
    };
}
pub(crate) use rendered;

pub fn phantom(signed: bool) -> PixelModule {
    PixelModule {
        rows: 256,
        columns: 256,
        samples_per_pixel: 1,
        photometric: Photometric::Monochrome2,
        bits_allocated: 16,
        bits_stored: if signed { 16 } else { 12 },
        high_bit: if signed { 15 } else { 11 },
        signed,
        planar_configuration: 0,
        number_of_frames: 1,
    }
}

pub fn rgb() -> PixelModule {
    PixelModule {
        rows: 16,
        columns: 32,
        samples_per_pixel: 3,
        photometric: Photometric::Rgb,
        bits_allocated: 8,
        bits_stored: 8,
        high_bit: 7,
        signed: false,
        planar_configuration: 0,
        number_of_frames: 1,
    }
}

pub fn reference(native: &[u8], pm: &PixelModule) -> ImageFrame {
    decode_native(native, pm).unwrap()
}

/// The 128 × 128 colour chart of the seed, stored as `photometric`.
pub fn chart(photometric: Photometric) -> PixelModule {
    PixelModule {
        rows: 128,
        columns: 128,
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

/// Centres of the chart's bars and squares (`oxideviewer_seed::color::chart_patches`).
fn patch_centres() -> Vec<(usize, usize)> {
    let bars = (0..8).map(|i| (16 * i + 8, 32));
    let squares = (0..4).map(|i| (32 * i + 16, 112));
    bars.chain(squares).collect()
}

/// Largest difference per channel from pydicom's rendering, over the
/// whole image or only at the patch centres.
pub fn worst_against(decoded: &DecodedImage, expected: &[u8], centres_only: bool) -> u8 {
    assert_eq!(decoded.photometric, Photometric::Rgb);
    let PixelData::Rgb8(rgb) = &decoded.frame.data else {
        panic!("RGB frame expected");
    };
    assert_eq!(rgb.len(), expected.len());
    let pixels: Vec<usize> = if centres_only {
        patch_centres().iter().map(|&(x, y)| y * 128 + x).collect()
    } else {
        (0..128 * 128).collect()
    };
    pixels
        .iter()
        .flat_map(|&p| (0..3).map(move |c| p * 3 + c))
        .map(|i| rgb[i].abs_diff(expected[i]))
        .max()
        .unwrap()
}

pub fn check_colour(
    bytes: &[u8],
    uid: &str,
    photometric: Photometric,
    expected: &[u8],
    centres_only: bool,
) -> u8 {
    let decoded = decode_frame(bytes, uid, &chart(photometric), None).unwrap();
    worst_against(&decoded, expected, centres_only)
}
