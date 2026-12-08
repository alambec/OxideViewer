//! Guard against deeply nested sequences in an untrusted Part 10 DICOM file.
//!
//! `dicom_object::from_reader` builds the in-memory object by recursing once
//! per sequence level, so a file nested a few thousand levels deep (only a few
//! bytes per level) would overflow the WebAssembly stack and trap the whole
//! tab. This scans the data set iteratively — no recursion — and refuses a
//! file nested past [`MAX_SEQUENCE_DEPTH`] before it reaches the recursive
//! parser. The decoders of untrusted files (`sr`, `pr`, `rtstruct`, `rtplan`,
//! `ann`, `seg`) call [`check_part10_depth`] first; the readers that stop at
//! the Pixel Data (`seg::referenced_series_uid`, `seg::seg_reference`) call
//! [`check_part10_header`].

use dicom_dictionary_std::tags;
use dicom_encoding::transfer_syntax::TransferSyntaxIndex;
use dicom_object::FileMetaTable;
use dicom_parser::dataset::{DataSetReader, DataToken};
use dicom_transfer_syntax_registry::TransferSyntaxRegistry;

/// Maximum sequence nesting accepted in a Part 10 file. Real objects (TID 1500
/// structured reports, RT structure sets) stay in the low tens; far beyond
/// that is a crafted file meant to exhaust the parser's stack.
pub const MAX_SEQUENCE_DEPTH: usize = 64;

/// Why a Part 10 file is refused before parsing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DepthError {
    #[error("séquences DICOM trop imbriquées (plus de {0} niveaux)")]
    TooDeep(usize),
    /// An element (or its VR) that the parser would read as a value of
    /// gigabytes in a file of a few kilobytes: refused before it allocates
    /// it (seconds of zeroing natively, an abort of the WebAssembly module
    /// beyond its memory).
    #[error("fichier DICOM incohérent : un élément dépasse la fin du fichier")]
    PastEnd,
}

/// Every VR of PS3.5 6.2.
const KNOWN_VRS: [&[u8; 2]; 34] = [
    b"AE", b"AS", b"AT", b"CS", b"DA", b"DS", b"DT", b"FL", b"FD", b"IS", b"LO", b"LT", b"OB",
    b"OD", b"OF", b"OL", b"OV", b"OW", b"PN", b"SH", b"SL", b"SQ", b"SS", b"ST", b"SV", b"TM",
    b"UC", b"UI", b"UL", b"UN", b"UR", b"US", b"UT", b"UV",
];

/// VRs with a reserved field and a 4-byte length in explicit VR.
const LONG_VRS: [&[u8; 2]; 13] = [
    b"OB", b"OD", b"OF", b"OL", b"OV", b"OW", b"SQ", b"SV", b"UC", b"UN", b"UR", b"UT", b"UV",
];

/// Whether the file meta group (explicit VR little endian, right after the
/// `DICM` magic of `rest`) has known VRs and lengths within the file: the
/// meta reader of dicom-object allocates whatever length it reads.
fn meta_fits(rest: &[u8]) -> bool {
    let mut at = 4;
    while let Some(header) = rest.get(at..at + 8) {
        if header[..2] != [0x02, 0x00] {
            break;
        }
        let vr = [header[4], header[5]];
        if !KNOWN_VRS.contains(&&vr) {
            return false;
        }
        let len = if LONG_VRS.contains(&&vr) {
            let Some(len) = rest.get(at + 8..at + 12) else {
                return false;
            };
            at += 12;
            u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize
        } else {
            at += 8;
            usize::from(u16::from_le_bytes([header[6], header[7]]))
        };
        if len > rest.len().saturating_sub(at) {
            return false;
        }
        at += len;
    }
    true
}

/// Refuses `part10` when its data set nests sequences beyond `max` levels,
/// or when its file meta (unknown VR, length past the end) or one of its
/// elements (length past the end) would make the parser allocate far more
/// than the file holds.
///
/// Anything the scan cannot make sense of (no file meta, an unknown transfer
/// syntax, a decoding error) is left to the real parser and returns `Ok`: the
/// guard only rejects a file it can positively see to be too deep, and never
/// changes the outcome for a file the parser would reject anyway. The scan
/// stops at the Pixel Data, which carries no nested sequences, so a large
/// image is not read twice; its length is still checked, since a full parse
/// allocates it (a file truncated inside its Pixel Data, which the parser
/// rejects anyway, is refused before it does).
pub fn check_part10_depth(part10: &[u8], max: usize) -> Result<(), DepthError> {
    scan(part10, max, true)
}

