//! HTJ2K (High-Throughput JPEG 2000, ITU-T T.814 | ISO/IEC 15444-15)
//! through `htj2k`, a safe Rust port of OpenJPH: reversible 5/3 and
//! irreversible 9/7, any progression order, tiles and levels, signed or
//! unsigned components of up to 16 bits, the colour transforms (RCT/ICT)
//! undone by the decoder.
//!
//! The main header is read by `headers::j2k_codestream_info` and compared
//! with the pixel module before `htj2k` is called: dimensions, components,
//! sub-sampling and precision, so that nothing proportional to the image is
//! allocated beyond the frame the module describes (`full_len`); the
//! decoder's own buffers (it decodes line by line) are bounded by
//! `memory_limit`. It runs on the calling thread. What it does not read is
//! refused with a reason (server transcoding): mixed HT and Part 1
//! code-blocks, sub-sampled components, more than 16 bits.

use super::full_len;
use super::headers::{J2kInfo, j2k_codestream_info, j2k_codestream_start};
use crate::image::DecodeError;
use crate::study::PixelModule;

/// What `htj2k` may allocate for one frame beside the frame itself (line
/// buffers, code-block records, the tile tree: `Codestream::set_memory_limit`),
/// from a frame of `frame` bytes: 24 times the frame, at least 32 MiB and
/// at most 256 MiB. The phantom's slice needs 1.4 to 2.8 times its frame;
/// OpenJPH's test code-streams at most 18 times theirs (1616 × 1080 RGB in
/// 33 × 33 tiles: 90 MiB; 1024 × 4 code-blocks: 81 MiB).
fn memory_limit(frame: usize) -> u64 {
    const FLOOR: u64 = 32 << 20;
    const CEILING: u64 = 256 << 20;
    (frame as u64).saturating_mul(24).clamp(FLOOR, CEILING)
}

/// Code-block style bits 6 and 7 together: HT and Part 1 code-blocks mixed
/// in one codestream (T.814 A.4).
const MIXED_BLOCKS: u8 = 0xC0;

/// Rsiz bit 14: Part 15 capabilities (T.814 A.2).
const RSIZ_PART15: u16 = 1 << 14;

/// A copy of `stream` with Rsiz bit 14 set, for an HTJ2K codestream that
/// says so by its code-blocks alone (`J2kInfo::is_ht`): `htj2k` refuses
/// one without it. `None` unless SIZ follows SOC, as T.800 A.3 wants.
fn with_part15_rsiz(stream: &[u8]) -> Option<Vec<u8>> {
    if stream.get(..4)? != [0xFF, 0x4F, 0xFF, 0x51] || stream.len() < 8 {
        return None;
    }
    let mut flagged = stream.to_vec();
    flagged[6] |= (RSIZ_PART15 >> 8) as u8;
    Some(flagged)
}

fn unsupported(what: impl std::fmt::Display) -> DecodeError {
    DecodeError::Unsupported(format!("HTJ2K: {what}"))
}

fn crate_error(e: htj2k::Error) -> DecodeError {
    unsupported(e.message().trim_end())
}

