//! JPEG-LS (ITU-T T.87) through `codecsls`: lossless and near-lossless, 2 to
//! 16 bits, one or three components in every interleave mode.
//!
//! The header is read by `headers::jpeg_ls_header` and compared with the
//! pixel module before `codecsls` is called: dimensions, components and
//! precision, so that nothing proportional to the image is allocated beyond
//! the frame the module describes (`full_len`). What this decoder does not
//! read is refused with a reason (server transcoding): the HP colour
//! transformations (APP8 `mrfx`), restart intervals, mapping tables and
//! oversize images.

use std::borrow::Cow;

use super::full_len;
use super::headers::jpeg_ls_header;
use crate::image::DecodeError;
use crate::study::PixelModule;

fn unsupported(what: impl std::fmt::Display) -> DecodeError {
    DecodeError::Unsupported(format!("JPEG-LS: {what}"))
}

/// Decodes a JPEG-LS frame into native little-endian samples, the
/// components of a pixel together: one byte per sample for 8 bits
/// allocated, two for 16. The samples are the stream's bit patterns on
/// `P` bits; `decode_native` extends the sign of signed pixels.
pub(super) fn decode_jpeg_ls(bytes: &[u8], pm: &PixelModule) -> Result<Vec<u8>, DecodeError> {
    let header = jpeg_ls_header(bytes)?;
    let frame = &header.frame;
    if (frame.columns, frame.rows) != (pm.columns, pm.rows) {
        return Err(unsupported(format_args!(
            "{}×{} for an image {}×{}",
            frame.columns, frame.rows, pm.columns, pm.rows
        )));
    }
    if frame.components.len() != usize::from(pm.samples_per_pixel) {
        return Err(unsupported(format_args!(
            "{} components for {} samples per pixel",
            frame.components.len(),
            pm.samples_per_pixel
        )));
    }
    // Samples of up to 8 bits come as bytes, wider ones as 16-bit words.
    let widen = match (frame.precision, pm.bits_allocated) {
        (2..=8, 8) => false,
        (2..=8, 16) => true,
        (9..=16, 16) => false,
        (precision, allocated) => {
            return Err(unsupported(format_args!(
                "{precision}-bit samples in {allocated} bits allocated"
            )));
        }
    };
    match header.colour_transform {
        0 => {}
        n @ 1..=3 => {
            return Err(unsupported(format_args!(
                "HP{n} colour transformation (APP8 mrfx)"
            )));
        }
        n => {
            return Err(unsupported(format_args!(
                "colour transformation {n} (APP8 mrfx)"
            )));
        }
    }
    if let Some(interval) = header.restart_interval.filter(|&n| n > 0) {
        return Err(unsupported(format_args!(
            "restart interval of {interval} (DRI)"
        )));
    }
    if header.mapping_table {
        return Err(unsupported("mapping table (palette)"));
    }
    if header.oversize {
        return Err(unsupported("dimensions of an LSE 4 segment"));
    }
    let expected = full_len(pm)?;
    let stream = without_fill_before_eoi(bytes);
    let decoder = codecsls::jpegls::Decoder::new(&stream).map_err(unsupported)?;
    // codecsls reads the frame header itself: it must say what ours did.
    let info = decoder.frame();
    if (
        info.width,
        info.height,
        info.components,
        info.bits_per_sample,
    ) != (
        u32::from(pm.columns),
        u32::from(pm.rows),
        pm.samples_per_pixel as u8,
        frame.precision,
    ) {
        return Err(unsupported("frame headers that disagree"));
    }
    let len = info.byte_len();
    if Some(expected) != if widen { len.checked_mul(2) } else { Some(len) } {
        return Err(unsupported(format_args!(
            "{len} bytes of samples for a frame of {expected}"
        )));
    }
    let mut samples = vec![0u8; len];
    decoder.decode_into(&mut samples).map_err(unsupported)?;
    Ok(if widen {
        samples.iter().flat_map(|&v| [v, 0]).collect()
    } else {
        samples
    })
}

