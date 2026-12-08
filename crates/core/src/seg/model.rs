//! Segments and labelmaps.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// A coded concept (code value, coding scheme designator, code meaning).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Code {
    pub value: String,
    pub scheme: String,
    pub meaning: String,
}

impl Code {
    pub fn new(value: &str, scheme: &str, meaning: &str) -> Code {
        Code {
            value: value.into(),
            scheme: scheme.into(),
            meaning: meaning.into(),
        }
    }

    /// SNOMED CT "Tissue", the default category and type of new segments.
    pub fn tissue() -> Code {
        Code::new("85756007", "SCT", "Tissue")
    }

    /// The code as a SEG or SR written by this crate gives it back: value
    /// and scheme are SH (16 characters), meaning LO (64), so a configured
    /// `ParadimLungScreening2025` scheme comes back `ParadimLungScree`.
    pub fn as_stored(&self) -> Code {
        use super::encode::single_value;
        Code {
            value: single_value(&self.value, 16),
            scheme: single_value(&self.scheme, 16),
            meaning: single_value(&self.meaning, 64),
        }
    }
}

/// Segment Algorithm Type (0062,0008).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AlgorithmType {
    #[default]
    Manual,
    SemiAutomatic,
    Automatic,
}

impl AlgorithmType {
    pub fn as_dicom(&self) -> &'static str {
        match self {
            AlgorithmType::Manual => "MANUAL",
            AlgorithmType::SemiAutomatic => "SEMIAUTOMATIC",
            AlgorithmType::Automatic => "AUTOMATIC",
        }
    }

    pub fn parse(value: &str) -> AlgorithmType {
        match value.trim() {
            "AUTOMATIC" => AlgorithmType::Automatic,
            "SEMIAUTOMATIC" => AlgorithmType::SemiAutomatic,
            _ => AlgorithmType::Manual,
        }
    }
}

/// Display colours given to new segments, in turn.
pub const SEGMENT_COLORS: [[u8; 3]; 8] = [
    [0xE6, 0x19, 0x4B],
    [0x3C, 0xB4, 0x4B],
    [0x43, 0x63, 0xD8],
    [0xF5, 0x82, 0x31],
    [0x91, 0x1E, 0xB4],
    [0x46, 0xF0, 0xF0],
    [0xF0, 0x32, 0xE6],
    [0xBC, 0xF6, 0x0C],
];

/// Tracking ID (LO) and Tracking UID (UI) of a segment: what ties it, from
/// one SEG to another, to the same finding (PS3.3 C.8.20.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracking {
    pub id: String,
    pub uid: String,
}

/// One segment: its label value in the labelmap and its description.
/// Everything past `locked` is what a SEG says of the segment besides its
/// label and codes; all of it is optional and absent from older drafts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// Label value in the labelmap and DICOM Segment Number (1–255).
    pub number: u8,
    pub label: String,
    pub color: [u8; 3],
    pub category: Code,
    pub kind: Code,
    pub algorithm: AlgorithmType,
    pub visible: bool,
    pub locked: bool,
    /// Segmented Property Type Modifier Code Sequence: the laterality
    /// (Left, Right…) of `kind`.
    #[serde(default)]
    pub type_modifiers: Vec<Code>,
    /// Anatomic Region Sequence and its modifiers.
    #[serde(default)]
    pub anatomic_region: Option<Code>,
    #[serde(default)]
    pub anatomic_region_modifiers: Vec<Code>,
    /// Segment Algorithm Name (LO): the model or program that made it.
    #[serde(default)]
    pub algorithm_name: Option<String>,
    #[serde(default)]
    pub tracking: Option<Tracking>,
}

impl Segment {
    pub fn new(number: u8) -> Segment {
        Segment {
            number,
            label: format!("Segment {number}"),
            color: SEGMENT_COLORS[(usize::from(number.max(1)) - 1) % SEGMENT_COLORS.len()],
            category: Code::tissue(),
            kind: Code::tissue(),
            algorithm: AlgorithmType::Manual,
            visible: true,
            locked: false,
            type_modifiers: Vec::new(),
            anatomic_region: None,
            anatomic_region_modifiers: Vec::new(),
            algorithm_name: None,
            tracking: None,
        }
    }
}

