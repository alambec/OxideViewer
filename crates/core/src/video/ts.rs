//! MPEG-2 transport stream (ISO/IEC 13818-1 2.4.3) and program stream
//! (2.5.3) demultiplexing: the elementary stream of the first video track,
//! with the PTS of each PES packet at its offset in that stream, and the
//! other tracks counted (they are not read).

use super::{TrackKind, VideoCodec};

pub(crate) const PACKET: usize = 188;
/// Video streams: MPEG-1, MPEG-2, H.264, HEVC (Table 2-34); MVC and SVC
/// sub-bitstreams (0x1F, 0x20) belong to their base stream and are not
/// tracks of their own.
fn video_stream_type(t: u8) -> Option<VideoCodec> {
    match t {
        0x01 | 0x02 => Some(VideoCodec::Mpeg2),
        0x1B => Some(VideoCodec::H264),
        0x24 => Some(VideoCodec::Hevc),
        _ => None,
    }
}

fn is_audio_stream_type(t: u8) -> bool {
    // MPEG-1/2 audio, AAC ADTS and LATM, LPCM, AC-3, E-AC-3, DTS.
    matches!(t, 0x03 | 0x04 | 0x0F | 0x11 | 0x80..=0x87)
}

/// The elementary stream of one track, and where its PES packets start.
#[derive(Debug, Default)]
pub(crate) struct Demuxed {
    pub codec: Option<VideoCodec>,
    pub es: Vec<u8>,
    /// Offset in `es` of each PES payload, with its PTS (90 kHz, 33 bits)
    /// when it has one.
    pub pes: Vec<(usize, Option<u64>)>,
    pub other_tracks: Vec<TrackKind>,
    /// The stream ended inside a packet: the last PES packet may lack its
    /// end.
    pub truncated: bool,
}

/// Whether `data` looks like a transport stream of 188-byte packets.
pub(crate) fn is_ts(data: &[u8]) -> bool {
    data.first() == Some(&0x47)
        && (data.len() < 2 * PACKET || data[PACKET] == 0x47)
        && (data.len() < 3 * PACKET || data[2 * PACKET] == 0x47)
}

/// The PTS of a PES header, its payload's offset in the PES packet, and
/// its stream id.
fn pes_header(pes: &[u8]) -> Option<(u8, Option<u64>, usize)> {
    if pes.len() < 6 || pes[..3] != [0, 0, 1] {
        return None;
    }
    let id = pes[3];
    // Streams without the optional header (2.4.3.7): program stream map,
    // padding, private 2, ECM, EMM, directory, DSMCC, H.222.1 type E.
    if matches!(id, 0xBC | 0xBE | 0xBF | 0xF0 | 0xF1 | 0xF2 | 0xF8 | 0xFF) {
        return Some((id, None, 6));
    }
    if pes.len() < 9 || pes[6] >> 6 != 2 {
        // MPEG-1 system header (program streams): stuffing, STD, PTS.
        return mpeg1_pes_header(pes);
    }
    let flags = pes[7] >> 6;
    let header_len = usize::from(pes[8]);
    let pts = if flags & 2 != 0 {
        read_timestamp(pes.get(9..14)?)
    } else {
        None
    };
    Some((id, pts, 9 + header_len))
}

fn mpeg1_pes_header(pes: &[u8]) -> Option<(u8, Option<u64>, usize)> {
    let id = pes[3];
    let mut at = 6;
    while *pes.get(at)? == 0xFF {
        at += 1;
        if at > 6 + 16 {
            return None;
        }
    }
    if pes.get(at)? >> 6 == 1 {
        at += 2; // STD buffer
    }
    let b = *pes.get(at)?;
    let pts = match b >> 4 {
        2 => {
            let pts = read_timestamp(pes.get(at..at + 5)?);
            at += 5;
            pts
        }
        3 => {
            let pts = read_timestamp(pes.get(at..at + 5)?);
            at += 10;
            pts
        }
        _ => {
            at += 1;
            None
        }
    };
    Some((id, pts, at))
}

fn read_timestamp(b: &[u8]) -> Option<u64> {
    if b.len() < 5 {
        return None;
    }
    Some(
        (u64::from(b[0] >> 1) & 7) << 30
            | u64::from(b[1]) << 22
            | (u64::from(b[2]) >> 1) << 15
            | u64::from(b[3]) << 7
            | u64::from(b[4]) >> 1,
    )
}

