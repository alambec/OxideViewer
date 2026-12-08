//! 12-bit JPEG DCT (ITU-T T.81 extended sequential process, SOF1 at
//! P = 12, Huffman coded) through `oxiarc-jpeg`, which `jpeg-decoder` does
//! not read. Every other JPEG, 8-bit extended included, stays with
//! `jpeg-decoder` (`codec_for` chooses from the frame header).
//!
//! The frame header is read by `headers::jpeg_frame_header` and compared
//! with the pixel module before `oxiarc-jpeg` is called: dimensions, one
//! component, 16 bits allocated, bits stored. Its decode limits are then
//! set to that frame (width, height, pixels, one component, one scan,
//! output bytes, input length), so that nothing proportional to the image
//! is allocated beyond it. What is not read is refused with a reason
//! (server transcoding): colour, other precisions and processes.
//!
//! Samples are those of the IJG integer inverse DCT (`djpeg -dct int`,
//! DCMTK, GDCM) bit for bit: `oxiarc-jpeg` reproduces `jpeg_idct_islow` of
//! the IJG's `jidctint.c` with its 12-bit constants (`CONST_BITS = 13`,
//! `PASS1_BITS = 1`, same roundings); it clamps out-of-range values where
//! IJG wraps them through its range-limit table, which only corrupt
//! streams reach. Attribution, as the IJG licence asks of software derived
//! from its code: this software is based in part on the work of the
//! Independent JPEG Group (through `oxiarc-jpeg`, Apache-2.0).
//!
//! The samples are the stream's 12-bit patterns; `decode_native` extends
//! the sign of signed pixels (12 bits stored).

use oxiarc_jpeg::{DecodeLimits, DecodeOptions, decode_abbreviated_into_u16};

use super::headers::{JpegFrameHeader, jpeg_frame_header};
use super::{full_len, pixel_count};
use crate::image::DecodeError;
use crate::study::PixelModule;

/// `n` of the SOFn of the extended sequential DCT process, Huffman coded
/// (T.81 B.1.1.3, table B.1).
const SOF_EXTENDED: u8 = 1;
/// The sample precision `P` of this codec (T.81 B.2.2: 8 or 12 in the DCT
/// processes).
const PRECISION: u8 = 12;
/// Largest sampling factor (T.81 B.2.2): planes are padded to whole blocks
/// of `8 × MAX_SAMPLING` samples.
const MAX_SAMPLING: u64 = 4;

fn unsupported(what: impl std::fmt::Display) -> DecodeError {
    DecodeError::Unsupported(format!("12-bit JPEG: {what}"))
}

/// Whether a JPEG frame header is this codec's: SOF1 at P = 12.
pub(super) fn is_jpeg12(frame: &JpegFrameHeader) -> bool {
    frame.sof == SOF_EXTENDED && frame.precision == PRECISION
}