/// How the pixels of a DICOM SEG say which segment a pixel is in
/// (Segmentation Type, PS3.3 C.8.20.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SegmentationType {
    /// One bit per pixel: in the segment or not.
    #[default]
    Binary,
    /// One byte per pixel, `0..=max`: the fraction of the pixel in the
    /// segment (Maximum Fractional Value `max`, at most 255).
    Fractional { kind: FractionalType, max: u8 },
}

/// Segmentation Fractional Type: what the fraction of a pixel means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FractionalType {
    /// The probability that the pixel is in the segment.
    Probability,
    /// The part of the pixel the segment occupies.
    Occupancy,
}

impl FractionalType {
    pub fn as_dicom(&self) -> &'static str {
        match self {
            FractionalType::Probability => "PROBABILITY",
            FractionalType::Occupancy => "OCCUPANCY",
        }
    }

    /// `PROBABILITY` unless `OCCUPANCY`.
    pub fn parse(value: &str) -> FractionalType {
        match value.trim() {
            "OCCUPANCY" => FractionalType::Occupancy,
            _ => FractionalType::Probability,
        }
    }
}

/// Fraction stored for a fully covered pixel in a fraction map: maps hold
/// `fraction × 255`, whatever the SEG's Maximum Fractional Value.
pub const FULL_FRACTION: u8 = 255;

/// Smallest stored fraction of a pixel counted in its segment when a
/// fractional segmentation must be read as binary: half of
/// [`FULL_FRACTION`] (`128 / 255`; half the Maximum Fractional Value, rounded
/// up, gives the same stored fraction).
pub const HALF_FRACTION: u8 = 128;

/// One layer of a segmentation: segments that never overlap, so that one
/// label per pixel holds them (a multi-class segmentation). A multi-label
/// segmentation — segments that overlap — is several layers.
/// `fractions`, for a fractional segmentation, gives each labelled pixel
/// its fraction (`fraction × 255`, see [`FULL_FRACTION`]); `None`: binary.
/// A decoded fractional layer labels every pixel of non-zero fraction: how
/// much of it counts is a display choice ([`HALF_FRACTION`] read as binary).
#[derive(Debug, Clone, PartialEq)]
pub struct SegLayer {
    pub map: Labelmap,
    pub segments: Vec<Segment>,
    pub fractions: Option<Labelmap>,
}

/// A layer to encode, borrowed (see [`SegLayer`]).
#[derive(Debug, Clone, Copy)]
pub struct SegLayerRef<'a> {
    pub map: &'a Labelmap,
    pub segments: &'a [Segment],
    pub fractions: Option<&'a Labelmap>,
}

impl SegLayer {
    pub fn as_ref(&self) -> SegLayerRef<'_> {
        SegLayerRef {
            map: &self.map,
            segments: &self.segments,
            fractions: self.fractions.as_ref(),
        }
    }
}

/// Last value given by [`next_stamp`]: one counter for the whole process.
static NEXT_STAMP: AtomicU64 = AtomicU64::new(0);

/// A write stamp newer than every one given before, by any labelmap: the
/// slices of a labelmap written after a call have a larger stamp than the
/// value it returned (see [`Labelmap::stamped_since`]), even when the
/// labelmap was made afterwards to replace another one.
pub fn next_stamp() -> u64 {
    NEXT_STAMP.fetch_add(1, Ordering::Relaxed) + 1
}

/// Segment labels of every pixel of a stack: `0` is background, other
/// values are segment numbers. Slices are row-major and only allocated once
/// written to, so an untouched segmentation of a large series costs nothing.
/// Each slice keeps the [`next_stamp`] of its last write (made, or reached
/// mutably), so that what changed since a moment can be found again; the
/// stamps are not compared by `==` and a clone keeps them.
#[derive(Debug, Clone)]
pub struct Labelmap {
    pub cols: usize,
    pub rows: usize,
    pub slices: usize,
    data: Vec<Option<Box<[u8]>>>,
    /// Write stamp of each slice: every slice of a new labelmap has the one
    /// taken when it was made.
    stamps: Vec<u64>,
    /// Shared all-background slice returned for unallocated slices, made
    /// on first read: a labelmap that is never looked at costs nothing.
    zeros: OnceLock<Box<[u8]>>,
}

