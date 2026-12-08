//! ISO base media file format (ISO/IEC 14496-12, MP4 14496-14) without
//! fragments: the first video track of `moov` (wherever it lies, before or
//! after `mdat`), its sample entry (`avc1`/`avc3` with `avcC`, `hvc1`/`hev1`
//! with `hvcC`, `mp4v` with MPEG-1/2 video, `colr`), and its sample table:
//! sizes (`stsz`, `stz2`), chunks (`stsc`, `stco`, `co64`), sync samples
//! (`stss`), decoding times (`stts`) and composition offsets (`ctts`).
//! A fragmented file (`moof`, `mvex`) is refused. Edit lists are not read:
//! the times are those of the media, from its first composition time.

use super::{StreamInfo, TrackKind, VideoCodec, VideoColor, VideoError};

/// One sample of the video track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sample {
    pub offset: usize,
    pub size: usize,
    /// Decoding and composition times, in `timescale` units.
    pub dts: i64,
    pub cts: i64,
    pub sync: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mp4Video {
    pub info: StreamInfo,
    /// The `avcC` or `hvcC` payload, for WebCodecs' `description`.
    pub description: Option<Vec<u8>>,
    /// Bytes of the length before each NAL unit of a sample (H.264, HEVC).
    pub length_size: usize,
    pub timescale: u32,
    pub samples: Vec<Sample>,
    pub other_tracks: Vec<TrackKind>,
    pub truncated: bool,
}

/// Whether `data` starts with a box of ISO/IEC 14496-12.
pub(crate) fn is_mp4(data: &[u8]) -> bool {
    matches!(
        data.get(4..8),
        Some(b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"moof" | b"styp")
    )
}

/// A box: its type and the range of its payload. `complete` is false when
/// its size goes past the end of the data (the payload is then cut there).
#[derive(Debug, Clone, Copy)]
struct Box<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
    complete: bool,
}

/// The boxes of `data`, in order; stops at a header that does not fit.
fn boxes(data: &[u8]) -> impl Iterator<Item = Box<'_>> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        let h = data.get(at..at + 8)?;
        let size32 = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let kind = [h[4], h[5], h[6], h[7]];
        let (header, size) = match size32 {
            0 => (8u64, (data.len() - at) as u64),
            1 => {
                let l = data.get(at + 8..at + 16)?;
                (16, u64::from_be_bytes(l.try_into().ok()?))
            }
            n => (8, n),
        };
        if size < header {
            return None;
        }
        let start = at + header as usize;
        let end = (at as u64).saturating_add(size);
        let complete = end <= data.len() as u64;
        let end = if complete { end as usize } else { data.len() };
        let payload = data.get(start..end).unwrap_or(&[]);
        at = end;
        Some(Box {
            kind,
            payload,
            complete,
        })
    })
}

fn child<'a>(payload: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(payload).find(|b| &b.kind == kind).map(|b| b.payload)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The entry count of a full box table, if `entry` bytes each fit in it
/// from byte `at`.
fn count(b: &[u8], at: usize, entry: usize) -> Option<usize> {
    let n = be32(b, at)? as usize;
    (n.checked_mul(entry)? <= b.len().saturating_sub(at + 4)).then_some(n)
}

/// Reads the first video track of a non-fragmented MP4 file.
pub(crate) fn demux(data: &[u8]) -> Result<Mp4Video, VideoError> {
    let mut moov = None;
    let mut moov_complete = true;
    for b in boxes(data) {
        match &b.kind {
            b"moof" => return Err(VideoError::FragmentedMp4),
            b"moov" => {
                moov = Some(b.payload);
                moov_complete = b.complete;
            }
            _ => {}
        }
    }
    let Some(moov) = moov.filter(|_| moov_complete) else {
        return Err(VideoError::NoMovieBox);
    };
    if child(moov, b"mvex").is_some() {
        return Err(VideoError::FragmentedMp4);
    }
    let mut video: Option<Mp4Video> = None;
    let mut others = Vec::new();
    let mut unsupported = None;
    for trak in boxes(moov).filter(|b| &b.kind == b"trak") {
        let Some(mdia) = child(trak.payload, b"mdia") else {
            continue;
        };
        let handler = child(mdia, b"hdlr").and_then(|h| h.get(8..12));
        match handler {
            Some(b"vide") if video.is_none() => match read_track(data, mdia) {
                Ok(track) => video = Some(track),
                Err(e) => {
                    unsupported.get_or_insert(e);
                    others.push(TrackKind::Video);
                }
            },
            Some(b"vide") => others.push(TrackKind::Video),
            Some(b"soun") => others.push(TrackKind::Audio),
            _ => others.push(TrackKind::Data),
        }
    }
    let mut video = video.ok_or(unsupported.unwrap_or(VideoError::NoVideoTrack))?;
    video.other_tracks = others;
    Ok(video)
}

