//! Reference intensity `H` of an MR volume: the 99.5th percentile of its strictly positive finite
//! voxels, over a regular sample. The MR presets are expressed in units of `H`.

use crate::study::InstanceMeta;

/// Most values looked at: a regular sample of at most 2^20 voxels.
pub const REFERENCE_SAMPLES: usize = 1 << 20;

/// Step of the regular sample of a volume of `len` voxels: `ceil(len / REFERENCE_SAMPLES)`, at
/// least 1. The sample holds the voxels whose index is a multiple of it.
pub fn sample_step(len: usize) -> usize {
    len.div_ceil(REFERENCE_SAMPLES).max(1)
}

/// `H`: the value of rank `ceil(0.995 n) − 1` among the `n` strictly positive finite values of a
/// regular sample (step `sample_step(len)`); `None` without such a value.
pub fn reference_intensity(values: &[f32]) -> Option<f32> {
    let sample: Vec<f32> = values
        .iter()
        .step_by(sample_step(values.len()))
        .copied()
        .collect();
    reference_of_sample(sample)
}

/// `H` of a sample gathered elsewhere (the voxels of `reference_intensity`'s regular sample, in
/// any order, say plane by plane as a volume is built): the same rank among its strictly positive
/// finite values; `None` without one.
pub fn reference_of_sample(mut sample: Vec<f32>) -> Option<f32> {
    sample.retain(|v| v.is_finite() && *v > 0.0);
    if sample.is_empty() {
        return None;
    }
    let rank = ((sample.len() as f64 * 0.995).ceil() as usize)
        .saturating_sub(1)
        .min(sample.len() - 1);
    let (_, h, _) = sample.select_nth_unstable_by(rank, f32::total_cmp);
    let h = *h;
    (h.is_finite() && h > 0.0).then_some(h)
}

/// Largest magnitude of the modality values the pixel module and modality LUT of `meta` allow
/// (a half-float texture holds neither beyond `+65504` nor below `−65504`): the larger of
/// `|slope × s + intercept|` at the two ends of its stored range (`[0, 2^bits − 1]`, or
/// `[−2^(bits−1), 2^(bits−1) − 1]` when signed); `None` without a pixel module, with no or more
/// than 32 bits stored, or a LUT that is not a number.
pub fn value_bound(meta: &InstanceMeta) -> Option<f64> {
    let pixel = meta.pixel.as_ref()?;
    let bits = i32::from(pixel.bits_stored);
    if !(1..=32).contains(&bits) {
        return None;
    }
    let (low, high) = if pixel.signed {
        (-(2f64.powi(bits - 1)), 2f64.powi(bits - 1) - 1.0)
    } else {
        (0.0, 2f64.powi(bits) - 1.0)
    };
    let lut = meta.modality_lut;
    let bound = lut.apply(low).abs().max(lut.apply(high).abs());
    bound.is_finite().then_some(bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_is_the_995th_percentile_of_positive_values() {
        let mut v: Vec<f32> = (1..=1000).map(|i| i as f32).collect();
        assert_eq!(reference_intensity(&v), Some(995.0));
        v.extend(std::iter::repeat_n(0.0, 10_000));
        v.extend([-5.0, -1.0, f32::NAN, f32::INFINITY]);
        assert_eq!(reference_intensity(&v), Some(995.0));
    }

    #[test]
    fn reference_ignores_a_noisy_background() {
        let mut v: Vec<f32> = (0..600_000).map(|i| (i % 20 + 1) as f32).collect();
        v.extend(std::iter::repeat_n(400.0, 300_000));
        v.extend(std::iter::repeat_n(1200.0, 50_000));
        assert_eq!(reference_intensity(&v), Some(1200.0));
    }

    #[test]
    fn reference_needs_a_positive_value() {
        assert_eq!(reference_intensity(&[]), None);
        assert_eq!(reference_intensity(&[0.0, -3.0, f32::NAN]), None);
    }

    #[test]
    fn reference_samples_at_most_2_20_values() {
        let n = 3 * REFERENCE_SAMPLES;
        // Smooth ramp: the sample's percentile stays within a few steps of the full one.
        let v: Vec<f32> = (0..n).map(|i| (i + 1) as f32).collect();
        let h = reference_intensity(&v).unwrap();
        let mut all = v.clone();
        let rank = (n as f64 * 0.995).ceil() as usize - 1;
        let (_, full, _) = all.select_nth_unstable_by(rank, f32::total_cmp);
        assert!((h - *full).abs() <= 3.0, "{h} vs {full}");
    }

    #[test]
    fn reference_of_a_sample_in_any_order_is_the_same() {
        let v: Vec<f32> = (0..(3 * REFERENCE_SAMPLES + 17))
            .map(|i| ((i * 7919) % 5000) as f32 - 100.0)
            .collect();
        let step = sample_step(v.len());
        assert_eq!(step, 4);
        let mut sample: Vec<f32> = v.iter().step_by(step).copied().collect();
        sample.reverse();
        assert_eq!(reference_of_sample(sample), reference_intensity(&v));
        assert_eq!(reference_of_sample(vec![0.0, -1.0, f32::NAN]), None);
        assert_eq!(sample_step(0), 1);
    }

    fn meta(extra: serde_json::Value) -> InstanceMeta {
        let mut attributes = serde_json::json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3"]},
            "00280010": {"vr": "US", "Value": [4]},
            "00280011": {"vr": "US", "Value": [4]},
            "00280100": {"vr": "US", "Value": [16]}
        });
        if let (Some(a), Some(e)) = (attributes.as_object_mut(), extra.as_object()) {
            a.extend(e.clone());
        }
        InstanceMeta::from_json(&crate::json::DicomJson::from_value(attributes).unwrap()).unwrap()
    }

    #[test]
    fn value_bound_of_the_pixel_module_and_lut() {
        let bits = |n: u16| serde_json::json!({"00280101": {"vr": "US", "Value": [n]}});
        assert_eq!(value_bound(&meta(bits(12))), Some(4095.0));
        assert_eq!(value_bound(&meta(bits(16))), Some(65535.0));
        // Bits Stored defaults to Bits Allocated.
        assert_eq!(value_bound(&meta(serde_json::json!({}))), Some(65535.0));
        let signed = serde_json::json!({
            "00280101": {"vr": "US", "Value": [16]},
            "00280103": {"vr": "US", "Value": [1]}
        });
        // Of either sign: −32768 is the largest magnitude.
        assert_eq!(value_bound(&meta(signed)), Some(32768.0));
        let rescaled = serde_json::json!({
            "00280101": {"vr": "US", "Value": [12]},
            "00281053": {"vr": "DS", "Value": [2.0]},
            "00281052": {"vr": "DS", "Value": [-1024.0]}
        });
        assert_eq!(value_bound(&meta(rescaled)), Some(7166.0));
        // A negative slope: the high end gives −3995, beyond the low end's 100.
        let negative = serde_json::json!({
            "00280101": {"vr": "US", "Value": [12]},
            "00281053": {"vr": "DS", "Value": [-1.0]},
            "00281052": {"vr": "DS", "Value": [100.0]}
        });
        assert_eq!(value_bound(&meta(negative)), Some(3995.0));
        // Values far below zero are beyond the texture's range too.
        let below = serde_json::json!({
            "00280101": {"vr": "US", "Value": [12]},
            "00281052": {"vr": "DS", "Value": [-70000.0]}
        });
        assert_eq!(value_bound(&meta(below)), Some(70000.0));
        assert_eq!(value_bound(&meta(bits(0))), None);
        assert_eq!(value_bound(&meta(bits(33))), None);
    }
}