impl PartialEq for Labelmap {
    fn eq(&self, other: &Self) -> bool {
        (self.cols, self.rows, self.slices) == (other.cols, other.rows, other.slices)
            && (0..self.slices).all(|k| self.slice(k) == other.slice(k))
    }
}

impl Eq for Labelmap {}

impl Labelmap {
    pub fn new(cols: usize, rows: usize, slices: usize) -> Labelmap {
        Labelmap {
            cols,
            rows,
            slices,
            data: vec![None; slices],
            stamps: vec![next_stamp(); slices],
            zeros: OnceLock::new(),
        }
    }

    /// Pixels of one slice.
    fn slice_len(&self) -> usize {
        self.cols * self.rows
    }

    pub fn get(&self, col: usize, row: usize, slice: usize) -> u8 {
        self.slice(slice)[row * self.cols + col]
    }

    pub fn set(&mut self, col: usize, row: usize, slice: usize, label: u8) {
        if label == 0 && self.data[slice].is_none() {
            return;
        }
        let cols = self.cols;
        self.slice_mut(slice)[row * cols + col] = label;
    }

    pub fn slice(&self, slice: usize) -> &[u8] {
        self.data[slice].as_deref().unwrap_or_else(|| {
            self.zeros
                .get_or_init(|| vec![0; self.slice_len()].into_boxed_slice())
                .as_ref()
        })
    }

    /// Mutable slice, allocated on first use; stamps it (every write to a
    /// slice goes through here, or through [`Self::clear_label`]).
    pub fn slice_mut(&mut self, slice: usize) -> &mut [u8] {
        let len = self.slice_len();
        self.stamps[slice] = next_stamp();
        self.data[slice].get_or_insert_with(|| vec![0; len].into_boxed_slice())
    }

    /// Write stamp of one slice: the [`next_stamp`] of its last write, or of
    /// the labelmap's making.
    pub fn stamp(&self, slice: usize) -> u64 {
        self.stamps[slice]
    }

    /// Slices written since `after` (a [`next_stamp`] value, or a stamp
    /// read before), in order.
    pub fn stamped_since(&self, after: u64) -> Vec<usize> {
        let newer = self.stamps.iter().enumerate().filter(|&(_, &s)| s > after);
        newer.map(|(k, _)| k).collect()
    }

    /// Makes `data` (one slice of pixels) the slice's memory, without a
    /// copy; stamps it.
    pub(crate) fn put_slice(&mut self, slice: usize, data: Box<[u8]>) {
        debug_assert_eq!(data.len(), self.slice_len());
        self.stamps[slice] = next_stamp();
        self.data[slice] = Some(data);
    }

    pub fn replace_slice(&mut self, slice: usize, data: &[u8]) {
        if self.data[slice].is_none() && data.iter().all(|&v| v == 0) {
            return;
        }
        self.slice_mut(slice).copy_from_slice(data);
    }

    fn allocated(&self) -> impl Iterator<Item = &[u8]> {
        self.data.iter().flatten().map(|s| &s[..])
    }

    /// The slices written to, by index, and their pixels one after the
    /// other: what [`Labelmap::from_parts`] needs, without the untouched
    /// slices (to send a labelmap between threads).
    pub fn to_parts(&self) -> (Vec<u32>, Vec<u8>) {
        let mut indices = Vec::new();
        let mut pixels = Vec::new();
        for (k, slice) in self.data.iter().enumerate() {
            if let Some(slice) = slice {
                indices.push(k as u32);
                pixels.extend_from_slice(slice);
            }
        }
        (indices, pixels)
    }

