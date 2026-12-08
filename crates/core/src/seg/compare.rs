//! A derived layer (`seg::derive`) against its source SEG, segment by
//! segment (BF-30, EF-30.4): voxels and volumes of the source and of the
//! copy, what was added and removed, Dice. Only the slices written since
//! the derivation are read: the others are the source's, known by the
//! derivation's fingerprints.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::geometry::ImagePlane;

use super::derive::{Chunk, Derivation, Scan, counts};
use super::encode::SegError;
use super::metrics::slice_thicknesses;
use super::model::{Labelmap, SegLayerRef};

/// A count of voxels and their volume.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Volume {
    pub voxels: u64,
    /// Σ voxels × voxel volume of their slice (mm³, or voxels without
    /// geometry: see [`voxel_volumes`]).
    pub mm3: f64,
}

impl Volume {
    fn add(&mut self, voxels: u32, voxel_volume: f64) {
        self.voxels += u64::from(voxels);
        self.mm3 += f64::from(voxels) * voxel_volume;
    }
}

/// One segment of a derived layer against its source.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SegmentDelta {
    pub source: Volume,
    pub current: Volume,
    /// In the copy, not in the source.
    pub added: Volume,
    /// In the source, not in the copy.
    pub removed: Volume,
}

impl SegmentDelta {
    /// Dice of the copy and the source, by voxels:
    /// `2 (source − removed) / (source + current)`; 1 when both are empty.
    pub fn dice(&self) -> f64 {
        let both = self.source.voxels + self.current.voxels;
        if both == 0 {
            return 1.0;
        }
        2.0 * self.source.voxels.saturating_sub(self.removed.voxels) as f64 / both as f64
    }

    /// Whether the copy differs from the source.
    pub fn changed(&self) -> bool {
        self.added.voxels + self.removed.voxels > 0
    }
}

/// Volume of one voxel of each slice: pixel area × slice thickness
/// (`metrics::slice_thicknesses`, as BF-20's measurements); a slice
/// without a plane counts 1 for its pixel area.
pub fn voxel_volumes(planes: &[Option<ImagePlane>]) -> Vec<f64> {
    slice_thicknesses(planes)
        .into_iter()
        .zip(planes)
        .map(|(thickness, plane)| {
            let area = plane
                .as_ref()
                .map_or(1.0, |p| p.row_spacing * p.col_spacing);
            area * thickness
        })
        .collect()
}

/// Counts of one slice, by number in the derived layer.
#[derive(Debug, Clone)]
struct SliceCounts {
    source: Vec<u32>,
    current: Vec<u32>,
    added: Vec<u32>,
    removed: Vec<u32>,
}

impl SliceCounts {
    fn new() -> SliceCounts {
        SliceCounts {
            source: vec![0; 256],
            current: vec![0; 256],
            added: vec![0; 256],
            removed: vec![0; 256],
        }
    }
}

/// The comparison, in steps.
#[derive(Debug, Clone)]
pub struct CompareJob {
    cols: usize,
    rows: usize,
    slices: usize,
    threshold: u8,
    volumes: Vec<f64>,
    /// Source layers of the derived segments, each with the derived number
    /// of its source numbers (0: not derived).
    involved: Vec<(usize, Vec<u8>)>,
    /// Source layer of each derived number (`usize::MAX`: none).
    layer_of: Vec<usize>,
    scan: Scan,
    counts: SliceCounts,
    deltas: BTreeMap<u8, SegmentDelta>,
}