/// A PES packet being gathered.
#[derive(Default)]
struct Gathering {
    data: Vec<u8>,
}

/// Demultiplexes a transport stream: the first video stream of the first
/// program of the PAT, else (no PAT or PMT read) the first PID carrying a
/// video PES (stream id 0xE0 to 0xEF).
pub(crate) fn demux_ts(data: &[u8]) -> Demuxed {
    let mut out = Demuxed::default();
    let mut pmt_pid: Option<u16> = None;
    let mut video_pid: Option<u16> = None;
    let mut pmt_read = false;
    let mut gathering = Gathering::default();
    let packets = data.len() / PACKET;
    let rest = &data[packets * PACKET..];
    // An odd trailing byte of padding (DICOM fragments are even) is no
    // truncation.
    out.truncated = !rest.is_empty() && rest.iter().any(|&b| b != 0);
    for k in 0..packets {
        let p = &data[k * PACKET..(k + 1) * PACKET];
        if p[0] != 0x47 {
            continue;
        }
        let start = p[1] & 0x40 != 0;
        let pid = (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]);
        let control = (p[3] >> 4) & 3;
        let mut at = 4;
        if control & 2 != 0 {
            at += 1 + usize::from(p[4]);
        }
        if control & 1 == 0 || at >= PACKET {
            continue;
        }
        let payload = &p[at..];
        if pid == 0 && start && pmt_pid.is_none() {
            pmt_pid = pat_first_program(payload);
            continue;
        }
        if Some(pid) == pmt_pid && start && !pmt_read {
            if let Some((video, others)) = pmt_streams(payload) {
                pmt_read = true;
                if let Some((pid, codec)) = video {
                    video_pid = Some(pid);
                    out.codec = Some(codec);
                }
                out.other_tracks = others;
            }
            continue;
        }
        if video_pid.is_none() && !pmt_read && start && payload.len() > 3 {
            if payload[..3] == [0, 0, 1] && (0xE0..=0xEF).contains(&payload[3]) {
                video_pid = Some(pid);
            } else {
                continue;
            }
        }
        if Some(pid) != video_pid {
            continue;
        }
        if start {
            flush(&mut out, &mut gathering);
        }
        gathering.data.extend_from_slice(payload);
    }
    flush(&mut out, &mut gathering);
    out
}

fn flush(out: &mut Demuxed, gathering: &mut Gathering) {
    let pes = std::mem::take(&mut gathering.data);
    let Some((_, pts, at)) = pes_header(&pes) else {
        return;
    };
    let Some(payload) = pes.get(at..) else {
        return;
    };
    // A PES_packet_length that the bytes do not reach: cut short.
    let declared = usize::from(u16::from_be_bytes([pes[4], pes[5]]));
    let payload = if declared > 0 && 6 + declared >= at {
        &payload[..payload.len().min(6 + declared - at)]
    } else {
        payload
    };
    out.pes.push((out.es.len(), pts));
    out.es.extend_from_slice(payload);
}

fn pat_first_program(section: &[u8]) -> Option<u16> {
    let pointer = usize::from(*section.first()?);
    let s = section.get(1 + pointer..)?;
    if *s.first()? != 0 {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([*s.get(1)?, *s.get(2)?]) & 0x0FFF);
    let entries = s.get(8..(3 + length).checked_sub(4)?)?;
    entries.as_chunks::<4>().0.iter().find_map(|e| {
        let program = u16::from_be_bytes([e[0], e[1]]);
        (program != 0).then(|| u16::from_be_bytes([e[2], e[3]]) & 0x1FFF)
    })
}

type Streams = (Option<(u16, VideoCodec)>, Vec<TrackKind>);