    /// A labelmap of `slices` slices from [`Labelmap::to_parts`]; `None` when
    /// the pixels do not fill the listed slices or a slice is out of range.
    /// New, as [`Labelmap::new`]: every slice has the stamp taken when made.
    pub fn from_parts(
        cols: usize,
        rows: usize,
        slices: usize,
        indices: &[u32],
        pixels: &[u8],
    ) -> Option<Labelmap> {
        let per_slice = cols * rows;
        if pixels.len() != indices.len() * per_slice {
            return None;
        }
        let mut map = Labelmap::new(cols, rows, slices);
        for (&k, slice) in indices.iter().zip(pixels.chunks_exact(per_slice.max(1))) {
            let k = usize::try_from(k).ok().filter(|&k| k < slices)?;
            map.data[k] = Some(slice.to_vec().into_boxed_slice());
        }
        Some(map)
    }

    /// Number of pixels with `label`.
    pub fn count(&self, label: u8) -> usize {
        if label == 0 {
            return self.cols * self.rows * self.slices - self.labelled();
        }
        self.allocated()
            .map(|s| s.iter().filter(|&&v| v == label).count())
            .sum()
    }

    /// Number of pixels with any segment.
    pub fn labelled(&self) -> usize {
        (0..self.slices).map(|k| self.slice_labelled(k)).sum()
    }

    /// Number of pixels with any segment in one slice.
    pub fn slice_labelled(&self, slice: usize) -> usize {
        self.data[slice]
            .as_ref()
            .map_or(0, |s| s.iter().filter(|&&v| v != 0).count())
    }

    pub fn slice_has(&self, label: u8, slice: usize) -> bool {
        self.slice(slice).contains(&label)
    }

    /// Lowest slice holding `label`.
    pub fn first_slice_with(&self, label: u8) -> Option<usize> {
        (0..self.slices).find(|&k| self.slice_has(label, k))
    }

    /// Whether one slice holds any segment.
    fn slice_is_labelled(&self, slice: usize) -> bool {
        self.data[slice]
            .as_ref()
            .is_some_and(|s| s.iter().any(|&v| v != 0))
    }

    /// Middle one of the slices holding any segment (the lower of the two
    /// middle ones for an even count): always a labelled slice, even when
    /// they are not contiguous.
    pub fn middle_labelled_slice(&self) -> Option<usize> {
        self.middle_slice_where(|k| self.slice_is_labelled(k))
    }

    /// Middle one of the slices holding `label`, chosen as
    /// [`Self::middle_labelled_slice`] does.
    pub fn middle_slice_with(&self, label: u8) -> Option<usize> {
        if label == 0 {
            return None;
        }
        self.middle_slice_where(|k| self.data[k].as_ref().is_some_and(|s| s.contains(&label)))
    }

    fn middle_slice_where(&self, holds: impl Fn(usize) -> bool) -> Option<usize> {
        let slices: Vec<usize> = (0..self.slices).filter(|&k| holds(k)).collect();
        slices.get(slices.len().checked_sub(1)? / 2).copied()
    }

    /// Centre `(col, row)` of the pixels holding any segment in one slice,
    /// in pixel coordinates (pixel centres at integers).
    pub fn slice_centroid(&self, slice: usize) -> Option<(f64, f64)> {
        self.centroid_where(slice, |v| v != 0)
    }

    /// Centre `(col, row)` of the pixels holding `label` in one slice.
    pub fn label_centroid(&self, slice: usize, label: u8) -> Option<(f64, f64)> {
        if label == 0 {
            return None;
        }
        self.centroid_where(slice, |v| v == label)
    }

    fn centroid_where(&self, slice: usize, holds: impl Fn(u8) -> bool) -> Option<(f64, f64)> {
        let data = self.data.get(slice)?.as_ref()?;
        let (mut n, mut cols, mut rows) = (0usize, 0f64, 0f64);
        for (i, _) in data.iter().enumerate().filter(|&(_, &v)| holds(v)) {
            n += 1;
            cols += (i % self.cols) as f64;
            rows += (i / self.cols) as f64;
        }
        (n > 0).then(|| (cols / n as f64, rows / n as f64))
    }

