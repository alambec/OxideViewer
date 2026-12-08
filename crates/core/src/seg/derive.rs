//! Editable copy of a SEG loaded read-only (BF-30, « Affiner… »): the
//! segments the reader checks, copied voxel for voxel into layers of their
//! own, renumbered from 1 in each layer; what the copy keeps of its source
//! (a [`Derivation`]); which segments have been changed since
//! ([`ChangeTracker`]); what each segment of the copy is said to be at
//! export ([`export_segments`]).
//!
//! The copy runs in steps ([`DeriveJob::step`]) that stop between chunks of
//! [`CHUNK_PIXELS`] pixels, inside a slice when need be, so that the viewer
//! never blocks the page for more than one frame.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::encode::{SegError, SourceSegRef};
use super::layers::assign_by_overlap;
use super::model::{AlgorithmType, Labelmap, SegLayerRef, Segment, Tracking, next_stamp};

/// Pixels read between two looks at the clock by the jobs of this module
/// and of `seg::compare`: a step runs over at most one such chunk past its
/// deadline.
pub const CHUNK_PIXELS: usize = 16 * 1024;

/// Segment Algorithm Name given, at export, to a segment whose source says
/// it was computed (`AUTOMATIC`, `SEMIAUTOMATIC`) without naming what
/// computed it: never this program's name for a model's contour.
pub const UNNAMED_ALGORITHM: &str = "Unknown";

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// What one segment holds in one slice: the FNV-1a (64 bits) of the indices
/// of its voxels in the slice (`row × cols + col`, in raster order, each
/// taken as one 64-bit word), and how many there are. Two fingerprints are
/// equal when the voxels are (the count rules out the collisions of sets of
/// different sizes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint(pub u64, pub u32);

impl Fingerprint {
    pub fn voxels(&self) -> u32 {
        self.1
    }
}

/// Fingerprints of every label of one slice, being read.
#[derive(Debug, Clone)]
struct SliceHashes {
    hash: Vec<u64>,
    count: Vec<u32>,
}

impl SliceHashes {
    fn new() -> SliceHashes {
        SliceHashes {
            hash: vec![FNV_OFFSET; 256],
            count: vec![0; 256],
        }
    }

    #[inline]
    fn add(&mut self, label: u8, pixel: usize) {
        let l = usize::from(label);
        self.hash[l] = (self.hash[l] ^ pixel as u64).wrapping_mul(FNV_PRIME);
        self.count[l] += 1;
    }

    /// The fingerprint of `label` in the slice read, `None` without voxel;
    /// forgets it for the next slice.
    fn take(&mut self, label: u8) -> Option<Fingerprint> {
        let l = usize::from(label);
        let print = (self.count[l] > 0).then(|| Fingerprint(self.hash[l], self.count[l]));
        self.hash[l] = FNV_OFFSET;
        self.count[l] = 0;
        print
    }

    fn reset(&mut self) {
        self.hash.fill(FNV_OFFSET);
        self.count.fill(0);
    }
}

/// A chunk of rows of one slice.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Chunk {
    pub slice: usize,
    /// Pixels of the chunk in the slice: whole rows.
    pub pixels: std::ops::Range<usize>,
    pub first: bool,
    pub last: bool,
}

/// Where a reading of some slices, by chunks of rows, has got to.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scan {
    slices: Vec<usize>,
    at: usize,
    row: usize,
}

impl Scan {
    pub fn new(slices: Vec<usize>) -> Scan {
        Scan {
            slices,
            at: 0,
            row: 0,
        }
    }

    pub fn done(&self) -> bool {
        self.at >= self.slices.len()
    }

    /// Slices read whole, and to read.
    pub fn progress(&self) -> (usize, usize) {
        (self.at.min(self.slices.len()), self.slices.len())
    }

    /// The next rows to read of a slice of `cols × rows` pixels, read in
    /// `layers` labelmaps at once: about [`CHUNK_PIXELS`] pixels in all
    /// (`CHUNK_PIXELS / layers` per labelmap), at least one row, so that a
    /// chunk costs about the same whatever the number of layers.
    pub fn next(&mut self, cols: usize, rows: usize, layers: usize) -> Option<Chunk> {
        let &slice = self.slices.get(self.at)?;
        let per_chunk = (CHUNK_PIXELS / layers.max(1) / cols.max(1)).max(1);
        let start = self.row;
        let end = (start + per_chunk).min(rows);
        let chunk = Chunk {
            slice,
            pixels: start * cols..end * cols,
            first: start == 0,
            last: end >= rows,
        };
        if chunk.last {
            self.at += 1;
            self.row = 0;
        } else {
            self.row = end;
        }
        Some(chunk)
    }
}

/// Whether the source voxel of label `label` at `p` counts: `fractions`
/// (of a FRACTIONAL source) at least `threshold`.
#[inline]
pub(crate) fn counts(fractions: Option<&[u8]>, p: usize, threshold: u8) -> bool {
    fractions.is_none_or(|f| f[p] >= threshold)
}

/// One segment of a derived layer and what it was in the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedSegment {
    /// Its number in the derived layer.
    pub number: u8,
    /// Its DICOM Segment Number in the source SEG.
    pub source_number: u8,
    pub source_algorithm: AlgorithmType,
    pub source_algorithm_name: Option<String>,
    /// Its voxels in the source (after the threshold of a FRACTIONAL
    /// source), slice by slice: only the slices that hold some.
    pub fingerprints: BTreeMap<u32, Fingerprint>,
}

impl DerivedSegment {
    /// Voxels of the segment in the source.
    pub fn source_voxels(&self) -> u64 {
        self.fingerprints
            .values()
            .map(|f| u64::from(f.voxels()))
            .sum()
    }
}

/// What a derived layer keeps of the SEG it was copied from: kept with the
/// layer (reading draft) and used at export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Derivation {
    pub source: SourceSegRef,
    /// Smallest fraction (`× 255`, see `FULL_FRACTION`) of a voxel copied
    /// from a FRACTIONAL source; `None` for a BINARY one.
    pub threshold: Option<u8>,
    pub segments: Vec<DerivedSegment>,
    /// `next_stamp` taken once the copy was written: slices of the derived
    /// labelmap stamped after it may differ from the source. Not kept by a
    /// draft (stamps belong to one process): read back, every slice is
    /// checked again.
    #[serde(skip)]
    pub stamp: u64,
}

impl Derivation {
    /// Drops the derived segment numbered `number`: its link to the source
    /// and its fingerprints. To call when the segment is removed from the
    /// layer, so that a new segment given its number is never taken for it.
    pub fn forget(&mut self, number: u8) {
        self.segments.retain(|d| d.number != number);
    }

