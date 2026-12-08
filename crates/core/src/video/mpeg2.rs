//! MPEG-2 video (H.262) headers and pictures of an elementary stream:
//! sequence header (6.2.2.1), sequence extension and sequence display
//! extension (6.2.2.3, 6.2.2.4: profile, level, colour description), group
//! of pictures header (6.2.2.6) and picture header (6.2.3: temporal
//! reference, coding type), the picture coding extension's picture
//! structure (two field pictures make one unit). Nothing is decoded: no
//! browser has an MPEG-2 decoder (BF-13 task 0), the index says what the
//! stream is and serves a software decoder.

use super::annexb::find_start_code;
use super::bits::BitReader;
use super::{
    EsIndex, Mpeg2Error, Picture, PictureKind, StreamInfo, VideoCodec, VideoColor, VideoError,
};

const PICTURE: u8 = 0x00;
const SEQUENCE_HEADER: u8 = 0xB3;
const EXTENSION: u8 = 0xB5;
const GOP: u8 = 0xB8;

/// Frame rates of `frame_rate_code` 1 to 8 (Table 6-4), as fractions.
const FRAME_RATES: [(u32, u32); 8] = [
    (24000, 1001),
    (24, 1),
    (25, 1),
    (30000, 1001),
    (30, 1),
    (50, 1),
    (60000, 1001),
    (60, 1),
];

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Sequence {
    pub width: u32,
    pub height: u32,
    pub aspect_ratio_information: u32,
    pub frame_rate_code: u32,
    /// `profile_and_level_indication`; `None` without sequence extension
    /// (MPEG-1).
    pub profile_and_level: Option<u8>,
    pub frame_rate_ext: (u32, u32),
    pub progressive: bool,
    pub chroma_format: u32,
    pub color: VideoColor,
}

impl Sequence {
    /// Profile (3 bits: 5 Simple, 4 Main, 3 SNR, 2 Spatial, 1 High) and
    /// level (4 bits: 10 Low, 8 Main, 6 High 1440, 4 High), the escape bit
    /// left in the profile (4:2:2 and multi-view profiles).
    pub(crate) fn profile_level(&self) -> (u32, u32) {
        match self.profile_and_level {
            Some(pl) => (u32::from(pl >> 4), u32::from(pl & 0x0F)),
            None => (0, 0),
        }
    }

    /// `mp4v.6x` (RFC 6381 with the MPEG-4 object type of the MPEG-2
    /// profile: 0x60 Simple … 0x65 4:2:2), `mp4v.6A` for MPEG-1.
    pub(crate) fn codec_string(&self) -> String {
        let object = match self.profile_and_level {
            None => 0x6A,
            Some(0x82 | 0x85) => 0x65,
            Some(pl) => match (pl >> 4) & 7 {
                5 => 0x60,
                4 => 0x61,
                3 => 0x62,
                2 => 0x63,
                1 => 0x64,
                _ => 0x61,
            },
        };
        format!("mp4v.{object:02x}")
    }

    pub(crate) fn frame_rate(&self) -> Option<f64> {
        let (n, d) = *FRAME_RATES.get((self.frame_rate_code as usize).checked_sub(1)?)?;
        let (en, ed) = self.frame_rate_ext;
        Some(f64::from(n) * f64::from(en + 1) / (f64::from(d) * f64::from(ed + 1)))
    }

    pub(crate) fn info(&self) -> StreamInfo {
        let (profile, level) = self.profile_level();
        // aspect_ratio_information is a display aspect ratio in MPEG-2
        // (Table 6-3): 2 is 4:3, 3 is 16:9, 4 is 2.21:1.
        let dar = match self.aspect_ratio_information {
            2 => Some((4, 3)),
            3 => Some((16, 9)),
            4 => Some((221, 100)),
            _ => None,
        };
        let sample_aspect = dar.and_then(|(dw, dh)| {
            let (num, den) = (dw * self.height, dh * self.width);
            (num > 0 && den > 0).then(|| {
                let g = gcd(num, den);
                (num / g, den / g)
            })
        });
        StreamInfo {
            codec: VideoCodec::Mpeg2,
            codec_string: self.codec_string(),
            profile,
            level,
            coded: (self.width.div_ceil(16) * 16, self.height.div_ceil(16) * 16),
            visible: (self.width, self.height),
            sample_aspect,
            bit_depth: 8,
            chroma_format: self.chroma_format,
            color: self.color,
            frame_rate: self.frame_rate(),
            frame_packing: None,
        }
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a.max(1) } else { gcd(b, a % b) }
}

