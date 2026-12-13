//! Segmentation of one series in the browser: labelmap, segments, undo
//! history and display settings.

use std::cell::RefCell;
use std::rc::Rc;

use leptos::prelude::*;
use std::collections::BTreeMap;

use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::lung_rads::Category;

use crate::lung_rads::ReportedExtra;
use oxideviewer_core::mpr::PlaneGrid;
use oxideviewer_core::questionnaire::{Answers, Questionnaire};
use oxideviewer_core::seg::{
    BoxLabels, ChangeTracker, Code, Derivation, FULL_FRACTION, GridSpacing, History,
    InterpolationAxis, Labelmap, MorphOp, MorphOutcome, MorphRules, MorphSummary, PaintContext,
    Segment, SourceSegRef, VoxelChange, choose_axis, interpolate_along, interpolated_planes,
    next_stamp, occupied_planes, plan_oblique_interpolation, slices_changed_by,
};
use oxideviewer_core::volume::Volume;
use send_wrapper::SendWrapper;

use crate::decode_worker::{MorphFailure, MorphJob};
use crate::drafts::LayerDraft;
use crate::seg_derive::{Comparison, LayerDerivation};
use crate::seg_refine::{PendingMorph, RefineError, RefineTool};

/// Where an interpolation filled the segment ([`SegmentationState::interpolate_in`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolated {
    /// Planes of the stack's grid across this axis.
    Axis(InterpolationAxis),
    /// Images of the oblique MPR view.
    Oblique,
}

/// Settings shared by the segmentation tools.
#[derive(Debug, Clone, Copy)]
pub struct SegToolSettings {
    /// Brush radius in millimetres.
    pub radius_mm: RwSignal<f64>,
    /// Modality value range of the threshold brush.
    pub threshold: RwSignal<(f32, f32)>,
    /// Brush radius on a slide, in CSS pixels: the zone's precision follows
    /// the zoom it is drawn at.
    pub radius_px: RwSignal<f64>,
    /// Settings of the « Affiner » group (BF-30).
    pub refine: crate::seg_refine::RefineSettings,
}

impl SegToolSettings {
    pub fn new() -> SegToolSettings {
        SegToolSettings {
            radius_mm: RwSignal::new(5.0),
            threshold: RwSignal::new((-100.0, 300.0)),
            radius_px: RwSignal::new(20.0),
            refine: crate::seg_refine::RefineSettings::new(),
        }
    }
}

impl Default for SegToolSettings {
    fn default() -> Self {
        SegToolSettings::new()
    }
}

/// RGBA colour of every label value; label 0 and hidden segments are transparent.
pub fn color_lut(segments: &[Segment]) -> Vec<u8> {
    let mut lut = vec![0u8; 256 * 4];
    for s in segments.iter().filter(|s| s.visible && s.number > 0) {
        let i = usize::from(s.number) * 4;
        lut[i..i + 4].copy_from_slice(&[s.color[0], s.color[1], s.color[2], 255]);
    }
    lut
}

/// How a fractional segmentation (a probability or occupancy map: a
/// « heatmap ») is drawn: a window over its fractions, as for a PET or a
/// dose. Mirrored by the fragment shader (`fill`, `label_at`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FractionDisplay {
    /// Colour table spread over the window; `None`: the segment's colour,
    /// its opacity following the fraction.
    pub colormap: Option<Colormap>,
    /// Fractions under it are not drawn (0..=1).
    pub lower: f32,
    /// Fraction drawn at full opacity, or at the top of the colour table
    /// (0..=1, above `lower`).
    pub upper: f32,
}

impl Default for FractionDisplay {
    /// What a fractional segmentation looks like loaded: in its segment
    /// from half (`seg::HALF_FRACTION`), the opacity following the fraction.
    fn default() -> Self {
        FractionDisplay {
            colormap: None,
            lower: 0.5,
            upper: 1.0,
        }
    }
}

/// Windows offered for a heatmap, in percent: `(lower, upper)`.
pub const FRACTION_PRESETS: [(u8, u8); 3] = [(0, 100), (25, 100), (50, 100)];

/// Smallest gap between the two bounds of a heatmap window.
pub const MIN_FRACTION_WINDOW: f32 = 0.01;

impl FractionDisplay {
    /// The window `(lower, upper)` kept in `0..=1` and at least
    /// [`MIN_FRACTION_WINDOW`] apart.
    pub fn with_window(self, lower: f32, upper: f32) -> FractionDisplay {
        let upper = upper.clamp(MIN_FRACTION_WINDOW, 1.0);
        let lower = lower.clamp(0.0, upper - MIN_FRACTION_WINDOW);
        FractionDisplay {
            lower,
            upper,
            ..self
        }
    }

    /// Whether a labelled pixel of stored fraction `stored` (`fraction ×
    /// 255`; 0: painted since, fully in) is drawn.
    pub fn shows(&self, stored: u8) -> bool {
        stored == 0 || fraction_of(stored) >= self.lower
    }

    /// Colour and opacity factor (times the layer's opacity) of a drawn
    /// pixel of stored fraction `stored` in a segment of colour `segment`.
    pub fn fill(&self, stored: u8, segment: [u8; 3]) -> ([u8; 3], f32) {
        let f = if stored == 0 {
            1.0
        } else {
            fraction_of(stored)
        };
        match self.colormap {
            Some(colormap) => {
                let t = (f - self.lower) / (self.upper - self.lower).max(1e-6);
                (colormap.rgb(f64::from(t.clamp(0.0, 1.0))), 1.0)
            }
            None => (segment, (f / self.upper.max(1e-6)).min(1.0)),
        }
    }

    /// The bound `lower` as the smallest stored fraction drawn.
    pub fn lowest_stored(&self) -> u8 {
        (1..=FULL_FRACTION)
            .find(|&b| fraction_of(b) >= self.lower)
            .unwrap_or(FULL_FRACTION)
    }
}

/// Fraction of a stored value (`fraction × 255`), as the shader reads it.
pub fn fraction_of(stored: u8) -> f32 {
    f32::from(stored) / f32::from(FULL_FRACTION)
}

/// A fraction in percent for the value under the pointer: `73 %`, `4.3 %`.
pub fn fraction_text(stored: u8) -> String {
    let pct = f64::from(stored) * 100.0 / f64::from(FULL_FRACTION);
    if pct >= 10.0 || pct == 0.0 {
        format!("{pct:.0} %")
    } else {
        format!("{pct:.1} %")
    }
}

/// Whether some segment of `map` holds several different fractions: a map
/// of values (heatmap) rather than a mask stored as fractions.
pub fn has_varying_fractions(map: &Labelmap, fractions: &Labelmap) -> bool {
    let mut first = [0u8; 256];
    for k in 0..map.slices.min(fractions.slices) {
        if map.slice_labelled(k) == 0 {
            continue;
        }
        for (&label, &f) in map.slice(k).iter().zip(fractions.slice(k)) {
            if label == 0 || f == 0 {
                continue;
            }
            let seen = &mut first[usize::from(label)];
            if *seen == 0 {
                *seen = f;
            } else if *seen != f {
                return true;
            }
        }
    }
    false
}

/// One heatmap of a drawn image, kept to read its value under the pointer:
/// labels and stored fractions of the image (row-major, `width` wide), the
/// colour table of its segments (hidden ones transparent) and the segments.
#[derive(Debug, Clone, Default)]
pub struct HeatPixels {
    pub width: u32,
    pub labels: Vec<u8>,
    pub fractions: Vec<u8>,
    pub lut: Vec<u8>,
    pub segments: Vec<Segment>,
}

impl HeatPixels {
    /// « segment : 73 % » at pixel `(col, row)` of a visible segment of
    /// non-zero fraction (under the window too, as a PET's value);
    /// `None` elsewhere.
    pub fn value_at(&self, col: u32, row: u32) -> Option<String> {
        if col >= self.width {
            return None;
        }
        let i = usize::try_from(u64::from(row) * u64::from(self.width) + u64::from(col)).ok()?;
        let label = *self.labels.get(i)?;
        let stored = *self.fractions.get(i)?;
        if label == 0 || stored == 0 || self.lut.get(usize::from(label) * 4 + 3) == Some(&0) {
            return None;
        }
        let name = self
            .segments
            .iter()
            .find(|s| s.number == label)
            .map(|s| s.label.trim().to_owned())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| format!("Segment {label}"));
        Some(format!("{name} : {}", fraction_text(stored)))
    }
}

/// Smallest unused segment number, if any is left.
pub fn next_segment_number(segments: &[Segment]) -> Option<u8> {
    (1..=255u8).find(|n| segments.iter().all(|s| s.number != *n))
}

/// Source of segmentation identifiers, unique for the session.
static NEXT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

struct Inner {
    id: u32,
    /// Shown in the panel and used as the exported series description.
    name: RwSignal<String>,
    /// Whether this segmentation is drawn over the images.
    shown: RwSignal<bool>,
    labelmap: RefCell<Labelmap>,
    history: RefCell<History>,
    segments: RwSignal<Vec<Segment>>,
    active: RwSignal<u8>,
    /// Incremented on every labelmap change.
    version: RwSignal<u64>,
    /// Incremented when a change of the labelmap is over (`changed`): the
    /// end of a stroke, an undo, a redo, an interpolation, a replacement, a
    /// segment removed; never during a stroke nor at its start.
    settled: RwSignal<u64>,
    /// Incremented when the whole labelmap is replaced (`replace`,
    /// `replace_with_fractions`) or a fractional segmentation becomes
    /// binary (`drop_fractions`): its slice stamps then say nothing of
    /// what changed.
    map_generation: RwSignal<u64>,
    /// Number of labelled pixels, refreshed after each edit.
    voxels: RwSignal<usize>,
    opacity: RwSignal<f32>,
    outline: RwSignal<bool>,
    /// Questionnaire answers by segment number.
    answers: RwSignal<BTreeMap<u8, Answers>>,
    /// Lung-RADS category chosen by the reader, by segment number; absent:
    /// the one the grid proposes (`crate::lung_rads`).
    lung_rads: RwSignal<BTreeMap<u8, Category>>,
    /// The reader confirmed that the series holds no segment to draw;
    /// dropped as soon as a voxel is labelled.
    no_segment: RwSignal<bool>,
    /// SEG instance this segmentation was loaded from or last exported as.
    sop_uid: RwSignal<Option<String>>,
    /// What that SEG instance holds, and the answers last stored with it:
    /// unchanged, the segmentation is not stored again.
    stored: RefCell<Option<Stored>>,
    /// Loaded from the PACS to be looked at: never painted, undone nor made
    /// the edited segmentation of a workflow.
    read_only: RwSignal<bool>,
    /// Voxels changed by the stroke in progress in an MPR plane.
    voxel_stroke: RefCell<Option<Vec<VoxelChange>>>,
    /// Fraction of each labelled voxel in its segment (`fraction × 255`),
    /// for a segmentation loaded from a FRACTIONAL SEG; dropped by the
    /// first edit, after which it is binary.
    fractions: RefCell<Option<Labelmap>>,
    /// How those fractions are drawn.
    fraction_display: RwSignal<FractionDisplay>,
    /// Some segment holds several different fractions (a heatmap): its
    /// window can be set and its value is shown under the pointer.
    heatmap: RwSignal<bool>,
    /// The labels are the DICOM segment numbers of the SEG it was loaded
    /// from (a layer of a SEG whose segments overlap holds some of them
    /// only); else, once exported, the SEG numbered its segments 1..n in
    /// label order.
    numbered_as_loaded: std::cell::Cell<bool>,
    /// A SR saying the series holds no segment is stored (or was read
    /// back); dropped by the first labelled voxel.
    no_segment_reported: std::cell::Cell<bool>,
    /// Bumped whenever what is stored on the PACS changes (SEG stored or
    /// loaded, report stored, draft restored): `needs_saving` reads
    /// untracked state, this makes its callers rerun.
    saved: RwSignal<u64>,
    /// A copy of a SEG loaded read only (BF-30, « Affiner… »), or that SEG
    /// made editable in place: what it keeps of its source and which of its
    /// segments changed since.
    derived: RefCell<Option<Derived>>,
    /// Bumped when the derivation is set or dropped.
    derivation_generation: RwSignal<u64>,
    /// Segments found changed since the derivation (`ChangeTracker`).
    modified: RwSignal<std::collections::BTreeSet<u8>>,
    /// The segments against their source (`seg_derive::refresh`).
    comparison: RwSignal<Comparison>,
    /// Ticket of the last refresh of `modified` and `comparison`: an older
    /// one still stepping gives way.
    refresh: std::cell::Cell<u64>,
    /// The source series is not in the study (a draft read back).
    source_lost: std::cell::Cell<bool>,
    /// The refinement tool whose result a worker computes (BF-30,
    /// `seg_refine`).
    refining: RwSignal<Option<RefineTool>>,
}