fn read_track(data: &[u8], mdia: &[u8]) -> Result<Mp4Video, VideoError> {
    let mdhd = child(mdia, b"mdhd").ok_or(VideoError::NoVideoTrack)?;
    let timescale = match mdhd.first() {
        Some(1) => be32(mdhd, 20),
        _ => be32(mdhd, 12),
    }
    .filter(|&t| t > 0)
    .ok_or(VideoError::NoVideoTrack)?;
    let stbl = child(mdia, b"minf")
        .and_then(|m| child(m, b"stbl"))
        .ok_or(VideoError::NoVideoTrack)?;
    let stsd = child(stbl, b"stsd").ok_or(VideoError::NoVideoTrack)?;
    let entry = boxes(stsd.get(8..).unwrap_or(&[]))
        .next()
        .ok_or(VideoError::NoVideoTrack)?;
    let (info, description, length_size) = sample_entry(&entry)?;
    let (samples, truncated) = sample_table(data, stbl)?;
    Ok(Mp4Video {
        info,
        description,
        length_size,
        timescale,
        samples,
        other_tracks: Vec::new(),
        truncated,
    })
}

/// The colour of a `colr` box of type `nclx` (ISO/IEC 14496-12 12.1.5).
fn colr(payload: &[u8]) -> Option<VideoColor> {
    if payload.get(0..4)? != b"nclx" {
        return None;
    }
    let p = u16::from_be_bytes([*payload.get(4)?, *payload.get(5)?]);
    let t = u16::from_be_bytes([*payload.get(6)?, *payload.get(7)?]);
    let m = u16::from_be_bytes([*payload.get(8)?, *payload.get(9)?]);
    let full = payload.get(10)? & 0x80 != 0;
    Some(VideoColor {
        primaries: u8::try_from(p).ok(),
        transfer: u8::try_from(t).ok(),
        matrix: u8::try_from(m).ok(),
        full_range: Some(full),
    })
}

type Entry = (StreamInfo, Option<Vec<u8>>, usize);

fn sample_entry(entry: &Box) -> Result<Entry, VideoError> {
    let fourcc = String::from_utf8_lossy(&entry.kind).into_owned();
    // VisualSampleEntry: 78 bytes before its child boxes.
    let children = entry.payload.get(78..).unwrap_or(&[]);
    let colour = child(children, b"colr").and_then(colr);
    let (mut info, description, length_size) = match &entry.kind {
        b"avc1" | b"avc3" => {
            let avcc =
                child(children, b"avcC").ok_or(VideoError::NoParameterSets(VideoCodec::H264))?;
            let (sps, length_size) = super::h264::parse_avcc(avcc)
                .ok_or(VideoError::NoParameterSets(VideoCodec::H264))?;
            let mut info = sps.info();
            // The profile and level of the configuration record name it.
            info.codec_string = format!("{fourcc}.{:02X}{:02X}{:02X}", avcc[1], avcc[2], avcc[3]);
            (info, Some(avcc.to_vec()), length_size)
        }
        b"hvc1" | b"hev1" => {
            let hvcc =
                child(children, b"hvcC").ok_or(VideoError::NoParameterSets(VideoCodec::Hevc))?;
            let (sps, length_size) = super::hevc::parse_hvcc(hvcc)
                .ok_or(VideoError::NoParameterSets(VideoCodec::Hevc))?;
            (sps.info(&fourcc), Some(hvcc.to_vec()), length_size)
        }
        b"mp4v" => {
            let esds =
                child(children, b"esds").ok_or(VideoError::UnsupportedCodec(fourcc.clone()))?;
            let (object, config) =
                esds_object(esds).ok_or(VideoError::UnsupportedCodec(fourcc.clone()))?;
            if !(0x60..=0x65).contains(&object) && object != 0x6A {
                return Err(VideoError::UnsupportedCodec(format!("mp4v.{object:02x}")));
            }
            let seq = config
                .and_then(super::mpeg2::sequence)
                .ok_or(VideoError::NoParameterSets(VideoCodec::Mpeg2))?;
            (seq.info(), None, 0)
        }
        _ => return Err(VideoError::UnsupportedCodec(fourcc)),
    };
    if info.color == VideoColor::default()
        && let Some(c) = colour
    {
        info.color = c;
    }
    Ok((info, description, length_size))
}

