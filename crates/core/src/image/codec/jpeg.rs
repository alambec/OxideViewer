//! JPEG through `jpeg-decoder`: 8-bit DCT (baseline and extended) and
//! lossless up to 16 bits.

use super::full_len;
use crate::image::DecodeError;
use crate::study::{Photometric, PixelModule};

/// Decodes a JPEG frame. Returns native samples and whether they are RGB.
pub(super) fn decode_jpeg(bytes: &[u8], pm: &PixelModule) -> Result<(Vec<u8>, bool), DecodeError> {
    use jpeg_decoder::{ColorTransform, Decoder, PixelFormat};
    let error = |e: jpeg_decoder::Error| DecodeError::Unsupported(format!("JPEG : {e}"));
    let expected = full_len(pm)?;
    let mut decoder = Decoder::new(bytes);
    if pm.samples_per_pixel == 3 {
        // Stored RGB must not go through the YCbCr conversion. `RGB`, not
        // `None`: `None` returns each line's component planes one after the
        // other (RRR…GGG…BBB) instead of interleaved pixels.
        let transform = match pm.photometric {
            Photometric::Rgb => ColorTransform::RGB,
            _ => ColorTransform::YCbCr,
        };
        decoder.set_color_transform(transform);
    }
    // The frame header alone first: a JPEG of other dimensions than the
    // pixel module is refused before any sample is decoded, and the decoder
    // may not allocate more than the frame the module describes.
    decoder.read_info().map_err(error)?;
    let info = decoder
        .info()
        .ok_or_else(|| DecodeError::Unsupported("JPEG sans en-tête".into()))?;
    if (info.width, info.height) != (pm.columns, pm.rows) {
        return Err(DecodeError::Unsupported(format!(
            "JPEG {}×{} pour une image {}×{}",
            info.width, info.height, pm.columns, pm.rows
        )));
    }
    if matches!(info.pixel_format, PixelFormat::CMYK32) {
        return Err(DecodeError::Unsupported("JPEG CMYK".into()));
    }
    decoder.set_max_decoding_buffer_size(expected);
    let pixels = decoder.decode().map_err(error)?;
    match info.pixel_format {
        PixelFormat::L8 if pm.bits_allocated == 8 => Ok((pixels, false)),
        PixelFormat::L8 => Ok((pixels.iter().flat_map(|&v| [v, 0]).collect(), false)),
        // Lossless 9–16-bit samples, in native byte order.
        PixelFormat::L16 => Ok((
            pixels
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|&b| u16::from_ne_bytes(b).to_le_bytes())
                .collect(),
            false,
        )),
        PixelFormat::RGB24 => Ok((pixels, true)),
        PixelFormat::CMYK32 => Err(DecodeError::Unsupported("JPEG CMYK".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{check_colour, fixture, reference, rendered, rgb};
    use super::super::{decode_frame, ts};
    use crate::image::PixelData;
    use crate::study::Photometric;

    #[test]
    fn jpeg_with_rgb_components_stays_interleaved() {
        // Stored RGB (Adobe transform 0, as on IDC slides): decoded without
        // YCbCr conversion and interleaved, like the native gradient.
        let pm = rgb();
        let decoded = decode_frame(fixture!("rgb-jpeg-rgb"), ts::JPEG_BASELINE, &pm, None).unwrap();
        let expected = reference(fixture!("rgb-native"), &pm);
        let (PixelData::Rgb8(a), PixelData::Rgb8(b)) = (&decoded.frame.data, &expected.data) else {
            panic!("RGB frames expected");
        };
        let worst = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(worst <= 12, "worst error {worst}");
        assert_eq!(decoded.photometric, Photometric::Rgb);
    }

    #[test]
    fn jpeg_ybr_full_422_is_not_converted_twice() {
        // jpeg-decoder smooths the chroma, libjpeg (pydicom) too but
        // differently: compared at the centres of the patches.
        let worst = check_colour(
            fixture!("color-jpeg-422"),
            ts::JPEG_BASELINE,
            Photometric::YbrFull422,
            rendered!("color-jpeg-422"),
            true,
        );
        assert!(worst <= 2, "worst {worst}");
    }

    #[test]
    fn jpeg_ybr_full_444() {
        let worst = check_colour(
            fixture!("color-jpeg-444"),
            ts::JPEG_BASELINE,
            Photometric::YbrFull,
            rendered!("color-jpeg-444"),
            true,
        );
        assert!(worst <= 2, "worst {worst}");
    }
}