fn parse_sequence_header(body: &[u8]) -> Option<Sequence> {
    let mut r = BitReader::new(body);
    let width = r.u(12)?;
    let height = r.u(12)?;
    let aspect_ratio_information = r.u(4)?;
    let frame_rate_code = r.u(4)?;
    (width > 0 && height > 0).then_some(Sequence {
        width,
        height,
        aspect_ratio_information,
        frame_rate_code,
        chroma_format: 1,
        progressive: true,
        ..Sequence::default()
    })
}

/// Applies a sequence (1) or sequence display (2) extension.
fn apply_extension(seq: &mut Sequence, body: &[u8]) -> Option<()> {
    let mut r = BitReader::new(body);
    match r.u(4)? {
        1 => {
            seq.profile_and_level = Some(r.u(8)? as u8);
            seq.progressive = r.flag()?;
            seq.chroma_format = r.u(2)?;
            let w_ext = r.u(2)?;
            let h_ext = r.u(2)?;
            seq.width |= w_ext << 12;
            seq.height |= h_ext << 12;
            r.skip(12 + 1 + 8 + 1)?; // bit rate, marker, vbv, low_delay
            seq.frame_rate_ext = (r.u(2)?, r.u(5)?);
        }
        2 => {
            r.skip(3)?; // video_format
            if r.flag()? {
                seq.color.primaries = Some(r.u(8)? as u8);
                seq.color.transfer = Some(r.u(8)? as u8);
                seq.color.matrix = Some(r.u(8)? as u8);
            }
        }
        _ => {}
    }
    Some(())
}

struct Current {
    start: usize,
    key: bool,
    kind: PictureKind,
    temporal_reference: u32,
    parameter_sets: bool,
    /// A first field picture whose second field is still to come.
    open_field: bool,
}

/// Indexes the pictures of an MPEG-1 or MPEG-2 video elementary stream.
pub(crate) fn index(data: &[u8]) -> Result<EsIndex, VideoError> {
    let mut seq: Option<Sequence> = None;
    let mut pictures: Vec<Picture> = Vec::new();
    let mut current: Option<Current> = None;
    let mut pending: Option<usize> = None;
    let mut pending_params = false;
    // Where the extension that follows a header applies.
    let mut in_sequence = false;
    let mut at = find_start_code(data, 0);
    while let Some(code) = at {
        let next = find_start_code(data, code + 3);
        let end = next.unwrap_or(data.len());
        let Some(&value) = data.get(code + 3) else {
            break;
        };
        let body = &data[(code + 4).min(end)..end];
        match value {
            SEQUENCE_HEADER => {
                if let Some(s) = parse_sequence_header(body) {
                    let color = seq.as_ref().map(|s| s.color).unwrap_or_default();
                    seq = Some(Sequence { color, ..s });
                }
                in_sequence = true;
                pending_params = true;
                pending.get_or_insert(code);
            }
            EXTENSION => {
                if in_sequence && let Some(s) = seq.as_mut() {
                    let _ = apply_extension(s, body);
                } else if body.first().is_some_and(|b| b >> 4 == 8)
                    && let Some(c) = current.as_mut()
                {
                    // Picture coding extension: picture_structure 1 or 2
                    // is a field picture.
                    let mut r = BitReader::new(body);
                    if let Some(structure) = r.skip(4 + 16 + 2).and_then(|_| r.u(2)) {
                        c.open_field = c.open_field && structure != 3;
                    }
                }
            }
            GOP => {
                in_sequence = false;
                pending.get_or_insert(code);
            }
            PICTURE => {
                in_sequence = false;
                let mut r = BitReader::new(body);
                let (Some(tr), Some(kind)) = (r.u(10), r.u(3)) else {
                    at = next;
                    continue;
                };
                // The second field of a frame: same temporal reference.
                if let Some(c) = current.as_mut()
                    && c.open_field
                    && c.temporal_reference == tr
                    && pending.is_none()
                {
                    c.open_field = false;
                    at = next;
                    continue;
                }
                let start = pending.take().unwrap_or(code);
                if let Some(c) = current.take() {
                    push(&mut pictures, c, start)?;
                }
                let kind = match kind {
                    1 => PictureKind::I,
                    2 => PictureKind::P,
                    3 => PictureKind::B,
                    _ => PictureKind::Unknown,
                };
                current = Some(Current {
                    start,
                    key: kind == PictureKind::I && seq.is_some(),
                    kind,
                    temporal_reference: tr,
                    parameter_sets: pending_params,
                    // Unknown until its picture coding extension: a frame
                    // picture closes it.
                    open_field: true,
                });
                pending_params = false;
            }
            0x01..=0xAF => {
                // A slice: whatever came before it belongs to its picture.
                pending = None;
                if let Some(c) = current.as_mut() {
                    // An MPEG-1 picture (no picture coding extension) is a frame.
                    if seq.as_ref().is_some_and(|s| s.profile_and_level.is_none()) {
                        c.open_field = false;
                    }
                }
            }
            _ => {}
        }
        at = next;
    }
    if let Some(c) = current.take() {
        push(&mut pictures, c, data.len())?;
    }
    let Some(seq) = seq else {
        return Err(VideoError::NoParameterSets(VideoCodec::Mpeg2));
    };
    presentation_order(&mut pictures);
    // The first sequence header and its extensions, up to the next header.
    let parameter_sets = first_sequence_header(data).to_vec();
    Ok(EsIndex {
        info: seq.info(),
        pictures,
        parameter_sets,
        mvc: false,
    })
}