    /// The derivation of a layer loaded from SEG `source`, taken as it is
    /// now and kept in place (a workflow making a loaded SEG its edited
    /// layer): each segment derived from itself, its number kept; the
    /// voxels of a FRACTIONAL layer counted from `threshold` (`× 255`, the
    /// display's: those its first edit keeps). Reads every slice at once.
    pub fn of_layer(source: SourceSegRef, layer: SegLayerRef, threshold: u8) -> Derivation {
        let threshold = threshold.max(1);
        let map = layer.map;
        let mut wanted = [false; 256];
        let mut numbers: Vec<u8> = layer
            .segments
            .iter()
            .map(|s| s.number)
            .filter(|&n| n != 0)
            .collect();
        numbers.sort_unstable();
        numbers.dedup();
        for &n in &numbers {
            wanted[usize::from(n)] = true;
        }
        let fractions = layer
            .fractions
            .filter(|f| (f.cols, f.rows, f.slices) == (map.cols, map.rows, map.slices));
        let mut prints: Vec<BTreeMap<u32, Fingerprint>> = vec![BTreeMap::new(); numbers.len()];
        let mut hashes = SliceHashes::new();
        for k in (0..map.slices).filter(|&k| map.is_allocated(k)) {
            let labels = map.slice(k);
            let f = fractions.map(|f| f.slice(k));
            for (p, &v) in labels.iter().enumerate() {
                if v != 0 && wanted[usize::from(v)] && counts(f, p, threshold) {
                    hashes.add(v, p);
                }
            }
            for (i, &n) in numbers.iter().enumerate() {
                if let Some(print) = hashes.take(n) {
                    prints[i].insert(k as u32, print);
                }
            }
        }
        let segments = numbers
            .iter()
            .zip(prints)
            .filter_map(|(&n, fingerprints)| {
                let s = layer.segments.iter().find(|s| s.number == n)?;
                Some(DerivedSegment {
                    number: n,
                    source_number: n,
                    source_algorithm: s.algorithm,
                    source_algorithm_name: s.algorithm_name.clone(),
                    fingerprints,
                })
            })
            .collect();
        Derivation {
            source,
            threshold: fractions.is_some().then_some(threshold),
            segments,
            stamp: next_stamp(),
        }
    }

    /// The derived segment numbered `number` in the layer.
    pub fn segment(&self, number: u8) -> Option<&DerivedSegment> {
        self.segments.iter().find(|d| d.number == number)
    }

    /// Index + 1 in `segments` of each number of the layer, 0 for a number
    /// not derived.
    fn index(&self) -> Vec<u8> {
        let mut index = vec![0u8; 256];
        for (i, d) in self.segments.iter().enumerate().take(255) {
            index[usize::from(d.number)] = i as u8 + 1;
        }
        index
    }
}

/// What to copy.
#[derive(Debug, Clone, PartialEq)]
pub struct DeriveRequest {
    pub source: SourceSegRef,
    /// DICOM Segment Numbers of the segments to copy.
    pub selection: Vec<u8>,
    /// Smallest fraction (`× 255`) of a voxel of a FRACTIONAL source that is
    /// copied (at least 1); unused for a BINARY source.
    pub threshold: u8,
}

/// A derived layer: its labelmap, its segments, its derivation.
#[derive(Debug, Clone)]
pub struct DerivedLayer {
    pub map: Labelmap,
    pub segments: Vec<Segment>,
    pub derivation: Derivation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Finding which selected segments of different layers share a voxel.
    Overlaps,
    Copy,
    Done,
}

/// The copy of a selection of a SEG's segments, in steps.
#[derive(Debug, Clone)]
pub struct DeriveJob {
    source: SourceSegRef,
    cols: usize,
    rows: usize,
    slices: usize,
    threshold: u8,
    fractional: bool,
    /// Source layers holding a selected segment.
    involved: Vec<usize>,
    /// Selected source numbers, increasing, and their segments.
    numbers: Vec<u8>,
    segments: Vec<Segment>,
    selected: Vec<bool>,
    /// Pairs of selected segments sharing a voxel: bit `a × 256 + b`.
    overlaps: Vec<u64>,
    phase: Phase,
    scan: Scan,
    /// Slices read by the passes before the current one.
    passed: usize,
    total: usize,
    /// Slices of the copy pass.
    copy_slices: Vec<usize>,
    /// Derived layer and number (0: not copied) of each source number.
    target: Vec<(usize, u8)>,
    maps: Vec<Labelmap>,
    /// Pixels of the slice being copied, per derived layer, made at its
    /// first voxel.
    buffers: Vec<Option<Box<[u8]>>>,
    hashes: SliceHashes,
    fingerprints: Vec<BTreeMap<u32, Fingerprint>>,
}

impl DeriveJob {
    /// A job copying `request.selection` from `source`: the layers of the
    /// SEG instance as decoded (`decode_seg_layers`), all of them.
    pub fn new(source: &[SegLayerRef], request: DeriveRequest) -> Result<DeriveJob, SegError> {
        let first = source.first().ok_or(SegError::Empty)?;
        let (cols, rows, slices) = (first.map.cols, first.map.rows, first.map.slices);
        let mut numbers = request.selection.clone();
        numbers.sort_unstable();
        numbers.dedup();
        if numbers.is_empty() {
            return Err(SegError::Empty);
        }
        let mut involved = Vec::new();
        let mut segments = Vec::new();
        for &n in &numbers {
            let found = source.iter().enumerate().find_map(|(l, layer)| {
                let s = layer.segments.iter().find(|s| s.number == n)?;
                Some((l, s))
            });
            let Some((l, segment)) = found.filter(|_| n != 0) else {
                return Err(SegError::Unsupported(format!(
                    "segment {n} absent de la SEG source"
                )));
            };
            if !involved.contains(&l) {
                involved.push(l);
            }
            segments.push(segment.clone());
        }
        involved.sort_unstable();
        let mut job = DeriveJob {
            source: request.source,
            cols,
            rows,
            slices,
            threshold: request.threshold.max(1),
            fractional: false,
            involved,
            numbers,
            segments,
            selected: vec![false; 256],
            overlaps: vec![0; 256 * 256 / 64],
            phase: Phase::Overlaps,
            scan: Scan::default(),
            passed: 0,
            total: 0,
            copy_slices: Vec::new(),
            target: vec![(0, 0); 256],
            maps: Vec::new(),
            buffers: Vec::new(),
            hashes: SliceHashes::new(),
            fingerprints: Vec::new(),
        };
        job.check(source)?;
        for &n in &job.numbers {
            job.selected[usize::from(n)] = true;
        }
        job.fractional = job.involved.iter().any(|&l| source[l].fractions.is_some());
        let holding = |k: usize| {
            job.involved
                .iter()
                .filter(|&&l| source[l].map.is_allocated(k))
                .count()
        };
        job.copy_slices = (0..slices).filter(|&k| holding(k) > 0).collect();
        let overlap_slices: Vec<usize> = if job.involved.len() > 1 {
            (0..slices).filter(|&k| holding(k) > 1).collect()
        } else {
            Vec::new()
        };
        job.total = overlap_slices.len() + job.copy_slices.len();
        job.scan = Scan::new(overlap_slices);
        if job.scan.done() {
            job.start_copy();
        }
        Ok(job)
    }

    /// `source` has the layers and sizes the job was made for.
    fn check(&self, source: &[SegLayerRef]) -> Result<(), SegError> {
        let size = (self.cols, self.rows, self.slices);
        let fits = |m: &Labelmap| (m.cols, m.rows, m.slices) == size;
        let ok = self.involved.iter().all(|&l| {
            source
                .get(l)
                .is_some_and(|layer| fits(layer.map) && layer.fractions.is_none_or(fits))
        });
        if ok {
            Ok(())
        } else {
            Err(SegError::Unsupported(
                "couches de la SEG source de tailles différentes".into(),
            ))
        }
    }

    fn overlap(&self, a: u8, b: u8) -> bool {
        let bit = usize::from(a) * 256 + usize::from(b);
        self.overlaps[bit / 64] & (1 << (bit % 64)) != 0
    }

    fn mark_overlap(&mut self, a: u8, b: u8) {
        for bit in [
            usize::from(a) * 256 + usize::from(b),
            usize::from(b) * 256 + usize::from(a),
        ] {
            self.overlaps[bit / 64] |= 1 << (bit % 64);
        }
    }

