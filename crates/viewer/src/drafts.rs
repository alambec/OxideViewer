//! Reading draft: what the reader has not saved yet (segmentation layers,
//! annotations and key images), one record per open study (BF-06 decision
//! 8: each item in the draft of its source series' study), as the browser
//! keeps them locally. Pure rules and encoding only; storage and wiring live
//! elsewhere.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use oxideviewer_core::annotation::Annotation;
use oxideviewer_core::draft::{DRAFT_FORMAT_VERSION, assemble, decode_labelmap, encode_slice};
use oxideviewer_core::questionnaire::Answers;
use oxideviewer_core::seg::{Labelmap, Segment};
use oxideviewer_core::stack::ImageStack;
use serde::{Deserialize, Serialize};

use crate::key_images::KeyImage;
use crate::seg_derive::LayerDerivation;

/// Quiet time after the last edit before the draft is written.
pub const DRAFT_DEBOUNCE_MS: i32 = 1500;
/// Main-thread time one step of a draft's encoding may take before the
/// browser gets it back (no task over 50 ms).
pub const DRAFT_STEP_MS: f64 = 8.0;
/// Drafts older than this are purged.
pub const DRAFT_MAX_AGE_DAYS: f64 = 30.0;

const DAY_MS: f64 = 86_400_000.0;

/// Key of a study's draft for one user, by its stable id (`CurrentUser::id`:
/// `iss#sub`; `anonyme` without one).
pub fn record_key(user: Option<&str>, study_uid: &str) -> String {
    format!("{}|{}", user.unwrap_or("anonyme"), study_uid)
}

/// What identifies the grid a labelmap was drawn on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesGeometry {
    pub cols: usize,
    pub rows: usize,
    pub slices: usize,
    pub first_sop: String,
    pub last_sop: String,
}

