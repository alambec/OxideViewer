//! sRGB ↔ DICOM CIELab (Recommended Display CIELab Value, PS3.3 C.10.7.1.1).

/// D65 reference white.
const WHITE: [f64; 3] = [0.950_47, 1.0, 1.088_83];

fn to_linear(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f64) -> u8 {
    let c = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round().clamp(0.0, 255.0) as u8
}

fn f(t: f64) -> f64 {
    if t > 216.0 / 24389.0 {
        t.cbrt()
    } else {
        (24389.0 / 27.0 * t + 16.0) / 116.0
    }
}

fn f_inv(t: f64) -> f64 {
    if t.powi(3) > 216.0 / 24389.0 {
        t.powi(3)
    } else {
        (116.0 * t - 16.0) * 27.0 / 24389.0
    }
}

/// sRGB → CIELab scaled to the DICOM 16-bit encoding.
pub fn srgb_to_dicom_lab(rgb: [u8; 3]) -> [u16; 3] {
    let [r, g, b] = rgb.map(to_linear);
    let xyz = [
        0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b,
        0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b,
        0.019_333_9 * r + 0.119_192_0 * g + 0.950_304_1 * b,
    ];
    let [fx, fy, fz] = [0, 1, 2].map(|i| f(xyz[i] / WHITE[i]));
    let (l, a, bb) = (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz));
    let scale = |v: f64, max: f64| (v * 65535.0 / max).round().clamp(0.0, 65535.0) as u16;
    [
        scale(l, 100.0),
        scale(a + 128.0, 255.0),
        scale(bb + 128.0, 255.0),
    ]
}

/// DICOM 16-bit CIELab → sRGB.
pub fn dicom_lab_to_srgb(lab: [u16; 3]) -> [u8; 3] {
    let l = f64::from(lab[0]) * 100.0 / 65535.0;
    let a = f64::from(lab[1]) * 255.0 / 65535.0 - 128.0;
    let b = f64::from(lab[2]) * 255.0 / 65535.0 - 128.0;
    let fy = (l + 16.0) / 116.0;
    let [x, y, z] = [fy + a / 500.0, fy, fy - b / 200.0];
    let xyz = [
        f_inv(x) * WHITE[0],
        f_inv(y) * WHITE[1],
        f_inv(z) * WHITE[2],
    ];
    let r = 3.240_454_2 * xyz[0] - 1.537_138_5 * xyz[1] - 0.498_531_4 * xyz[2];
    let g = -0.969_266_0 * xyz[0] + 1.876_010_8 * xyz[1] + 0.041_556_0 * xyz[2];
    let bl = 0.055_643_4 * xyz[0] - 0.204_025_9 * xyz[1] + 1.057_225_2 * xyz[2];
    [from_linear(r), from_linear(g), from_linear(bl)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_red_to_dicom_lab() {
        let lab = srgb_to_dicom_lab([255, 0, 0]);
        for (got, want) in lab.iter().zip([34886u16, 53479, 50166]) {
            assert!((i32::from(*got) - i32::from(want)).abs() <= 60, "{lab:?}");
        }
        assert_eq!(srgb_to_dicom_lab([255, 255, 255])[0], 65535);
        assert_eq!(srgb_to_dicom_lab([0, 0, 0])[0], 0);
    }

    #[test]
    fn lab_roundtrip_is_close() {
        for rgb in [
            [230, 25, 75],
            [60, 180, 75],
            [67, 99, 216],
            [0, 0, 0],
            [255, 255, 255],
        ] {
            let back = dicom_lab_to_srgb(srgb_to_dicom_lab(rgb));
            for (a, b) in rgb.iter().zip(back) {
                assert!(
                    (i16::from(*a) - i16::from(b)).abs() <= 1,
                    "{rgb:?} -> {back:?}"
                );
            }
        }
    }
}