    /// Spreads the selected segments over the derived layers and starts
    /// copying.
    fn start_copy(&mut self) {
        let layers = assign_by_overlap(&self.numbers, |a, b| self.overlap(a, b));
        let count = layers.iter().max().map_or(0, |&l| l + 1);
        let mut next = vec![0u8; count];
        for (&n, &l) in self.numbers.iter().zip(&layers) {
            next[l] += 1;
            self.target[usize::from(n)] = (l, next[l]);
        }
        self.maps = (0..count)
            .map(|_| Labelmap::new(self.cols, self.rows, self.slices))
            .collect();
        self.buffers = vec![None; count];
        self.fingerprints = vec![BTreeMap::new(); self.numbers.len()];
        self.passed = self.scan.progress().1;
        self.scan = Scan::new(std::mem::take(&mut self.copy_slices));
        self.phase = Phase::Copy;
    }

    /// Works until `out_of_time()` says so, checked after each chunk of
    /// [`CHUNK_PIXELS`] pixels (so at least one chunk per call); `Ok(true)`
    /// once everything is copied. `source`: the same layers as for `new`.
    pub fn step(
        &mut self,
        source: &[SegLayerRef],
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> Result<bool, SegError> {
        if self.phase != Phase::Done {
            self.check(source)?;
        }
        loop {
            match self.phase {
                Phase::Done => return Ok(true),
                Phase::Overlaps => {
                    match self.scan.next(self.cols, self.rows, self.involved.len()) {
                        Some(chunk) => self.overlap_chunk(source, &chunk),
                        None => {
                            self.start_copy();
                            continue;
                        }
                    }
                }
                Phase::Copy => match self.scan.next(self.cols, self.rows, self.involved.len()) {
                    Some(chunk) => self.copy_chunk(source, &chunk),
                    None => {
                        self.phase = Phase::Done;
                        continue;
                    }
                },
            }
            if self.scan.done() && self.phase == Phase::Copy {
                self.phase = Phase::Done;
                return Ok(true);
            }
            if out_of_time() {
                return Ok(false);
            }
        }
    }

    fn overlap_chunk(&mut self, source: &[SegLayerRef], chunk: &Chunk) {
        let k = chunk.slice;
        let layers: Vec<(&[u8], Option<&[u8]>)> = self
            .involved
            .iter()
            .filter(|&&l| source[l].map.is_allocated(k))
            .map(|&l| {
                (
                    source[l].map.slice(k),
                    source[l].fractions.map(|f| f.slice(k)),
                )
            })
            .collect();
        let mut here: Vec<u8> = Vec::with_capacity(layers.len());
        for p in chunk.pixels.clone() {
            here.clear();
            for &(labels, fractions) in &layers {
                let v = labels[p];
                if v != 0 && self.selected[usize::from(v)] && counts(fractions, p, self.threshold) {
                    here.push(v);
                }
            }
            for (i, &a) in here.iter().enumerate() {
                for &b in &here[i + 1..] {
                    if !self.overlap(a, b) {
                        self.mark_overlap(a, b);
                    }
                }
            }
        }
    }

    fn copy_chunk(&mut self, source: &[SegLayerRef], chunk: &Chunk) {
        let k = chunk.slice;
        let len = self.cols * self.rows;
        if chunk.first {
            self.hashes.reset();
        }
        for &l in &self.involved {
            let layer = &source[l];
            if !layer.map.is_allocated(k) {
                continue;
            }
            let labels = &layer.map.slice(k)[chunk.pixels.clone()];
            let fractions = layer.fractions.map(|f| &f.slice(k)[chunk.pixels.clone()]);
            for (i, &v) in labels.iter().enumerate() {
                if v == 0 {
                    continue;
                }
                let (t, n) = self.target[usize::from(v)];
                if n == 0 || !counts(fractions, i, self.threshold) {
                    continue;
                }
                let p = chunk.pixels.start + i;
                self.buffers[t].get_or_insert_with(|| vec![0; len].into_boxed_slice())[p] = n;
                self.hashes.add(v, p);
            }
        }
        if chunk.last {
            for (map, buffer) in self.maps.iter_mut().zip(&mut self.buffers) {
                if let Some(pixels) = buffer.take() {
                    map.put_slice(k, pixels);
                }
            }
            for (i, &n) in self.numbers.iter().enumerate() {
                if let Some(print) = self.hashes.take(n) {
                    self.fingerprints[i].insert(k as u32, print);
                }
            }
        }
    }

    /// Slices read so far and to read in all: one pass over the slices of
    /// the selected segments, after one over those where several of their
    /// layers hold something when they come from several layers (to find
    /// which of them overlap).
    pub fn progress(&self) -> (usize, usize) {
        if self.phase == Phase::Done {
            return (self.total, self.total);
        }
        (self.passed + self.scan.progress().0, self.total)
    }

    /// The derived layers, once [`Self::step`] said it was done; `None`
    /// before. Layers in order: segments taken by increasing source
    /// number, each in the first layer where it overlaps none of the
    /// others (`seg::layers::first_fit`).
    pub fn finish(self) -> Option<Vec<DerivedLayer>> {
        if self.phase != Phase::Done {
            return None;
        }
        let stamp = next_stamp();
        let threshold = self.fractional.then_some(self.threshold);
        let mut layers: Vec<DerivedLayer> = self
            .maps
            .into_iter()
            .map(|map| DerivedLayer {
                map,
                segments: Vec::new(),
                derivation: Derivation {
                    source: self.source.clone(),
                    threshold,
                    segments: Vec::new(),
                    stamp,
                },
            })
            .collect();
        for ((segment, fingerprints), &n) in self
            .segments
            .into_iter()
            .zip(self.fingerprints)
            .zip(&self.numbers)
        {
            let (l, number) = self.target[usize::from(n)];
            let layer = &mut layers[l];
            layer.derivation.segments.push(DerivedSegment {
                number,
                source_number: n,
                source_algorithm: segment.algorithm,
                source_algorithm_name: segment.algorithm_name.clone(),
                fingerprints,
            });
            let tracking = tracking_of(&segment, &self.source);
            layer.segments.push(Segment {
                number,
                visible: true,
                locked: false,
                tracking: Some(tracking),
                ..segment
            });
        }
        Some(layers)
    }
}

/// [`DeriveJob`] run to its end at once.
pub fn derive_layers(
    source: &[SegLayerRef],
    request: DeriveRequest,
) -> Result<Vec<DerivedLayer>, SegError> {
    let mut job = DeriveJob::new(source, request)?;
    while !job.step(source, &mut || false)? {}
    Ok(job.finish().unwrap_or_default())
}

/// Tracking UID of a copied segment whose source has none: the same for the
/// same source instance and segment number (`uid::uid_from_name`) under the
/// root in force when called. Made once, at the derivation, and carried by
/// the derived segment (and its draft): stable from one export to another
/// whatever `uidPrefix` becomes, not recomputed.
pub fn tracking_uid(source_sop_instance_uid: &str, source_number: u8) -> String {
    crate::uid::uid_from_name(&format!(
        "OxideViewer segment tracking\u{0}{source_sop_instance_uid}\u{0}{source_number}"
    ))
}

/// The tracking of a copied segment: its source's, given a UID
/// ([`tracking_uid`]) when it has none valid and its label as ID when it
/// has none.
fn tracking_of(segment: &Segment, source: &SourceSegRef) -> Tracking {
    let (id, uid) = match &segment.tracking {
        Some(t) => (t.id.trim(), t.uid.trim()),
        None => ("", ""),
    };
    let id = match (id, segment.label.trim()) {
        ("", "") => format!("Segment {}", segment.number),
        ("", label) => label.to_string(),
        (id, _) => id.to_string(),
    };
    let uid = if crate::uid::is_valid_uid(uid) {
        uid.to_string()
    } else {
        tracking_uid(&source.sop_instance_uid, segment.number)
    };
    Tracking { id, uid }
}

/// Which segments of a derived layer differ from their source, kept up to
/// date in steps: only the slices written since the last look are read
/// again.
#[derive(Debug, Clone)]
pub struct ChangeTracker {
    /// Slices stamped after this have not been read since.
    checked: u64,
    scan: Scan,
    index: Vec<u8>,
    hashes: SliceHashes,
    /// Slices where each segment (number in the layer) differs.
    differing: BTreeMap<u8, BTreeSet<u32>>,
    read: usize,
}

impl ChangeTracker {
    pub fn new(derivation: &Derivation) -> ChangeTracker {
        ChangeTracker {
            checked: derivation.stamp,
            scan: Scan::default(),
            index: derivation.index(),
            hashes: SliceHashes::new(),
            differing: BTreeMap::new(),
            read: 0,
        }
    }

