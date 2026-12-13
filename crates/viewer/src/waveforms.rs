//! Waveform series (ECG, hemodynamic, audio, EEG… : `WAVEFORM_MODALITIES`)
//! opened in grid cells, as reports and documents are: never a
//! `SeriesStore`. The app's module only knows which series are waveforms
//! (`is_waveform_series`, `thumbnail_word`); the rest is linked in the
//! media cells' module (`media_cell`, loaded by `media_host`).
//! There, `WaveformDocuments` (one per workspace, `Copy`, under an owner of
//! that module) lists the instances of each series (newest first) and gets
//! the selected one decoded **in the decoding worker** from the app
//! (`media_cell::WaveformSource`: the app fetches it as a Part 10 file,
//! `decode_worker::decode_waveform_message`; a Holter never freezes the
//! page, and the decoder stays out of both modules), kept by SOP Instance
//! UID. It also keeps each cell's view (`WaveformViewState`: layout, speed,
//! gain, zoom, scroll, calipers) across layout changes, and the keys of the
//! cell shown (`key`).
//!
//! The pure part (state, zoom, canvas size, caliper dragging) is tested
//! natively; the geometry itself is `core::ecg`'s.

use std::collections::HashMap;
use std::sync::Arc;

use dicom_dictionary_std::tags;
use leptos::prelude::*;
use oxideviewer_core::ecg::{
    Caliper, CaliperEnd, EcgLayout, EcgMeasure, EcgPage, PAGE_S, StackedPage,
};
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_core::waveform::{MultiplexGroup, WaveformDocument, is_waveform_class};

use crate::i18n::tr;
use crate::media_cell::WaveformSource;
use crate::sr_documents::SrInstance;

/// Modalities of the waveform series (PS3.3 C.7.3.1.1.1; `BP` and
/// `ARRHYTHMIA` are not modalities, task 0 W12).
pub const WAVEFORM_MODALITIES: [&str; 9] =
    ["ECG", "HD", "EPS", "AU", "RESP", "EEG", "EMG", "EOG", "POS"];

/// Whether a series holds waveforms, shown in their own kind of cell: a
/// waveform modality and, once its instances' classes were looked up
/// (`look_up_classes`), one of a waveform storage class at least (an ECG
/// series of Secondary Captures of a tracing, or of a PDF, opens as images
/// or as a document). Not looked up (the listing failed): the modality.
pub fn is_waveform_series(series: &SeriesSummary) -> bool {
    WAVEFORM_MODALITIES.contains(&series.modality.trim())
        && series
            .sop_classes
            .as_ref()
            .is_none_or(|classes| classes.iter().any(|c| is_waveform_class(c)))
}

/// Whether the classes of a series' instances are to be looked up before
/// it is routed: a waveform modality whose classes are not known yet.
pub fn needs_class_lookup(series: &SeriesSummary) -> bool {
    WAVEFORM_MODALITIES.contains(&series.modality.trim()) && series.sop_classes.is_none()
}

/// The distinct SOP Class UIDs of a QIDO-RS instance listing, in order.
pub fn classes_of(instances: &[DicomJson]) -> Vec<String> {
    let mut classes: Vec<String> = Vec::new();
    for ds in instances {
        if let Some(class) = ds.str(tags::SOP_CLASS_UID).filter(|c| !c.is_empty())
            && !classes.contains(&class)
        {
            classes.push(class);
        }
    }
    classes
}

/// Looks up the classes of the instances of the series of `list` that
/// need it (`needs_class_lookup`; one QIDO-RS instance listing each, all
/// at once), each in its own study (`SeriesSummary::study_uid`); a listing
/// that fails leaves the series routed by modality.
pub async fn look_up_classes(
    client: &oxideviewer_dicomweb::DicomWebClient,
    list: &mut [SeriesSummary],
) {
    let wanted: Vec<usize> = (0..list.len())
        .filter(|&i| needs_class_lookup(&list[i]))
        .collect();
    let listings = futures::future::join_all(wanted.iter().map(|&i| {
        let (study_uid, series_uid) = (list[i].study_uid.clone(), list[i].series_uid.clone());
        async move { client.search_instances(&study_uid, &series_uid, "").await }
    }))
    .await;
    for (i, listing) in wanted.into_iter().zip(listings) {
        if let Ok(instances) = listing {
            let raws: Vec<DicomJson> = instances.into_iter().map(|m| m.raw).collect();
            list[i].sop_classes = Some(classes_of(&raws));
        }
    }
}

/// Word of the generic thumbnail of a waveform series' card.
pub fn thumbnail_word(modality: &str) -> &str {
    match modality.trim() {
        "AU" => "AUDIO",
        other => other,
    }
}

/// Zoom levels of the − and + buttons (times the nominal millimetre).
pub const ZOOM_STEPS: [f64; 11] = [0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
/// Margin left around the page by the fitted zoom, in CSS pixels.
pub const FIT_MARGIN_PX: f64 = 8.0;
/// Largest side of the canvas, in device pixels (it covers the view only).
pub const MAX_CANVAS_SIDE: f64 = 8192.0;
/// Distance at which a caliper end is caught, in CSS pixels.
pub const HANDLE_PX: f64 = 8.0;
/// A new caliper shorter than this (a click) is dropped.
pub const MIN_CALIPER_MS: f64 = 2.0;
/// Seconds shown by the stacked channels.
pub const STACKED_WINDOW_S: f64 = PAGE_S;
/// Gains offered for a stacked channel.
pub const CHANNEL_GAINS: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];