/// Decodes an HTJ2K frame into native little-endian samples, the
/// components of a pixel together: one byte per sample for 8 bits
/// allocated, two for 16. Each sample is the component's value, clamped to
/// its range (`Ssiz`, or `bits_stored` when fewer), as a bit pattern:
/// `decode_native` reads it on `bits_stored` and extends the sign of signed
/// pixels.
pub(super) fn decode_htj2k(bytes: &[u8], pm: &PixelModule) -> Result<Vec<u8>, DecodeError> {
    let info = j2k_codestream_info(bytes)?;
    check(&info, pm)?;
    let expected = full_len(pm)?;
    let stream = &bytes[j2k_codestream_start(bytes).unwrap_or(0)..];
    let flagged;
    let stream = if info.rsiz & RSIZ_PART15 == 0 {
        flagged = with_part15_rsiz(stream).ok_or_else(|| unsupported("no SIZ after SOC"))?;
        flagged.as_slice()
    } else {
        stream
    };
    let mut codestream = htj2k::codestream::Codestream::new();
    codestream.set_memory_limit(memory_limit(expected));
    codestream.read_headers(stream).map_err(crate_error)?;
    // htj2k reads the main header itself: it must say what ours did.
    let siz = codestream.access_siz();
    let (extent, offset) = (siz.get_image_extent(), siz.get_image_offset());
    if (
        extent.x.checked_sub(offset.x),
        extent.y.checked_sub(offset.y),
        siz.get_num_components(),
    ) != (
        Some(info.columns),
        Some(info.rows),
        info.components.len() as u32,
    ) {
        return Err(unsupported("main headers that disagree"));
    }
    // One line of each component in turn: the pixels come out interleaved.
    codestream.set_planar(false);
    codestream.create().map_err(crate_error)?;

    let samples = usize::from(pm.samples_per_pixel);
    let width = usize::from(pm.columns);
    let rows = usize::from(pm.rows);
    let bytes_per_sample = usize::from(pm.bits_allocated / 8);
    let pixel_bytes = samples * bytes_per_sample;
    // A component deeper than `bits_stored` is bounded to what the pixel
    // module holds: the mask of `decode_native` would wrap it.
    let stored = u8::try_from(pm.bits_stored).unwrap_or(u8::MAX);
    let ranges: Vec<(i32, i32)> = info
        .components
        .iter()
        .map(|c| range(c.bit_depth.min(stored), c.signed))
        .collect();
    let mut native = vec![0u8; expected];
    let mut next_row = vec![0usize; samples];
    while let Some((component, line)) = codestream.pull().map_err(crate_error)? {
        let c = component as usize;
        let (Some(row), Some(&(low, high))) = (next_row.get_mut(c), ranges.get(c)) else {
            return Err(unsupported(format_args!("line of component {c}")));
        };
        let values = if line.is_i32() {
            line.i32().get(..width)
        } else {
            None
        };
        let (Some(values), true) = (values, *row < rows) else {
            return Err(unsupported(format_args!(
                "line {} of component {c} ({} samples)",
                *row, line.size
            )));
        };
        let start = *row * width * pixel_bytes;
        let out = &mut native[start..start + width * pixel_bytes];
        let at = c * bytes_per_sample;
        if bytes_per_sample == 1 {
            for (pixel, &v) in out.chunks_exact_mut(pixel_bytes).zip(values) {
                pixel[at] = v.clamp(low, high) as u8;
            }
        } else {
            for (pixel, &v) in out.chunks_exact_mut(pixel_bytes).zip(values) {
                let v = (v.clamp(low, high) as u16).to_le_bytes();
                pixel[at..at + 2].copy_from_slice(&v);
            }
        }
        *row += 1;
    }
    if let Some((c, row)) = next_row.iter().enumerate().find(|(_, r)| **r != rows) {
        return Err(DecodeError::Unsupported(format!(
            "HTJ2K: {row} lines of {rows} for component {c}"
        )));
    }
    Ok(native)
}

/// What the main header says, compared with the pixel module before any
/// decoding.
fn check(info: &J2kInfo, pm: &PixelModule) -> Result<(), DecodeError> {
    if !info.is_ht() {
        return Err(unsupported("a JPEG 2000 Part 1 codestream"));
    }
    if info
        .cod
        .is_some_and(|cod| cod.block_style & MIXED_BLOCKS == MIXED_BLOCKS)
    {
        return Err(unsupported("mixed HT and Part 1 code-blocks"));
    }
    if (info.columns, info.rows) != (u32::from(pm.columns), u32::from(pm.rows)) {
        return Err(unsupported(format_args!(
            "{}×{} for an image {}×{}",
            info.columns, info.rows, pm.columns, pm.rows
        )));
    }
    if info.components.len() != usize::from(pm.samples_per_pixel) {
        return Err(unsupported(format_args!(
            "{} components for {} samples per pixel",
            info.components.len(),
            pm.samples_per_pixel
        )));
    }
    for (i, c) in info.components.iter().enumerate() {
        if (c.dx, c.dy) != (1, 1) {
            return Err(unsupported(format_args!(
                "component {i} sub-sampled {}×{}",
                c.dx, c.dy
            )));
        }
        let fits = match pm.bits_allocated {
            8 => c.bit_depth <= 8,
            16 => c.bit_depth <= 16,
            _ => false,
        };
        if !fits {
            return Err(unsupported(format_args!(
                "{}-bit samples in {} bits allocated",
                c.bit_depth, pm.bits_allocated
            )));
        }
    }
    Ok(())
}