    /// Reads again the slices of `map` (the derived layer) written since
    /// the last round, until `out_of_time()` says so (after each chunk of
    /// [`CHUNK_PIXELS`] pixels); `true` when up to date. A slice written
    /// during a round is read again by the next one.
    pub fn step(
        &mut self,
        derivation: &Derivation,
        map: &Labelmap,
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> bool {
        // Segments forgotten since (`Derivation::forget`).
        self.differing
            .retain(|&n, _| derivation.segment(n).is_some());
        if self.scan.done() {
            let pending = map.stamped_since(self.checked);
            if pending.is_empty() {
                return true;
            }
            self.checked = next_stamp();
            self.scan = Scan::new(pending);
        }
        while let Some(chunk) = self.scan.next(map.cols, map.rows, 1) {
            self.read_chunk(derivation, map, &chunk);
            if self.scan.done() {
                return true;
            }
            if out_of_time() {
                return false;
            }
        }
        true
    }

    fn read_chunk(&mut self, derivation: &Derivation, map: &Labelmap, chunk: &Chunk) {
        let k = chunk.slice;
        if k >= map.slices {
            // Another labelmap than the round's, smaller: nothing to read.
            return;
        }
        if chunk.first {
            self.hashes.reset();
        }
        if map.is_allocated(k) {
            let labels = &map.slice(k)[chunk.pixels.clone()];
            for (i, &v) in labels.iter().enumerate() {
                if v != 0 && self.index[usize::from(v)] != 0 {
                    self.hashes.add(v, chunk.pixels.start + i);
                }
            }
        }
        if !chunk.last {
            return;
        }
        self.read += 1;
        let slice = k as u32;
        for d in &derivation.segments {
            let now = self.hashes.take(d.number);
            let differing = self.differing.entry(d.number).or_default();
            if now == d.fingerprints.get(&slice).copied() {
                differing.remove(&slice);
            } else {
                differing.insert(slice);
            }
        }
    }

    /// Forgets what was found of `number` (see `Derivation::forget`; the
    /// next [`Self::step`] does it too).
    pub fn forget(&mut self, number: u8) {
        self.differing.remove(&number);
    }

    /// Numbers (in the derived layer) of the segments found modified.
    pub fn modified_segments(&self) -> BTreeSet<u8> {
        self.differing
            .iter()
            .filter(|(_, slices)| !slices.is_empty())
            .map(|(&n, _)| n)
            .collect()
    }

    /// Slices read so far, all rounds together.
    pub fn read_slices(&self) -> usize {
        self.read
    }
}

/// Segments of a derived layer that differ from their source, at once.
pub fn modified_segments(derivation: &Derivation, map: &Labelmap) -> BTreeSet<u8> {
    let mut tracker = ChangeTracker::new(derivation);
    while !tracker.step(derivation, map, &mut || false) {}
    tracker.modified_segments()
}

/// The segments of a derived layer as they are to be exported: type and
/// algorithm name of each (PS3.3 C.8.20.2). Untouched: its source's;
/// `modified` and computed in the source (`AUTOMATIC`, `SEMIAUTOMATIC`):
/// `SEMIAUTOMATIC`, same name; modified and `MANUAL` in the source, or not
/// from the source (a segment added to the layer): `MANUAL`, no name. A
/// computed segment without a name gets [`UNNAMED_ALGORITHM`].
pub fn export_segments(
    segments: &[Segment],
    derivation: &Derivation,
    modified: &BTreeSet<u8>,
) -> Vec<Segment> {
    segments
        .iter()
        .map(|segment| {
            let (algorithm, name) = match derivation.segment(segment.number) {
                None => (AlgorithmType::Manual, None),
                Some(d) if !modified.contains(&segment.number) => {
                    (d.source_algorithm, d.source_algorithm_name.clone())
                }
                Some(d) if d.source_algorithm == AlgorithmType::Manual => {
                    (AlgorithmType::Manual, None)
                }
                Some(d) => (
                    AlgorithmType::SemiAutomatic,
                    d.source_algorithm_name.clone(),
                ),
            };
            let name = match name.filter(|n| !n.trim().is_empty()) {
                None if algorithm != AlgorithmType::Manual => Some(UNNAMED_ALGORITHM.to_string()),
                name => name,
            };
            Segment {
                algorithm,
                algorithm_name: name,
                ..segment.clone()
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::seg::decode::{DecodedSeg, decode_seg_layers};
    use crate::seg::encode::tests::stack;
    use crate::seg::encode::{SegExportOptions, encode_seg, encode_seg_layers};
    use crate::seg::model::{Code, HALF_FRACTION, SegLayer, SegmentationType};
    use crate::seg::{History, decode_seg};
    use dicom_dictionary_std::uids;

    pub(crate) const AUTO_BINARY: &[u8] =
        include_bytes!("../../tests/fixtures/seg/auto/auto-binary.dcm");
    const AUTO_FRACTIONAL: &[u8] =
        include_bytes!("../../tests/fixtures/seg/auto/auto-fractional.dcm");

    pub(crate) fn source_ref() -> SourceSegRef {
        SourceSegRef {
            series_uid: "1.5.5".into(),
            sop_class_uid: uids::SEGMENTATION_STORAGE.into(),
            sop_instance_uid: "1.5.5.1".into(),
        }
    }

    pub(crate) fn request(selection: &[u8]) -> DeriveRequest {
        DeriveRequest {
            source: source_ref(),
            selection: selection.to_vec(),
            threshold: HALF_FRACTION,
        }
    }

    pub(crate) fn refs(decoded: &DecodedSeg) -> Vec<SegLayerRef<'_>> {
        decoded.layers.iter().map(SegLayer::as_ref).collect()
    }

    /// The highdicom fixture: Foie (1, 6 voxels on slices 0–1), Poumon,
    /// gauche (2, 4 voxels on 1–2), Rein, droit (3, 2 voxels on 2).
    pub(crate) fn auto() -> DecodedSeg {
        decode_seg_layers(AUTO_BINARY, &stack(3)).unwrap()
    }

    pub(crate) fn derive(source: &DecodedSeg, selection: &[u8]) -> Vec<DerivedLayer> {
        derive_layers(&refs(source), request(selection)).unwrap()
    }

    /// Voxels `(col, row, slice)` of `label` in `map`.
    fn voxels(map: &Labelmap, label: u8) -> Vec<(usize, usize, usize)> {
        let mut out = Vec::new();
        for k in 0..map.slices {
            for r in 0..map.rows {
                for c in 0..map.cols {
                    if map.get(c, r, k) == label {
                        out.push((c, r, k));
                    }
                }
            }
        }
        out
    }

    fn numbers(layer: &DerivedLayer) -> Vec<(u8, u8)> {
        layer
            .derivation
            .segments
            .iter()
            .map(|d| (d.number, d.source_number))
            .collect()
    }

    #[test]
    fn derive_copies_voxel_for_voxel() {
        let source = auto();
        let map = &source.layers[0].map;
        let layers = derive(&source, &[1, 2, 3]);
        assert_eq!(layers.len(), 1);
        assert_eq!(numbers(&layers[0]), [(1, 1), (2, 2), (3, 3)]);
        assert_eq!(layers[0].map, *map);
        // Two of them, renumbered from 1: each voxel of the source's 2 and
        // 3, and none other.
        let layers = derive(&source, &[3, 2]);
        assert_eq!(layers.len(), 1);
        let copy = &layers[0];
        assert_eq!(numbers(copy), [(1, 2), (2, 3)]);
        assert_eq!(voxels(&copy.map, 1), voxels(map, 2));
        assert_eq!(voxels(&copy.map, 2), voxels(map, 3));
        assert_eq!(copy.map.labelled(), 6);
        let labels: Vec<_> = copy
            .segments
            .iter()
            .map(|s| (s.number, &*s.label))
            .collect();
        assert_eq!(labels, [(1, "Poumon, gauche"), (2, "Rein, droit")]);
    }

    #[test]
    fn unchecked_segments_are_left_out() {
        let source = auto();
        let layers = derive(&source, &[1, 3]);
        let copy = &layers[0];
        assert_eq!(numbers(copy), [(1, 1), (2, 3)]);
        assert_eq!(copy.map.labelled(), 8);
        for (c, r, k) in voxels(&source.layers[0].map, 2) {
            assert_eq!(copy.map.get(c, r, k), 0);
        }
        assert_eq!(copy.segments.len(), 2);
        // Nothing checked, or a segment the source does not have: refused.
        assert_eq!(
            derive_layers(&refs(&source), request(&[])).unwrap_err(),
            SegError::Empty
        );
        assert!(matches!(
            derive_layers(&refs(&source), request(&[1, 9])),
            Err(SegError::Unsupported(_))
        ));
    }

    /// A liver (1) on slice 0, a lesion (2) inside it, a vessel (3) on
    /// slice 1, a cyst (4) over the lesion and past the liver.
    pub(crate) fn multi_label() -> DecodedSeg {
        let mut liver = Labelmap::new(4, 4, 2);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            liver.set(x, y, 0, 1);
        }
        let mut other = Labelmap::new(4, 4, 2);
        other.set(1, 1, 0, 1);
        other.set(3, 3, 1, 2);
        let mut third = Labelmap::new(4, 4, 2);
        third.set(1, 1, 0, 1);
        third.set(2, 2, 0, 1);
        let named = |n: u8, label: &str| Segment {
            label: label.into(),
            ..Segment::new(n)
        };
        let liver_segments = [named(1, "Foie")];
        let other_segments = [named(1, "Lésion"), named(2, "Vaisseau")];
        let third_segments = [named(1, "Kyste")];
        let encoded = encode_seg_layers(
            &[
                SegLayerRef {
                    map: &liver,
                    segments: &liver_segments,
                    fractions: None,
                },
                SegLayerRef {
                    map: &other,
                    segments: &other_segments,
                    fractions: None,
                },
                SegLayerRef {
                    map: &third,
                    segments: &third_segments,
                    fractions: None,
                },
            ],
            &stack(2),
            &SegExportOptions::default(),
        )
        .unwrap();
        decode_seg_layers(&encoded.part10, &stack(2)).unwrap()
    }

    #[test]
    fn multi_label_source_follows_first_fit() {
        let source = multi_label();
        // Decoded: [Foie 1, Vaisseau 3], [Lésion 2], [Kyste 4].
        let by_layer: Vec<Vec<u8>> = source
            .layers
            .iter()
            .map(|l| l.segments.iter().map(|s| s.number).collect())
            .collect();
        assert_eq!(by_layer, [vec![1, 3], vec![2], vec![4]]);
        // Everything: the decoder's layers, renumbered.
        let layers = derive(&source, &[1, 2, 3, 4]);
        let mapping: Vec<_> = layers.iter().map(numbers).collect();
        assert_eq!(mapping, [vec![(1, 1), (2, 3)], vec![(1, 2)], vec![(1, 4)]]);
        for (copy, decoded) in layers.iter().zip(&source.layers) {
            for d in &copy.derivation.segments {
                assert_eq!(
                    voxels(&copy.map, d.number),
                    voxels(&decoded.map, d.source_number)
                );
            }
        }
        // Without the liver, the lesion and the vessel share the first
        // layer, the cyst (over the lesion) the second.
        let layers = derive(&source, &[2, 3, 4]);
        let mapping: Vec<_> = layers.iter().map(numbers).collect();
        assert_eq!(mapping, [vec![(1, 2), (2, 3)], vec![(1, 4)]]);
        // Without the lesion, the cyst still overlaps the liver.
        let layers = derive(&source, &[1, 3, 4]);
        let mapping: Vec<_> = layers.iter().map(numbers).collect();
        assert_eq!(mapping, [vec![(1, 1), (2, 3)], vec![(1, 4)]]);
        // The vessel and the cyst overlap nothing: one layer.
        let layers = derive(&source, &[3, 4]);
        assert_eq!(layers.len(), 1);
        assert_eq!(numbers(&layers[0]), [(1, 3), (2, 4)]);
        assert_eq!(layers[0].map.labelled(), 3);
    }

    #[test]
    fn fractional_source_is_thresholded() {
        let source = decode_seg_layers(AUTO_FRACTIONAL, &stack(3)).unwrap();
        // The first voxel of each segment is 1.0 (255), the others 0.8 (204).
        let at = |threshold: u8| {
            let layers = derive_layers(
                &refs(&source),
                DeriveRequest {
                    threshold,
                    ..request(&[1, 2, 3])
                },
            )
            .unwrap();
            assert_eq!(layers.len(), 1);
            assert_eq!(layers[0].derivation.threshold, Some(threshold.max(1)));
            [1, 2, 3].map(|n| layers[0].map.count(n))
        };
        assert_eq!(at(HALF_FRACTION), [6, 4, 2]);
        assert_eq!(at(204), [6, 4, 2]);
        assert_eq!(at(205), [1, 1, 1]);
        assert_eq!(at(0), [6, 4, 2]);
        // The copy is binary; a BINARY source has no threshold.
        assert_eq!(derive(&auto(), &[1])[0].derivation.threshold, None);
    }

    #[test]
    fn empty_slices_are_not_allocated() {
        let source = auto();
        let layers = derive(&source, &[3]);
        let copy = &layers[0];
        assert_eq!(copy.map.allocated_slices(), 1);
        assert!(copy.map.is_allocated(2));
        let fingerprints = &copy.derivation.segments[0].fingerprints;
        assert_eq!(fingerprints.keys().copied().collect::<Vec<_>>(), [2]);
        assert_eq!(fingerprints[&2].voxels(), 2);
        assert_eq!(copy.derivation.segments[0].source_voxels(), 2);
        // Foie: slices 0 and 1 only.
        let layers = derive(&source, &[1]);
        assert_eq!(layers[0].map.allocated_slices(), 2);
        assert!(!layers[0].map.is_allocated(2));
    }

    #[test]
    fn derived_segments_keep_identity() {
        let source = auto();
        let layers = derive(&source, &[2, 3]);
        for (copy, original) in layers[0]
            .segments
            .iter()
            .zip(&source.layers[0].segments[1..])
        {
            assert_eq!(
                Segment {
                    number: original.number,
                    ..copy.clone()
                },
                Segment {
                    visible: true,
                    locked: false,
                    ..original.clone()
                }
            );
        }
        let lung = &layers[0].segments[0];
        assert_eq!(lung.type_modifiers, [Code::new("7771000", "SCT", "Left")]);
        assert_eq!(
            lung.tracking.as_ref().unwrap().uid,
            "1.2.826.0.1.3680043.10.511.30.2"
        );
        assert_eq!(lung.algorithm, AlgorithmType::Automatic);
        assert_eq!(lung.algorithm_name.as_deref(), Some("Synthetic segmenter"));
        let d = &layers[0].derivation.segments[0];
        assert_eq!(d.source_algorithm, AlgorithmType::Automatic);
        assert_eq!(
            d.source_algorithm_name.as_deref(),
            Some("Synthetic segmenter")
        );
        assert_eq!(layers[0].derivation.source, source_ref());
    }

    /// A one-layer source of three MANUAL segments: 1 without tracking, 2
    /// with a Tracking ID only, 3 with both.
    fn untracked() -> DecodedSeg {
        let mut map = Labelmap::new(4, 4, 2);
        map.set(0, 0, 0, 1);
        map.set(1, 0, 0, 2);
        map.set(2, 0, 1, 3);
        let mut segments = vec![Segment::new(1), Segment::new(2), Segment::new(3)];
        segments[0].label = "Nodule".into();
        segments[2].tracking = Some(Tracking {
            id: "trois".into(),
            uid: "1.2.3.33".into(),
        });
        let encoded = encode_seg(&map, &segments, &stack(2), &SegExportOptions::default()).unwrap();
        let mut decoded = decode_seg_layers(&encoded.part10, &stack(2)).unwrap();
        // A Tracking ID alone, as `decode` keeps it.
        decoded.layers[0].segments[1].tracking = Some(Tracking {
            id: "deux".into(),
            uid: String::new(),
        });
        decoded
    }

    #[test]
    fn missing_tracking_uid_gets_a_stable_new_one() {
        let source = untracked();
        let first = derive(&source, &[1, 2, 3]);
        let second = derive(&source, &[1, 2, 3]);
        let tracking = |layers: &[DerivedLayer]| -> Vec<Tracking> {
            layers[0]
                .segments
                .iter()
                .map(|s| s.tracking.clone().unwrap())
                .collect()
        };
        let [one, two, three] = <[Tracking; 3]>::try_from(tracking(&first)).unwrap();
        assert_eq!(tracking(&first), tracking(&second));
        assert_eq!(one.id, "Nodule");
        assert_eq!(one.uid, tracking_uid("1.5.5.1", 1));
        assert_eq!(two.id, "deux");
        assert_eq!(two.uid, tracking_uid("1.5.5.1", 2));
        assert_eq!(
            three,
            Tracking {
                id: "trois".into(),
                uid: "1.2.3.33".into()
            }
        );
        assert!(crate::uid::is_valid_uid(&one.uid) && crate::uid::is_valid_uid(&two.uid));
        assert_ne!(one.uid, two.uid);
        // Another source instance: other UIDs.
        assert_ne!(tracking_uid("1.5.5.2", 1), one.uid);
        // Exported, they stay.
        let exported = export_segments(&first[0].segments, &first[0].derivation, &BTreeSet::new());
        let encoded = encode_seg(
            &first[0].map,
            &exported,
            &stack(2),
            &SegExportOptions::default(),
        )
        .unwrap();
        let (_, read) = decode_seg(&encoded.part10, &stack(2)).unwrap();
        assert_eq!(
            read.iter()
                .map(|s| s.tracking.clone().unwrap())
                .collect::<Vec<_>>(),
            [one, two, three]
        );
    }

    #[test]
    fn undo_to_the_source_is_unmodified() {
        let source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        let mut tracker = ChangeTracker::new(&layer.derivation);
        assert!(tracker.step(&layer.derivation, &layer.map, &mut || false));
        assert!(tracker.modified_segments().is_empty());
        let mut history = History::default();
        history.begin(0, &layer.map);
        layer.map.set(3, 3, 0, 1);
        history.commit(&layer.map);
        assert!(tracker.step(&layer.derivation, &layer.map, &mut || false));
        assert_eq!(tracker.modified_segments(), BTreeSet::from([1]));
        history.undo(&mut layer.map);
        assert!(tracker.step(&layer.derivation, &layer.map, &mut || false));
        assert!(tracker.modified_segments().is_empty());
        assert!(modified_segments(&layer.derivation, &layer.map).is_empty());
    }

    #[test]
    fn edit_on_another_segment_leaves_this_one_intact() {
        let source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        // Slice 1 holds the liver and the lung: a stroke on the liver there.
        layer.map.set(3, 0, 1, 1);
        assert_eq!(
            modified_segments(&layer.derivation, &layer.map),
            BTreeSet::from([1])
        );
        // The lung loses a voxel to the liver: both modified.
        layer.map.set(2, 2, 1, 1);
        assert_eq!(
            modified_segments(&layer.derivation, &layer.map),
            BTreeSet::from([1, 2])
        );
    }

    #[test]
    fn erasing_then_repainting_the_same_voxels_is_unmodified() {
        let source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        let mut tracker = ChangeTracker::new(&layer.derivation);
        layer.map.set(0, 0, 0, 0);
        layer.map.set(1, 1, 0, 0);
        assert!(tracker.step(&layer.derivation, &layer.map, &mut || false));
        assert_eq!(tracker.modified_segments(), BTreeSet::from([1]));
        layer.map.set(1, 1, 0, 1);
        layer.map.set(0, 0, 0, 1);
        assert!(tracker.step(&layer.derivation, &layer.map, &mut || false));
        assert!(tracker.modified_segments().is_empty());
        // Clearing a segment and painting its voxels back.
        layer.map.clear_label(3);
        assert_eq!(
            modified_segments(&layer.derivation, &layer.map),
            BTreeSet::from([3])
        );
        layer.map.set(3, 0, 2, 3);
        layer.map.set(3, 1, 2, 3);
        assert!(modified_segments(&layer.derivation, &layer.map).is_empty());
    }

    #[test]
    fn a_moved_voxel_is_a_modification() {
        let source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        // As many voxels, one elsewhere in the same slice.
        layer.map.set(1, 1, 0, 0);
        layer.map.set(2, 1, 0, 1);
        assert_eq!(layer.map.count(1), 6);
        assert_eq!(
            modified_segments(&layer.derivation, &layer.map),
            BTreeSet::from([1])
        );
        // A segment moved to another slice, as many voxels.
        let mut layer = derive(&source, &[3]).remove(0);
        layer.map.clear_label(1);
        layer.map.set(3, 0, 1, 1);
        layer.map.set(3, 1, 1, 1);
        assert_eq!(
            modified_segments(&layer.derivation, &layer.map),
            BTreeSet::from([1])
        );
    }

    #[test]
    fn the_tracker_only_reads_the_slices_written_since_its_last_round() {
        let source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        let mut tracker = ChangeTracker::new(&layer.derivation);
        layer.map.set(3, 3, 2, 2);
        assert!(tracker.step(&layer.derivation, &layer.map, &mut || false));
        assert_eq!(tracker.read_slices(), 1);
        assert_eq!(tracker.modified_segments(), BTreeSet::from([2]));
        // Nothing written since: nothing read.
        assert!(tracker.step(&layer.derivation, &layer.map, &mut || false));
        assert_eq!(tracker.read_slices(), 1);
        // A draft read back: no stamp, every slice read once.
        let json = serde_json::to_string(&layer.derivation).unwrap();
        let back: Derivation = serde_json::from_str(&json).unwrap();
        assert_eq!(back.stamp, 0);
        assert_eq!(
            Derivation {
                stamp: 0,
                ..layer.derivation.clone()
            },
            back
        );
        let mut tracker = ChangeTracker::new(&back);
        assert!(tracker.step(&back, &layer.map, &mut || false));
        assert_eq!(tracker.read_slices(), 3);
        assert_eq!(tracker.modified_segments(), BTreeSet::from([2]));
    }

    fn exported(layer: &DerivedLayer, modified: &[u8]) -> Vec<(u8, AlgorithmType, Option<String>)> {
        export_segments(
            &layer.segments,
            &layer.derivation,
            &modified.iter().copied().collect(),
        )
        .into_iter()
        .map(|s| (s.number, s.algorithm, s.algorithm_name))
        .collect()
    }

    const NAME: Option<&str> = Some("Synthetic segmenter");

    #[test]
    fn untouched_segment_keeps_automatic_and_its_name() {
        let layer = derive(&auto(), &[1, 2, 3]).remove(0);
        for (_, algorithm, name) in exported(&layer, &[]) {
            assert_eq!(
                (algorithm, name.as_deref()),
                (AlgorithmType::Automatic, NAME)
            );
        }
        // Written and read back.
        let segments = export_segments(&layer.segments, &layer.derivation, &BTreeSet::new());
        let encoded = encode_seg(
            &layer.map,
            &segments,
            &stack(3),
            &SegExportOptions::default(),
        )
        .unwrap();
        let (_, read) = decode_seg(&encoded.part10, &stack(3)).unwrap();
        assert!(read.iter().all(
            |s| s.algorithm == AlgorithmType::Automatic && s.algorithm_name.as_deref() == NAME
        ));
    }

    #[test]
    fn touched_segment_becomes_semiautomatic() {
        let mut layer = derive(&auto(), &[1, 2, 3]).remove(0);
        layer.map.set(3, 3, 0, 1);
        let modified = modified_segments(&layer.derivation, &layer.map);
        assert_eq!(modified, BTreeSet::from([1]));
        let segments = export_segments(&layer.segments, &layer.derivation, &modified);
        let kinds: Vec<_> = segments
            .iter()
            .map(|s| (s.algorithm, s.algorithm_name.as_deref()))
            .collect();
        assert_eq!(
            kinds,
            [
                (AlgorithmType::SemiAutomatic, NAME),
                (AlgorithmType::Automatic, NAME),
                (AlgorithmType::Automatic, NAME)
            ]
        );
        // A SEMIAUTOMATIC source stays so; a MANUAL one stays MANUAL.
        let mut derivation = layer.derivation.clone();
        derivation.segments[0].source_algorithm = AlgorithmType::SemiAutomatic;
        assert_eq!(
            export_segments(&layer.segments[..1], &derivation, &modified)[0].algorithm,
            AlgorithmType::SemiAutomatic
        );
        let manual = derive(&untracked(), &[1]).remove(0);
        let out = export_segments(&manual.segments, &manual.derivation, &BTreeSet::from([1]));
        assert_eq!(
            (out[0].algorithm, out[0].algorithm_name.as_deref()),
            (AlgorithmType::Manual, None)
        );
    }

    #[test]
    fn never_oxideviewer_for_a_model_contour() {
        // A model's segment whose SEG names no algorithm.
        let mut source = auto();
        source.layers[0].segments[2].algorithm_name = None;
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        layer.map.set(3, 3, 0, 1);
        layer.map.set(3, 0, 2, 0);
        let modified = modified_segments(&layer.derivation, &layer.map);
        assert_eq!(modified, BTreeSet::from([1, 3]));
        for untouched in [BTreeSet::new(), modified] {
            let segments = export_segments(&layer.segments, &layer.derivation, &untouched);
            let encoded = encode_seg(
                &layer.map,
                &segments,
                &stack(3),
                &SegExportOptions::default(),
            )
            .unwrap();
            let (_, read) = decode_seg(&encoded.part10, &stack(3)).unwrap();
            for s in &read {
                assert_ne!(s.algorithm, AlgorithmType::Manual);
                let name = s.algorithm_name.as_deref().unwrap();
                assert!(!name.contains("OxideViewer"), "{name}");
            }
            assert_eq!(read[2].algorithm_name.as_deref(), Some(UNNAMED_ALGORITHM));
        }
    }

    #[test]
    fn new_segment_in_derived_layer_is_manual() {
        let mut layer = derive(&auto(), &[1, 2, 3]).remove(0);
        // Added in the layer, even by a tool that is not a brush.
        layer.segments.push(Segment {
            algorithm: AlgorithmType::SemiAutomatic,
            algorithm_name: Some("Interpolation".into()),
            ..Segment::new(4)
        });
        layer.map.set(3, 3, 1, 4);
        let modified = modified_segments(&layer.derivation, &layer.map);
        assert!(modified.is_empty(), "a new segment is not a modified one");
        let out = exported(&layer, &[]);
        assert_eq!(out[3], (4, AlgorithmType::Manual, None));
    }

    #[test]
    fn a_removed_derived_segment_is_forgotten_and_its_number_never_inherits() {
        let source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        let mut tracker = ChangeTracker::new(&layer.derivation);
        // Derived segment 2 (Poumon, gauche) removed, as the panel does.
        layer.map.clear_label(2);
        layer.segments.retain(|s| s.number != 2);
        while !tracker.step(&layer.derivation, &layer.map, &mut || false) {}
        assert_eq!(tracker.modified_segments(), BTreeSet::from([2]));
        layer.derivation.forget(2);
        assert!(layer.derivation.segment(2).is_none());
        assert_eq!(layer.derivation.segments.len(), 2);
        // A new segment takes the free number 2 and paints elsewhere.
        layer.segments.push(Segment::new(2));
        layer.segments.sort_by_key(|s| s.number);
        layer.map.set(3, 3, 0, 2);
        while !tracker.step(&layer.derivation, &layer.map, &mut || false) {}
        assert!(tracker.modified_segments().is_empty());
        assert!(modified_segments(&layer.derivation, &layer.map).is_empty());
        let out = exported(&layer, &[]);
        assert_eq!(out[1], (2, AlgorithmType::Manual, None));
        assert_eq!(
            out[0],
            (1, AlgorithmType::Automatic, NAME.map(String::from))
        );
        // Not compared as derived either.
        let deltas =
            crate::seg::compare::compare(&layer.derivation, &refs(&source), &layer.map, &[1.0; 3])
                .unwrap();
        assert_eq!(deltas.keys().copied().collect::<Vec<_>>(), [1, 3]);
        assert!(deltas.values().all(|d| !d.changed()));
        // Kept forgotten through a draft.
        let json = serde_json::to_string(&layer.derivation).unwrap();
        let back: Derivation = serde_json::from_str(&json).unwrap();
        assert!(back.segment(2).is_none());
        // Forgetting a number that is not derived changes nothing.
        let before = layer.derivation.clone();
        layer.derivation.forget(9);
        assert_eq!(layer.derivation, before);
    }

    #[test]
    fn a_layer_taken_as_it_is_keeps_its_numbers() {
        // Foie (1) and Vaisseau (3), the first layer of a multi-label SEG.
        let source = multi_label();
        let derivation =
            Derivation::of_layer(source_ref(), source.layers[0].as_ref(), HALF_FRACTION);
        assert_eq!(derivation.source, source_ref());
        assert_eq!(derivation.threshold, None);
        let numbers: Vec<_> = derivation
            .segments
            .iter()
            .map(|d| (d.number, d.source_number))
            .collect();
        assert_eq!(numbers, [(1, 1), (3, 3)]);
        // The same fingerprints as a derivation of those segments.
        let derived = derive(&source, &[1, 3]);
        for (kept, copied) in derivation
            .segments
            .iter()
            .zip(&derived[0].derivation.segments)
        {
            assert_eq!(kept.fingerprints, copied.fingerprints);
        }
        // Nothing changed since: nothing modified, the source's type kept.
        let map = source.layers[0].map.clone();
        assert!(modified_segments(&derivation, &map).is_empty());
        let mut edited = map.clone();
        edited.set(3, 0, 0, 3);
        assert_eq!(modified_segments(&derivation, &edited), BTreeSet::from([3]));
        // Read back from a draft (stamp 0): checked again, still intact.
        let json = serde_json::to_string(&derivation).unwrap();
        let back: Derivation = serde_json::from_str(&json).unwrap();
        assert!(modified_segments(&back, &map).is_empty());
        // A FRACTIONAL layer: the voxels shown at the threshold.
        let fractional = decode_seg_layers(AUTO_FRACTIONAL, &stack(3)).unwrap();
        let at = |threshold| {
            let d = Derivation::of_layer(source_ref(), fractional.layers[0].as_ref(), threshold);
            assert_eq!(d.threshold, Some(threshold));
            d.segments
                .iter()
                .map(DerivedSegment::source_voxels)
                .collect::<Vec<_>>()
        };
        assert_eq!(at(HALF_FRACTION), [6, 4, 2]);
        assert_eq!(at(205), [1, 1, 1]);
    }

    /// A layer of `count` segments covering every voxel of a
    /// `cols × rows × slices` grid in blocks of 32 × 32, shifted per slice.
    pub(crate) fn dense(cols: usize, rows: usize, slices: usize, count: u8) -> SegLayer {
        let mut map = Labelmap::new(cols, rows, slices);
        for k in 0..slices {
            let slice = map.slice_mut(k);
            for r in 0..rows {
                for c in 0..cols {
                    let block = (r / 32) * cols.div_ceil(32) + c / 32 + k;
                    slice[r * cols + c] = (block % usize::from(count)) as u8 + 1;
                }
            }
        }
        SegLayer {
            map,
            segments: (1..=count).map(Segment::new).collect(),
            fractions: None,
        }
    }

    fn same(a: &[DerivedLayer], b: &[DerivedLayer]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                a.map == b.map
                    && a.segments == b.segments
                    && Derivation {
                        stamp: 0,
                        ..a.derivation.clone()
                    } == Derivation {
                        stamp: 0,
                        ..b.derivation.clone()
                    }
            })
    }