/// [`check_part10_depth`] for a reader that stops at the Pixel Data
/// (`read_until(PIXEL_DATA)`): the Pixel Data is not checked, so a file
/// truncated inside it (its header whole) still reads.
pub fn check_part10_header(part10: &[u8], max: usize) -> Result<(), DepthError> {
    scan(part10, max, false)
}

fn scan(part10: &[u8], max: usize, pixel_data: bool) -> Result<(), DepthError> {
    // Skip the 128-byte preamble if present; `FileMetaTable` reads the "DICM"
    // magic itself.
    let rest = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    if rest.starts_with(b"DICM") && !meta_fits(rest) {
        return Err(DepthError::PastEnd);
    }
    let mut reader = std::io::Cursor::new(rest);
    let Ok(meta) = FileMetaTable::from_reader(&mut reader) else {
        return Ok(());
    };
    let Some(ts) = TransferSyntaxRegistry.get(meta.transfer_syntax()) else {
        return Ok(());
    };
    let Ok(tokens) = DataSetReader::new_with_ts(reader, ts) else {
        return Ok(());
    };
    let mut depth = 0usize;
    for token in tokens {
        match token {
            // A reader stopping at the Pixel Data never reads its value.
            Ok(DataToken::ElementHeader(h))
                if !pixel_data && depth == 0 && h.tag == tags::PIXEL_DATA =>
            {
                break;
            }
            // A value longer than the whole file: the parser would allocate
            // it before finding the file truncated.
            Ok(
                DataToken::ElementHeader(dicom_core::header::DataElementHeader { len, .. })
                | DataToken::SequenceStart { len, .. }
                | DataToken::ItemStart { len },
            ) if len.get().is_some_and(|n| n as usize > rest.len()) => {
                return Err(DepthError::PastEnd);
            }
            Ok(DataToken::SequenceStart { .. }) => {
                depth += 1;
                if depth > max {
                    return Err(DepthError::TooDeep(max));
                }
            }
            Ok(DataToken::SequenceEnd) => depth = depth.saturating_sub(1),
            // Pixel Data holds no nested sequences: stop before reading it
            // (native) or its fragments (encapsulated), so it is not read here
            // and again by the real parser.
            Ok(DataToken::ElementHeader(h)) if depth == 0 && h.tag == tags::PIXEL_DATA => break,
            Ok(DataToken::PixelSequenceStart) => break,
            Ok(_) => {}
            // A decoding error is the real parser's to report, not the guard's.
            Err(_) => return Ok(()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_core::value::{DataSetSequence, PrimitiveValue};
    use dicom_core::{DataElement, VR};
    use dicom_dictionary_std::uids;
    use dicom_object::InMemDicomObject;

    /// Part 10 bytes (Explicit VR Little Endian) whose Referenced Image
    /// Sequence is nested `depth` levels deep.
    fn nested_part10(depth: usize) -> Vec<u8> {
        let mut obj = InMemDicomObject::from_element_iter([DataElement::new(
            tags::SOP_INSTANCE_UID,
            VR::UI,
            PrimitiveValue::from("1.2.3"),
        )]);
        for _ in 0..depth {
            obj = InMemDicomObject::from_element_iter([DataElement::new(
                tags::REFERENCED_IMAGE_SEQUENCE,
                VR::SQ,
                DataSetSequence::from(vec![obj]),
            )]);
        }
        let obj = InMemDicomObject::from_element_iter([
            DataElement::new(
                tags::SOP_CLASS_UID,
                VR::UI,
                PrimitiveValue::from(uids::RT_STRUCTURE_SET_STORAGE),
            ),
            DataElement::new(
                tags::SOP_INSTANCE_UID,
                VR::UI,
                PrimitiveValue::from("1.2.3.4"),
            ),
            DataElement::new(
                tags::REFERENCED_IMAGE_SEQUENCE,
                VR::SQ,
                DataSetSequence::from(vec![obj]),
            ),
        ]);
        let file = obj
            .with_meta(
                crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN)
                    .media_storage_sop_class_uid(uids::RT_STRUCTURE_SET_STORAGE)
                    .media_storage_sop_instance_uid("1.2.3.4"),
            )
            .unwrap();
        let mut bytes = Vec::new();
        file.write_all(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn shallow_files_pass_and_still_parse() {
        let bytes = nested_part10(3);
        assert_eq!(check_part10_depth(&bytes, MAX_SEQUENCE_DEPTH), Ok(()));
        // The guard did not reject a file the real parser accepts.
        assert!(dicom_object::from_reader(&bytes[..]).is_ok());
    }

    #[test]
    fn deeply_nested_files_are_refused() {
        // Just past the cap: deep enough that the guard rejects it, shallow
        // enough that building the fixture with the recursive encoder does not
        // itself overflow. Rejecting it also proves the meta + transfer-syntax
        // + token path runs (a broken path would return Ok here).
        let bytes = nested_part10(MAX_SEQUENCE_DEPTH + 16);
        assert_eq!(
            check_part10_depth(&bytes, MAX_SEQUENCE_DEPTH),
            Err(DepthError::TooDeep(MAX_SEQUENCE_DEPTH))
        );
        // A shallow file is rejected by a smaller cap and accepted by a larger
        // one, so the counting is neither too eager nor too lax.
        let shallow = nested_part10(8);
        assert!(check_part10_depth(&shallow, 4).is_err());
        assert!(check_part10_depth(&shallow, 32).is_ok());
    }

    #[test]
    fn lengths_past_the_end_are_refused_before_parsing() {
        let bytes = nested_part10(3);
        // The VR of the meta's Media Storage SOP Class UID (at 158 + 4): an
        // unknown one, which the meta reader takes for a huge length.
        let mut bad_vr = bytes.clone();
        bad_vr[162] ^= 0xff;
        assert_eq!(
            check_part10_depth(&bad_vr, MAX_SEQUENCE_DEPTH),
            Err(DepthError::PastEnd)
        );
        // A meta length past the end.
        let mut long_meta = bytes.clone();
        long_meta[164] = 0xff;
        long_meta[165] = 0xff;
        assert_eq!(
            check_part10_depth(&long_meta, MAX_SEQUENCE_DEPTH),
            Err(DepthError::PastEnd)
        );
        // A data set element (the last one, a UI) whose 4-byte length says
        // gigabytes: its VR turned to UN.
        let sop_uid = b"\x08\x00\x18\x00UI";
        let at = bytes
            .windows(sop_uid.len())
            .rposition(|w| w == sop_uid)
            .unwrap();
        let mut long_value = bytes.clone();
        long_value[at + 4..at + 6].copy_from_slice(b"UN");
        assert_eq!(
            check_part10_depth(&long_value, MAX_SEQUENCE_DEPTH),
            Err(DepthError::PastEnd)
        );
        assert_eq!(check_part10_depth(&bytes, MAX_SEQUENCE_DEPTH), Ok(()));
    }

    /// `nested_part10(1)` with a Pixel Data (OB, `n` bytes) at its end.
    fn with_pixel_data(n: usize) -> Vec<u8> {
        let mut obj = dicom_object::from_reader(&nested_part10(1)[128..]).unwrap();
        obj.put(DataElement::new(
            tags::PIXEL_DATA,
            VR::OB,
            PrimitiveValue::from(vec![7u8; n]),
        ));
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn a_file_truncated_inside_its_pixel_data_keeps_a_readable_header() {
        let whole = with_pixel_data(64 * 1024);
        assert_eq!(check_part10_depth(&whole, MAX_SEQUENCE_DEPTH), Ok(()));
        assert_eq!(check_part10_header(&whole, MAX_SEQUENCE_DEPTH), Ok(()));
        // Cut 16 bytes into the Pixel Data value: shorter than its length.
        let header = whole.len() - 64 * 1024;
        let cut = &whole[..header + 16];
        // A full parse would allocate the whole value, then fail: refused.
        assert_eq!(
            check_part10_depth(cut, MAX_SEQUENCE_DEPTH),
            Err(DepthError::PastEnd)
        );
        assert!(dicom_object::from_reader(&cut[128..]).is_err());
        // A reader stopping at the Pixel Data reads the header.
        assert_eq!(check_part10_header(cut, MAX_SEQUENCE_DEPTH), Ok(()));
        let obj = dicom_object::OpenFileOptions::new()
            .read_until(tags::PIXEL_DATA)
            .from_reader(&cut[128..])
            .unwrap();
        assert!(obj.element(tags::REFERENCED_IMAGE_SEQUENCE).is_ok());
        // The guard still holds before the Pixel Data.
        let sop_uid = b"\x08\x00\x18\x00UI";
        let at = cut
            .windows(sop_uid.len())
            .rposition(|w| w == sop_uid)
            .unwrap();
        let mut long_value = cut.to_vec();
        long_value[at + 4..at + 6].copy_from_slice(b"UN");
        assert_eq!(
            check_part10_header(&long_value, MAX_SEQUENCE_DEPTH),
            Err(DepthError::PastEnd)
        );
    }

    #[test]
    fn unparseable_bytes_are_left_to_the_real_parser() {
        assert_eq!(
            check_part10_depth(b"not a dicom file", MAX_SEQUENCE_DEPTH),
            Ok(())
        );
        assert_eq!(check_part10_depth(&[], MAX_SEQUENCE_DEPTH), Ok(()));
    }
}