/// How the paper is sized in its cell.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum WaveZoom {
    /// The page fills the width of the cell.
    #[default]
    Fit,
    /// Times the nominal millimetre.
    Factor(f64),
}

/// The zoom of `zoom` for a page `width_at_1` CSS pixels wide at zoom 1 in a
/// view `view_width` wide (a fitted zoom never above 4 nor below 0.25).
pub fn effective_zoom(zoom: WaveZoom, width_at_1: f64, view_width: f64) -> f64 {
    let (lo, hi) = (ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1]);
    match zoom {
        WaveZoom::Factor(z) if z.is_finite() && z > 0.0 => z.clamp(lo, hi),
        WaveZoom::Factor(_) => 1.0,
        WaveZoom::Fit => {
            if width_at_1 > 0.0 && view_width > 2.0 * FIT_MARGIN_PX {
                ((view_width - 2.0 * FIT_MARGIN_PX) / width_at_1).clamp(lo, hi)
            } else {
                1.0
            }
        }
    }
}

/// The next zoom step above (`up`) or below `current`.
pub fn next_zoom(current: f64, up: bool) -> f64 {
    if up {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|z| *z > current * 1.01)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|z| *z < current / 1.01)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// Device pixels of a canvas covering a view of `width` × `height` CSS
/// pixels at `dpr` (each side at most [`MAX_CANVAS_SIDE`]), and the scale
/// from CSS to device pixels actually used.
pub fn canvas_size(width: f64, height: f64, dpr: f64) -> (u32, u32, f64) {
    let dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let largest = width.max(height).max(1.0);
    let scale = dpr.min(MAX_CANVAS_SIDE / largest);
    let side = |v: f64| (v.max(0.0) * scale).round().max(1.0) as u32;
    (side(width), side(height), scale)
}

/// A cell's view of its waveform, kept by the workspace across layout
/// changes; what belongs to an instance (calipers, scroll, group, gains) is
/// reset when the cell shows another (`for_instance`).
#[derive(Debug, Clone, PartialEq)]
pub struct WaveformViewState {
    /// The instance the rest belongs to.
    pub sop: Option<String>,
    /// The multiplex group shown; `None`: the document's display group.
    pub group: Option<usize>,
    pub layout: EcgLayout,
    pub rhythm: Option<usize>,
    pub speed_mm_s: f64,
    pub gain_mm_mv: f64,
    pub zoom: WaveZoom,
    /// Start of the page (ECG) or of the window (stacked), group seconds.
    pub start_s: f64,
    pub calipers: Vec<Caliper>,
    pub selected: Option<usize>,
    /// Dragging on the tracings draws a caliper (else it scrolls).
    pub caliper_tool: bool,
    /// Gain of each stacked channel.
    pub gains: Vec<f64>,
}

impl Default for WaveformViewState {
    fn default() -> Self {
        WaveformViewState {
            sop: None,
            group: None,
            layout: EcgLayout::ThreeByFour,
            rhythm: None,
            speed_mm_s: 25.0,
            gain_mm_mv: 10.0,
            zoom: WaveZoom::Fit,
            start_s: 0.0,
            calipers: Vec::new(),
            selected: None,
            caliper_tool: false,
            gains: Vec::new(),
        }
    }
}

/// A key of a waveform cell, as `WaveformViewState::key` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveKey {
    /// ← / → (Shift: a page).
    Scroll { forward: bool, page: bool },
    /// Delete / Backspace: the selected caliper.
    Delete,
    /// Escape: no caliper selected.
    Deselect,
    /// Space: play or pause (an audio waveform).
    PlayPause,
}

impl WaveKey {
    pub fn of(key: &str, shift: bool) -> Option<WaveKey> {
        match key {
            "ArrowLeft" => Some(WaveKey::Scroll {
                forward: false,
                page: shift,
            }),
            "ArrowRight" => Some(WaveKey::Scroll {
                forward: true,
                page: shift,
            }),
            "Delete" | "Backspace" => Some(WaveKey::Delete),
            "Escape" => Some(WaveKey::Deselect),
            " " => Some(WaveKey::PlayPause),
            _ => None,
        }
    }
}

/// Seconds scrolled by ← / →.
pub const SCROLL_STEP_S: f64 = 1.0;

impl WaveformViewState {
    /// Resets what belongs to an instance when the cell shows another.
    pub fn for_instance(&mut self, sop: &str) {
        if self.sop.as_deref() == Some(sop) {
            return;
        }
        let kept = WaveformViewState {
            speed_mm_s: self.speed_mm_s,
            gain_mm_mv: self.gain_mm_mv,
            zoom: self.zoom,
            caliper_tool: self.caliper_tool,
            layout: match self.layout {
                // A channel of the other instance would be another lead.
                EcgLayout::Single(_) => EcgLayout::ThreeByFour,
                other => other,
            },
            ..WaveformViewState::default()
        };
        *self = WaveformViewState {
            sop: Some(sop.to_owned()),
            ..kept
        };
    }

    /// Shows group `group`: its calipers and scroll are its own.
    pub fn select_group(&mut self, group: Option<usize>) {
        if self.group != group {
            self.group = group;
            self.start_s = 0.0;
            self.calipers.clear();
            self.selected = None;
        }
    }

