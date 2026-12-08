//! Compact binary form of a segmentation labelmap, for the local reading
//! draft kept in the browser: one run-length coding per written slice, so a
//! small body in a large volume costs a few kilobytes.
//!
//! Layout (integers little-endian): `b"OXDR"`, version `u8`, `cols`, `rows`,
//! `slices`, slice count (`u32` each), then for each slice its index `u32`,
//! its byte length `u32` and its runs, each `(value u8, length u32)`.
//! Decoding never panics on hostile bytes and sizes every buffer from
//! checked `u64` arithmetic before allocating.

use std::collections::BTreeSet;
use std::fmt;

use crate::seg::Labelmap;

pub const DRAFT_FORMAT_VERSION: u8 = 1;

/// Largest `cols × rows × slices` a draft may declare.
pub const MAX_DRAFT_VOXELS: u64 = 1 << 32;

/// Most slices a draft may declare (bounds the per-slice bookkeeping).
const MAX_DRAFT_SLICES: u32 = 1 << 20;

const MAGIC: &[u8; 4] = b"OXDR";
const RUN_BYTES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftError {
    Magic,
    Version(u8),
    Truncated,
    TooLarge,
    SliceOutOfRange(u32),
    RunsMismatch(u32),
    DuplicateSlice(u32),
}

impl fmt::Display for DraftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DraftError::Magic => write!(f, "not a draft"),
            DraftError::Version(v) => write!(f, "unknown draft version {v}"),
            DraftError::Truncated => write!(f, "truncated draft"),
            DraftError::TooLarge => write!(f, "draft too large"),
            DraftError::SliceOutOfRange(k) => write!(f, "slice {k} out of range"),
            DraftError::RunsMismatch(k) => write!(f, "runs of slice {k} do not fill it"),
            DraftError::DuplicateSlice(k) => write!(f, "slice {k} given twice"),
        }
    }
}

impl std::error::Error for DraftError {}

/// Run-length coding of one slice: `(value, length u32 LE)` runs.
pub fn encode_slice(pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut iter = pixels.iter().copied();
    let Some(mut value) = iter.next() else {
        return out;
    };
    let mut len: u32 = 1;
    for v in iter {
        if v == value && len < u32::MAX {
            len += 1;
        } else {
            out.push(value);
            out.extend_from_slice(&len.to_le_bytes());
            value = v;
            len = 1;
        }
    }
    out.push(value);
    out.extend_from_slice(&len.to_le_bytes());
    out
}