/// The stream without the fill bytes before its final EOI. T.81 B.1.1.2
/// (which T.87 follows) lets any number of `FF` precede a marker, and
/// DCMTK ends about half of its streams with `FF FF D9`; codecsls 0.1.0
/// expects the EOI right where the coded data stops and refuses them.
/// Dropping those bytes changes nothing to the samples: in coded data an
/// `FF` is always followed by a byte below `0x80`, so an `FF` followed by
/// `FF` is never data (codecsls reads it as the end of the data too). The
/// trailing `0x00` that pads a fragment to an even length is ignored. The
/// stream is copied only when it holds fill bytes.
fn without_fill_before_eoi(bytes: &[u8]) -> Cow<'_, [u8]> {
    let padding = bytes.iter().rev().take_while(|&&b| b == 0).count();
    let Some(head) = bytes[..bytes.len() - padding].strip_suffix(&[0xFF, 0xD9]) else {
        return Cow::Borrowed(bytes);
    };
    let fill = head.iter().rev().take_while(|&&b| b == 0xFF).count();
    if fill == 0 {
        return Cow::Borrowed(bytes);
    }
    let mut stream = Vec::with_capacity(head.len() - fill + 2);
    stream.extend_from_slice(&head[..head.len() - fill]);
    stream.extend_from_slice(&[0xFF, 0xD9]);
    Cow::Owned(stream)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{fixture, phantom, reference, rgb};
    use super::super::{decode_frame, decode_to_native, ts};
    use super::*;
    use crate::image::PixelData;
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

    fn grey(size: u16, allocated: u16, stored: u16) -> PixelModule {
        PixelModule {
            rows: size,
            columns: size,
            bits_allocated: allocated,
            bits_stored: stored,
            high_bit: stored - 1,
            ..phantom(false)
        }
    }

    fn u16s(frame: &crate::image::ImageFrame) -> &[u16] {
        let PixelData::U16(v) = &frame.data else {
            panic!("16-bit frame expected");
        };
        v
    }

    #[test]
    fn jpeg_ls_lossless_matches_the_native_frame() {
        let pm = phantom(false);
        let expected = reference(fixture!("native"), &pm);
        let decoded = decode_frame(fixture!("jpeg-ls"), ts::JPEG_LS_LOSSLESS, &pm, None).unwrap();
        assert_eq!(decoded.frame, expected);
        assert_eq!(decoded.photometric, Photometric::Monochrome2);
    }

    #[test]
    fn jpeg_ls_restart_interval_is_unsupported() {
        // No encoder of the tooling writes restart intervals: a DRI segment
        // put after SOI is refused before decoding, for the server to
        // transcode the frame.
        let mut stream = fixture!("jpeg-ls").to_vec();
        stream.splice(2..2, [0xFF, 0xDD, 0x00, 0x04, 0x00, 0x10]);
        assert_eq!(
            decode_frame(&stream, ts::JPEG_LS_LOSSLESS, &phantom(false), None),
            Err(DecodeError::Unsupported(
                "JPEG-LS: restart interval of 16 (DRI)".into()
            ))
        );
        // A zero interval means none.
        let mut stream = fixture!("jpeg-ls").to_vec();
        stream.splice(2..2, [0xFF, 0xDD, 0x00, 0x04, 0x00, 0x00]);
        let pm = phantom(false);
        let decoded = decode_frame(&stream, ts::JPEG_LS_LOSSLESS, &pm, None).unwrap();
        assert_eq!(decoded.frame, reference(fixture!("native"), &pm));
    }

    #[test]
    fn signed_jpeg_ls_keeps_its_sign() {
        let pm = phantom(true);
        let expected = reference(fixture!("signed-native"), &pm);
        let decoded =
            decode_frame(fixture!("signed-jpeg-ls"), ts::JPEG_LS_LOSSLESS, &pm, None).unwrap();
        assert_eq!(decoded.frame, expected);
        // The 300 HU sphere in the middle, air (-1000) in a corner.
        assert_eq!(decoded.frame.stored_value(128, 128), Some(300.0));
        assert_eq!(decoded.frame.stored_value(0, 0), Some(-1000.0));
    }

    #[test]
    fn jpeg_ls_near_lossless_matches_charls_and_stays_within_near() {
        let pm = phantom(false);
        let native = reference(fixture!("native"), &pm);
        let charls = reference(file!("jpeg-ls-near.expected"), &pm);
        let decoded = decode_frame(
            fixture!("jpeg-ls-near"),
            ts::JPEG_LS_NEAR_LOSSLESS,
            &pm,
            None,
        )
        .unwrap();
        assert_eq!(decoded.frame, charls);
        let worst = u16s(&decoded.frame)
            .iter()
            .zip(u16s(&native))
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert_eq!(worst, 2);
    }

    #[test]
    fn jpeg_ls_fill_byte_before_eoi_is_read() {
        // DCMTK's stream ends with `FF FF D9` (a fill byte before EOI).
        let stream = fixture!("jpeg-ls-near-fill");
        assert!(stream.ends_with(&[0xFF, 0xFF, 0xD9]));
        let pm = grey(64, 16, 12);
        let decoded = decode_frame(stream, ts::JPEG_LS_NEAR_LOSSLESS, &pm, None).unwrap();
        assert_eq!(
            decoded.frame,
            reference(file!("jpeg-ls-near-fill.expected"), &pm)
        );
        let source = reference(fixture!("jpeg-ls-near-fill-native"), &pm);
        let worst = u16s(&decoded.frame)
            .iter()
            .zip(u16s(&source))
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(worst <= 2, "worst {worst}");
        // Several fill bytes, and the 0x00 padding a fragment to an even
        // length after EOI.
        let mut padded = stream[..stream.len() - 2].to_vec();
        padded.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xD9, 0x00]);
        let decoded = decode_frame(&padded, ts::JPEG_LS_NEAR_LOSSLESS, &pm, None).unwrap();
        assert_eq!(
            decoded.frame,
            reference(file!("jpeg-ls-near-fill.expected"), &pm)
        );
    }

    #[test]
    fn fill_bytes_are_dropped_only_before_the_final_eoi() {
        let borrowed = |b: &[u8]| matches!(without_fill_before_eoi(b), Cow::Borrowed(_));
        assert!(borrowed(&[0x40, 0xFF, 0xD9]));
        assert!(borrowed(&[0x40, 0xFF, 0xD9, 0x00]));
        assert!(borrowed(&[0xFF, 0xFF, 0xD8]));
        assert!(borrowed(&[]));
        assert!(borrowed(&[0, 0]));
        assert_eq!(
            &*without_fill_before_eoi(&[0x40, 0xFF, 0xFF, 0xFF, 0xD9, 0x00]),
            &[0x40, 0xFF, 0xD9]
        );
        assert_eq!(
            &*without_fill_before_eoi(&[0xFF, 0xFF, 0xD9]),
            &[0xFF, 0xD9]
        );
    }

    #[test]
    fn rgb_jpeg_ls_each_interleave_mode() {
        let pm = rgb();
        let expected = reference(fixture!("rgb-native"), &pm);
        for (name, bytes) in [
            ("ilv0", fixture!("rgb-jpeg-ls-ilv0")),
            ("ilv1", fixture!("rgb-jpeg-ls-ilv1")),
            ("ilv2", fixture!("rgb-jpeg-ls-ilv2")),
        ] {
            let decoded = decode_frame(bytes, ts::JPEG_LS_LOSSLESS, &pm, None)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(decoded.frame, expected, "{name}");
            assert_eq!(decoded.photometric, Photometric::Rgb, "{name}");
        }
    }

    #[test]
    fn jpeg_ls_hp_colour_transform_is_unsupported() {
        assert_eq!(
            decode_frame(
                fixture!("rgb-jpeg-ls-hp"),
                ts::JPEG_LS_LOSSLESS,
                &rgb(),
                None
            ),
            Err(DecodeError::Unsupported(
                "JPEG-LS: HP1 colour transformation (APP8 mrfx)".into()
            ))
        );
    }

    #[test]
    fn jpeg_ls_of_other_dimensions_is_refused_before_decoding() {
        let mut pm = phantom(false);
        pm.rows = 512;
        assert_eq!(
            decode_frame(fixture!("jpeg-ls"), ts::JPEG_LS_LOSSLESS, &pm, None),
            Err(DecodeError::Unsupported(
                "JPEG-LS: 256×256 for an image 256×512".into()
            ))
        );
        // Components and precision too.
        assert_eq!(
            decode_frame(
                fixture!("rgb-jpeg-ls-ilv2"),
                ts::JPEG_LS_LOSSLESS,
                &grey(16, 8, 8),
                None
            ),
            Err(DecodeError::Unsupported(
                "JPEG-LS: 32×16 for an image 16×16".into()
            ))
        );
        let mut pm = rgb();
        pm.samples_per_pixel = 1;
        pm.photometric = Photometric::Monochrome2;
        assert_eq!(
            decode_frame(
                fixture!("rgb-jpeg-ls-ilv2"),
                ts::JPEG_LS_LOSSLESS,
                &pm,
                None
            ),
            Err(DecodeError::Unsupported(
                "JPEG-LS: 3 components for 1 samples per pixel".into()
            ))
        );
        assert_eq!(
            decode_frame(
                fixture!("jpeg-ls"),
                ts::JPEG_LS_LOSSLESS,
                &grey(256, 8, 8),
                None
            ),
            Err(DecodeError::Unsupported(
                "JPEG-LS: 12-bit samples in 8 bits allocated".into()
            ))
        );
        // A frame header claiming 65 535 × 65 535 is compared, not decoded.
        let mut huge = fixture!("jpeg-ls").to_vec();
        let sof = huge.windows(2).position(|w| w == [0xFF, 0xF7]).unwrap();
        huge[sof + 5..sof + 9].copy_from_slice(&[0xFF; 4]);
        assert_eq!(
            decode_frame(&huge, ts::JPEG_LS_LOSSLESS, &phantom(false), None),
            Err(DecodeError::Unsupported(
                "JPEG-LS: 65535×65535 for an image 256×256".into()
            ))
        );
    }

    #[test]
    fn jpeg_ls_seg_frame_to_native() {
        // An 8-bit labelmap frame, as a SEG holds it, read by
        // `decode_to_native`, and with 1 bit allocated (one byte per pixel).
        let native = fixture!("seg-jpeg-ls-native");
        let pm = grey(64, 8, 8);
        assert_eq!(
            decode_to_native(fixture!("seg-jpeg-ls"), ts::JPEG_LS_LOSSLESS, &pm).unwrap(),
            native
        );
        let bits = PixelModule {
            bits_allocated: 1,
            bits_stored: 1,
            high_bit: 0,
            ..pm
        };
        assert_eq!(
            decode_to_native(fixture!("seg-jpeg-ls"), ts::JPEG_LS_LOSSLESS, &bits).unwrap(),
            native
        );
        // In 16 bits allocated, the 8-bit samples are widened.
        let wide = decode_to_native(
            fixture!("seg-jpeg-ls"),
            ts::JPEG_LS_LOSSLESS,
            &grey(64, 16, 8),
        )
        .unwrap();
        assert_eq!(wide.len(), 2 * native.len());
        assert!(wide.chunks(2).zip(native).all(|(w, &n)| w == [n, 0]));
    }

    /// The T.87 test set (`scripts/codec-conformance.sh`): every stream
    /// CharLS decodes gives its samples here, byte for byte; the ones it
    /// refuses are refused. `OXIDEVIEWER_CONFORMANCE=target/conformance
    /// cargo test -p oxideviewer-core jpeg_ls_conformance -- --ignored`.
    #[test]
    #[ignore = "needs the conformance streams of scripts/codec-conformance.sh"]
    fn jpeg_ls_conformance() {
        let dir = std::env::var("OXIDEVIEWER_CONFORMANCE")
            .expect("OXIDEVIEWER_CONFORMANCE=<dir of scripts/codec-conformance.sh>");
        let mut dir = std::path::PathBuf::from(dir);
        if dir.is_relative() {
            // Relative to the workspace, not to this crate.
            dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(dir);
        }
        let dir = dir.join("jpeg-ls");
        let table = std::fs::read_to_string(dir.join("oracles.tsv")).expect("oracles.tsv");
        let mut decoded = 0;
        let mut refused = 0;
        let mut failures = Vec::new();
        for line in table.lines().skip(1) {
            let cells: Vec<&str> = line.split('\t').collect();
            let [name, width, height, components, precision, signed, ..] = cells[..] else {
                panic!("bad oracle line {line:?}");
            };
            let max_error = cells.last().copied().unwrap_or_default();
            let stream = std::fs::read(dir.join(format!("{name}.jls"))).unwrap();
            if max_error.starts_with("refused") {
                // The header alone says what the stream is; no pixel module
                // can make this decoder read it.
                let header = jpeg_ls_header(&stream).unwrap();
                let pm = PixelModule {
                    rows: header.frame.rows,
                    columns: header.frame.columns,
                    samples_per_pixel: header.frame.components.len() as u16,
                    photometric: if header.frame.components.len() == 3 {
                        Photometric::Rgb
                    } else {
                        Photometric::Monochrome2
                    },
                    ..grey(1, 8, 8)
                };
                match decode_jpeg_ls(&stream, &pm) {
                    Err(DecodeError::Unsupported(_)) => refused += 1,
                    other => failures.push(format!("{name}: refused by CharLS, here {other:?}")),
                }
                continue;
            }
            let number = |s: &str| s.parse::<u16>().unwrap();
            let precision = number(precision);
            let allocated = if precision <= 8 { 8 } else { 16 };
            let samples = number(components);
            let pm = PixelModule {
                rows: number(height),
                columns: number(width),
                samples_per_pixel: samples,
                photometric: if samples == 3 {
                    Photometric::Rgb
                } else {
                    Photometric::Monochrome2
                },
                bits_allocated: allocated,
                bits_stored: precision,
                high_bit: precision - 1,
                signed: signed == "1",
                planar_configuration: 0,
                number_of_frames: 1,
            };
            let expected = std::fs::read(dir.join(format!("{name}.expected"))).unwrap();
            match decode_jpeg_ls(&stream, &pm) {
                Ok(native) if native == expected => decoded += 1,
                Ok(native) => {
                    let differ = native.iter().zip(&expected).filter(|(a, b)| a != b).count();
                    failures.push(format!(
                        "{name}: {differ} bytes differ from CharLS ({} / {} bytes)",
                        native.len(),
                        expected.len()
                    ));
                }
                Err(e) => failures.push(format!("{name}: {e}")),
            }
        }
        println!(
            "JPEG-LS conformance: {decoded} decoded as CharLS, {refused} refused as by CharLS"
        );
        assert!(failures.is_empty(), "{failures:#?}");
        assert!(decoded >= 10, "only {decoded} streams decoded");
    }
}
