//! The video stream of an instance: the fragments of its encapsulated
//! Pixel Data put together in item order (PS3.5 8.2.5 to 8.2.11: one
//! fragment or several, « the recipient is expected to concatenate the
//! Fragments »), the Basic Offset Table ignored (empty or not: a fragment
//! is no frame), cut at Encapsulated Pixel Data Value Total Length when it
//! is given; a last zero byte of padding stays (harmless to every
//! container read here).
//!
//! A Part 10 file is walked here rather than by dicom-object, which would
//! hold the fragments besides the file: the stream is compacted in place
//! in the file's own buffer. Every video syntax is Explicit VR Little
//! Endian (encapsulated); sequences of undefined length are skipped
//! iteratively, `UN` ones as Implicit VR (PS3.5 6.2.2), at most
//! [`crate::depth::MAX_SEQUENCE_DEPTH`] deep, and an encapsulated value
//! nested in them (an icon's Pixel Data) item by item without reading its
//! fragments.

use std::ops::Range;

use dicom_dictionary_std::tags;

use super::{VideoError, video_syntax};

/// The video stream of a Part 10 instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncapsulatedVideo {
    /// Transfer Syntax UID of the file meta.
    pub transfer_syntax: String,
    pub stream: Vec<u8>,
    /// Fragments put together.
    pub fragments: usize,
    /// The file ends inside the Pixel Data: the stream holds what came.
    pub truncated: bool,
}

const UNDEFINED: u32 = 0xFFFF_FFFF;
const ITEM: (u16, u16) = (0xFFFE, 0xE000);
const ITEM_END: (u16, u16) = (0xFFFE, 0xE00D);
const SEQUENCE_END: (u16, u16) = (0xFFFE, 0xE0DD);

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn tag_at(b: &[u8], at: usize) -> Option<(u16, u16)> {
    Some((le16(b, at)?, le16(b, at + 2)?))
}

/// Explicit VRs with a 2-byte reserved field and a 4-byte length.
fn long_vr(vr: [u8; 2]) -> bool {
    matches!(
        &vr,
        b"OB"
            | b"OD"
            | b"OF"
            | b"OL"
            | b"OV"
            | b"OW"
            | b"SQ"
            | b"SV"
            | b"UC"
            | b"UN"
            | b"UR"
            | b"UT"
            | b"UV"
    )
}

/// Where the fragments of the Pixel Data lie, and its total length when
/// given, from the first byte of the data set.
struct Found {
    fragments: Vec<Range<usize>>,
    total_length: Option<u64>,
    truncated: bool,
}

/// One level of nesting being skipped.
#[derive(Clone, Copy)]
struct Level {
    explicit: bool,
    /// A sequence (items expected) or an item (elements expected).
    sequence: bool,
    /// End of a level of defined length.
    end: Option<usize>,
}