/// The whole record from the coded slices `(index, encode_slice bytes)`.
pub fn assemble(cols: u32, rows: u32, slices: u32, encoded: &[(u32, &[u8])]) -> Vec<u8> {
    let body: usize = encoded.iter().map(|(_, b)| 8 + b.len()).sum();
    let mut out = Vec::with_capacity(21 + body);
    out.extend_from_slice(MAGIC);
    out.push(DRAFT_FORMAT_VERSION);
    for n in [cols, rows, slices, encoded.len() as u32] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    for (k, bytes) in encoded {
        out.extend_from_slice(&k.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    out
}

struct Cursor<'a> {
    bytes: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DraftError> {
        if n > self.bytes.len() {
            return Err(DraftError::Truncated);
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, DraftError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// Read a record made by [`assemble`].
pub fn decode_labelmap(bytes: &[u8]) -> Result<Labelmap, DraftError> {
    let mut cur = Cursor { bytes };
    if cur.take(4).map_err(|_| DraftError::Magic)? != MAGIC {
        return Err(DraftError::Magic);
    }
    let version = cur.take(1)?[0];
    if version != DRAFT_FORMAT_VERSION {
        return Err(DraftError::Version(version));
    }
    let (cols, rows, slices) = (cur.u32()?, cur.u32()?, cur.u32()?);
    let count = cur.u32()?;

    let per_slice = u64::from(cols) * u64::from(rows);
    let voxels = per_slice
        .max(1)
        .checked_mul(u64::from(slices))
        .ok_or(DraftError::TooLarge)?;
    if voxels > MAX_DRAFT_VOXELS || slices > MAX_DRAFT_SLICES {
        return Err(DraftError::TooLarge);
    }
    let per_slice_len = usize::try_from(per_slice).map_err(|_| DraftError::TooLarge)?;
    // A slice coded at least once needs 8 header bytes: bound the count by the input.
    if u64::from(count) > u64::from(slices) || count as usize > cur.bytes.len() / 8 {
        return Err(if count > slices {
            DraftError::TooLarge
        } else {
            DraftError::Truncated
        });
    }
    let total = per_slice
        .checked_mul(u64::from(count))
        .and_then(|t| usize::try_from(t).ok())
        .ok_or(DraftError::TooLarge)?;

    let mut seen = BTreeSet::new();
    let mut indices = Vec::with_capacity(count as usize);
    let mut pixels: Vec<u8> = Vec::new();
    pixels
        .try_reserve_exact(total)
        .map_err(|_| DraftError::TooLarge)?;
    for _ in 0..count {
        let k = cur.u32()?;
        let len = cur.u32()? as usize;
        let runs = cur.take(len)?;
        if k >= slices {
            return Err(DraftError::SliceOutOfRange(k));
        }
        if !seen.insert(k) {
            return Err(DraftError::DuplicateSlice(k));
        }
        let (pairs, rest) = runs.as_chunks::<RUN_BYTES>();
        if !rest.is_empty() {
            return Err(DraftError::RunsMismatch(k));
        }
        let length = |run: &[u8; RUN_BYTES]| u32::from_le_bytes([run[1], run[2], run[3], run[4]]);
        let mut sum: u64 = 0;
        for run in pairs {
            sum += u64::from(length(run));
            if sum > per_slice {
                return Err(DraftError::RunsMismatch(k));
            }
        }
        if sum != per_slice {
            return Err(DraftError::RunsMismatch(k));
        }
        for run in pairs {
            pixels.resize(pixels.len() + length(run) as usize, run[0]);
        }
        indices.push(k);
    }
    debug_assert_eq!(pixels.len(), indices.len() * per_slice_len);
    Labelmap::from_parts(
        cols as usize,
        rows as usize,
        slices as usize,
        &indices,
        &pixels,
    )
    .ok_or(DraftError::TooLarge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotation::{Annotation, AnnotationKind};
    use crate::geometry::Vec3;
    use crate::questionnaire::Answers;
    use crate::seg::Code;

    fn record(map: &Labelmap, ks: &[u32]) -> Vec<u8> {
        let encoded: Vec<(u32, Vec<u8>)> = ks
            .iter()
            .map(|&k| (k, encode_slice(map.slice(k as usize))))
            .collect();
        let refs: Vec<(u32, &[u8])> = encoded.iter().map(|(k, b)| (*k, b.as_slice())).collect();
        assemble(map.cols as u32, map.rows as u32, map.slices as u32, &refs)
    }

    #[test]
    fn roundtrip_keeps_every_voxel() {
        let mut map = Labelmap::new(64, 48, 10);
        for c in 10..20 {
            for r in 5..30 {
                map.set(c, r, 3, 2);
            }
        }
        map.set(63, 47, 9, 255);
        let back = decode_labelmap(&record(&map, &[3, 9])).unwrap();
        assert_eq!(back, map);
        assert_eq!(back.allocated_slices(), 2);
    }

    #[test]
    fn empty_labelmap_roundtrips() {
        let map = Labelmap::new(8, 8, 4);
        let back = decode_labelmap(&record(&map, &[])).unwrap();
        assert_eq!(back, map);
        assert_eq!(back.allocated_slices(), 0);
    }

    #[test]
    fn a_sparse_body_compresses_well() {
        let (n, slices) = (512usize, 300usize);
        let mut map = Labelmap::new(n, n, slices);
        let (cx, cy, cz) = (256i32, 256i32, 150i32);
        let mut touched = Vec::new();
        for z in 110..=190 {
            for y in 216..=296 {
                for x in 216..=296 {
                    let d = (x - cx).pow(2) + (y - cy).pow(2) + (z - cz).pow(2);
                    if d <= 1600 {
                        map.set(x as usize, y as usize, z as usize, 1);
                    }
                }
            }
            touched.push(z as u32);
        }
        let bytes = record(&map, &touched);
        assert!(bytes.len() < n * n * slices / 100, "{} bytes", bytes.len());
        assert_eq!(decode_labelmap(&bytes).unwrap(), map);
    }

    #[test]
    fn decode_refuses_bad_magic_and_unknown_version() {
        let valid = record(&Labelmap::new(2, 2, 1), &[]);
        let mut bad = valid.clone();
        bad[..4].copy_from_slice(b"XXXX");
        assert_eq!(decode_labelmap(&bad), Err(DraftError::Magic));
        let mut v2 = valid;
        v2[4] = 2;
        assert_eq!(decode_labelmap(&v2), Err(DraftError::Version(2)));
    }

    #[test]
    fn decode_refuses_truncated_input() {
        let mut map = Labelmap::new(6, 5, 3);
        map.set(1, 1, 0, 4);
        map.set(2, 3, 2, 7);
        let bytes = record(&map, &[0, 2]);
        for len in 0..bytes.len() {
            assert!(decode_labelmap(&bytes[..len]).is_err(), "length {len}");
        }
        assert!(decode_labelmap(&bytes).is_ok());
    }

    #[test]
    fn decode_refuses_runs_past_the_slice() {
        let mut runs = vec![1u8];
        runs.extend_from_slice(&(2u32 * 2 + 1).to_le_bytes());
        let bytes = assemble(2, 2, 1, &[(0, &runs)]);
        assert_eq!(decode_labelmap(&bytes), Err(DraftError::RunsMismatch(0)));
        let mut short = vec![1u8];
        short.extend_from_slice(&3u32.to_le_bytes());
        let bytes = assemble(2, 2, 1, &[(0, &short)]);
        assert_eq!(decode_labelmap(&bytes), Err(DraftError::RunsMismatch(0)));
    }

    #[test]
    fn decode_refuses_out_of_range_duplicate_and_huge() {
        let runs = encode_slice(&[0, 0, 1, 1]);
        let bytes = assemble(2, 2, 2, &[(2, &runs)]);
        assert_eq!(decode_labelmap(&bytes), Err(DraftError::SliceOutOfRange(2)));
        let bytes = assemble(2, 2, 2, &[(1, &runs), (1, &runs)]);
        assert_eq!(decode_labelmap(&bytes), Err(DraftError::DuplicateSlice(1)));
        let bytes = assemble(u32::MAX, u32::MAX, u32::MAX, &[]);
        assert_eq!(decode_labelmap(&bytes), Err(DraftError::TooLarge));
        let bytes = assemble(0, 0, u32::MAX, &[]);
        assert_eq!(decode_labelmap(&bytes), Err(DraftError::TooLarge));
    }

    #[test]
    fn annotation_and_answers_roundtrip_through_json() {
        let annotation = Annotation {
            id: 4,
            kind: AnnotationKind::Length,
            series_uid: "1.2".into(),
            sop_uid: "1.2.3".into(),
            frame: 1,
            slice: 7,
            points: vec![Vec3::new(1.0, 2.0, 3.0), Vec3::new(4.0, 5.0, 6.0)],
            label: "nodule".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&annotation).unwrap();
        assert_eq!(
            serde_json::from_str::<Annotation>(&json).unwrap(),
            annotation
        );

        // With its study (BF-06).
        let in_prior = Annotation {
            study_uid: Some("1.2.9".into()),
            ..annotation.clone()
        };
        let json = serde_json::to_string(&in_prior).unwrap();
        assert!(json.contains(r#""study_uid":"1.2.9""#), "{json}");
        assert_eq!(serde_json::from_str::<Annotation>(&json).unwrap(), in_prior);

        // Read back with its MPR plane and tracking UID.
        let mpr = Annotation {
            series_uid: "mpr:Coronal:1.2".into(),
            tracking_uid: Some("2.25.7".into()),
            mpr_plane: Some(crate::annotation::MprPlaneRef {
                base_series_uid: "1.2".into(),
                plane_name: "Coronal".into(),
                normal: Vec3::new(0.0, 1.0, 0.0),
                right: Vec3::new(1.0, 0.0, 0.0),
                down: Vec3::new(0.0, 0.0, -1.0),
            }),
            ..annotation.clone()
        };
        let json = serde_json::to_string(&mpr).unwrap();
        assert_eq!(serde_json::from_str::<Annotation>(&json).unwrap(), mpr);

        let mut answers = Answers::default();
        answers
            .choices
            .insert("q".into(), Code::new("1", "SCT", "yes"));
        answers.comment = "ok".into();
        let json = serde_json::to_string(&answers).unwrap();
        assert_eq!(serde_json::from_str::<Answers>(&json).unwrap(), answers);
    }

    #[test]
    fn a_draft_annotation_without_the_later_fields_still_reads() {
        // As written before tracking UIDs and MPR planes were kept.
        let json = r#"{"id":3,"kind":"Length","series_uid":"mpr:Coronal:1.2","sop_uid":"1.2.3.mpr.Coronal.128","frame":1,"slice":128,"points":[{"x":-20.0,"y":0.0,"z":63.0},{"x":20.0,"y":0.0,"z":63.0}],"label":""}"#;
        let a: Annotation = serde_json::from_str(json).unwrap();
        assert_eq!((a.id, a.slice, a.points.len()), (3, 128, 2));
        assert_eq!(
            (a.tracking_uid, a.mpr_plane, a.unplaced, a.study_uid),
            (None, None, None, None)
        );
        // And the new fields are not written while unset: older readers
        // see the same JSON.
        let back = serde_json::to_string(&Annotation {
            label: String::new(),
            ..serde_json::from_str(json).unwrap()
        })
        .unwrap();
        assert!(
            !back.contains("tracking_uid")
                && !back.contains("mpr_plane")
                && !back.contains("study_uid"),
            "{back}"
        );
    }
}
