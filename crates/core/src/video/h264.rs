//! H.264 (MPEG-4 AVC) headers and access units of an Annex B byte stream:
//! sequence and picture parameter sets (7.3.2.1, 7.3.2.2), the VUI that
//! matters here (E.1.1: sample aspect ratio, colour description, timing),
//! the first fields of slice headers (7.3.3) for the picture order count
//! (8.2.1, types 0 and 2; type 1 is refused), and the frame packing SEI
//! (D.1.26) of 3D streams.
//!
//! Not read: MMCO 5 (a picture that resets the POC in the middle of an IDR
//! period, which no encoder seen does), redundant pictures and arbitrary
//! slice order (Baseline only: their slices compare as one picture anyway).

use std::ops::Range;

use super::annexb::nal_units;
use super::bits::{BitReader, unescape};
use super::{EsIndex, Picture, PictureKind, StreamInfo, VideoCodec, VideoError, Vui};

/// Bytes of a NAL unit read for its header fields: SPS with scaling lists
/// and VUI fit in a few hundred.
const HEADER_BYTES: usize = 1024;
/// NAL unit types (Table 7-1).
const SLICE: u8 = 1;
const IDR: u8 = 5;
const SEI: u8 = 6;
const SPS: u8 = 7;
const PPS: u8 = 8;
/// Prefix NAL unit, subset SPS and coded slice extension of MVC (Annex H):
/// the other views of a stereo stream, left out of the base view.
pub(crate) const MVC_NALS: [u8; 3] = [14, 15, 20];

/// Sample aspect ratios of `aspect_ratio_idc` 1 to 16 (Table E-1).
pub(crate) const SAMPLE_ASPECT: [(u32, u32); 16] = [
    (1, 1),
    (12, 11),
    (10, 11),
    (16, 11),
    (40, 33),
    (24, 11),
    (20, 11),
    (32, 11),
    (80, 33),
    (18, 11),
    (15, 11),
    (64, 33),
    (160, 99),
    (4, 3),
    (3, 2),
    (2, 1),
];

/// What a sequence parameter set says.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sps {
    pub id: u32,
    pub profile_idc: u8,
    pub constraints: u8,
    pub level_idc: u8,
    pub chroma_format_idc: u32,
    pub separate_colour_plane: bool,
    pub bit_depth: u32,
    pub log2_max_frame_num: u32,
    pub poc_type: u32,
    pub log2_max_poc_lsb: u32,
    pub frame_mbs_only: bool,
    pub width_mbs: u32,
    pub height_map_units: u32,
    /// Left, right, top, bottom, in cropping units.
    pub crop: [u32; 4],
    pub vui: Vui,
}

impl Sps {
    /// Coded size in luma samples.
    pub(crate) fn coded(&self) -> (u32, u32) {
        let height_mbs = self.height_map_units * if self.frame_mbs_only { 1 } else { 2 };
        (
            self.width_mbs.saturating_mul(16),
            height_mbs.saturating_mul(16),
        )
    }