fn find_pixel_data(b: &[u8], mut at: usize) -> Result<Found, VideoError> {
    let bad = |what: &str| VideoError::Part10(what.to_owned());
    let mut stack: Vec<Level> = Vec::new();
    let mut total_length = None;
    loop {
        // Close the levels of defined length that end here.
        while let Some(l) = stack.last() {
            match l.end {
                Some(end) if at >= end => {
                    stack.pop();
                }
                _ => break,
            }
        }
        let Some(tag) = tag_at(b, at) else {
            return Err(VideoError::NotEncapsulated);
        };
        if let Some(level) = stack.last().copied() {
            if tag == ITEM_END || tag == SEQUENCE_END {
                stack.pop();
                at += 8;
                continue;
            }
            if level.sequence {
                if tag != ITEM {
                    return Err(bad("élément hors d'un item"));
                }
                let len = le32(b, at + 4).ok_or_else(|| bad("item coupé"))?;
                at += 8;
                stack.push(Level {
                    explicit: level.explicit,
                    sequence: false,
                    end: (len != UNDEFINED).then(|| at.saturating_add(len as usize)),
                });
                if stack.len() > 2 * crate::depth::MAX_SEQUENCE_DEPTH {
                    return Err(bad("séquences trop imbriquées"));
                }
                continue;
            }
        }
        let explicit = stack.last().is_none_or(|l| l.explicit);
        let (vr, len, header) = if explicit {
            let vr = b
                .get(at + 4..at + 6)
                .map(|v| [v[0], v[1]])
                .ok_or_else(|| bad("élément coupé"))?;
            if long_vr(vr) {
                let len = le32(b, at + 8).ok_or_else(|| bad("élément coupé"))?;
                (vr, len, 12)
            } else {
                let len = le16(b, at + 6).ok_or_else(|| bad("élément coupé"))?;
                (vr, u32::from(len), 8)
            }
        } else {
            let len = le32(b, at + 4).ok_or_else(|| bad("élément coupé"))?;
            (*b"UN", len, 8)
        };
        let value = at + header;
        if stack.is_empty() && tag == (0x7FE0, 0x0003) && len == 8 {
            total_length = b
                .get(value..value + 8)
                .map(|v| u64::from_le_bytes(v.try_into().unwrap_or([0; 8])));
        }
        if stack.is_empty() && tag == (tags::PIXEL_DATA.group(), tags::PIXEL_DATA.element()) {
            if len != UNDEFINED {
                return Err(VideoError::NotEncapsulated);
            }
            let (fragments, truncated) = fragments(b, value);
            return Ok(Found {
                fragments,
                total_length,
                truncated,
            });
        }
        let pixel_data = tag == (tags::PIXEL_DATA.group(), tags::PIXEL_DATA.element());
        if len == UNDEFINED && (pixel_data || (explicit && &vr != b"SQ" && &vr != b"UN")) {
            // An encapsulated value inside a sequence (the Pixel Data of an
            // icon): its items are skipped whole, never read as elements.
            at = skip_encapsulated(b, value)?;
            continue;
        }
        if len == UNDEFINED {
            // A sequence (SQ, or UN of undefined length: implicit inside).
            stack.push(Level {
                explicit: explicit && &vr != b"UN",
                sequence: true,
                end: None,
            });
            if stack.len() > 2 * crate::depth::MAX_SEQUENCE_DEPTH {
                return Err(bad("séquences trop imbriquées"));
            }
            at = value;
            continue;
        }
        // A value of defined length, sequences included, is skipped whole.
        let end = value.saturating_add(len as usize);
        if end > b.len() {
            return Err(bad("un élément dépasse la fin du fichier"));
        }
        at = end;
    }
}

/// End of the encapsulated value whose first item is at `at`: past its
/// Sequence Delimitation Item, every item (of defined length) skipped.
fn skip_encapsulated(b: &[u8], mut at: usize) -> Result<usize, VideoError> {
    let bad = |what: &str| VideoError::Part10(what.to_owned());
    loop {
        let tag = tag_at(b, at).ok_or_else(|| bad("valeur encapsulée coupée"))?;
        let len = le32(b, at + 4).ok_or_else(|| bad("valeur encapsulée coupée"))?;
        if tag == SEQUENCE_END {
            return Ok(at + 8);
        }
        if tag != ITEM || len == UNDEFINED {
            return Err(bad("valeur encapsulée mal formée"));
        }
        at = (at + 8).saturating_add(len as usize);
        if at > b.len() {
            return Err(bad("un élément dépasse la fin du fichier"));
        }
    }
}

/// The fragment items of an encapsulated value starting at `at` (its first
/// item, the Basic Offset Table, left out).
fn fragments(b: &[u8], mut at: usize) -> (Vec<Range<usize>>, bool) {
    let mut out = Vec::new();
    let mut first = true;
    loop {
        let Some(tag) = tag_at(b, at) else {
            return (out, true);
        };
        if tag == SEQUENCE_END {
            return (out, false);
        }
        let Some(len) = le32(b, at + 4).filter(|_| tag == ITEM) else {
            return (out, true);
        };
        let start = at + 8;
        let end = start.saturating_add(len as usize);
        if !first && len != UNDEFINED {
            out.push(start..end.min(b.len()));
        }
        if end > b.len() || len == UNDEFINED {
            return (out, true);
        }
        first = false;
        at = end;
    }
}

/// Moves the bytes of `ranges` (increasing, apart) to the start of `buf`,
/// in order, and cuts it there.
fn compact(mut buf: Vec<u8>, ranges: &[Range<usize>]) -> Vec<u8> {
    let mut w = 0;
    for r in ranges {
        let len = r.len();
        buf.copy_within(r.clone(), w);
        w += len;
    }
    buf.truncate(w);
    buf
}

