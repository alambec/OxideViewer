//! JPEG 2000 Part 1 through `hayro-jpeg2000`.

use super::headers::j2k_codestream_info;
use super::{full_len, full_samples, pixel_count, sample_bytes};
use crate::image::DecodeError;
use crate::study::{Photometric, PixelModule};

/// Native samples of a JPEG 2000 frame, interleaved. The colour transforms
/// (RCT/ICT) are undone by the decoder when the main header's COD asks for
/// them, else the components are as coded.
pub(super) fn decode_j2k(bytes: &[u8], pm: &PixelModule) -> Result<Vec<u8>, DecodeError> {
    use hayro_jpeg2000::{DecodeSettings, DecoderContext, Image};
    let error = |e: &dyn std::fmt::Debug| DecodeError::Unsupported(format!("JPEG 2000 : {e:?}"));
    let image = Image::new(bytes, &DecodeSettings::default()).map_err(|e| error(&e))?;
    if (image.width(), image.height()) != (u32::from(pm.columns), u32::from(pm.rows)) {
        return Err(DecodeError::Unsupported(format!(
            "JPEG 2000 {}×{} pour une image {}×{}",
            image.width(),
            image.height(),
            pm.columns,
            pm.rows
        )));
    }
    let mut ctx = DecoderContext::default();
    let decoded = image.decode(&mut ctx).map_err(|e| error(&e))?;
    let components = decoded.components();
    let samples = usize::from(pm.samples_per_pixel);
    if components.len() < samples {
        return Err(DecodeError::Unsupported(format!(
            "JPEG 2000 à {} composante(s)",
            components.len()
        )));
    }
    let bps = sample_bytes(pm)?;
    let expected = full_len(pm)?;
    let pixels = pixel_count(pm);
    let mut native = Vec::with_capacity(expected);
    // The decoder level-shifts signed components into the unsigned range.
    let shifts: Vec<f32> = components[..samples]
        .iter()
        .map(|c| {
            if pm.signed {
                (1u32 << c.bit_depth().clamp(1, 31).saturating_sub(1)) as f32
            } else {
                0.0
            }
        })
        .collect();
    for p in 0..pixels {
        for (c, shift) in components[..samples].iter().zip(&shifts) {
            let v = (c.samples().get(p).copied().unwrap_or(0.0) - shift).round();
            match (bps, pm.signed) {
                (1, _) => native.push(v.clamp(0.0, 255.0) as u8),
                (_, true) => native.extend((v.clamp(-32768.0, 32767.0) as i16).to_le_bytes()),
                (_, false) => native.extend((v.clamp(0.0, 65535.0) as u16).to_le_bytes()),
            }
        }
    }
    Ok(native)
}

/// The interpretation of the samples `decode_j2k` gave for `bytes`.
pub(super) fn delivered(bytes: &[u8], pm: &PixelModule) -> Result<Photometric, DecodeError> {
    if pm.samples_per_pixel != 3 {
        return Ok(pm.photometric.clone());
    }
    match &pm.photometric {
        // The transforms these name are undone by the decoder.
        Photometric::Rgb | Photometric::YbrIct | Photometric::YbrRct => Ok(Photometric::Rgb),
        _ if uses_mct(bytes) == Some(true) => Ok(Photometric::Rgb),
        // No transform in the codestream: still YCbCr.
        _ => full_samples(pm),
    }
}

/// Whether the main header of a codestream asks for the multiple component
/// transform (COD, PS3.5 A.4.4 / ITU-T T.800 A.6.1): `None` when it has no
/// COD before the first tile or cannot be read.
pub(super) fn uses_mct(bytes: &[u8]) -> Option<bool> {
    j2k_codestream_info(bytes).ok()?.cod.map(|cod| cod.mct)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{check_colour, fixture, rendered};
    use super::super::ts;
    use super::*;

    #[test]
    fn j2k_rct_is_not_converted_twice() {
        assert_eq!(uses_mct(fixture!("color-j2k-rct")), Some(true));
        let worst = check_colour(
            fixture!("color-j2k-rct"),
            ts::J2K_LOSSLESS,
            Photometric::YbrRct,
            rendered!("color-j2k-rct"),
            false,
        );
        assert_eq!(worst, 0, "lossless");
    }

    #[test]
    fn j2k_ict_is_not_converted_twice() {
        let worst = check_colour(
            fixture!("color-j2k-ict"),
            ts::J2K,
            Photometric::YbrIct,
            rendered!("color-j2k-ict"),
            false,
        );
        assert!(worst <= 2, "worst {worst}");
    }

    #[test]
    fn j2k_ybr_full_without_mct_is_converted() {
        // Orthanc writes a YBR_FULL image so: components as coded, no transform.
        assert_eq!(uses_mct(fixture!("color-j2k-ybr-full")), Some(false));
        let worst = check_colour(
            fixture!("color-j2k-ybr-full"),
            ts::J2K,
            Photometric::YbrFull,
            rendered!("color-j2k-ybr-full"),
            false,
        );
        assert!(worst <= 2, "worst {worst}");
    }

    #[test]
    fn mct_flag_is_read_from_cod() {
        // SOC, SIZ (one 8-bit component), COD with MCT = 1, then SOT.
        let mut stream = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 41, 0, 0];
        for v in [4u32, 4, 0, 0, 4, 4, 0, 0] {
            stream.extend(v.to_be_bytes());
        }
        stream.extend([0, 1, 7, 1, 1]);
        stream.extend([0xFF, 0x52, 0, 12, 0, 0, 0, 1, 1, 5, 4, 4, 0, 1]);
        stream.extend([0xFF, 0x90]);
        assert_eq!(uses_mct(&stream), Some(true));
        let mct = stream.len() - 2 - 14 + 8;
        stream[mct] = 0;
        assert_eq!(uses_mct(&stream), Some(false));
        // Truncated, or no COD before the first tile.
        assert_eq!(uses_mct(&stream[..12]), None);
        assert_eq!(uses_mct(&[0xFF, 0x4F, 0xFF, 0x90]), None);
        assert_eq!(uses_mct(&[1, 2, 3]), None);
        // A zero-length segment does not loop.
        assert_eq!(uses_mct(&[0xFF, 0x4F, 0xFF, 0x51, 0, 0]), None);
    }
}