    /// The start after scrolling by `delta_s`, kept so that a window of
    /// `window_s` stays within the group.
    pub fn scroll(&mut self, group: &MultiplexGroup, window_s: f64, delta_s: f64) -> bool {
        let last = (group.duration_s() - window_s).max(0.0);
        let start = (self.start_s + delta_s).clamp(0.0, last);
        let moved = start != self.start_s;
        self.start_s = start;
        moved
    }

    /// Removes the selected caliper.
    pub fn delete_selected(&mut self) -> bool {
        match self.selected.take() {
            Some(i) if i < self.calipers.len() => {
                self.calipers.remove(i);
                true
            }
            _ => false,
        }
    }

    /// Applies a key of the cell; whether it was its.
    pub fn key(&mut self, key: WaveKey, group: Option<&MultiplexGroup>, window_s: f64) -> bool {
        match key {
            WaveKey::Scroll { forward, page } => {
                let Some(group) = group else { return false };
                let step = if page { window_s } else { SCROLL_STEP_S };
                self.scroll(group, window_s, if forward { step } else { -step });
                true
            }
            WaveKey::Delete => self.delete_selected(),
            WaveKey::Deselect => self.selected.take().is_some(),
            WaveKey::PlayPause => false,
        }
    }
}

/// What a drag on the tracings does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Drag {
    /// Moves an end of a caliper; `new` while it is being drawn.
    End {
        caliper: usize,
        end: CaliperEnd,
        new: bool,
    },
    /// Scrolls the recording: where the pointer and the page started.
    Scroll { x0: f64, start_s: f64 },
}

/// A page calipers are drawn on: the ECG paper or the stacked channels.
pub trait CaliperSurface {
    fn hit(&self, calipers: &[Caliper], p: [f64; 2]) -> Option<(usize, CaliperEnd)>;
    /// A caliper of no length on the tracing under a pixel.
    fn start_at(&self, p: [f64; 2]) -> Option<Caliper>;
    fn moved(&self, caliper: &Caliper, end: CaliperEnd, p: [f64; 2]) -> Caliper;
    /// CSS pixels per second.
    fn px_per_s(&self) -> f64;
}

impl CaliperSurface for EcgPage {
    fn hit(&self, calipers: &[Caliper], p: [f64; 2]) -> Option<(usize, CaliperEnd)> {
        self.hit_caliper(calipers, p[0], p[1], HANDLE_PX)
    }

    fn start_at(&self, p: [f64; 2]) -> Option<Caliper> {
        let panel = self.panel_at(p[0], p[1])?;
        Some(self.caliper(panel, p, p))
    }

    fn moved(&self, caliper: &Caliper, end: CaliperEnd, p: [f64; 2]) -> Caliper {
        self.move_caliper(caliper, end, p)
    }

    fn px_per_s(&self) -> f64 {
        self.scale.px_per_s()
    }
}

impl CaliperSurface for StackedPage {
    fn hit(&self, calipers: &[Caliper], p: [f64; 2]) -> Option<(usize, CaliperEnd)> {
        self.hit_caliper(calipers, p[0], p[1], HANDLE_PX)
    }

    fn start_at(&self, p: [f64; 2]) -> Option<Caliper> {
        let row = self.row_at(p[1])?;
        (p[0] >= 0.0 && p[0] <= self.width_px).then(|| self.caliper(row, p, p))
    }

    fn moved(&self, caliper: &Caliper, end: CaliperEnd, p: [f64; 2]) -> Caliper {
        self.move_caliper(caliper, end, p)
    }

    fn px_per_s(&self) -> f64 {
        self.px_per_s
    }
}

/// A press at `p` (page pixels): an end of a caliper caught (selected), a
/// new caliper with the caliper tool, else a scroll.
pub fn press(surface: &impl CaliperSurface, state: &mut WaveformViewState, p: [f64; 2]) -> Drag {
    if let Some((caliper, end)) = surface.hit(&state.calipers, p) {
        state.selected = Some(caliper);
        return Drag::End {
            caliper,
            end,
            new: false,
        };
    }
    if state.caliper_tool
        && let Some(c) = surface.start_at(p)
    {
        state.calipers.push(c);
        let caliper = state.calipers.len() - 1;
        state.selected = Some(caliper);
        return Drag::End {
            caliper,
            end: CaliperEnd::End,
            new: true,
        };
    }
    state.selected = None;
    Drag::Scroll {
        x0: p[0],
        start_s: state.start_s,
    }
}

/// The pointer moved to `p` during `drag`; `group` and `window_s` bound
/// the scroll.
pub fn drag_to(
    surface: &impl CaliperSurface,
    state: &mut WaveformViewState,
    drag: Drag,
    p: [f64; 2],
    group: &MultiplexGroup,
    window_s: f64,
) {
    match drag {
        Drag::End { caliper, end, .. } => {
            if let Some(c) = state.calipers.get(caliper).copied() {
                state.calipers[caliper] = surface.moved(&c, end, p);
            }
        }
        Drag::Scroll { x0, start_s } => {
            let px_per_s = surface.px_per_s();
            if px_per_s > 0.0 {
                state.start_s = start_s;
                state.scroll(group, window_s, -(p[0] - x0) / px_per_s);
            }
        }
    }
}