/// The bytes of the first sequence header with its extensions and user
/// data, up to the GOP or picture header after it.
fn first_sequence_header(data: &[u8]) -> &[u8] {
    let Some(mut code) = find_start_code(data, 0) else {
        return &[];
    };
    let mut start = None;
    loop {
        let value = data.get(code + 3).copied();
        match (start, value) {
            (None, Some(SEQUENCE_HEADER)) => start = Some(code),
            (Some(s), Some(v)) if v != EXTENSION && v != 0xB2 => return &data[s..code],
            _ => {}
        }
        match find_start_code(data, code + 3) {
            Some(next) => code = next,
            None => return start.map_or(&[][..], |s| &data[s..]),
        }
    }
}

/// The output order of an MPEG-2 decoder (H.262 6.1.1.11, 7.6.4): a B
/// picture is output as soon as decoded, an I or P picture when the next
/// I or P picture is decoded (or at the end). It does not read
/// `temporal_reference`, which streams cut or remultiplexed get wrong
/// (dcm4che's sample program stream resets it without GOP header).
fn presentation_order(pictures: &mut [Picture]) {
    let mut rank = 0i64;
    let mut anchor: Option<usize> = None;
    for k in 0..pictures.len() {
        if pictures[k].kind == PictureKind::B {
            pictures[k].order = (0, rank);
            rank += 1;
        } else {
            if let Some(a) = anchor.replace(k) {
                pictures[a].order = (0, rank);
                rank += 1;
            }
        }
    }
    if let Some(a) = anchor {
        pictures[a].order = (0, rank);
    }
}

fn push(pictures: &mut Vec<Picture>, c: Current, end: usize) -> Result<(), VideoError> {
    pictures.push(Picture {
        range: c.start..end,
        key: c.key,
        kind: c.kind,
        order: (0, 0),
        parameter_sets: c.parameter_sets,
    });
    if pictures.len() > super::MAX_VIDEO_UNITS {
        return Err(VideoError::TooManyUnits(super::MAX_VIDEO_UNITS));
    }
    Ok(())
}

/// Profile, level and size of the first sequence header of `data`, for a
/// stream that is not indexed.
pub(crate) fn sequence(data: &[u8]) -> Option<Sequence> {
    let header = first_sequence_header(data);
    let mut seq = parse_sequence_header(header.get(4..)?)?;
    let mut at = find_start_code(header, 4);
    while let Some(code) = at {
        let next = find_start_code(header, code + 3);
        let end = next.unwrap_or(header.len());
        if header.get(code + 3) == Some(&EXTENSION) {
            apply_extension(&mut seq, &header[(code + 4).min(end)..end]);
        }
        at = next;
    }
    Some(seq)
}

/// Largest MPEG-2 picture decoded: the 1920 samples per line and 1152 lines
/// of High Level (H.262 Table 8-11), the higher of the two DICOM syntaxes
/// (`.100` Main Level, `.101` High Level). The stream decides over the
/// syntax (PS3.5 8.2.5): a Main Level syntax carrying a High Level stream is
/// decoded.
pub const MAX_MPEG2_SIZE: (u32, u32) = (1920, 1152);

/// What [`check_chunk`] found in one chunk fed to the decoder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ChunkCheck {
    pub pictures: usize,
    pub slices: usize,
}

