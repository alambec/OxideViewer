//! RLE Lossless (PS3.5 G), with a PackBits decoder of its own.

use super::{full_len, pixel_count, sample_bytes};
use crate::image::DecodeError;
use crate::study::PixelModule;

/// Bytes of the RLE header: 16 little-endian words (PS3.5 G.3).
const RLE_HEADER_LEN: usize = 64;

/// RLE Lossless of a 1-bit frame: its single segment, up to one byte per
/// pixel, at least the packed bits of the frame.
pub(super) fn decode_rle_bits(bytes: &[u8], pm: &PixelModule) -> Result<Vec<u8>, DecodeError> {
    let invalid = |what: &str| DecodeError::Unsupported(format!("RLE invalide : {what}"));
    let word = |i: usize| -> Option<usize> {
        let b = bytes.get(i * 4..i * 4 + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    if word(0) != Some(1) {
        return Err(invalid("segments"));
    }
    let start = word(1).ok_or_else(|| invalid("en-tête"))?;
    let data = bytes
        .get(start..)
        .ok_or_else(|| invalid("décalage hors limites"))?;
    let pixels = pixel_count(pm);
    let plane = unpack_bits(data, pixels);
    if plane.len() < pixels.div_ceil(8) {
        return Err(DecodeError::ShortBuffer {
            expected: pixels.div_ceil(8),
            actual: plane.len(),
        });
    }
    Ok(plane)
}

/// RLE Lossless (PS3.5 G): one PackBits segment per byte plane, most
/// significant byte first, sample after sample.
pub(super) fn decode_rle(bytes: &[u8], pm: &PixelModule) -> Result<Vec<u8>, DecodeError> {
    let invalid = |what: &str| DecodeError::Unsupported(format!("RLE invalide : {what}"));
    let word = |i: usize| -> Option<usize> {
        let b = bytes.get(i * 4..i * 4 + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let segments = word(0).ok_or_else(|| invalid("en-tête"))?;
    let bps = sample_bytes(pm)?;
    let samples = usize::from(pm.samples_per_pixel);
    if segments != bps * samples || segments > 15 {
        return Err(invalid(&format!("{segments} segments")));
    }
    let expected = full_len(pm)?;
    // PackBits cannot compress better than 64:1 (a 2-byte replicate run
    // yields 128 bytes): a payload shorter than that cannot hold the frame
    // the header declares, and the native buffer is not allocated for it.
    let least = RLE_HEADER_LEN + expected.div_ceil(64);
    if bytes.len() < least {
        return Err(DecodeError::ShortBuffer {
            expected: least,
            actual: bytes.len(),
        });
    }
    let pixels = pixel_count(pm);
    let mut native = vec![0u8; expected];
    for seg in 0..segments {
        let start = word(seg + 1).ok_or_else(|| invalid("en-tête"))?;
        let end = if seg + 1 < segments {
            word(seg + 2).ok_or_else(|| invalid("en-tête"))?
        } else {
            bytes.len()
        };
        let data = bytes
            .get(start..end.max(start))
            .ok_or_else(|| invalid("décalage hors limites"))?;
        let plane = unpack_bits(data, pixels);
        if plane.len() < pixels {
            return Err(DecodeError::ShortBuffer {
                expected: pixels,
                actual: plane.len(),
            });
        }
        let (sample, byte) = (seg / bps, seg % bps);
        // Byte `byte` counts from the most significant one; native is little endian.
        let offset = sample * bps + (bps - 1 - byte);
        for (p, &v) in plane.iter().take(pixels).enumerate() {
            native[p * samples * bps + offset] = v;
        }
    }
    Ok(native)
}

/// PackBits decoding, stopping once `limit` bytes are produced.
fn unpack_bits(data: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(limit);
    let mut i = 0;
    while i < data.len() && out.len() < limit {
        let n = data[i] as i8;
        i += 1;
        if n >= 0 {
            let len = n as usize + 1;
            let end = (i + len).min(data.len());
            out.extend_from_slice(&data[i..end]);
            i = end;
        } else if n != -128 {
            if let Some(&v) = data.get(i) {
                out.extend(std::iter::repeat_n(v, (1 - isize::from(n)) as usize));
            }
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{check_colour, fixture, phantom, reference, rendered, rgb};
    use super::super::{decode_frame, ts};
    use super::*;
    use crate::image::PixelData;
    use crate::study::Photometric;

    #[test]
    fn rle_colour_segments_are_interleaved() {
        let pm = rgb();
        let decoded = decode_frame(fixture!("rgb-rle"), ts::RLE, &pm, None).unwrap();
        assert_eq!(decoded.frame, reference(fixture!("rgb-native"), &pm));
        let PixelData::Rgb8(rgb) = &decoded.frame.data else {
            panic!("colour frame expected");
        };
        // Pixel (3, 2): red 3 × 8, green 2 × 16, blue 200.
        let i = (2 * 32 + 3) * 3;
        assert_eq!(&rgb[i..i + 3], &[24, 32, 200]);
    }

    /// RLE of `samples` 32-bit values, literal runs only.
    fn rle_32(samples: &[u32]) -> Vec<u8> {
        let mut segments: Vec<Vec<u8>> = Vec::new();
        for byte in 0..4 {
            let plane: Vec<u8> = samples.iter().map(|v| v.to_be_bytes()[byte]).collect();
            let mut seg = Vec::new();
            for chunk in plane.chunks(128) {
                seg.push((chunk.len() - 1) as u8);
                seg.extend_from_slice(chunk);
            }
            if seg.len() % 2 == 1 {
                seg.push(0x80);
            }
            segments.push(seg);
        }
        let mut header = [0u32; 16];
        header[0] = 4;
        let mut offset = 64u32;
        for (i, seg) in segments.iter().enumerate() {
            header[i + 1] = offset;
            offset += seg.len() as u32;
        }
        let mut out: Vec<u8> = header.iter().flat_map(|v| v.to_le_bytes()).collect();
        for seg in segments {
            out.extend(seg);
        }
        out
    }

    #[test]
    fn rle_32_bit_round_trips() {
        let pm = PixelModule {
            rows: 2,
            columns: 3,
            samples_per_pixel: 1,
            photometric: Photometric::Monochrome2,
            bits_allocated: 32,
            bits_stored: 32,
            high_bit: 31,
            signed: false,
            planar_configuration: 0,
            number_of_frames: 1,
        };
        let samples = [0, 1, 6_600_000, 0x0102_0304, u32::MAX, 42];
        let decoded = decode_frame(&rle_32(&samples), ts::RLE, &pm, None).unwrap();
        assert_eq!(decoded.frame.data, PixelData::U32(samples.to_vec()));
    }

    #[test]
    fn rle_header_declaring_a_huge_frame_fails_before_allocating() {
        // 65535 × 65535 × 16 bits: 8 GiB of native samples, which a payload
        // of 64 bytes cannot hold at the best PackBits ratio — refused
        // before the native buffer is allocated.
        let mut pm = phantom(false);
        (pm.rows, pm.columns) = (65535, 65535);
        let mut header = vec![0u8; 64];
        header[0] = 2;
        header[4] = 64;
        header[8] = 64;
        let err = decode_frame(&header, ts::RLE, &pm, None).unwrap_err();
        assert!(
            matches!(err, DecodeError::ShortBuffer { .. } | DecodeError::TooLarge),
            "{err:?}"
        );
        // The real fixtures are well above the bound.
        let least = 64 + (256 * 256 * 2usize).div_ceil(64);
        assert!(fixture!("rle").len() >= least);
    }

    #[test]
    fn rle_ybr_full() {
        let worst = check_colour(
            fixture!("color-rle-ybr-full"),
            ts::RLE,
            Photometric::YbrFull,
            rendered!("color-rle-ybr-full"),
            false,
        );
        assert!(worst <= 2, "worst {worst}");
    }

    #[test]
    fn packbits_runs_and_literals() {
        // Literal of 3, run of 4 × 7, no-op, literal of 1.
        let data = [2, 1, 2, 3, (-3i8) as u8, 7, (-128i8) as u8, 0, 9];
        assert_eq!(unpack_bits(&data, 100), vec![1, 2, 3, 7, 7, 7, 7, 9]);
        assert_eq!(unpack_bits(&data, 5), vec![1, 2, 3, 7, 7, 7, 7]);
        assert!(matches!(
            decode_frame(&[1, 0, 0, 0], ts::RLE, &phantom(false), None),
            Err(DecodeError::Unsupported(_))
        ));
    }
}
