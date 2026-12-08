//! IEEE 754 binary16, written by hand (round to nearest even, saturating at ±65504).

use crate::volume::Volume;
use std::ops::Range;

/// Converts to half-float bits: round to nearest even, subnormals handled, finite values beyond
/// 65504 saturate to ±65504, infinities saturate too, NaN stays NaN.
pub fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    if value.is_nan() {
        return sign | 0x7E00;
    }
    let abs = value.abs();
    if abs >= 65520.0 {
        // Rounds to infinity in IEEE; saturate instead.
        return sign | 0x7BFF;
    }
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    let mant = bits & 0x007F_FFFF;
    if exp < -25 {
        return sign; // below half the smallest subnormal
    }
    if exp < -14 {
        // Subnormal half: value = m × 2^-24 with the implicit bit made explicit.
        let full = mant | 0x0080_0000;
        let shift = (-14 - exp) as u32 + 13;
        let mut m = full >> shift;
        let rem = full & ((1 << shift) - 1);
        let half = 1 << (shift - 1);
        if rem > half || (rem == half && (m & 1) == 1) {
            m += 1;
        }
        return sign | m as u16;
    }
    let mut h = (((exp + 15) as u32) << 10) | (mant >> 13);
    let rem = mant & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && (h & 1) == 1) {
        h += 1; // a carry into the exponent is the correct rounding
    }
    sign | h as u16
}

/// Converts half-float bits to `f32` (exact).
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0f32 } else { 1.0 };
    let exp = ((bits >> 10) & 0x1F) as i32;
    let mant = (bits & 0x3FF) as f32;
    match exp {
        0 => sign * mant * 2f32.powi(-24),
        31 => {
            if mant == 0.0 {
                sign * f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => sign * (1.0 + mant / 1024.0) * 2f32.powi(exp - 15),
    }
}

/// Half-float values of the slices `slices` of `volume`, slice after slice.
pub fn slab_f16(volume: &Volume, slices: Range<usize>) -> Vec<u16> {
    let plane = volume.cols * volume.rows;
    let end = slices.end.min(volume.slices);
    let start = slices.start.min(end);
    volume.values()[start * plane..end * plane]
        .iter()
        .map(|&v| f32_to_f16_bits(v))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_known_values() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3C00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xC000);
        assert_eq!(f32_to_f16_bits(65504.0), 0x7BFF);
        assert_eq!(f32_to_f16_bits(1e6), 0x7BFF);
        assert_eq!(f32_to_f16_bits(-1e6), 0xFBFF);
        assert_eq!(f16_bits_to_f32(f32_to_f16_bits(2049.0)), 2048.0);
        assert_eq!(f16_bits_to_f32(f32_to_f16_bits(2051.0)), 2052.0);
        assert!(f16_bits_to_f32(f32_to_f16_bits(f32::NAN)).is_nan());
        // Smallest subnormal and its rounding.
        assert_eq!(f32_to_f16_bits(2f32.powi(-24)), 0x0001);
        assert_eq!(f32_to_f16_bits(2f32.powi(-26)), 0x0000);
    }

    #[test]
    fn f16_round_trips_ct_values() {
        for v in -1024..=2048 {
            let x = v as f32;
            assert_eq!(f16_bits_to_f32(f32_to_f16_bits(x)), x, "{v}");
        }
    }
}
