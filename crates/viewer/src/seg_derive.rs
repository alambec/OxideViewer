//! « Affiner… » (BF-30, EF-30.1 to 30.4): an editable copy of a SEG loaded
//! read only. Pure rules first (rows and default selection of the dialog,
//! layers receiving the copy, their names, the provenance written at export,
//! what the dialog and the panel say), tested natively; then the work in
//! steps on the main thread (the copy, `core::seg::derive::DeriveJob`; which
//! segments changed, `ChangeTracker`; the comparison with the source,
//! `core::seg::compare::CompareJob`), each step stopping `STEP_MS` after it
//! started, the browser given back between two.

use std::collections::{BTreeMap, BTreeSet};

use leptos::prelude::*;
use oxideviewer_core::seg::{Derivation, Labelmap, SegLayerRef, Segment, SegmentDelta};
use serde::{Deserialize, Serialize};

use crate::data::SeriesStore;
use crate::i18n::{Lang, translate};
use crate::segment_metrics::number_text;
use crate::segmentation::SegmentationState;

/// Main-thread time a step of the copy, of the check of what changed or of
/// the comparison may take: under the 8 ms of a frame, since a step stops
/// at the first chunk past its deadline (about 1 ms later in wasm).
pub const STEP_MS: f64 = 7.0;

/// From this many segments, the dialog has a text filter (decision 3).
pub const DIALOG_FILTER_FROM: usize = 10;

/// From this many segments, a layer of the legend has a text filter and
/// « Tout montrer » / « Tout masquer » (decision 13).
pub const LEGEND_FILTER_FROM: usize = 20;

/// What a derived layer keeps of its source, drafted with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerDerivation {
    pub derivation: Derivation,
    /// Series Description of the source SEG, for the Content Description
    /// written at export.
    #[serde(default)]
    pub source_description: String,
    /// The layer is its source made editable in place (a workflow reading
    /// back its report): only the algorithm types follow the derivation; no
    /// comparison, no provenance.
    #[serde(default)]
    pub in_place: bool,
}

/// Where a derived layer stands against its source (EF-30.4).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Comparison {
    /// Not derived, or derived in place.
    #[default]
    None,
    /// Being computed.
    Pending,
    /// Each derived segment against its source, by number in the layer.
    Ready(BTreeMap<u8, SegmentDelta>),
    /// The source layers are not shown (removed from the display).
    SourceNotShown,
    /// The source series is not in the study (a draft read back).
    SourceNotFound,
}

/// One segment of the source, as a row of the dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceSegment {
    /// Its DICOM Segment Number.
    pub number: u8,
    pub label: String,
    /// Its type and modifiers (« Kidney, Left »).
    pub kind: String,
    pub color: [u8; 3],
    pub visible: bool,
}