fn pmt_streams(section: &[u8]) -> Option<Streams> {
    let pointer = usize::from(*section.first()?);
    let s = section.get(1 + pointer..)?;
    if *s.first()? != 2 {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([*s.get(1)?, *s.get(2)?]) & 0x0FFF);
    let end = (3 + length).checked_sub(4)?.min(s.len());
    let info = usize::from(u16::from_be_bytes([*s.get(10)?, *s.get(11)?]) & 0x0FFF);
    let mut at = 12 + info;
    let (mut video, mut others) = (None, Vec::new());
    while at + 5 <= end {
        let t = s[at];
        let pid = u16::from_be_bytes([s[at + 1], s[at + 2]]) & 0x1FFF;
        let es_info = usize::from(u16::from_be_bytes([s[at + 3], s[at + 4]]) & 0x0FFF);
        match video_stream_type(t) {
            Some(codec) if video.is_none() => video = Some((pid, codec)),
            Some(_) => others.push(TrackKind::Video),
            None if matches!(t, 0x1F | 0x20) => {}
            None if is_audio_stream_type(t) => others.push(TrackKind::Audio),
            None => others.push(TrackKind::Data),
        }
        at += 5 + es_info;
    }
    Some((video, others))
}

/// Demultiplexes a program stream: its video PES packets (stream id 0xE0,
/// the first video stream), other stream ids counted as tracks.
pub(crate) fn demux_ps(data: &[u8]) -> Demuxed {
    let mut out = Demuxed {
        codec: Some(VideoCodec::Mpeg2),
        ..Demuxed::default()
    };
    let mut audio = Vec::new();
    let mut at = 0usize;
    while let Some(code) = super::annexb::find_start_code(data, at) {
        let Some(&id) = data.get(code + 3) else {
            break;
        };
        match id {
            0xBA => {
                // Pack header: MPEG-2 (14 bytes + stuffing) or MPEG-1 (12).
                let Some(&b) = data.get(code + 4) else {
                    break;
                };
                at = if b >> 6 == 1 {
                    let stuffing = data.get(code + 13).map_or(0, |s| usize::from(s & 7));
                    code + 14 + stuffing
                } else {
                    code + 12
                };
            }
            0xB9 => break,
            0xBB..=0xFF => {
                let Some(len) = data.get(code + 4..code + 6) else {
                    out.truncated = true;
                    break;
                };
                let end = code + 6 + usize::from(u16::from_be_bytes([len[0], len[1]]));
                if end > data.len() {
                    out.truncated = true;
                }
                let packet = &data[code..end.min(data.len())];
                if id == 0xE0 {
                    if let Some((_, pts, start)) = pes_header(packet)
                        && let Some(payload) = packet.get(start..)
                    {
                        out.pes.push((out.es.len(), pts));
                        out.es.extend_from_slice(payload);
                    }
                } else if (0xC0..=0xDF).contains(&id) || id == 0xBD {
                    if !audio.contains(&id) {
                        audio.push(id);
                        out.other_tracks.push(TrackKind::Audio);
                    }
                } else if (0xE1..=0xEF).contains(&id) && !audio.contains(&id) {
                    audio.push(id);
                    out.other_tracks.push(TrackKind::Video);
                }
                at = end.max(code + 4);
            }
            _ => at = code + 4,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_and_pes_headers() {
        // PTS 133200 with '0010' prefix and markers.
        let pts: u64 = 133_200;
        let b = [
            0x21 | (((pts >> 30) as u8 & 7) << 1),
            (pts >> 22) as u8,
            (((pts >> 15) as u8) << 1) | 1,
            (pts >> 7) as u8,
            ((pts as u8) << 1) | 1,
        ];
        assert_eq!(read_timestamp(&b), Some(pts));
        let mut pes = vec![0, 0, 1, 0xE0, 0, 0, 0x80, 0x80, 5];
        pes.extend_from_slice(&b);
        pes.extend_from_slice(&[0, 0, 0, 1, 9]);
        assert_eq!(pes_header(&pes), Some((0xE0, Some(pts), 14)));
        assert_eq!(pes_header(&[0, 0, 1]), None);
    }

    #[test]
    fn transport_stream_fixture() {
        let data = include_bytes!("../../tests/fixtures/video/h264-high.ts");
        assert!(is_ts(data));
        let d = demux_ts(data);
        assert_eq!(d.codec, Some(VideoCodec::H264));
        assert_eq!(d.other_tracks, [TrackKind::Audio]);
        assert_eq!(d.pes.len(), 48);
        assert_eq!(d.pes[0], (0, Some(133_200)));
        assert!(!d.truncated);
        assert_eq!(&d.es[..5], &[0, 0, 0, 1, 9]);
    }
}