    /// Removes `label` from every slice; stamps the slices that held it.
    pub fn clear_label(&mut self, label: u8) {
        if label == 0 {
            return;
        }
        for (slice, stamp) in self.data.iter_mut().zip(&mut self.stamps) {
            let Some(slice) = slice else {
                continue;
            };
            let mut cleared = false;
            for v in slice.iter_mut().filter(|v| **v == label) {
                *v = 0;
                cleared = true;
            }
            if cleared {
                *stamp = next_stamp();
            }
        }
    }

    /// Whether one slice holds memory (was written to at least once).
    pub fn is_allocated(&self, slice: usize) -> bool {
        self.data.get(slice).is_some_and(|s| s.is_some())
    }

    /// Slices holding memory (written to at least once).
    pub fn allocated_slices(&self) -> usize {
        self.data.iter().filter(|s| s.is_some()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_segments_deserialize_without_the_new_fields() {
        // A draft written before BF-30: no modifiers, region, name nor tracking.
        let old = r#"{"number":2,"label":"Foie","color":[1,2,3],
            "category":{"value":"85756007","scheme":"SCT","meaning":"Tissue"},
            "kind":{"value":"10200004","scheme":"SCT","meaning":"Liver"},
            "algorithm":"Automatic","visible":true,"locked":false}"#;
        let segment: Segment = serde_json::from_str(old).unwrap();
        assert_eq!(
            segment,
            Segment {
                label: "Foie".into(),
                color: [1, 2, 3],
                kind: Code::new("10200004", "SCT", "Liver"),
                algorithm: AlgorithmType::Automatic,
                ..Segment::new(2)
            }
        );
        let json = serde_json::to_string(&segment).unwrap();
        assert_eq!(serde_json::from_str::<Segment>(&json).unwrap(), segment);
    }

    #[test]
    fn a_code_is_stored_clipped_to_its_dicom_lengths() {
        let code = Code::new("107", "ParadimLungScreening2025", "atypical cyst");
        assert_eq!(
            code.as_stored(),
            Code::new("107", "ParadimLungScree", "atypical cyst")
        );
        assert_eq!(Code::tissue().as_stored(), Code::tissue());
    }

    #[test]
    fn labelmap_parts_roundtrip_without_untouched_slices() {
        let mut map = Labelmap::new(3, 2, 5);
        map.set(1, 0, 1, 7);
        map.set(2, 1, 4, 3);
        let (indices, pixels) = map.to_parts();
        assert_eq!(indices, [1, 4]);
        assert_eq!(pixels.len(), 2 * 6);
        let back = Labelmap::from_parts(3, 2, 5, &indices, &pixels).unwrap();
        assert_eq!(back, map);
        assert_eq!(back.to_parts(), (indices.clone(), pixels.clone()));
        // Pixels missing, or a slice out of range: refused.
        assert!(Labelmap::from_parts(3, 2, 5, &indices, &pixels[1..]).is_none());
        assert!(Labelmap::from_parts(3, 2, 4, &indices, &pixels).is_none());
    }

    #[test]
    fn new_segments_cycle_colors_and_use_tissue_codes() {
        let first = Segment::new(1);
        assert_eq!(first.label, "Segment 1");
        assert_eq!(first.color, [0xE6, 0x19, 0x4B]);
        assert_eq!(first.category, Code::tissue());
        assert_eq!(first.kind.value, "85756007");
        assert_eq!(first.algorithm.as_dicom(), "MANUAL");
        assert!(first.visible && !first.locked);
        assert_eq!(Segment::new(9).color, first.color);
        assert_ne!(Segment::new(2).color, first.color);
    }

    #[test]
    fn labelmap_indexing_is_slice_row_col() {
        let mut m = Labelmap::new(4, 3, 2);
        m.set(3, 2, 1, 7);
        assert_eq!(m.get(3, 2, 1), 7);
        assert_eq!(m.slice(1)[2 * 4 + 3], 7);
        assert_eq!(m.slice(0).len(), 12);
        assert!(m.slice(0).iter().all(|&v| v == 0));
    }

    #[test]
    fn count_and_slice_has() {
        let mut m = Labelmap::new(2, 2, 3);
        m.set(0, 0, 0, 1);
        m.set(1, 1, 2, 1);
        m.set(1, 0, 2, 2);
        assert_eq!(m.count(1), 2);
        assert_eq!(m.count(2), 1);
        assert!(m.slice_has(1, 0) && !m.slice_has(1, 1) && m.slice_has(1, 2));
        assert_eq!(m.labelled(), 3);
    }

    #[test]
    fn first_slice_with_finds_the_lowest_slice() {
        let mut m = Labelmap::new(2, 2, 12);
        m.set(0, 0, 9, 2);
        m.set(1, 1, 5, 2);
        assert_eq!(m.first_slice_with(2), Some(5));
        assert_eq!(m.first_slice_with(3), None);
    }

    #[test]
    fn middle_labelled_slice_ignores_allocated_but_empty_slices() {
        let mut m = Labelmap::new(2, 2, 12);
        assert_eq!(m.middle_labelled_slice(), None);
        // Slice 2 allocated, then erased: nothing left on it.
        m.set(0, 0, 2, 1);
        m.set(0, 0, 2, 0);
        m.set(1, 0, 8, 3);
        assert_eq!(m.middle_labelled_slice(), Some(8));
        m.set(0, 1, 6, 1);
        m.set(0, 1, 7, 2);
        assert_eq!(m.middle_labelled_slice(), Some(7));
        // Even count: the lower middle one.
        m.set(0, 0, 11, 1);
        assert_eq!(m.middle_labelled_slice(), Some(7));
    }

    #[test]
    fn middle_labelled_slice_is_labelled_when_slices_are_apart() {
        let mut m = Labelmap::new(1, 1, 40);
        for k in [3, 4, 5, 30, 31] {
            m.set(0, 0, k, 1);
        }
        // Not the middle of the range (17), which holds nothing.
        assert_eq!(m.middle_labelled_slice(), Some(5));
    }

    #[test]
    fn slice_centroid_averages_labelled_pixels() {
        let mut m = Labelmap::new(4, 3, 2);
        assert_eq!(m.slice_centroid(0), None);
        m.set(1, 0, 0, 1);
        m.set(3, 2, 0, 2);
        assert_eq!(m.slice_centroid(0), Some((2.0, 1.0)));
        assert_eq!(m.slice_centroid(1), None);
        assert_eq!(m.slice_centroid(5), None);
    }

    #[test]
    fn middle_slice_with_only_counts_that_label() {
        let mut m = Labelmap::new(2, 1, 20);
        for k in [2, 3, 4] {
            m.set(0, 0, k, 1);
        }
        for k in [10, 15] {
            m.set(1, 0, k, 2);
        }
        assert_eq!(m.middle_labelled_slice(), Some(4));
        assert_eq!(m.middle_slice_with(1), Some(3));
        // Even count: the lower middle one.
        assert_eq!(m.middle_slice_with(2), Some(10));
        assert_eq!(m.middle_slice_with(3), None);
        assert_eq!(m.middle_slice_with(0), None);
    }

    #[test]
    fn label_centroid_averages_that_label_only() {
        let mut m = Labelmap::new(4, 3, 1);
        m.set(0, 0, 0, 1);
        m.set(2, 0, 0, 1);
        m.set(3, 2, 0, 2);
        assert_eq!(m.label_centroid(0, 1), Some((1.0, 0.0)));
        assert_eq!(m.label_centroid(0, 2), Some((3.0, 2.0)));
        assert_eq!(m.label_centroid(0, 3), None);
        assert_eq!(m.label_centroid(0, 0), None);
    }

    #[test]
    fn clear_label_only_touches_that_label() {
        let mut m = Labelmap::new(2, 1, 1);
        m.set(0, 0, 0, 1);
        m.set(1, 0, 0, 2);
        m.clear_label(1);
        assert_eq!(m.slice(0), &[0, 2]);
    }

    #[test]
    fn slices_are_allocated_on_first_write() {
        let mut m = Labelmap::new(512, 512, 100);
        assert_eq!(m.allocated_slices(), 0);
        assert_eq!(m.get(3, 3, 50), 0);
        assert!(m.slice(7).iter().all(|&v| v == 0));
        m.set(1, 1, 10, 2);
        assert_eq!(m.allocated_slices(), 1);
        assert_eq!(m.labelled(), 1);
        assert_eq!(m.slice_labelled(10), 1);
        assert_eq!(Labelmap::new(2, 2, 2), {
            let mut z = Labelmap::new(2, 2, 2);
            z.slice_mut(1);
            z
        });
    }

    #[test]
    fn replace_slice_copies_data() {
        let mut m = Labelmap::new(2, 1, 2);
        m.replace_slice(1, &[3, 4]);
        assert_eq!(m.slice(1), &[3, 4]);
        m.slice_mut(0)[1] = 9;
        assert_eq!(m.get(1, 0, 0), 9);
    }

    #[test]
    fn writes_stamp_their_slice() {
        let mut m = Labelmap::new(2, 1, 6);
        m.set(0, 0, 4, 9);
        let mark = next_stamp();
        let before: Vec<u64> = (0..6).map(|k| m.stamp(k)).collect();
        assert!(before.iter().all(|&s| s < mark));
        // Reads, and writes that change nothing on an untouched slice: no stamp.
        let _ = m.slice(1);
        let _ = m.get(1, 0, 2);
        m.set(0, 0, 3, 0);
        m.replace_slice(5, &[0, 0]);
        assert_eq!((0..6).map(|k| m.stamp(k)).collect::<Vec<_>>(), before);
        assert!(m.stamped_since(mark).is_empty());
        m.set(1, 0, 0, 1);
        m.slice_mut(1)[0] = 2;
        m.replace_slice(2, &[0, 3]);
        assert!([0, 1, 2].iter().all(|&k| m.stamp(k) > mark));
        assert_eq!(m.stamped_since(mark), [0, 1, 2]);
        // Each write takes a newer stamp than the last one.
        let after_set = m.stamp(0);
        m.set(0, 0, 0, 1);
        assert!(m.stamp(0) > after_set);
        // Only the slices that held the label.
        let mark = next_stamp();
        m.clear_label(2);
        assert_eq!(m.stamped_since(mark), [1]);
        assert!(m.stamp(1) > mark && m.stamp(4) < mark);
        // A clone keeps its stamps.
        assert_eq!(
            (0..6).map(|k| m.clone().stamp(k)).collect::<Vec<_>>(),
            (0..6).map(|k| m.stamp(k)).collect::<Vec<_>>()
        );
        // A labelmap from parts: newer than anything before.
        let mark = next_stamp();
        let (indices, pixels) = m.to_parts();
        let back = Labelmap::from_parts(2, 1, 6, &indices, &pixels).unwrap();
        assert_eq!(back.stamped_since(mark), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn stamps_never_go_back_across_labelmaps() {
        let mut first = Labelmap::new(1, 1, 3);
        first.set(0, 0, 2, 1);
        let newest = (0..3).map(|k| first.stamp(k)).max().unwrap();
        // A labelmap made afterwards, e.g. to replace the first one.
        let second = Labelmap::new(1, 1, 3);
        assert!((0..3).all(|k| second.stamp(k) > newest));
        assert_eq!(second.stamped_since(newest), [0, 1, 2]);
    }

    #[test]
    fn stamps_are_not_compared() {
        let mut a = Labelmap::new(2, 1, 2);
        let mut b = Labelmap::new(2, 1, 2);
        a.set(1, 0, 1, 4);
        b.set(1, 0, 1, 4);
        b.set(1, 0, 1, 4);
        assert_ne!(a.stamp(1), b.stamp(1));
        assert_ne!(a.stamp(0), b.stamp(0));
        assert_eq!(a, b);
    }

    #[test]
    fn background_slice_is_made_on_first_read() {
        let mut map = Labelmap::new(3, 2, 2);
        assert!(map.zeros.get().is_none());
        assert_eq!(map.slice(1), &[0u8; 6]);
        assert!(map.zeros.get().is_some());
        map.set(1, 1, 0, 7);
        assert_eq!(map.get(1, 1, 0), 7);
        assert_eq!(map.slice(1), &[0u8; 6]);
    }
}