/// The objectTypeIndication of an `esds` box and its DecoderSpecificInfo
/// (ISO/IEC 14496-1 7.2.6.5–7).
fn esds_object(esds: &[u8]) -> Option<(u8, Option<&[u8]>)> {
    // Descriptors: tag, size in 1 to 4 bytes of 7 bits.
    fn descriptor(b: &[u8], at: usize) -> Option<(u8, usize, usize)> {
        let tag = *b.get(at)?;
        let mut size = 0usize;
        let mut i = at + 1;
        for _ in 0..4 {
            let v = *b.get(i)?;
            i += 1;
            size = (size << 7) | usize::from(v & 0x7F);
            if v & 0x80 == 0 {
                break;
            }
        }
        Some((tag, i, size))
    }
    let (tag, mut at, _) = descriptor(esds, 4)?;
    if tag != 3 {
        return None;
    }
    let flags = *esds.get(at + 2)?;
    at += 3;
    if flags & 0x80 != 0 {
        at += 2;
    }
    if flags & 0x40 != 0 {
        at += 1 + usize::from(*esds.get(at)?);
    }
    if flags & 0x20 != 0 {
        at += 2;
    }
    let (tag, start, _) = descriptor(esds, at)?;
    if tag != 4 {
        return None;
    }
    let object = *esds.get(start)?;
    let config = descriptor(esds, start + 13)
        .filter(|(t, _, _)| *t == 5)
        .and_then(|(_, s, n)| esds.get(s..s.checked_add(n)?));
    Some((object, config))
}

fn sample_table(data: &[u8], stbl: &[u8]) -> Result<(Vec<Sample>, bool), VideoError> {
    let bad = || VideoError::Malformed("table d'échantillons MP4");
    // Sizes.
    let sizes: Vec<u32> = if let Some(stsz) = child(stbl, b"stsz") {
        let fixed = be32(stsz, 4).ok_or_else(bad)?;
        let n = be32(stsz, 8).ok_or_else(bad)? as usize;
        if n > super::MAX_VIDEO_UNITS {
            return Err(VideoError::TooManyUnits(super::MAX_VIDEO_UNITS));
        }
        if fixed != 0 {
            vec![fixed; n]
        } else {
            let n = count(stsz, 8, 4).ok_or_else(bad)?;
            (0..n)
                .map(|k| be32(stsz, 12 + 4 * k).unwrap_or(0))
                .collect()
        }
    } else if let Some(stz2) = child(stbl, b"stz2") {
        let field = *stz2.get(7).ok_or_else(bad)?;
        let n = be32(stz2, 8).ok_or_else(bad)? as usize;
        if n > super::MAX_VIDEO_UNITS {
            return Err(VideoError::TooManyUnits(super::MAX_VIDEO_UNITS));
        }
        let table = stz2.get(12..).unwrap_or(&[]);
        let need = match field {
            4 => n.div_ceil(2),
            8 => n,
            16 => n * 2,
            _ => return Err(bad()),
        };
        if table.len() < need {
            return Err(bad());
        }
        (0..n)
            .map(|k| match field {
                4 => u32::from(if k % 2 == 0 {
                    table[k / 2] >> 4
                } else {
                    table[k / 2] & 15
                }),
                8 => u32::from(table[k]),
                _ => u32::from(u16::from_be_bytes([table[2 * k], table[2 * k + 1]])),
            })
            .collect()
    } else {
        return Err(bad());
    };
    let n = sizes.len();
    // Chunk offsets.
    let chunks: Vec<u64> = if let Some(stco) = child(stbl, b"stco") {
        let c = count(stco, 4, 4).ok_or_else(bad)?;
        (0..c)
            .map(|k| u64::from(be32(stco, 8 + 4 * k).unwrap_or(0)))
            .collect()
    } else if let Some(co64) = child(stbl, b"co64") {
        let c = count(co64, 4, 8).ok_or_else(bad)?;
        (0..c).map(|k| be64(co64, 8 + 8 * k).unwrap_or(0)).collect()
    } else {
        return Err(bad());
    };
    // Samples per chunk, by runs (first chunk 1-based).
    let stsc = child(stbl, b"stsc").ok_or_else(bad)?;
    let runs = count(stsc, 4, 12).ok_or_else(bad)?;
    let runs: Vec<(u64, u64)> = (0..runs)
        .map(|k| {
            (
                u64::from(be32(stsc, 8 + 12 * k).unwrap_or(0)),
                u64::from(be32(stsc, 12 + 12 * k).unwrap_or(0)),
            )
        })
        .collect();
    let mut samples = Vec::with_capacity(n);
    let mut truncated = false;
    let mut k = 0usize;
    'chunks: for (c, &offset) in chunks.iter().enumerate() {
        let chunk = c as u64 + 1;
        let per = runs
            .iter()
            .rev()
            .find(|(first, _)| *first <= chunk)
            .map_or(0, |(_, per)| *per);
        let mut at = offset;
        for _ in 0..per {
            if k >= n {
                break 'chunks;
            }
            let size = u64::from(sizes[k]);
            let end = at.saturating_add(size);
            if end > data.len() as u64 {
                truncated = true;
                break 'chunks;
            }
            samples.push(Sample {
                offset: at as usize,
                size: size as usize,
                dts: 0,
                cts: 0,
                sync: true,
            });
            at = end;
            k += 1;
        }
    }
    // Fewer chunk slots than sizes: the samples left out are said too.
    truncated |= samples.len() < n;
    // Decoding times.
    if let Some(stts) = child(stbl, b"stts") {
        let e = count(stts, 4, 8).ok_or_else(bad)?;
        let (mut s, mut t) = (0usize, 0i64);
        'stts: for j in 0..e {
            let c = be32(stts, 8 + 8 * j).unwrap_or(0);
            let delta = i64::from(be32(stts, 12 + 8 * j).unwrap_or(0));
            for _ in 0..c {
                let Some(sample) = samples.get_mut(s) else {
                    break 'stts;
                };
                sample.dts = t;
                sample.cts = t;
                t += delta;
                s += 1;
            }
        }
    }
    // Composition offsets.
    if let Some(ctts) = child(stbl, b"ctts") {
        let signed = ctts.first() == Some(&1);
        let e = count(ctts, 4, 8).ok_or_else(bad)?;
        let mut s = 0usize;
        'ctts: for j in 0..e {
            let c = be32(ctts, 8 + 8 * j).unwrap_or(0);
            let raw = be32(ctts, 12 + 8 * j).unwrap_or(0);
            // Version 0 is unsigned, but writers put negative offsets in it.
            let offset = if signed || raw > i32::MAX as u32 {
                i64::from(raw as i32)
            } else {
                i64::from(raw)
            };
            for _ in 0..c {
                let Some(sample) = samples.get_mut(s) else {
                    break 'ctts;
                };
                sample.cts = sample.dts + offset;
                s += 1;
            }
        }
    }
    // Sync samples (all of them without `stss`).
    if let Some(stss) = child(stbl, b"stss") {
        let e = count(stss, 4, 4).ok_or_else(bad)?;
        for s in samples.iter_mut() {
            s.sync = false;
        }
        for j in 0..e {
            let number = be32(stss, 8 + 4 * j).unwrap_or(0) as usize;
            if let Some(s) = number.checked_sub(1).and_then(|i| samples.get_mut(i)) {
                s.sync = true;
            }
        }
    }
    Ok((samples, truncated))
}

