//! HEVC (H.265) headers and access units of an Annex B byte stream: the
//! sequence parameter set up to its VUI timing (7.3.2.2, E.2.1), the
//! profile, tier and level of the codec string, the picture parameter set
//! fields the slice header needs, and the first slice segment header of
//! each picture for the picture order count (8.3.1).
//!
//! Only the base layer (`nuh_layer_id` 0) delimits pictures; the NAL units
//! of other layers stay in the access unit they come in. The RASL pictures
//! of a CRA that starts the stream (or follows an end of sequence) are not
//! output by a decoder (8.1.3): they are left out of the index.

use super::annexb::nal_units;
use super::bits::{BitReader, unescape};
use super::{EsIndex, Picture, PictureKind, StreamInfo, VideoCodec, VideoError, Vui};

const HEADER_BYTES: usize = 2048;
const VPS: u8 = 32;
const SPS: u8 = 33;
const PPS: u8 = 34;
const EOS: u8 = 36;

/// `general_profile_space` … `general_level_idc` (7.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ProfileTierLevel {
    pub space: u8,
    pub tier: bool,
    pub profile_idc: u8,
    /// `general_profile_compatibility_flag[j]` at bit 31 − j, as read.
    pub compatibility: u32,
    /// The 48 bits after it: progressive, interlaced, non-packed,
    /// frame-only flags and the constraint flags.
    pub constraints: [u8; 6],
    pub level_idc: u8,
}

impl ProfileTierLevel {
    /// `hev1.…` / `hvc1.…` (ISO/IEC 14496-15 E.3): profile space letter and
    /// profile, compatibility flags in reverse bit order, tier and level,
    /// then the constraint bytes up to the last non-zero one.
    pub(crate) fn codec_string(&self, entry: &str) -> String {
        let space = match self.space {
            1 => "A",
            2 => "B",
            3 => "C",
            _ => "",
        };
        let mut s = format!(
            "{entry}.{space}{}.{:X}.{}{}",
            self.profile_idc,
            self.compatibility.reverse_bits(),
            if self.tier { 'H' } else { 'L' },
            self.level_idc
        );
        let last = self.constraints.iter().rposition(|&b| b != 0);
        if let Some(last) = last {
            for b in &self.constraints[..=last] {
                s.push_str(&format!(".{b:X}"));
            }
        }
        s
    }
}