    #[test]
    fn steps_respect_the_budget_and_finish() {
        let source = DecodedSeg {
            layers: vec![dense(300, 200, 4, 20)],
            segmentation_type: SegmentationType::Binary,
            skipped_segments: 0,
            ignored_tracking_uids: 0,
        };
        let all: Vec<u8> = (1..=20).collect();
        let mut job = DeriveJob::new(&refs(&source), request(&all)).unwrap();
        assert_eq!(job.progress(), (0, 4));
        // Always out of time: one chunk per step, several per slice.
        let mut steps = 0;
        let mut last = job.progress();
        while !job.step(&refs(&source), &mut || true).unwrap() {
            steps += 1;
            let now = job.progress();
            assert!(now >= last);
            last = now;
        }
        let rows_per_chunk = CHUNK_PIXELS / 300;
        assert_eq!(steps + 1, 4 * 200usize.div_ceil(rows_per_chunk));
        assert_eq!(job.progress(), (4, 4));
        assert!(job.step(&refs(&source), &mut || true).unwrap());
        let stepped = job.finish().unwrap();
        assert!(same(&stepped, &derive(&source, &all)));
        // Not done: nothing to finish.
        let job = DeriveJob::new(&refs(&source), request(&all)).unwrap();
        assert!(job.finish().is_none());
        // Two passes over the slices of a multi-label source.
        // Two dense layers overlapping everywhere: chunks of half the
        // pixels, two passes (overlaps, then copy) of 4 slices.
        let mut shifted = dense(300, 200, 4, 20);
        for k in 0..4 {
            for v in shifted.map.slice_mut(k).iter_mut() {
                *v += 20;
            }
        }
        shifted.segments = (21..=40).map(Segment::new).collect();
        let two = DecodedSeg {
            layers: vec![dense(300, 200, 4, 20), shifted],
            ..source.clone()
        };
        let both: Vec<u8> = (1..=40).collect();
        let mut job = DeriveJob::new(&refs(&two), request(&both)).unwrap();
        assert_eq!(job.progress(), (0, 8));
        let mut steps = 0;
        while !job.step(&refs(&two), &mut || true).unwrap() {
            steps += 1;
        }
        let rows_per_chunk = CHUNK_PIXELS / 2 / 300;
        assert_eq!(steps + 1, 2 * 4 * 200usize.div_ceil(rows_per_chunk));
        let layers = job.finish().unwrap();
        assert_eq!(layers.len(), 2);
        assert!(same(&layers, &derive(&two, &both)));
        // (the first only where several layers hold something: slice 0).
        let multi = multi_label();
        let mut job = DeriveJob::new(&refs(&multi), request(&[1, 2, 3, 4])).unwrap();
        assert_eq!(job.progress(), (0, 3));
        while !job.step(&refs(&multi), &mut || true).unwrap() {}
        assert_eq!(job.progress(), (3, 3));
        // Other layers than the job's: refused, no panic.
        let mut job = DeriveJob::new(&refs(&source), request(&all)).unwrap();
        assert!(job.step(&refs(&multi), &mut || true).is_err());
    }