    /// Size once cropped (7.4.2.1.1, frame_crop_*_offset).
    pub(crate) fn visible(&self) -> (u32, u32) {
        let chroma_array_type = if self.separate_colour_plane {
            0
        } else {
            self.chroma_format_idc
        };
        let (sub_w, sub_h) = match chroma_array_type {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let field = if self.frame_mbs_only { 1 } else { 2 };
        let (unit_x, unit_y) = if chroma_array_type == 0 {
            (1, field)
        } else {
            (sub_w, sub_h * field)
        };
        let (w, h) = self.coded();
        let [left, right, top, bottom] = self.crop;
        let cut_w = (left.saturating_add(right)).saturating_mul(unit_x);
        let cut_h = (top.saturating_add(bottom)).saturating_mul(unit_y);
        if cut_w >= w || cut_h >= h {
            return (w, h);
        }
        (w - cut_w, h - cut_h)
    }

    /// `avc1.PPCCLL` (RFC 6381, ISO/IEC 14496-15 annex E).
    pub(crate) fn codec_string(&self) -> String {
        format!(
            "avc1.{:02X}{:02X}{:02X}",
            self.profile_idc, self.constraints, self.level_idc
        )
    }

    pub(crate) fn info(&self) -> StreamInfo {
        StreamInfo {
            codec: VideoCodec::H264,
            codec_string: self.codec_string(),
            profile: u32::from(self.profile_idc),
            level: u32::from(self.level_idc),
            coded: self.coded(),
            visible: self.visible(),
            sample_aspect: self.vui.sample_aspect,
            bit_depth: self.bit_depth,
            chroma_format: self.chroma_format_idc,
            color: self.vui.color,
            // E.2.1: a frame lasts two ticks (num_units_in_tick is a field).
            frame_rate: self.vui.timing.and_then(|(units, scale)| {
                (units > 0 && scale > 0).then(|| f64::from(scale) / (2.0 * f64::from(units)))
            }),
            frame_packing: None,
        }
    }
}

fn scaling_list(r: &mut BitReader, size: usize) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            let delta = r.se()?;
            next = (last + delta).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// The VUI fields read here (E.1.1), up to the timing information.
fn vui(r: &mut BitReader) -> Option<Vui> {
    let mut v = Vui::default();
    if r.flag()? {
        let idc = r.u(8)?;
        v.sample_aspect = match idc {
            1..=16 => Some(SAMPLE_ASPECT[idc as usize - 1]),
            255 => {
                let (w, h) = (r.u(16)?, r.u(16)?);
                (w > 0 && h > 0).then_some((w, h))
            }
            _ => None,
        };
    }
    if r.flag()? {
        r.skip(1)?; // overscan_appropriate_flag
    }
    if r.flag()? {
        r.skip(3)?; // video_format
        let full_range = r.flag()?;
        v.color.full_range = Some(full_range);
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
    if r.flag()? {
        let units = r.u(32)?;
        let scale = r.u(32)?;
        v.timing = Some((units, scale));
    }
    Some(v)
}

/// Parses an SPS NAL unit (header byte included).
pub(crate) fn parse_sps(nal: &[u8]) -> Option<Sps> {
    let rbsp = unescape(nal, HEADER_BYTES);
    let mut r = BitReader::new(rbsp.get(1..)?);
    let profile_idc = r.u(8)? as u8;
    let constraints = r.u(8)? as u8;
    let level_idc = r.u(8)? as u8;
    let id = r.ue()?;
    if id > 31 {
        return None;
    }
    let (mut chroma_format_idc, mut separate_colour_plane, mut bit_depth) = (1, false, 8);
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc > 3 {
            return None;
        }
        if chroma_format_idc == 3 {
            separate_colour_plane = r.flag()?;
        }
        bit_depth = r.ue()?.checked_add(8)?;
        r.ue()?; // bit_depth_chroma_minus8
        r.skip(1)?; // qpprime_y_zero_transform_bypass_flag
        if r.flag()? {
            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.flag()? {
                    scaling_list(&mut r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    let log2_max_frame_num = r.ue()?.checked_add(4)?;
    let poc_type = r.ue()?;
    let mut log2_max_poc_lsb = 0;
    match poc_type {
        0 => log2_max_poc_lsb = r.ue()?.checked_add(4)?,
        1 => {
            r.skip(1)?;
            r.se()?;
            r.se()?;
            let cycle = r.ue()?;
            if cycle > 255 {
                return None;
            }
            for _ in 0..cycle {
                r.se()?;
            }
        }
        2 => {}
        _ => return None,
    }
    if log2_max_frame_num > 16 || log2_max_poc_lsb > 16 {
        return None;
    }
    r.ue()?; // max_num_ref_frames
    r.skip(1)?; // gaps_in_frame_num_value_allowed_flag
    let width_mbs = r.ue()?.checked_add(1)?;
    let height_map_units = r.ue()?.checked_add(1)?;
    let frame_mbs_only = r.flag()?;
    if !frame_mbs_only {
        r.skip(1)?; // mb_adaptive_frame_field_flag
    }
    r.skip(1)?; // direct_8x8_inference_flag
    let mut crop = [0; 4];
    if r.flag()? {
        for c in &mut crop {
            *c = r.ue()?;
        }
    }
    // A VUI that does not parse (truncated, extensions) is dropped, never
    // the SPS.
    let vui = if r.flag()? {
        vui(&mut r).unwrap_or_default()
    } else {
        Vui::default()
    };
    Some(Sps {
        id,
        profile_idc,
        constraints,
        level_idc,
        chroma_format_idc,
        separate_colour_plane,
        bit_depth,
        log2_max_frame_num,
        poc_type,
        log2_max_poc_lsb,
        frame_mbs_only,
        width_mbs,
        height_map_units,
        crop,
        vui,
    })
}

/// The PPS fields read here: its id and its SPS.
fn parse_pps(nal: &[u8]) -> Option<(u32, u32)> {
    let rbsp = unescape(nal, 16);
    let mut r = BitReader::new(rbsp.get(1..)?);
    let id = r.ue()?;
    let sps = r.ue()?;
    (id <= 255 && sps <= 31).then_some((id, sps))
}

/// The slice header fields that tell pictures apart (7.4.1.2.4) and order
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SliceHeader {
    slice_type: u32,
    pps_id: u32,
    frame_num: u32,
    field_pic: bool,
    bottom_field: bool,
    idr: bool,
    idr_pic_id: u32,
    poc_lsb: u32,
    nal_ref_idc: u8,
}

impl SliceHeader {
    /// Whether a slice with this header starts another primary picture
    /// than the slice before it (7.4.1.2.4).
    fn new_picture(&self, previous: &SliceHeader, poc_type: u32) -> bool {
        self.frame_num != previous.frame_num
            || self.pps_id != previous.pps_id
            || self.field_pic != previous.field_pic
            || (self.field_pic && self.bottom_field != previous.bottom_field)
            || ((self.nal_ref_idc == 0) != (previous.nal_ref_idc == 0))
            || (poc_type == 0 && self.poc_lsb != previous.poc_lsb)
            || self.idr != previous.idr
            || (self.idr && self.idr_pic_id != previous.idr_pic_id)
    }

    fn kind(&self) -> PictureKind {
        match self.slice_type % 5 {
            0 | 3 => PictureKind::P,
            1 => PictureKind::B,
            _ => PictureKind::I,
        }
    }
}

fn parse_slice_header(nal: &[u8], sps: &[Option<Sps>], pps: &[Option<u32>]) -> Option<SliceHeader> {
    let rbsp = unescape(nal, 64);
    let header = *rbsp.first()?;
    let nal_ref_idc = (header >> 5) & 3;
    let idr = header & 0x1F == IDR;
    let mut r = BitReader::new(&rbsp[1..]);
    r.ue()?; // first_mb_in_slice
    let slice_type = r.ue()?;
    let pps_id = r.ue()?;
    let sps = sps
        .get(*pps.get(pps_id as usize)?.as_ref()? as usize)?
        .as_ref()?;
    if sps.separate_colour_plane {
        r.skip(2)?;
    }
    let frame_num = r.u(sps.log2_max_frame_num)?;
    let (mut field_pic, mut bottom_field) = (false, false);
    if !sps.frame_mbs_only {
        field_pic = r.flag()?;
        if field_pic {
            bottom_field = r.flag()?;
        }
    }
    let idr_pic_id = if idr { r.ue()? } else { 0 };
    let poc_lsb = if sps.poc_type == 0 {
        r.u(sps.log2_max_poc_lsb)?
    } else {
        0
    };
    Some(SliceHeader {
        slice_type,
        pps_id,
        frame_num,
        field_pic,
        bottom_field,
        idr,
        idr_pic_id,
        poc_lsb,
        nal_ref_idc,
    })
}

/// `frame_packing_arrangement_type` of the first frame packing SEI message
/// (payload type 45) of an SEI NAL unit, if it has one that is not a
/// cancellation.
fn frame_packing(nal: &[u8]) -> Option<u8> {
    let rbsp = unescape(nal, 256);
    let mut at = 1;
    while at < rbsp.len() && rbsp[at] != 0x80 {
        let mut read = || -> Option<usize> {
            let mut v = 0usize;
            loop {
                let b = *rbsp.get(at)?;
                at += 1;
                v += usize::from(b);
                if b != 0xFF {
                    return Some(v);
                }
            }
        };
        let kind = read()?;
        let size = read()?;
        let payload = rbsp.get(at..at.checked_add(size)?)?;
        if kind == 45 {
            let mut r = BitReader::new(payload);
            r.ue()?; // frame_packing_arrangement_id
            if r.flag()? {
                return None; // cancelled
            }
            return Some(r.u(7)? as u8);
        }
        at += size;
    }
    None
}

/// A picture being gathered.
struct Current {
    start: usize,
    header: SliceHeader,
    key: bool,
    kind: PictureKind,
    order: (u32, i64),
    parameter_sets: bool,
    /// A first field still waiting for its second.
    open_field: bool,
}

/// Indexes the access units of an H.264 Annex B stream.
pub(crate) fn index(data: &[u8]) -> Result<EsIndex, VideoError> {
    let mut sps: Vec<Option<Sps>> = vec![None; 32];
    let mut pps: Vec<Option<u32>> = vec![None; 256];
    let mut active: Option<Sps> = None;
    let mut pictures: Vec<Picture> = Vec::new();
    let mut current: Option<Current> = None;
    // The first NAL unit opening an access unit since the last slice.
    let mut pending: Option<usize> = None;
    let mut pending_params = false;
    let mut parameter_sets = Vec::new();
    let mut before_first_slice = true;
    let mut mvc = false;
    let mut packing = None;
    // POC state (8.2.1.1).
    let (mut period, mut prev_msb, mut prev_lsb) = (0u32, 0i64, 0i64);
    let mut decode_in_period = 0i64;
    let mut seen_idr = false;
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
        let Some(&header) = bytes.first() else {
            continue;
        };
        if header & 0x80 != 0 {
            continue; // forbidden_zero_bit
        }
        let kind = header & 0x1F;
        match kind {
            SLICE | IDR => {
                let Some(slice) = parse_slice_header(bytes, &sps, &pps) else {
                    continue;
                };
                let Some(s) = pps[slice.pps_id as usize].and_then(|id| sps[id as usize].clone())
                else {
                    continue;
                };
                if s.poc_type == 1 {
                    return Err(VideoError::PocType1);
                }
                let same = current
                    .as_ref()
                    .is_some_and(|c| !slice.new_picture(&c.header, s.poc_type));
                if same {
                    pending = None;
                    continue;
                }
                let start = pending.take().unwrap_or(nal.start);
                // The second field of a pair joins its first field's unit.
                if let Some(c) = current.as_mut()
                    && c.open_field
                    && slice.field_pic
                    && c.header.field_pic
                    && slice.bottom_field != c.header.bottom_field
                    && slice.frame_num == c.header.frame_num
                    && !slice.idr
                {
                    c.open_field = false;
                    c.header = slice;
                    c.parameter_sets |= pending_params;
                    pending_params = false;
                    continue;
                }
                if let Some(c) = current.take() {
                    close(&mut pictures, c, start)?;
                }
                before_first_slice = false;
                if slice.idr {
                    if seen_idr {
                        period += 1;
                    }
                    seen_idr = true;
                    prev_msb = 0;
                    prev_lsb = 0;
                    decode_in_period = 0;
                }
                let poc = if s.poc_type == 0 {
                    let max = 1i64 << s.log2_max_poc_lsb;
                    let lsb = i64::from(slice.poc_lsb);
                    let msb = if lsb < prev_lsb && prev_lsb - lsb >= max / 2 {
                        prev_msb + max
                    } else if lsb > prev_lsb && lsb - prev_lsb > max / 2 {
                        prev_msb - max
                    } else {
                        prev_msb
                    };
                    if slice.nal_ref_idc != 0 {
                        prev_msb = msb;
                        prev_lsb = lsb;
                    }
                    msb + lsb
                } else {
                    // Type 2: output order is decoding order.
                    decode_in_period
                };
                decode_in_period += 1;
                active = Some(s);
                current = Some(Current {
                    start,
                    header: slice,
                    key: slice.idr,
                    kind: slice.kind(),
                    order: (period, poc),
                    parameter_sets: pending_params,
                    open_field: slice.field_pic,
                });
                pending_params = false;
            }
            SPS | PPS => {
                if kind == SPS {
                    if let Some(s) = parse_sps(bytes) {
                        let id = s.id as usize;
                        sps[id] = Some(s);
                    }
                    pending_params = true;
                } else if let Some((id, s)) = parse_pps(bytes) {
                    pps[id as usize] = Some(s);
                }
                if before_first_slice {
                    parameter_sets.extend_from_slice(&[0, 0, 0, 1]);
                    parameter_sets.extend_from_slice(bytes);
                }
                pending.get_or_insert(nal.start);
            }
            SEI => {
                if packing.is_none() {
                    packing = frame_packing(bytes);
                }
                pending.get_or_insert(nal.start);
            }
            9 | 13 | 16..=18 => {
                pending.get_or_insert(nal.start);
            }
            k if MVC_NALS.contains(&k) => {
                mvc = true;
                if k != 20 {
                    pending.get_or_insert(nal.start);
                }
            }
            _ => {}
        }
    }
    if let Some(c) = current.take() {
        close(&mut pictures, c, data.len())?;
    }
    let Some(sps) = active else {
        return Err(VideoError::NoParameterSets(VideoCodec::H264));
    };
    let mut info = sps.info();
    info.frame_packing = packing;
    Ok(EsIndex {
        info,
        pictures,
        parameter_sets,
        mvc,
    })
}

/// The stream without the NAL units of the other views of an MVC stream
/// (`MVC_NALS`), each kept one with its start code as it was.
pub(crate) fn base_view(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let nals: Vec<(usize, Range<usize>)> = nal_units(data).map(|n| (n.start, n.payload)).collect();
    for (k, (start, payload)) in nals.iter().enumerate() {
        let end = nals.get(k + 1).map_or(data.len(), |(next, _)| *next);
        let kind = data.get(payload.start).map_or(0, |h| h & 0x1F);
        if !MVC_NALS.contains(&kind) {
            out.extend_from_slice(&data[*start..end]);
        }
    }
    out
}

/// The SPS of an `avcC` box payload (AVCDecoderConfigurationRecord,
/// ISO/IEC 14496-15 5.3.3.1), and its NAL unit length size.
pub(crate) fn parse_avcc(avcc: &[u8]) -> Option<(Sps, usize)> {
    if avcc.len() < 7 || avcc[0] != 1 {
        return None;
    }
    let length_size = usize::from(avcc[4] & 3) + 1;
    let count = avcc[5] & 0x1F;
    let mut at = 6;
    let mut first = None;
    for _ in 0..count {
        let len = usize::from(u16::from_be_bytes([*avcc.get(at)?, *avcc.get(at + 1)?]));
        let nal = avcc.get(at + 2..at + 2 + len)?;
        if first.is_none() {
            first = parse_sps(nal);
        }
        at += 2 + len;
    }
    Some((first?, length_size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::VideoColor;

    #[test]
    fn sps_of_a_cropped_high_stream() {
        // SPS of h264-cropped.h264: High@3.0, 12 × 9 macroblocks, crop
        // right 1 and bottom 1 (chroma units: 2 px).
        let data = include_bytes!("../../tests/fixtures/video/h264-cropped.h264");
        let nal = nal_units(data)
            .map(|n| &data[n.payload])
            .find(|b| b[0] & 0x1F == SPS)
            .unwrap();
        let sps = parse_sps(nal).unwrap();
        assert_eq!((sps.profile_idc, sps.level_idc), (100, 30));
        assert_eq!(sps.coded(), (192, 144));
        assert_eq!(sps.visible(), (190, 142));
        assert_eq!(sps.codec_string(), "avc1.64001E");
        // x264 writes no aspect ratio for square pixels.
        assert_eq!(sps.vui.sample_aspect, None);
        assert_eq!(sps.vui.timing, Some((1, 50)));
        assert_eq!(sps.info().frame_rate, Some(25.0));
        assert_eq!(
            sps.vui.color,
            VideoColor {
                primaries: Some(6),
                transfer: Some(6),
                matrix: Some(6),
                full_range: Some(false),
            }
        );
    }

    #[test]
    fn frame_packing_sei_is_read() {
        // payload type 45, size 2: id 0 (ue "1"), cancel 0, type 3 (0000011).
        let sei = [0x06, 45, 2, 0b1000_0001, 0b1000_0000, 0x80];
        assert_eq!(frame_packing(&sei), Some(3));
        // Cancelled.
        assert_eq!(frame_packing(&[0x06, 45, 1, 0b1100_0000, 0x80]), None);
        assert_eq!(frame_packing(&[0x06, 5, 200]), None);
    }
}