impl CompareJob {
    /// Compares the derived layer `current` (made with `derivation`) with
    /// `source`, the layers of the source SEG instance as decoded;
    /// `voxel_volumes` gives one value per slice ([`voxel_volumes`]).
    pub fn new(
        derivation: &Derivation,
        source: &[SegLayerRef],
        current: &Labelmap,
        voxel_volumes: &[f64],
    ) -> Result<CompareJob, SegError> {
        if voxel_volumes.len() != current.slices {
            return Err(SegError::Unsupported(
                "volumes des voxels et coupes en nombres différents".into(),
            ));
        }
        let mut involved: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut layer_of = vec![usize::MAX; 256];
        for d in &derivation.segments {
            let l = source
                .iter()
                .position(|layer| layer.segments.iter().any(|s| s.number == d.source_number))
                .ok_or_else(|| {
                    SegError::Unsupported(format!(
                        "segment {} absent de la SEG source",
                        d.source_number
                    ))
                })?;
            let i = match involved.iter().position(|(m, _)| *m == l) {
                Some(i) => i,
                None => {
                    involved.push((l, vec![0; 256]));
                    involved.len() - 1
                }
            };
            involved[i].1[usize::from(d.source_number)] = d.number;
            layer_of[usize::from(d.number)] = l;
        }
        let written = current.stamped_since(derivation.stamp);
        let unread: BTreeSet<u32> = {
            let written: BTreeSet<u32> = written.iter().map(|&k| k as u32).collect();
            (0..current.slices as u32)
                .filter(|k| !written.contains(k))
                .collect()
        };
        // The slices not written: the source's, in both.
        let mut deltas = BTreeMap::new();
        for d in &derivation.segments {
            let mut delta = SegmentDelta::default();
            for (k, print) in &d.fingerprints {
                let Some(&volume) = voxel_volumes.get(*k as usize) else {
                    continue;
                };
                if unread.contains(k) {
                    delta.source.add(print.voxels(), volume);
                    delta.current.add(print.voxels(), volume);
                }
            }
            deltas.insert(d.number, delta);
        }
        let job = CompareJob {
            cols: current.cols,
            rows: current.rows,
            slices: current.slices,
            threshold: derivation.threshold.unwrap_or(1).max(1),
            volumes: voxel_volumes.to_vec(),
            involved,
            layer_of,
            scan: Scan::new(written),
            counts: SliceCounts::new(),
            deltas,
        };
        job.check(source, current)?;
        Ok(job)
    }

    /// `source` and `current` have the layers and sizes the job was made
    /// for.
    fn check(&self, source: &[SegLayerRef], current: &Labelmap) -> Result<(), SegError> {
        let size = (self.cols, self.rows, self.slices);
        let fits = |m: &Labelmap| (m.cols, m.rows, m.slices) == size;
        let ok = fits(current)
            && self.involved.iter().all(|(l, _)| {
                source
                    .get(*l)
                    .is_some_and(|layer| fits(layer.map) && layer.fractions.is_none_or(fits))
            });
        if ok {
            Ok(())
        } else {
            Err(SegError::Unsupported(
                "SEG source et couche affinée de tailles différentes".into(),
            ))
        }
    }