/// The NAL unit types of a sample of length-prefixed NAL units.
pub(crate) fn nal_types(sample: &[u8], length_size: usize, hevc: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + length_size <= sample.len() && out.len() < 64 {
        let mut len = 0usize;
        for &b in &sample[at..at + length_size] {
            len = (len << 8) | usize::from(b);
        }
        at += length_size;
        let Some(&h) = sample.get(at) else {
            break;
        };
        out.push(if hevc { (h >> 1) & 0x3F } else { h & 0x1F });
        at = at.saturating_add(len);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moov_first_and_moov_last() {
        let first = include_bytes!("../../tests/fixtures/video/h264-main.mp4");
        let last = include_bytes!("../../tests/fixtures/video/h264-high-vfr.mp4");
        let kinds = |d: &[u8]| boxes(d).map(|b| b.kind).collect::<Vec<_>>();
        let k = kinds(first);
        let at = |k: &[[u8; 4]], t: &[u8; 4]| k.iter().position(|x| x == t).unwrap();
        assert!(at(&k, b"moov") < at(&k, b"mdat"));
        let k = kinds(last);
        assert!(at(&k, b"moov") > at(&k, b"mdat"));
        let v = demux(first).unwrap();
        assert_eq!(v.samples.len(), 48);
        assert_eq!(v.timescale, 12800);
        assert!(v.other_tracks.is_empty());
        assert_eq!(v.info.codec_string, "avc1.4D401E");
        assert_eq!(v.length_size, 4);
        let v = demux(last).unwrap();
        assert_eq!(v.samples.len(), 48);
        assert_eq!(v.other_tracks, [TrackKind::Audio]);
        assert_eq!(v.timescale, 30000);
        assert_eq!(
            nal_types(&last[v.samples[0].offset..][..v.samples[0].size], 4, false)[..],
            [6, 5]
        );
    }
}