/// The values a component of `bits` bits (1 to 16) can hold.
fn range(bits: u8, signed: bool) -> (i32, i32) {
    let bits = u32::from(bits.clamp(1, 16));
    if signed {
        (-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
    } else {
        (0, (1 << bits) - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{fixture, phantom, reference, rgb};
    use super::super::{Codec, codec_for, decode_frame, decode_to_native, ts};
    use super::*;
    use crate::image::PixelData;
    use crate::study::Photometric;

    fn u16s(frame: &crate::image::ImageFrame) -> &[u16] {
        let PixelData::U16(v) = &frame.data else {
            panic!("16-bit frame expected");
        };
        v
    }

    /// Where the payload of the first `FF <marker>` segment starts.
    fn payload(stream: &[u8], marker: u8) -> usize {
        stream.windows(2).position(|w| w == [0xFF, marker]).unwrap() + 4
    }

    #[test]
    fn htj2k_lossless_matches_the_native_frame() {
        let pm = phantom(false);
        let expected = reference(fixture!("native"), &pm);
        for (name, bytes, uid) in [
            (
                "htj2k-lossless",
                fixture!("htj2k-lossless"),
                ts::HTJ2K_LOSSLESS,
            ),
            (
                "htj2k-lossless-rpcl",
                fixture!("htj2k-lossless-rpcl"),
                ts::HTJ2K_LOSSLESS_RPCL,
            ),
        ] {
            assert_eq!(codec_for(uid, bytes), Codec::Htj2k, "{name}");
            let decoded =
                decode_frame(bytes, uid, &pm, None).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(decoded.frame, expected, "{name}");
            assert_eq!(decoded.photometric, Photometric::Monochrome2, "{name}");
        }
        // RPCL with TLM, as .202 asks.
        let info = j2k_codestream_info(fixture!("htj2k-lossless-rpcl")).unwrap();
        assert_eq!(info.cod.unwrap().progression, 2);
    }

    #[test]
    fn signed_htj2k_keeps_its_sign() {
        let pm = phantom(true);
        let info = j2k_codestream_info(fixture!("signed-htj2k-lossless")).unwrap();
        assert!(info.components[0].signed);
        let decoded = decode_frame(
            fixture!("signed-htj2k-lossless"),
            ts::HTJ2K_LOSSLESS,
            &pm,
            None,
        )
        .unwrap();
        assert_eq!(decoded.frame, reference(fixture!("signed-native"), &pm));
        // The 300 HU sphere in the middle, air (-1000) in a corner.
        assert_eq!(decoded.frame.stored_value(128, 128), Some(300.0));
        assert_eq!(decoded.frame.stored_value(0, 0), Some(-1000.0));
    }

    #[test]
    fn htj2k_irreversible_within_one_of_openjpeg() {
        let pm = phantom(false);
        let info = j2k_codestream_info(fixture!("htj2k")).unwrap();
        assert!(!info.cod.unwrap().reversible);
        let decoded = decode_frame(fixture!("htj2k"), ts::HTJ2K, &pm, None).unwrap();
        let openjpeg = reference(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/codec/htj2k.expected"
            )),
            &pm,
        );
        let worst = |other: &crate::image::ImageFrame| {
            u16s(&decoded.frame)
                .iter()
                .zip(u16s(other))
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap()
        };
        assert!(worst(&openjpeg) <= 1, "{} from OpenJPEG", worst(&openjpeg));
        // OpenJPEG is at most 4 from the source slice (fixtures' README).
        let native = reference(fixture!("native"), &pm);
        assert!(worst(&native) <= 5, "{} from the source", worst(&native));
    }

    #[test]
    fn rgb_htj2k_rct_is_exact() {
        let stream = fixture!("rgb-htj2k-lossless");
        assert!(j2k_codestream_info(stream).unwrap().cod.unwrap().mct);
        let expected = reference(fixture!("rgb-native"), &rgb());
        // As DICOM declares it (YBR_RCT), and as some writers do (RGB): the
        // decoder undoes the RCT once, nothing converts it again.
        for photometric in [Photometric::YbrRct, Photometric::Rgb] {
            let pm = PixelModule {
                photometric: photometric.clone(),
                ..rgb()
            };
            let decoded = decode_frame(stream, ts::HTJ2K_LOSSLESS, &pm, None)
                .unwrap_or_else(|e| panic!("{photometric:?}: {e}"));
            assert_eq!(decoded.frame, expected, "{photometric:?}");
            assert_eq!(decoded.photometric, Photometric::Rgb);
        }
    }

    #[test]
    fn htj2k_tiles_and_levels() {
        let stream = fixture!("htj2k-tiles");
        let info = j2k_codestream_info(stream).unwrap();
        assert_eq!((info.tile_columns, info.tile_rows), (100, 100));
        assert_eq!(info.cod.unwrap().levels, 3);
        let pm = phantom(false);
        let decoded = decode_frame(stream, ts::HTJ2K_LOSSLESS, &pm, None).unwrap();
        assert_eq!(decoded.frame, reference(fixture!("native"), &pm));
    }

    #[test]
    fn part1_codestream_under_htj2k_uid_goes_to_hayro() {
        // .201 and .203 may carry a Part 1 codestream.
        let pm = phantom(false);
        let expected = reference(fixture!("native"), &pm);
        for uid in [ts::HTJ2K_LOSSLESS, ts::HTJ2K_LOSSLESS_RPCL, ts::HTJ2K] {
            assert_eq!(
                codec_for(uid, fixture!("j2k-lossless")),
                Codec::J2k,
                "{uid}"
            );
            let decoded = decode_frame(fixture!("j2k-lossless"), uid, &pm, None).unwrap();
            assert_eq!(decoded.frame, expected, "{uid}");
        }
        // Nor does the adapter take one if it were called.
        assert_eq!(
            decode_htj2k(fixture!("j2k-lossless"), &pm),
            Err(DecodeError::Unsupported(
                "HTJ2K: a JPEG 2000 Part 1 codestream".into()
            ))
        );
    }

    #[test]
    fn ht_codestream_under_j2k_uid_goes_to_ht() {
        // A server may label an HTJ2K frame .90 or .91.
        let pm = phantom(false);
        let expected = reference(fixture!("native"), &pm);
        for uid in [ts::J2K_LOSSLESS, ts::J2K] {
            assert_eq!(
                codec_for(uid, fixture!("htj2k-lossless")),
                Codec::Htj2k,
                "{uid}"
            );
            let decoded = decode_frame(fixture!("htj2k-lossless"), uid, &pm, None).unwrap();
            assert_eq!(decoded.frame, expected, "{uid}");
        }
        // Without a readable stream, the syntax chooses.
        assert_eq!(codec_for(ts::J2K_LOSSLESS, &[1, 2, 3]), Codec::J2k);
        assert_eq!(codec_for(ts::HTJ2K, &[1, 2, 3]), Codec::Htj2k);
    }

    #[test]
    fn htj2k_of_other_dimensions_is_refused_before_decoding() {
        let mut pm = phantom(false);
        pm.rows = 512;
        assert_eq!(
            decode_frame(fixture!("htj2k-lossless"), ts::HTJ2K_LOSSLESS, &pm, None),
            Err(DecodeError::Unsupported(
                "HTJ2K: 256×256 for an image 256×512".into()
            ))
        );
        // Components and precision too.
        let mut grey = rgb();
        grey.samples_per_pixel = 1;
        grey.photometric = Photometric::Monochrome2;
        assert_eq!(
            decode_frame(
                fixture!("rgb-htj2k-lossless"),
                ts::HTJ2K_LOSSLESS,
                &grey,
                None
            ),
            Err(DecodeError::Unsupported(
                "HTJ2K: 3 components for 1 samples per pixel".into()
            ))
        );
        let eight = PixelModule {
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            ..phantom(false)
        };
        assert_eq!(
            decode_frame(fixture!("htj2k-lossless"), ts::HTJ2K_LOSSLESS, &eight, None),
            Err(DecodeError::Unsupported(
                "HTJ2K: 12-bit samples in 8 bits allocated".into()
            ))
        );
        // A SIZ claiming a 4 294 967 040-pixel-wide image is compared, not
        // decoded.
        let mut huge = fixture!("htj2k-lossless").to_vec();
        let siz = payload(&huge, 0x51);
        huge[siz + 2..siz + 6].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0x00]);
        assert_eq!(
            decode_frame(&huge, ts::HTJ2K_LOSSLESS, &phantom(false), None),
            Err(DecodeError::Unsupported(
                "HTJ2K: 4294967040×256 for an image 256×256".into()
            ))
        );
        // Sub-sampled components (4:2:0 video): refused.
        let mut sub = fixture!("rgb-htj2k-lossless").to_vec();
        let siz = payload(&sub, 0x51);
        sub[siz + 36 + 3 + 1] = 2;
        assert_eq!(
            decode_frame(&sub, ts::HTJ2K_LOSSLESS, &rgb(), None),
            Err(DecodeError::Unsupported(
                "HTJ2K: component 1 sub-sampled 2×1".into()
            ))
        );
    }

    #[test]
    fn htj2k_deeper_than_bits_stored_saturates() {
        // The 12-bit slice (HU + 1024) read with 8 bits stored: a sample
        // above 255 is bounded to 255, not cut by the mask of `bits_stored`
        // (the 300 HU sphere, 1324, would read 44; water, 1024, would read 0).
        let pm = PixelModule {
            bits_stored: 8,
            high_bit: 7,
            ..phantom(false)
        };
        let decoded =
            decode_frame(fixture!("htj2k-lossless"), ts::HTJ2K_LOSSLESS, &pm, None).unwrap();
        assert_eq!(decoded.frame.stored_value(128, 128), Some(255.0));
        // Air (24) is within the range: kept.
        assert_eq!(decoded.frame.stored_value(0, 0), Some(24.0));
        assert!(u16s(&decoded.frame).iter().all(|&v| v <= 255));
    }

    #[test]
    fn ht_codestream_told_by_its_code_blocks_alone() {
        // Neither Rsiz bit 14 nor a CAP segment: the HT code-block style of
        // the COD (bit 6) says it is HTJ2K, whatever the UID.
        let mut stream = fixture!("htj2k-lossless").to_vec();
        let siz = payload(&stream, 0x51);
        stream[siz] &= !0x40;
        let cap = payload(&stream, 0x50) - 4;
        assert!(cap > siz, "CAP after SIZ");
        let length = usize::from(u16::from_be_bytes([stream[cap + 2], stream[cap + 3]]));
        stream.drain(cap..cap + 2 + length);
        let info = j2k_codestream_info(&stream).unwrap();
        assert_eq!((info.rsiz & 0x4000, info.capabilities), (0, None));
        assert!(info.is_ht());
        let pm = phantom(false);
        let expected = reference(fixture!("native"), &pm);
        for uid in [ts::J2K_LOSSLESS, ts::HTJ2K_LOSSLESS] {
            assert_eq!(codec_for(uid, &stream), Codec::Htj2k, "{uid}");
            let decoded = decode_frame(&stream, uid, &pm, None).unwrap();
            assert_eq!(decoded.frame, expected, "{uid}");
        }
        // A Part 1 codestream keeps going to hayro.
        assert!(
            !j2k_codestream_info(fixture!("j2k-lossless"))
                .unwrap()
                .is_ht()
        );
    }

    #[test]
    fn htj2k_mixed_code_blocks_are_unsupported() {
        // COD code-block style 0xC0: HT and Part 1 code-blocks mixed. htj2k
        // does not read them; the adapter says so before calling it.
        let mut mixed = fixture!("htj2k-lossless").to_vec();
        let cod = payload(&mixed, 0x52);
        assert_eq!(mixed[cod + 8], 0x40);
        mixed[cod + 8] = 0xC0;
        let mut codestream = htj2k::codestream::Codestream::new();
        assert!(codestream.read_headers(&mixed).is_err());
        assert_eq!(
            decode_frame(&mixed, ts::HTJ2K_LOSSLESS, &phantom(false), None),
            Err(DecodeError::Unsupported(
                "HTJ2K: mixed HT and Part 1 code-blocks".into()
            ))
        ); // Nor more than one quality layer: htj2k's refusal, with its reason.
        let mut layers = fixture!("htj2k-lossless").to_vec();
        layers[cod + 3] = 2;
        assert!(matches!(
            decode_frame(&layers, ts::HTJ2K_LOSSLESS, &phantom(false), None),
            Err(DecodeError::Unsupported(e)) if e.starts_with("HTJ2K: ") && e.contains("1 quality layer only")
        ));
    }

    #[test]
    fn htj2k_frame_to_native() {
        // `decode_to_native` (SEG frames) reads the same samples.
        assert_eq!(
            decode_to_native(
                fixture!("htj2k-lossless"),
                ts::HTJ2K_LOSSLESS,
                &phantom(false)
            )
            .unwrap(),
            fixture!("native")
        );
        // 8-bit samples in 16 bits allocated are widened: the RCT gradient's
        // green component alone is not at hand, so the RGB stream is read as
        // three samples of 16 bits.
        let wide = PixelModule {
            bits_allocated: 16,
            bits_stored: 8,
            high_bit: 7,
            ..rgb()
        };
        let native = decode_htj2k(fixture!("rgb-htj2k-lossless"), &wide).unwrap();
        let rgb_native = fixture!("rgb-native");
        assert_eq!(native.len(), 2 * rgb_native.len());
        assert!(native.chunks(2).zip(rgb_native).all(|(w, &n)| w == [n, 0]));
    }

    /// OpenJPH's test code-streams (`scripts/codec-conformance.sh`): every
    /// stream OpenJPEG decodes gives its samples here, byte for byte for
    /// the reversible ones, within 1 for the 9/7 ones; those of sub-sampled
    /// components are refused (no DICOM image has them). For an image off
    /// the canvas origin (XOsiz, YOsiz), pylibjpeg-openjpeg's array has the
    /// canvas's size (Xsiz × Ysiz) but holds the image's samples first.
    /// `OXIDEVIEWER_CONFORMANCE=target/conformance cargo test --release -p
    /// oxideviewer-core htj2k_conformance -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the conformance streams of scripts/codec-conformance.sh"]
    fn htj2k_conformance() {
        let dir = std::env::var("OXIDEVIEWER_CONFORMANCE")
            .expect("OXIDEVIEWER_CONFORMANCE=<dir of scripts/codec-conformance.sh>");
        let mut dir = std::path::PathBuf::from(dir);
        if dir.is_relative() {
            // Relative to the workspace, not to this crate.
            dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(dir);
        }
        let dir = dir.join("htj2k/openjph/codestreams");
        let table = std::fs::read_to_string(dir.join("oracles.tsv")).expect("oracles.tsv");
        let (mut exact, mut within_one, mut subsampled, mut offset) = (0, 0, 0, 0);
        let mut failures = Vec::new();
        for line in table.lines().skip(1) {
            let cells: Vec<&str> = line.split('\t').collect();
            let [name, width, height, components, precision, signed, status] = cells[..] else {
                panic!("bad oracle line {line:?}");
            };
            let stream = std::fs::read(dir.join(format!("{name}.j2c"))).unwrap();
            if !status.starts_with("decoded") {
                // OpenJPEG refuses it: no oracle, only no panic here.
                let here = match j2k_codestream_info(&stream) {
                    Ok(info) => {
                        let depth = u16::from(info.components[0].bit_depth);
                        let samples = info.components.len() as u16;
                        let pm = PixelModule {
                            rows: u16::try_from(info.rows).unwrap_or(1),
                            columns: u16::try_from(info.columns).unwrap_or(1),
                            samples_per_pixel: samples,
                            photometric: if samples == 3 {
                                Photometric::Rgb
                            } else {
                                Photometric::Monochrome2
                            },
                            bits_allocated: if depth <= 8 { 8 } else { 16 },
                            bits_stored: depth,
                            high_bit: depth - 1,
                            signed: info.components[0].signed,
                            ..phantom(false)
                        };
                        match decode_htj2k(&stream, &pm) {
                            Ok(native) => format!("decoded ({} bytes)", native.len()),
                            Err(e) => e.to_string(),
                        }
                    }
                    Err(e) => format!("header: {e}"),
                };
                println!("{name}: {status}; here {here}");
                continue;
            }
            let info = j2k_codestream_info(&stream).unwrap();
            let number = |s: &str| s.parse::<u16>().unwrap();
            let precision = number(precision);
            let samples = number(components);
            // The image's size, which the oracle gives as the canvas's for
            // an image off its origin.
            let (columns, rows) = (info.columns as u16, info.rows as u16);
            if (columns, rows) != (number(width), number(height)) {
                offset += 1;
            }
            let pm = PixelModule {
                rows,
                columns,
                samples_per_pixel: samples,
                photometric: if samples == 3 {
                    Photometric::Rgb
                } else {
                    Photometric::Monochrome2
                },
                bits_allocated: if precision <= 8 { 8 } else { 16 },
                bits_stored: precision,
                high_bit: precision - 1,
                signed: signed == "1",
                planar_configuration: 0,
                number_of_frames: 1,
            };
            let decoded = decode_htj2k(&stream, &pm);
            if info.components.iter().any(|c| (c.dx, c.dy) != (1, 1)) {
                match decoded {
                    Err(DecodeError::Unsupported(e)) if e.contains("sub-sampled") => {
                        subsampled += 1
                    }
                    other => failures.push(format!("{name}: sub-sampled, here {other:?}")),
                }
                continue;
            }
            let expected = std::fs::read(dir.join(format!("{name}.expected"))).unwrap();
            let native = match decoded {
                Ok(native) => native,
                Err(e) => {
                    failures.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let canvas = usize::from(number(width))
                * usize::from(number(height))
                * usize::from(samples)
                * usize::from(pm.bits_allocated / 8);
            if native.len() > expected.len() || expected.len() != canvas {
                failures.push(format!(
                    "{name}: {} bytes for {}",
                    native.len(),
                    expected.len()
                ));
                continue;
            }
            let value = |b: &[u8]| -> i32 {
                match (b.len(), pm.signed) {
                    (1, false) => i32::from(b[0]),
                    (1, true) => i32::from(b[0] as i8),
                    (_, false) => i32::from(u16::from_le_bytes([b[0], b[1]])),
                    (_, true) => i32::from(i16::from_le_bytes([b[0], b[1]])),
                }
            };
            let size = usize::from(pm.bits_allocated / 8);
            let worst = native
                .chunks(size)
                .zip(expected.chunks(size))
                .map(|(a, b)| value(a).abs_diff(value(b)))
                .max()
                .unwrap_or(0);
            let reversible = info.cod.is_some_and(|c| c.reversible);
            match worst {
                0 => exact += 1,
                1 if !reversible => within_one += 1,
                w => failures.push(format!(
                    "{name}: {w} from OpenJPEG ({})",
                    if reversible { "5/3" } else { "9/7" }
                )),
            }
        }
        println!(
            "HTJ2K conformance: {exact} as OpenJPEG, {within_one} within 1 (9/7), \
             {subsampled} sub-sampled refused; {offset} off the canvas origin"
        );
        assert!(failures.is_empty(), "{failures:#?}");
        assert!(
            exact + within_one >= 46,
            "only {} streams compared",
            exact + within_one
        );
    }
}