    /// Works until `out_of_time()` says so (after each chunk of
    /// `derive::CHUNK_PIXELS` pixels, at least one); `Ok(true)` once done.
    /// `source` and `current`: the same as for `new`.
    pub fn step(
        &mut self,
        source: &[SegLayerRef],
        current: &Labelmap,
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> Result<bool, SegError> {
        if self.scan.done() {
            return Ok(true);
        }
        self.check(source, current)?;
        let layers = self.involved.len();
        while let Some(chunk) = self.scan.next(self.cols, self.rows, layers) {
            self.read_chunk(source, current, &chunk);
            if self.scan.done() {
                return Ok(true);
            }
            if out_of_time() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn read_chunk(&mut self, source: &[SegLayerRef], current: &Labelmap, chunk: &Chunk) {
        let k = chunk.slice;
        let c = &mut self.counts;
        for (l, to_derived) in &self.involved {
            let layer = &source[*l];
            if !layer.map.is_allocated(k) && !current.is_allocated(k) {
                continue;
            }
            let labels = &layer.map.slice(k)[chunk.pixels.clone()];
            let fractions = layer.fractions.map(|f| &f.slice(k)[chunk.pixels.clone()]);
            let now = &current.slice(k)[chunk.pixels.clone()];
            for (i, (&v, &b)) in labels.iter().zip(now).enumerate() {
                let mut a = to_derived[usize::from(v)];
                if a != 0 && !counts(fractions, i, self.threshold) {
                    a = 0;
                }
                let b = if b != 0 && self.layer_of[usize::from(b)] == *l {
                    b
                } else {
                    0
                };
                if a == b {
                    if a != 0 {
                        c.source[usize::from(a)] += 1;
                        c.current[usize::from(a)] += 1;
                    }
                    continue;
                }
                if a != 0 {
                    c.source[usize::from(a)] += 1;
                    c.removed[usize::from(a)] += 1;
                }
                if b != 0 {
                    c.current[usize::from(b)] += 1;
                    c.added[usize::from(b)] += 1;
                }
            }
        }
        if !chunk.last {
            return;
        }
        let volume = self.volumes[k];
        for (&n, delta) in &mut self.deltas {
            let n = usize::from(n);
            delta.source.add(c.source[n], volume);
            delta.current.add(c.current[n], volume);
            delta.added.add(c.added[n], volume);
            delta.removed.add(c.removed[n], volume);
        }
        for counts in [&mut c.source, &mut c.current, &mut c.added, &mut c.removed] {
            counts.fill(0);
        }
    }

    /// Slices read so far and to read: those written since the derivation.
    pub fn progress(&self) -> (usize, usize) {
        self.scan.progress()
    }

    /// Delta of each segment of the derivation, by its number in the
    /// derived layer, once done.
    pub fn deltas(&self) -> Option<BTreeMap<u8, SegmentDelta>> {
        self.scan.done().then(|| self.deltas.clone())
    }
}

/// [`CompareJob`] run to its end at once.
pub fn compare(
    derivation: &Derivation,
    source: &[SegLayerRef],
    current: &Labelmap,
    voxel_volumes: &[f64],
) -> Result<BTreeMap<u8, SegmentDelta>, SegError> {
    let mut job = CompareJob::new(derivation, source, current, voxel_volumes)?;
    while !job.step(source, current, &mut || false)? {}
    Ok(job.deltas.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Vec3;
    use crate::seg::derive::tests::{auto, derive, refs};

    fn plane(z: f64) -> Option<ImagePlane> {
        Some(ImagePlane {
            position: Vec3::new(0.0, 0.0, z),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 0.5,
            col_spacing: 1.0,
            slice_thickness: None,
        })
    }

    /// One mm³ per voxel.
    const UNIT: [f64; 3] = [1.0; 3];

    fn vol(voxels: u64) -> Volume {
        Volume {
            voxels,
            mm3: voxels as f64,
        }
    }

    #[test]
    fn delta_counts_added_and_removed() {
        let source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        // Foie loses a voxel on slice 1 and gains two on slice 2, where a
        // voxel of Poumon becomes Rein.
        layer.map.set(1, 0, 1, 0);
        layer.map.set(0, 3, 2, 1);
        layer.map.set(1, 3, 2, 1);
        layer.map.set(2, 2, 2, 3);
        let deltas = compare(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        assert_eq!(
            deltas[&1],
            SegmentDelta {
                source: vol(6),
                current: vol(7),
                added: vol(2),
                removed: vol(1)
            }
        );
        assert_eq!(deltas[&1].dice(), 10.0 / 13.0);
        assert_eq!(
            deltas[&2],
            SegmentDelta {
                source: vol(4),
                current: vol(3),
                added: vol(0),
                removed: vol(1)
            }
        );
        assert_eq!(deltas[&2].dice(), 6.0 / 7.0);
        assert_eq!(
            deltas[&3],
            SegmentDelta {
                source: vol(2),
                current: vol(3),
                added: vol(1),
                removed: vol(0)
            }
        );
        assert_eq!(deltas[&3].dice(), 0.8);
        assert!(deltas.values().all(SegmentDelta::changed));
    }

    #[test]
    fn dice_of_an_untouched_segment_is_one() {
        let source = auto();
        let layer = derive(&source, &[1, 2, 3]).remove(0);
        let job = CompareJob::new(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        assert_eq!(job.progress(), (0, 0));
        let deltas = compare(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        for (n, voxels) in [(1, 6), (2, 4), (3, 2)] {
            let d = deltas[&n];
            assert_eq!(
                d,
                SegmentDelta {
                    source: vol(voxels),
                    current: vol(voxels),
                    ..SegmentDelta::default()
                }
            );
            assert_eq!(d.dice(), 1.0);
            assert!(!d.changed());
        }
        // Both empty: 1 too.
        assert_eq!(SegmentDelta::default().dice(), 1.0);
        // A stroke undone by hand: written, read, unchanged.
        let mut layer = layer;
        layer.map.set(3, 3, 0, 1);
        layer.map.set(3, 3, 0, 0);
        let deltas = compare(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        assert_eq!(deltas[&1].dice(), 1.0);
        assert!(!deltas[&1].changed());
    }

    #[test]
    fn only_written_slices_are_scanned() {
        let mut source = auto();
        let mut layer = derive(&source, &[1, 2, 3]).remove(0);
        layer.map.set(3, 3, 2, 2);
        let job = CompareJob::new(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        assert_eq!(job.progress(), (0, 1));
        // Were slice 0 read, the source's change there would show.
        source.layers[0].map.set(3, 3, 0, 1);
        let mut job =
            CompareJob::new(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        while !job.step(&refs(&source), &layer.map, &mut || true).unwrap() {}
        assert_eq!(job.progress(), (1, 1));
        let deltas = job.deltas().unwrap();
        assert!(!deltas[&1].changed());
        assert_eq!(deltas[&1].source, vol(6));
        assert_eq!(
            deltas[&2],
            SegmentDelta {
                source: vol(4),
                current: vol(5),
                added: vol(1),
                removed: vol(0)
            }
        );
        // Not done: no deltas yet; other layers than the job's: refused.
        let job = CompareJob::new(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        assert!(job.deltas().is_none());
        let mut job =
            CompareJob::new(&layer.derivation, &refs(&source), &layer.map, &UNIT).unwrap();
        assert!(job.step(&[], &layer.map, &mut || true).is_err());
        // Volumes for another number of slices: refused.
        assert!(CompareJob::new(&layer.derivation, &refs(&source), &layer.map, &[1.0]).is_err());
    }

    #[test]
    fn volumes_follow_slice_thickness() {
        // Slices 2 then 3 mm apart, pixels of 0.5 × 1 mm: 1, 1.25, 1.5 mm³.
        let planes = [plane(0.0), plane(2.0), plane(5.0)];
        let volumes = voxel_volumes(&planes);
        assert_eq!(volumes, [1.0, 1.25, 1.5]);
        assert_eq!(voxel_volumes(&[None, None]), [1.0, 1.0]);
        let source = auto();
        let mut layer = derive(&source, &[1]).remove(0);
        layer.map.set(3, 3, 2, 1);
        let delta = compare(&layer.derivation, &refs(&source), &layer.map, &volumes).unwrap()[&1];
        // Four voxels on slice 0, two on slice 1, one added on slice 2.
        assert_eq!(delta.source.mm3, 4.0 + 2.0 * 1.25);
        assert_eq!(delta.current.mm3, 4.0 + 2.0 * 1.25 + 1.5);
        assert_eq!(
            delta.added,
            Volume {
                voxels: 1,
                mm3: 1.5
            }
        );
        assert_eq!(delta.removed, Volume::default());
    }

    #[test]
    fn segments_from_several_source_layers_are_compared_with_their_own() {
        let source = crate::seg::derive::tests::multi_label();
        let mut layers = derive(&source, &[1, 2, 3, 4]);
        // Second layer: the lesion (source 2) on (1, 1, 0), inside the liver.
        assert_eq!(layers[1].map.get(1, 1, 0), 1);
        layers[1].map.set(1, 1, 0, 0);
        let deltas = compare(
            &layers[1].derivation,
            &refs(&source),
            &layers[1].map,
            &[1.0; 2],
        )
        .unwrap();
        assert_eq!(
            deltas[&1],
            SegmentDelta {
                source: vol(1),
                current: vol(0),
                added: vol(0),
                removed: vol(1)
            }
        );
        assert_eq!(deltas[&1].dice(), 0.0);
        // First layer: the liver keeps its voxel under the lesion.
        layers[0].map.set(3, 0, 0, 1);
        let deltas = compare(
            &layers[0].derivation,
            &refs(&source),
            &layers[0].map,
            &[1.0; 2],
        )
        .unwrap();
        assert_eq!(deltas[&1].added, vol(1));
        assert_eq!(deltas[&1].removed, vol(0));
        assert!(!deltas[&2].changed());
    }
}