/// The type of `segment` with its modifiers, as the dialog shows it:
/// « Kidney, Left ».
pub fn kind_text(segment: &Segment) -> String {
    std::iter::once(&segment.kind)
        .chain(&segment.type_modifiers)
        .map(|c| c.meaning.trim())
        .filter(|m| !m.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The rows of the dialog: the segments of every layer of the source
/// instance (`layers`), by increasing number.
pub fn source_segments(layers: &[Vec<Segment>]) -> Vec<SourceSegment> {
    let mut rows: Vec<SourceSegment> = Vec::new();
    for s in layers.iter().flatten().filter(|s| s.number != 0) {
        if rows.iter().any(|r| r.number == s.number) {
            continue;
        }
        rows.push(SourceSegment {
            number: s.number,
            label: s.label.clone(),
            kind: kind_text(s),
            color: s.color,
            visible: s.visible,
        });
    }
    rows.sort_by_key(|r| r.number);
    rows
}

/// The segments checked when the dialog opens: the visible ones.
pub fn default_selection(rows: &[SourceSegment]) -> BTreeSet<u8> {
    rows.iter()
        .filter(|r| r.visible)
        .map(|r| r.number)
        .collect()
}

/// `text` in lower case, its accented Latin letters bare: what the filters
/// compare.
fn folded(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .collect()
}

/// Whether every word of `query` is found in `label` or `kind`, case and
/// accents aside (an empty query matches everything).
pub fn text_matches(label: &str, kind: &str, query: &str) -> bool {
    let haystack = folded(&format!("{label} {kind}"));
    folded(query)
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

/// Whether `row` matches the filter `query`: every word of it found in its
/// label or its type, case and accents aside.
pub fn filter_matches(row: &SourceSegment, query: &str) -> bool {
    text_matches(&row.label, &row.kind, query)
}

/// Where a derived layer goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerTarget {
    /// Into the edited layer, empty.
    Edited,
    /// Into a new layer.
    New,
}

/// Where each of `count` derived layers goes: the first into the edited
/// layer when it is empty (`edited_empty`, as `layer_for_restore` reads
/// it), the others into new layers.
pub fn target_layers(edited_empty: bool, count: usize) -> Vec<LayerTarget> {
    (0..count)
        .map(|i| {
            if i == 0 && edited_empty {
                LayerTarget::Edited
            } else {
                LayerTarget::New
            }
        })
        .collect()
}

/// Names of `count` derived layers of `source` in `lang`, none of them in
/// `taken`: « <source> (affinée) », then « (affinée 2) »…
pub fn layer_names(source: &str, taken: &[String], count: usize, lang: Lang) -> Vec<String> {
    let source = match source.trim() {
        "" => "Segmentation",
        s => s,
    };
    let name = |n: usize| {
        if n == 1 {
            translate(lang, "{name} (affinée)").replace("{name}", source)
        } else {
            translate(lang, "{name} (affinée {n})")
                .replace("{name}", source)
                .replace("{n}", &n.to_string())
        }
    };
    let mut names = Vec::with_capacity(count);
    let mut n = 1;
    while names.len() < count {
        let candidate = name(n);
        if !taken.contains(&candidate) {
            names.push(candidate);
        }
        n += 1;
    }
    names
}

/// Content Description of a derived SEG (LO, 64 characters at most, cut on
/// a character): « Affinage de « <source series description> » ».
pub fn content_description(source: &str) -> String {
    let source = match source.trim() {
        "" => "Segmentation",
        s => s,
    };
    format!("Affinage de « {source} »")
        .chars()
        .take(64)
        .collect()
}

/// What the dialog says once the copy is made: segments copied and the
/// layers receiving them; the threshold of a FRACTIONAL source (`percent`),
/// the copy being binary.
pub fn summary_lines(
    copied: usize,
    layers: &[String],
    percent: Option<u8>,
    lang: Lang,
) -> Vec<String> {
    let quoted: Vec<String> = layers.iter().map(|n| format!("« {n} »")).collect();
    let first = if layers.len() <= 1 {
        translate(lang, "{n} segment(s) copié(s) dans « {name} ».")
            .replace("{n}", &copied.to_string())
            .replace("{name}", layers.first().map_or("", String::as_str))
    } else {
        translate(lang, "{n} segment(s) copié(s) dans {k} couches : {names}.")
            .replace("{n}", &copied.to_string())
            .replace("{k}", &layers.len().to_string())
            .replace("{names}", &quoted.join(", "))
    };
    let mut lines = vec![first];
    if let Some(p) = percent {
        lines.push(translate(lang, "Seuil {p} % : copie binaire.").replace("{p}", &p.to_string()));
    }
    lines.push(translate(lang, "La source reste affichée en contour pour comparer.").to_owned());
    lines
}

/// « 3 segments modifiés sur 12 ».
pub fn modified_text(modified: usize, total: usize, lang: Lang) -> String {
    translate(lang, "{n} segment(s) modifié(s) sur {total}")
        .replace("{n}", &modified.to_string())
        .replace("{total}", &total.to_string())
}

/// What a segment's delta line says: « +12 mm³ · −4 mm³ · Dice 0,97 ».
pub fn delta_text(delta: &SegmentDelta, lang: Lang) -> String {
    format!(
        "+{} mm³ · −{} mm³ · Dice {}",
        number_text(delta.added.mm3, 0, true, lang),
        number_text(delta.removed.mm3, 0, true, lang),
        number_text(delta.dice(), 2, false, lang),
    )
}

/// What the cell the panel describes does once a copy is made, so that the
/// copy can be painted there: its painting tools act on the series the cell
/// shows, and a 3D cannot be painted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyCell {
    /// The cell shows the copy's series, or an MPR plane of it: unchanged.
    Stay,
    /// The copy lies on the PET fused in the cell (a SEG made on the PET,
    /// drawn over the CT): the PET shown alone there, as « TEP seule » does,
    /// its base kept to fuse it again.
    PetAlone,
    /// The copy's series put in the cell.
    Assign,
}

/// Where the copy lying on series `copy` is painted, the cell showing `cell`
/// (a series, an MPR plane `mpr:…`, a 3D `vrt:…`; `None`: nothing) with the
/// PET `fused_pet` fused in it, if any.
pub fn copy_cell(cell: Option<&str>, fused_pet: Option<&str>, copy: &str) -> CopyCell {
    let Some(cell) = cell.filter(|c| crate::vrt::vrt_base(c).is_none()) else {
        return CopyCell::Assign;
    };
    if crate::fusion::mpr_source(cell) == copy {
        CopyCell::Stay
    } else if fused_pet == Some(copy) {
        CopyCell::PetAlone
    } else {
        CopyCell::Assign
    }
}

/// Volume of each segment of the source in each stored fraction (`× 255`;
/// a BINARY layer's voxels count as 255), summed slice by slice, so that the
/// dialog gives it at any threshold.
#[derive(Debug, Clone)]
pub struct VolumeCount {
    mm3: Vec<f64>,
}

impl Default for VolumeCount {
    fn default() -> Self {
        VolumeCount {
            mm3: vec![0.0; 256 * 256],
        }
    }
}

impl VolumeCount {
    /// Counts one slice of a source layer: its labels, their fractions,
    /// and the volume of one of its voxels.
    pub fn add_slice(&mut self, labels: &[u8], fractions: Option<&[u8]>, voxel_volume: f64) {
        match fractions.filter(|f| f.len() == labels.len()) {
            Some(fractions) => {
                for (&v, &f) in labels.iter().zip(fractions) {
                    if v != 0 {
                        self.mm3[usize::from(v) * 256 + usize::from(f)] += voxel_volume;
                    }
                }
            }
            None => {
                let mut counts = [0u32; 256];
                for &v in labels {
                    counts[usize::from(v)] += 1;
                }
                for (v, &n) in counts.iter().enumerate().skip(1) {
                    if n > 0 {
                        self.mm3[v * 256 + 255] += f64::from(n) * voxel_volume;
                    }
                }
            }
        }
    }

    /// Volume of segment `number` from fraction `threshold` (at least 1).
    pub fn mm3(&self, number: u8, threshold: u8) -> f64 {
        let at = usize::from(number) * 256;
        self.mm3[at + usize::from(threshold.max(1))..at + 256]
            .iter()
            .sum()
    }
}

/// The DICOM numbers of the source instance `sop` copied into a derived
/// layer that is shown (`derived`: each derived layer's source instance,
/// source numbers — `SegmentationState::derived_copies` — and whether it is
/// shown): the 3D leaves those source segments out, drawn by
/// the copy (decision 10).
pub fn copied_into_shown(derived: &[(String, BTreeSet<u8>, bool)], sop: &str) -> BTreeSet<u8> {
    derived
        .iter()
        .filter(|(source, _, shown)| *shown && source == sop)
        .flat_map(|(_, numbers, _)| numbers.iter().copied())
        .collect()
}

/// Borrows the labelmaps and fractions of `layers` together and gives them
/// to `f` as the core reads a SEG instance's layers.
pub fn with_layer_refs<T>(layers: &[SegmentationState], f: impl FnOnce(&[SegLayerRef]) -> T) -> T {
    let maps: Vec<std::cell::Ref<'_, Labelmap>> = layers.iter().map(|s| s.labelmap_ref()).collect();
    let fractions: Vec<std::cell::Ref<'_, Option<Labelmap>>> =
        layers.iter().map(|s| s.fractions_ref()).collect();
    // Borrowed, never copied (each step of a job reads them).
    let segments: Vec<_> = layers
        .iter()
        .map(|s| s.segments().try_read_untracked())
        .collect();
    let refs: Vec<SegLayerRef> = maps
        .iter()
        .zip(&fractions)
        .zip(&segments)
        .map(|((map, fractions), segments)| SegLayerRef {
            map,
            segments: segments.as_ref().map_or(&[][..], |s| s.as_slice()),
            fractions: fractions.as_ref(),
        })
        .collect();
    f(&refs)
}

/// The read-only layers of `store` loaded from SEG instance `sop`, bottom
/// to top: the layers of the source (several for a SEG whose segments
/// overlap). Untracked; empty once the store is gone.
pub fn source_layers(store: &SeriesStore, sop: &str) -> Vec<SegmentationState> {
    store
        .segmentations_untracked()
        .into_iter()
        .filter(|s| {
            s.read_only().try_get_untracked() == Some(true)
                && s.sop_uid()
                    .try_with_untracked(|u| u.as_deref() == Some(sop))
                    == Some(true)
        })
        .collect()
}

/// Whether every layer of `layers` is still a layer of `store`.
/// Whether every layer of `layers` is still a layer of `store`, and the
/// store still open: a study closed disposes of its stores at once, while
/// their layers stay listed until their owner goes, a moment later.
fn still_there(store: &SeriesStore, layers: &[SegmentationState]) -> bool {
    if store.is_disposed() {
        return false;
    }
    let now = store.segmentations_untracked();
    !layers.is_empty() && layers.iter().all(|l| now.contains(l))
}

/// The layer of `store` a first copy goes into (decision 4, as
/// `layer_for_restore`): the edited one when it is empty — editable, no
/// labelled voxel, no answer, no « no segment », not derived; else none.
pub fn empty_edited_layer(store: &SeriesStore) -> Option<SegmentationState> {
    let active = store.active_segmentation().try_get_untracked()?;
    store.segmentations_untracked().into_iter().find(|s| {
        s.id() == active
            && s.read_only().try_get_untracked() == Some(false)
            && s.voxels().try_get_untracked() == Some(0)
            && s.answers().try_with_untracked(BTreeMap::is_empty) == Some(true)
            && s.no_segment().try_get_untracked() == Some(false)
            && untrack(|| s.derived()).is_none()
    })
}

/// A source layer drawn in outline only (its edges, no fill), so that the
/// copy filled over it shows at a glance where it departs from it; its
/// opacity slider fills it again.
fn as_outline(layer: &SegmentationState) {
    layer.outline().try_set(true);
    layer.opacity().try_set(0.0);
}

/// The source of the layers derived from SEG instance `sop` on `store`
/// goes in outline, the copy filled over it (decision 2): when it is
/// loaded again after the derivation (a draft read back, a source shown
/// again).
pub fn outline_sources(store: &SeriesStore, sop: &str) {
    let derived = store.segmentations_untracked().iter().any(|s| {
        s.derived_source()
            .is_some_and(|source| source.sop_instance_uid == sop)
            && s.derived() == Some(false)
    });
    if derived {
        for layer in source_layers(store, sop) {
            as_outline(&layer);
        }
    }
}

/// After a draft is read back, the source of each derived layer restored
/// (`derived`: its store, the layer, its source), in outline under it
/// (decision 11): already loaded, it goes in outline; its series in the
/// study (`in_study`), it is loaded again read only (`reload` of its
/// series and instance, once per instance; `outline_sources` then outlines it); else the layer's source is
/// lost and its comparison says so. Returns how many sources are lost.
pub fn restore_sources(
    derived: Vec<(
        SeriesStore,
        SegmentationState,
        oxideviewer_core::seg::SourceSegRef,
    )>,
    in_study: impl Fn(&str) -> bool,
    reload: impl Fn(String, String),
) -> usize {
    let mut reloaded: Vec<String> = Vec::new();
    let mut lost = 0;
    for (store, seg, source) in derived {
        let sop = &source.sop_instance_uid;
        if !source_layers(&store, sop).is_empty() {
            outline_sources(&store, sop);
        } else if in_study(&source.series_uid) {
            if !reloaded.contains(sop) {
                reloaded.push(sop.clone());
                reload(source.series_uid.clone(), sop.clone());
            }
        } else {
            seg.set_source_lost(true);
            seg.comparison().try_set(Comparison::SourceNotFound);
            lost += 1;
        }
    }
    lost
}

/// What « Affiner » asks.
#[derive(Clone)]
pub struct DeriveAsk {
    /// The series' store (never an MPR plane's).
    pub store: SeriesStore,
    pub source: oxideviewer_core::seg::SourceSegRef,
    /// Series Description of the source SEG.
    pub source_description: String,
    /// DICOM numbers of the segments checked.
    pub selection: Vec<u8>,
    /// Smallest fraction copied (`× 255`) of a FRACTIONAL source.
    pub threshold: u8,
    /// The threshold in percent when the source is FRACTIONAL.
    pub percent: Option<u8>,
}

/// How a derivation ended.
pub enum DeriveEnd {
    /// The layers made (the first one edited) and what the dialog says.
    Done {
        layers: Vec<SegmentationState>,
        lines: Vec<String>,
    },
    /// Cancelled, or the dialog closed: nothing made.
    Cancelled,
    /// Nothing made, for this reason.
    Failed(String),
}

/// `performance.now()`.
fn now() -> f64 {
    crate::components::viewport::now_ms()
}

/// Copies `ask.selection` of the source into new layers of `ask.store`, in
/// steps of `STEP_MS` (decision 9): `progress` gets the slices read and to
/// read after each, and stops the work by answering `false` (cancelled,
/// dialog gone). Nothing is made unless the work ends while the source
/// layers are still on the store; the layers are then placed at once.
pub async fn run(ask: DeriveAsk, progress: impl Fn((usize, usize)) -> bool) -> DeriveEnd {
    use oxideviewer_core::seg::{DeriveJob, DeriveRequest};
    let gone = || {
        DeriveEnd::Failed(crate::i18n::tr("la source a été retirée : rien n'a été créé").to_owned())
    };
    let sources = source_layers(&ask.store, &ask.source.sop_instance_uid);
    if sources.is_empty() {
        return gone();
    }
    let request = DeriveRequest {
        source: ask.source.clone(),
        selection: ask.selection.clone(),
        threshold: ask.threshold,
    };
    let mut job = match with_layer_refs(&sources, |refs| DeriveJob::new(refs, request)) {
        Ok(job) => job,
        Err(e) => return DeriveEnd::Failed(e.to_string()),
    };
    loop {
        if !progress(job.progress()) {
            return DeriveEnd::Cancelled;
        }
        if !still_there(&ask.store, &sources) {
            return gone();
        }
        let deadline = now() + STEP_MS;
        match with_layer_refs(&sources, |refs| job.step(refs, &mut || now() >= deadline)) {
            Ok(true) => break,
            Ok(false) => crate::pages::viewer::yield_now().await,
            Err(e) => return DeriveEnd::Failed(e.to_string()),
        }
    }
    if !progress(job.progress()) {
        return DeriveEnd::Cancelled;
    }
    let Some(layers) = job.finish() else {
        return gone();
    };
    match place(&ask, &sources, layers) {
        Ok((layers, names, copied)) => DeriveEnd::Done {
            layers,
            lines: summary_lines(copied, &names, ask.percent, untrack(crate::i18n::lang)),
        },
        Err(reason) => DeriveEnd::Failed(reason),
    }
}

/// Puts the derived layers on the store, under its owner (decision 4): the
/// first into the edited layer when it is empty, the others into new
/// layers; the first becomes the edited one, the source goes in outline.
/// All or nothing: the source layers must still be on the open store, and
/// every new layer is made before any is filled (those made are removed if
/// one cannot be). The layers, their names and the segments copied; else
/// why nothing was made.
pub fn place(
    ask: &DeriveAsk,
    sources: &[SegmentationState],
    derived: Vec<oxideviewer_core::seg::DerivedLayer>,
) -> Result<(Vec<SegmentationState>, Vec<String>, usize), String> {
    let gone = || crate::i18n::tr("la source a été retirée : rien n'a été créé").to_owned();
    let store = &ask.store;
    if !still_there(store, sources) {
        return Err(gone());
    }
    let active = store
        .active_segmentation()
        .try_get_untracked()
        .ok_or_else(gone)?;
    let edited = empty_edited_layer(store);
    let taken: Vec<String> = store
        .segmentations_untracked()
        .iter()
        .filter_map(|s| s.name().try_get_untracked())
        .collect();
    let names = layer_names(
        &ask.source_description,
        &taken,
        derived.len(),
        untrack(crate::i18n::lang),
    );
    let targets = target_layers(edited.is_some(), derived.len());
    // Every layer first.
    let mut layers = Vec::with_capacity(targets.len());
    for (target, name) in targets.iter().zip(&names) {
        let made = match target {
            LayerTarget::Edited => edited.clone(),
            LayerTarget::New => store.add_segmentation(name),
        };
        match made {
            Some(seg) => layers.push((seg, *target)),
            None => {
                for (seg, target) in &layers {
                    if *target == LayerTarget::New {
                        store.remove_segmentation(seg.id());
                    }
                }
                store.active_segmentation().try_set(active);
                return Err(crate::i18n::tr(
                    "la série ne prend pas de nouvelle segmentation : rien n'a été créé",
                )
                .to_owned());
            }
        }
    }
    // Then their content.
    let mut copied = 0;
    let mut made = Vec::with_capacity(layers.len());
    for ((seg, _), (layer, name)) in layers.into_iter().zip(derived.into_iter().zip(&names)) {
        copied += layer.segments.len();
        seg.name().try_set(name.clone());
        seg.replace(layer.map, layer.segments);
        seg.set_derivation(LayerDerivation {
            derivation: layer.derivation,
            source_description: ask.source_description.clone(),
            in_place: false,
        });
        made.push(seg);
    }
    if let Some(first) = made.first() {
        store.active_segmentation().try_set(first.id());
    }
    for source in sources {
        as_outline(source);
    }
    Ok((made, names, copied))
}

/// Keeps `modified` and `comparison` of the derived layers of the stores
/// `opened` up to date: after each change of their labelmap (end of a
/// stroke, undo, a segment removed), of their derivation, and whenever
/// layers come and go (a source removed from the display or loaded again).
pub fn watch(opened: RwSignal<Vec<SeriesStore>>) {
    // What each derived layer was last refreshed for: its labelmap (end of
    // stroke, replacement) and how many layers of its source are shown.
    let seen = StoredValue::new(std::collections::HashMap::<u32, (u64, u64, usize)>::new());
    Effect::new(move |_| {
        let mut now = std::collections::HashMap::new();
        for store in opened.get() {
            let Some(layers) = store.try_segmentations() else {
                continue;
            };
            for seg in &layers {
                let Some(in_place) = seg.derived() else {
                    continue;
                };
                let sources = seg.derived_source().map_or(0, |source| {
                    layers
                        .iter()
                        .filter(|l| {
                            l.read_only().get_untracked()
                                && l.sop_uid().with_untracked(|u| {
                                    u.as_deref() == Some(source.sop_instance_uid.as_str())
                                })
                        })
                        .count()
                });
                let key = (seg.settled(), seg.map_generation(), sources);
                if seen.try_with_value(|s| s.get(&seg.id()) != Some(&key)) != Some(false) {
                    refresh(store.clone(), seg.clone(), in_place);
                }
                now.insert(seg.id(), key);
            }
        }
        seen.try_set_value(now);
    });
}

/// One refresh of a derived layer, in steps: which segments changed
/// (`ChangeTracker`, only the slices written since its last look), then,
/// unless derived in place, each segment against its source when its
/// layers are on the store (`CompareJob`, only the slices written since
/// the derivation). A newer refresh of the layer stops it.
fn refresh(store: SeriesStore, seg: SegmentationState, in_place: bool) {
    let ticket = seg.begin_refresh();
    leptos::task::spawn_local(async move {
        loop {
            if !seg.refresh_current(ticket) {
                return;
            }
            let deadline = now() + STEP_MS;
            if seg.track_changes(&mut || now() >= deadline) {
                break;
            }
            crate::pages::viewer::yield_now().await;
        }
        if in_place {
            return;
        }
        let compared = compare(&store, &seg, ticket).await;
        if let Some(comparison) = compared
            && seg.refresh_current(ticket)
        {
            seg.comparison().try_set(comparison);
        }
    });
}

/// The comparison of derived layer `seg` with its source; `None` when a
/// newer refresh took over.
async fn compare(store: &SeriesStore, seg: &SegmentationState, ticket: u64) -> Option<Comparison> {
    use oxideviewer_core::seg::{CompareJob, voxel_volumes};
    if seg.source_lost() {
        return Some(Comparison::SourceNotFound);
    }
    let sop = seg.derived_source()?.sop_instance_uid;
    let sources = source_layers(store, &sop);
    if sources.is_empty() {
        return Some(Comparison::SourceNotShown);
    }
    let stack = store.stack_untracked()?.ok()?;
    let planes: Vec<_> = (0..stack.len()).map(|k| stack.plane(k)).collect();
    let volumes = voxel_volumes(&planes);
    let job = with_layer_refs(&sources, |refs| {
        seg.with_labelmap(|map| {
            seg.with_derivation(|info| CompareJob::new(&info.derivation, refs, map, &volumes))
        })
    })?;
    let Ok(mut job) = job else {
        return Some(Comparison::SourceNotShown);
    };
    loop {
        if !seg.refresh_current(ticket) {
            return None;
        }
        let deadline = now() + STEP_MS;
        let step = with_layer_refs(&sources, |refs| {
            seg.with_labelmap(|map| job.step(refs, map, &mut || now() >= deadline))
        });
        match step {
            Ok(true) => break,
            Ok(false) => crate::pages::viewer::yield_now().await,
            Err(_) => return Some(Comparison::SourceNotShown),
        }
    }
    job.deltas().map(Comparison::Ready)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{has_english, set_lang};
    use oxideviewer_core::seg::Code;
    use oxideviewer_core::seg::compare::Volume;

    fn code(value: &str, meaning: &str) -> Code {
        Code {
            value: value.into(),
            scheme: "SCT".into(),
            meaning: meaning.into(),
        }
    }

    fn segment(number: u8, label: &str, kind: &str, visible: bool) -> Segment {
        Segment {
            label: label.into(),
            kind: code("1", kind),
            visible,
            ..Segment::new(number)
        }
    }

    fn rows() -> Vec<SourceSegment> {
        let mut kidney = segment(3, "Rein, droit", "Kidney", true);
        kidney.type_modifiers = vec![code("24028007", "Right")];
        source_segments(&[
            vec![segment(1, "Foie", "Liver", true), kidney],
            vec![segment(2, "Poumon, gauche", "Lung", false)],
        ])
    }

    #[test]
    fn the_copy_is_painted_where_its_series_is_shown() {
        // The cell shows the copy's series, or an MPR plane of it: unchanged.
        assert_eq!(copy_cell(Some("ct"), None, "ct"), CopyCell::Stay);
        assert_eq!(
            copy_cell(Some("mpr:Coronal:pt"), None, "pt"),
            CopyCell::Stay
        );
        // A SEG made on the PET fused over the CT: the PET alone in the cell.
        assert_eq!(copy_cell(Some("ct"), Some("pt"), "pt"), CopyCell::PetAlone);
        assert_eq!(
            copy_cell(Some("mpr:Axial:ct"), Some("pt"), "pt"),
            CopyCell::PetAlone
        );
        // The copy on the CT under a fused PET: the CT stays.
        assert_eq!(copy_cell(Some("ct"), Some("pt"), "ct"), CopyCell::Stay);
        // Another series, a 3D (never painted), an empty cell: the copy's series put there.
        assert_eq!(copy_cell(Some("mr"), Some("pt"), "ct"), CopyCell::Assign);
        assert_eq!(copy_cell(Some("vrt:ct"), None, "ct"), CopyCell::Assign);
        assert_eq!(
            copy_cell(Some("vrt:ct"), Some("pt"), "pt"),
            CopyCell::Assign
        );
        assert_eq!(copy_cell(None, None, "ct"), CopyCell::Assign);
    }

    #[test]
    fn default_selection_is_the_visible_segments() {
        let rows = rows();
        let numbers: Vec<u8> = rows.iter().map(|r| r.number).collect();
        assert_eq!(numbers, [1, 2, 3]);
        assert_eq!(rows[2].kind, "Kidney, Right");
        assert_eq!(rows[0].kind, "Liver");
        assert_eq!(default_selection(&rows), BTreeSet::from([1, 3]));
        // A segment listed by two layers (never in a SEG) is listed once.
        let twice = source_segments(&[
            vec![segment(1, "A", "X", true)],
            vec![segment(1, "A", "X", true)],
        ]);
        assert_eq!(twice.len(), 1);
    }

    #[test]
    fn filter_matches_label_and_type() {
        let rows = rows();
        let shown = |query: &str| -> Vec<u8> {
            rows.iter()
                .filter(|r| filter_matches(r, query))
                .map(|r| r.number)
                .collect()
        };
        assert_eq!(shown(""), [1, 2, 3]);
        assert_eq!(shown("  "), [1, 2, 3]);
        assert_eq!(shown("foie"), [1]);
        // By type and modifier, case and accents aside.
        assert_eq!(shown("KIDNEY"), [3]);
        assert_eq!(shown("right"), [3]);
        assert_eq!(shown("poumon gauche"), [2]);
        assert_eq!(shown("POUMON lung"), [2]);
        assert_eq!(shown("foïe"), [1]);
        assert_eq!(shown("rein gauche"), Vec::<u8>::new());
    }

    #[test]
    fn first_copy_goes_into_an_empty_edited_layer() {
        use LayerTarget::{Edited, New};
        assert_eq!(target_layers(true, 1), [Edited]);
        assert_eq!(target_layers(true, 3), [Edited, New, New]);
        assert_eq!(target_layers(false, 2), [New, New]);
        assert!(target_layers(true, 0).is_empty());
    }

    #[test]
    fn layer_names_follow_the_source() {
        let none: Vec<String> = Vec::new();
        assert_eq!(
            layer_names("Segmentation automatique", &none, 1, Lang::Fr),
            ["Segmentation automatique (affinée)"]
        );
        assert_eq!(
            layer_names("Chevauchement", &none, 2, Lang::Fr),
            ["Chevauchement (affinée)", "Chevauchement (affinée 2)"]
        );
        // A second derivation of the same source: the next free names.
        let taken = vec![
            "Chevauchement (affinée)".to_owned(),
            "Chevauchement (affinée 2)".to_owned(),
        ];
        assert_eq!(
            layer_names("Chevauchement", &taken, 1, Lang::Fr),
            ["Chevauchement (affinée 3)"]
        );
        assert_eq!(
            layer_names("Auto", &none, 2, Lang::En),
            ["Auto (refined)", "Auto (refined 2)"]
        );
        assert_eq!(
            layer_names("Auto", &none, 1, Lang::De),
            ["Auto (verfeinert)"]
        );
        // An empty source name: « Segmentation ».
        assert_eq!(
            layer_names("  ", &none, 1, Lang::Fr),
            ["Segmentation (affinée)"]
        );
    }

    #[test]
    fn content_description_names_the_source() {
        assert_eq!(
            content_description("Segmentation automatique"),
            "Affinage de « Segmentation automatique »"
        );
        // LO: 64 characters, cut between two (never inside an accented one).
        let long = "é".repeat(80);
        let text = content_description(&long);
        assert_eq!(text.chars().count(), 64);
        assert!(text.starts_with("Affinage de « éé"));
        assert_eq!(content_description(" "), "Affinage de « Segmentation »");
    }

    #[test]
    fn summary_lines_name_threshold_and_layers() {
        let one = summary_lines(3, &["Auto (affinée)".to_owned()], None, Lang::Fr);
        assert_eq!(one.len(), 2);
        assert!(
            one[0].contains('3') && one[0].contains("« Auto (affinée) »"),
            "{one:?}"
        );
        assert!(!one.iter().any(|l| l.contains('%')));
        let two = summary_lines(
            4,
            &["P (affinée)".to_owned(), "P (affinée 2)".to_owned()],
            Some(80),
            Lang::Fr,
        );
        assert!(two[0].contains("2 couches"), "{two:?}");
        assert!(two[0].contains("« P (affinée) »") && two[0].contains("« P (affinée 2) »"));
        assert!(
            two.iter()
                .any(|l| l.contains("80 %") && l.contains("binaire")),
            "{two:?}"
        );
        // In English too.
        let english = summary_lines(1, &["A".to_owned()], Some(50), Lang::En);
        assert!(
            english
                .iter()
                .any(|l| l.contains("50 %") && l.contains("binary")),
            "{english:?}"
        );
        assert_eq!(
            modified_text(3, 12, Lang::Fr),
            "3 segment(s) modifié(s) sur 12"
        );
        assert_eq!(
            modified_text(0, 3, Lang::En),
            "0 segment(s) modified out of 3"
        );
    }

    #[test]
    fn delta_lines_give_volumes_and_dice() {
        let volume = |voxels: u64, mm3: f64| Volume { voxels, mm3 };
        let delta = SegmentDelta {
            source: volume(100, 200.0),
            current: volume(104, 208.0),
            added: volume(6, 12.0),
            removed: volume(2, 4.0),
        };
        assert_eq!(delta_text(&delta, Lang::Fr), "+12 mm³ · −4 mm³ · Dice 0,96");
        assert_eq!(delta_text(&delta, Lang::En), "+12 mm³ · −4 mm³ · Dice 0.96");
    }

    #[test]
    fn volumes_follow_the_threshold() {
        let mut count = VolumeCount::default();
        count.add_slice(&[1, 1, 2, 0], None, 2.0);
        count.add_slice(&[1, 2, 2, 0], Some(&[255, 128, 50, 0]), 0.5);
        assert_eq!(count.mm3(1, 1), 4.5);
        assert_eq!(count.mm3(2, 1), 3.0);
        assert_eq!(count.mm3(2, 128), 2.5);
        assert_eq!(count.mm3(2, 129), 2.0);
        assert_eq!(count.mm3(2, 0), 3.0);
        assert_eq!(count.mm3(9, 1), 0.0);
    }

    #[test]
    fn copied_source_segments_are_left_out_while_their_copy_is_shown() {
        let copy = |sop: &str, numbers: &[u8], shown: bool| {
            (
                sop.to_owned(),
                numbers.iter().copied().collect::<BTreeSet<u8>>(),
                shown,
            )
        };
        let (a, b, other) = (
            copy("1.5.1", &[1, 3], true),
            copy("1.5.1", &[2], false),
            copy("1.6.1", &[4], true),
        );
        assert_eq!(
            copied_into_shown(&[a.clone(), b.clone(), other], "1.5.1"),
            BTreeSet::from([1, 3])
        );
        let b_shown = copy("1.5.1", &[2], true);
        assert_eq!(
            copied_into_shown(&[a, b_shown], "1.5.1"),
            BTreeSet::from([1, 2, 3])
        );
        assert!(copied_into_shown(&[copy("1.5.1", &[1], false)], "1.5.1").is_empty());
        // What a derived layer gives: its source and the numbers it copied.
        let source = derived_layer_of_source();
        assert_eq!(
            source.1.derived_copies(),
            Some(("1.5.1".to_owned(), BTreeSet::from([1, 3])))
        );
    }

    /// A 4 × 4 × 3 series with an empty edited layer and, over it, a SEG
    /// « 1.5.1 » loaded read only: Foie (1) on slice 0, Rein (3) on slice 2.
    fn source_on_store() -> (SeriesStore, SegmentationState, SegmentationState) {
        let store = SeriesStore::loaded_for_test(crate::data::test_axial_stack(4, 3));
        let edited = store.add_segmentation("Segmentation").unwrap();
        let source = store.add_read_only_segmentation("Auto").unwrap();
        let mut map = Labelmap::new(4, 4, 3);
        map.set(0, 0, 0, 1);
        map.set(1, 0, 0, 1);
        map.set(3, 3, 2, 3);
        source.replace(
            map,
            vec![
                segment(1, "Foie", "Liver", true),
                segment(3, "Rein", "Kidney", true),
            ],
        );
        source.mark_stored(source.snapshot(), "1.5", "1.5.1");
        source.mark_numbered_as_loaded();
        (store, edited, source)
    }

    fn ask(store: &SeriesStore) -> DeriveAsk {
        DeriveAsk {
            store: store.clone(),
            source: oxideviewer_core::seg::SourceSegRef {
                series_uid: "1.5".into(),
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                sop_instance_uid: "1.5.1".into(),
            },
            source_description: "Auto".into(),
            selection: vec![1, 3],
            threshold: 128,
            percent: None,
        }
    }

    /// The copy of the source as `run` makes it, then placed.
    fn derive_and_place(
        store: &SeriesStore,
    ) -> Result<(Vec<SegmentationState>, Vec<String>, usize), String> {
        let ask = ask(store);
        let sources = source_layers(store, "1.5.1");
        let layers = with_layer_refs(&sources, |refs| {
            oxideviewer_core::seg::derive::derive_layers(
                refs,
                oxideviewer_core::seg::DeriveRequest {
                    source: ask.source.clone(),
                    selection: ask.selection.clone(),
                    threshold: ask.threshold,
                },
            )
        })
        .unwrap();
        place(&ask, &sources, layers)
    }

    /// The layer the derived layer of the source on a store is (with it).
    fn derived_layer_of_source() -> (SeriesStore, SegmentationState) {
        let (store, ..) = source_on_store();
        let (made, ..) = derive_and_place(&store).unwrap();
        (store, made.into_iter().next().unwrap())
    }

    #[test]
    fn the_copy_takes_the_edited_layer_only_when_it_is_really_empty() {
        set_lang(Lang::Fr);
        // Empty: the copy goes into it, which stays the edited layer.
        let (store, edited, source) = source_on_store();
        assert_eq!(
            empty_edited_layer(&store).map(|s| s.id()),
            Some(edited.id())
        );
        let (made, names, copied) = derive_and_place(&store).unwrap();
        assert_eq!(
            made.iter().map(|s| s.id()).collect::<Vec<_>>(),
            [edited.id()]
        );
        assert_eq!(
            (names.as_slice(), copied),
            (&["Auto (affinée)".to_owned()][..], 2)
        );
        assert_eq!(store.active_segmentation().get_untracked(), edited.id());
        assert_eq!(edited.voxels().get_untracked(), 3);
        assert!(source.outline().get_untracked());
        assert_eq!(source.opacity().get_untracked(), 0.0);
        // Now derived: a second copy goes into a new layer, named apart.
        assert!(empty_edited_layer(&store).is_none());
        let (again, names, _) = derive_and_place(&store).unwrap();
        assert_ne!(again[0].id(), edited.id());
        assert_eq!(names, ["Auto (affinée 2)"]);
        // Each thing that holds the reader's work keeps the edited layer.
        let holds = |work: &dyn Fn(&SegmentationState)| {
            let (store, edited, _) = source_on_store();
            work(&edited);
            assert!(empty_edited_layer(&store).is_none());
            let (made, ..) = derive_and_place(&store).unwrap();
            assert_ne!(made[0].id(), edited.id());
            assert_eq!(store.active_segmentation().get_untracked(), made[0].id());
        };
        holds(&|seg| {
            seg.begin_stroke(1);
            seg.edit(|m| {
                m.set(2, 2, 1, 1);
                1
            });
            seg.end_stroke();
        });
        holds(&|seg| seg.answers().set(BTreeMap::from([(1, Default::default())])));
        holds(&|seg| seg.no_segment().set(true));
        // A read-only edited layer (none editable) is never taken.
        let (store, edited, _) = source_on_store();
        edited.read_only().set(true);
        assert!(empty_edited_layer(&store).is_none());
    }

    #[test]
    fn a_closed_study_gets_nothing() {
        set_lang(Lang::Fr);
        let (store, edited, source) = source_on_store();
        let before = store.segmentations_untracked().len();
        let opacity = source.opacity().get_untracked();
        // The study closes: its stores are disposed at once, their layers
        // stay listed until their owner goes.
        store.dispose();
        let Err(err) = derive_and_place(&store) else {
            panic!("placed on a closed study");
        };
        assert!(err.contains("rien n'a été créé"), "{err}");
        assert_eq!(store.segmentations_untracked().len(), before);
        assert_eq!(edited.voxels().get_untracked(), 0);
        assert_eq!(edited.derived(), None);
        assert!(!still_there(&store, std::slice::from_ref(&source)));
        assert_eq!(source.opacity().get_untracked(), opacity, "not outlined");
        // A source layer removed meanwhile: nothing either.
        let (store, _, source) = source_on_store();
        let sources = vec![source.clone()];
        store.remove_segmentation(source.id());
        assert!(!still_there(&store, &sources));
        assert!(derive_and_place_with(&store, &sources).is_err());
    }

    fn derive_and_place_with(
        store: &SeriesStore,
        sources: &[SegmentationState],
    ) -> Result<(Vec<SegmentationState>, Vec<String>, usize), String> {
        let ask = ask(store);
        let layers = with_layer_refs(sources, |refs| {
            oxideviewer_core::seg::derive::derive_layers(
                refs,
                oxideviewer_core::seg::DeriveRequest {
                    source: ask.source.clone(),
                    selection: ask.selection.clone(),
                    threshold: ask.threshold,
                },
            )
        })
        .unwrap();
        place(&ask, sources, layers)
    }

    #[test]
    fn texts_are_translated() {
        set_lang(Lang::Fr);
        for text in [
            "{name} (affinée)",
            "{name} (affinée {n})",
            "{n} segment(s) copié(s) dans « {name} ».",
            "{n} segment(s) copié(s) dans {k} couches : {names}.",
            "Seuil {p} % : copie binaire.",
            "La source reste affichée en contour pour comparer.",
            "{n} segment(s) modifié(s) sur {total}",
        ] {
            assert!(has_english(text), "{text}");
        }
    }
}