/// Decodes a 12-bit JPEG frame into native little-endian 16-bit samples.
pub(super) fn decode_jpeg12(bytes: &[u8], pm: &PixelModule) -> Result<Vec<u8>, DecodeError> {
    let frame = jpeg_frame_header(bytes)?;
    if !is_jpeg12(&frame) {
        return Err(unsupported(format_args!(
            "SOF{} at {} bits",
            frame.sof, frame.precision
        )));
    }
    if (frame.columns, frame.rows) != (pm.columns, pm.rows) {
        return Err(unsupported(format_args!(
            "{}×{} for an image {}×{}",
            frame.columns, frame.rows, pm.columns, pm.rows
        )));
    }
    if frame.components.len() != 1 || pm.samples_per_pixel != 1 {
        return Err(unsupported(format_args!(
            "{} components for {} samples per pixel",
            frame.components.len(),
            pm.samples_per_pixel
        )));
    }
    if pm.bits_allocated != 16 {
        return Err(unsupported(format_args!(
            "12-bit samples in {} bits allocated",
            pm.bits_allocated
        )));
    }
    // Fewer bits stored would cut the samples a lossy decode may bring
    // above their range; signed pixels of more than 12 bits stored have no
    // 12-bit pattern to extend.
    if pm.bits_stored < u16::from(PRECISION)
        || (pm.signed && pm.bits_stored != u16::from(PRECISION))
    {
        return Err(unsupported(format_args!(
            "{} pixels of {} bits stored",
            if pm.signed { "signed" } else { "unsigned" },
            pm.bits_stored
        )));
    }
    let expected = full_len(pm)?;
    let pixels = pixel_count(pm);
    // The planes are padded to whole blocks: at most a block of the largest
    // sampling on each side, two bytes per sample.
    let padded = |n: u16| u64::from(n).div_ceil(8 * MAX_SAMPLING) * 8 * MAX_SAMPLING;
    let options = DecodeOptions {
        limits: DecodeLimits {
            max_width: u32::from(pm.columns),
            max_height: u32::from(pm.rows),
            max_pixels: pixels as u64,
            max_components: 1,
            max_scans: 1,
            max_coefficient_bytes: 0,
            max_output_bytes: 2 * padded(pm.columns) * padded(pm.rows),
            max_input_bytes: bytes.len() as u64,
        },
        ..DecodeOptions::default()
    };
    let mut samples = vec![0u16; pixels];
    let info =
        decode_abbreviated_into_u16(None, bytes, &options, &mut samples).map_err(unsupported)?;
    // oxiarc-jpeg read the frame header itself: it must say what ours did.
    if (info.width, info.height, info.precision, info.num_components)
        != (pm.columns, pm.rows, PRECISION, 1)
    {
        return Err(unsupported("frame headers that disagree"));
    }
    let native: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    debug_assert_eq!(native.len(), expected);
    Ok(native)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{fixture, phantom, reference};
    use super::super::{Codec, codec_for, decode_frame, decode_to_native, ts};
    use super::*;
    use crate::image::{ImageFrame, PixelData};
    use crate::study::Photometric;

    /// The bytes of `$name` in the fixtures folder (not a `.bin`).
    macro_rules! file {
        ($name:literal) => {
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/codec/",
                $name
            ))
            .as_slice()
        };
    }

    /// 12 bits stored in 16, signed: the pixel module of
    /// `signed-jpeg-extended.bin`.
    fn signed12() -> PixelModule {
        PixelModule {
            bits_stored: 12,
            high_bit: 11,
            ..phantom(true)
        }
    }

    fn values(frame: &ImageFrame) -> Vec<i32> {
        match &frame.data {
            PixelData::U16(v) => v.iter().map(|&x| i32::from(x)).collect(),
            PixelData::I16(v) => v.iter().map(|&x| i32::from(x)).collect(),
            other => panic!("16-bit frame expected, got {other:?}"),
        }
    }

    /// Largest difference between two frames, each value of `b` shifted
    /// by `offset`.
    fn worst(a: &ImageFrame, b: &ImageFrame, offset: i32) -> u32 {
        let (a, b) = (values(a), values(b));
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(&b)
            .map(|(x, y)| x.abs_diff(y + offset))
            .max()
            .unwrap()
    }

    fn decode(bytes: &[u8], pm: &PixelModule) -> ImageFrame {
        decode_frame(bytes, ts::JPEG_EXTENDED, pm, None)
            .unwrap_or_else(|e| panic!("{e}"))
            .frame
    }

    #[test]
    fn jpeg12_matches_ijg_bit_for_bit() {
        let pm = phantom(false);
        for (name, bytes, ijg) in [
            (
                "jpeg-extended",
                fixture!("jpeg-extended"),
                file!("jpeg-extended.ijg"),
            ),
            (
                "jpeg-extended-restart",
                fixture!("jpeg-extended-restart"),
                file!("jpeg-extended-restart.ijg"),
            ),
        ] {
            let decoded = decode_frame(bytes, ts::JPEG_EXTENDED, &pm, None)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(decoded.frame, reference(ijg, &pm), "{name}");
            assert_eq!(decoded.photometric, Photometric::Monochrome2);
        }
    }

    #[test]
    fn jpeg12_within_one_of_pylibjpeg() {
        // pylibjpeg-libjpeg (Thomas Richter's libjpeg) has an IDCT of its
        // own: 1 023 samples of each stream differ by 1 (fixtures README).
        let pm = phantom(false);
        for (name, bytes, expected) in [
            (
                "jpeg-extended",
                fixture!("jpeg-extended"),
                file!("jpeg-extended.expected"),
            ),
            (
                "jpeg-extended-restart",
                fixture!("jpeg-extended-restart"),
                file!("jpeg-extended-restart.expected"),
            ),
        ] {
            let gap = worst(&decode(bytes, &pm), &reference(expected, &pm), 0);
            assert!(gap <= 1, "{name}: {gap}");
        }
    }

    #[test]
    fn jpeg12_restart_intervals() {
        // A restart interval of 7 MCUs, mid-row (DRI after the tables).
        let stream = fixture!("jpeg-extended-restart");
        assert!(stream.windows(4).any(|w| w == [0xFF, 0xDD, 0x00, 0x04]));
        assert!(
            stream
                .windows(2)
                .any(|w| w[0] == 0xFF && (0xD0..=0xD7).contains(&w[1]))
        );
        let pm = phantom(false);
        assert_eq!(
            decode(stream, &pm),
            reference(file!("jpeg-extended-restart.ijg"), &pm)
        );
        // A restart marker missing is an error, not a shifted image.
        let rst = stream
            .windows(2)
            .position(|w| w[0] == 0xFF && (0xD0..=0xD7).contains(&w[1]))
            .unwrap();
        let mut broken = stream.to_vec();
        broken.drain(rst..rst + 2);
        assert!(matches!(
            decode_frame(&broken, ts::JPEG_EXTENDED, &pm, None),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn signed_jpeg12_follows_the_fixture() {
        // The stream holds the 12-bit two's complement pattern (point 3 of
        // the plan): the codec gives it as it is, `decode_native` extends
        // the sign from 12 bits stored.
        let pm = signed12();
        let decoded = decode(fixture!("signed-jpeg-extended"), &pm);
        assert_eq!(decoded, reference(file!("signed-jpeg-extended.ijg"), &pm));
        assert!(matches!(decoded.data, PixelData::I16(_)));
        // pydicom's IDCT is within 3 of IJG's on this stream (README).
        let pydicom = reference(file!("signed-jpeg-extended.expected"), &phantom(true));
        let gap = worst(&decoded, &pydicom, 0);
        assert!(gap <= 3, "{gap}");
        // The 300 HU sphere in the middle, air (−1000) in a corner, within
        // the 15 the DCT costs on this slice.
        let original = reference(fixture!("signed-native"), &phantom(true));
        assert!(worst(&decoded, &original, 0) <= 15);
        assert!((decoded.stored_value(128, 128).unwrap() - 300.0).abs() <= 2.0);
        assert!((decoded.stored_value(0, 0).unwrap() + 1000.0).abs() <= 2.0);
    }

    #[test]
    fn jpeg12_is_close_to_the_original() {
        // DCMTK's error on slice 33 (fixtures README): at most 17. DCMTK
        // stores the slice as HU + 2023 where the phantom stores HU + 1024.
        let pm = phantom(false);
        let original = reference(fixture!("native"), &pm);
        let dcmtk = decode(fixture!("jpeg-extended"), &pm);
        assert!(worst(&dcmtk, &original, 999) <= 17);
        let turbo = decode(fixture!("jpeg-extended-restart"), &pm);
        assert!(worst(&turbo, &original, 0) <= 17);
        assert!((turbo.stored_value(128, 128).unwrap() - 1324.0).abs() <= 2.0);
    }

    #[test]
    fn extended_8_bit_still_uses_jpeg_decoder() {
        assert_eq!(
            codec_for(ts::JPEG_EXTENDED, fixture!("jpeg-extended-8bit")),
            Codec::Jpeg
        );
        assert_eq!(
            codec_for(ts::JPEG_EXTENDED, fixture!("jpeg-extended")),
            Codec::Jpeg12
        );
        // Without the stream, the syntax says JPEG.
        assert_eq!(codec_for(ts::JPEG_EXTENDED, &[]), Codec::Jpeg);
        // A SOF1 at P = 12 under another JPEG syntax is still 12-bit.
        assert_eq!(
            codec_for(ts::JPEG_BASELINE, fixture!("jpeg-extended")),
            Codec::Jpeg12
        );
        assert_eq!(
            codec_for(ts::JPEG_LOSSLESS, fixture!("jpeg-lossless")),
            Codec::Jpeg
        );
        // jpeg-decoder's own IDCT is near DCMTK's on the 8-bit stream.
        let pm = PixelModule {
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            ..phantom(false)
        };
        let decoded = decode(fixture!("jpeg-extended-8bit"), &pm);
        let (PixelData::U8(a), PixelData::U8(b)) = (
            &decoded.data,
            &reference(file!("jpeg-extended-8bit.ijg"), &pm).data,
        ) else {
            panic!("8-bit frames expected");
        };
        let gap = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(gap <= 1, "{gap}");
    }

    #[test]
    fn jpeg12_colour_is_unsupported() {
        // The frame header of `jpeg-extended.bin` given three components
        // (no 12-bit colour JPEG was found in IDC samples, task 0).
        let stream = fixture!("jpeg-extended");
        let sof = stream.windows(2).position(|w| w == [0xFF, 0xC1]).unwrap();
        let mut colour = stream.to_vec();
        colour[sof + 3] += 6;
        colour[sof + 9] = 3;
        colour.splice(sof + 13..sof + 13, [2, 0x11, 0, 3, 0x11, 0]);
        assert_eq!(codec_for(ts::JPEG_EXTENDED, &colour), Codec::Jpeg12);
        let rgb = PixelModule {
            samples_per_pixel: 3,
            photometric: Photometric::Rgb,
            ..phantom(false)
        };
        for pm in [phantom(false), rgb] {
            assert_eq!(
                decode_frame(&colour, ts::JPEG_EXTENDED, &pm, None),
                Err(DecodeError::Unsupported(format!(
                    "12-bit JPEG: 3 components for {} samples per pixel",
                    pm.samples_per_pixel
                )))
            );
        }
    }

    #[test]
    fn jpeg12_of_other_dimensions_is_refused_before_decoding() {
        // The header alone: a frame that does not fit is refused from its
        // header, before the scan is read (here, before it is missing).
        let stream = fixture!("jpeg-extended");
        let sos = stream.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
        let header = &stream[..sos + 10];
        let mut pm = phantom(false);
        pm.rows = 512;
        assert_eq!(
            decode_frame(header, ts::JPEG_EXTENDED, &pm, None),
            Err(DecodeError::Unsupported(
                "12-bit JPEG: 256×256 for an image 256×512".into()
            ))
        );
        let err = decode_frame(header, ts::JPEG_EXTENDED, &phantom(false), None).unwrap_err();
        assert_ne!(
            err,
            DecodeError::Unsupported("12-bit JPEG: 256×256 for an image 256×256".into())
        );
        // A frame header claiming 65 535 × 65 535 is compared, not decoded.
        let sof = stream.windows(2).position(|w| w == [0xFF, 0xC1]).unwrap();
        let mut huge = stream.to_vec();
        huge[sof + 5..sof + 9].copy_from_slice(&[0xFF; 4]);
        assert_eq!(
            decode_frame(&huge, ts::JPEG_EXTENDED, &phantom(false), None),
            Err(DecodeError::Unsupported(
                "12-bit JPEG: 65535×65535 for an image 256×256".into()
            ))
        );
        // Samples the pixel module cannot hold.
        let eight = PixelModule {
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            ..phantom(false)
        };
        assert_eq!(
            decode_frame(stream, ts::JPEG_EXTENDED, &eight, None),
            Err(DecodeError::Unsupported(
                "12-bit JPEG: 12-bit samples in 8 bits allocated".into()
            ))
        );
        let ten = PixelModule {
            bits_stored: 10,
            high_bit: 9,
            ..phantom(false)
        };
        assert_eq!(
            decode_frame(stream, ts::JPEG_EXTENDED, &ten, None),
            Err(DecodeError::Unsupported(
                "12-bit JPEG: unsigned pixels of 10 bits stored".into()
            ))
        );
        assert_eq!(
            decode_frame(stream, ts::JPEG_EXTENDED, &phantom(true), None),
            Err(DecodeError::Unsupported(
                "12-bit JPEG: signed pixels of 16 bits stored".into()
            ))
        );
        // A SEG frame (1 bit allocated, one byte per pixel when coded) is
        // never 12-bit.
        let bits = PixelModule {
            bits_allocated: 1,
            bits_stored: 1,
            high_bit: 0,
            ..phantom(false)
        };
        assert!(matches!(
            decode_to_native(stream, ts::JPEG_EXTENDED, &bits),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn jpeg12_frame_to_native() {
        // `decode_to_native` gives the samples as native Pixel Data would.
        let pm = phantom(false);
        assert_eq!(
            decode_to_native(fixture!("jpeg-extended"), ts::JPEG_EXTENDED, &pm).unwrap(),
            file!("jpeg-extended.ijg")
        );
    }
}