/// Checks one chunk the decoder is to be given (BF-13 audit, guard G1), with
/// the start codes and header parsers of the decoder itself, so that what is
/// checked is what it reads: every sequence extension (wherever it lies)
/// is Main or Simple profile, 4:2:0 and without size extension; every
/// sequence header it reads is followed, before the next other start code
/// and within the chunk (the decoder applies a pending header at the end of
/// each call), by a sequence extension it reads, else the decoder would
/// take the sequence for MPEG-1, refused (its slices span rows: the intra DC
/// predictor of a forged one is unbounded); every sequence header has the
/// size of the first (`size`, set by the first) and at most
/// [`MAX_MPEG2_SIZE`]. Linear in the chunk.
pub(crate) fn check_chunk(
    chunk: &[u8],
    size: &mut Option<(u32, u32)>,
) -> Result<ChunkCheck, Mpeg2Error> {
    use oxideviewer_mpeg2::{Extension, SequenceHeader, start_codes};
    let codes = start_codes(chunk);
    let mut found = ChunkCheck::default();
    // A sequence header read, still waiting for its sequence extension.
    let mut waiting = false;
    for (k, &(pos, code)) in codes.iter().enumerate() {
        let end = codes.get(k + 1).map_or(chunk.len(), |c| c.0);
        let payload = &chunk[(pos + 4).min(end)..end];
        if code != EXTENSION && waiting {
            return Err(Mpeg2Error::Mpeg1);
        }
        match code {
            SEQUENCE_HEADER => {
                if let Ok(h) = SequenceHeader::parse(payload) {
                    let (w, h) = (h.horizontal_size, h.vertical_size);
                    if w == 0 || h == 0 || w > MAX_MPEG2_SIZE.0 || h > MAX_MPEG2_SIZE.1 {
                        return Err(Mpeg2Error::TooLarge {
                            width: w,
                            height: h,
                        });
                    }
                    match *size {
                        None => *size = Some((w, h)),
                        Some(first) if first != (w, h) => {
                            return Err(Mpeg2Error::SizeChange {
                                first,
                                then: (w, h),
                            });
                        }
                        Some(_) => {}
                    }
                    waiting = true;
                }
            }
            EXTENSION => {
                if let Ok(Extension::Sequence(e)) = Extension::parse(payload) {
                    let pl = e.profile_and_level_indication;
                    // Escape bit 0, profile 4 (Main) or 5 (Simple), level 4
                    // (High), 6 (High 1440), 8 (Main) or 10 (Low) (Table 8-1
                    // to 8-3): 4:2:2 and multi-view are escapes, SNR,
                    // Spatial and High profiles carry layers not decoded.
                    let profile_ok = pl & 0x80 == 0 && matches!((pl >> 4) & 7, 4 | 5);
                    let level_ok = matches!(pl & 0x0F, 4 | 6 | 8 | 10);
                    if !profile_ok || !level_ok {
                        return Err(Mpeg2Error::Profile(pl));
                    }
                    if e.chroma_format != 1 {
                        return Err(Mpeg2Error::Chroma(e.chroma_format));
                    }
                    if e.horizontal_size_extension != 0 || e.vertical_size_extension != 0 {
                        return Err(Mpeg2Error::SizeExtension);
                    }
                    waiting = false;
                }
            }
            PICTURE => found.pictures += 1,
            0x01..=0xAF => found.slices += 1,
            _ => {}
        }
    }
    if waiting {
        return Err(Mpeg2Error::Mpeg1);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_header_of_the_fixture() {
        let data = include_bytes!("../../tests/fixtures/video/mpeg2-mpml.m2v");
        let seq = sequence(data).unwrap();
        assert_eq!((seq.width, seq.height), (192, 144));
        assert_eq!(seq.profile_level(), (4, 8));
        assert_eq!(seq.codec_string(), "mp4v.61");
        assert_eq!(seq.frame_rate(), Some(25.0));
        assert_eq!(seq.color.primaries, Some(6));
        assert_eq!(seq.info().sample_aspect, Some((1, 1)));
    }

    #[test]
    fn output_order_follows_the_anchors() {
        use PictureKind::{B, I, P};
        // Decoding I P B B P B B, then an open GOP's I and its leading B.
        let kinds = [I, P, B, B, P, B, B, I, B, B, P];
        let mut pictures: Vec<Picture> = kinds
            .iter()
            .map(|&kind| Picture {
                range: 0..0,
                key: kind == I,
                kind,
                order: (9, 9),
                parameter_sets: false,
            })
            .collect();
        presentation_order(&mut pictures);
        let order: Vec<i64> = pictures.iter().map(|p| p.order.1).collect();
        assert_eq!(order, [0, 3, 1, 2, 6, 4, 5, 9, 7, 8, 10]);
    }
}