    #[test]
    fn derivation_is_deterministic() {
        for (source, selection) in [
            (auto(), vec![1, 2, 3]),
            (multi_label(), vec![1, 2, 3, 4]),
            (untracked(), vec![2, 3]),
        ] {
            let once = derive(&source, &selection);
            let mut job = DeriveJob::new(&refs(&source), request(&selection)).unwrap();
            while !job.step(&refs(&source), &mut || true).unwrap() {}
            assert!(same(&once, &job.finish().unwrap()));
            assert!(same(&once, &derive(&source, &selection)));
        }
    }

    /// BF-30 review point 6: a layer of 117 segments covering a CT of
    /// 512 × 512 × 300, all checked, under a second in all and no step of
    /// more than 8 ms (the step stops past 7 ms, one chunk at most later).
    #[test]
    #[ignore = "timing, in release: cargo test --release -p oxideviewer-core derive_of_a_full_layer -- --ignored --nocapture"]
    fn derive_of_a_full_layer_of_117_segments() {
        use std::time::{Duration, Instant};
        let source = DecodedSeg {
            layers: vec![dense(512, 512, 300, 117)],
            segmentation_type: SegmentationType::Binary,
            skipped_segments: 0,
            ignored_tracking_uids: 0,
        };
        let all: Vec<u8> = (1..=117).collect();
        let started = Instant::now();
        let mut job = DeriveJob::new(&refs(&source), request(&all)).unwrap();
        let (mut steps, mut longest) = (0, Duration::ZERO);
        loop {
            let step = Instant::now();
            let done = job
                .step(&refs(&source), &mut || {
                    step.elapsed() >= Duration::from_millis(7)
                })
                .unwrap();
            longest = longest.max(step.elapsed());
            steps += 1;
            if done {
                break;
            }
        }
        let finish = Instant::now();
        let layers = job.finish().unwrap();
        let finish = finish.elapsed();
        let total = started.elapsed();
        println!(
            "117 segments, 512 × 512 × 300: {total:?} in all, {steps} steps, longest {longest:?}, finish {finish:?}"
        );
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].map.labelled(), 512 * 512 * 300);
        assert!(total < Duration::from_secs(1), "{total:?}");
        assert!(longest < Duration::from_millis(8), "{longest:?}");
        assert!(finish < Duration::from_millis(8), "{finish:?}");
        // Every slice checked again (a draft read back).
        let check = Instant::now();
        let derivation = Derivation {
            stamp: 0,
            ..layers[0].derivation.clone()
        };
        assert!(modified_segments(&derivation, &layers[0].map).is_empty());
        println!("check of every slice: {:?}", check.elapsed());
    }
}