/// A derivation and the tracker of what changed since.
struct Derived {
    info: LayerDerivation,
    tracker: ChangeTracker,
}

/// What a stored SEG holds, as far as the segmentation can tell: the
/// labelmap version, the name and the segments, without what only changes
/// how they are shown (visibility, lock, colour, which the SEG keeps in
/// CIELab and gives back rounded).
#[derive(Debug, Clone, PartialEq)]
pub struct SegSnapshot {
    version: u64,
    name: String,
    segments: Vec<Segment>,
}

/// SEG instance a segmentation was stored as (or loaded from), and what a
/// SR stored with it holds, if any.
struct Stored {
    series_uid: String,
    sop_uid: String,
    snapshot: SegSnapshot,
    answers: Option<Reported>,
}

/// What a questionnaire SR referencing the stored SEG holds.
struct Reported {
    answers: BTreeMap<u8, Answers>,
    choices: LungRadsChoices,
    verified: bool,
    /// Each segment's category and measurements as written.
    written: BTreeMap<u8, ReportedExtra>,
}

/// The reader's Lung-RADS categories, by segment number.
pub type LungRadsChoices = BTreeMap<u8, Category>;

/// Segmentation of a series; cheap to clone.
#[derive(Clone)]
pub struct SegmentationState(SendWrapper<Rc<Inner>>);

impl PartialEq for SegmentationState {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl SegmentationState {
    /// An empty segmentation of `cols × rows × slices` with one segment.
    pub fn new(cols: usize, rows: usize, slices: usize) -> SegmentationState {
        SegmentationState::named("Segmentation", cols, rows, slices)
    }

    /// A new layer: opacity and outline as the user prefers them (BF-28).
    pub fn named(name: &str, cols: usize, rows: usize, slices: usize) -> SegmentationState {
        let (opacity, outline) =
            crate::preferences::with_current(|p| (p.seg_opacity, p.seg_outline));
        SegmentationState(SendWrapper::new(Rc::new(Inner {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            name: RwSignal::new(name.to_owned()),
            shown: RwSignal::new(true),
            labelmap: RefCell::new(Labelmap::new(cols, rows, slices)),
            history: RefCell::new(History::default()),
            segments: RwSignal::new(vec![Segment::new(1)]),
            active: RwSignal::new(1),
            version: RwSignal::new(0),
            settled: RwSignal::new(0),
            map_generation: RwSignal::new(0),
            voxels: RwSignal::new(0),
            opacity: RwSignal::new(opacity),
            outline: RwSignal::new(outline),
            answers: RwSignal::new(BTreeMap::new()),
            lung_rads: RwSignal::new(BTreeMap::new()),
            no_segment: RwSignal::new(false),
            sop_uid: RwSignal::new(None),
            stored: RefCell::new(None),
            read_only: RwSignal::new(false),
            voxel_stroke: RefCell::new(None),
            fractions: RefCell::new(None),
            fraction_display: RwSignal::new(FractionDisplay::default()),
            heatmap: RwSignal::new(false),
            numbered_as_loaded: std::cell::Cell::new(false),
            no_segment_reported: std::cell::Cell::new(false),
            saved: RwSignal::new(0),
            derived: RefCell::new(None),
            derivation_generation: RwSignal::new(0),
            modified: RwSignal::new(Default::default()),
            comparison: RwSignal::new(Comparison::None),
            refresh: std::cell::Cell::new(0),
            source_lost: std::cell::Cell::new(false),
            refining: RwSignal::new(None),
        })))
    }

    pub fn id(&self) -> u32 {
        self.0.id
    }

    pub fn name(&self) -> RwSignal<String> {
        self.0.name
    }

    /// Whether the whole segmentation is drawn (and editable).
    pub fn shown(&self) -> RwSignal<bool> {
        self.0.shown
    }

    /// Whether this segmentation is only shown (a SEG loaded from the PACS).
    pub fn read_only(&self) -> RwSignal<bool> {
        self.0.read_only
    }

    /// Questionnaire answers by segment number.
    pub fn answers(&self) -> RwSignal<BTreeMap<u8, Answers>> {
        self.0.answers
    }

    /// Lung-RADS category chosen by the reader, by segment number (absent:
    /// the proposal).
    pub fn lung_rads(&self) -> RwSignal<LungRadsChoices> {
        self.0.lung_rads
    }

    /// Records the reader's Lung-RADS category of segment `number`; `None`
    /// goes back to the proposal.
    pub fn choose_lung_rads(&self, number: u8, choice: Option<Category>) {
        let current = self.0.lung_rads.with_untracked(|c| c.get(&number).copied());
        if current == choice {
            return;
        }
        self.0.lung_rads.update(|c| match choice {
            Some(category) => {
                c.insert(number, category);
            }
            None => {
                c.remove(&number);
            }
        });
    }

    /// Whether the reader confirmed that there is no segment to draw (see
    /// [`Self::confirms_no_segment`]).
    pub fn no_segment(&self) -> RwSignal<bool> {
        self.0.no_segment
    }

    /// Nothing is labelled and the reader confirmed that nothing has to
    /// be: « Terminer » reports the series without segment. Tracked.
    pub fn confirms_no_segment(&self) -> bool {
        self.0.no_segment.get() && self.0.voxels.get() == 0
    }

    /// SEG instance this segmentation was loaded from or last exported as.
    pub fn sop_uid(&self) -> RwSignal<Option<String>> {
        self.0.sop_uid
    }

    /// What the segmentation holds now, as stored in a SEG.
    pub fn snapshot(&self) -> SegSnapshot {
        let segments = self.0.segments.with_untracked(|segments| {
            segments
                .iter()
                .map(|s| Segment {
                    color: [0; 3],
                    visible: true,
                    locked: false,
                    // As the SEG gives them back: a characterisation that
                    // names a loaded segment with a long configured scheme
                    // (`ParadimLungScreening2025`) changes nothing stored.
                    category: s.category.as_stored(),
                    kind: s.kind.as_stored(),
                    type_modifiers: s.type_modifiers.iter().map(Code::as_stored).collect(),
                    anatomic_region: s.anatomic_region.as_ref().map(Code::as_stored),
                    anatomic_region_modifiers: s
                        .anatomic_region_modifiers
                        .iter()
                        .map(Code::as_stored)
                        .collect(),
                    ..s.clone()
                })
                .collect()
        });
        SegSnapshot {
            version: self.0.version.get_untracked(),
            name: self.0.name.get_untracked(),
            segments,
        }
    }

    /// The segmentation, as it was in `snapshot`, is SEG instance `sop_uid`
    /// of series `series_uid` (stored or loaded).
    /// Its labels are the segment numbers of the SEG just loaded into it
    /// (see [`Self::segment_of_dicom_number`]); called after `mark_stored`.
    pub fn mark_numbered_as_loaded(&self) {
        self.0.numbered_as_loaded.set(true);
    }

    pub fn mark_stored(&self, snapshot: SegSnapshot, series_uid: &str, sop_uid: &str) {
        self.0.numbered_as_loaded.set(false);
        *self.0.stored.borrow_mut() = Some(Stored {
            series_uid: series_uid.to_owned(),
            sop_uid: sop_uid.to_owned(),
            snapshot,
            answers: None,
        });
        self.0.sop_uid.try_set(Some(sop_uid.to_owned()));
        self.saved_changed();
    }

    fn saved_changed(&self) {
        self.0.saved.try_update(|v| *v += 1);
    }

    /// Tracked: changes whenever what is stored of this layer changes (see
    /// [`Self::needs_saving`], which is untracked).
    pub fn saved_generation(&self) -> u64 {
        self.0.saved.get()
    }

    /// Series of the SEG this segmentation was loaded from or last stored
    /// as. Tracked (through the instance UID set with it).
    pub fn stored_series(&self) -> Option<String> {
        self.0.sop_uid.track();
        self.0
            .stored
            .borrow()
            .as_ref()
            .map(|s| s.series_uid.clone())
    }

    /// [`Self::stored_series`], untracked.
    pub fn stored_series_untracked(&self) -> Option<String> {
        self.0
            .stored
            .borrow()
            .as_ref()
            .map(|s| s.series_uid.clone())
    }

    /// `answers` and the reader's Lung-RADS `choices` were stored in a SR
    /// referencing the stored SEG, `verified` or a draft, with each
    /// segment's category and measurements as `written`.
    pub fn mark_reported(
        &self,
        answers: BTreeMap<u8, Answers>,
        choices: LungRadsChoices,
        verified: bool,
        written: BTreeMap<u8, ReportedExtra>,
    ) {
        if let Some(stored) = self.0.stored.borrow_mut().as_mut() {
            stored.answers = Some(Reported {
                answers,
                choices,
                verified,
                written,
            });
        }
        self.saved_changed();
    }

    /// Whether a SR referencing the stored SEG is recorded. Untracked.
    pub fn has_report(&self) -> bool {
        self.0
            .stored
            .borrow()
            .as_ref()
            .is_some_and(|s| s.answers.is_some())
    }

    /// Whether the stored SR says of some segment another category or other
    /// measurements than a report written `now` would (a report written
    /// before the values were decoded, by an older version, under another
    /// grid…). False without a stored SR.
    pub fn report_outdated(&self, now: &BTreeMap<u8, ReportedExtra>) -> bool {
        let stored = self.0.stored.borrow();
        let Some(reported) = stored.as_ref().and_then(|s| s.answers.as_ref()) else {
            return false;
        };
        reported.written.len() != now.len()
            || now.iter().any(|(n, extra)| {
                reported
                    .written
                    .get(n)
                    .is_none_or(|written| !written.same_as(extra))
            })
    }

    /// `(series, instance)` of the stored SEG when the segmentation has not
    /// changed since: storing it again would only make a copy.
    pub fn stored_unchanged(&self) -> Option<(String, String)> {
        let stored = self.0.stored.borrow();
        let stored = stored.as_ref()?;
        (stored.snapshot == self.snapshot())
            .then(|| (stored.series_uid.clone(), stored.sop_uid.clone()))
    }

    /// When the stored SEG is unchanged and `answers` and `choices` were
    /// already stored with it: whether that SR was verified.
    pub fn reported_unchanged(
        &self,
        answers: &BTreeMap<u8, Answers>,
        choices: &LungRadsChoices,
    ) -> Option<bool> {
        self.stored_unchanged()?;
        let stored = self.0.stored.borrow();
        let reported = stored.as_ref()?.answers.as_ref()?;
        (&reported.answers == answers && &reported.choices == choices).then_some(reported.verified)
    }

    /// Whether the reading work in this layer is not stored on the PACS (SEG,
    /// and the questionnaire SR when there are answers): something was
    /// painted, answered or confirmed as « no segment », and the stored SEG
    /// and its report, if any, are not exactly that. Never for a read-only
    /// layer. Untracked.
    pub fn needs_saving(&self) -> bool {
        self.needs_saving_given(None)
    }

    /// [`Self::needs_saving`], also true when the stored SR holds other
    /// categories or measurements than a report written `now` would
    /// (`None`: not known yet, the values are pending). Untracked.
    pub fn needs_saving_given(&self, now: Option<&BTreeMap<u8, ReportedExtra>>) -> bool {
        if self.0.read_only.get_untracked() {
            return false;
        }
        let answers = self.0.answers.get_untracked();
        if self.0.no_segment_reported.get()
            && self.0.no_segment.get_untracked()
            && self.0.voxels.get_untracked() == 0
        {
            return false;
        }
        let worth = self.has_content() || !answers.is_empty() || self.0.no_segment.get_untracked();
        let choices = self.0.lung_rads.get_untracked();
        worth
            && (self.stored_unchanged().is_none()
                || (!answers.is_empty()
                    && (self.reported_unchanged(&answers, &choices) != Some(true)
                        || now.is_some_and(|now| self.report_outdated(now)))))
    }