pub fn geometry_of(stack: &ImageStack, cols: usize, rows: usize) -> SeriesGeometry {
    let n = stack.len();
    let sop = |i: usize| stack.meta(i).sop_instance_uid.clone();
    SeriesGeometry {
        cols,
        rows,
        slices: n,
        first_sop: if n > 0 { sop(0) } else { String::new() },
        last_sop: if n > 0 { sop(n - 1) } else { String::new() },
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerDraft {
    pub series_uid: String,
    pub geometry: SeriesGeometry,
    pub name: String,
    pub segments: Vec<Segment>,
    pub active: u8,
    pub answers: BTreeMap<u8, Answers>,
    /// The reader's Lung-RADS categories by segment, as labels (`"4B"`);
    /// absent from drafts written before Lung-RADS.
    #[serde(default)]
    pub lung_rads: BTreeMap<u8, String>,
    pub no_segment: bool,
    pub stored: Option<(String, String)>,
    /// Index in [`DraftPayload::layers`].
    pub labelmap: usize,
    /// A layer derived from a SEG (BF-30): its source, the numbers of its
    /// segments there, their types and fingerprints; absent from drafts
    /// written before, which still read.
    #[serde(default)]
    pub derivation: Option<LayerDerivation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftRecord {
    pub version: u8,
    pub saved_at_ms: f64,
    pub study_uid: String,
    pub layers: Vec<LayerDraft>,
    pub annotations: Vec<Annotation>,
    /// The key images not stored on the PACS, and only them (BF-26); absent
    /// from drafts written before key images, which still read.
    #[serde(default)]
    pub key_images: Vec<KeyImage>,
    /// The description the key objects would be written with, kept only
    /// with unsaved key images.
    #[serde(default)]
    pub key_description: String,
}

impl DraftRecord {
    /// Nothing left to keep: the stored draft is to be removed.
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty() && self.annotations.is_empty() && self.key_images.is_empty()
    }
}

/// The record of what is unsaved now, or `None` when nothing is (the stored
/// draft is then removed). The description goes with the key images only.
pub fn record_of(
    saved_at_ms: f64,
    study_uid: String,
    layers: Vec<LayerDraft>,
    annotations: Vec<Annotation>,
    key_images: Vec<KeyImage>,
    description: &str,
) -> Option<DraftRecord> {
    let record = DraftRecord {
        version: DRAFT_FORMAT_VERSION,
        saved_at_ms,
        study_uid,
        layers,
        annotations,
        key_description: if key_images.is_empty() {
            String::new()
        } else {
            description.to_owned()
        },
        key_images,
    };
    (!record.is_empty()).then_some(record)
}

/// What one study's draft gathers: layers, their labelmaps, measurements,
/// key images.
type StudyParts = (
    Vec<LayerDraft>,
    Vec<Vec<u8>>,
    Vec<Annotation>,
    Vec<KeyImage>,
);

/// The draft of each open study in `open` (the current first) now
/// (BF-06 decision 8): each layer (with its encoded labelmap), measurement
/// and key image in the record of its source series' study
/// (`study_of_series`; a measurement by `core::comparison::annotation_study`,
/// a key image by its own study); one of no open study in the current
/// study's, kept rather than lost (the draft stays in this browser). `None`
/// for a study with nothing unsaved: its stored draft is removed.
pub fn payloads_by_study(
    saved_at_ms: f64,
    open: &[String],
    layers: Vec<(LayerDraft, Vec<u8>)>,
    annotations: Vec<Annotation>,
    key_images: Vec<KeyImage>,
    description: &str,
    study_of_series: impl Fn(&str) -> Option<String>,
) -> Vec<(String, Option<DraftPayload>)> {
    let Some(first) = open.first() else {
        return Vec::new();
    };
    let place = |study: Option<String>| -> &String {
        study
            .and_then(|s| open.iter().find(|o| **o == s))
            .unwrap_or(first)
    };
    let mut parts: Vec<StudyParts> = open.iter().map(|_| Default::default()).collect();
    let index = |study: &String| open.iter().position(|o| o == study).unwrap_or(0);
    for (mut layer, bytes) in layers {
        let i = index(place(study_of_series(&layer.series_uid)));
        layer.labelmap = parts[i].1.len();
        parts[i].1.push(bytes);
        parts[i].0.push(layer);
    }
    for a in annotations {
        let i = index(place(oxideviewer_core::comparison::annotation_study(
            &a,
            &study_of_series,
        )));
        parts[i].2.push(a);
    }
    for mut k in key_images {
        let own = Some(k.study_uid.trim().to_owned()).filter(|s| !s.is_empty());
        let i = index(place(own.or_else(|| study_of_series(&k.series_uid))));
        // The file of an image made for a key image goes with the labelmaps, the record
        // keeping its place.
        if let Some(d) = k.derived.as_mut() {
            d.blob = d.part10.as_ref().map(|file| {
                parts[i].1.push(file.as_ref().clone());
                parts[i].1.len() - 1
            });
        }
        parts[i].3.push(k);
    }
    open.iter()
        .zip(parts)
        .map(|(study, (layers, maps, annotations, keys))| {
            let record = record_of(
                saved_at_ms,
                study.clone(),
                layers,
                annotations,
                keys,
                description,
            );
            (
                study.clone(),
                record.map(|record| DraftPayload {
                    record,
                    layers: maps,
                }),
            )
        })
        .collect()
}

/// A record and the encoded labelmaps it points to.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftPayload {
    pub record: DraftRecord,
    pub layers: Vec<Vec<u8>>,
}

impl DraftPayload {
    /// JSON of the record.
    pub fn to_meta(&self) -> String {
        serde_json::to_string(&self.record).unwrap_or_default()
    }

    /// The key images of the record, those made for key images with their file again (one
    /// without a file was stored on the PACS before the draft).
    pub fn key_images(&self) -> Vec<KeyImage> {
        self.record
            .key_images
            .iter()
            .map(|k| {
                let mut k = k.clone();
                if let Some(d) = k.derived.as_mut() {
                    d.part10 = d
                        .blob
                        .and_then(|i| self.layers.get(i))
                        .map(|file| std::sync::Arc::new(file.clone()));
                    d.blob = None;
                }
                k
            })
            .collect()
    }

    pub fn from_parts(meta: &str, layers: Vec<Vec<u8>>) -> Result<DraftPayload, String> {
        let record: DraftRecord = serde_json::from_str(meta).map_err(|e| e.to_string())?;
        if record.version != DRAFT_FORMAT_VERSION {
            return Err(format!("unknown draft version {}", record.version));
        }
        if let Some(l) = record.layers.iter().find(|l| l.labelmap >= layers.len()) {
            return Err(format!("layer {} has no labelmap", l.series_uid));
        }
        Ok(DraftPayload { record, layers })
    }
}

pub fn is_expired(saved_at_ms: f64, now_ms: f64) -> bool {
    now_ms - saved_at_ms > DRAFT_MAX_AGE_DAYS * DAY_MS
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftSummary {
    pub saved_at_ms: f64,
    pub layers: usize,
    pub annotations: usize,
    pub key_images: usize,
}

pub fn summary(record: &DraftRecord) -> DraftSummary {
    DraftSummary {
        saved_at_ms: record.saved_at_ms,
        layers: record.layers.len(),
        annotations: record.annotations.len(),
        key_images: record.key_images.len(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectReason {
    /// The series no longer has the grid the layer was drawn on.
    Geometry,
    Unreadable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Restore {
    Layer {
        draft: usize,
        labelmap: Labelmap,
    },
    Rejected {
        series_uid: String,
        reason: RejectReason,
    },
}

/// Labelmap of layer `index` of the payload, if the series still has the
/// geometry it was drawn on. Never panics on a bad index or bytes.
pub fn restore_layer(payload: &DraftPayload, index: usize, current: &SeriesGeometry) -> Restore {
    let Some(layer) = payload.record.layers.get(index) else {
        return Restore::Rejected {
            series_uid: String::new(),
            reason: RejectReason::Unreadable("no such layer".into()),
        };
    };
    let rejected = |reason| Restore::Rejected {
        series_uid: layer.series_uid.clone(),
        reason,
    };
    if &layer.geometry != current {
        return rejected(RejectReason::Geometry);
    }
    let Some(bytes) = payload.layers.get(layer.labelmap) else {
        return rejected(RejectReason::Unreadable("no labelmap".into()));
    };
    match decode_labelmap(bytes) {
        Err(e) => rejected(RejectReason::Unreadable(e.to_string())),
        Ok(map)
            if (map.cols, map.rows, map.slices) != (current.cols, current.rows, current.slices) =>
        {
            rejected(RejectReason::Geometry)
        }
        Ok(labelmap) => Restore::Layer {
            draft: index,
            labelmap,
        },
    }
}

/// Re-encodes only the slices written since the previous call, per layer.
#[derive(Default)]
pub struct SliceCache {
    layers: HashMap<u32, HashMap<usize, (u64, Vec<u8>)>>,
    /// Slices run through `encode_slice` so far (test probe).
    pub(crate) encoded_slices: usize,
}

impl SliceCache {
    /// The record of `map`, every changed slice encoded now.
    pub fn encode(&mut self, layer_id: u32, map: &Labelmap) -> Vec<u8> {
        self.encode_step(layer_id, map, || true)
            .expect("never out of time")
    }

    /// One step of the encoding of `map`: encodes the slices written since
    /// they were last encoded (at least one), asking `more()` after each
    /// whether there is time for another; the record once none is left,
    /// `None` while some are. The labelmap may change between steps: what
    /// changed meanwhile is encoded before the record is given.
    pub fn encode_step(
        &mut self,
        layer_id: u32,
        map: &Labelmap,
        mut more: impl FnMut() -> bool,
    ) -> Option<Vec<u8>> {
        let cache = self.layers.entry(layer_id).or_default();
        // Forget slices no longer allocated.
        cache.retain(|&k, _| k < map.slices && map.is_allocated(k));
        // First slice from `from` written since it was last encoded.
        let changed = |cache: &HashMap<usize, (u64, Vec<u8>)>, from: usize| {
            (from..map.slices).find(|&k| {
                map.is_allocated(k) && cache.get(&k).is_none_or(|(s, _)| *s != map.stamp(k))
            })
        };
        let mut next = changed(cache, 0);
        while let Some(k) = next {
            cache.insert(k, (map.stamp(k), encode_slice(map.slice(k))));
            self.encoded_slices += 1;
            next = changed(cache, k + 1);
            if next.is_some() && !more() {
                return None;
            }
        }
        let mut keys: Vec<usize> = cache.keys().copied().collect();
        keys.sort_unstable();
        let parts: Vec<(u32, &[u8])> = keys
            .iter()
            .map(|k| (*k as u32, cache[k].1.as_slice()))
            .collect();
        Some(assemble(
            map.cols as u32,
            map.rows as u32,
            map.slices as u32,
            &parts,
        ))
    }

    /// Drops what is kept for a removed layer.
    pub fn forget(&mut self, layer_id: u32) {
        self.layers.remove(&layer_id);
    }
}

/// What the resume banner is at: no draft offered, one offered and not
/// answered yet (some study is [`Unanswered`]), or answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerState {
    None,
    Pending,
    Answered,
}

/// The studies whose draft is looked up, or offered by the banner and not
/// answered yet (BF-06): nothing is written for them, neither a record nor
/// its removal, until the reader answered for that study (« Reprendre »
/// done, « Ignorer » done), so that a draft is never overwritten nor
/// removed unseen; the drafts of the other open studies are saved as usual.
/// A study joins when its lookup starts or its draft is offered, and leaves
/// once answered, found without a draft, or closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unanswered(BTreeSet<String>);

impl Unanswered {
    /// The studies `studies`, whose drafts are being looked up.
    pub fn of(studies: &[String]) -> Unanswered {
        Unanswered(studies.iter().cloned().collect())
    }

    /// Study `study`'s draft is offered (or looked up).
    pub fn wait(&mut self, study: &str) {
        self.0.insert(study.to_owned());
    }

    /// The reader answered for `studies` (or they left, or had no draft).
    pub fn answer(&mut self, studies: &[String]) {
        for study in studies {
            self.0.remove(study);
        }
    }

    /// Whether study `study`'s draft may be written or removed now.
    pub fn may_write(&self, study: &str) -> bool {
        !self.0.contains(study)
    }

    /// Whether nothing of the drafts of `studies` may be written now (a
    /// save need not even encode).
    pub fn holds_all(&self, studies: &[String]) -> bool {
        studies.iter().all(|s| self.0.contains(s))
    }

    /// The banner once something changed: pending while any study waits,
    /// else `Answered` if the reader answered before (`answered`), else
    /// `None`.
    pub fn banner(&self, answered: bool) -> BannerState {
        if !self.0.is_empty() {
            BannerState::Pending
        } else if answered {
            BannerState::Answered
        } else {
            BannerState::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_images::KeyImageStore;
    use oxideviewer_core::kos::KeyObjectTitle;

    fn geo(slices: usize, last: &str) -> SeriesGeometry {
        SeriesGeometry {
            cols: 8,
            rows: 8,
            slices,
            first_sop: "1.1".into(),
            last_sop: last.into(),
        }
    }

    fn layer(geometry: SeriesGeometry, labelmap: usize) -> LayerDraft {
        LayerDraft {
            series_uid: "1.9".into(),
            geometry,
            name: "Segmentation".into(),
            segments: vec![],
            active: 1,
            answers: BTreeMap::new(),
            lung_rads: BTreeMap::new(),
            no_segment: false,
            stored: Some(("a".into(), "b".into())),
            labelmap,
            derivation: None,
        }
    }

    fn payload(geometry: SeriesGeometry, map: &Labelmap) -> DraftPayload {
        let mut cache = SliceCache::default();
        DraftPayload {
            record: DraftRecord {
                version: DRAFT_FORMAT_VERSION,
                saved_at_ms: 12.5,
                study_uid: "1.2".into(),
                layers: vec![layer(geometry, 0)],
                annotations: vec![],
                key_images: vec![],
                key_description: String::new(),
            },
            layers: vec![cache.encode(0, map)],
        }
    }

    #[test]
    fn record_key_differs_by_user() {
        assert_ne!(
            record_key(Some("A"), "1.2.3"),
            record_key(Some("B"), "1.2.3")
        );
        assert_eq!(record_key(None, "1.2.3"), "anonyme|1.2.3");
    }

    #[test]
    fn drafts_expire_after_thirty_days() {
        let day = 86_400_000.0;
        assert!(!is_expired(0.0, 29.9 * day));
        assert!(is_expired(0.0, 30.1 * day));
    }

    #[test]
    fn payload_roundtrips_through_meta_and_bytes() {
        let mut map = Labelmap::new(8, 8, 4);
        map.set(1, 2, 3, 1);
        let p = payload(geo(4, "1.4"), &map);
        let back = DraftPayload::from_parts(&p.to_meta(), p.layers.clone()).unwrap();
        assert_eq!(back, p);
        let s = summary(&back.record);
        assert_eq!(
            (s.layers, s.annotations, s.key_images, s.saved_at_ms),
            (1, 0, 0, 12.5)
        );
    }

    /// A draft written before Lung-RADS (no `lung_rads`) still reads; the
    /// choices go through the record.
    #[test]
    fn lung_rads_choices_are_kept_and_optional() {
        let map = Labelmap::new(8, 8, 4);
        let mut p = payload(geo(4, "1.4"), &map);
        p.record.layers[0].lung_rads.insert(1, "4X".into());
        let back = DraftPayload::from_parts(&p.to_meta(), p.layers.clone()).unwrap();
        assert_eq!(
            back.record.layers[0].lung_rads.get(&1).map(String::as_str),
            Some("4X")
        );
        let mut meta: serde_json::Value = serde_json::from_str(&p.to_meta()).unwrap();
        meta["layers"][0]
            .as_object_mut()
            .unwrap()
            .remove("lung_rads");
        let old = DraftPayload::from_parts(&meta.to_string(), p.layers.clone()).unwrap();
        assert!(old.record.layers[0].lung_rads.is_empty());
    }

    /// A derived layer's draft: its source and fingerprints read back, the
    /// layer derived again once restored, every slice checked anew.
    #[test]
    fn draft_round_trips_the_derivation() {
        use oxideviewer_core::seg::{
            DeriveRequest, SegLayerRef, SourceSegRef, derive::derive_layers,
        };
        let mut source = Labelmap::new(8, 8, 4);
        source.set(1, 2, 3, 1);
        source.set(4, 4, 1, 2);
        let named = |n: u8| Segment {
            algorithm: oxideviewer_core::seg::AlgorithmType::Automatic,
            algorithm_name: Some("Model".into()),
            ..Segment::new(n)
        };
        let segments = [named(1), named(2)];
        let layer = derive_layers(
            &[SegLayerRef {
                map: &source,
                segments: &segments,
                fractions: None,
            }],
            DeriveRequest {
                source: SourceSegRef {
                    series_uid: "1.5".into(),
                    sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                    sop_instance_uid: "1.5.1".into(),
                },
                selection: vec![2],
                threshold: 128,
            },
        )
        .unwrap()
        .remove(0);
        let derivation = LayerDerivation {
            derivation: layer.derivation.clone(),
            source_description: "Auto".into(),
            in_place: false,
        };
        let mut p = payload(geo(4, "1.4"), &layer.map);
        p.record.layers[0].segments = layer.segments.clone();
        p.record.layers[0].stored = None;
        p.record.layers[0].derivation = Some(derivation.clone());
        let back = DraftPayload::from_parts(&p.to_meta(), p.layers.clone()).unwrap();
        assert_ne!(layer.derivation.stamp, 0);
        let mut expected = p.clone();
        if let Some(d) = expected.record.layers[0].derivation.as_mut() {
            d.derivation.stamp = 0;
        }
        assert_eq!(back, expected);
        let kept = back.record.layers[0].derivation.as_ref().unwrap();
        assert_eq!(kept.derivation.stamp, 0, "stamps belong to one process");
        assert_eq!(kept.derivation.segments[0].source_number, 2);
        assert_eq!(kept.source_description, "Auto");
        // Restored: derived again, intact, its type kept at export.
        let Restore::Layer { labelmap, .. } = restore_layer(&back, 0, &geo(4, "1.4")) else {
            panic!("not restored");
        };
        let seg = crate::segmentation::SegmentationState::new(8, 8, 4);
        seg.restore_from_draft(&back.record.layers[0], labelmap);
        assert_eq!(seg.derived(), Some(false));
        assert!(seg.needs_saving());
        while !seg.track_changes(&mut || false) {}
        assert!(leptos::prelude::GetUntracked::get_untracked(&seg.modified()).is_empty());
        let exported = seg.export_segments();
        assert_eq!(
            exported[0].algorithm,
            oxideviewer_core::seg::AlgorithmType::Automatic
        );
        assert_eq!(exported[0].algorithm_name.as_deref(), Some("Model"));
    }

    /// A draft written before BF-30 (no `derivation`) still reads.
    #[test]
    fn old_draft_without_derivation_reads() {
        let map = Labelmap::new(8, 8, 4);
        let p = payload(geo(4, "1.4"), &map);
        let mut meta: serde_json::Value = serde_json::from_str(&p.to_meta()).unwrap();
        let layer = meta["layers"][0].as_object_mut().unwrap();
        assert!(layer.remove("derivation").is_some());
        let old = DraftPayload::from_parts(&meta.to_string(), p.layers.clone()).unwrap();
        assert_eq!(old.record.layers[0].derivation, None);
        assert_eq!(old.record, p.record);
    }

    #[test]
    fn payload_refuses_unknown_version_and_bad_index() {
        let map = Labelmap::new(8, 8, 4);
        let mut p = payload(geo(4, "1.4"), &map);
        p.record.version = 2;
        assert!(DraftPayload::from_parts(&p.to_meta(), p.layers.clone()).is_err());
        p.record.version = DRAFT_FORMAT_VERSION;
        p.record.layers[0].labelmap = 5;
        assert!(DraftPayload::from_parts(&p.to_meta(), p.layers.clone()).is_err());
        assert!(DraftPayload::from_parts("not json", vec![]).is_err());
    }

    #[test]
    fn restore_rejects_a_layer_of_another_geometry() {
        let map = Labelmap::new(8, 8, 64);
        let p = payload(geo(64, "1.64"), &map);
        for current in [geo(65, "1.64"), geo(64, "1.99")] {
            match restore_layer(&p, 0, &current) {
                Restore::Rejected { reason, .. } => assert_eq!(reason, RejectReason::Geometry),
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(
            restore_layer(&p, 3, &geo(64, "1.64")),
            Restore::Rejected { .. }
        ));
    }

    #[test]
    fn restore_gives_back_the_labelmap() {
        let mut map = Labelmap::new(8, 8, 4);
        map.set(1, 2, 3, 2);
        let p = payload(geo(4, "1.4"), &map);
        match restore_layer(&p, 0, &geo(4, "1.4")) {
            Restore::Layer { draft, labelmap } => {
                assert_eq!(draft, 0);
                assert_eq!(labelmap, map);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn restore_reports_unreadable_bytes() {
        let map = Labelmap::new(8, 8, 4);
        let mut p = payload(geo(4, "1.4"), &map);
        p.layers[0].truncate(5);
        assert!(matches!(
            restore_layer(&p, 0, &geo(4, "1.4")),
            Restore::Rejected {
                reason: RejectReason::Unreadable(_),
                ..
            }
        ));
    }

    #[test]
    fn slice_cache_reencodes_only_changed_slices() {
        let mut map = Labelmap::new(8, 8, 16);
        for k in [2, 7, 9] {
            map.set(1, 1, k, 1);
        }
        let mut cache = SliceCache::default();
        let first = cache.encode(1, &map);
        assert_eq!(cache.encoded_slices, 3);
        map.set(2, 2, 7, 3);
        let second = cache.encode(1, &map);
        assert_eq!(cache.encoded_slices, 4);
        assert_eq!(second, SliceCache::default().encode(1, &map));
        assert_ne!(first, second);
        assert_eq!(decode_labelmap(&second).unwrap(), map);
        cache.forget(1);
        cache.encode(1, &map);
        assert_eq!(cache.encoded_slices, 7);
    }

    #[test]
    fn encode_step_spreads_the_slices_over_several_steps() {
        let mut map = Labelmap::new(8, 8, 16);
        for k in [1, 4, 6, 9, 15] {
            map.set(1, 1, k, 1);
        }
        let step = |cache: &mut SliceCache, map: &Labelmap| cache.encode_step(3, map, || false);
        let mut cache = SliceCache::default();
        // No time left after each slice: one slice per step, the record
        // with the last one.
        for done in 1..5 {
            assert!(step(&mut cache, &map).is_none());
            assert_eq!(cache.encoded_slices, done);
        }
        let bytes = step(&mut cache, &map).expect("all slices encoded");
        assert_eq!(cache.encoded_slices, 5);
        assert_eq!(bytes, SliceCache::default().encode(3, &map));

        // Slices edited between steps are encoded (again) before the end.
        map.set(2, 2, 4, 2);
        map.set(2, 2, 6, 2);
        assert!(step(&mut cache, &map).is_none());
        map.set(3, 3, 4, 1);
        assert!(step(&mut cache, &map).is_none());
        let bytes = step(&mut cache, &map).expect("all slices encoded");
        assert_eq!(cache.encoded_slices, 8);
        assert_eq!(decode_labelmap(&bytes).unwrap(), map);
        // Nothing changed: the record at once.
        assert_eq!(step(&mut cache, &map), Some(bytes));
        assert_eq!(cache.encoded_slices, 8);
        // As much as time allows in one step.
        let mut full = Labelmap::new(8, 8, 16);
        for k in 0..16 {
            full.set(0, 0, k, 1);
        }
        let mut cache = SliceCache::default();
        assert!(cache.encode_step(4, &full, || true).is_some());
        assert_eq!(cache.encoded_slices, 16);
    }

    fn key(sop: &str, title: KeyObjectTitle) -> KeyImage {
        KeyImage {
            title,
            study_uid: "1.2".into(),
            series_uid: "1.2.3".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".into(),
            sop_uid: sop.into(),
            slice: Some(4),
            slices: Some(10),
            ..KeyImage::default()
        }
    }

    /// A draft written before key images (no `key_images`) still reads, with
    /// an empty list; the version is the same.
    #[test]
    fn old_draft_without_key_images_reads() {
        let map = Labelmap::new(8, 8, 4);
        let p = payload(geo(4, "1.4"), &map);
        let mut meta: serde_json::Value = serde_json::from_str(&p.to_meta()).unwrap();
        let fields = meta.as_object_mut().unwrap();
        assert!(fields.remove("key_images").is_some());
        assert!(fields.remove("key_description").is_some());
        let old = DraftPayload::from_parts(&meta.to_string(), p.layers.clone()).unwrap();
        assert!(old.record.key_images.is_empty());
        assert_eq!(old.record.key_description, "");
        assert_eq!(old.record.version, DRAFT_FORMAT_VERSION);
        assert_eq!(old.record, p.record);
    }

    #[test]
    fn key_images_roundtrip_with_their_description() {
        let map = Labelmap::new(8, 8, 4);
        let mut p = payload(geo(4, "1.4"), &map);
        let mut image = key("1.7", KeyObjectTitle::ForTeaching);
        image.frame = Some(3);
        image.presentation = Some(crate::key_images::PresentationRef {
            series_uid: "1.5".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.11.1".into(),
            sop_uid: "1.5.1".into(),
        });
        p.record.key_images = vec![image];
        p.record.key_description = "Sphères".into();
        let back = DraftPayload::from_parts(&p.to_meta(), p.layers.clone()).unwrap();
        assert_eq!(back, p);
        assert_eq!(summary(&back.record).key_images, 1);
    }

    #[test]
    fn only_unsaved_key_images_are_drafted() {
        let store = KeyImageStore::new();
        let stored = store.add(key("1.1", KeyObjectTitle::OfInterest)).unwrap();
        let kept = store.add(key("1.2", KeyObjectTitle::OfInterest)).unwrap();
        store.mark_saved(&[stored]);
        let drafted: Vec<u32> = store.unsaved().iter().map(|k| k.id).collect();
        assert_eq!(drafted, vec![kept]);
        // Retitled since it was stored: unsaved again.
        store.retitle(stored, KeyObjectTitle::ForTeaching);
        let drafted = store.unsaved();
        assert_eq!(drafted.len(), 2);
        let record = record_of(1.0, "1.2".into(), vec![], vec![], drafted, "d").unwrap();
        assert_eq!(record.key_images.len(), 2);
        assert_eq!(record.key_description, "d");
        // Restored with `add`: the same mark is never unmarked, ids are new.
        let again = KeyImageStore::new();
        for k in record.key_images.clone() {
            assert!(again.add(k).is_some());
        }
        for k in record.key_images {
            assert!(again.add(k).is_none());
        }
        assert_eq!(again.len(), 2);
        assert_eq!(again.unsaved().len(), 2);
    }

    #[test]
    fn draft_is_cleared_when_nothing_is_left() {
        let store = KeyImageStore::new();
        let id = store.add(key("1.1", KeyObjectTitle::OfInterest)).unwrap();
        let now = |store: &KeyImageStore| {
            record_of(1.0, "1.2".into(), vec![], vec![], store.unsaved(), "texte")
        };
        // Key images alone keep a draft, with their description.
        assert_eq!(now(&store).unwrap().key_description, "texte");
        store.mark_saved(&[id]);
        // Stored: nothing left, the record is to be removed.
        assert!(now(&store).is_none());
        // The description alone is no work.
        assert!(now(&KeyImageStore::new()).is_none());
        let empty = record_of(1.0, "1.2".into(), vec![], vec![], vec![], "texte");
        assert!(empty.is_none());
    }

    #[test]
    fn draft_records_are_one_per_study() {
        let open = vec!["cur".to_owned(), "pri".to_owned()];
        let study_of = |series: &str| match series {
            "cur.1" => Some("cur".to_owned()),
            "pri.1" => Some("pri".to_owned()),
            _ => None,
        };
        let on = |series: &str, map: u8| {
            (
                LayerDraft {
                    series_uid: series.into(),
                    ..layer(geo(2, "1.2"), 9)
                },
                vec![map],
            )
        };
        let measure = |series: &str, study: Option<&str>| Annotation {
            series_uid: series.into(),
            study_uid: study.map(str::to_owned),
            ..Default::default()
        };
        let mut prior_key = key("p.1", KeyObjectTitle::OfInterest);
        prior_key.study_uid = "pri".into();
        let mut current_key = key("c.1", KeyObjectTitle::OfInterest);
        current_key.study_uid = "cur".into();
        let drafts = payloads_by_study(
            7.0,
            &open,
            vec![on("pri.1", 1), on("cur.1", 2), on("pri.1", 3)],
            vec![
                measure("cur.1", None),
                // On an MPR plane of the prior's series.
                measure("mpr:Coronal:pri.1", None),
                // Its own study wins.
                measure("cur.1", Some("pri")),
                // Of no open study: kept, in the current study's draft.
                measure("gone", None),
            ],
            vec![prior_key, current_key],
            "Sphères",
            study_of,
        );
        assert_eq!(drafts.len(), 2);
        let (current, prior) = (&drafts[0], &drafts[1]);
        assert_eq!((current.0.as_str(), prior.0.as_str()), ("cur", "pri"));
        let current = current.1.as_ref().unwrap();
        let prior = prior.1.as_ref().unwrap();
        assert_eq!(current.record.study_uid, "cur");
        assert_eq!(prior.record.study_uid, "pri");
        // Each record's layers point to its own labelmaps.
        assert_eq!(prior.record.layers.len(), 2);
        assert_eq!(prior.layers, vec![vec![1], vec![3]]);
        assert_eq!(
            prior
                .record
                .layers
                .iter()
                .map(|l| l.labelmap)
                .collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(current.layers, vec![vec![2]]);
        assert_eq!(current.record.layers[0].labelmap, 0);
        let series = |r: &DraftRecord| -> Vec<String> {
            r.annotations.iter().map(|a| a.series_uid.clone()).collect()
        };
        assert_eq!(series(&current.record), ["cur.1", "gone"]);
        assert_eq!(series(&prior.record), ["mpr:Coronal:pri.1", "cur.1"]);
        assert_eq!(current.record.key_images[0].sop_uid, "c.1");
        assert_eq!(prior.record.key_images[0].sop_uid, "p.1");
        assert_eq!(prior.record.key_description, "Sphères");
        // Each payload reads back on its own.
        for p in [current, prior] {
            assert_eq!(
                &DraftPayload::from_parts(&p.to_meta(), p.layers.clone()).unwrap(),
                p
            );
        }
        // A study with nothing left: its draft removed (`None`).
        let drafts = payloads_by_study(
            8.0,
            &open,
            vec![on("cur.1", 2)],
            Vec::new(),
            Vec::new(),
            "",
            study_of,
        );
        assert!(drafts[0].1.is_some());
        assert_eq!(drafts[1], ("pri".to_owned(), None));
        assert!(
            payloads_by_study(8.0, &[], Vec::new(), Vec::new(), Vec::new(), "", study_of)
                .is_empty()
        );
    }

    #[test]
    fn a_late_answer_does_not_release_a_draft_offered_since() {
        let open = ["cur".to_owned()];
        // The current study's draft is looked up, then offered.
        let mut waiting = Unanswered::of(&open);
        assert!(!waiting.may_write("cur"));
        assert!(waiting.holds_all(&open));
        assert_eq!(waiting.banner(false), BannerState::Pending);
        // « Reprendre » starts on it; meanwhile a prior opens, its draft offered.
        waiting.wait("pri");
        // The restore ends: the current study's draft is answered, the
        // prior's still waits, so nothing is written (nor removed) for it.
        waiting.answer(&open);
        assert!(waiting.may_write("cur"));
        assert!(!waiting.may_write("pri"));
        let drafted = ["cur".to_owned(), "pri".to_owned()];
        assert!(!waiting.holds_all(&drafted));
        assert_eq!(waiting.banner(true), BannerState::Pending);
        // Answered for the prior too.
        waiting.answer(&["pri".to_owned()]);
        assert!(waiting.may_write("pri"));
        assert_eq!(waiting.banner(true), BannerState::Answered);
        // A lookup that found nothing: no banner.
        let mut none = Unanswered::of(&open);
        none.answer(&open);
        assert_eq!(none.banner(false), BannerState::None);
        assert!(Unanswered::default().holds_all(&[]));
    }
}