fn profile_tier_level(r: &mut BitReader, max_sub_layers_minus1: u32) -> Option<ProfileTierLevel> {
    let space = r.u(2)? as u8;
    let tier = r.flag()?;
    let profile_idc = r.u(5)? as u8;
    let compatibility = r.u(32)?;
    let mut constraints = [0u8; 6];
    for c in &mut constraints {
        *c = r.u(8)? as u8;
    }
    let level_idc = r.u(8)? as u8;
    let mut profile_present = [false; 8];
    let mut level_present = [false; 8];
    for i in 0..max_sub_layers_minus1 as usize {
        profile_present[i] = r.flag()?;
        level_present[i] = r.flag()?;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            r.skip(2)?;
        }
    }
    for i in 0..max_sub_layers_minus1 as usize {
        if profile_present[i] {
            r.skip(88)?;
        }
        if level_present[i] {
            r.skip(8)?;
        }
    }
    Some(ProfileTierLevel {
        space,
        tier,
        profile_idc,
        compatibility,
        constraints,
        level_idc,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sps {
    pub id: u32,
    pub ptl: ProfileTierLevel,
    pub chroma_format_idc: u32,
    pub separate_colour_plane: bool,
    pub width: u32,
    pub height: u32,
    /// Conformance window: left, right, top, bottom, in chroma units.
    pub window: [u32; 4],
    pub bit_depth: u32,
    pub log2_max_poc_lsb: u32,
    pub vui: Vui,
}

impl Sps {
    pub(crate) fn visible(&self) -> (u32, u32) {
        let (sub_w, sub_h) = match (self.chroma_format_idc, self.separate_colour_plane) {
            (1, false) => (2, 2),
            (2, false) => (2, 1),
            _ => (1, 1),
        };
        let [l, r, t, b] = self.window;
        let cut_w = l.saturating_add(r).saturating_mul(sub_w);
        let cut_h = t.saturating_add(b).saturating_mul(sub_h);
        if cut_w >= self.width || cut_h >= self.height {
            return (self.width, self.height);
        }
        (self.width - cut_w, self.height - cut_h)
    }

    pub(crate) fn info(&self, entry: &str) -> StreamInfo {
        StreamInfo {
            codec: VideoCodec::Hevc,
            codec_string: self.ptl.codec_string(entry),
            profile: u32::from(self.ptl.profile_idc),
            level: u32::from(self.ptl.level_idc),
            coded: (self.width, self.height),
            visible: self.visible(),
            sample_aspect: self.vui.sample_aspect,
            bit_depth: self.bit_depth,
            chroma_format: self.chroma_format_idc,
            color: self.vui.color,
            frame_rate: self.vui.timing.and_then(|(units, scale)| {
                (units > 0 && scale > 0).then(|| f64::from(scale) / f64::from(units))
            }),
            frame_packing: None,
        }
    }
}

fn scaling_list_data(r: &mut BitReader) -> Option<()> {
    for size_id in 0..4 {
        let step = if size_id == 3 { 3 } else { 1 };
        let mut matrix_id = 0;
        while matrix_id < 6 {
            if !r.flag()? {
                r.ue()?; // scaling_list_pred_matrix_id_delta
            } else {
                let coefs = 64.min(1 << (4 + (size_id << 1)));
                if size_id > 1 {
                    r.se()?; // scaling_list_dc_coef_minus8
                }
                for _ in 0..coefs {
                    r.se()?;
                }
            }
            matrix_id += step;
        }
    }
    Some(())
}

/// Parses the short-term reference picture sets of an SPS (7.3.7) for
/// their length only: `delta_pocs[i]` is NumDeltaPocs of set `i`.
fn st_ref_pic_set(r: &mut BitReader, idx: usize, delta_pocs: &mut Vec<u32>) -> Option<()> {
    let predicted = idx != 0 && r.flag()?;
    if predicted {
        r.skip(1)?; // delta_rps_sign
        r.ue()?; // abs_delta_rps_minus1
        let reference = *delta_pocs.get(idx - 1)?;
        let mut count = 0;
        for _ in 0..=reference {
            let used = r.flag()?;
            let use_delta = if used { true } else { r.flag()? };
            if use_delta {
                count += 1;
            }
        }
        delta_pocs.push(count);
    } else {
        let negative = r.ue()?;
        let positive = r.ue()?;
        if negative > 16 || positive > 16 {
            return None;
        }
        for _ in 0..negative + positive {
            r.ue()?;
            r.skip(1)?;
        }
        delta_pocs.push(negative + positive);
    }
    Some(())
}

fn vui(r: &mut BitReader) -> Option<Vui> {
    let mut v = Vui::default();
    if r.flag()? {
        let idc = r.u(8)?;
        v.sample_aspect = match idc {
            1..=16 => Some(super::h264::SAMPLE_ASPECT[idc as usize - 1]),
            255 => {
                let (w, h) = (r.u(16)?, r.u(16)?);
                (w > 0 && h > 0).then_some((w, h))
            }
            _ => None,
        };
    }
    if r.flag()? {
        r.skip(1)?;
    }
    if r.flag()? {
        r.skip(3)?;
        v.color.full_range = Some(r.flag()?);
        if r.flag()? {
            v.color.primaries = Some(r.u(8)? as u8);
            v.color.transfer = Some(r.u(8)? as u8);
            v.color.matrix = Some(r.u(8)? as u8);
        }
    }
    if r.flag()? {
        r.ue()?;
        r.ue()?;
    }
    r.skip(3)?; // neutral_chroma, field_seq, frame_field_info_present
    if r.flag()? {
        for _ in 0..4 {
            r.ue()?; // default display window
        }
    }
    if r.flag()? {
        let units = r.u(32)?;
        let scale = r.u(32)?;
        v.timing = Some((units, scale));
    }
    Some(v)
}

/// Parses an SPS NAL unit (2-byte header included).
pub(crate) fn parse_sps(nal: &[u8]) -> Option<Sps> {
    let rbsp = unescape(nal, HEADER_BYTES);
    let mut r = BitReader::new(rbsp.get(2..)?);
    r.skip(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus1 = r.u(3)?;
    if max_sub_layers_minus1 > 6 {
        return None;
    }
    r.skip(1)?;
    let ptl = profile_tier_level(&mut r, max_sub_layers_minus1)?;
    let id = r.ue()?;
    if id > 15 {
        return None;
    }
    let chroma_format_idc = r.ue()?;
    if chroma_format_idc > 3 {
        return None;
    }
    let separate_colour_plane = chroma_format_idc == 3 && r.flag()?;
    let width = r.ue()?;
    let height = r.ue()?;
    let mut window = [0; 4];
    if r.flag()? {
        for w in &mut window {
            *w = r.ue()?;
        }
    }
    let bit_depth = r.ue()?.checked_add(8)?;
    r.ue()?; // bit_depth_chroma_minus8
    let log2_max_poc_lsb = r.ue()?.checked_add(4)?;
    if log2_max_poc_lsb > 16 {
        return None;
    }
    // From here on, a field that does not parse drops the VUI only.
    let rest = |r: &mut BitReader| -> Option<Vui> {
        let ordering_all = r.flag()?;
        let first = if ordering_all {
            0
        } else {
            max_sub_layers_minus1
        };
        for _ in first..=max_sub_layers_minus1 {
            r.ue()?;
            r.ue()?;
            r.ue()?;
        }
        for _ in 0..6 {
            r.ue()?; // block sizes and transform hierarchy depths
        }
        if r.flag()? && r.flag()? {
            scaling_list_data(r)?;
        }
        r.skip(2)?; // amp, sample_adaptive_offset
        if r.flag()? {
            r.skip(8)?; // pcm bit depths
            r.ue()?;
            r.ue()?;
            r.skip(1)?;
        }
        let sets = r.ue()?;
        if sets > 64 {
            return None;
        }
        let mut delta_pocs = Vec::new();
        for i in 0..sets as usize {
            st_ref_pic_set(r, i, &mut delta_pocs)?;
        }
        if r.flag()? {
            let long_term = r.ue()?;
            if long_term > 32 {
                return None;
            }
            for _ in 0..long_term {
                r.skip(log2_max_poc_lsb as usize + 1)?;
            }
        }
        r.skip(2)?; // temporal_mvp, strong_intra_smoothing
        if r.flag()? {
            vui(r)
        } else {
            Some(Vui::default())
        }
    };
    let vui = rest(&mut r).unwrap_or_default();
    Some(Sps {
        id,
        ptl,
        chroma_format_idc,
        separate_colour_plane,
        width,
        height,
        window,
        bit_depth,
        log2_max_poc_lsb,
        vui,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pps {
    sps: u32,
    dependent_slices: bool,
    output_flag_present: bool,
    extra_slice_header_bits: u32,
}

fn parse_pps(nal: &[u8]) -> Option<(u32, Pps)> {
    let rbsp = unescape(nal, 16);
    let mut r = BitReader::new(rbsp.get(2..)?);
    let id = r.ue()?;
    let sps = r.ue()?;
    let pps = Pps {
        sps,
        dependent_slices: r.flag()?,
        output_flag_present: r.flag()?,
        extra_slice_header_bits: r.u(3)?,
    };
    (id < 64 && sps < 16).then_some((id, pps))
}

/// Whether NAL unit type `t` is an IRAP picture (BLA, IDR, CRA, reserved
/// IRAP).
fn is_irap(t: u8) -> bool {
    (16..=23).contains(&t)
}

fn is_idr(t: u8) -> bool {
    t == 19 || t == 20
}

/// RADL, RASL, or a sub-layer non-reference picture: not a `prevTid0Pic`.
fn is_tid0_candidate(t: u8, temporal_id: u8) -> bool {
    temporal_id == 0 && !matches!(t, 6..=9) && !(t <= 14 && t.is_multiple_of(2))
}

/// The first slice segment header fields read here.
struct SliceHeader {
    slice_type: u32,
    poc_lsb: u32,
}

fn parse_slice(nal: &[u8], sps: &[Option<Sps>], pps: &[Option<Pps>]) -> Option<(SliceHeader, Sps)> {
    let rbsp = unescape(nal, 64);
    let t = (rbsp.first()? >> 1) & 0x3F;
    let mut r = BitReader::new(rbsp.get(2..)?);
    let first = r.flag()?;
    if !first {
        return None;
    }
    if is_irap(t) {
        r.skip(1)?; // no_output_of_prior_pics_flag
    }
    let pps_id = r.ue()?;
    let p = (*pps.get(pps_id as usize)?)?;
    let s = sps.get(p.sps as usize)?.clone()?;
    r.skip(p.extra_slice_header_bits as usize)?;
    let slice_type = r.ue()?;
    if p.output_flag_present {
        r.skip(1)?;
    }
    if s.separate_colour_plane {
        r.skip(2)?;
    }
    let poc_lsb = if is_idr(t) {
        0
    } else {
        r.u(s.log2_max_poc_lsb)?
    };
    Some((
        SliceHeader {
            slice_type,
            poc_lsb,
        },
        s,
    ))
}

struct Current {
    start: usize,
    key: bool,
    kind: PictureKind,
    order: (u32, i64),
    parameter_sets: bool,
}

/// Indexes the access units of an HEVC Annex B stream.
pub(crate) fn index(data: &[u8]) -> Result<EsIndex, VideoError> {
    let mut sps: Vec<Option<Sps>> = vec![None; 16];
    let mut pps: Vec<Option<Pps>> = vec![None; 64];
    let mut active: Option<Sps> = None;
    let mut pictures = Vec::new();
    let mut current: Option<Current> = None;
    let mut pending: Option<usize> = None;
    let mut pending_params = false;
    let mut parameter_sets = Vec::new();
    let mut before_first_slice = true;
    // POC state (8.3.1).
    let (mut period, mut prev_msb, mut prev_lsb) = (0u32, 0i64, 0i64);
    let mut first_picture = true;
    let mut after_eos = false;
    // A first POC reset was met: the next one starts another period.
    let mut reset_seen = false;
    // The last IRAP had NoRaslOutputFlag: its RASL pictures are dropped.
    let mut drop_rasl = false;
    let close = |pictures: &mut Vec<Picture>, c: Current, end: usize| -> Result<(), VideoError> {
        pictures.push(Picture {
            range: c.start..end,
            key: c.key,
            kind: c.kind,
            order: c.order,
            parameter_sets: c.parameter_sets,
        });
        if pictures.len() > super::MAX_VIDEO_UNITS {
            return Err(VideoError::TooManyUnits(super::MAX_VIDEO_UNITS));
        }
        Ok(())
    };
    for nal in nal_units(data) {
        let bytes = &data[nal.payload.clone()];
        if bytes.len() < 2 || bytes[0] & 0x80 != 0 {
            continue;
        }
        let t = (bytes[0] >> 1) & 0x3F;
        let layer = ((bytes[0] & 1) << 5) | (bytes[1] >> 3);
        let temporal_id = (bytes[1] & 7).saturating_sub(1);
        if layer != 0 {
            continue;
        }
        match t {
            0..=31 => {
                // VCL: a new picture at its first slice segment.
                let Some((slice, s)) = parse_slice(bytes, &sps, &pps) else {
                    pending = None;
                    continue;
                };
                if (24..=31).contains(&t) || (10..=15).contains(&t) {
                    continue; // reserved, non-IRAP
                }
                let start = pending.take().unwrap_or(nal.start);
                if let Some(c) = current.take() {
                    close(&mut pictures, c, start)?;
                }
                before_first_slice = false;
                let irap = is_irap(t);
                let no_rasl_output =
                    irap && (is_idr(t) || (16..=18).contains(&t) || first_picture || after_eos);
                if irap {
                    drop_rasl = no_rasl_output;
                }
                first_picture = false;
                after_eos = false;
                if matches!(t, 8 | 9) && drop_rasl {
                    // Not output: its bytes go with the picture before it.
                    pending = None;
                    if let Some(last) = pictures.pop() {
                        current = Some(Current {
                            start: last.range.start,
                            key: last.key,
                            kind: last.kind,
                            order: last.order,
                            parameter_sets: last.parameter_sets,
                        });
                    }
                    continue;
                }
                let lsb = i64::from(slice.poc_lsb);
                let msb = if no_rasl_output {
                    if reset_seen {
                        period += 1;
                    }
                    reset_seen = true;
                    0
                } else {
                    let max = 1i64 << s.log2_max_poc_lsb;
                    if lsb < prev_lsb && prev_lsb - lsb >= max / 2 {
                        prev_msb + max
                    } else if lsb > prev_lsb && lsb - prev_lsb > max / 2 {
                        prev_msb - max
                    } else {
                        prev_msb
                    }
                };
                if is_tid0_candidate(t, temporal_id) {
                    prev_msb = msb;
                    prev_lsb = lsb;
                }
                let kind = match slice.slice_type {
                    0 => PictureKind::B,
                    1 => PictureKind::P,
                    _ => PictureKind::I,
                };
                active = Some(s);
                current = Some(Current {
                    start,
                    key: irap,
                    kind,
                    order: (period, msb + lsb),
                    parameter_sets: pending_params,
                });
                pending_params = false;
            }
            VPS | SPS | PPS => {
                if t == SPS {
                    if let Some(s) = parse_sps(bytes) {
                        let id = s.id as usize;
                        sps[id] = Some(s);
                    }
                    pending_params = true;
                } else if t == PPS
                    && let Some((id, p)) = parse_pps(bytes)
                {
                    pps[id as usize] = Some(p);
                }
                if before_first_slice {
                    parameter_sets.extend_from_slice(&[0, 0, 0, 1]);
                    parameter_sets.extend_from_slice(bytes);
                }
                pending.get_or_insert(nal.start);
            }
            EOS => after_eos = true,
            35 | 39 | 41..=44 | 48..=55 => {
                pending.get_or_insert(nal.start);
            }
            _ => {}
        }
    }
    if let Some(c) = current.take() {
        close(&mut pictures, c, data.len())?;
    }
    let Some(sps) = active else {
        return Err(VideoError::NoParameterSets(VideoCodec::Hevc));
    };
    Ok(EsIndex {
        info: sps.info("hev1"),
        pictures,
        parameter_sets,
        mvc: false,
    })
}

/// The SPS of an `hvcC` box payload (HEVCDecoderConfigurationRecord,
/// ISO/IEC 14496-15 8.3.3.1), and its NAL unit length size.
pub(crate) fn parse_hvcc(hvcc: &[u8]) -> Option<(Sps, usize)> {
    if hvcc.len() < 23 || hvcc[0] != 1 {
        return None;
    }
    let length_size = usize::from(hvcc[21] & 3) + 1;
    let arrays = hvcc[22];
    let mut at = 23;
    let mut found = None;
    for _ in 0..arrays {
        let t = *hvcc.get(at)? & 0x3F;
        let count = u16::from_be_bytes([*hvcc.get(at + 1)?, *hvcc.get(at + 2)?]);
        at += 3;
        for _ in 0..count {
            let len = usize::from(u16::from_be_bytes([*hvcc.get(at)?, *hvcc.get(at + 1)?]));
            let nal = hvcc.get(at + 2..at + 2 + len)?;
            if t == SPS && found.is_none() {
                found = parse_sps(nal);
            }
            at += 2 + len;
        }
    }
    Some((found?, length_size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_codec_string() {
        // Main: compatibility flags 1 and 2 (bits 30, 29 as read), progressive and frame-only.
        let ptl = ProfileTierLevel {
            space: 0,
            tier: false,
            profile_idc: 1,
            compatibility: 0x6000_0000,
            constraints: [0x90, 0, 0, 0, 0, 0],
            level_idc: 60,
        };
        assert_eq!(ptl.codec_string("hev1"), "hev1.1.6.L60.90");
        // Main 10, high tier, level 5.1, no constraint byte.
        let ptl = ProfileTierLevel {
            space: 0,
            tier: true,
            profile_idc: 2,
            compatibility: 0x2000_0000,
            constraints: [0; 6],
            level_idc: 153,
        };
        assert_eq!(ptl.codec_string("hvc1"), "hvc1.2.4.H153");
        // A profile space and a constraint byte past the first.
        let ptl = ProfileTierLevel {
            space: 1,
            constraints: [0xB0, 0, 0x08, 0, 0, 0],
            ..ptl
        };
        assert_eq!(ptl.codec_string("hev1"), "hev1.A2.4.H153.B0.0.8");
        // The fixture's SPS gives the same.
        let data = include_bytes!("../../tests/fixtures/video/hevc-main.hevc");
        let nal = nal_units(data)
            .map(|n| &data[n.payload])
            .find(|b| (b[0] >> 1) & 0x3F == SPS)
            .unwrap();
        let sps = parse_sps(nal).unwrap();
        assert_eq!(sps.ptl.codec_string("hev1"), "hev1.1.6.L60.90");
        assert_eq!((sps.width, sps.height), (192, 144));
        assert_eq!(sps.vui.timing, Some((1, 25)));
        assert_eq!(sps.vui.color.matrix, Some(6));
    }
}