    /// The « no segment » confirmation is stored in a SR (or was read back
    /// from one): without a SEG, nothing else records it as stored.
    pub fn mark_no_segment_reported(&self) {
        self.0.no_segment_reported.set(true);
        self.saved_changed();
    }

    /// Puts back what a draft kept, over `labelmap` (the draft's decoded
    /// labelmap). The SEG the layer came from is remembered (`stored_series`)
    /// but the layer is not `stored_unchanged`: its snapshot can never be
    /// equal to a current one, so « Terminer » writes a new SEG.
    pub fn restore_from_draft(&self, draft: &LayerDraft, labelmap: Labelmap) {
        self.replace(labelmap, draft.segments.clone());
        self.0.name.set(draft.name.clone());
        self.0.active.set(draft.active);
        self.0.answers.set(draft.answers.clone());
        self.0.lung_rads.set(
            draft
                .lung_rads
                .iter()
                .filter_map(|(n, label)| Some((*n, crate::lung_rads::category_of_label(label)?)))
                .collect(),
        );
        self.0.no_segment.set(draft.no_segment);
        self.0.no_segment_reported.set(false);
        self.0.numbered_as_loaded.set(false);
        *self.0.stored.borrow_mut() = draft.stored.as_ref().map(|(series, sop)| Stored {
            series_uid: series.clone(),
            sop_uid: sop.clone(),
            snapshot: SegSnapshot {
                version: u64::MAX,
                name: String::new(),
                segments: Vec::new(),
            },
            answers: None,
        });
        self.0
            .sop_uid
            .set(draft.stored.as_ref().map(|(_, sop)| sop.clone()));
        if let Some(derivation) = &draft.derivation {
            // Read back with stamp 0: every slice is checked again, in steps.
            self.set_derivation(derivation.clone());
        }
        self.saved_changed();
    }

    /// Records the answers of segment `number`; the label question names
    /// and colours the segment (and gives its SEG property type).
    pub fn characterize(&self, number: u8, questionnaire: &Questionnaire, answers: Answers) {
        let answers = questionnaire.normalize(&answers);
        if let Some((_, choice)) = questionnaire.label(&answers) {
            let choice = choice.clone();
            self.update_segment(number, |s| {
                s.label = choice.code.meaning.clone();
                s.kind = choice.code.clone();
                if let Some(color) = choice.color {
                    s.color = color;
                }
            });
        }
        self.0.answers.update(|a| {
            a.insert(number, answers);
        });
    }

    /// Whether the answers of segment `number` name it through the label
    /// question of `questionnaire`: its name is then the chosen answer's and
    /// is not typed. Tracked.
    pub fn named_by_answers(&self, number: u8, questionnaire: &Questionnaire) -> bool {
        self.0.answers.with(|a| {
            a.get(&number)
                .is_some_and(|answers| questionnaire.label(answers).is_some())
        })
    }

    /// Segment number of DICOM segment `dicom` in the SEG this segmentation
    /// matches: the same number when loaded from it (a layer of a SEG whose
    /// segments overlap holding only some of them), else segments numbered
    /// 1..n in label order, as exported.
    pub fn segment_of_dicom_number(&self, dicom: u16) -> Option<u8> {
        if self.0.numbered_as_loaded.get() {
            let number = u8::try_from(dicom).ok()?;
            return self
                .0
                .segments
                .with_untracked(|s| s.iter().any(|s| s.number == number))
                .then_some(number);
        }
        let mut numbers: Vec<u8> = self
            .0
            .segments
            .with_untracked(|s| s.iter().map(|s| s.number).collect());
        numbers.sort_unstable();
        numbers.get(usize::from(dicom).checked_sub(1)?).copied()
    }

    /// Labelmap size `(cols, rows, slices)`.
    pub fn dims(&self) -> (usize, usize, usize) {
        let map = self.0.labelmap.borrow();
        (map.cols, map.rows, map.slices)
    }

    pub fn segments(&self) -> RwSignal<Vec<Segment>> {
        self.0.segments
    }

    pub fn active(&self) -> RwSignal<u8> {
        self.0.active
    }

    pub fn opacity(&self) -> RwSignal<f32> {
        self.0.opacity
    }

    pub fn outline(&self) -> RwSignal<bool> {
        self.0.outline
    }

    /// Tracked: changes with every labelmap edit.
    pub fn version(&self) -> u64 {
        self.0.version.get()
    }

    /// [`Self::version`], untracked.
    pub fn version_untracked(&self) -> u64 {
        self.0.version.get_untracked()
    }

    /// Tracked: changes when an edit of the labelmap is over (end of a 2D
    /// or MPR stroke, undo, redo, interpolation, replacement, segment
    /// removed), not at each step of a stroke as [`Self::version`]. The
    /// slices it touched are those of newer stamp
    /// (`Labelmap::stamped_since`).
    pub fn settled(&self) -> u64 {
        self.0.settled.get()
    }

    /// Tracked: changes when the whole labelmap is replaced
    /// ([`Self::replace`], [`Self::replace_with_fractions`]) and when the
    /// first edit of a fractional segmentation makes it binary, which
    /// changes every labelled voxel, not only on the slices it stamps.
    pub fn map_generation(&self) -> u64 {
        self.0.map_generation.get()
    }

    pub fn voxels(&self) -> RwSignal<usize> {
        self.0.voxels
    }

    /// Runs `f` on the fractions of a fractional segmentation, `None` for a
    /// binary one.
    pub fn with_fractions<T>(&self, f: impl FnOnce(Option<&Labelmap>) -> T) -> T {
        f(self.0.fractions.borrow().as_ref())
    }

    /// Whether the voxels have fractions (loaded from a FRACTIONAL SEG and
    /// not edited since).
    pub fn is_fractional(&self) -> bool {
        self.0.fractions.borrow().is_some()
    }

    /// How the fractions are drawn (a fractional segmentation only).
    pub fn fraction_display(&self) -> RwSignal<FractionDisplay> {
        self.0.fraction_display
    }

    /// Whether a segment holds several different fractions (a heatmap).
    /// Tracked.
    pub fn heatmap(&self) -> RwSignal<bool> {
        self.0.heatmap
    }

    /// The labelmap, borrowed (several layers read together:
    /// `seg_derive::with_layer_refs`).
    pub fn labelmap_ref(&self) -> std::cell::Ref<'_, Labelmap> {
        self.0.labelmap.borrow()
    }

