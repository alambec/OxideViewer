//! CPU reference renderer: frame → RGBA bytes. Also the test oracle for the GPU shader.

use super::color::ColorAdjust;
use super::{ImageFrame, ModalityLut, PixelData, VoiWindow};
use crate::study::Photometric;

/// Renders a frame to opaque RGBA bytes (row-major, 4 bytes per pixel). A
/// colour frame goes through `color` (brightness and contrast) and
/// `invert`; `voi` and `palette` are for grey frames.
#[allow(clippy::too_many_arguments)]
pub fn render_rgba(
    frame: &ImageFrame,
    lut: &ModalityLut,
    voi: &VoiWindow,
    photometric: &Photometric,
    invert: bool,
    palette: Option<&[u8]>,
    color: &ColorAdjust,
) -> Vec<u8> {
    let flip = invert ^ (*photometric == Photometric::Monochrome1);
    let mut out = Vec::with_capacity(frame.width as usize * frame.height as usize * 4);
    if let PixelData::Rgb8(rgb) = &frame.data {
        for px in rgb.as_chunks::<3>().0 {
            let map = |v: u8| color.apply(v, invert);
            out.extend_from_slice(&[map(px[0]), map(px[1]), map(px[2]), 255]);
        }
        return out;
    }
    for value in frame.modality_values(lut) {
        let mut v = voi.apply(f64::from(value));
        if flip {
            v = 1.0 - v;
        }
        if let Some(palette) = palette.filter(|p| p.len() >= 4) {
            let n = palette.len() / 4;
            let i = (v.clamp(0.0, 1.0) * (n - 1) as f64).round() as usize;
            out.extend_from_slice(&palette[i * 4..i * 4 + 4]);
            continue;
        }
        let g = (v * 255.0).round() as u8;
        out.extend_from_slice(&[g, g, g, 255]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{ImageFrame, PixelData};

    fn frame() -> ImageFrame {
        ImageFrame {
            width: 2,
            height: 1,
            data: PixelData::U16(vec![0, 4095]),
        }
    }

    #[test]
    fn render_rgba_monochrome1_and_invert() {
        let voi = VoiWindow::from_min_max(0.0, 4095.0);
        let lut = ModalityLut::default();
        let mono2 = render_rgba(
            &frame(),
            &lut,
            &voi,
            &Photometric::Monochrome2,
            false,
            None,
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(mono2, vec![0, 0, 0, 255, 255, 255, 255, 255]);
        let mono1 = render_rgba(
            &frame(),
            &lut,
            &voi,
            &Photometric::Monochrome1,
            false,
            None,
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(&mono1[4..8], &[0, 0, 0, 255]);
        let mono1_inverted = render_rgba(
            &frame(),
            &lut,
            &voi,
            &Photometric::Monochrome1,
            true,
            None,
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(&mono1_inverted[4..8], &[255, 255, 255, 255]);
    }

    #[test]
    fn render_rgba_copies_rgb() {
        let rgb = ImageFrame {
            width: 1,
            height: 1,
            data: PixelData::Rgb8(vec![10, 20, 30]),
        };
        let voi = VoiWindow::from_min_max(0.0, 255.0);
        let out = render_rgba(
            &rgb,
            &ModalityLut::default(),
            &voi,
            &Photometric::Rgb,
            false,
            None,
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(out, vec![10, 20, 30, 255]);
        let inverted = render_rgba(
            &rgb,
            &ModalityLut::default(),
            &voi,
            &Photometric::Rgb,
            true,
            None,
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(inverted, vec![245, 235, 225, 255]);
    }

    #[test]
    fn render_with_palette_indexes_the_window_output() {
        // 256 entries: red = entry index.
        let palette: Vec<u8> = (0..=255u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let f = ImageFrame {
            width: 2,
            height: 1,
            data: PixelData::I16(vec![0, 300]),
        };
        let voi = VoiWindow {
            center: 40.0,
            width: 400.0,
            function: crate::image::VoiFunction::Linear,
        };
        let out = render_rgba(
            &f,
            &ModalityLut::default(),
            &voi,
            &Photometric::Monochrome2,
            false,
            Some(&palette),
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(out[0], 102);
        assert_eq!(out[4], 255);
        let inverted = render_rgba(
            &f,
            &ModalityLut::default(),
            &voi,
            &Photometric::Monochrome2,
            true,
            Some(&palette),
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(inverted[0], 153);
    }

    #[test]
    fn identity_adjust_is_byte_exact() {
        // The RGB fixture of the codec tests, rendered as before BF-01.
        let pm = crate::study::PixelModule {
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
        };
        let native = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codec/rgb-native.bin"
        ));
        let frame = crate::image::decode_native(native, &pm).unwrap();
        let voi = VoiWindow::from_min_max(0.0, 255.0);
        for invert in [false, true] {
            let out = render_rgba(
                &frame,
                &ModalityLut::default(),
                &voi,
                &Photometric::Rgb,
                invert,
                None,
                &ColorAdjust::IDENTITY,
            );
            let expected: Vec<u8> = native
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| {
                    let m = |v: u8| if invert { 255 - v } else { v };
                    [m(p[0]), m(p[1]), m(p[2]), 255]
                })
                .collect();
            assert_eq!(out, expected);
        }
        // Adjusted: brighter.
        let brighter = render_rgba(
            &frame,
            &ModalityLut::default(),
            &voi,
            &Photometric::Rgb,
            false,
            None,
            &ColorAdjust::new(0.2, 1.0),
        );
        assert!(brighter[0] > native[0] || native[0] == 255);
    }
}