/// The drag ended: a new caliper that was only a click is dropped.
pub fn release(state: &mut WaveformViewState, drag: Drag) {
    if let Drag::End {
        caliper, new: true, ..
    } = drag
        && state
            .calipers
            .get(caliper)
            .is_some_and(|c| c.interval_ms() < MIN_CALIPER_MS)
    {
        state.calipers.remove(caliper);
        state.selected = None;
    }
}

/// Name of a measurement of the device, in the interface language.
pub fn measure_name(measure: EcgMeasure) -> &'static str {
    use EcgMeasure::*;
    match measure {
        VentricularRate => tr("Fréquence ventriculaire"),
        AtrialRate => tr("Fréquence auriculaire"),
        HeartRate => tr("Fréquence cardiaque"),
        Pr => tr("Intervalle PR"),
        Qrs => tr("Durée du QRS"),
        Qt => tr("Intervalle QT"),
        Qtc => tr("Intervalle QTc"),
        QtcBazett => tr("Intervalle QTc (Bazett)"),
        QtcFridericia => tr("Intervalle QTc (Fridericia)"),
        QtcHodges => tr("Intervalle QTc (Hodges)"),
        QtcFramingham => tr("Intervalle QTc (Framingham)"),
        Rr => tr("Intervalle RR"),
        Pp => tr("Intervalle PP"),
        PAxis => tr("Axe de P"),
        QrsAxis => tr("Axe du QRS"),
        TAxis => tr("Axe de T"),
    }
}

/// A number as shown (at most `decimals`, trailing zeros dropped).
pub fn format_number(value: f64, decimals: usize) -> String {
    if !value.is_finite() {
        return "–".into();
    }
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    if text == "-0" {
        "0".into()
    } else {
        text.into()
    }
}

/// [`format_number`] as `lang` writes it (decimal comma in French, German
/// and Italian), for the text of the interface; attributes and files keep
/// [`format_number`].
pub fn number_in(value: f64, decimals: usize, lang: crate::i18n::Lang) -> String {
    crate::i18n::decimal_in(&format_number(value, decimals), lang)
}

/// [`number_in`] the current language (tracked).
pub fn shown_number(value: f64, decimals: usize) -> String {
    number_in(value, decimals, crate::i18n::lang())
}

/// Name of the CSV saved for a waveform: its series description, else its
/// kind.
pub fn csv_name(series_description: &str, modality: &str) -> String {
    format!("{}.csv", file_stem(series_description, modality))
}

/// Name of the WAV saved for an audio waveform, as `csv_name`.
pub fn wav_name(series_description: &str, modality: &str) -> String {
    format!("{}.wav", file_stem(series_description, modality))
}

fn file_stem(series_description: &str, modality: &str) -> String {
    let stem = crate::download::file_stem(series_description, "");
    if stem.is_empty() {
        crate::download::file_stem(modality, "courbe")
    } else {
        stem
    }
}

/// Loaded state of an asynchronous value.
type Loaded<T> = Option<Result<T, String>>;

/// A waveform series opened in the viewer.
#[derive(Clone, Copy)]
pub struct WaveformSeries {
    instances: RwSignal<Loaded<Vec<SrInstance>>>,
    selected: RwSignal<Option<String>>,
    document: RwSignal<Loaded<Arc<WaveformDocument>>>,
}

impl WaveformSeries {
    /// Instances, newest first, once the metadata is read.
    pub fn instances(&self) -> Signal<Loaded<Vec<SrInstance>>> {
        self.instances.into()
    }

    /// SOP Instance UID of the instance shown; the newest by default.
    pub fn selected(&self) -> RwSignal<Option<String>> {
        self.selected
    }

    /// Decoded waveform of the selected instance; `None` while it loads.
    pub fn document(&self) -> Signal<Loaded<Arc<WaveformDocument>>> {
        self.document.into()
    }

    fn load(source: WaveformSource) -> WaveformSeries {
        let series = WaveformSeries {
            instances: RwSignal::new(None),
            selected: RwSignal::new(None),
            document: RwSignal::new(None),
        };
        let WaveformSeries {
            instances,
            selected,
            document,
        } = series;
        // Decoded instances by SOP Instance UID, the shown one and the one
        // before: switching back is immediate.
        let decoded = StoredValue::new(RecentDocuments::<WaveformDocument>::new(
            KEPT_DOCUMENTS,
            KEPT_SAMPLES,
        ));
        {
            let source = source.clone();
            leptos::task::spawn_local(async move {
                let result = source.instances().await;
                match &result {
                    Ok(list) => match list.first() {
                        Some(newest) => {
                            selected.try_update(|s| {
                                s.get_or_insert_with(|| newest.sop_uid.clone());
                            });
                        }
                        None => {
                            document.try_set(Some(Err(tr("série de courbes vide").to_owned())));
                        }
                    },
                    Err(e) => {
                        document.try_set(Some(Err(e.clone())));
                    }
                }
                instances.try_set(Some(result));
            });
        }
        // Reads `selected` only and writes `document`: no loop.
        Effect::new(move |_| {
            let Some(sop) = selected.get() else { return };
            if let Some(doc) = decoded.try_update_value(|d| d.get(&sop)).flatten() {
                document.set(Some(Ok(doc)));
                return;
            }
            document.set(None);
            let source = source.clone();
            leptos::task::spawn_local(async move {
                let result = source
                    .document(&sop)
                    .await
                    .and_then(|reply| crate::decode_worker::waveform_from_message(&reply))
                    .map(Arc::new);
                if let Ok(doc) = &result {
                    let samples = sample_count(doc);
                    decoded.try_update_value(|d| d.insert(sop.clone(), doc.clone(), samples));
                }
                // Another instance may have been chosen meanwhile.
                if selected.try_get_untracked().flatten().as_deref() == Some(sop.as_str()) {
                    document.try_set(Some(result));
                }
            });
        });
        series
    }
}

