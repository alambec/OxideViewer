//! A multiplex group as a WAV file: RIFF, PCM 16 bits, channels interleaved.

use serde::{Deserialize, Serialize};

use super::MultiplexGroup;

/// Why a group cannot be written as a WAV file.
#[derive(Debug, Clone, PartialEq, thiserror::Error, Serialize, Deserialize)]
pub enum WavError {
    #[error("aucun canal à écrire")]
    NoChannels,
    #[error("plus de 32 767 canaux")]
    TooManyChannels,
    #[error("fréquence d'échantillonnage impossible en WAV : {0} Hz")]
    SamplingRate(f64),
    #[error("données de plus de 4 Gio")]
    TooLong,
}

/// The group as a 16-bit PCM WAV file: each channel normalised as for
/// playback ([`MultiplexGroup::normalized`]: gaps silent, `UB` centred on
/// 128, G.711 expanded), scaled by 32 768 and clamped, so a 16-bit or G.711
/// sample comes back exactly. The rate is the sampling frequency rounded to
/// the hertz.
pub fn to_wav(group: &MultiplexGroup) -> Result<Vec<u8>, WavError> {
    let channels = group.channels.len();
    if channels == 0 {
        return Err(WavError::NoChannels);
    }
    let channel_count = u16::try_from(channels).map_err(|_| WavError::TooManyChannels)?;
    let rate = group.sampling_hz.round();
    if !(1.0..=f64::from(u32::MAX)).contains(&rate) {
        return Err(WavError::SamplingRate(group.sampling_hz));
    }
    let rate = rate as u32;
    let frames = group
        .channels
        .iter()
        .map(|c| c.values.len())
        .max()
        .unwrap_or(0);
    let data_len = frames
        .checked_mul(channels)
        .and_then(|n| n.checked_mul(2))
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| n.checked_add(36).is_some())
        .ok_or(WavError::TooLong)?;
    let block_align = channel_count
        .checked_mul(2)
        .ok_or(WavError::TooManyChannels)?;
    let byte_rate = rate
        .checked_mul(u32::from(block_align))
        .ok_or(WavError::SamplingRate(group.sampling_hz))?;
    let normalized: Vec<Vec<f32>> = (0..channels).map(|c| group.normalized(c)).collect();
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channel_count.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        for channel in &normalized {
            let v = channel.get(i).copied().unwrap_or(0.0);
            let pcm = (f64::from(v) * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&pcm.to_le_bytes());
        }
    }
    Ok(out)
}