    /// The fractions of a fractional segmentation, borrowed.
    pub fn fractions_ref(&self) -> std::cell::Ref<'_, Option<Labelmap>> {
        self.0.fractions.borrow()
    }

    /// Makes this layer a derived one (BF-30): what it keeps of its source;
    /// its segments are all its source's until an edit changes them. Not
    /// stored on the PACS as such: it needs saving at once (decision 11).
    pub fn set_derivation(&self, info: LayerDerivation) {
        let in_place = info.in_place;
        let tracker = ChangeTracker::new(&info.derivation);
        *self.0.derived.borrow_mut() = Some(Derived { info, tracker });
        self.0.modified.try_set(Default::default());
        self.0.comparison.try_set(if in_place {
            Comparison::None
        } else {
            Comparison::Pending
        });
        self.0.source_lost.set(false);
        self.0.derivation_generation.try_update(|g| *g += 1);
        self.saved_changed();
    }

    /// Drops the derivation (the layer replaced by another content).
    fn drop_derivation(&self) {
        if self.0.derived.borrow_mut().take().is_some() {
            self.0.modified.try_set(Default::default());
            self.0.comparison.try_set(Comparison::None);
            self.0.derivation_generation.try_update(|g| *g += 1);
        }
        self.0.source_lost.set(false);
    }

    /// What this layer keeps of its source, if it is derived. Untracked.
    pub fn derivation(&self) -> Option<LayerDerivation> {
        self.0.derived.borrow().as_ref().map(|d| d.info.clone())
    }

    /// Whether this layer is derived (`Some(in_place)`). Tracked.
    pub fn derived(&self) -> Option<bool> {
        self.0.derivation_generation.track();
        self.0.derived.borrow().as_ref().map(|d| d.info.in_place)
    }

    /// Runs `f` on the derivation, borrowed (never copied: its fingerprints
    /// weigh up to a few MiB); `None` when the layer is not derived.
    pub fn with_derivation<T>(&self, f: impl FnOnce(&LayerDerivation) -> T) -> Option<T> {
        self.0.derived.borrow().as_ref().map(|d| f(&d.info))
    }

    /// What a layer derived from a SEG (not in place) copied of it: the
    /// source instance and the DICOM numbers of its segments there (the 3D
    /// leaves those out of the source's surfaces). Untracked.
    pub fn derived_copies(&self) -> Option<(String, std::collections::BTreeSet<u8>)> {
        self.with_derivation(|info| {
            (!info.in_place).then(|| {
                (
                    info.derivation.source.sop_instance_uid.clone(),
                    info.derivation
                        .segments
                        .iter()
                        .map(|d| d.source_number)
                        .collect(),
                )
            })
        })
        .flatten()
    }

    /// The source SEG of a derived layer. Untracked.
    pub fn derived_source(&self) -> Option<SourceSegRef> {
        self.0
            .derived
            .borrow()
            .as_ref()
            .map(|d| d.info.derivation.source.clone())
    }

    /// Segments of a derived layer found changed since the derivation.
    pub fn modified(&self) -> RwSignal<std::collections::BTreeSet<u8>> {
        self.0.modified
    }

    /// A derived layer against its source.
    pub fn comparison(&self) -> RwSignal<Comparison> {
        self.0.comparison
    }

    /// Reads again the slices written since the last look, until
    /// `out_of_time()`; `true` once up to date (`modified` then published).
    /// A round can end with slices written meanwhile: call it again after
    /// each edit. `true` for a layer that is not derived.
    pub fn track_changes(&self, out_of_time: &mut dyn FnMut() -> bool) -> bool {
        let found = {
            let mut derived = self.0.derived.borrow_mut();
            let Some(derived) = derived.as_mut() else {
                return true;
            };
            let map = self.0.labelmap.borrow();
            let Derived { info, tracker } = derived;
            if !tracker.step(&info.derivation, &map, out_of_time) {
                return false;
            }
            tracker.modified_segments()
        };
        if self.0.modified.try_with_untracked(|m| *m != found) == Some(true) {
            self.0.modified.try_set(found);
        }
        true
    }

    /// The segments to write in a SEG: those of a derived layer with the
    /// algorithm type and name its export gives each (`derive::export_segments`,
    /// what changed read at once), else as they are. Untracked.
    pub fn export_segments(&self) -> Vec<Segment> {
        let segments = self.0.segments.get_untracked();
        let derived = self.0.derived.borrow();
        let Some(derived) = derived.as_ref() else {
            return segments;
        };
        let derivation = &derived.info.derivation;
        let modified =
            oxideviewer_core::seg::derive::modified_segments(derivation, &self.0.labelmap.borrow());
        oxideviewer_core::seg::export_segments(&segments, derivation, &modified)
    }

    /// Makes a read-only layer loaded from a SEG editable in place (a
    /// workflow reading back its report, decision 6): it takes a derivation
    /// of itself as it is, numbers kept, so that its export says which
    /// segments the reader changed.
    pub fn make_editable(&self) {
        if !self.0.read_only.get_untracked() {
            return;
        }
        let source = self.0.stored.borrow().as_ref().map(|s| SourceSegRef {
            series_uid: s.series_uid.clone(),
            sop_class_uid: dicom_dictionary_std::uids::SEGMENTATION_STORAGE.to_owned(),
            sop_instance_uid: s.sop_uid.clone(),
        });
        if let Some(source) = source {
            let threshold = self
                .0
                .fraction_display
                .with_untracked(FractionDisplay::lowest_stored);
            let segments = self.0.segments.get_untracked();
            let derivation = {
                let map = self.0.labelmap.borrow();
                let fractions = self.0.fractions.borrow();
                Derivation::of_layer(
                    source,
                    oxideviewer_core::seg::SegLayerRef {
                        map: &map,
                        segments: &segments,
                        fractions: fractions.as_ref(),
                    },
                    threshold,
                )
            };
            self.set_derivation(LayerDerivation {
                derivation,
                source_description: self.0.name.get_untracked(),
                in_place: true,
            });
        }
        self.0.read_only.set(false);
    }

    /// A new refresh of `modified` and `comparison` starts: its ticket.
    pub fn begin_refresh(&self) -> u64 {
        let ticket = self.0.refresh.get() + 1;
        self.0.refresh.set(ticket);
        ticket
    }

    /// Whether refresh `ticket` is still the last one.
    pub fn refresh_current(&self, ticket: u64) -> bool {
        self.0.refresh.get() == ticket
    }

    /// The source series of a derived layer is not in the study (`true`),
    /// or was found again.
    pub fn set_source_lost(&self, lost: bool) {
        self.0.source_lost.set(lost);
    }

    /// See [`Self::set_source_lost`].
    pub fn source_lost(&self) -> bool {
        self.0.source_lost.get()
    }

    /// An edit makes the segmentation binary: its voxels are in or out.
    /// Each labelled voxel goes from its fraction to fully in, on every
    /// slice: a new labelmap for what follows its stamps (the 3D).
    fn drop_fractions(&self) {
        if self.0.fractions.borrow_mut().take().is_some() {
            self.0.heatmap.try_set(false);
            self.0.map_generation.try_update(|g| *g += 1);
        }
    }

    /// Before an edit of a fractional segmentation: the voxels its window
    /// hides leave their segment, so that the binary segmentation the edit
    /// makes of it is the one that was shown. The fractions stay until a
    /// voxel actually changes. Returns whether a voxel left; `settled` does
    /// not move: the edit it starts is not over (the slices it clears are
    /// stamped, so its end takes them).
    fn settle_fractions(&self) -> bool {
        // A layer made editable in place counts its voxels from the
        // threshold its derivation fingerprinted: a window moved since must
        // not make untouched segments look modified.
        let fixed = self
            .0
            .derived
            .borrow()
            .as_ref()
            .and_then(|d| d.info.derivation.threshold);
        let lowest = fixed.unwrap_or_else(|| {
            self.0
                .fraction_display
                .with_untracked(|d| d.lowest_stored())
        });
        let cleared = {
            let fractions = self.0.fractions.borrow();
            let Some(fractions) = fractions.as_ref() else {
                return false;
            };
            let mut map = self.0.labelmap.borrow_mut();
            let mut cleared = 0;
            for k in 0..map.slices.min(fractions.slices) {
                if map.slice_labelled(k) == 0 {
                    continue;
                }
                let labels = map.slice(k);
                let low: Vec<usize> = fractions
                    .slice(k)
                    .iter()
                    .enumerate()
                    .filter(|&(p, &f)| f != 0 && f < lowest && labels[p] != 0)
                    .map(|(p, _)| p)
                    .collect();
                if low.is_empty() {
                    // Nothing to clear: the slice keeps its write stamp.
                    continue;
                }
                let slice = map.slice_mut(k);
                for &p in &low {
                    slice[p] = 0;
                }
                cleared += low.len();
            }
            cleared
        };
        if cleared > 0 {
            self.refreshed();
        }
        cleared > 0
    }

    pub fn with_labelmap<T>(&self, f: impl FnOnce(&Labelmap) -> T) -> T {
        f(&self.0.labelmap.borrow())
    }

    /// Protection flags indexed by label value: locked and hidden segments
    /// are never painted over (the user could not see the damage).
    pub fn locked(&self) -> [bool; 256] {
        let mut locked = [false; 256];
        self.0.segments.with_untracked(|segments| {
            for s in segments.iter().filter(|s| s.locked || !s.visible) {
                locked[usize::from(s.number)] = true;
            }
        });
        locked
    }

    /// Whether the active segment may be painted or erased: it exists, is
    /// visible and is not locked, in a shown segmentation that is not read
    /// only.
    pub fn can_edit(&self) -> bool {
        if self.0.read_only.get_untracked() || !self.0.shown.get_untracked() {
            return false;
        }
        let active = self.0.active.get_untracked();
        self.0.segments.with_untracked(|segments| {
            segments
                .iter()
                .any(|s| s.number == active && s.visible && !s.locked)
        })
    }

    /// Whether anything was ever painted (including a stroke in progress).
    pub fn has_content(&self) -> bool {
        self.0.version.get_untracked() > 0 || self.0.voxels.get_untracked() > 0
    }

    /// The labelmap changed: its voxel count and version, all the 2D needs.
    fn refreshed(&self) {
        let count = self.0.labelmap.borrow().labelled();
        self.0.voxels.try_set(count);
        if count > 0 {
            self.0.no_segment_reported.set(false);
            self.0.no_segment.try_set(false);
        }
        self.0.version.try_update(|v| *v += 1);
    }

    /// A change of the labelmap is over: refreshed, and `settled` moves.
    fn changed(&self) {
        self.refreshed();
        self.0.settled.try_update(|v| *v += 1);
    }

    /// Starts an undoable stroke on `slice`.
    pub fn begin_stroke(&self, slice: usize) {
        self.settle_fractions();
        self.0
            .history
            .borrow_mut()
            .begin(slice, &self.0.labelmap.borrow());
    }

    /// Applies one step of a stroke; the view is refreshed immediately.
    pub fn edit(&self, f: impl FnOnce(&mut Labelmap) -> usize) {
        let changed = f(&mut self.0.labelmap.borrow_mut());
        if changed > 0 {
            self.drop_fractions();
            self.0.version.try_update(|v| *v += 1);
        }
    }

    pub fn end_stroke(&self) {
        self.0
            .history
            .borrow_mut()
            .commit(&self.0.labelmap.borrow());
        self.changed();
    }

    /// Starts an undoable stroke made outside the slices (in an MPR plane).
    pub fn begin_voxel_stroke(&self) {
        self.settle_fractions();
        *self.0.voxel_stroke.borrow_mut() = Some(Vec::new());
    }

    /// Applies one step of an MPR stroke: `f` changes the labelmap and
    /// returns the voxels it changed.
    pub fn edit_voxels(&self, f: impl FnOnce(&mut Labelmap) -> Vec<VoxelChange>) {
        let changes = f(&mut self.0.labelmap.borrow_mut());
        if changes.is_empty() {
            return;
        }
        self.drop_fractions();
        match self.0.voxel_stroke.borrow_mut().as_mut() {
            Some(stroke) => stroke.extend(changes),
            None => self.0.history.borrow_mut().record_voxels(&changes),
        }
        self.0.version.try_update(|v| *v += 1);
    }

    pub fn end_voxel_stroke(&self) {
        if let Some(changes) = self.0.voxel_stroke.borrow_mut().take() {
            self.0.history.borrow_mut().record_voxels(&changes);
        }
        self.changed();
    }

    pub fn undo(&self) {
        if !self.0.read_only.get_untracked()
            && self
                .0
                .history
                .borrow_mut()
                .undo(&mut self.0.labelmap.borrow_mut())
                .is_some()
        {
            self.drop_fractions();
            self.changed();
        }
    }

    pub fn redo(&self) {
        if !self.0.read_only.get_untracked()
            && self
                .0
                .history
                .borrow_mut()
                .redo(&mut self.0.labelmap.borrow_mut())
                .is_some()
        {
            self.drop_fractions();
            self.changed();
        }
    }

    /// `(can undo, can redo)`: never on a read-only segmentation. Tracked:
    /// every change of the history goes with a new labelmap version.
    pub fn can_undo_redo(&self) -> (bool, bool) {
        self.0.version.track();
        if self.0.read_only.get() {
            return (false, false);
        }
        let history = self.0.history.borrow();
        (history.can_undo(), history.can_redo())
    }

    /// Interpolates the active segment between the slices where it was
    /// drawn (`spacing`: column and row spacing in mm), as one undoable edit.
    /// Returns the number of slices that received pixels.
    pub fn interpolate(&self, spacing: (f64, f64)) -> Result<usize, String> {
        self.interpolate_in((spacing.0, spacing.1, 1.0), None, None)
            .map(|(filled, _)| filled)
    }

    /// Interpolates the active segment between the planes where it was drawn, as one
    /// undoable edit. In an oblique MPR view (`oblique`: the volume of the stack and the
    /// view's grid), across the view's own images when two images showing the segment have
    /// empty images between them (`plan_oblique_interpolation`: strokes on a tilted plane
    /// cross every plane of the stack's grid between them). Else across the grid axis
    /// `preferred` (that of the view the reader works in: a coronal MPR view of an axial
    /// stack interpolates between coronal planes) when the segment has gaps across it, else
    /// across the first axis that has some (`choose_axis`). `spacing`: the grid's column,
    /// row and slice spacing in mm. Returns the number of planes (or oblique images) that
    /// received voxels and where they lie.
    pub fn interpolate_in(
        &self,
        spacing: (f64, f64, f64),
        preferred: Option<InterpolationAxis>,
        oblique: Option<(&Volume, &PlaneGrid)>,
    ) -> Result<(usize, Interpolated), String> {
        if !self.can_edit() {
            return Err("Le segment actif est masqué ou verrouillé.".into());
        }
        let settled = self.settle_fractions();
        let active = self.0.active.get_untracked();
        let work = {
            let map = self.0.labelmap.borrow();
            match oblique
                .and_then(|(volume, grid)| plan_oblique_interpolation(&map, volume, grid, active))
            {
                Some(plan) => Some(Ok(plan)),
                None => choose_axis(&map, active, preferred).map(Err),
            }
        };
        let Some(work) = work else {
            if settled {
                // Nothing to interpolate, but the hidden voxels left: that
                // change is over.
                self.0.settled.try_update(|v| *v += 1);
            }
            return Err(
                "Il faut le segment actif sur au moins deux coupes séparées par des coupes vides."
                    .into(),
            );
        };
        let locked = self.locked();
        let ctx = PaintContext {
            active,
            locked: &locked,
            threshold: None,
            values: None,
        };
        // `Ok`: across the images of the oblique view; `Err`: across an axis of the grid.
        let result = match work {
            Ok(plan) => {
                self.0
                    .history
                    .borrow_mut()
                    .begin_slices(&plan.slices(), &self.0.labelmap.borrow());
                self.drop_fractions();
                let changed = plan.apply(&mut self.0.labelmap.borrow_mut(), &ctx);
                let filled = if changed > 0 { plan.images } else { 0 };
                (filled, Interpolated::Oblique)
            }
            Err(axis) => {
                let (slices, targets, before) = {
                    let map = self.0.labelmap.borrow();
                    (
                        slices_changed_by(&map, active, axis),
                        interpolated_planes(&map, active, axis),
                        occupied_planes(&map, active, axis),
                    )
                };
                self.0
                    .history
                    .borrow_mut()
                    .begin_slices(&slices, &self.0.labelmap.borrow());
                self.drop_fractions();
                interpolate_along(&mut self.0.labelmap.borrow_mut(), axis, spacing, &ctx);
                let filled = {
                    let after = occupied_planes(&self.0.labelmap.borrow(), active, axis);
                    targets.iter().filter(|&&i| !before[i] && after[i]).count()
                };
                (filled, Interpolated::Axis(axis))
            }
        };
        self.0
            .history
            .borrow_mut()
            .commit(&self.0.labelmap.borrow());
        self.changed();
        Ok(result)
    }

    /// The refinement tool a worker is computing for, if any. Tracked.
    pub fn refining(&self) -> RwSignal<Option<RefineTool>> {
        self.0.refining
    }

    /// Prepares refinement `op` of the active segment (BF-30, decision 12):
    /// refused with its reason on a read-only or hidden layer and on a
    /// missing, locked, hidden or empty segment; else the labels of its box
    /// (`spacing`: the steps of the whole grid) and the painting rules, to
    /// compute in a worker, and what to check the result against.
    pub fn morph_job(
        &self,
        op: MorphOp,
        overwrite: bool,
        spacing: &GridSpacing,
    ) -> Result<(MorphJob, PendingMorph), RefineError> {
        let active = self.0.active.get_untracked();
        self.refine_refusal(active).map_or(Ok(()), Err)?;
        // What the window of a fractional layer hides leaves the segment
        // first, as before a stroke: the edit acts on what is shown.
        if self.settle_fractions() {
            self.0.settled.try_update(|v| *v += 1);
        }
        let map = self.0.labelmap.borrow();
        let region = oxideviewer_core::seg::morph::work_box(&map, active, &op, spacing)
            .ok_or(RefineError::Refused("le segment actif est vide"))?;
        if crate::seg_refine::too_large(&region) {
            return Err(RefineError::TooLarge {
                voxels: region.len(),
            });
        }
        let input = BoxLabels::crop(&map, region);
        let segment_voxels = input.labels.iter().filter(|&&l| l == active).count() as u64;
        let rules = MorphRules::new(active, &self.locked(), overwrite);
        let job = MorphJob {
            input,
            spacing: spacing.crop(&region),
            rules,
            op,
        };
        let pending = PendingMorph {
            region,
            mark: next_stamp(),
            active,
            segment_voxels,
            rules,
        };
        Ok((job, pending))
    }

    /// Why the refinement tools cannot act on segment `active`.
    fn refine_refusal(&self, active: u8) -> Option<RefineError> {
        let why = self.0.segments.with_untracked(|segments| {
            crate::seg_refine::refusal(
                self.0.read_only.get_untracked(),
                self.0.shown.get_untracked(),
                active,
                segments,
            )
        });
        why.map(RefineError::Refused)
    }

    /// Applies the result of [`SegmentationState::morph_job`] as one entry
    /// of the history, unless the worker failed, a slice of its box was
    /// written meanwhile, the segment may no longer be edited, or it would
    /// be left empty: then nothing changes.
    pub fn finish_morph(
        &self,
        pending: PendingMorph,
        reply: Result<MorphOutcome, MorphFailure>,
    ) -> Result<MorphSummary, RefineError> {
        let MorphOutcome { edit, summary } = reply.map_err(RefineError::Worker)?;
        // A stroke begun and not ended: its history entry, made against
        // the slices as they were when it began, would mix with this one.
        if self.0.history.borrow().in_progress() || self.0.voxel_stroke.borrow().is_some() {
            return Err(RefineError::StrokeInProgress);
        }
        let region = pending.region;
        {
            let map = self.0.labelmap.borrow();
            let slices = region.start[2]..region.start[2] + region.size[2];
            let same_grid = [map.cols, map.rows, map.slices] == region.grid;
            if !same_grid
                || slices.clone().any(|k| map.stamp(k) > pending.mark)
                || !edit.applies_to(&map)
            {
                return Err(RefineError::Stale);
            }
        }
        if let Some(refused) = self.refine_refusal(pending.active) {
            return Err(refused);
        }
        // Locking or hiding a segment writes no voxel: a label the worker
        // was allowed to take and that is protected now drops the result.
        let now = MorphRules::new(pending.active, &self.locked(), pending.rules.overwrite);
        if (1..=u8::MAX).any(|l| pending.rules.takes(l) && !now.takes(l)) {
            return Err(RefineError::ProtectedMeanwhile);
        }
        if pending.segment_voxels > 0
            && summary.added.voxels == 0
            && summary.removed.voxels >= pending.segment_voxels
        {
            return Err(RefineError::WouldEmpty);
        }
        if edit.is_empty() {
            return Ok(summary);
        }
        edit.apply(&mut self.0.labelmap.borrow_mut());
        self.0.history.borrow_mut().record(edit);
        self.drop_fractions();
        self.changed();
        Ok(summary)
    }

    /// Adds a segment and makes it active.
    pub fn add_segment(&self) {
        let Some(number) = self.0.segments.with_untracked(|s| next_segment_number(s)) else {
            return;
        };
        self.0.segments.update(|s| s.push(Segment::new(number)));
        self.0.active.set(number);
    }

    /// Removes a segment and its pixels (not undoable). A derived segment
    /// is forgotten by the derivation: a new segment given its number (the
    /// lowest free one) is never taken for it.
    pub fn remove_segment(&self, number: u8) {
        if let Some(derived) = self.0.derived.borrow_mut().as_mut() {
            derived.info.derivation.forget(number);
            derived.tracker.forget(number);
        }
        self.0.modified.try_update(|m| {
            m.remove(&number);
        });
        self.0.comparison.try_update(|c| {
            if let Comparison::Ready(deltas) = c {
                deltas.remove(&number);
            }
        });
        self.settle_fractions();
        self.0.labelmap.borrow_mut().clear_label(number);
        self.drop_fractions();
        *self.0.history.borrow_mut() = History::default();
        self.0
            .segments
            .update(|s| s.retain(|seg| seg.number != number));
        self.0.answers.update(|a| {
            a.remove(&number);
        });
        self.0.lung_rads.update(|c| {
            c.remove(&number);
        });
        if self.0.active.get_untracked() == number {
            let first = self
                .0
                .segments
                .with_untracked(|s| s.first().map_or(0, |seg| seg.number));
            self.0.active.set(first);
        }
        self.changed();
    }

    pub fn update_segment(&self, number: u8, f: impl FnOnce(&mut Segment)) {
        self.0.segments.update(|segments| {
            if let Some(s) = segments.iter_mut().find(|s| s.number == number) {
                f(s);
            }
        });
    }

    /// Gives each segment whose colour is in `taken` (or already given to
    /// an earlier segment) one of the palette that is not, while there is
    /// one: an empty segmentation then stands out from those it is drawn
    /// over.
    pub fn avoid_colours(&self, taken: &[[u8; 3]]) {
        self.0.segments.update(|segments| {
            let mut used = taken.to_vec();
            for segment in segments.iter_mut() {
                if used.contains(&segment.color)
                    && let Some(color) = (1..=u8::MAX)
                        .map(|n| Segment::new(n).color)
                        .find(|c| !used.contains(c))
                {
                    segment.color = color;
                }
                used.push(segment.color);
            }
        });
    }

    /// Replaces everything, e.g. with a segmentation loaded from the PACS.
    pub fn replace(&self, labelmap: Labelmap, segments: Vec<Segment>) {
        self.replace_with_fractions(labelmap, segments, None);
    }

    /// Replaces everything with a layer of a SEG and, for a fractional one,
    /// the fraction of each voxel (same dimensions as `labelmap`).
    pub fn replace_with_fractions(
        &self,
        labelmap: Labelmap,
        segments: Vec<Segment>,
        fractions: Option<Labelmap>,
    ) {
        let fits = |f: &Labelmap| {
            (f.cols, f.rows, f.slices) == (labelmap.cols, labelmap.rows, labelmap.slices)
        };
        let fractions = fractions.filter(fits);
        self.drop_derivation();
        let heatmap = fractions
            .as_ref()
            .is_some_and(|f| has_varying_fractions(&labelmap, f));
        *self.0.fractions.borrow_mut() = fractions;
        *self.0.labelmap.borrow_mut() = labelmap;
        self.0.map_generation.try_update(|g| *g += 1);
        // `try_*`: also called at the end of work in steps (« Affiner »).
        self.0.heatmap.try_set(heatmap);
        self.0.fraction_display.try_set(FractionDisplay::default());
        *self.0.history.borrow_mut() = History::default();
        let active = segments.first().map_or(0, |s| s.number);
        self.0.answers.try_set(BTreeMap::new());
        self.0.segments.try_set(segments);
        self.0.active.try_set(active);
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::seg::Segment;

    #[test]
    fn new_layers_take_the_preferred_look() {
        let prefs = crate::preferences::UserPreferences::new();
        let mut site = crate::preferences::Preferences::default();
        site.segmentation.opacity = Some(0.3);
        site.segmentation.outline = Some(false);
        prefs.set_site(site);
        let seg = SegmentationState::new(2, 2, 1);
        assert_eq!(seg.opacity().get_untracked(), 0.3);
        assert!(!seg.outline().get_untracked());
    }

    #[test]
    fn lut_hides_invisible_segments() {
        let mut a = Segment::new(1);
        a.color = [10, 20, 30];
        let mut b = Segment::new(2);
        b.visible = false;
        let lut = color_lut(&[a, b]);
        assert_eq!(lut.len(), 256 * 4);
        assert_eq!(&lut[0..4], &[0, 0, 0, 0]);
        assert_eq!(&lut[4..8], &[10, 20, 30, 255]);
        assert_eq!(lut[2 * 4 + 3], 0);
        assert_eq!(lut[3 * 4 + 3], 0);
    }

    #[test]
    fn hidden_segments_are_protected_and_not_editable() {
        let seg = SegmentationState::new(2, 2, 1);
        seg.add_segment();
        seg.update_segment(1, |s| s.visible = false);
        assert!(seg.locked()[1], "hidden segment 1 must be protected");
        assert!(!seg.locked()[2]);
        assert!(seg.can_edit(), "active segment 2 is visible and unlocked");
        seg.shown().set(false);
        assert!(!seg.can_edit(), "a hidden segmentation is not edited");
        seg.shown().set(true);
        seg.active().set(1);
        assert!(!seg.can_edit());
        seg.update_segment(1, |s| s.visible = true);
        seg.update_segment(1, |s| s.locked = true);
        assert!(!seg.can_edit());
    }

    #[test]
    fn has_content_once_edited() {
        let seg = SegmentationState::new(2, 2, 1);
        assert!(!seg.has_content());
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(0, 0, 0, 1);
            1
        });
        assert!(seg.has_content(), "a stroke in progress is shown");
    }

    #[test]
    fn dicom_numbers_of_a_loaded_layer_are_its_labels() {
        let seg = SegmentationState::new(2, 2, 1);
        // A layer of a SEG whose segments 2 and 3 overlap segment 1.
        seg.replace(
            Labelmap::new(2, 2, 1),
            vec![Segment::new(2), Segment::new(3)],
        );
        seg.mark_stored(seg.snapshot(), "series", "sop");
        // Rank order, as an exported SEG numbers them.
        assert_eq!(seg.segment_of_dicom_number(1), Some(2));
        seg.mark_numbered_as_loaded();
        assert_eq!(seg.segment_of_dicom_number(1), None);
        assert_eq!(seg.segment_of_dicom_number(2), Some(2));
        assert_eq!(seg.segment_of_dicom_number(3), Some(3));
        assert_eq!(seg.segment_of_dicom_number(300), None);
        // Exported again: numbered 1..n.
        seg.mark_stored(seg.snapshot(), "series", "sop2");
        assert_eq!(seg.segment_of_dicom_number(1), Some(2));
    }

    #[test]
    fn a_heatmap_is_drawn_through_its_window() {
        let d = FractionDisplay::default();
        // In from half, as a SEG read as binary.
        assert_eq!(d.lowest_stored(), oxideviewer_core::seg::HALF_FRACTION);
        assert!(d.shows(128) && !d.shows(127));
        // Painted since: fully in.
        assert!(d.shows(0));
        assert_eq!(d.fill(0, [1, 2, 3]), ([1, 2, 3], 1.0));
        // The segment's colour, the opacity following the fraction…
        let (rgb, alpha) = d.fill(204, [1, 2, 3]);
        assert_eq!(rgb, [1, 2, 3]);
        assert!((alpha - 0.8).abs() < 1e-6);
        // …saturated at the upper bound.
        let d = d.with_window(0.1, 0.4);
        assert!(d.shows(26) && !d.shows(25));
        assert_eq!(d.fill(204, [1, 2, 3]).1, 1.0);
        assert!((d.fill(51, [1, 2, 3]).1 - 0.5).abs() < 1e-6);
        // A colour table spread over the window.
        let hot = FractionDisplay {
            colormap: Some(Colormap::HotIron),
            ..d
        };
        let t = (fraction_of(26) - hot.lower) / (hot.upper - hot.lower);
        assert_eq!(
            hot.fill(26, [1, 2, 3]).0,
            Colormap::HotIron.rgb(f64::from(t))
        );
        assert!(t < 0.01);
        assert_eq!(hot.fill(255, [1, 2, 3]), (Colormap::HotIron.rgb(1.0), 1.0));
    }

    #[test]
    fn heatmap_windows_stay_ordered() {
        let d = FractionDisplay::default().with_window(0.8, 0.3);
        assert!((d.upper - 0.3).abs() < 1e-6);
        assert!((d.lower - (0.3 - MIN_FRACTION_WINDOW)).abs() < 1e-6);
        let d = d.with_window(-1.0, 2.0);
        assert_eq!((d.lower, d.upper), (0.0, 1.0));
        let d = d.with_window(0.5, 0.0);
        assert!(d.upper >= MIN_FRACTION_WINDOW && d.lower == 0.0);
    }

    #[test]
    fn the_value_under_the_pointer_is_the_segment_s_fraction() {
        let mut segment = Segment::new(2);
        segment.label = "Emphysème".into();
        let mut heat = HeatPixels {
            width: 2,
            labels: vec![0, 2, 2, 2],
            fractions: vec![0, 128, 0, 26],
            lut: color_lut(std::slice::from_ref(&segment)),
            segments: vec![segment],
        };
        assert_eq!(heat.value_at(0, 0), None);
        assert_eq!(heat.value_at(1, 0).as_deref(), Some("Emphysème : 50 %"));
        // Painted since, outside the image: nothing.
        assert_eq!(heat.value_at(0, 1), None);
        assert_eq!(heat.value_at(2, 0), None);
        assert_eq!(heat.value_at(0, 2), None);
        assert_eq!(heat.value_at(1, 1).as_deref(), Some("Emphysème : 10 %"));
        // A hidden segment shows no value.
        heat.segments[0].visible = false;
        heat.lut = color_lut(&heat.segments);
        assert_eq!(heat.value_at(1, 0), None);
    }

    #[test]
    fn fraction_texts_are_percentages() {
        assert_eq!(fraction_text(255), "100 %");
        assert_eq!(fraction_text(128), "50 %");
        assert_eq!(fraction_text(11), "4.3 %");
        assert_eq!(fraction_text(0), "0 %");
    }

    #[test]
    fn a_heatmap_has_several_fractions_in_one_segment() {
        let mut map = Labelmap::new(2, 2, 2);
        let mut fractions = Labelmap::new(2, 2, 2);
        map.set(0, 0, 0, 1);
        map.set(1, 0, 1, 1);
        map.set(0, 1, 1, 2);
        fractions.set(0, 0, 0, 255);
        fractions.set(1, 0, 1, 255);
        fractions.set(0, 1, 1, 100);
        // One value per segment: a mask stored as fractions.
        assert!(!has_varying_fractions(&map, &fractions));
        fractions.set(1, 0, 1, 200);
        assert!(has_varying_fractions(&map, &fractions));
        // Loaded: the panel offers its window.
        let seg = SegmentationState::new(2, 2, 2);
        seg.replace_with_fractions(map.clone(), vec![Segment::new(1)], Some(fractions));
        assert!(seg.heatmap().get_untracked());
        seg.replace(map, vec![Segment::new(1)]);
        assert!(!seg.heatmap().get_untracked());
    }

    #[test]
    fn an_edit_keeps_what_the_window_showed() {
        let seg = SegmentationState::new(3, 1, 1);
        let mut map = Labelmap::new(3, 1, 1);
        let mut fractions = Labelmap::new(3, 1, 1);
        for (x, f) in [(0, 255u8), (1, 100), (2, 30)] {
            map.set(x, 0, 0, 1);
            fractions.set(x, 0, 0, f);
        }
        seg.replace_with_fractions(map, vec![Segment::new(1)], Some(fractions));
        seg.fraction_display()
            .update(|d| *d = d.with_window(0.2, 1.0));
        seg.begin_stroke(0);
        // The 30/255 voxel was hidden: out of its segment now.
        assert_eq!(seg.with_labelmap(|m| m.slice(0).to_vec()), [1, 1, 0]);
        seg.edit(|m| {
            m.set(2, 0, 0, 1);
            1
        });
        seg.end_stroke();
        assert!(!seg.is_fractional());
        assert!(!seg.heatmap().get_untracked());
        assert_eq!(seg.with_labelmap(|m| m.slice(0).to_vec()), [1, 1, 1]);
    }

    #[test]
    fn fractions_are_kept_until_the_first_edit() {
        let seg = SegmentationState::new(2, 2, 1);
        let mut map = Labelmap::new(2, 2, 1);
        map.set(0, 0, 0, 1);
        let mut fractions = Labelmap::new(2, 2, 1);
        fractions.set(0, 0, 0, 200);
        seg.replace_with_fractions(map.clone(), vec![Segment::new(1)], Some(fractions));
        assert!(seg.is_fractional());
        assert_eq!(seg.with_fractions(|f| f.map(|f| f.get(0, 0, 0))), Some(200));
        // Fractions of other dimensions are refused.
        seg.replace_with_fractions(
            map.clone(),
            vec![Segment::new(1)],
            Some(Labelmap::new(1, 1, 1)),
        );
        assert!(!seg.is_fractional());
        seg.replace_with_fractions(
            map.clone(),
            vec![Segment::new(1)],
            Some(Labelmap::new(2, 2, 1)),
        );
        assert!(seg.is_fractional());
        // An edit that changes nothing keeps them; one that does drops them.
        seg.edit(|_| 0);
        assert!(seg.is_fractional());
        seg.edit(|m| {
            m.set(1, 1, 0, 1);
            1
        });
        assert!(!seg.is_fractional());
        // `replace` loads a binary segmentation.
        seg.replace(map, vec![Segment::new(1)]);
        assert!(!seg.is_fractional());
    }

    #[test]
    fn read_only_segmentation_is_neither_edited_nor_undone() {
        let seg = SegmentationState::new(2, 2, 1);
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(0, 0, 0, 1);
            1
        });
        seg.end_stroke();
        seg.read_only().set(true);
        assert!(!seg.can_edit());
        seg.undo();
        assert_eq!(seg.voxels().get_untracked(), 1, "undo is ignored");
        assert!(seg.interpolate((1.0, 1.0)).is_err());
        seg.read_only().set(false);
        assert!(seg.can_edit());
        seg.undo();
        assert_eq!(seg.voxels().get_untracked(), 0);
    }

    fn painted() -> SegmentationState {
        let seg = SegmentationState::new(2, 2, 1);
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(0, 0, 0, 1);
            1
        });
        seg.end_stroke();
        seg
    }

    #[test]
    fn stored_segmentation_is_unchanged_until_edited() {
        let seg = painted();
        assert_eq!(seg.stored_unchanged(), None, "never stored");
        seg.mark_stored(seg.snapshot(), "series", "sop");
        assert_eq!(seg.sop_uid().get_untracked().as_deref(), Some("sop"));
        assert_eq!(
            seg.stored_unchanged(),
            Some(("series".into(), "sop".into()))
        );
        // Only how it is shown.
        seg.update_segment(1, |s| {
            s.visible = false;
            s.locked = true;
            s.color = [1, 2, 3];
        });
        seg.opacity().set(0.1);
        assert!(seg.stored_unchanged().is_some());
        seg.update_segment(1, |s| s.label = "Nodule".into());
        assert_eq!(seg.stored_unchanged(), None, "a segment renamed");
    }

    #[test]
    fn painting_name_or_segments_change_a_stored_segmentation() {
        let seg = painted();
        seg.mark_stored(seg.snapshot(), "series", "sop");
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(1, 0, 0, 1);
            1
        });
        seg.end_stroke();
        assert_eq!(seg.stored_unchanged(), None, "painted");

        let seg = painted();
        seg.mark_stored(seg.snapshot(), "series", "sop");
        seg.name().set("Foie".into());
        assert_eq!(seg.stored_unchanged(), None, "renamed");

        let seg = painted();
        seg.mark_stored(seg.snapshot(), "series", "sop");
        seg.add_segment();
        assert_eq!(seg.stored_unchanged(), None, "a segment added");
    }

    /// A SEG loaded back gives clipped codes (16 characters): naming its
    /// segment again by the configured, longer code is no change.
    #[test]
    fn a_long_scheme_given_back_clipped_is_no_change() {
        use oxideviewer_core::seg::Code;
        let seg = painted();
        seg.update_segment(1, |s| {
            s.kind = Code::new("107", "ParadimLungScree", "atypical cyst")
        });
        seg.mark_stored(seg.snapshot(), "series", "sop");
        seg.update_segment(1, |s| {
            s.kind = Code::new("107", "ParadimLungScreening2025", "atypical cyst")
        });
        assert!(seg.stored_unchanged().is_some());
        seg.update_segment(1, |s| {
            s.kind = Code::new("108", "ParadimLungScreening2025", "x")
        });
        assert_eq!(seg.stored_unchanged(), None);
    }

    #[test]
    fn snapshot_taken_before_an_edit_does_not_hide_it() {
        let seg = painted();
        let snapshot = seg.snapshot();
        // Painted while the SEG is being sent.
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(1, 1, 0, 1);
            1
        });
        seg.end_stroke();
        seg.mark_stored(snapshot, "series", "sop");
        assert_eq!(seg.stored_unchanged(), None);
    }

    #[test]
    fn reported_answers_are_those_stored_with_the_unchanged_seg() {
        let seg = painted();
        let mut answers = BTreeMap::new();
        answers.insert(1, Answers::default());
        assert_eq!(
            seg.reported_unchanged(&answers, &BTreeMap::new()),
            None,
            "nothing stored"
        );
        seg.mark_reported(answers.clone(), BTreeMap::new(), true, BTreeMap::new());
        assert_eq!(
            seg.reported_unchanged(&answers, &BTreeMap::new()),
            None,
            "no stored SEG to refer to"
        );
        seg.mark_stored(seg.snapshot(), "series", "sop");
        assert_eq!(
            seg.reported_unchanged(&answers, &BTreeMap::new()),
            None,
            "the SEG alone was stored"
        );
        seg.mark_reported(answers.clone(), BTreeMap::new(), false, BTreeMap::new());
        assert_eq!(
            seg.reported_unchanged(&answers, &BTreeMap::new()),
            Some(false),
            "a draft"
        );
        seg.mark_reported(answers.clone(), BTreeMap::new(), true, BTreeMap::new());
        assert_eq!(
            seg.reported_unchanged(&answers, &BTreeMap::new()),
            Some(true),
            "verified"
        );
        let mut other = answers.clone();
        other.get_mut(&1).unwrap().comment = "Contrôle".into();
        assert_eq!(seg.reported_unchanged(&other, &BTreeMap::new()), None);
        seg.name().set("Foie".into());
        assert_eq!(
            seg.reported_unchanged(&answers, &BTreeMap::new()),
            None,
            "the SEG changed"
        );
        // Stored again: no answers stored with the new SEG yet.
        seg.mark_stored(seg.snapshot(), "series", "sop2");
        assert_eq!(seg.reported_unchanged(&answers, &BTreeMap::new()), None);
    }

    #[test]
    fn colours_taken_by_other_segmentations_are_avoided() {
        let seg = SegmentationState::new(2, 2, 1);
        seg.add_segment();
        let (first, second) = (Segment::new(1).color, Segment::new(2).color);
        seg.avoid_colours(&[first]);
        let colours: Vec<[u8; 3]> = seg
            .segments()
            .get_untracked()
            .iter()
            .map(|s| s.color)
            .collect();
        // The second colour is freed for the first, the second moves on.
        assert_eq!(colours, vec![second, Segment::new(3).color]);
        seg.avoid_colours(&[]);
        assert_eq!(seg.segments().get_untracked()[0].color, second);
    }

    #[test]
    fn next_segment_number_fills_gaps() {
        assert_eq!(next_segment_number(&[]), Some(1));
        assert_eq!(
            next_segment_number(&[Segment::new(1), Segment::new(3)]),
            Some(2)
        );
        let all: Vec<Segment> = (1..=255).map(Segment::new).collect();
        assert_eq!(next_segment_number(&all), None);
    }

    #[test]
    fn interpolation_fills_the_gap_and_is_undoable() {
        let seg = SegmentationState::new(8, 8, 5);
        for k in [0, 4] {
            seg.begin_stroke(k);
            seg.edit(|m| {
                for c in 2..6 {
                    m.set(c, 3, k, 1);
                }
                4
            });
            seg.end_stroke();
        }
        assert_eq!(seg.interpolate((1.0, 1.0)), Ok(3));
        assert_eq!(seg.voxels().get_untracked(), 5 * 4);
        seg.undo();
        assert_eq!(seg.voxels().get_untracked(), 2 * 4);
        let lone = SegmentationState::new(4, 4, 3);
        assert!(lone.interpolate((1.0, 1.0)).is_err());
    }

    #[test]
    fn characterizing_names_and_colours_the_segment() {
        let q = Questionnaire::from_json(&serde_json::json!([{
            "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
            "isSegmentationLabel": true,
            "choices": [
                {"value": "0", "schemeDesignator": "L", "meaning": "N/A"},
                {"value": "1", "schemeDesignator": "L", "meaning": "Nodule", "rgbValues": [1, 2, 3]}
            ]
        }]))
        .unwrap();
        let seg = SegmentationState::new(2, 2, 1);
        seg.add_segment();
        let mut answers = Answers::default();
        answers
            .choices
            .insert("DCM-121071".into(), q.questions[0].choices[1].code.clone());
        assert!(!seg.named_by_answers(2, &q));
        seg.characterize(2, &q, answers);
        let s = seg.segments().get_untracked();
        assert_eq!((s[1].label.as_str(), s[1].color), ("Nodule", [1, 2, 3]));
        assert!(seg.named_by_answers(2, &q), "the label answer names it");
        assert!(!seg.named_by_answers(1, &q));
        assert!(seg.answers().get_untracked().contains_key(&2));
        assert_eq!(seg.segment_of_dicom_number(2), Some(2));
        seg.remove_segment(2);
        assert!(seg.answers().get_untracked().is_empty());
        assert_eq!(seg.segment_of_dicom_number(2), None);
    }

    #[test]
    fn voxel_strokes_are_undone_at_once() {
        let seg = SegmentationState::new(2, 2, 2);
        seg.begin_voxel_stroke();
        for (col, slice) in [(0, 0), (1, 1)] {
            seg.edit_voxels(|m| {
                m.set(col, 0, slice, 1);
                vec![VoxelChange {
                    col,
                    row: 0,
                    slice,
                    before: 0,
                    after: 1,
                }]
            });
        }
        seg.end_voxel_stroke();
        assert_eq!(seg.voxels().get_untracked(), 2);
        assert_eq!(seg.can_undo_redo(), (true, false));
        seg.undo();
        assert_eq!(seg.voxels().get_untracked(), 0);
        assert_eq!(seg.can_undo_redo(), (false, true));
        seg.redo();
        assert_eq!(seg.voxels().get_untracked(), 2);
        assert_eq!(seg.can_undo_redo(), (true, false));
    }

    #[test]
    fn settled_moves_at_the_end_of_a_stroke_only() {
        let seg = SegmentationState::new(8, 8, 5);
        let (settled, version) = (seg.settled(), seg.version());
        seg.begin_stroke(0);
        for c in 2..5 {
            seg.edit(|m| {
                m.set(c, 3, 0, 1);
                1
            });
        }
        assert_eq!(seg.settled(), settled, "not during a stroke");
        assert_eq!(seg.version(), version + 3);
        seg.end_stroke();
        assert_eq!(seg.settled(), settled + 1);
        seg.begin_stroke(4);
        seg.edit(|m| {
            m.set(3, 3, 4, 1);
            1
        });
        seg.end_stroke();
        assert_eq!(seg.settled(), settled + 2);
        seg.undo();
        assert_eq!(seg.settled(), settled + 3);
        seg.redo();
        assert_eq!(seg.settled(), settled + 4);
        assert!(seg.interpolate((1.0, 1.0)).is_ok());
        assert_eq!(seg.settled(), settled + 5);
        // An MPR stroke: at its end too.
        seg.begin_voxel_stroke();
        seg.edit_voxels(|m| {
            m.set(0, 0, 2, 1);
            vec![VoxelChange {
                col: 0,
                row: 0,
                slice: 2,
                before: 0,
                after: 1,
            }]
        });
        assert_eq!(seg.settled(), settled + 5);
        seg.end_voxel_stroke();
        assert_eq!(seg.settled(), settled + 6);
        seg.replace(Labelmap::new(8, 8, 5), vec![Segment::new(1)]);
        assert_eq!(seg.settled(), settled + 7);
        seg.remove_segment(1);
        assert_eq!(seg.settled(), settled + 8);
    }

    #[test]
    fn settled_waits_for_the_end_of_a_fractional_stroke() {
        // Slice 3: one voxel under the 50 % window (30/255), one above.
        let fractional = || {
            let seg = SegmentationState::new(8, 8, 5);
            let mut map = Labelmap::new(8, 8, 5);
            let mut fractions = Labelmap::new(8, 8, 5);
            for (c, f) in [(1, 30), (2, 255)] {
                map.set(c, 1, 3, 1);
                fractions.set(c, 1, 3, f);
            }
            seg.replace_with_fractions(map, vec![Segment::new(1)], Some(fractions));
            seg
        };
        let seg = fractional();
        let (settled, version) = (seg.settled(), seg.version());
        let mark = oxideviewer_core::seg::next_stamp();
        seg.begin_stroke(0);
        assert_eq!(seg.settled(), settled, "not at the start of a stroke");
        assert!(seg.version() > version, "the 2D sees the hidden voxel go");
        assert_eq!(seg.voxels().get_untracked(), 1);
        seg.edit(|m| {
            m.set(4, 4, 0, 1);
            1
        });
        assert_eq!(seg.settled(), settled, "not during a stroke");
        seg.end_stroke();
        assert_eq!(seg.settled(), settled + 1);
        assert_eq!(seg.with_labelmap(|m| m.stamped_since(mark)), [0, 3]);
        // An MPR stroke, an interpolation and a removal: once each.
        let seg = fractional();
        let settled = seg.settled();
        seg.begin_voxel_stroke();
        assert_eq!(seg.settled(), settled);
        seg.end_voxel_stroke();
        assert_eq!(seg.settled(), settled + 1);
        let seg = fractional();
        let settled = seg.settled();
        seg.remove_segment(1);
        assert_eq!(seg.settled(), settled + 1);
        // An interpolation with nothing to do is over all the same when
        // hidden voxels left.
        let seg = fractional();
        let settled = seg.settled();
        let mark = oxideviewer_core::seg::next_stamp();
        assert!(seg.interpolate((1.0, 1.0)).is_err());
        assert_eq!(seg.settled(), settled + 1);
        assert_eq!(seg.with_labelmap(|m| m.stamped_since(mark)), [3]);
    }

    #[test]
    fn a_fractional_layer_made_binary_is_a_new_labelmap() {
        let seg = SegmentationState::new(2, 2, 3);
        let mut map = Labelmap::new(2, 2, 3);
        let mut fractions = Labelmap::new(2, 2, 3);
        for k in 0..3 {
            map.set(0, 0, k, 1);
            fractions.set(0, 0, k, 200);
        }
        seg.replace_with_fractions(map, vec![Segment::new(1)], Some(fractions));
        let generation = seg.map_generation();
        // A stroke that changes nothing keeps the fractions.
        seg.begin_stroke(0);
        seg.edit(|_| 0);
        seg.end_stroke();
        assert!(seg.is_fractional());
        assert_eq!(seg.map_generation(), generation);
        // One dab on slice 0: every voxel goes from 200/255 to fully in,
        // slices 1 and 2 included, which no stamp names.
        let mark = oxideviewer_core::seg::next_stamp();
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(1, 1, 0, 1);
            1
        });
        seg.end_stroke();
        assert!(!seg.is_fractional());
        assert_eq!(seg.with_labelmap(|m| m.stamped_since(mark)), [0]);
        assert_eq!(seg.map_generation(), generation + 1);
        // Binary since: edits keep the labelmap.
        seg.begin_stroke(1);
        seg.edit(|m| {
            m.set(1, 1, 1, 1);
            1
        });
        seg.end_stroke();
        seg.undo();
        assert_eq!(seg.map_generation(), generation + 1);
    }

    #[test]
    fn settling_fractions_stamps_only_the_slices_it_clears() {
        let seg = SegmentationState::new(2, 1, 2);
        let mut map = Labelmap::new(2, 1, 2);
        let mut fractions = Labelmap::new(2, 1, 2);
        for k in 0..2 {
            map.set(0, 0, k, 1);
            fractions.set(0, 0, k, 255);
        }
        fractions.set(0, 0, 1, 30);
        seg.replace_with_fractions(map, vec![Segment::new(1)], Some(fractions));
        let mark = oxideviewer_core::seg::next_stamp();
        // The 30/255 voxel of slice 1 is under the window: cleared.
        seg.begin_stroke(0);
        seg.end_stroke();
        assert_eq!(seg.with_labelmap(|m| m.stamped_since(mark)), [1]);
        let mark = oxideviewer_core::seg::next_stamp();
        seg.begin_stroke(0);
        seg.end_stroke();
        assert!(seg.is_fractional(), "nothing painted");
        assert!(seg.with_labelmap(|m| m.stamped_since(mark)).is_empty());
    }

    #[test]
    fn map_generation_counts_replacements() {
        let seg = SegmentationState::new(2, 2, 2);
        let generation = seg.map_generation();
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(0, 0, 0, 1);
            1
        });
        seg.end_stroke();
        seg.undo();
        seg.redo();
        seg.add_segment();
        seg.remove_segment(2);
        assert_eq!(seg.map_generation(), generation, "edits keep the labelmap");
        seg.replace(Labelmap::new(2, 2, 2), vec![Segment::new(1)]);
        assert_eq!(seg.map_generation(), generation + 1);
        seg.replace_with_fractions(
            Labelmap::new(2, 2, 2),
            vec![Segment::new(1)],
            Some(Labelmap::new(2, 2, 2)),
        );
        assert_eq!(seg.map_generation(), generation + 2);
    }

    #[test]
    fn undo_and_redo_are_offered_only_when_they_change_something() {
        let seg = SegmentationState::new(2, 2, 1);
        assert_eq!(seg.can_undo_redo(), (false, false), "nothing drawn yet");
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(0, 0, 0, 1);
            1
        });
        seg.end_stroke();
        assert_eq!(seg.can_undo_redo(), (true, false));
        seg.undo();
        assert_eq!(seg.can_undo_redo(), (false, true));
        seg.redo();
        assert_eq!(seg.can_undo_redo(), (true, false));
        // A stroke that changes nothing is not recorded.
        seg.undo();
        seg.begin_stroke(0);
        seg.edit(|_| 0);
        seg.end_stroke();
        assert_eq!(seg.can_undo_redo(), (false, true));
        seg.redo();
        seg.read_only().set(true);
        assert_eq!(seg.can_undo_redo(), (false, false), "read only");
        seg.read_only().set(false);
        // Removing a segment clears the history.
        seg.remove_segment(1);
        assert_eq!(seg.can_undo_redo(), (false, false));
    }
    #[test]
    fn a_painted_layer_needs_saving_until_stored() {
        let seg = SegmentationState::new(2, 2, 1);
        assert!(!seg.needs_saving(), "nothing done");
        let seg = painted();
        assert!(seg.needs_saving());
        seg.mark_stored(seg.snapshot(), "series", "sop");
        assert!(!seg.needs_saving());
        seg.name().set("Foie".into());
        assert!(seg.needs_saving(), "changed after the store");
    }

    #[test]
    fn confirming_no_segment_needs_saving() {
        let seg = SegmentationState::new(2, 2, 1);
        seg.no_segment().set(true);
        assert!(seg.needs_saving());
    }

    #[test]
    fn a_read_only_layer_never_needs_saving() {
        let seg = painted();
        seg.read_only().set(true);
        assert!(!seg.needs_saving());
    }

    #[test]
    fn changed_answers_need_saving_after_the_seg_is_stored() {
        let seg = painted();
        seg.mark_stored(seg.snapshot(), "series", "sop");
        let mut answers = BTreeMap::new();
        answers.insert(1, Answers::default());
        seg.answers().set(answers.clone());
        assert!(seg.needs_saving(), "answers not reported");
        seg.mark_reported(answers.clone(), BTreeMap::new(), false, BTreeMap::new());
        assert!(seg.needs_saving(), "reported as a draft only");
        seg.mark_reported(answers.clone(), BTreeMap::new(), true, BTreeMap::new());
        assert!(!seg.needs_saving());
        answers.get_mut(&1).unwrap().comment = "Contrôle".into();
        seg.answers().set(answers);
        assert!(seg.needs_saving());
    }

    #[test]
    fn restored_layer_is_not_stored_unchanged() {
        let source = painted();
        let draft = LayerDraft {
            series_uid: "series".into(),
            geometry: crate::drafts::SeriesGeometry {
                cols: 2,
                rows: 2,
                slices: 1,
                first_sop: "a".into(),
                last_sop: "a".into(),
            },
            name: "Foie".into(),
            segments: source.segments().get_untracked(),
            active: 1,
            answers: BTreeMap::new(),
            lung_rads: BTreeMap::from([(1, "3".to_owned()), (2, "5".to_owned())]),
            no_segment: false,
            stored: Some(("seg-series".into(), "seg-sop".into())),
            labelmap: 0,
            derivation: None,
        };
        let seg = SegmentationState::new(2, 2, 1);
        let mut map = Labelmap::new(2, 2, 1);
        map.set(0, 0, 0, 1);
        seg.restore_from_draft(&draft, map);
        assert_eq!(seg.name().get_untracked(), "Foie");
        assert_eq!(seg.stored_unchanged(), None);
        assert!(seg.needs_saving());
        assert_eq!(seg.stored_series().as_deref(), Some("seg-series"));
        // The reader's Lung-RADS choices; an unknown label is dropped.
        assert_eq!(
            seg.lung_rads().get_untracked(),
            BTreeMap::from([(1, Category::C3)])
        );
    }

    #[test]
    fn a_changed_lung_rads_choice_needs_saving() {
        let seg = painted();
        seg.mark_stored(seg.snapshot(), "series", "sop");
        let answers = BTreeMap::from([(1, Answers::default())]);
        seg.answers().set(answers.clone());
        seg.mark_reported(answers.clone(), BTreeMap::new(), true, BTreeMap::new());
        assert!(!seg.needs_saving());
        seg.choose_lung_rads(1, Some(Category::C3));
        assert!(seg.needs_saving(), "the choice is not in the report");
        let choices = seg.lung_rads().get_untracked();
        assert_eq!(seg.reported_unchanged(&answers, &choices), None);
        seg.mark_reported(answers.clone(), choices.clone(), true, BTreeMap::new());
        assert_eq!(seg.reported_unchanged(&answers, &choices), Some(true));
        assert!(!seg.needs_saving());
        seg.choose_lung_rads(1, None);
        assert!(seg.needs_saving(), "back to the proposal");
        // Removing the segment drops its choice.
        seg.choose_lung_rads(1, Some(Category::C4A));
        seg.remove_segment(1);
        assert!(seg.lung_rads().get_untracked().is_empty());
    }
    #[test]
    fn a_report_saying_other_than_now_needs_saving() {
        let seg = painted();
        seg.mark_stored(seg.snapshot(), "series", "sop");
        let answers = BTreeMap::from([(1, Answers::default())]);
        seg.answers().set(answers.clone());
        let written = BTreeMap::from([(
            1,
            ReportedExtra {
                category: None,
                measurements: BTreeMap::from([("SCT-118565006".to_owned(), 10.0)]),
            },
        )]);
        seg.mark_reported(answers.clone(), BTreeMap::new(), true, written.clone());
        assert!(!seg.needs_saving_given(Some(&written)));
        assert!(!seg.needs_saving_given(None), "not known now: as stored");
        let mut now = written.clone();
        now.get_mut(&1).unwrap().category = Some(Category::C4A);
        assert!(seg.report_outdated(&now));
        assert!(
            seg.needs_saving_given(Some(&now)),
            "stored without category"
        );
        now.get_mut(&1).unwrap().category = None;
        now.get_mut(&1)
            .unwrap()
            .measurements
            .insert("SCT-373098007".to_owned(), -650.0);
        assert!(seg.needs_saving_given(Some(&now)), "stored without density");
    }

    #[test]
    fn a_reported_no_segment_is_saved_until_something_changes() {
        let seg = SegmentationState::new(2, 2, 1);
        seg.no_segment().set(true);
        assert!(seg.needs_saving());
        seg.mark_no_segment_reported();
        assert!(!seg.needs_saving(), "stored, or read back from its SR");
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(0, 0, 0, 1);
            1
        });
        seg.end_stroke();
        assert!(seg.needs_saving(), "painted since");
        seg.undo();
        seg.no_segment().set(true);
        assert!(
            seg.needs_saving(),
            "the report no longer holds once painted"
        );
    }

    /// A source of two segments computed by a model: Foie (1) on slice 0,
    /// Rein (3) on slice 1, loaded read only from SEG « 1.5.1 ».
    fn loaded_source() -> SegmentationState {
        let seg = SegmentationState::new(3, 3, 2);
        let mut map = Labelmap::new(3, 3, 2);
        for (c, r) in [(0, 0), (1, 0), (0, 1)] {
            map.set(c, r, 0, 1);
        }
        map.set(2, 2, 1, 3);
        let model = |n: u8, label: &str| Segment {
            label: label.into(),
            algorithm: oxideviewer_core::seg::AlgorithmType::Automatic,
            algorithm_name: Some("Model 2".into()),
            ..Segment::new(n)
        };
        seg.replace(map, vec![model(1, "Foie"), model(3, "Rein")]);
        seg.mark_stored(seg.snapshot(), "1.5", "1.5.1");
        seg.mark_numbered_as_loaded();
        seg.read_only().set(true);
        seg
    }

    fn source_ref() -> SourceSegRef {
        SourceSegRef {
            series_uid: "1.5".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
            sop_instance_uid: "1.5.1".into(),
        }
    }

    /// The copy of every segment of `source`, as « Affiner » makes it.
    fn derived_from(source: &SegmentationState) -> SegmentationState {
        let layers = crate::seg_derive::with_layer_refs(std::slice::from_ref(source), |refs| {
            oxideviewer_core::seg::derive::derive_layers(
                refs,
                oxideviewer_core::seg::DeriveRequest {
                    source: source_ref(),
                    selection: vec![1, 3],
                    threshold: 128,
                },
            )
        })
        .unwrap();
        let layer = layers.into_iter().next().unwrap();
        let seg = SegmentationState::new(3, 3, 2);
        seg.replace(layer.map, layer.segments);
        seg.set_derivation(LayerDerivation {
            derivation: layer.derivation,
            source_description: "Auto".into(),
            in_place: false,
        });
        seg
    }

    fn algorithms(seg: &SegmentationState) -> Vec<(u8, oxideviewer_core::seg::AlgorithmType)> {
        seg.export_segments()
            .iter()
            .map(|s| (s.number, s.algorithm))
            .collect()
    }

    #[test]
    fn derived_layer_needs_saving_at_once() {
        use oxideviewer_core::seg::AlgorithmType::{Automatic, SemiAutomatic};
        let source = loaded_source();
        assert!(!source.needs_saving());
        let seg = derived_from(&source);
        assert_eq!(seg.derived(), Some(false));
        assert_eq!(seg.derived_source(), Some(source_ref()));
        // Not on the PACS as such, untouched or not.
        assert!(seg.needs_saving());
        assert_eq!(algorithms(&seg), [(1, Automatic), (2, Automatic)]);
        assert!(seg.track_changes(&mut || false));
        assert!(seg.modified().get_untracked().is_empty());
        // A stroke on the kidney (2 in the copy): it alone is modified.
        seg.begin_stroke(1);
        seg.edit(|m| {
            m.set(0, 0, 1, 2);
            1
        });
        seg.end_stroke();
        while !seg.track_changes(&mut || false) {}
        assert_eq!(seg.modified().get_untracked(), [2].into());
        assert_eq!(algorithms(&seg), [(1, Automatic), (2, SemiAutomatic)]);
        // Undone: intact again.
        seg.undo();
        while !seg.track_changes(&mut || false) {}
        assert!(seg.modified().get_untracked().is_empty());
        // Stored: nothing left to save.
        seg.mark_stored(seg.snapshot(), "1.9", "1.9.1");
        assert!(!seg.needs_saving());
        assert!(seg.derivation().is_some(), "kept once stored");
        // Replaced by another content: no longer derived.
        seg.replace(Labelmap::new(3, 3, 2), vec![Segment::new(1)]);
        assert_eq!(seg.derived(), None);
        assert_eq!(
            algorithms(&seg),
            [(1, oxideviewer_core::seg::AlgorithmType::Manual)]
        );
    }

    #[test]
    fn a_removed_derived_segment_never_lends_its_identity() {
        use oxideviewer_core::seg::AlgorithmType::{Automatic, Manual};
        let seg = derived_from(&loaded_source());
        seg.remove_segment(1);
        assert!(seg.derivation().unwrap().derivation.segment(1).is_none());
        // The lowest free number goes to the next segment: painted by hand.
        seg.add_segment();
        assert_eq!(seg.active().get_untracked(), 1);
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(2, 2, 0, 1);
            1
        });
        seg.end_stroke();
        while !seg.track_changes(&mut || false) {}
        assert!(seg.modified().get_untracked().is_empty());
        let exported = seg.export_segments();
        let one = exported.iter().find(|s| s.number == 1).unwrap();
        assert_eq!(
            (one.algorithm, one.algorithm_name.as_deref()),
            (Manual, None)
        );
        let two = exported.iter().find(|s| s.number == 2).unwrap();
        assert_eq!(
            (two.algorithm, two.algorithm_name.as_deref()),
            (Automatic, Some("Model 2"))
        );
    }

    #[test]
    fn fractional_in_place_settles_at_the_derivation_threshold() {
        use oxideviewer_core::seg::AlgorithmType::{Automatic, SemiAutomatic};
        let seg = SegmentationState::new(3, 3, 2);
        let mut map = Labelmap::new(3, 3, 2);
        let mut fractions = Labelmap::new(3, 3, 2);
        for (c, r, k, label, f) in [
            (0, 0, 0, 1, 250),
            (1, 0, 0, 1, 200),
            (2, 2, 1, 3, 200),
            (1, 1, 1, 3, 250),
        ] {
            map.set(c, r, k, label);
            fractions.set(c, r, k, f);
        }
        let model = |n: u8| Segment {
            algorithm: Automatic,
            algorithm_name: Some("Model".into()),
            ..Segment::new(n)
        };
        seg.replace_with_fractions(map, vec![model(1), model(3)], Some(fractions));
        seg.mark_stored(seg.snapshot(), "1.5", "1.5.1");
        seg.mark_numbered_as_loaded();
        seg.read_only().set(true);
        seg.make_editable();
        // The window moves between making editable and the first stroke.
        seg.fraction_display()
            .update(|d| *d = d.with_window(0.9, 1.0));
        seg.begin_stroke(0);
        seg.edit(|m| {
            m.set(2, 0, 0, 1);
            1
        });
        seg.end_stroke();
        while !seg.track_changes(&mut || false) {}
        let modified = seg.modified().get_untracked();
        assert!(modified.contains(&1), "{modified:?}");
        assert!(!modified.contains(&3), "{modified:?}");
        assert_eq!(algorithms(&seg), [(1, SemiAutomatic), (3, Automatic)]);
    }

    #[test]
    fn edit_in_place_takes_a_derivation() {
        use oxideviewer_core::seg::AlgorithmType::{Automatic, SemiAutomatic};
        let seg = loaded_source();
        seg.make_editable();
        assert!(!seg.read_only().get_untracked());
        assert_eq!(seg.derived(), Some(true));
        let info = seg.derivation().unwrap();
        assert!(info.in_place);
        assert_eq!(info.derivation.source, source_ref());
        // Its own numbers, the DICOM ones it was loaded with.
        let numbers: Vec<_> = info
            .derivation
            .segments
            .iter()
            .map(|d| (d.number, d.source_number))
            .collect();
        assert_eq!(numbers, [(1, 1), (3, 3)]);
        assert_eq!(algorithms(&seg), [(1, Automatic), (3, Automatic)]);
        // Nothing else changes: stored as loaded, numbered as loaded.
        assert!(seg.stored_unchanged().is_some());
        assert_eq!(seg.segment_of_dicom_number(3), Some(3));
        // The reader changes the kidney.
        seg.begin_stroke(1);
        seg.edit(|m| {
            m.set(1, 1, 1, 3);
            1
        });
        seg.end_stroke();
        assert_eq!(algorithms(&seg), [(1, Automatic), (3, SemiAutomatic)]);
        // An editable layer is left as it is.
        let painted = painted();
        painted.make_editable();
        assert_eq!(painted.derived(), None);
    }
}