/// Decoded waveforms kept by a series: the one shown and the one before
/// (switching back is immediate), no more (a Holter can be hundreds of
/// megabytes).
pub const KEPT_DOCUMENTS: usize = 2;
/// Samples of the decoded waveforms a series keeps (4 bytes each): beyond
/// this, only the newest stays.
pub const KEPT_SAMPLES: usize = 1 << 25;

/// The decoded documents kept, most recently shown first, at most
/// `max_entries` and `max_samples` samples (the newest always kept).
#[derive(Debug)]
pub struct RecentDocuments<T> {
    entries: Vec<(String, Arc<T>, usize)>,
    max_entries: usize,
    max_samples: usize,
}

impl<T> RecentDocuments<T> {
    pub fn new(max_entries: usize, max_samples: usize) -> Self {
        RecentDocuments {
            entries: Vec::new(),
            max_entries: max_entries.max(1),
            max_samples,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The document of `sop`, made the most recent.
    pub fn get(&mut self, sop: &str) -> Option<Arc<T>> {
        let i = self.entries.iter().position(|(s, _, _)| s == sop)?;
        let entry = self.entries.remove(i);
        let doc = entry.1.clone();
        self.entries.insert(0, entry);
        Some(doc)
    }

    /// Keeps `doc` (of `samples` samples) as the most recent, dropping the
    /// oldest beyond the bounds.
    pub fn insert(&mut self, sop: String, doc: Arc<T>, samples: usize) {
        self.entries.retain(|(s, _, _)| *s != sop);
        self.entries.insert(0, (sop, doc, samples));
        let total = |e: &[(String, Arc<T>, usize)]| e.iter().map(|(_, _, n)| *n).sum::<usize>();
        while self.entries.len() > 1
            && (self.entries.len() > self.max_entries || total(&self.entries) > self.max_samples)
        {
            self.entries.pop();
        }
    }
}

/// Samples of a decoded waveform (every channel of every group).
pub fn sample_count(doc: &WaveformDocument) -> usize {
    doc.groups
        .iter()
        .map(|g| g.samples.saturating_mul(g.channels.len()))
        .fold(0, usize::saturating_add)
}

/// What a waveform cell does with a key (registered by its viewport).
pub type KeyHandler = Callback<WaveKey, bool>;

/// The waveform series opened in the workspace, the view of each cell and
/// the keys of the cells that show one.
#[derive(Clone, Copy)]
pub struct WaveformDocuments {
    owner: StoredValue<Option<Owner>>,
    series: StoredValue<HashMap<String, WaveformSeries>>,
    states: StoredValue<HashMap<usize, RwSignal<WaveformViewState>>>,
    /// Per cell: the handler of the viewport mounted there, with the token
    /// of its registration.
    keys: StoredValue<HashMap<usize, (u64, KeyHandler)>>,
    next_key: StoredValue<u64>,
}

impl Default for WaveformDocuments {
    fn default() -> Self {
        WaveformDocuments::new()
    }
}

impl WaveformDocuments {
    /// To be called under the owner that keeps the series (the workspace's,
    /// in the media cells' module).
    pub fn new() -> WaveformDocuments {
        WaveformDocuments {
            owner: StoredValue::new(Owner::current()),
            series: StoredValue::new(HashMap::new()),
            states: StoredValue::new(HashMap::new()),
            keys: StoredValue::new(HashMap::new()),
            next_key: StoredValue::new(0),
        }
    }

    fn under_owner<T>(&self, make: impl FnOnce() -> T) -> T {
        match self.owner.get_value() {
            Some(owner) => owner.with(make),
            None => make(),
        }
    }

    /// The waveform series `series_uid`, loading it from `source` the first
    /// time.
    pub fn open(&self, series_uid: &str, source: WaveformSource) -> WaveformSeries {
        if let Some(open) = self.series.with_value(|s| s.get(series_uid).copied()) {
            return open;
        }
        let series = self.under_owner(|| WaveformSeries::load(source));
        self.series
            .update_value(|s| _ = s.insert(series_uid.to_owned(), series));
        series
    }

    /// The view of cell `cell`, kept across layout changes.
    pub fn state(&self, cell: usize) -> RwSignal<WaveformViewState> {
        if let Some(state) = self.states.with_value(|s| s.get(&cell).copied()) {
            return state;
        }
        let state = self.under_owner(|| RwSignal::new(WaveformViewState::default()));
        self.states.update_value(|s| _ = s.insert(cell, state));
        state
    }

    /// The viewport mounted in `cell` takes its keys (in place of the one
    /// before); the token to give back to `unregister_keys`.
    pub fn register_keys(&self, cell: usize, handler: KeyHandler) -> u64 {
        let token = self.next_key.get_value() + 1;
        self.next_key.set_value(token);
        self.keys
            .update_value(|k| _ = k.insert(cell, (token, handler)));
        token
    }

    /// The viewport goes: its keys too, unless another took the cell since.
    pub fn unregister_keys(&self, cell: usize, token: u64) {
        self.keys.try_update_value(|k| {
            if k.get(&cell).is_some_and(|(t, _)| *t == token) {
                k.remove(&cell);
            }
        });
    }

    /// A key pressed while cell `cell` is active: whether its viewport took
    /// it.
    pub fn key(&self, cell: usize, key: &str, shift: bool) -> bool {
        let Some(key) = WaveKey::of(key, shift) else {
            return false;
        };
        self.keys
            .with_value(|k| k.get(&cell).map(|(_, h)| *h))
            .is_some_and(|h| h.run(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::ecg::{EcgScale, LeadMap, PX_PER_MM, ecg_page, stacked_page};
    use oxideviewer_core::waveform::{
        Channel, Code, Filters, MultiplexGroup, Originality, SampleInterpretation,
    };

    fn series(modality: &str) -> SeriesSummary {
        SeriesSummary {
            series_uid: "1.2".into(),
            modality: modality.into(),
            ..Default::default()
        }
    }

    #[test]
    fn waveform_modalities_are_waveform_series() {
        for m in WAVEFORM_MODALITIES {
            assert!(is_waveform_series(&series(m)), "{m}");
        }
        for m in ["CT", "SR", "DOC", "BP", "ARRHYTHMIA", "US"] {
            assert!(!is_waveform_series(&series(m)), "{m}");
        }
        assert_eq!(thumbnail_word("AU"), "AUDIO");
        assert_eq!(thumbnail_word("ECG"), "ECG");
        assert_eq!(thumbnail_word("HD"), "HD");
    }

    #[test]
    fn decoded_waveforms_kept_are_the_shown_and_the_previous() {
        let mut kept = RecentDocuments::new(2, 100);
        kept.insert("a".into(), Arc::new(1), 10);
        kept.insert("b".into(), Arc::new(2), 10);
        assert_eq!(kept.get("a").as_deref(), Some(&1));
        // `a` was shown last: `b` goes.
        kept.insert("c".into(), Arc::new(3), 10);
        assert_eq!(kept.get("b"), None);
        assert_eq!(kept.get("a").as_deref(), Some(&1));
        assert_eq!(kept.get("c").as_deref(), Some(&3));
        assert_eq!(kept.len(), 2);
        // Beyond the samples, only the newest stays, however large.
        kept.insert("holter".into(), Arc::new(4), 150);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.get("holter").as_deref(), Some(&4));
        kept.insert("d".into(), Arc::new(5), 10);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.get("d").as_deref(), Some(&5));
        // The same instance again replaces itself.
        kept.insert("d".into(), Arc::new(6), 10);
        assert_eq!((kept.len(), kept.get("d").as_deref()), (1, Some(&6)));
        assert_eq!(KEPT_DOCUMENTS, 2);
    }

    #[test]
    fn a_waveform_modality_needs_a_waveform_class_once_looked_up() {
        let with = |modality: &str, classes: &[&str]| SeriesSummary {
            sop_classes: Some(classes.iter().map(|c| c.to_string()).collect()),
            ..series(modality)
        };
        let twelve_lead = "1.2.840.10008.5.1.4.1.1.9.1.1";
        let secondary_capture = "1.2.840.10008.5.1.4.1.1.7";
        let pdf = "1.2.840.10008.5.1.4.1.1.104.1";
        assert!(is_waveform_series(&with("ECG", &[twelve_lead])));
        // A tracing kept as a picture, or as a PDF: not a waveform cell.
        assert!(!is_waveform_series(&with("ECG", &[secondary_capture])));
        assert!(!is_waveform_series(&with("HD", &[pdf])));
        // A waveform beside its picture: the waveform cell.
        assert!(is_waveform_series(&with(
            "ECG",
            &[secondary_capture, twelve_lead]
        )));
        // Not looked up (the lookup failed): the modality, as before.
        assert!(is_waveform_series(&series("ECG")));
        // Which series are looked up.
        assert!(needs_class_lookup(&series("ECG")));
        assert!(!needs_class_lookup(&series("CT")));
        assert!(!needs_class_lookup(&with("ECG", &[twelve_lead])));
        // Classes from a QIDO-RS instance listing.
        let listing = vec![
            serde_json::json!({"00080016": {"vr": "UI", "Value": [twelve_lead]}}),
            serde_json::json!({"00080016": {"vr": "UI", "Value": [secondary_capture]}}),
            serde_json::json!({"00080016": {"vr": "UI", "Value": [twelve_lead]}}),
            serde_json::json!({}),
        ];
        let listing: Vec<_> = listing
            .into_iter()
            .map(|v| oxideviewer_core::json::DicomJson::from_value(v).unwrap())
            .collect();
        assert_eq!(classes_of(&listing), [twelve_lead, secondary_capture]);
    }

    const LEADS: [(&str, &str); 12] = [
        ("I", "2:1"),
        ("II", "2:2"),
        ("III", "2:61"),
        ("aVR", "2:62"),
        ("aVL", "2:63"),
        ("aVF", "2:64"),
        ("V1", "2:3"),
        ("V2", "2:4"),
        ("V3", "2:5"),
        ("V4", "2:6"),
        ("V5", "2:7"),
        ("V6", "2:8"),
    ];

    /// Twelve leads at 500 Hz for `seconds`, each 0 mV but a 1 mV step at 1 s.
    fn ecg(seconds: f64) -> MultiplexGroup {
        let samples = (seconds * 500.0) as usize;
        let values: Vec<f32> = (0..samples)
            .map(|i| if (500..550).contains(&i) { 1000.0 } else { 0.0 })
            .collect();
        let channels = LEADS
            .iter()
            .map(|(name, code)| Channel {
                label: Some((*name).into()),
                source: Some(Code::new(code, "MDC", name)),
                status: Vec::new(),
                units: Some(Code::new("uV", "UCUM", "microvolt")),
                sensitivity: Some(1.0),
                correction: 1.0,
                baseline: 0.0,
                offset_s: 0.0,
                filters: Filters::default(),
                values: values.clone(),
            })
            .collect();
        MultiplexGroup {
            label: None,
            originality: Some(Originality::Original),
            time_offset_ms: 0.0,
            trigger_time_offset_ms: None,
            trigger_sample_position: None,
            sampling_hz: 500.0,
            samples,
            interpretation: SampleInterpretation::Ss,
            median: false,
            channels,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn canvas_geometry_of_a_panel() {
        let group = ecg(25.0);
        let leads = LeadMap::of(&group);
        let at = |zoom| EcgScale {
            zoom,
            ..EcgScale::default()
        };
        let one = ecg_page(&group, &leads, EcgLayout::ThreeByFour, None, at(1.0), 0.0);
        // The fitted zoom fills the view's width, margins aside.
        let zoom = effective_zoom(WaveZoom::Fit, one.width_px(), 700.0);
        let page = ecg_page(&group, &leads, EcgLayout::ThreeByFour, None, at(zoom), 0.0);
        assert!(close(page.width_px(), 700.0 - 2.0 * FIT_MARGIN_PX));
        // A panel's millimetres in CSS pixels at that zoom: 10 mm/mV.
        let ii = page
            .panels
            .iter()
            .find(|p| p.column == 0 && p.row == 1)
            .unwrap();
        let px_per_mm = PX_PER_MM * zoom;
        assert!(close(page.px(ii.x_mm), ii.x_mm * px_per_mm));
        let rise = page.point_px(ii, 1.0, 0.0)[1] - page.point_px(ii, 1.0, 1.0)[1];
        assert!(close(rise, 10.0 * px_per_mm));
        // A fixed zoom is bounded; the steps go between the bounds.
        assert_eq!(effective_zoom(WaveZoom::Factor(20.0), 1000.0, 10.0), 4.0);
        assert_eq!(effective_zoom(WaveZoom::Fit, 0.0, 700.0), 1.0);
        assert_eq!(next_zoom(1.0, true), 1.25);
        assert_eq!(next_zoom(1.1, false), 1.0);
        assert_eq!(next_zoom(4.0, true), 4.0);
        assert_eq!(next_zoom(0.3, false), 0.25);
        // The canvas covers the view only, in device pixels, never too large.
        assert_eq!(canvas_size(700.0, 400.0, 2.0), (1400, 800, 2.0));
        let (w, _, scale) = canvas_size(9000.0, 100.0, 2.0);
        assert!(f64::from(w) <= MAX_CANVAS_SIDE && scale < 1.0);
        // Scrolling stays within the recording: 25 s, pages of 10 s.
        let mut state = WaveformViewState::default();
        assert!(state.key(
            WaveKey::of("ArrowRight", false).unwrap(),
            Some(&group),
            PAGE_S
        ));
        assert!(close(state.start_s, 1.0));
        state.key(
            WaveKey::of("ArrowRight", true).unwrap(),
            Some(&group),
            PAGE_S,
        );
        state.key(
            WaveKey::of("ArrowRight", true).unwrap(),
            Some(&group),
            PAGE_S,
        );
        assert!(close(state.start_s, 15.0));
        state.key(
            WaveKey::of("ArrowLeft", true).unwrap(),
            Some(&group),
            PAGE_S,
        );
        state.key(
            WaveKey::of("ArrowLeft", true).unwrap(),
            Some(&group),
            PAGE_S,
        );
        assert!(close(state.start_s, 0.0));
        // A recording no longer than the page does not scroll.
        let short = ecg(10.0);
        state.key(
            WaveKey::of("ArrowRight", false).unwrap(),
            Some(&short),
            PAGE_S,
        );
        assert!(close(state.start_s, 0.0));
        assert_eq!(WaveKey::of("a", false), None);
        // Space is an audio player's; the tracings do not take it.
        assert_eq!(WaveKey::of(" ", false), Some(WaveKey::PlayPause));
        assert!(!state.key(WaveKey::PlayPause, Some(&group), PAGE_S));
    }

    #[test]
    fn caliper_hit_and_drag() {
        let group = ecg(10.0);
        let leads = LeadMap::of(&group);
        let page = ecg_page(
            &group,
            &leads,
            EcgLayout::ThreeByFour,
            None,
            EcgScale::default(),
            0.0,
        );
        let ii = page
            .panels
            .iter()
            .position(|p| p.column == 0 && p.row == 1)
            .unwrap();
        let p = |t, mv| page.point_px(&page.panels[ii], t, mv);
        let mut state = WaveformViewState::default();
        // Without the caliper tool, a press scrolls.
        assert!(matches!(
            press(&page, &mut state, p(0.5, 0.0)),
            Drag::Scroll { .. }
        ));
        assert!(state.calipers.is_empty());
        // With it, a press starts a caliper, the drag gives its other end.
        state.caliper_tool = true;
        let drag = press(&page, &mut state, p(0.2, 0.0));
        assert_eq!(
            drag,
            Drag::End {
                caliper: 0,
                end: CaliperEnd::End,
                new: true
            }
        );
        drag_to(&page, &mut state, drag, p(1.0, 1.0), &group, PAGE_S);
        release(&mut state, drag);
        let c = state.calipers[0];
        assert!(close(c.interval_ms(), 800.0));
        assert!(close(c.rate_bpm().unwrap(), 75.0));
        assert!(close(c.amplitude_mv(), 1.0));
        assert_eq!(state.selected, Some(0));
        // A click without a drag leaves no caliper.
        let click = press(&page, &mut state, p(2.0, 0.0));
        release(&mut state, click);
        assert_eq!(state.calipers.len(), 1);
        // An end is caught within the tolerance, and moved by its handle.
        state.selected = None;
        let grab = press(&page, &mut state, {
            let [x, y] = p(1.0, 1.0);
            [x + HANDLE_PX / 2.0, y]
        });
        assert_eq!(
            grab,
            Drag::End {
                caliper: 0,
                end: CaliperEnd::End,
                new: false
            }
        );
        assert_eq!(state.selected, Some(0));
        drag_to(&page, &mut state, grab, p(1.4, 1.0), &group, PAGE_S);
        release(&mut state, grab);
        assert!(close(state.calipers[0].interval_ms(), 1200.0));
        // Delete removes the selected caliper; nothing left to remove after.
        assert!(state.key(WaveKey::Delete, Some(&group), PAGE_S));
        assert!(state.calipers.is_empty());
        assert!(!state.key(WaveKey::Delete, Some(&group), PAGE_S));
        // The same on stacked channels, the value in the channel's unit.
        let stacked = stacked_page(&group, 600.0, 50.0, 0.0, PAGE_S, &[]);
        let drag = press(&stacked, &mut state, [60.0, 25.0]);
        drag_to(&stacked, &mut state, drag, [120.0, 25.0], &group, PAGE_S);
        release(&mut state, drag);
        assert!(close(state.calipers[0].interval_ms(), 1000.0));
        // A scroll drag moves the page by the pointer's way over the speed.
        let long = ecg(30.0);
        let mut state = WaveformViewState::default();
        let page = ecg_page(
            &long,
            &LeadMap::of(&long),
            EcgLayout::ThreeByFour,
            None,
            EcgScale::default(),
            0.0,
        );
        let drag = press(&page, &mut state, [500.0, 50.0]);
        drag_to(
            &page,
            &mut state,
            drag,
            [500.0 - 2.0 * page.scale.px_per_s(), 50.0],
            &long,
            PAGE_S,
        );
        assert!(close(state.start_s, 2.0));
    }

    #[test]
    fn another_instance_resets_what_was_its() {
        let mut state = WaveformViewState {
            speed_mm_s: 50.0,
            layout: EcgLayout::Single(3),
            start_s: 4.0,
            group: Some(1),
            ..WaveformViewState::default()
        };
        state.for_instance("1.2.3");
        assert_eq!(state.sop.as_deref(), Some("1.2.3"));
        assert_eq!(
            (state.speed_mm_s, state.layout, state.start_s, state.group),
            (50.0, EcgLayout::ThreeByFour, 0.0, None)
        );
        state.start_s = 2.0;
        state.for_instance("1.2.3");
        assert_eq!(state.start_s, 2.0);
        state.select_group(Some(1));
        assert_eq!((state.group, state.start_s), (Some(1), 0.0));
    }

    #[test]
    fn numbers_and_file_names() {
        assert_eq!(format_number(800.0, 0), "800");
        assert_eq!(format_number(1.25, 2), "1.25");
        assert_eq!(format_number(1.2, 2), "1.2");
        assert_eq!(format_number(-0.001, 2), "0");
        assert_eq!(format_number(f64::NAN, 2), "–");
        // Shown in the interface: as its language writes it.
        use crate::i18n::Lang;
        assert_eq!(number_in(1.25, 2, Lang::Fr), "1,25");
        assert_eq!(number_in(1.25, 2, Lang::De), "1,25");
        assert_eq!(number_in(1.25, 2, Lang::En), "1.25");
        assert_eq!(number_in(800.0, 0, Lang::Fr), "800");
        assert_eq!(crate::i18n::decimal_in("0:01.5", Lang::Fr), "0:01,5");
        assert_eq!(crate::i18n::decimal_in("0:01.5", Lang::En), "0:01.5");
        assert_eq!(
            csv_name("ECG 12 dérivations", "ECG"),
            "ECG_12_dérivations.csv"
        );
        assert_eq!(csv_name("", "HD"), "HD.csv");
        assert_eq!(wav_name("Audio stéréo", "AU"), "Audio_stéréo.wav");
        assert_eq!(wav_name("", "AU"), "AU.wav");
    }
}