/// The video stream of Part 10 instance `part10` (its buffer reused).
/// Its transfer syntax must be a video one.
pub fn encapsulated_stream(part10: Vec<u8>) -> Result<EncapsulatedVideo, VideoError> {
    let rest = match part10.get(128..132) {
        Some(b"DICM") => 132,
        _ => return Err(VideoError::Part10("pas de préambule DICM".into())),
    };
    // File meta: group 2, explicit VR little endian.
    let mut at = rest;
    let mut syntax = None;
    while let Some((group, element)) = tag_at(&part10, at) {
        if group != 2 {
            break;
        }
        let vr = part10.get(at + 4..at + 6).map_or([0, 0], |v| [v[0], v[1]]);
        let (len, header) = if long_vr(vr) {
            (le32(&part10, at + 8).unwrap_or(UNDEFINED) as usize, 12)
        } else {
            (usize::from(le16(&part10, at + 6).unwrap_or(0)), 8)
        };
        let value = part10
            .get(at + header..(at + header).saturating_add(len))
            .ok_or_else(|| VideoError::Part10("méta-informations coupées".into()))?;
        if element == 0x0010 {
            syntax = Some(
                String::from_utf8_lossy(value)
                    .trim_end_matches(['\0', ' '])
                    .to_owned(),
            );
        }
        at += header + len;
    }
    let syntax = syntax.ok_or_else(|| VideoError::Part10("pas de Transfer Syntax UID".into()))?;
    if video_syntax(&syntax).is_none() {
        return Err(VideoError::NotVideoSyntax(syntax));
    }
    let found = find_pixel_data(&part10, at)?;
    let fragments = found.fragments.len();
    let mut stream = compact(part10, &found.fragments);
    if let Some(total) = found.total_length
        && (total as usize) < stream.len()
    {
        stream.truncate(total as usize);
    }
    Ok(EncapsulatedVideo {
        transfer_syntax: syntax,
        stream,
        fragments,
        truncated: found.truncated,
    })
}

/// The stream of fragments received apart (in item order), cut at
/// `total_length` (Encapsulated Pixel Data Value Total Length) when given.
pub fn join_fragments(fragments: Vec<Vec<u8>>, total_length: Option<u64>) -> Vec<u8> {
    let mut stream = if fragments.len() == 1 {
        fragments.into_iter().next().unwrap_or_default()
    } else {
        fragments.concat()
    };
    if let Some(total) = total_length
        && (total as usize) < stream.len()
    {
        stream.truncate(total as usize);
    }
    stream
}

/// Whether `first`, the first of `parts`, reads as the Basic Offset Table
/// of the fragments after it: a multiple of 4 bytes, at most one offset
/// per fragment, the first 0, increasing, each within the items of the
/// fragments (8 bytes of header each). An Annex B stream may start with
/// `00 00 00 00 01` (a zero byte before its start code): its offsets would
/// be as many as its bytes / 4.
fn is_offset_table(first: &[u8], rest: &[Vec<u8>]) -> bool {
    if first.is_empty() || !first.len().is_multiple_of(4) || first.len() / 4 > rest.len() {
        return false;
    }
    let items: u64 = rest.iter().map(|p| p.len() as u64 + 8).sum();
    let offsets: Vec<u64> = first
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u64::from(u32::from_le_bytes(c)))
        .collect();
    offsets[0] == 0 && offsets.windows(2).all(|w| w[0] < w[1]) && offsets.iter().all(|&o| o < items)
}

/// The stream of the parts of a WADO-RS bulk data response for the Pixel
/// Data (Orthanc: the Basic Offset Table, empty, then one part per
/// fragment): the empty parts left out, a first part that is a Basic
/// Offset Table ([`is_offset_table`]) too; a single part holding the
/// encapsulated value itself (items `FFFE,E000`) is read as such.
pub fn join_bulk_parts(parts: Vec<Vec<u8>>) -> Vec<u8> {
    let mut parts: Vec<Vec<u8>> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 && is_offset_table(&parts[0], &parts[1..]) {
        parts.remove(0);
    }
    if parts.len() == 1 && parts[0].starts_with(&[0xFE, 0xFF, 0x00, 0xE0]) {
        let (ranges, _) = fragments(&parts[0], 0);
        let value = parts.pop().unwrap_or_default();
        return compact(value, &ranges);
    }
    join_fragments(parts, None)
}
