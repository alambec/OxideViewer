//! `/viewer?StudyInstanceUIDs=…` — image viewer (OHIF-compatible URL).

use leptos::prelude::*;
use leptos_router::hooks::use_query_map;
use oxideviewer_core::study::{SeriesSummary, StudySummary};
use oxideviewer_dicomweb::DicomWebClient;
use wasm_bindgen::JsCast;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use send_wrapper::SendWrapper;
use web_sys::DragEvent;

use crate::annotations::{Annotation, AnnotationStore};
use crate::components::activity_indicator::ActivityIndicator;
use crate::components::icons::{chevron_icon, panel_toggle_icon};
use crate::components::key_images_section::KeyImagesSection;
use crate::components::layout::{LAYOUT_PRESETS, Layout, MAX_CELLS};
use crate::components::measurements_panel::MeasurementsPanel;
use crate::components::pet_activity_panel::PetActivityPanel;
use crate::components::priors_panel::{PriorsPanel, PriorsSearch, search_priors};
use crate::components::rtstruct_panel::RtStructPanel;
use crate::components::seg_derive_dialog::SegDeriveDialog;
use crate::components::seg_loading::SegLoadingBars;
use crate::components::segmentation_panel::{
    SegmentationLegend, SegmentationPanel, ShowSlice, ShowTarget, shown_segmentations,
};
use crate::components::series_panel::SeriesPanel;
use crate::components::side_panel::{
    PanelResizer, PanelSide, PanelWidth, store_collapsed, stored_collapsed, stored_width,
    width_style,
};
use crate::components::slide_viewport::SlideViewport;
use crate::components::sr_viewport::{SrViewState, SrViewport};
use crate::components::tag_browser::TagBrowser;
use crate::components::toolbar::Toolbar;
use crate::components::video_viewport::VideoKeys;
use crate::components::viewport::{
    Crosshair, ReferenceSource, Tool, ViewState, Viewport, WindowSync, window_sync,
};
use crate::components::volume_viewport::VolumeViewport;
use crate::components::vrt_marks::mark_rois;
use crate::components::vrt_panel::VrtPanel;
use crate::data::{DownloadPriority, SeriesStore, SlideData};
use crate::download;
use crate::key_images::{self, KeyImage, KeyImageStore, Refusal as KeyRefusal, Shown};
use crate::keymap::{KeyAction, KeyContext};
use crate::lung_rads::ReportedExtra;
use crate::segmentation::{
    LungRadsChoices, SegSnapshot, SegToolSettings, SegmentationState, has_varying_fractions,
};
use crate::study_exports::{
    StudyBatch, StudyOutcome, add_to_batch, order_batches, outcome_message, saved_of,
};
use crate::zones::ZoneLayerState;
use oxideviewer_core::ann::{ANN_SOP_CLASS, AnnOptions, EncodedAnn, decode_ann, encode_ann};
use oxideviewer_core::annotation::{AnnotationKind, measure};
use oxideviewer_core::comparison::{
    PatientKey, SeriesFacts, SlicePlace, SyncLink, annotation_study, group_by_study, linked_slice,
    match_series,
};
use oxideviewer_core::fusion::{BaseCandidate, choose_base};
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::kos::{KosDocument, KosOptions, decode_kos};
use oxideviewer_core::questionnaire::{
    CHARACTERISTICS_SERIES_DESCRIPTION, ZoneRef, zone_answers_from_report,
    zone_questionnaire_report,
};
use oxideviewer_core::reference::nearest_parallel_slice;
use oxideviewer_core::seg::metrics::SegmentMetrics;
use oxideviewer_core::seg::{
    DecodedSeg, EncodedSeg, FractionalType, SegExportOptions, SegmentationType, SourceMatch,
    dicom_segment_number, encode_seg,
};
use oxideviewer_core::slide_measure;
use oxideviewer_core::sr::CompositeRef;
use oxideviewer_core::sr::tid1500::{
    RecordPoints, RegionRef, annotations_from_report, measurement_report,
};
use oxideviewer_core::sr::{EncodedSr, SrOptions, Verifier, decode_sr, encode_sr};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::volume::{MprPlane, Volume};
use oxideviewer_core::vrt::Modality3d;
use oxideviewer_core::vrt::mask::native_grid;

use crate::app::{CurrentUser, WriteAccess};
use crate::components::doc_viewport::DocViewport;
use crate::components::dose_menu::{DoseAction, DoseControls, DosePanel, DosePanelEmpty};
use crate::components::draft_banner::{DraftBanner, DraftNotice, rejected_text};
use crate::components::dvh_dialog::DvhDialog;
use crate::components::pet_menu::{PetAction, PetControls, PetPanel, PetPanelEmpty};
use crate::components::plan_panel::{PlanDose, PlanPanel};
use crate::components::sr_viewport::LinkStateOf;
use crate::components::status_message::StatusMessage;
use crate::components::study_notices::StudyNotices;
use crate::components::workflow_chooser::{FollowedWorkflow, WorkflowChooser};
use crate::components::zone_panel::ZonePanel;
use crate::config::ReportSettings;
use crate::documents::{DocDocuments, DocViewState, is_doc_series};
use crate::dose::{
    DoseDisplay, DoseMode, DoseOpening, DoseOverlay, DosePlans, DoseVolumes, automatic_unit,
    build_dose, dose_infos, dose_key, doses_for, fit_to_type, fit_unit, instance_is_error,
    instance_label, is_dose_series, keeps_dose, open_dose, resolved_reference, toggle_style,
    unreadable_dose,
};
use crate::drafts::{
    self, BannerState, DRAFT_DEBOUNCE_MS, DRAFT_STEP_MS, DraftPayload, DraftSummary, LayerDraft,
    RejectReason, Restore, SliceCache, Unanswered, geometry_of, record_key, restore_layer,
};
use crate::dvh::{DvhReference, DvhReport, DvhRow, DvhSource, DvhView, computable, file_rows};
use crate::fusion::{
    DEFAULT_OPACITY, PetDisplay, PetMode, PetOpening, PetVolumes, is_pet_series, keeps_pet,
    open_pet, pet_priorities, pets_for,
};
use crate::i18n::{measure_words, tr, trf};
use crate::idb;
use crate::measure_values::{
    CellOverlay, DoseReading, FunctionalStats, MeasureValues, Measured, NativeQuantity,
    OverlayValue, PetReading, overlay_reading,
};
use crate::media_host::{VideoCell, WaveformCell, WaveformCells};
use crate::overlay_volumes::{NO_REDUCTION, OverlayKey};
use crate::plans::{LoadedPlan, PlanScene3d, Plans, is_rtplan_series};
use crate::presentations::{PresentationStates, is_pr_series, referenced_slices};
use crate::reports;
use crate::rtstruct::{
    INSTANCE_FIELDS, RefCandidate, StructureSet, StructureSets, geometry_reference,
    is_rtstruct_series, order_instances, reference_series,
};
use crate::seg_source::{SegInstance, SegLoads, SegProgress, SegStep};
use crate::sr_documents::SrDocuments;
use crate::sr_links::{
    Highlight, LinkClick, LinkState, Lookup, ReportFollow, StudySeries, image_outline, link_state,
    panel_cell_of, report_cell, report_follow, slice_of, slide_centre, target_cell, world_slice,
};
use crate::studies::{LookedUp, OpenStudies, StudyNotice, admit, requested};
use crate::trace::{KeyEffect, Trace, apply_key, trace_key};
use crate::video::{video_base, video_key, video_uid};
use crate::vrt::{
    BevKey, Carried, MprAnd3d, OverlayNote, VrtKey, VrtOpen, VrtState, VrtVolumes,
    bev_after_selection, bev_key, can_open_vrt, cell_source, choose_3d_base, dose_vrt_base_3d,
    dose_vrt_display, f_key_shows, is_3d_base_modality, keeps_3d_for, mpr_and_3d, pet_vrt_base_3d,
    pet_vrt_display, reset_dose_3d, vrt_base, vrt_base_series, vrt_dose_kept, vrt_key,
    vrt_only_message, vrt_overlays_brought, vrt_overlays_kept, vrt_uid,
};
use crate::vrt_surfaces::{
    SurfaceKey, SurfaceRequest, SurfaceStore, layer_iso, segment_candidates, structure_candidates,
};
use crate::waveforms::is_waveform_series;
use crate::workflows::{self, Workflow};
use dicom_dictionary_std::uids;
use oxideviewer_core::questionnaire::{
    Answers, Questionnaire, SegmentRef, SegmentReport, answers_from_report, no_segment_report,
    no_segment_reported, questionnaire_report, segment_groups,
};
use oxideviewer_core::rtstruct::{StructureGeometry, decode_rtstruct};
use oxideviewer_core::sr::view::{LinkTarget, outline_world};
use oxideviewer_core::sr::{Evidence, ImageRef, SrDocument};
use std::sync::Arc;
use wasm_bindgen::closure::Closure;

/// Tab of the right panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Workflow,
    Segmentation,
    RtStruct,
    Plan,
    Dose,
    Pet,
    Vrt,
    Measurements,
}

impl PanelTab {
    /// The tabs, in their order in the panel.
    const ALL: [PanelTab; 8] = [
        PanelTab::Workflow,
        PanelTab::Segmentation,
        PanelTab::RtStruct,
        PanelTab::Plan,
        PanelTab::Dose,
        PanelTab::Pet,
        PanelTab::Vrt,
        PanelTab::Measurements,
    ];
}

/// `localStorage` key remembering that the right panel is collapsed.
const PANEL_COLLAPSED_KEY: &str = "oxideviewer.rightPanelCollapsed";

/// `localStorage` key of the right panel's width, in CSS pixels.
const PANEL_WIDTH_KEY: &str = "oxideviewer.rightPanelWidth";

/// Width limits of the right panel.
const PANEL_WIDTH: PanelWidth = PanelWidth {
    default: 280.0,
    min: 220.0,
    max: 720.0,
};

/// Modalities whose series carry no displayable pixel data.
const NON_IMAGE_MODALITIES: [&str; 8] =
    ["SR", "SEG", "ANN", "PR", "KO", "RTSTRUCT", "RTPLAN", "DOC"];

/// Whether `uid` is a syntactically valid DICOM UID (digits and dots, at
/// most 64 characters). A value from the address bar that is not one is
/// ignored, so it cannot be spliced into a DICOMweb request path (a `/`,
/// `?` or `..` would otherwise steer the request elsewhere).
fn is_dicom_uid(uid: &str) -> bool {
    !uid.is_empty() && uid.len() <= 64 && uid.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// Study UIDs from the comma-separated `StudyInstanceUIDs` query parameter,
/// keeping only syntactically valid UIDs.
fn study_uids(param: Option<String>) -> Vec<String> {
    param
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|uid| is_dicom_uid(uid))
        .map(str::to_owned)
        .collect()
}

/// Whether a series can be shown in an image viewport, judged by modality
/// (waveforms, `WAVEFORM_MODALITIES`, are not images either, unless their
/// instances are pictures: `is_waveform_series`, `is_doc_series`).
pub fn is_image_series(series: &SeriesSummary) -> bool {
    !NON_IMAGE_MODALITIES.contains(&series.modality.as_str())
        && !is_waveform_series(series)
        && !is_doc_series(series)
}

/// Whether a series opens in a cell of its own kind, never a `SeriesStore`:
/// a report (SR), an encapsulated document (DOC) or waveforms.
pub fn is_document_series(series: &SeriesSummary) -> bool {
    is_sr_series(series) || is_doc_series(series) || is_waveform_series(series)
}

/// Series a SEG of study `study_uid` that does not name its own may have
/// been drawn on: that study's image series, slides aside (never another
/// open study's, even of the same frame of reference).
fn seg_source_candidates(list: &[SeriesSummary], study_uid: &str) -> Vec<String> {
    list.iter()
        .filter(|s| is_image_series(s) && s.modality.trim() != "SM" && s.study_uid == study_uid)
        .map(|s| s.series_uid.clone())
        .collect()
}

/// Whether a cell showing `uid` shows no slices: a report, a document or
/// waveforms (`is_document`), or the videos of a series (`video:<series>`).
/// Links and jumps to an image never use such a cell.
pub(crate) fn shows_no_slices(uid: &str, is_document: impl Fn(&str) -> bool) -> bool {
    is_document(uid) || video_base(uid).is_some()
}

/// Whether a series is a structured report, shown in its own kind of cell.
pub fn is_sr_series(series: &SeriesSummary) -> bool {
    series.modality.trim() == "SR"
}

#[component]
pub fn ViewerPage() -> impl IntoView {
    let query = use_query_map();
    let debug = move || query.read().get("debug").is_some_and(|v| v == "1");
    // Every study of the address (BF-06), the first being the current one.
    let uids = Memo::new(move |_| study_uids(query.read().get("StudyInstanceUIDs")));
    view! {
        <section class="viewer-page">
            {move || {
                let uids = uids.get();
                if uids.is_empty() {
                    view! { <p class="list-state">{tr("Aucune étude demandée.")}</p> }.into_any()
                } else {
                    view! { <StudyViewer study_uids=uids debug=debug() /> }.into_any()
                }
            }}
        </section>
    }
}

/// The series of study `uid`, each in that study, their classes looked up
/// (`waveforms::look_up_classes`).
async fn series_of_study(client: &DicomWebClient, uid: &str) -> Result<Vec<SeriesSummary>, String> {
    let series = client.search_series(uid).await.map_err(|e| e.to_string())?;
    // Each series in the study that listed it, before its classes are
    // looked up there.
    let mut series = crate::studies::listed_in(uid, series);
    crate::waveforms::look_up_classes(client, &mut series).await;
    Ok(series)
}

/// The study and patient attributes of the first instance of study `uid`
/// (WADO metadata of the first instance of its smallest series): what
/// checks its patient (BF-06), the issuer included.
async fn study_header(
    client: &DicomWebClient,
    uid: &str,
    series: &[SeriesSummary],
) -> Option<StudySummary> {
    let smallest = series
        .iter()
        .min_by_key(|s| s.num_instances.unwrap_or(u32::MAX))?;
    let first = client
        .first_instance(uid, &smallest.series_uid)
        .await
        .ok()??;
    let json = client
        .instance_metadata_json(uid, &smallest.series_uid, &first.sop_uid)
        .await
        .ok()?;
    StudySummary::from_json(&json)
        .ok()
        .filter(|summary| summary.study_uid == uid)
}

/// The QIDO row of study `uid` (`/studies?StudyInstanceUID=`), the one
/// naming it: a server that ignores the filter lists other studies.
async fn study_row(client: &DicomWebClient, uid: &str) -> Result<Option<StudySummary>, String> {
    let query = oxideviewer_dicomweb::StudyQuery {
        study_uid: Some(uid.to_owned()),
        ..Default::default()
    };
    let rows = client
        .search_studies(&query)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.into_iter().find(|s| s.study_uid == uid))
}

/// What the lookup of study `uid` finds: its series and, when it is to be
/// compared with others (`compared`), its QIDO row and first instance.
pub(crate) async fn look_up_study(client: DicomWebClient, uid: String, compared: bool) -> LookedUp {
    let row = async {
        if !compared {
            return None;
        }
        study_row(&client, &uid).await.ok().flatten()
    };
    let series = series_of_study(&client, &uid);
    let (row, series) = futures::join!(row, series);
    let header = match (&series, compared) {
        (Ok(list), true) => study_header(&client, &uid, list).await,
        _ => None,
    };
    LookedUp {
        uid,
        row,
        header,
        series,
    }
}

/// The patient of open study `uid` (its `series` known): its QIDO row and
/// its first instance, as [`look_up_study`] reads them to compare studies;
/// the error when the row cannot be searched (the priors panel then offers
/// to try again). Its `series` are not listed again (left empty).
async fn look_up_identity(
    client: &DicomWebClient,
    uid: String,
    series: &[SeriesSummary],
) -> Result<LookedUp, String> {
    let (row, header) = futures::join!(study_row(client, &uid), study_header(client, &uid, series));
    Ok(LookedUp {
        uid,
        row: row?,
        header,
        series: Ok(Vec::new()),
    })
}

/// Opens the studies of the address (BF-06): the first alone as before, or
/// with the others of its patient, all looked up together; a study of
/// another patient, without Patient ID, unread or missing is not opened,
/// and a banner says so.
#[component]
fn StudyViewer(study_uids: Vec<String>, debug: bool) -> impl IntoView {
    // `?debug=1`: frame decoding timed in the workers (`data-decode-ms`).
    crate::decode_worker::time_decoding(debug);
    let client = expect_context::<DicomWebClient>();
    let admission = {
        let client = client.clone();
        LocalResource::new(move || {
            let client = client.clone();
            let (kept, ignored) = requested(study_uids.clone());
            async move {
                let compared = kept.len() > 1;
                let looked = futures::future::join_all(
                    kept.into_iter()
                        .map(|uid| look_up_study(client.clone(), uid, compared)),
                )
                .await;
                let mut looked = looked.into_iter();
                let current = looked
                    .next()
                    .ok_or_else(|| tr("Aucune étude demandée.").to_owned())?;
                // The current study must be there; the others are judged.
                if let Err(e) = &current.series {
                    return Err(e.clone());
                }
                // Looked up to compare: kept for the priors panel's admissions.
                let lookup = compared.then(|| LookedUp {
                    series: Ok(Vec::new()),
                    ..current.clone()
                });
                Ok::<_, String>((admit(current, looked.collect(), ignored), lookup))
            }
        })
    };
    move || {
        match admission.get() {
        None => view! { <p class="list-state">{tr("Chargement de l'étude…")}</p> }.into_any(),
        Some(Err(e)) => view! {
            <p class="list-state error" data-testid="viewer-error">{tr("Étude indisponible : ")} {e}</p>
        }
        .into_any(),
        // A study of reports, documents or waveforms only opens too (an ECG alone).
        Some(Ok((admission, _)))
            if !admission
                .studies
                .iter()
                .flat_map(|s| s.series.iter())
                .any(|s| is_image_series(s) || is_document_series(s)) =>
        {
            view! { <p class="list-state" data-testid="viewer-empty">{tr("Aucune série affichable.")}</p> }
                .into_any()
        }
        Some(Ok((admission, lookup))) => {
            let studies = OpenStudies::new(admission.studies);
            view! {
                <ViewerWorkspace studies=studies notices=admission.notices current_lookup=lookup debug=debug />
            }
            .into_any()
        }
    }
    }
}

/// Today as a DICOM date (`YYYYMMDD`), local time; a fixed day in native
/// tests (no browser clock).
#[cfg(not(target_arch = "wasm32"))]
fn dicom_date() -> String {
    "20261126".to_owned()
}

/// Today as a DICOM date (`YYYYMMDD`), local time.
#[cfg(target_arch = "wasm32")]
fn dicom_date() -> String {
    let now = js_sys::Date::new_0();
    format!(
        "{:04}{:02}{:02}",
        now.get_full_year(),
        now.get_month() + 1,
        now.get_date()
    )
}

/// « Réinitialiser » of the toolbar and `R` on a 2D cell: the active cell reset by
/// `viewport::reset_cell` (an MPR plane's orientation, the PET's and dose's windows with it);
/// a 3D cell only gets its `ViewState` back, its `R` being the 3D's (`key_action`).
fn reset_callback(
    states: [RwSignal<ViewState>; MAX_CELLS],
    active: RwSignal<usize>,
    active_is_vrt: Memo<bool>,
    active_store: Signal<Option<SeriesStore>>,
    orientations: crate::mpr_orientations::MprOrientations,
    pet: [RwSignal<Option<PetDisplay>>; MAX_CELLS],
    dose: [RwSignal<Option<DoseDisplay>>; MAX_CELLS],
) -> Callback<()> {
    Callback::new(move |()| {
        let cell = active.get_untracked().min(MAX_CELLS - 1);
        if active_is_vrt.get_untracked() {
            states[cell].update(ViewState::reset);
            return;
        }
        let base = active_store
            .get_untracked()
            .as_ref()
            .and_then(crate::components::viewport::mpr_base_of);
        crate::components::viewport::reset_cell(
            states[cell],
            base.as_deref(),
            Some(orientations),
            pet[cell],
            dose[cell],
        );
    })
}

/// Now as a DICOM time (`HHMMSS`), local time; a fixed time in native
/// tests (no browser clock).
#[cfg(not(target_arch = "wasm32"))]
fn dicom_time() -> String {
    "120000".to_owned()
}

/// Now as a DICOM time (`HHMMSS`), local time.
#[cfg(target_arch = "wasm32")]
fn dicom_time() -> String {
    let now = js_sys::Date::new_0();
    format!(
        "{:02}{:02}{:02}",
        now.get_hours(),
        now.get_minutes(),
        now.get_seconds()
    )
}

/// Resolves after `ms` milliseconds (browser timer).
pub(crate) async fn sleep(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// Resolves in a new task of the main thread, at once (a `MessageChannel` message: unlike a
/// chain of `setTimeout(0)`, never clamped to 4 ms after five steps), letting the browser
/// handle input and draw in between: the steps of work split for the main thread (BF-04).
pub(crate) async fn yield_now() {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let Ok(channel) = web_sys::MessageChannel::new() else {
            let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 0);
            return;
        };
        // The receiving port keeps its handler (and the channel) alive until the message.
        channel.port1().set_onmessage(Some(&resolve));
        if channel
            .port2()
            .post_message(&wasm_bindgen::JsValue::NULL)
            .is_err()
        {
            let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 0);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// A segmentation and its characterizations ready to be stored.
struct GeneratedSeg {
    seg: SegmentationState,
    /// What the segmentation and its answers were when generated.
    snapshot: SegSnapshot,
    answers: BTreeMap<u8, Answers>,
    /// The reader's Lung-RADS categories when generated.
    lung_rads: LungRadsChoices,
    /// Each characterised segment's category and measurements in the SR.
    written: BTreeMap<u8, ReportedExtra>,
    /// `None`: the SEG already stored is unchanged and referred to.
    new_seg: Option<EncodedSeg>,
    /// The characterizations SR and the number of segments it holds;
    /// `None` without questionnaire or answers.
    report: Option<(Vec<u8>, usize)>,
    /// Segments without answers, absent from the SR.
    missing: usize,
    /// The SR is verified and complete (« Terminer »), else a draft.
    verified: bool,
    /// The SR says that the series holds no segment, without SEG.
    no_segment: bool,
}

/// Generates the SEG of `seg` (unless the one stored is unchanged) and,
/// when `workflow` has a questionnaire, the SR of its characterized
/// segments, verified and complete by `verifier`, else partial and
/// unverified. Each segment's group holds its `metrics` and, when the
/// workflow declares Lung-RADS, its retained category
/// (`lung_rads::report_extra`).
#[allow(clippy::too_many_arguments)]
fn generate_seg_report(
    seg: &SegmentationState,
    stack: &ImageStack,
    workflow: Option<&Workflow>,
    metrics: &BTreeMap<u8, SegmentMetrics>,
    verifier: Option<Verifier>,
    author: &CurrentUser,
    institution: Option<String>,
) -> Result<GeneratedSeg, String> {
    let questionnaire = workflow.and_then(|w| w.questionnaire.as_deref());
    let lung_rads = workflow.and_then(|w| w.lung_rads.as_deref());
    if let Some(questionnaire) = questionnaire
        && seg.no_segment().get_untracked()
        && seg.voxels().get_untracked() == 0
    {
        return no_segment_report_of(seg, stack, questionnaire, verifier, author, institution);
    }
    // A layer derived from a SEG (BF-30) says where it comes from; one made
    // editable in place does not (decision 6).
    let derived = seg.derivation().filter(|d| !d.in_place);
    let options = SegExportOptions {
        content_date: dicom_date(),
        content_time: dicom_time(),
        series_description: seg.name().get_untracked(),
        creator: author.creator(),
        institution: institution.clone(),
        content_description: derived
            .as_ref()
            .map(|d| crate::seg_derive::content_description(&d.source_description)),
        source_seg: derived.map(|d| d.derivation.source),
        ..SegExportOptions::default()
    };
    let snapshot = seg.snapshot();
    let segments = seg.segments().get_untracked();
    // Each segment's algorithm type and name as the derivation says, if any.
    let exported = seg.export_segments();
    let answers = seg.answers().get_untracked();
    let choices = seg.lung_rads().get_untracked();
    let (seg_series_uid, seg_sop_uid, new_seg) = match seg.stored_unchanged() {
        Some((series_uid, sop_uid)) => (series_uid, sop_uid, None),
        None => {
            let encoded = seg
                .with_labelmap(|map| encode_seg(map, &exported, stack, &options))
                .map_err(|e| trf("Export impossible : {e}", &[("e", e.to_string())]))?;
            (
                encoded.series_uid.clone(),
                encoded.sop_uid.clone(),
                Some(encoded),
            )
        }
    };
    let source_series = stack.meta(0).series_uid.clone();
    let modality = stack
        .meta(0)
        .raw
        .str(dicom_dictionary_std::tags::MODALITY)
        .unwrap_or_default();
    let unit = crate::reports::value_unit(stack.meta(0));
    let mut written = BTreeMap::new();
    let characterized: Vec<SegmentReport> = segments
        .iter()
        .filter_map(|s| {
            let a = answers.get(&s.number)?;
            let number = dicom_segment_number(&segments, s.number)?;
            let segment = SegmentRef {
                seg: ImageRef {
                    sop_class_uid: uids::SEGMENTATION_STORAGE.to_owned(),
                    sop_instance_uid: seg_sop_uid.clone(),
                    frames: Vec::new(),
                    segment: Some(number),
                    presentation: None,
                },
                label: s.label.clone(),
                source_series_uid: source_series.clone(),
            };
            let extra = crate::lung_rads::report_extra(
                metrics.get(&s.number),
                &modality,
                unit,
                lung_rads.map(|c| (c, a, choices.get(&s.number).copied())),
            );
            written.insert(s.number, ReportedExtra::from_items(&extra));
            Some(SegmentReport {
                segment,
                answers: a.clone(),
                extra,
            })
        })
        .collect();
    let verified = verifier.is_some();
    let report = match questionnaire {
        Some(questionnaire) if !characterized.is_empty() => {
            let root =
                questionnaire_report(questionnaire, author.creator().as_deref(), &characterized);
            // The SEG is of the segmented series' study (`encode_seg` copies it
            // from the stack), wherever that study stands in the workspace.
            let evidence = [Evidence {
                study_uid: stack.meta(0).study_uid.clone(),
                series_uid: seg_series_uid,
                sop_class_uid: uids::SEGMENTATION_STORAGE.to_owned(),
                sop_instance_uid: seg_sop_uid,
            }];
            let sr_options = SrOptions {
                series_description: CHARACTERISTICS_SERIES_DESCRIPTION.to_owned(),
                series_number: 401,
                content_date: options.content_date.clone(),
                content_time: options.content_time.clone(),
                institution,
                completed: verified,
                verifier,
                ..SrOptions::default()
            };
            let report = encode_sr(&root, stack.meta(0), &evidence, &sr_options)
                .map_err(|e| trf("Rapport impossible : {e}", &[("e", e.to_string())]))?;
            Some((report.part10, characterized.len()))
        }
        _ => None,
    };
    let missing = if report.is_some() {
        segments.len() - characterized.len()
    } else {
        0
    };
    Ok(GeneratedSeg {
        seg: seg.clone(),
        snapshot,
        answers,
        lung_rads: choices,
        written,
        new_seg,
        report,
        missing,
        verified,
        no_segment: false,
    })
}

/// What a report written now would hold for the characterised segments of
/// `seg`, a layer of `stack`'s series measured `metrics`, following
/// `workflow`; `None` without questionnaire, or while values are pending.
fn extras_now_of(
    seg: &SegmentationState,
    stack: &ImageStack,
    workflow: Option<&Workflow>,
    metrics: &BTreeMap<u8, SegmentMetrics>,
) -> Option<BTreeMap<u8, ReportedExtra>> {
    let workflow = workflow.filter(|w| w.questionnaire.is_some())?;
    let modality = stack
        .meta(0)
        .raw
        .str(dicom_dictionary_std::tags::MODALITY)
        .unwrap_or_default();
    crate::lung_rads::extras_now(
        &seg.answers().get_untracked(),
        &seg.lung_rads().get_untracked(),
        metrics,
        crate::segment_metrics::has_values(stack),
        &modality,
        crate::reports::value_unit(stack.meta(0)),
        workflow.lung_rads.as_deref(),
    )
}

/// Measurements of `seg` (a layer of `store`'s series) for a report
/// following `workflow`: with a questionnaire, once the values of its
/// characterised segments' slices are decoded, `status` telling meanwhile
/// how many are awaited; an error rather than a report holding no density,
/// no solid component or (for want of it) no Lung-RADS category.
/// `Err(None)` when the viewer was left meanwhile: the caller must stop at
/// once, without reading or writing any signal of the workspace.
async fn values_for_report(
    seg: &SegmentationState,
    store: &SeriesStore,
    workflow: Option<&Workflow>,
    status: RwSignal<Option<Result<String, String>>>,
) -> Result<BTreeMap<u8, SegmentMetrics>, Option<String>> {
    let labels: std::collections::BTreeSet<u8> =
        if workflow.is_some_and(|w| w.questionnaire.is_some()) {
            seg.answers()
                .with_untracked(|a| a.keys().copied().collect())
        } else {
            Default::default()
        };
    crate::segment_metrics::report_metrics(seg, store, &labels, |n| {
        status
            .try_set(Some(Ok(trf(
                "Valeurs en attente : {n} coupe(s) à décoder avant d'écrire le rapport…",
                &[("n", n.to_string())],
            ))))
            .is_none()
    })
    .await
    .map_err(|wait| match wait {
        crate::segment_metrics::ReportWait::Missing(n) => Some(trf(
            "Valeurs en attente : {n} coupe(s) des segments caractérisés non décodée(s), rapport non écrit ; réessayer une fois les images chargées.",
            &[("n", n.to_string())],
        )),
        crate::segment_metrics::ReportWait::Left => None,
    })
}

/// The SR saying that the series of `stack` was read and holds no segment
/// (the reader confirmed it on the empty segmentation `seg`), its evidence
/// the images of the series; no SEG.
fn no_segment_report_of(
    seg: &SegmentationState,
    stack: &ImageStack,
    questionnaire: &Questionnaire,
    verifier: Option<Verifier>,
    author: &CurrentUser,
    institution: Option<String>,
) -> Result<GeneratedSeg, String> {
    let root = no_segment_report(
        questionnaire,
        author.creator().as_deref(),
        &stack.meta(0).series_uid,
    );
    // A multi-frame instance holds several images of the stack.
    let mut evidence: Vec<Evidence> = stack
        .instances
        .iter()
        .map(|m| Evidence {
            study_uid: m.study_uid.clone(),
            series_uid: m.series_uid.clone(),
            sop_class_uid: m.sop_class_uid.clone(),
            sop_instance_uid: m.sop_instance_uid.clone(),
        })
        .collect();
    evidence.sort();
    evidence.dedup();
    let verified = verifier.is_some();
    let sr_options = SrOptions {
        series_description: CHARACTERISTICS_SERIES_DESCRIPTION.to_owned(),
        series_number: 401,
        content_date: dicom_date(),
        content_time: dicom_time(),
        institution,
        completed: verified,
        verifier,
        ..SrOptions::default()
    };
    let report = encode_sr(&root, stack.meta(0), &evidence, &sr_options)
        .map_err(|e| trf("Rapport impossible : {e}", &[("e", e.to_string())]))?;
    Ok(GeneratedSeg {
        seg: seg.clone(),
        snapshot: seg.snapshot(),
        answers: seg.answers().get_untracked(),
        lung_rads: seg.lung_rads().get_untracked(),
        written: BTreeMap::new(),
        new_seg: None,
        report: Some((report.part10, 0)),
        missing: 0,
        verified,
        no_segment: true,
    })
}

/// Note on the segments left out of the SR, empty when there are none.
fn missing_note(missing: usize) -> String {
    if missing == 0 {
        return String::new();
    }
    trf(
        " {n} segment(s) non caractérisé(s) : absent(s) du SR.",
        &[("n", missing.to_string())],
    )
}

/// Downloads instance `sop_uid` (by default the first) of the SEG series
/// `seg_series_uid` and adds it, as a segmentation named `name`, over the
/// series it references, obtained through `open_source` (which shows it).
/// `read_only`: it is only shown, the edited segmentation stays edited;
/// otherwise it becomes the edited one, replacing an empty one rather than
/// being kept over it. Returns the message for the user, the series' store
/// and the layer.
#[allow(clippy::too_many_arguments)]
async fn load_segmentation(
    client: &DicomWebClient,
    study_uid: &str,
    seg_series_uid: &str,
    sop_uid: Option<&str>,
    name: &str,
    read_only: bool,
    candidates: Vec<String>,
    open_source: impl Fn(&str) -> Option<SeriesStore>,
    loads: SegLoads,
) -> Result<(String, SeriesStore, SegmentationState), String> {
    loads.set(seg_series_uid, SegProgress::step(SegStep::Download));
    let result = load_segmentation_steps(
        client,
        study_uid,
        seg_series_uid,
        sop_uid,
        name,
        read_only,
        candidates,
        open_source,
        loads,
    )
    .await;
    loads.clear(seg_series_uid);
    result
}

/// [`load_segmentation`], each step reported to `loads`.
#[allow(clippy::too_many_arguments)]
async fn load_segmentation_steps(
    client: &DicomWebClient,
    study_uid: &str,
    seg_series_uid: &str,
    sop_uid: Option<&str>,
    name: &str,
    read_only: bool,
    candidates: Vec<String>,
    open_source: impl Fn(&str) -> Option<SeriesStore>,
    loads: SegLoads,
) -> Result<(String, SeriesStore, SegmentationState), String> {
    let sop_uid = match sop_uid {
        Some(uid) => uid.to_owned(),
        None => client
            .series_metadata(study_uid, seg_series_uid)
            .await
            .map_err(|e| e.to_string())?
            .first()
            .ok_or("série SEG vide")?
            .sop_instance_uid
            .clone(),
    };
    let instance = SegInstance {
        client,
        study_uid,
        series_uid: seg_series_uid,
        sop_uid: &sop_uid,
    };
    let data = instance.fetch().await?;
    let reference = data.reference().ok_or("SEG illisible")?;
    // A SEG that does not name its series: found among the study's.
    let mut stacks = Vec::new();
    if reference.series_uid.is_none() {
        for uid in &candidates {
            if let Ok(stack) = crate::data::series_stack(client, study_uid, uid).await {
                stacks.push((uid.as_str(), stack));
            }
        }
    }
    let listed: Vec<(&str, &ImageStack)> = stacks.iter().map(|(u, s)| (*u, s.as_ref())).collect();
    let (source, found) = reference
        .source_series(&listed)
        .ok_or("la SEG ne référence aucune série, et aucune série de l'étude ne lui correspond")?;
    let found = match found {
        SourceMatch::Referenced => "",
        SourceMatch::Images => {
            tr(" La SEG ne nomme pas sa série : retrouvée par les images qu'elle cite.")
        }
        SourceMatch::Geometry => tr(
            " La SEG ne nomme pas sa série : retrouvée par sa géométrie (même repère, une coupe sous chaque frame).",
        ),
    };
    loads.set(seg_series_uid, SegProgress::step(SegStep::Series));
    let store = open_source(&source).ok_or("la série référencée n'est pas dans l'étude")?;
    // Wait for the referenced series' metadata (up to 20 s).
    let mut stack = None;
    for _ in 0..200 {
        match store.stack() {
            Some(Ok(s)) => {
                stack = Some(s);
                break;
            }
            Some(Err(e)) => return Err(e),
            None => sleep(100).await,
        }
    }
    let stack = stack.ok_or("la série référencée ne se charge pas")?;
    let note = data.note();
    let uid = seg_series_uid.to_owned();
    let decoded = instance
        .decode(data, &stack, move |progress| loads.set(&uid, progress))
        .await?;
    // Shown before the segments are added, which takes a moment.
    loads.set(seg_series_uid, SegProgress::step(SegStep::Show));
    sleep(16).await;
    let notes = seg_kind_notes(&decoded);
    let mut layers = decoded.layers.into_iter();
    let first = layers.next().ok_or("SEG sans segment")?;
    let seg = match store.segmentation() {
        _ if read_only => store.add_read_only_segmentation(name),
        Some(active) if !active.has_content() => Some(active),
        _ => store.add_segmentation(name),
    }
    .ok_or("série non segmentable")?;
    seg.name().set(name.to_owned());
    let mut count = first.segments.len();
    seg.replace_with_fractions(first.map, first.segments, first.fractions);
    seg.mark_stored(seg.snapshot(), seg_series_uid, &sop_uid);
    seg.mark_numbered_as_loaded();
    // Segments overlapping those of the first layer (a multi-label SEG):
    // further layers over it, only shown, of the same SEG instance.
    for (i, layer) in layers.enumerate() {
        let layer_name = format!("{name} ({})", i + 2);
        let Some(extra) = store.add_read_only_segmentation(&layer_name) else {
            break;
        };
        extra.name().set(layer_name);
        count += layer.segments.len();
        extra.replace_with_fractions(layer.map, layer.segments, layer.fractions);
        extra.mark_stored(extra.snapshot(), seg_series_uid, &sop_uid);
        extra.mark_numbered_as_loaded();
    }
    // The source of a layer derived from it: in outline, under the copy.
    if read_only {
        crate::seg_derive::outline_sources(&store, &sop_uid);
    }
    // What is drawn next does not take the colours of what is shown.
    if read_only && let Some(edited) = store.segmentation().filter(|s| !s.has_content()) {
        let taken: Vec<[u8; 3]> = store
            .segmentations()
            .iter()
            .filter(|s| *s != &edited)
            .flat_map(|s| s.segments().get_untracked())
            .map(|s| s.color)
            .collect();
        edited.avoid_colours(&taken);
    }
    // Those holding something: the empty one kept for editing is not counted.
    let layers = store
        .segmentations()
        .into_iter()
        .filter(|s| s.sop_uid().with(Option::is_some) || s.has_content())
        .count();
    let message = trf(
        "Segmentation chargée : « {name} », {count} segment(s) ; {layers} segmentation(s) sur la série.",
        &[
            ("name", name.to_owned()),
            ("count", count.to_string()),
            ("layers", layers.to_string()),
        ],
    ) + &notes
        + found
        + note;
    Ok((message, store, seg))
}

/// What the message of a loaded SEG adds about its kind: segments that
/// overlap (put in several layers), fractions, segments left out.
fn seg_kind_notes(decoded: &DecodedSeg) -> String {
    let mut notes = String::new();
    if decoded.layers.len() > 1 {
        notes += &trf(
            " Segments qui se chevauchent : répartis en {n} couches.",
            &[("n", decoded.layers.len().to_string())],
        );
    }
    if let SegmentationType::Fractional { kind, .. } = decoded.segmentation_type {
        let kind = tr(match kind {
            FractionalType::Probability => "probabilité",
            FractionalType::Occupancy => "occupation",
        });
        notes += &trf(
            " Segmentation fractionnaire ({kind}) : affichée à partir de 50 %, son opacité suivant la fraction.",
            &[("kind", kind.to_owned())],
        );
        let heatmap = decoded.layers.iter().any(|layer| {
            layer
                .fractions
                .as_ref()
                .is_some_and(|f| has_varying_fractions(&layer.map, f))
        });
        if heatmap {
            notes += tr(
                " Ses valeurs varient (carte de valeurs) : fenêtre et couleurs se règlent sous ses segments, la valeur s'affiche sous le pointeur.",
            );
        }
    }
    if decoded.skipped_segments > 0 {
        notes += &trf(
            " {n} segment(s) numéroté(s) au-delà de 255 ignoré(s).",
            &[("n", decoded.skipped_segments.to_string())],
        );
    }
    if decoded.ignored_tracking_uids > 0 {
        notes += &trf(
            " {n} suivi(s) de segment à UID invalide ignoré(s).",
            &[("n", decoded.ignored_tracking_uids.to_string())],
        );
    }
    notes
}

/// Runs `load` for SEG instance `sop` unless `loaded(sop)` holds once the
/// load of it already running, if any, is over; `loading` lists the SEG
/// instances being loaded, `sop` while `load` runs. `None`: it was already
/// loaded, so a segmentation is never added twice.
async fn load_seg_once<T>(
    loading: StoredValue<Vec<String>>,
    sop: &str,
    loaded: impl Fn(&str) -> bool,
    load: impl Future<Output = T>,
) -> Option<T> {
    while loading.try_with_value(|l| l.iter().any(|s| s == sop)) == Some(true) {
        sleep(100).await;
    }
    if loaded(sop) {
        return None;
    }
    loading.try_update_value(|l| l.push(sop.to_owned()));
    let out = load.await;
    loading.try_update_value(|l| l.retain(|s| s != sop));
    Some(out)
}

/// What an SR series brought.
enum SrLoaded {
    /// Annotations added; the first one is shown.
    Measurements {
        first: Option<Box<Annotation>>,
        count: usize,
        /// Of `count`, those placed on no image.
        unplaced: usize,
        total: usize,
    },
    /// Questionnaire answers applied to segments.
    Characterizations(usize),
    /// A report saying that a series holds no segment.
    NoSegment,
}

/// What « Enregistrer » of the key images leaves out, as a note of its
/// message (empty when nothing).
fn key_write_note(write: &key_images::ToWrite) -> String {
    let mut parts = Vec::new();
    if !write.other_titles.is_empty() {
        parts.push(trf(
            "{n} image(s) d'un titre hors CID 7010 non écrite(s)",
            &[("n", write.other_titles.len().to_string())],
        ));
    }
    if !write.rejections.is_empty() {
        parts.push(trf(
            "{n} image(s) d'un titre de rejet non réécrite(s)",
            &[("n", write.rejections.len().to_string())],
        ));
    }
    if !write.unplaced.is_empty() {
        parts.push(trf(
            "{n} image(s) hors de l'étude ou introuvable(s) non écrite(s)",
            &[("n", write.unplaced.len().to_string())],
        ));
    }
    note_of(&parts)
}

/// « (a ; b) » after a message, nothing without parts.
fn note_of(parts: &[String]) -> String {
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(" ; "))
    }
}

/// The instance each document of `write` copies its patient and study from:
/// the first of its images (all of the document's study) whose metadata can
/// be read (`loaded`: the stack of a series open in the viewer, else read in
/// its own study as its card does), else the source of another document of
/// the same study ([`key_images::sources_within_study`]).
async fn key_sources(
    client: &DicomWebClient,
    loaded: impl Fn(&str) -> Option<Arc<ImageStack>>,
    write: &key_images::ToWrite,
) -> Result<Vec<InstanceMeta>, String> {
    let mut found: Vec<Option<InstanceMeta>> = Vec::new();
    for doc in &write.documents {
        let mut source = None;
        for k in doc.images.iter().filter(|k| k.study_uid == doc.study_uid) {
            // An image made for a key image (not stored yet): its source series' patient
            // and study.
            let made = k.derived.as_ref().map(|d| d.source_series.as_str());
            let series = made.unwrap_or(&k.series_uid);
            let stack = match loaded(series) {
                Some(stack) => Some(stack),
                None => crate::data::series_stack(client, &k.study_uid, series)
                    .await
                    .ok(),
            };
            source = stack.and_then(|s| {
                s.instances
                    .iter()
                    .find(|m| made.is_some() || m.sop_instance_uid == k.sop_uid)
                    .cloned()
            });
            if source.is_some() {
                break;
            }
        }
        found.push(source);
    }
    key_images::sources_within_study(write, found)
}

/// What a KO series brought: each readable document with its key images
/// placed in the study, and why the others could not be read.
struct LoadedKeyObjects {
    documents: Vec<(KosDocument, Vec<KeyImage>)>,
    errors: Vec<String>,
}

/// Reads KO series `ko_series` in its study (decision 6): its instances
/// listed by QIDO, each retrieved and decoded; the image series of `series`
/// it may reference read (those the evidence names, every one of their
/// study when a reference is not named), its images placed on the open
/// studies' (BF-06).
async fn load_key_objects(
    client: &DicomWebClient,
    studies: OpenStudies,
    ko_series: &str,
    series: Memo<Vec<SeriesSummary>>,
) -> Result<LoadedKeyObjects, String> {
    let fail = |e: String| trf("Chargement impossible : {e}", &[("e", e)]);
    let study_uid = studies
        .study_of(ko_series)
        .ok_or_else(|| fail(tr("série absente des études ouvertes").to_owned()))?;
    let study_uid = study_uid.as_str();
    let open = studies.uids_untracked();
    let mut instances =
        crate::sr_documents::with_retries(|| client.search_instances(study_uid, ko_series, ""))
            .await
            .map_err(|e| fail(e.to_string()))?;
    instances.sort_by_key(|i| i.instance_number.unwrap_or(i32::MAX));
    if instances.is_empty() {
        return Err(fail(tr("série KO vide").to_owned()));
    }
    let mut documents = Vec::new();
    let mut errors = Vec::new();
    for instance in &instances {
        let bytes = crate::sr_documents::with_retries(|| {
            client.retrieve_instance(study_uid, ko_series, &instance.sop_uid)
        })
        .await;
        match bytes
            .map_err(|e| e.to_string())
            .and_then(|b| decode_kos(&b).map_err(|e| e.to_string()))
        {
            Ok(doc) => documents.push(doc),
            Err(e) => errors.push(e),
        }
    }
    if documents.is_empty() {
        return Err(fail(errors.first().cloned().unwrap_or_default()));
    }
    let images: Vec<SeriesSummary> = series
        .try_with_untracked(|list| {
            list.iter()
                .filter(|s| is_image_series(s) && s.modality.trim() != "SM")
                .cloned()
                .collect()
        })
        .ok_or_else(|| fail(tr("visionneuse fermée").to_owned()))?;
    // The study of a reference: the one its evidence names, else the KO's.
    let study_of_ref = |r: &oxideviewer_core::kos::KeyImageRef| {
        if r.image.study_uid.is_empty() {
            study_uid.to_owned()
        } else {
            r.image.study_uid.clone()
        }
    };
    let refs = || {
        documents
            .iter()
            .flat_map(|d| d.images.iter())
            .filter(|r| open.contains(&study_of_ref(r)))
    };
    // A reference whose series is not listed is looked for in every image
    // series of its study.
    let every: Vec<String> = refs()
        .filter(|r| !images.iter().any(|s| s.series_uid == r.image.series_uid))
        .map(study_of_ref)
        .collect();
    let wanted: Vec<SeriesSummary> = images
        .iter()
        .filter(|s| {
            every.contains(&s.study_uid) || refs().any(|r| r.image.series_uid == s.series_uid)
        })
        .cloned()
        .collect();
    let stacks = candidate_stacks(client, &wanted).await;
    Ok(LoadedKeyObjects {
        documents: documents
            .into_iter()
            .map(|doc| {
                let placed = key_images::references_to_images(&doc, study_uid, &open, &stacks);
                (doc, placed)
            })
            .collect(),
        errors,
    })
}

/// Stack of `store` once its metadata is loaded (waits up to 20 s).
async fn wait_stack(
    store: &SeriesStore,
) -> Result<Arc<oxideviewer_core::stack::ImageStack>, String> {
    for _ in 0..200 {
        match store.stack() {
            Some(Ok(s)) => return Ok(s),
            Some(Err(e)) => return Err(e),
            None => sleep(100).await,
        }
    }
    Err("la série ne se charge pas".into())
}

/// Stacks of the `candidates` series, each read in its own study as its
/// card reads it (`series_stack`, shared with the thumbnails); a series
/// whose metadata cannot be read is left out. The bases a PET may fuse onto.
async fn candidate_stacks(
    client: &DicomWebClient,
    candidates: &[SeriesSummary],
) -> Vec<(SeriesSummary, Arc<ImageStack>)> {
    let mut stacks = Vec::new();
    for s in candidates {
        if let Ok(stack) = crate::data::series_stack(client, &s.study_uid, &s.series_uid).await {
            stacks.push((s.clone(), stack));
        }
    }
    stacks
}

/// `stacks` (`candidate_stacks`) as `choose_base` reads them.
fn base_candidates(stacks: &[(SeriesSummary, Arc<ImageStack>)]) -> Vec<BaseCandidate<'_>> {
    stacks
        .iter()
        .map(|(s, stack)| BaseCandidate {
            series_uid: &s.series_uid,
            modality: &s.modality,
            series_number: s.series_number,
            stack,
        })
        .collect()
}

/// Where annotation `a` is measured (`lookup` gives the store of a series
/// if open), or why it cannot be:
/// - on an open MPR reconstruction, its image there;
/// - on an MPR plane of a series (read back while the MPR was closed, or
///   drawn on a reconstruction closed since), that series, on the slice it
///   lies on if any, else on its plane alone;
/// - else its slice of its series.
fn drawn_of(
    a: &Annotation,
    lookup: impl Fn(&str) -> Option<SeriesStore>,
) -> Result<reports::Drawn, reports::RecordError> {
    use reports::{Drawn, RecordError};
    if a.unplaced.is_some() {
        return Err(RecordError::Unplaced);
    }
    let loaded = |store: &SeriesStore| {
        store
            .stack()
            .and_then(Result::ok)
            .ok_or(RecordError::NotOpen)
    };
    let off_slice = |base: SeriesStore, plane: &oxideviewer_core::annotation::MprPlaneRef| {
        let stack = loaded(&base)?;
        let slice = reports::coplanar_slice(a, &stack);
        let frame = slice.and_then(|s| base.frame(s));
        Ok(Drawn::OffSlice {
            base: stack,
            plane: plane.clone(),
            slice,
            frame,
        })
    };
    let reconstructed = a.series_uid.starts_with("mpr:");
    match lookup(&a.series_uid) {
        Some(store) if store.mpr().is_some() => {
            let (plane, _, _) = store.mpr().ok_or(RecordError::NotOpen)?;
            let base = store.source_store();
            Ok(Drawn::Mpr {
                stack: loaded(&store)?,
                slice: a.slice,
                // At once: a large oblique image is otherwise computed in steps, and the
                // report would go without its ROI statistics.
                frame: store.frame_now(a.slice),
                base: loaded(&base)?,
                base_series_uid: base.series_uid().to_owned(),
                plane_name: format!("{plane:?}"),
            })
        }
        Some(store) if !reconstructed => match &a.mpr_plane {
            Some(plane) => off_slice(store, plane),
            None => {
                let stack = loaded(&store)?;
                let slice = reports::slice_of(&stack, &a.sop_uid, a.frame).unwrap_or(a.slice);
                Ok(Drawn::Native {
                    frame: store.frame(slice),
                    stack,
                    slice,
                })
            }
        },
        _ => match (&a.mpr_plane, reconstructed) {
            (Some(plane), true) => lookup(crate::fusion::mpr_source(&a.series_uid))
                .ok_or(RecordError::NotOpen)
                .and_then(|base| off_slice(base, plane)),
            _ => Err(RecordError::NotOpen),
        },
    }
}

/// A measurement report and what it left out.
struct MeasurementReport {
    encoded: EncodedSr,
    /// The study it is of (that of its source instance, which `encode_sr`
    /// copies), where it is stored.
    study_uid: String,
    /// Annotations not written, and why.
    skipped: Vec<(u32, reports::RecordError)>,
    /// PET and dose statistics shown but not written, and why.
    withheld: Vec<reports::Withheld>,
    /// What each written annotation keeps of the report: its tracking UID
    /// and MPR plane.
    kept: Vec<(
        u32,
        Option<String>,
        Option<oxideviewer_core::annotation::MprPlaneRef>,
    )>,
}

/// Encodes `annotations` as a TID 1500 measurement report: those of native
/// images on their image, those of MPR planes in patient space; `stores`
/// gives the store of a series if open, `functional` what the PET and dose
/// shown with a measurement read in it (on `plane` of instance `meta`).
fn measurement_report_of(
    annotations: &[Annotation],
    stores: impl Fn(&str) -> Option<SeriesStore>,
    functional: impl Fn(&Annotation, &ImagePlane, &InstanceMeta) -> FunctionalStats,
    author: Option<&str>,
    options: &SrOptions,
) -> Result<MeasurementReport, String> {
    let mut groups = Vec::new();
    let mut images = Vec::new();
    let mut evidence = reports::EvidenceList::default();
    let mut source = None;
    let mut skipped = Vec::new();
    let mut withheld = Vec::new();
    let mut kept = Vec::new();
    let mut uids = reports::TrackingUids::default();
    for a in annotations {
        // Each group its own tracking UID, even if two annotations share one.
        let a = &Annotation {
            tracking_uid: Some(uids.distinct(a.tracking_uid.as_deref())),
            ..a.clone()
        };
        let drawn = match drawn_of(a, &stores) {
            Ok(drawn) => drawn,
            Err(e) => {
                skipped.push((a.id, e));
                continue;
            }
        };
        // No overlay is read off every slice: its plane alone is no image.
        let on_image = !matches!(drawn, reports::Drawn::OffSlice { slice: None, .. });
        let stats = drawn
            .measuring(a)
            .filter(|_| on_image)
            .and_then(|m| m.plane.map(|plane| functional(a, &plane, m.meta)))
            .unwrap_or_default();
        let recorded = match reports::annotation_record(a, &drawn, &stats) {
            Ok(recorded) => recorded,
            Err(e) => {
                skipped.push((a.id, e));
                continue;
            }
        };
        source.get_or_insert(recorded.source);
        evidence.extend(recorded.evidence);
        for w in recorded.withheld {
            if !withheld.contains(&w) {
                withheld.push(w);
            }
        }
        let plane = match &recorded.record.region {
            oxideviewer_core::sr::tid1500::RegionRef::Patient { plane, .. } => plane.clone(),
            oxideviewer_core::sr::tid1500::RegionRef::Image(_) => None,
        };
        kept.push((a.id, recorded.record.tracking_uid.clone(), plane));
        images.extend(recorded.record.images());
        groups.push(recorded.group);
    }
    let source = source.ok_or_else(|| {
        let reasons: Vec<reports::RecordError> = skipped.iter().map(|(_, e)| *e).collect();
        format!(
            "{}{}",
            tr("aucune mesure enregistrable"),
            reports::report_note(&reasons, &[])
        )
    })?;
    let root = measurement_report(author, &images, groups);
    let encoded =
        encode_sr(&root, &source, &evidence.into_vec(), options).map_err(|e| e.to_string())?;
    Ok(MeasurementReport {
        encoded,
        study_uid: source.study_uid.clone(),
        skipped,
        withheld,
        kept,
    })
}

/// What a study's STOW of measurements marks stored once the PACS took it:
/// the annotations of its SR as written, and its slides' measurements.
#[derive(Debug, Default)]
struct SavedMeasures {
    reported: Vec<Annotation>,
    slide_ids: Vec<u32>,
}

impl SavedMeasures {
    fn merge(&mut self, other: SavedMeasures) {
        self.reported.extend(other.reported);
        self.slide_ids.extend(other.slide_ids);
    }
}

/// The measurement report of one study (BF-06 decision 5).
struct StudyReport {
    /// The study of its measurements (`None` when none could be placed in
    /// an open study): a report written is stored in its source's study,
    /// [`MeasurementReport::study_uid`].
    study_uid: Option<String>,
    /// The measurements of that study given.
    ids: Vec<u32>,
    report: Result<MeasurementReport, String>,
}

/// One measurement report per study of `annotations`' source series
/// (BF-06 decision 5; `core::comparison::annotation_study`, a plane of an
/// MPR in its base series' study, `study_of_series` resolving a series),
/// in the order their first measurement comes: each with that study's
/// patient, and evidence of its own instances only. The arguments are those
/// of [`measurement_report_of`].
fn measurement_reports_of(
    annotations: &[Annotation],
    stores: impl Fn(&str) -> Option<SeriesStore>,
    functional: impl Fn(&Annotation, &ImagePlane, &InstanceMeta) -> FunctionalStats,
    author: Option<&str>,
    options: &SrOptions,
    study_of_series: impl Fn(&str) -> Option<String>,
) -> Vec<StudyReport> {
    group_by_study(annotations, |a| annotation_study(a, &study_of_series))
        .into_iter()
        .map(|group| {
            let list: Vec<Annotation> = group.items.iter().map(|a| (*a).clone()).collect();
            StudyReport {
                study_uid: group.study_uid,
                ids: list.iter().map(|a| a.id).collect(),
                report: measurement_report_of(&list, &stores, &functional, author, options),
            }
        })
        .collect()
}

/// First instance of a slide's base level: the image its ANN refers to.
fn slide_base_instance(slide: &SlideData) -> Option<InstanceMeta> {
    let p = &slide.pyramid;
    let tile = p.tile_ref(*p.level_tiles(0).first()?)?;
    Some(slide.instance(tile.instance).clone())
}

/// Colour of the slide under base point `p`, from the finest level whose
/// tile there is loaded.
fn probe_rgb(store: &SeriesStore, slide: &SlideData, p: (f64, f64)) -> Option<[u8; 3]> {
    let pyramid = &slide.pyramid;
    for (l, level) in pyramid.levels.iter().enumerate() {
        let (lx, ly) = (p.0 / level.scale_xy.0, p.1 / level.scale_xy.1);
        if lx < 0.0 || ly < 0.0 || lx >= f64::from(level.width) || ly >= f64::from(level.height) {
            return None;
        }
        let (col, row) = (
            (lx / f64::from(level.tile_width)) as u32,
            (ly / f64::from(level.tile_height)) as u32,
        );
        let Some(frame) = pyramid.tile_id(l, col, row).and_then(|id| store.tile(id)) else {
            continue;
        };
        let rgba = frame.rgba.as_ref()?;
        let rect = level.tile_rect(col, row);
        let x = (lx as u32)
            .saturating_sub(rect.x)
            .min(frame.width.saturating_sub(1));
        let y = (ly as u32)
            .saturating_sub(rect.y)
            .min(frame.height.saturating_sub(1));
        let i = ((y * frame.width + x) * 4) as usize;
        return Some([rgba[i], rgba[i + 1], rgba[i + 2]]);
    }
    None
}

/// Text of a measurement on a slide (µm/mm with a believable spacing,
/// pixels otherwise; the probe reads the colour).
fn slide_measure_text(store: &SeriesStore, slide: &SlideData, a: &Annotation) -> String {
    let points: Vec<(f64, f64)> = a.points.iter().map(|p| (p.x, p.y)).collect();
    match a.kind {
        AnnotationKind::Arrow => a.label.clone(),
        AnnotationKind::Probe => points
            .first()
            .and_then(|&p| probe_rgb(store, slide, p))
            .map_or_else(|| "—".to_owned(), slide_measure::format_rgb),
        kind => {
            let spacing = slide.pyramid.spacing_mm;
            slide_measure::format(
                &slide_measure::measure(kind, &points, spacing),
                spacing.is_some(),
            )
        }
    }
}

/// ANN of a slide's zones and measurements.
fn slide_ann(
    store: &SeriesStore,
    zones: &[oxideviewer_core::zone::Zone],
    measures: &[Annotation],
    options: &AnnOptions,
) -> Result<(EncodedAnn, InstanceMeta), String> {
    let slide = store.slide_data().ok_or("lame non chargée")?;
    let source = slide_base_instance(&slide).ok_or("lame sans niveau de base")?;
    let encoded = encode_ann(zones, measures, &source, slide.pyramid.spacing_mm, options)
        .map_err(|e| e.to_string())?;
    Ok((encoded, source))
}

/// What « Terminer » stores for a slide and « Télécharger » saves: the ANN
/// of its zones and measurements, the SR of the zones' answers when the
/// followed workflow has a questionnaire and some zone is answered, and what
/// the status message counts.
struct ZoneFiles {
    ann: EncodedAnn,
    report: Option<Vec<u8>>,
    /// Series description: the followed workflow, else « Zones ».
    name: String,
    zones: usize,
    measures: usize,
    characterized: usize,
    /// Zones without answers while a questionnaire is followed.
    missing: usize,
}

/// [`ZoneFiles`] of `zones` and `measures` on the slide of `store`; the
/// error is the message for the user.
fn build_zone_files(
    store: &SeriesStore,
    zones: &ZoneLayerState,
    measures: Vec<Annotation>,
    followed: Option<Workflow>,
    author: &CurrentUser,
    institution: Option<String>,
) -> Result<ZoneFiles, String> {
    let zone_list = zones.zones().get_untracked();
    let name = followed
        .as_ref()
        .filter(|w| !w.is_free())
        .map_or_else(|| tr("Zones").to_owned(), |w| w.name.clone());
    let options = AnnOptions {
        series_number: 402,
        series_description: name.clone(),
        creator: author.creator(),
        institution: institution.clone(),
        content_date: dicom_date(),
        content_time: dicom_time(),
    };
    let (encoded, source) = slide_ann(store, &zone_list, &measures, &options)
        .map_err(|e| trf("Enregistrement impossible : {e}", &[("e", e)]))?;
    let answers = zones.answers().get_untracked();
    let answered: Vec<(ZoneRef, Answers)> = zone_list
        .iter()
        .filter(|z| !z.geometry.is_empty())
        .filter_map(|z| {
            let a = answers.get(&z.uid)?;
            Some((
                ZoneRef {
                    ann: CompositeRef {
                        sop_class_uid: ANN_SOP_CLASS.to_owned(),
                        sop_instance_uid: encoded.sop_uid.clone(),
                    },
                    group_uid: z.uid.clone(),
                    label: z.label.clone(),
                    source_series_uid: store.series_uid().to_owned(),
                },
                a.clone(),
            ))
        })
        .collect();
    let questionnaire = followed.and_then(|w| w.questionnaire);
    let mut report = None;
    if let Some(q) = &questionnaire
        && !answered.is_empty()
    {
        let root = zone_questionnaire_report(q, author.creator().as_deref(), &answered);
        // The ANN is of the slide's study (`encode_ann` copies it from the
        // base instance).
        let evidence = [Evidence {
            study_uid: source.study_uid.clone(),
            series_uid: encoded.series_uid.clone(),
            sop_class_uid: ANN_SOP_CLASS.to_owned(),
            sop_instance_uid: encoded.sop_uid.clone(),
        }];
        let sr_options = SrOptions {
            series_description: CHARACTERISTICS_SERIES_DESCRIPTION.to_owned(),
            series_number: 403,
            content_date: options.content_date.clone(),
            content_time: options.content_time.clone(),
            institution,
            ..SrOptions::default()
        };
        let encoded_sr = encode_sr(&root, &source, &evidence, &sr_options)
            .map_err(|e| trf("Rapport impossible : {e}", &[("e", e.to_string())]))?;
        report = Some(encoded_sr.part10);
    }
    let zone_count = zone_list.iter().filter(|z| !z.geometry.is_empty()).count();
    Ok(ZoneFiles {
        ann: encoded,
        report,
        name,
        zones: zone_count,
        measures: measures.len(),
        characterized: answered.len(),
        missing: if questionnaire.is_some() {
            zone_count - answered.len()
        } else {
            0
        },
    })
}

/// Size of a pixel of the slide level holding instance `sop_uid`, in base
/// pixels (`(1, 1)`, the base level, when no level holds it).
fn slide_level_scale(slide: &SlideData, sop_uid: &str) -> (f64, f64) {
    let p = &slide.pyramid;
    let holds = |level: usize| {
        p.level_tiles(level).iter().any(|&id| {
            p.tile_ref(id)
                .is_some_and(|t| slide.instance(t.instance).sop_instance_uid == sop_uid)
        })
    };
    (0..p.levels.len())
        .find(|&l| holds(l))
        .map_or((1.0, 1.0), |l| p.levels[l].scale_xy)
}

/// Centres a slide's view on base point `centre`, keeping the zoom, once the
/// slide viewport has fitted its camera (up to 5 s), unless `still_current`
/// then says the request is outdated (another link followed, or the cell
/// given to another series, meanwhile).
async fn centre_slide(
    state: RwSignal<ViewState>,
    centre: (f64, f64),
    still_current: impl Fn() -> bool,
) {
    for _ in 0..100 {
        match state.try_with_untracked(|s| s.camera.is_some()) {
            Some(true) => break,
            Some(false) => sleep(50).await,
            None => return,
        }
    }
    if !still_current() {
        return;
    }
    state.try_update(|s| {
        if let Some(c) = s.camera.as_mut() {
            c.center = centre;
            s.user_camera = true;
        }
    });
}

/// Volume of a fully loaded series (waits up to 60 s for its frames). The
/// metadata is validated first, so unsuitable series fail at once.
async fn build_mpr(base: &SeriesStore) -> Result<Arc<Volume>, String> {
    let _busy = crate::activity::begin(crate::activity::Activity::Computing);
    for _ in 0..600 {
        if let Some(Ok(stack)) = base.stack() {
            Volume::validate(&stack, mpr_budget_bytes()).map_err(|e| e.to_string())?;
            break;
        }
        if let Some(Err(e)) = base.stack() {
            return Err(e);
        }
        sleep(100).await;
    }
    for _ in 0..600 {
        if let Some(Ok(stack)) = base.stack()
            && base.loaded_count() >= stack.len()
        {
            let frames = base.all_frames().ok_or("images sorties du cache")?;
            let values: Vec<&[f32]> = frames.iter().map(|f| f.values.as_slice()).collect();
            return Volume::from_stack(&stack, &values, mpr_budget_bytes())
                .map(Arc::new)
                .map_err(|e| e.to_string());
        }
        if let Some(Err(e)) = base.stack() {
            return Err(e);
        }
        sleep(100).await;
    }
    Err("les images ne se chargent pas".into())
}

/// Centre of the volume, in patient space.
fn volume_center(volume: &Volume) -> Vec3 {
    volume.origin
        + volume
            .row_cosines
            .scale((volume.cols / 2) as f64 * volume.col_spacing)
        + volume
            .col_cosines
            .scale((volume.rows / 2) as f64 * volume.row_spacing)
        + volume
            .normal
            .scale((volume.slices / 2) as f64 * volume.slice_spacing)
}

/// Memory allowed for an MPR volume (`memory::Budgets::mpr`). Building it briefly needs the
/// frames in the cache as well, so this stays well under the wasm address space.
fn mpr_budget_bytes() -> usize {
    crate::memory::budgets().mpr
}

/// What a report written now would hold for `seg`, a layer of `store`,
/// when a report of it is stored (else nothing to compare): from the
/// layer's measurements as last computed. Untracked.
fn report_now(
    store: &SeriesStore,
    seg: &SegmentationState,
    workflow: Option<&Workflow>,
) -> Option<BTreeMap<u8, ReportedExtra>> {
    if !seg.has_report() || seg.read_only().get_untracked() {
        return None;
    }
    let Some(Ok(stack)) = untrack(|| store.stack()) else {
        return None;
    };
    let metrics = crate::segment_metrics::layer_metrics(seg, store).try_get_untracked()?;
    extras_now_of(seg, &stack, workflow, &metrics)
}

thread_local! {
    /// Whether the open viewer holds work not stored on the PACS (none
    /// while no viewer is open).
    static UNSAVED_WORK: RefCell<Option<Box<dyn Fn() -> bool>>> = const { RefCell::new(None) };
}

/// Leaving the viewer from a link of the app (the logo): with work not
/// stored on the PACS, the user is asked first; false when they stay.
pub fn confirm_leaving() -> bool {
    let unsaved = UNSAVED_WORK.with_borrow(|guard| guard.as_ref().is_some_and(|f| f()));
    !unsaved
        || window()
            .confirm_with_message(tr(
                "Des segmentations, mesures, images clés ou zones ne sont pas enregistrées sur le PACS : quitter la visionneuse quand même ?",
            ))
            .unwrap_or(true)
}

/// Whether the failure of a draft write was said already (EF-19.9: once per
/// session).
static DRAFT_FAILURE_SAID: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The reading drafts of the open studies (BF-19, BF-06 decision 8): one
/// record per study, under `record_key(user, study)`, each item in the
/// draft of its source series' study; what the page shows of them, and what
/// is needed to write them. `Copy`.
#[derive(Clone, Copy)]
struct DraftSession {
    /// `CurrentUser::id`, for the keys.
    user: StoredValue<Option<String>>,
    /// The studies whose draft was looked up when the viewer opened, the
    /// current first: those written (an item of another study goes to the
    /// current study's draft). A study opened later must have its draft
    /// looked up before it is added (BF-06 task 6).
    drafted: StoredValue<Vec<String>>,
    studies: OpenStudies,
    /// Stores of the series opened so far (their layers are the draft's).
    opened: RwSignal<Vec<SeriesStore>>,
    annotations: AnnotationStore,
    key_images: KeyImageStore,
    /// What the banner is at (one banner for every study's draft).
    banner: RwSignal<BannerState>,
    /// The studies whose draft is looked up or offered, unanswered: nothing
    /// written nor removed for them (BF-06 review: an answer is per study).
    waiting: StoredValue<Unanswered>,
    /// Time of the last successful write, of the last removal (tests).
    saved_at: RwSignal<Option<f64>>,
    cleared_at: RwSignal<Option<f64>>,
    /// The studies whose record is known to be in IndexedDB.
    stored: StoredValue<BTreeSet<String>>,
    cache: StoredValue<SliceCache>,
    /// Layers whose slices the cache holds.
    cached: StoredValue<Vec<u32>>,
    /// Ticket of the newest save (see `save`).
    latest: StoredValue<u64>,
    /// Why the draft could not be written, shown once per session.
    status: RwSignal<Option<Result<String, String>>>,
    /// Workflow followed (non-slide series): what a report written now
    /// would hold, to compare with a stored one.
    workflow: RwSignal<Option<Workflow>>,
}

impl DraftSession {
    /// Editable layers holding unsaved work, including those whose stored
    /// report says other than one written now would. Untracked.
    fn unsaved_layers(&self) -> Vec<(SeriesStore, SegmentationState)> {
        let stores = self.opened.try_get_untracked().unwrap_or_default();
        let workflow = self.workflow.try_get_untracked().flatten();
        stores
            .iter()
            .flat_map(|store| {
                let workflow = workflow.clone();
                store
                    .segmentations_untracked()
                    .into_iter()
                    .filter(move |seg| {
                        let now = report_now(store, seg, workflow.as_ref());
                        seg.needs_saving_given(now.as_ref())
                    })
                    .map(move |seg| (store.clone(), seg))
            })
            .collect()
    }

    /// Something is not stored on the PACS (the close alert): a layer, a
    /// measurement, a key image, or a slide's zones (which the draft does not keep).
    /// Untracked.
    fn has_unsaved_work(&self) -> bool {
        !self.unsaved_layers().is_empty()
            || self.opened.try_with_untracked(|stores| {
                stores
                    .iter()
                    .any(|s| s.zones().is_some_and(|z| z.needs_saving()))
            }) == Some(true)
            || (self.annotations.list.try_with_untracked(|_| ()).is_some()
                && untrack(|| self.annotations.has_unsaved()))
            || (self.key_images.alive() && untrack(|| self.key_images.has_unsaved()))
    }

    fn fail(&self, error: String) {
        if !DRAFT_FAILURE_SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            self.status.try_set(Some(Err(trf(
                "Brouillon non enregistré dans ce navigateur ({e}) : enregistrer le travail sur le PACS avant de fermer l'onglet.",
                &[("e", error)],
            ))));
        }
    }

    /// Writes what is unsaved, or removes the draft when nothing is (never
    /// while the banner waits for an answer). Only the slices changed since
    /// the last write are encoded again, in steps of `DRAFT_STEP_MS` with
    /// the main thread given back between them. Each save takes a ticket:
    /// one still encoding gives way to a newer one, and their writes reach
    /// IndexedDB in ticket order (a readwrite transaction runs after those
    /// created before it), so the newest state always wins.
    async fn save(self) {
        if !self.may_write_some() {
            return;
        }
        let Some(mine) = self.latest.try_update_value(|t| {
            *t += 1;
            *t
        }) else {
            return;
        };
        let newest = move || self.latest.try_get_value() == Some(mine);
        let mut encoded = Vec::new();
        for (store, seg) in self.unsaved_layers() {
            let Some(Ok(stack)) = untrack(|| store.stack()) else {
                continue;
            };
            let bytes = loop {
                let deadline = js_sys::Date::now() + DRAFT_STEP_MS;
                let step = self.cache.try_update_value(|c| {
                    seg.with_labelmap(|m| {
                        c.encode_step(seg.id(), m, || js_sys::Date::now() < deadline)
                    })
                });
                match step {
                    Some(Some(bytes)) => break bytes,
                    Some(None) => {
                        sleep(0).await;
                        if !newest() || !self.may_write_some() {
                            return;
                        }
                    }
                    None => return,
                }
            };
            encoded.push((store, seg, stack, bytes));
        }
        let write = self.prepare(encoded);
        self.write(write, newest).await;
    }

    /// The save of the last changes, when the viewer is left (its owner is
    /// cleaned up: the debounced save would find its signals gone): taken
    /// at once, every slice still to encode encoded now, and the write
    /// made from those values only, after the page has changed. Best effort:
    /// browser back gets it too, but no question first.
    fn flush(self) {
        if let Some(write) = self.writes_now() {
            leptos::task::spawn_local(async move { self.write(write, || false).await });
        }
    }

    /// What a save made now would write, every slice still to encode
    /// encoded at once (synchronous, untracked); `None` while every study's
    /// draft waits for an answer (nothing is written then; those of the
    /// others are) or once the viewer is gone. Any save still encoding
    /// gives way.
    fn writes_now(self) -> Option<Vec<DraftWrite>> {
        if !self.may_write_some() {
            return None;
        }
        self.latest.try_update_value(|t| *t += 1)?;
        let mut encoded = Vec::new();
        for (store, seg) in self.unsaved_layers() {
            let Some(Ok(stack)) = untrack(|| store.stack()) else {
                continue;
            };
            let step = self
                .cache
                .try_update_value(|c| seg.with_labelmap(|m| c.encode_step(seg.id(), m, || true)));
            if let Some(Some(bytes)) = step {
                encoded.push((store, seg, stack, bytes));
            }
        }
        Some(self.prepare(encoded))
    }

    /// Whether the draft of some study may be written now: the viewer is
    /// still there and not every study's draft waits for an answer.
    fn may_write_some(&self) -> bool {
        let Some(drafted) = self.drafted.try_get_value() else {
            return false;
        };
        self.banner.try_get_untracked().is_some()
            && self
                .waiting
                .try_with_value(|w| !w.holds_all(&drafted))
                .unwrap_or(false)
    }

    /// Study `uid` leaves the drafts without its draft written (closed,
    /// before or after its own write): out of `drafted` and of `waiting`,
    /// and any save still encoding gives way (it may hold layers of that
    /// study, which would otherwise go to the current study's draft).
    fn forsake(&self, uid: &str) {
        self.latest.try_update_value(|t| *t += 1);
        self.drafted.try_update_value(|d| d.retain(|s| s != uid));
        self.waiting
            .try_update_value(|w| w.answer(&[uid.to_owned()]));
    }

    /// Whether open study `study` holds something not stored on the PACS:
    /// a layer or zones of one of its series, a measurement or a key image
    /// of it (closing it asks first). Untracked.
    fn has_unsaved_work_in(&self, study: &str) -> bool {
        let studies = self.studies;
        let of = |series: &str| studies.study_of(series);
        self.unsaved_layers()
            .iter()
            .any(|(store, _)| store.study_uid() == study)
            || self.opened.try_with_untracked(|stores| {
                stores
                    .iter()
                    .any(|s| s.study_uid() == study && s.zones().is_some_and(|z| z.needs_saving()))
            }) == Some(true)
            || (self.annotations.list.try_with_untracked(|_| ()).is_some()
                && untrack(|| self.annotations.unsaved()).iter().any(|a| {
                    oxideviewer_core::comparison::annotation_study(a, of).as_deref() == Some(study)
                }))
            || (self.key_images.alive()
                && untrack(|| self.key_images.unsaved())
                    .iter()
                    .any(|k| key_image_study(k, of).as_deref() == Some(study)))
    }

    /// The draft of study `study` kept in this browser, if there is one to
    /// offer (one of an unknown version, unreadable or empty is removed);
    /// known to be stored once found.
    async fn find(self, study: &str) -> Option<DraftPayload> {
        let key = self.key_of(study)?;
        let offer = match idb::get(&key).await {
            Ok(Some((meta, layers))) => match DraftPayload::from_parts(&meta, layers) {
                Ok(p) if !p.record.is_empty() => Some(p),
                // Unknown version, unreadable or empty: removed.
                _ => {
                    let _ = idb::delete(&key).await;
                    None
                }
            },
            _ => None,
        };
        if offer.is_some() {
            self.stored.try_update_value(|s| s.insert(study.to_owned()));
        }
        offer
    }

    /// The key of study `study`'s draft.
    fn key_of(&self, study: &str) -> Option<String> {
        let user = self.user.try_get_value()?;
        Some(record_key(user.as_deref(), study))
    }

    /// What to write for the layers `encoded` (store, layer, stack, bytes),
    /// the unsaved measurements and key images, read now: one write per
    /// study looked up ([`drafts::payloads_by_study`]). Untracked,
    /// synchronous.
    fn prepare(
        &self,
        encoded: Vec<(SeriesStore, SegmentationState, Arc<ImageStack>, Vec<u8>)>,
    ) -> Vec<DraftWrite> {
        let mut layers = Vec::new();
        let mut ids = Vec::new();
        for (store, seg, stack, bytes) in encoded {
            let (cols, rows, _) = seg.dims();
            let stored = untrack(|| seg.stored_series()).zip(seg.sop_uid().get_untracked());
            layers.push((
                LayerDraft {
                    series_uid: store.series_uid().to_owned(),
                    geometry: geometry_of(&stack, cols, rows),
                    name: seg.name().get_untracked(),
                    segments: seg.segments().get_untracked(),
                    active: seg.active().get_untracked(),
                    answers: seg.answers().get_untracked(),
                    lung_rads: seg
                        .lung_rads()
                        .get_untracked()
                        .into_iter()
                        .map(|(n, c)| (n, c.label().to_owned()))
                        .collect(),
                    no_segment: seg.no_segment().get_untracked(),
                    stored,
                    labelmap: 0,
                    derivation: seg.derivation(),
                },
                bytes,
            ));
            ids.push(seg.id());
        }
        // What the cache holds for layers no longer in the draft.
        let gone: Vec<u32> = self
            .cached
            .try_update_value(|cached| {
                let gone = cached
                    .iter()
                    .filter(|id| !ids.contains(id))
                    .copied()
                    .collect();
                *cached = ids;
                gone
            })
            .unwrap_or_default();
        self.cache
            .try_update_value(|c| gone.iter().for_each(|id| c.forget(*id)));
        let annotations = untrack(|| self.annotations.unsaved());
        let (key_images, key_description) = if self.key_images.alive() {
            untrack(|| {
                (
                    self.key_images.unsaved(),
                    self.key_images.description.get_untracked(),
                )
            })
        } else {
            (Vec::new(), String::new())
        };
        let Some(open) = self.drafted.try_get_value() else {
            return Vec::new();
        };
        let now = js_sys::Date::now();
        let studies = self.studies;
        let drafts = drafts::payloads_by_study(
            now,
            &open,
            layers,
            annotations,
            key_images,
            &key_description,
            |series| studies.study_of(series),
        );
        let stored = self.stored.try_get_value().unwrap_or_default();
        let waiting = self.waiting.try_get_value().unwrap_or_default();
        let mut writes = Vec::new();
        for (study, payload) in drafts {
            // Its draft offered and not answered: neither written nor removed.
            if !waiting.may_write(&study) {
                continue;
            }
            let Some(key) = self.key_of(&study) else {
                return Vec::new();
            };
            let Some(payload) = payload else {
                if stored.contains(&study) {
                    writes.push(DraftWrite::Delete { key, study, now });
                }
                continue;
            };
            let meta = payload.to_meta();
            if meta.is_empty() {
                writes.push(DraftWrite::Unwritable);
                continue;
            }
            // Known in the base from now on: a save finding nothing unsaved
            // while this write is in flight removes it after (deleting a
            // missing key succeeds).
            self.stored.try_update_value(|s| s.insert(study.clone()));
            writes.push(DraftWrite::Put {
                key,
                now,
                meta,
                layers: payload.layers,
            });
        }
        writes
    }

    /// Makes `writes`, one after the other; `newest` says whether no newer
    /// save started since.
    async fn write(self, writes: Vec<DraftWrite>, newest: impl Fn() -> bool) {
        for write in writes {
            match write {
                DraftWrite::Unwritable => self.fail(tr("brouillon impossible à écrire").into()),
                DraftWrite::Delete { key, study, now } => match idb::delete(&key).await {
                    Ok(()) => {
                        // Unless a newer save wrote a record meanwhile.
                        if newest() {
                            self.stored.try_update_value(|s| s.remove(&study));
                        }
                        self.cleared_at.try_set(Some(now));
                    }
                    Err(e) => self.fail(e),
                },
                DraftWrite::Put {
                    key,
                    now,
                    meta,
                    layers,
                } => match idb::put(&key, now, &meta, &layers).await {
                    Ok(()) => {
                        self.saved_at.try_set(Some(now));
                    }
                    Err(e) => self.fail(e),
                },
            }
        }
    }
}

/// STOW-RS of `parts` into study `study`, only while it is open in the
/// workspace (BF-06): a study closed meanwhile, by « Fermer » or because its
/// images are of another patient, never receives anything.
async fn store_in_open_study(
    client: &DicomWebClient,
    studies: OpenStudies,
    study: &str,
    parts: &[Vec<u8>],
) -> Result<oxideviewer_dicomweb::StoreResponse, String> {
    if !studies.is_open_untracked(study) {
        return Err(tr("examen fermé dans la visionneuse : rien n'y est enregistré").to_owned());
    }
    client
        .store_instances(Some(study), parts)
        .await
        .map_err(|e| e.to_string())
}

/// The study of key image `k`: its own, else that of its series
/// (`study_of`), as the drafts place it.
fn key_image_study(
    k: &crate::key_images::KeyImage,
    study_of: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    Some(k.study_uid.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| study_of(&k.series_uid))
}

/// What a draft save writes for one study, read before any wait.
enum DraftWrite {
    Unwritable,
    Delete {
        key: String,
        study: String,
        now: f64,
    },
    Put {
        key: String,
        now: f64,
        meta: String,
        layers: Vec<Vec<u8>>,
    },
}

/// The editable layer of `store` a restored layer goes into: an empty one
/// (the edited one first), else a new one.
fn layer_for_restore(store: &SeriesStore, name: &str) -> Option<SegmentationState> {
    let empty = |seg: &SegmentationState| {
        !seg.read_only().get_untracked()
            && seg.voxels().get_untracked() == 0
            && seg.answers().with_untracked(BTreeMap::is_empty)
            && !seg.no_segment().get_untracked()
    };
    let layers = store.segmentations_untracked();
    let edited = store.active_segmentation().get_untracked();
    layers
        .iter()
        .find(|s| s.id() == edited && empty(s))
        .or_else(|| layers.iter().find(|s| empty(s)))
        .cloned()
        .or_else(|| store.add_segmentation(name))
}

/// Series panel, toolbar, keyboard shortcuts and the viewport grid, over
/// the open `studies` (BF-06): every request about a series goes to its own
/// study (`studies.study_of`, `SeriesStore::study_uid`), never to the
/// current study by default.
#[component]
fn ViewerWorkspace(
    studies: OpenStudies,
    /// What the opening tells about the studies of the address (refused,
    /// missing, ignored, another name): banners above the cells.
    notices: Vec<StudyNotice>,
    /// The current study as the address's admission looked it up (several
    /// studies), for the priors panel; `None` with one study.
    current_lookup: Option<LookedUp>,
    debug: bool,
) -> impl IntoView {
    provide_context(studies);
    // Cleaned up before the owners of the stores (`store_for`): an owner's
    // children are cleaned up first, in their order, before its own
    // cleanups. The draft's last save (`DraftSession::flush`) goes there, so
    // that it reads the layers while their signals still exist.
    let before_stores = Owner::current()
        .expect("components run inside an owner")
        .child();
    {
        let held = before_stores.clone();
        on_cleanup(move || drop(held));
    }
    let study_notices = RwSignal::new(notices);
    let client = expect_context::<DicomWebClient>();
    // The tool the user prefers to open with (BF-28); a change while reading is not kept.
    let tool = RwSignal::new(crate::preferences::with_current(|p| p.tool));
    // Apple Pencil gestures under the iPad app (`host::pencil_tool`): the tool before the
    // current one, for « previous tool ».
    let previous_tool = RwSignal::new(None::<Tool>);
    {
        let last = StoredValue::new(tool.get_untracked());
        Effect::new(move |_| {
            let now = tool.get();
            let before = last.get_value();
            if before != now {
                previous_tool.set(Some(before));
                last.set_value(now);
            }
        });
        let pencil = crate::host::browser::current()
            .is_some_and(|host| host.has(crate::host::Feature::Pencil));
        if pencil {
            let events = crate::host::browser::on_event(move |event| match event {
                crate::host::HostEvent::Pencil { action, .. } => {
                    let next = crate::host::pencil_tool(
                        tool.get_untracked(),
                        previous_tool.get_untracked(),
                        action,
                    );
                    if let Some(next) = next {
                        tool.set(next);
                    }
                }
            });
            on_cleanup(move || events.remove());
        }
    }
    let playing = RwSignal::new(false);
    let fps = RwSignal::new(20u32);
    let cine_reverse = RwSignal::new(false);
    let active = RwSignal::new(0usize);
    let layout = RwSignal::new(LAYOUT_PRESETS[0]);
    let seg_tools = SegToolSettings::new();
    let annotations = AnnotationStore::new();
    // The study's key images (BF-26), marked with `K` or the toolbar's star.
    let key_images = KeyImageStore::new();
    let states: [RwSignal<ViewState>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(ViewState::default()));
    // Multi-point annotation being drawn in each cell (`crate::trace`): here,
    // so that the keyboard handler below arbitrates Backspace, Enter, Escape.
    let traces: [RwSignal<Option<Trace>>; MAX_CELLS] = std::array::from_fn(|_| RwSignal::new(None));
    let target = Signal::derive(move || states[active.get().min(MAX_CELLS - 1)]);
    // State of the cells showing a report (tab, table of contents).
    let sr_states: [RwSignal<SrViewState>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(SrViewState::default()));
    let doc_states: [RwSignal<DocViewState>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(DocViewState::default()));
    // The keys of the cells showing a video (BF-13): Space, the arrows…
    let video_keys = VideoKeys::new(MAX_CELLS);
    // Patient-space point shared by the MPR planes.
    let crosshair = RwSignal::new(None::<Crosshair>);
    // Orientation of the MPR planes of each base series (BF-04), kept while
    // its MPR is closed; `R` on an MPR cell gives back the identity.
    let mpr_orientations = crate::mpr_orientations::MprOrientations::new();
    // The handles of the MPR crosshair (BF-04 task 7): the drag in progress, for the cells.
    let mpr_handles = crate::components::crosshair_layer::MprHandles::new(mpr_orientations);
    provide_context(mpr_handles);
    // Tab of the right panel: first the choice of a workflow (without write
    // access, `shown_tab` falls back on another tab).
    let panel_tab = RwSignal::new(PanelTab::Workflow);
    // Right panel folded to a thin strip, remembered in this browser.
    let panel_collapsed = RwSignal::new(stored_collapsed(PANEL_COLLAPSED_KEY));
    Effect::new(move |_| store_collapsed(PANEL_COLLAPSED_KEY, panel_collapsed.get()));
    // Its width, set by dragging its left edge.
    let panel_width = RwSignal::new(stored_width(PANEL_WIDTH_KEY, PANEL_WIDTH));
    // A tab chosen by the app (RTSTRUCT loaded, workflow started…) unfolds
    // the panel so that its result is seen; not on the first run.
    Effect::new(move |first: Option<()>| {
        panel_tab.track();
        if first.is_some() && panel_collapsed.get_untracked() {
            panel_collapsed.set(false);
        }
    });

    // Series of the open studies, study after study; a study's are
    // refreshed after an export to it (`refresh_series`).
    let series = Memo::new(move |_| studies.all_series());
    // The first image series of the current study, else (an ECG alone) its
    // first waveform series.
    let first = {
        let current = studies.current().map(|s| s.series).unwrap_or_default();
        current
            .iter()
            .find(|s| is_image_series(s))
            .or_else(|| current.iter().find(|s| is_waveform_series(s)))
            .map(|s| s.series_uid.clone())
    };
    // The media cells' module comes once the study holds a waveform series
    // (and once a series card finds videos, `series_panel`).
    Effect::new(move |loaded: Option<bool>| {
        let wanted =
            loaded == Some(true) || series.with(|list| list.iter().any(is_waveform_series));
        if wanted && loaded != Some(true) {
            crate::media_host::preload();
        }
        wanted
    });
    let is_image_uid = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .any(|s| s.series_uid == uid && is_image_series(s))
        })
    };
    // A cell shows a document when its series is an SR (a report) or a DOC
    // (an encapsulated PDF, CDA…): such a cell never gets a `SeriesStore`.
    let is_doc_uid = move |uid: &str| {
        series.with_untracked(|list| list.iter().any(|s| s.series_uid == uid && is_doc_series(s)))
    };
    let is_document_uid = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .any(|s| s.series_uid == uid && is_document_series(s))
        })
    };
    // A report (SR series): opened, it loads what it is about.
    let is_report_uid = move |uid: &str| {
        series.with_untracked(|list| list.iter().any(|s| s.series_uid == uid && is_sr_series(s)))
    };
    // Waveforms (ECG, audio…) open like documents, in their own kind of cell.
    let is_waveform_uid = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .any(|s| s.series_uid == uid && is_waveform_series(s))
        })
    };
    let description_of = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .find(|s| s.series_uid == uid)
                .map(|s| s.description.clone())
                .unwrap_or_default()
        })
    };
    // A cell that shows no slices: a report, a document, waveforms or the
    // videos of a series (`video:<series>`); report links, key image jumps
    // and measurement jumps never go there.
    let no_slices_uid = move |uid: &str| shows_no_slices(uid, is_document_uid);
    // The videos of a series apart from its stack (`video:<series>`, BF-13).
    let displayable = move |uid: &str| {
        is_image_uid(uid) || is_document_uid(uid) || video_base(uid).is_some_and(is_image_uid)
    };
    // A PR series opens the image series its newest state references.
    let is_pr_uid = move |uid: &str| {
        series.with_untracked(|list| list.iter().any(|s| s.series_uid == uid && is_pr_series(s)))
    };
    // An RTSTRUCT series is drawn over the image series it references.
    let is_rt_uid = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .any(|s| s.series_uid == uid && is_rtstruct_series(s))
        })
    };
    // An RTPLAN series is read in the « Plan » tab.
    let is_plan_uid = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .any(|s| s.series_uid == uid && is_rtplan_series(s))
        })
    };
    // A SEG series is loaded over the series it references, an ANN series
    // over its slide: dropped on a cell, that cell shows it.
    let is_modality_uid = move |uid: &str, modality: &str| {
        series.with_untracked(|list| {
            list.iter()
                .any(|s| s.series_uid == uid && s.modality == modality)
        })
    };
    let assignments = RwSignal::new({
        let mut cells = vec![None::<String>; MAX_CELLS];
        cells[0] = first;
        cells
    });
    // Series of two studies without a common frame of reference whose slices
    // follow each other by position once the reader linked them (« Synchroniser
    // ici », BF-06 decision 3); a link goes with a series no cell shows any
    // more (its cell given another series, an MPR or a 3D of it, its study
    // closed). Never stored.
    let sync_links = RwSignal::new(Vec::<SyncLink>::new());
    Effect::new(move |_| {
        let assigned: Vec<String> = assignments.with(|a| a.iter().flatten().cloned().collect());
        let assigned: Vec<&str> = assigned.iter().map(String::as_str).collect();
        let mut links = sync_links.get_untracked();
        if crate::sync_links::retain_assigned(&mut links, &assigned) {
            sync_links.set(links);
        }
    });
    // « Comparer » found no series to show beside: said in that (empty) cell
    // until it is given one.
    let compare_status = RwSignal::new(None::<(usize, String)>);

    // One store per series, shared by the viewports that show it. Stores are
    // created under the workspace's owner: their signals must outlive the grid
    // cells, which are rebuilt whenever the layout changes.
    let owner = Owner::current().expect("components run inside an owner");
    let stores: SendWrapper<Rc<RefCell<HashMap<String, SeriesStore>>>> =
        SendWrapper::new(Rc::default());
    {
        let stores = stores.clone();
        on_cleanup(move || {
            for store in stores.borrow().values() {
                store.dispose();
            }
            crate::data::forget_series_stacks();
        });
    }
    // Reports opened in cells, decoded once and kept like the stores.
    let sr_documents = SrDocuments::new();
    // Encapsulated documents opened in cells, kept the same way.
    let doc_documents = DocDocuments::new();
    // Waveform series opened in cells, the view of each cell and its keys
    // (in the media cells' module, loaded once the study holds one).
    let waveform_documents = WaveformCells::new();
    // Presentation states of the study (indexed whenever the series change)
    // and, per cell, the SOP Instance UID of the one applied there.
    let presentation_states = PresentationStates::new();
    {
        let client = client.clone();
        Effect::new(move |_| {
            series.with(|list| presentation_states.index(&client, list));
        });
    }
    let presentations: [RwSignal<Option<String>>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(None));
    // Names of the graphic layers of the applied state that the user hid, per
    // cell; shown again whenever the cell's state changes (every place that
    // sets `presentations[cell]` clears them).
    let hidden_layers: [RwSignal<Vec<String>>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(Vec::new()));
    // Why a PR series could not be opened, shown in the cell it was meant for.
    let pr_status = RwSignal::new(None::<(usize, String)>);
    // Why an RTSTRUCT could not be opened, in the cell it was meant for.
    let rt_status = RwSignal::new(None::<(usize, String)>);
    // The PET of each cell (fused over its series, or shown alone), the PET
    // volumes of the workspace, and why a PET could not be fused.
    let pet: [RwSignal<Option<PetDisplay>>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(None));
    let pet_volumes = PetVolumes::new();
    let pet_status = RwSignal::new(None::<(usize, String)>);
    let is_pet_uid = move |uid: &str| {
        series.with_untracked(|list| list.iter().any(|s| s.series_uid == uid && is_pet_series(s)))
    };
    // The RT Dose of each cell (overlaid on its series, or shown alone), the
    // dose volumes and plans of the workspace, and why a dose could not be
    // overlaid.
    let dose: [RwSignal<Option<DoseDisplay>>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(None));
    let dose_volumes = DoseVolumes::new();
    let dose_plans = DosePlans::new();
    let dose_status = RwSignal::new(None::<(usize, String)>);
    let is_dose_uid = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .any(|s| s.series_uid == uid && is_dose_series(s))
        })
    };
    // What each 3D cell says of the functional overlay its last one replaced
    // (one PET or dose per 3D cell, `vrt-overlay-note`): set by each opening
    // or choice of one in the cell, cleared by the next that replaces none.
    let overlay_notes: [RwSignal<Option<OverlayNote>>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(None));
    // The functional overlays of 3D cell `cell` (`pet`, `dose`, the note),
    // each signal written only when it changes. `try_*`: also called after
    // an await, the workspace possibly gone.
    let set_overlays = move |cell: usize,
                             p: Option<PetDisplay>,
                             d: Option<DoseDisplay>,
                             note: Option<OverlayNote>| {
        if pet[cell].try_with_untracked(|x| *x != p) == Some(true) {
            pet[cell].try_set(p);
        }
        if dose[cell].try_with_untracked(|x| *x != d) == Some(true) {
            dose[cell].try_set(d);
        }
        if overlay_notes[cell].try_with_untracked(|x| *x != note) == Some(true) {
            overlay_notes[cell].try_set(note);
        }
    };
    // A PET (`put_pet_3d`) or a dose (`put_dose_3d`) put in 3D cell `cell`
    // (its tab, its card) removes the other, which the cell says (spec
    // « vrt-rt-seg-dose » decision 12); `None` removes it.
    let put_pet_3d = move |cell: usize, display: Option<PetDisplay>| {
        let removes =
            display.is_some() && dose[cell].try_with_untracked(Option::is_some) == Some(true);
        let d = if display.is_some() {
            None
        } else {
            dose[cell].try_get_untracked().flatten()
        };
        set_overlays(
            cell,
            display,
            d,
            removes.then_some(OverlayNote::DoseRemoved),
        );
    };
    let put_dose_3d = move |cell: usize, display: Option<DoseDisplay>| {
        let removes =
            display.is_some() && pet[cell].try_with_untracked(Option::is_some) == Some(true);
        let p = if display.is_some() {
            None
        } else {
            pet[cell].try_get_untracked().flatten()
        };
        set_overlays(cell, p, display, removes.then_some(OverlayNote::PetRemoved));
    };
    // The view and settings of each 3D cell (`vrt:<series>`), kept when the
    // layout changes; the 3D volumes of the series shown in 3D, built once a
    // 3D renderer has read the GPU's texture size (`vrt_limits_read`); the
    // keys that turned a 3D view (its fast images); why the 3D could not
    // open.
    let vrt_states: [RwSignal<Option<VrtState>>; MAX_CELLS] =
        std::array::from_fn(|_| RwSignal::new(None));
    let vrt_volumes = VrtVolumes::new();
    // The surface masks of the series shown in 3D (segments, RT structures).
    let surface_store = SurfaceStore::new();
    let vrt_limits_read = RwSignal::new(false);
    let vrt_turns = RwSignal::new(0u64);
    let vrt_status = RwSignal::new(None::<String>);
    // Why `K` (or the star) could not mark the active cell's image
    // (`key-image-status`), cleared when the cell or its series changes.
    let key_status = RwSignal::new(None::<String>);
    // Stores of the series opened so far, for the loading bars of the series panel.
    let opened = RwSignal::new(Vec::<SeriesStore>::new());
    // The stores, for the cells that draw the segmentations of their fused PET.
    let stores_for_pet = stores.clone();
    // The store of the PET fused in cell `i`: its segmentations (a SEG made
    // on the PET) are drawn over the series the PET is fused onto.
    let pet_store_of = {
        let stores = stores_for_pet;
        Callback::new(move |i: usize| -> Signal<Option<SeriesStore>> {
            let stores = stores.clone();
            Signal::derive(move || {
                let uid = pet[i].with(|d| {
                    d.as_ref()
                        .filter(|d| d.mode == PetMode::Fusion)
                        .map(|d| d.pet_series.clone())
                })?;
                // A store is listed in `opened` once made: `stores` is not tracked.
                opened.track();
                stores.borrow().get(&uid).cloned()
            })
        })
    };
    // The owner of each series' store (`store_for`), cleaned up when its
    // study is closed.
    let store_owners: SendWrapper<Rc<RefCell<HashMap<String, Owner>>>> =
        SendWrapper::new(Rc::default());
    let store_for = {
        let client = client.clone();
        let stores = stores.clone();
        let owner = owner.clone();
        let store_owners = store_owners.clone();
        move |series_uid: &str| {
            // A 3D cell, the videos of a series apart: its series' store,
            // never one of its pseudo-UID.
            let series_uid = vrt_base(series_uid)
                .or_else(|| video_base(series_uid))
                .unwrap_or(series_uid);
            stores
                .borrow_mut()
                .entry(series_uid.to_owned())
                .or_insert_with(|| {
                    // In the series' own study; a series of no open study
                    // gets a store that says so, with no request. Under an
                    // owner of its own, released when its study is closed
                    // (BF-06, `release_study`).
                    let study_uid = studies.study_of(series_uid);
                    let store_owner = owner.child();
                    let store = store_owner.with(|| {
                        SeriesStore::load(client.clone(), study_uid, series_uid.to_owned())
                    });
                    store_owners
                        .borrow_mut()
                        .insert(series_uid.to_owned(), store_owner);
                    // Called while rendering or from a memo: write the signal afterwards.
                    let opened_store = store.clone();
                    leptos::task::spawn_local(async move {
                        opened.try_update(|list| list.push(opened_store));
                    });
                    store
                })
                .clone()
        }
    };
    let assign = move |cell: usize, series_uid: String| {
        if !displayable(&series_uid) {
            return;
        }
        // Already shown there: keep the view (slice, zoom, window) as it is.
        if assignments.with_untracked(|a| a[cell].as_deref() != Some(series_uid.as_str())) {
            if pet[cell].with_untracked(|d| d.as_ref().is_some_and(|d| !keeps_pet(d, &series_uid)))
            {
                pet[cell].set(None);
            }
            if dose[cell]
                .with_untracked(|d| d.as_ref().is_some_and(|d| !keeps_dose(d, &series_uid)))
            {
                dose[cell].set(None);
            }
            assignments.update(|a| a[cell] = Some(series_uid));
            states[cell].set(ViewState::default());
            presentations[cell].set(None);
            hidden_layers[cell].set(Vec::new());
        }
        if pr_status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
            pr_status.set(None);
        }
        if pet_status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
            pet_status.set(None);
        }
        if dose_status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
            dose_status.set(None);
        }
        if rt_status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
            rt_status.set(None);
        }
        if compare_status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
            compare_status.set(None);
        }
        if vrt_status.with_untracked(Option::is_some) {
            vrt_status.set(None);
        }
        if key_status.with_untracked(Option::is_some) {
            key_status.set(None);
        }
        active.set(cell);
    };
    // State `sop` applied in full in `cell` over its series `image_series`
    // (shown there), on slice `slice` or else the first image it references:
    // what opening a PR series does, and a jump to a key image that goes
    // with a state (BF-26, decision 5).
    let show_presentation = {
        let (client, store_for) = (client.clone(), store_for.clone());
        move |cell: usize, image_series: String, sop: String, slice: Option<usize>| {
            let fail = move |text: String| {
                pr_status.try_set(Some((cell, text)));
            };
            let Some(summary) = presentation_states.summary(&sop) else {
                fail(tr("État de présentation introuvable").to_owned());
                return;
            };
            // Read from its PR series' study.
            let Some(pr_study) = studies.study_of(&summary.series_uid) else {
                fail(tr("État de présentation introuvable").to_owned());
                return;
            };
            presentation_states.document(&client, &pr_study, &summary);
            assign(cell, image_series.clone());
            presentations[cell].set(Some(sop.clone()));
            hidden_layers[cell].set(Vec::new());
            // The state applies in full, over earlier choices of the user
            // (the camera is fitted again).
            states[cell].update(|s| {
                s.camera = None;
                s.user_voi = false;
                s.user_camera = false;
                s.user_orientation = false;
            });
            let (store_for, image_series) = (store_for.clone(), image_series.clone());
            leptos::task::spawn_local(async move {
                let still_current = || {
                    presentations[cell].try_get_untracked().flatten().as_deref()
                        == Some(sop.as_str())
                };
                let store = store_for(&image_series);
                // As `wait_stack`, but stops once the workspace is gone.
                let mut stack = None;
                for _ in 0..200 {
                    if !still_current() {
                        return;
                    }
                    match store.stack() {
                        Some(Ok(s)) => {
                            stack = Some(s);
                            break;
                        }
                        Some(Err(e)) => {
                            fail(trf("Série d'images indisponible : {e}", &[("e", e)]));
                            return;
                        }
                        None => sleep(100).await,
                    }
                }
                let Some(stack) = stack else {
                    fail(trf(
                        "Série d'images indisponible : {e}",
                        &[("e", tr("délai dépassé").to_owned())],
                    ));
                    return;
                };
                for _ in 0..200 {
                    if !still_current() {
                        return;
                    }
                    if let Some(pr) = presentation_states.decoded_untracked(&sop) {
                        let target =
                            slice.or_else(|| referenced_slices(&stack, &pr).first().copied());
                        if let Some(target) = target {
                            states[cell].try_update(|s| s.show_slice(target, stack.len()));
                        }
                        return;
                    }
                    if let Some(e) = presentation_states.error(&sop) {
                        // Unreadable: the cell goes back to the plain view
                        // (the badge must not claim a state is applied).
                        presentations[cell].try_set(None);
                        fail(trf("État de présentation illisible : {e}", &[("e", e)]));
                        return;
                    }
                    sleep(100).await;
                }
                if still_current() {
                    presentations[cell].try_set(None);
                    fail(trf(
                        "État de présentation illisible : {e}",
                        &[("e", tr("délai dépassé").to_owned())],
                    ));
                }
            });
        }
    };
    // A PR series in `cell`: the image series its newest supported state
    // references, with that state applied, on the first image it references.
    let open_presentation = {
        let show_presentation = show_presentation.clone();
        move |cell: usize, pr_series: String| {
            let show_presentation = show_presentation.clone();
            // The workspace may be gone after any await: every read below
            // is checked first (CODEBASE §10.3).
            let alive = move || presentations[cell].try_get_untracked().is_some();
            let fail = move |text: String| {
                pr_status.try_set(Some((cell, text)));
            };
            // What the cell shows now: if the user puts something else there
            // while the index loads, this opening is stale and gives way.
            let cell_now = move || {
                let series = assignments.try_with_untracked(|a| a[cell].clone())?;
                Some((series, presentations[cell].try_get_untracked()?))
            };
            let before = cell_now();
            leptos::task::spawn_local(async move {
                // Not indexed yet (or loading): wait for the index.
                for _ in 0..100 {
                    if !presentation_states.loading(&pr_series) {
                        break;
                    }
                    sleep(100).await;
                    if !alive() {
                        return;
                    }
                }
                if cell_now() != before {
                    return;
                }
                if presentation_states.failed_untracked(&pr_series) {
                    fail(tr("Métadonnées indisponibles").to_owned());
                    return;
                }
                // The image series of the PR's own study: a state is never
                // opened over another study's images.
                let Some(pr_study) = studies.study_of(&pr_series) else {
                    return;
                };
                let Some(study) = series.try_with_untracked(|list| {
                    list.iter()
                        .filter(|s| is_image_series(s) && s.study_uid == pr_study)
                        .map(|s| s.series_uid.clone())
                        .collect::<Vec<String>>()
                }) else {
                    return;
                };
                let Some(target) = presentation_states.open_target(&pr_series, &study) else {
                    return;
                };
                let (image_series, sop) = match target {
                    Ok(target) => target,
                    Err(e) => {
                        fail(e.message().to_owned());
                        return;
                    }
                };
                show_presentation(cell, image_series, sop, None);
            });
        }
    };
    // Chooses state `sop` (none for `None`) in `cell` from its badge: the
    // state applies in full over earlier choices of the user, on its first
    // image if the shown one is not referenced. A state that could not be
    // read is read again.
    let choose_presentation = {
        let (client, store_for) = (client.clone(), store_for.clone());
        move |cell: usize, sop: Option<String>| {
            // A message of an earlier opening no longer holds.
            if pr_status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
                pr_status.set(None);
            }
            states[cell].update(|s| {
                s.camera = None;
                s.user_voi = false;
                s.user_camera = false;
                s.user_orientation = false;
            });
            let Some(sop) = sop else {
                presentations[cell].set(None);
                hidden_layers[cell].set(Vec::new());
                return;
            };
            let Some(summary) = presentation_states.summary(&sop) else {
                return;
            };
            let Some(pr_study) = studies.study_of(&summary.series_uid) else {
                return;
            };
            presentation_states.retry(&sop);
            presentation_states.document(&client, &pr_study, &summary);
            presentations[cell].set(Some(sop.clone()));
            hidden_layers[cell].set(Vec::new());
            let Some(image_series) = assignments.with_untracked(|a| a[cell].clone()) else {
                return;
            };
            let store = store_for(&image_series);
            leptos::task::spawn_local(async move {
                let still_current = || {
                    presentations[cell].try_get_untracked().flatten().as_deref()
                        == Some(sop.as_str())
                };
                for _ in 0..200 {
                    if !still_current() {
                        return;
                    }
                    if presentation_states.error(&sop).is_some() {
                        // Unreadable: the cell goes back to the plain view.
                        presentations[cell].try_set(None);
                        return;
                    }
                    if let (Some(pr), Some(Ok(stack))) =
                        (presentation_states.decoded_untracked(&sop), store.stack())
                    {
                        let referenced = referenced_slices(&stack, &pr);
                        let shown = states[cell].try_with_untracked(|s| s.slice).flatten();
                        if let Some(&first) = referenced.first()
                            && shown.is_none_or(|slice| !referenced.contains(&slice))
                        {
                            states[cell].try_update(|s| s.show_slice(first, stack.len()));
                        }
                        return;
                    }
                    sleep(100).await;
                }
            });
        }
    };
    let choose_presentation =
        Callback::new(move |(cell, sop): (usize, Option<String>)| choose_presentation(cell, sop));
    // A report replaces the report shown, else fills an empty cell; in a
    // single cell showing an image it goes next to the image.
    // Shows `target` in `cell` like `assign`, but the cell's dose and PET
    // follow it there when it is in their frame of reference (and overlaps
    // them): structures opened over a dose fused on another series of the
    // same frame of reference are shown with the dose.
    let assign_keeping_overlays = {
        let store_for = store_for.clone();
        move |cell: usize, target: String| {
            let carried_dose = dose[cell].get_untracked();
            let carried_pet = pet[cell].get_untracked();
            assign(cell, target.clone());
            let dropped_dose = carried_dose.filter(|_| dose[cell].with_untracked(Option::is_none));
            let dropped_pet = carried_pet.filter(|_| pet[cell].with_untracked(Option::is_none));
            if dropped_dose.is_none() && dropped_pet.is_none() {
                return;
            }
            let Some(candidate) =
                series.with_untracked(|list| list.iter().find(|s| s.series_uid == target).cloned())
            else {
                return;
            };
            let store_for = store_for.clone();
            leptos::task::spawn_local(async move {
                let Ok(base_stack) = wait_stack(&store_for(&target)).await else {
                    return;
                };
                let fits = |overlay: &ImageStack| {
                    let list = [BaseCandidate {
                        series_uid: &candidate.series_uid,
                        modality: &candidate.modality,
                        series_number: candidate.series_number,
                        stack: &base_stack,
                    }];
                    choose_base(overlay, &list, &[]).is_ok()
                };
                // Still showing `target`, with no overlay put there meanwhile.
                let shows_target = || {
                    assignments.try_with_untracked(|a| a[cell].as_deref() == Some(target.as_str()))
                        == Some(true)
                };
                if let Some(d) = dropped_dose
                    && let Ok(stack) = wait_stack(&store_for(&d.dose_series)).await
                    && fits(&stack)
                    && shows_target()
                    && dose[cell].try_with_untracked(Option::is_none) == Some(true)
                {
                    dose[cell].try_set(Some(d.rebased(&target)));
                }
                if let Some(p) = dropped_pet
                    && let Ok(stack) = wait_stack(&store_for(&p.pet_series)).await
                    && fits(&stack)
                    && shows_target()
                    && pet[cell].try_with_untracked(Option::is_none) == Some(true)
                {
                    pet[cell].try_set(Some(p.rebased(&target)));
                }
            });
        }
    };
    // A PET series in `cell`: fused onto the anatomical series of its frame
    // of reference (the one the cell shows first), else shown alone. A 3D
    // cell keeps its 3D for a PET fused onto its CT (same frame of
    // reference, overlapping it); any other goes to 2D as in any cell.
    let open_pet_series = {
        let (client, store_for) = (client.clone(), store_for.clone());
        let assign_keeping_overlays = assign_keeping_overlays.clone();
        move |cell: usize, pet_uid: String| {
            let assign_keeping_overlays = assign_keeping_overlays.clone();
            panel_tab.set(PanelTab::Pet);
            let before = assignments.with_untracked(|a| a[cell].clone());
            let preferred = before.as_deref().map(|uid| cell_source(uid).to_owned());
            let shown_3d = before.as_deref().and_then(vrt_base).map(str::to_owned);
            let candidates: Vec<SeriesSummary> = series.with_untracked(|list| {
                list.iter()
                    .filter(|s| is_image_series(s) && !is_pet_series(s) && !is_dose_series(s))
                    .cloned()
                    .collect()
            });
            let client = client.clone();
            let own = studies.sibling_series(&pet_uid);
            let pet_store = store_for(&pet_uid);
            leptos::task::spawn_local(async move {
                let pet_stack = match wait_stack(&pet_store).await {
                    Ok(stack) => stack,
                    Err(e) => {
                        pet_status
                            .try_set(Some((cell, trf("TEP indisponible : {e}", &[("e", e)]))));
                        return;
                    }
                };
                let stacks = candidate_stacks(&client, &candidates).await;
                // The cell was given something else meanwhile, or is gone.
                if assignments.try_with_untracked(|a| a[cell].clone()) != Some(before) {
                    return;
                }
                let own: Vec<&str> = own.iter().map(String::as_str).collect();
                match open_pet(
                    &pet_stack,
                    &base_candidates(&stacks),
                    preferred.as_deref(),
                    &own,
                ) {
                    PetOpening::Fuse { base } if shown_3d.as_deref() == Some(base.as_str()) => {
                        // The 3D of the CT it fuses onto stays: only its
                        // functional overlay changes (its dose removed, said).
                        put_pet_3d(cell, Some(PetDisplay::fusion(&pet_uid, &base)));
                        if pet_status
                            .try_with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell))
                            == Some(true)
                        {
                            pet_status.try_set(None);
                        }
                        active.try_set(cell);
                    }
                    PetOpening::Fuse { base } => {
                        // The cell's dose follows onto that series when it fits there.
                        assign_keeping_overlays(cell, base.clone());
                        pet[cell].try_set(Some(PetDisplay::fusion(&pet_uid, &base)));
                    }
                    PetOpening::Alone { reason } => {
                        assign(cell, pet_uid.clone());
                        pet[cell].try_set(Some(PetDisplay::alone(&pet_uid, None)));
                        pet_status.try_set(Some((cell, reason)));
                    }
                }
            });
        }
    };
    // Shows, in `cell`, the image of the series the PET `pet_uid` is fused onto passing
    // nearest `point`, or puts the crosshair on it in an MPR plane of that series (waits
    // up to 10 s for the fusion, chosen asynchronously); a 3D cell is left as it is.
    let show_point_under_pet = {
        let store_for = store_for.clone();
        move |cell: usize, pet_uid: &str, point: Vec3| {
            let store_for = store_for.clone();
            let pet_uid = pet_uid.to_owned();
            async move {
                for _ in 0..100 {
                    let base = pet[cell]
                        .try_with_untracked(|d| {
                            d.as_ref()
                                .filter(|d| d.mode == PetMode::Fusion && d.pet_series == pet_uid)
                                .and_then(|d| {
                                    d.base
                                        .as_deref()
                                        .map(|b| crate::fusion::mpr_source(b).to_owned())
                                })
                        })
                        .flatten();
                    let shows = assignments
                        .try_with_untracked(|a| a[cell].clone())
                        .flatten();
                    if let (Some(base), Some(shows)) = (base, shows) {
                        if shows == base {
                            let base_store = store_for(&base);
                            if let Ok(stack) = wait_stack(&base_store).await
                                && let Some(normal) = stack.plane(0).map(|p| p.normal())
                                && let Some(i) = nearest_parallel_slice(&stack, normal, point)
                            {
                                states[cell].try_update(|s| s.show_slice(i, stack.len()));
                            }
                            return;
                        }
                        if shows.starts_with("mpr:") && crate::fusion::mpr_source(&shows) == base {
                            crosshair.try_set(Some(Crosshair::on(&store_for(&base), point)));
                            return;
                        }
                        if vrt_base(&shows) == Some(base.as_str()) {
                            return;
                        }
                    }
                    sleep(100).await;
                }
            }
        }
    };
    // RT Structure Sets: decoded once per instance, drawn on their referenced
    // series in every cell showing it or one of its MPR planes.
    let structure_sets = StructureSets::new();
    // Outcome of the last load, in the « RT Struct » tab.
    let rt_panel_status = RwSignal::new(None::<Result<String, String>>);
    let rt_clicks = StoredValue::new(0u64);
    // Opens RTSTRUCT series `rt_series` in `cell`: instance `sop` (else the
    // newest), its referenced series shown there (kept if the cell shows it
    // or one of its MPR planes); `to_middle`: then the middle of its
    // structures (double-click, drop), else the view is kept (« Charger »).
    // `load_rtstruct` gives the structure set once read (`None` on failure,
    // the message shown), `open_rtstruct` also shows the « RT Struct » tab.
    let load_rtstruct = {
        let (client, store_for, owner) = (client.clone(), store_for.clone(), owner.clone());
        let assign_keeping_overlays = assign_keeping_overlays.clone();
        let open_pet_series = open_pet_series.clone();
        let show_point_under_pet = show_point_under_pet.clone();
        move |cell: usize, rt_series: String, sop: Option<String>, to_middle: bool| {
            let (client, store_for, owner) = (client.clone(), store_for.clone(), owner.clone());
            // Read in its own study, drawn on a series of that study.
            let study_uid = studies.study_of(&rt_series);
            let assign_keeping_overlays = assign_keeping_overlays.clone();
            let open_pet_series = open_pet_series.clone();
            let show_point_under_pet = show_point_under_pet.clone();
            rt_clicks.update_value(|n| *n += 1);
            let generation = rt_clicks.get_value();
            if rt_status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
                rt_status.set(None);
            }
            let fail = move |text: String| -> Option<StructureSet> {
                rt_status.try_set(Some((cell, text.clone())));
                rt_panel_status.try_set(Some(Err(text)));
                None
            };
            async move {
                let Some(study_uid) = study_uid else {
                    return fail(tr("série absente des études ouvertes").to_owned());
                };
                let instances = match crate::sr_documents::with_retries(|| {
                    client.search_instances(&study_uid, &rt_series, INSTANCE_FIELDS)
                })
                .await
                {
                    Ok(list) => order_instances(&list),
                    Err(e) => {
                        return fail(trf(
                            "Instances du RTSTRUCT indisponibles : {e}",
                            &[("e", e.to_string())],
                        ));
                    }
                };
                let Some(sop) = sop.or_else(|| instances.first().map(|i| i.sop_uid.clone())) else {
                    return fail(tr("Série RTSTRUCT vide").to_owned());
                };
                let set = match structure_sets.get(&sop) {
                    Some(set) => set,
                    None => {
                        let bytes = match crate::sr_documents::with_retries(|| {
                            client.retrieve_instance(&study_uid, &rt_series, &sop)
                        })
                        .await
                        {
                            Ok(bytes) => bytes,
                            Err(e) => {
                                return fail(trf(
                                    "RTSTRUCT indisponible : {e}",
                                    &[("e", e.to_string())],
                                ));
                            }
                        };
                        let rt = match decode_rtstruct(&bytes) {
                            Ok(rt) => rt,
                            Err(e) => {
                                return fail(trf(
                                    "RTSTRUCT illisible : {e}",
                                    &[("e", e.to_string())],
                                ));
                            }
                        };
                        let images = series.try_with_untracked(|list| {
                            list.iter()
                                .filter(|s| is_image_series(s) && s.study_uid == study_uid)
                                .cloned()
                                .collect::<Vec<_>>()
                        })?;
                        // A series it names, else one holding its images or in
                        // its frame of reference (the stacks are those of the
                        // thumbnails).
                        let named = rt
                            .referenced_series
                            .iter()
                            .find(|uid| images.iter().any(|s| &s.series_uid == *uid))
                            .cloned();
                        let reference = match named {
                            Some(uid) => uid,
                            None => {
                                let mut candidates = Vec::new();
                                let mut stacks = Vec::new();
                                for s in &images {
                                    if let Ok(stack) = crate::data::series_stack(
                                        &client,
                                        &study_uid,
                                        &s.series_uid,
                                    )
                                    .await
                                    {
                                        candidates.push(RefCandidate {
                                            series_uid: s.series_uid.clone(),
                                            modality: s.modality.clone(),
                                            series_number: s.series_number,
                                            frame_of_reference_uid: stack
                                                .instances
                                                .first()
                                                .and_then(|m| m.frame_of_reference_uid.clone()),
                                            images: stack.len(),
                                        });
                                        stacks.push((s.series_uid.clone(), stack));
                                    }
                                }
                                let contains = |series: &str, sop: &str| {
                                    stacks.iter().any(|(uid, stack)| {
                                        uid == series
                                            && stack
                                                .instances
                                                .iter()
                                                .any(|m| m.sop_instance_uid == sop)
                                    })
                                };
                                match reference_series(&rt, &candidates, contains) {
                                    Ok(uid) => uid,
                                    Err(e) => return fail(tr(e.message()).to_owned()),
                                }
                            }
                        };
                        let store = store_for(&reference);
                        let stack = match wait_stack(&store).await {
                            Ok(stack) => stack,
                            Err(e) => return fail(e),
                        };
                        let geometry = StructureGeometry::build(&rt, &geometry_reference(&stack));
                        let drawn = geometry
                            .rois
                            .iter()
                            .filter(|r| r.status == oxideviewer_core::rtstruct::RoiStatus::Shown)
                            .count();
                        let set = owner.with(|| StructureSet {
                            sop_uid: rt.sop_uid.clone(),
                            rt_series_uid: rt_series.clone(),
                            referenced_series: reference,
                            header: Arc::new(rt.without_contours()),
                            geometry: Arc::new(geometry),
                            instances: Arc::new(instances),
                            hidden: RwSignal::new(Default::default()),
                            selected: RwSignal::new(None),
                        });
                        structure_sets.sets().try_with_untracked(|_| ())?;
                        structure_sets.insert(set.clone());
                        let name = match set.header.title() {
                            "" => tr("Structure set").to_owned(),
                            title => title.to_owned(),
                        };
                        rt_panel_status.try_set(Some(Ok(trf(
                            "Structures chargées : « {name} », {n} structure(s) affichable(s) sur {total}.",
                            &[
                                ("name", name),
                                ("n", drawn.to_string()),
                                ("total", set.geometry.rois.len().to_string()),
                            ],
                        ))));
                        set
                    }
                };
                // Shows its series and, if asked, the middle of its structures;
                // the 3D of its series stays as it is, its structures drawn
                // there as surfaces (no middle, the camera unmoved: the
                // target buttons recentre it).
                async {
                    if rt_clicks.try_get_value() != Some(generation) {
                        return;
                    }
                    let reference = set.referenced_series.clone();
                    let Some(shows) = assignments.try_with_untracked(|a| a[cell].clone()) else {
                        return;
                    };
                    if keeps_3d_for(&reference, shows.as_deref()) {
                        return;
                    }
                    // Made on a PET: the PET fused onto the CT of its frame of
                    // reference as its card would (unless the cell fuses it
                    // already), the structures drawn over both and the cell's
                    // dose kept; a 3D cell keeps its 3D.
                    if is_pet_uid(&reference) {
                        let fused_here = pet[cell].try_with_untracked(|d| {
                            d.as_ref().is_some_and(|d| {
                                d.mode == PetMode::Fusion && d.pet_series == reference
                            })
                        }) == Some(true);
                        if !fused_here {
                            // The tab shown stays in front of the PET's settings.
                            let tab = panel_tab.try_get_untracked();
                            open_pet_series(cell, reference.clone());
                            if let Some(tab) = tab {
                                panel_tab.try_set(tab);
                            }
                        }
                        if let Some((point, _)) = set.middle_point().filter(|_| to_middle) {
                            show_point_under_pet(cell, &reference, point).await;
                        }
                        return;
                    }
                    let on_plane = shows.as_deref().is_some_and(|uid| {
                        uid.starts_with("mpr:") && crate::fusion::mpr_source(uid) == reference
                    });
                    if !on_plane {
                        assign_keeping_overlays(cell, reference.clone());
                    }
                    if !to_middle {
                        return;
                    }
                    let Some((point, normal)) = set.middle_point() else {
                        return;
                    };
                    if on_plane {
                        crosshair.try_set(Some(Crosshair::on(&store_for(&reference), point)));
                        return;
                    }
                    let Ok(stack) = wait_stack(&store_for(&reference)).await else {
                        return;
                    };
                    if rt_clicks.try_get_value() != Some(generation)
                        || assignments
                            .try_with_untracked(|a| a[cell].as_deref() == Some(reference.as_str()))
                            != Some(true)
                    {
                        return;
                    }
                    if let Some(slice) = nearest_parallel_slice(&stack, normal, point) {
                        states[cell].try_update(|s| s.show_slice(slice, stack.len()));
                    }
                }
                .await;
                Some(set)
            }
        }
    };
    let open_rtstruct = {
        let load_rtstruct = load_rtstruct.clone();
        move |cell: usize, rt_series: String, sop: Option<String>, to_middle: bool| {
            panel_tab.set(PanelTab::RtStruct);
            let load = load_rtstruct(cell, rt_series, sop, to_middle);
            leptos::task::spawn_local(async move {
                load.await;
            });
        }
    };
    // An RT Dose series in `cell`: overlaid on the anatomical series of its
    // frame of reference (the cell's, else the referenced series of a loaded
    // structure set, else the best one), else shown alone. A 3D cell keeps
    // its 3D for a dose overlaid on its CT (same frame of reference,
    // overlapping it: its CT is preferred), drawn as isosurfaces in place of
    // its PET; any other goes to 2D as in any cell.
    let open_dose_series = {
        let (client, store_for) = (client.clone(), store_for.clone());
        move |cell: usize, dose_uid: String| {
            panel_tab.set(PanelTab::Dose);
            let before = assignments.with_untracked(|a| a[cell].clone());
            let shown_3d = before.as_deref().and_then(vrt_base).map(str::to_owned);
            let mut preferred: Vec<String> = before
                .as_deref()
                .map(|uid| cell_source(uid).to_owned())
                .into_iter()
                .collect();
            structure_sets.sets().with_untracked(|sets| {
                preferred.extend(sets.iter().map(|s| s.referenced_series.clone()));
            });
            let candidates: Vec<SeriesSummary> = series.with_untracked(|list| {
                list.iter()
                    .filter(|s| is_image_series(s) && !is_pet_series(s) && !is_dose_series(s))
                    .cloned()
                    .collect()
            });
            let client = client.clone();
            let own = studies.sibling_series(&dose_uid);
            let dose_store = store_for(&dose_uid);
            leptos::task::spawn_local(async move {
                let dose_stack = match wait_stack(&dose_store).await {
                    Ok(stack) => stack,
                    Err(e) => {
                        dose_status
                            .try_set(Some((cell, trf("Dose indisponible : {e}", &[("e", e)]))));
                        return;
                    }
                };
                let stacks = candidate_stacks(&client, &candidates).await;
                if assignments.try_with_untracked(|a| a[cell].clone()) != Some(before) {
                    return;
                }
                let list: Vec<BaseCandidate> = stacks
                    .iter()
                    .map(|(s, stack)| BaseCandidate {
                        series_uid: &s.series_uid,
                        modality: &s.modality,
                        series_number: s.series_number,
                        stack,
                    })
                    .collect();
                let preferred: Vec<&str> = preferred.iter().map(String::as_str).collect();
                let own: Vec<&str> = own.iter().map(String::as_str).collect();
                match open_dose(&dose_stack, &list, &preferred, &own) {
                    Some(DoseOpening::Fuse { base, instance })
                        if shown_3d.as_deref() == Some(base.as_str()) =>
                    {
                        // The 3D of the CT it overlays stays: only its
                        // functional overlay changes (its PET removed, said).
                        let display = DoseDisplay::fusion(&dose_uid, &instance, &base);
                        put_dose_3d(cell, vrt_dose_kept(Some(&display), &base));
                        if dose_status
                            .try_with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell))
                            == Some(true)
                        {
                            dose_status.try_set(None);
                        }
                        active.try_set(cell);
                    }
                    Some(DoseOpening::Fuse { base, instance }) => {
                        assign(cell, base.clone());
                        dose[cell].try_set(Some(DoseDisplay::fusion(&dose_uid, &instance, &base)));
                    }
                    Some(DoseOpening::Alone { instance, reason }) => {
                        assign(cell, dose_uid.clone());
                        dose[cell].try_set(Some(DoseDisplay::alone(&dose_uid, &instance)));
                        dose_status.try_set(Some((cell, reason)));
                    }
                    None => {
                        dose_status.try_set(Some((cell, tr("Série RTDOSE sans dose").to_owned())));
                    }
                }
            });
        }
    };
    // RT Plans read so far, and the outcome of the last reading.
    let plans = Plans::new();
    let plan_status = RwSignal::new(None::<Result<String, String>>);
    // Reads plan `sop` of RTPLAN series `plan_series` (else its newest
    // instance; once): `load_plan` gives it once read (`None` on failure,
    // the message shown), `open_plan` also shows it in the « Plan » tab.
    let load_plan = {
        let (client, owner) = (client.clone(), owner.clone());
        move |plan_series: String, sop: Option<String>| {
            let (client, owner) = (client.clone(), owner.clone());
            // Read in its own study.
            let study_uid = studies.study_of(&plan_series);
            async move {
                let fail = move |text: String| -> Option<LoadedPlan> {
                    plan_status.try_set(Some(Err(text)));
                    None
                };
                let Some(study_uid) = study_uid else {
                    return fail(tr("série absente des études ouvertes").to_owned());
                };
                let sop = match sop {
                    Some(sop) => sop,
                    None => {
                        let instances = match crate::sr_documents::with_retries(|| {
                            client.search_instances(&study_uid, &plan_series, INSTANCE_FIELDS)
                        })
                        .await
                        {
                            Ok(list) => order_instances(&list),
                            Err(e) => {
                                return fail(trf(
                                    "Instances du RTPLAN indisponibles : {e}",
                                    &[("e", e.to_string())],
                                ));
                            }
                        };
                        let Some(sop) = instances.first().map(|i| i.sop_uid.clone()) else {
                            return fail(tr("Série RTPLAN vide").to_owned());
                        };
                        sop
                    }
                };
                if let Some(loaded) = plans.get(&sop) {
                    return Some(loaded);
                }
                let bytes = match crate::sr_documents::with_retries(|| {
                    client.retrieve_instance(&study_uid, &plan_series, &sop)
                })
                .await
                {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        return fail(trf("RTPLAN indisponible : {e}", &[("e", e.to_string())]));
                    }
                };
                let plan = match oxideviewer_core::rtplan::decode_rtplan(&bytes) {
                    Ok(plan) => plan,
                    Err(e) => {
                        return fail(trf("RTPLAN illisible : {e}", &[("e", e.to_string())]));
                    }
                };
                let text = trf(
                    "Plan lu : « {name} », {n} faisceau(x).",
                    &[
                        ("name", plan.display_label()),
                        ("n", plan.beams.len().to_string()),
                    ],
                );
                let envelopes = crate::plans::envelopes(&plan);
                let loaded = owner.with(|| LoadedPlan {
                    sop_uid: sop,
                    series_uid: plan_series,
                    plan: Arc::new(plan),
                    shown: RwSignal::new(true),
                    hidden_beams: RwSignal::new(Vec::new()),
                    envelopes,
                });
                plans.list().try_with_untracked(|_| ())?;
                plans.insert(loaded.clone());
                plan_status.try_set(Some(Ok(text)));
                Some(loaded)
            }
        }
    };
    // Opening a series loads what it refers to, then what that refers to
    // (the parents of the series tree, `series_tree`): a report (SR) what it
    // is about (`sr_links::report_follow`: a SEG, which brings its series, or
    // images), a plan its structure set (by SOP), which brings its CT. A SEG,
    // an RTSTRUCT, a PR, a PET or a dose already bring their series. Set
    // further down, where what they need is defined.
    let follow_report = StoredValue::new(None::<Callback<String>>);
    let plan_structures = StoredValue::new(None::<Callback<String>>);
    let open_plan = {
        let load_plan = load_plan.clone();
        move |plan_series: String| {
            panel_tab.set(PanelTab::Plan);
            panel_collapsed.set(false);
            let load = load_plan(plan_series, None);
            leptos::task::spawn_local(async move {
                // Its structure set, unless loaded already, then its CT.
                let set = load
                    .await
                    .and_then(|p| p.plan.referenced_structure_set.clone());
                if let Some(set) = set.filter(|sop| structure_sets.get(sop).is_none())
                    && let Some(Some(load)) = plan_structures.try_get_value()
                {
                    load.run(set);
                }
            });
        }
    };
    let on_open = Callback::new({
        let open_plan = open_plan.clone();
        let open_rtstruct = open_rtstruct.clone();
        let open_presentation = open_presentation.clone();
        let open_pet_series = open_pet_series.clone();
        let open_dose_series = open_dose_series.clone();
        move |series_uid: String| {
            let active_cell = active.get_untracked();
            if is_dose_uid(&series_uid) {
                open_dose_series(active_cell, series_uid);
                return;
            }
            if is_rt_uid(&series_uid) {
                open_rtstruct(active_cell, series_uid, None, true);
                return;
            }
            if is_plan_uid(&series_uid) {
                open_plan(series_uid);
                return;
            }
            if is_pet_uid(&series_uid) {
                open_pet_series(active_cell, series_uid);
                return;
            }
            if is_pr_uid(&series_uid) {
                open_presentation(active_cell, series_uid);
                return;
            }
            if !is_document_uid(&series_uid) {
                assign(active_cell, series_uid);
                return;
            }
            let visible = layout.get_untracked().cells();
            let cell = assignments
                .with_untracked(|a| report_cell(a, visible, is_document_uid, active_cell));
            let report = is_report_uid(&series_uid).then(|| series_uid.clone());
            match cell {
                Some(cell) => assign(cell, series_uid),
                None if visible == 1 => {
                    layout.set(LAYOUT_PRESETS[1]);
                    assign(1, series_uid);
                }
                None => assign(active_cell, series_uid),
            }
            if let Some(report) = report
                && let Some(Some(follow)) = follow_report.try_get_value()
            {
                follow.run(report);
            }
        }
    });
    // Last cell made active while showing images (an MPR plane counts): where
    // report links and measurement jumps from a report cell go.
    let last_image_cell = RwSignal::new(None::<usize>);
    Effect::new(move |_| {
        let cell = active.get();
        let image = assignments
            .with(|a| a.get(cell).cloned().flatten())
            .is_some_and(|uid| !no_slices_uid(&uid));
        if image && last_image_cell.get_untracked() != Some(cell) {
            last_image_cell.set(Some(cell));
        }
    });
    // Cell where a report link or a measurement jump shows `series_uid`
    // (`target_cell`). Only reports shown: two cells, and the cell next to the
    // active report.
    let cell_for = move |series_uid: &str| -> usize {
        let visible = layout.get_untracked().cells();
        let found = assignments.with_untracked(|a| {
            target_cell(
                a,
                visible,
                no_slices_uid,
                last_image_cell.get_untracked(),
                series_uid,
            )
        });
        found.unwrap_or_else(|| {
            if visible < 2 {
                layout.set(LAYOUT_PRESETS[1]);
            }
            let active = active.get_untracked();
            (0..visible.max(2)).find(|&c| c != active).unwrap_or(0)
        })
    };
    // Cell where an image series loaded for a report or annotations goes: the
    // active cell, unless it shows a report (its « Charger les mesures » was
    // clicked), which stays and sends the image to the cell `cell_for` picks.
    let image_cell_for = move |series_uid: &str| -> usize {
        let active_cell = active.get_untracked().min(MAX_CELLS - 1);
        let report_active = assignments
            .with_untracked(|a| a[active_cell].clone())
            .is_some_and(|uid| is_document_uid(&uid));
        if report_active {
            cell_for(series_uid)
        } else {
            active_cell
        }
    };
    // The target button of an object of `store`'s series when cell `cell`
    // shows its 3D: the crosshair on `point` (the MPR planes follow) and the
    // camera recentred on it, zoom and rotation kept; the 3D stays (spec
    // « vrt-rt-seg-dose » §8, Décision 14).
    let target_in_3d = move |cell: usize, store: &SeriesStore, point: Vec3| {
        crosshair.set(Some(Crosshair::on(store, point)));
        let mut state = vrt_states[cell].get_untracked();
        if state.as_mut().is_some_and(|s| s.recentre(point)) {
            vrt_states[cell].set(state);
        }
    };
    // Target button of an RT structure: selected and shown; the active cell
    // (or the cell for its series) goes to its middle plane, an MPR plane of
    // its series moves the crosshair to its centre, the 3D of its series is
    // recentred on it.
    let on_show_roi = Callback::new({
        let store_for = store_for.clone();
        let assign_keeping_overlays = assign_keeping_overlays.clone();
        let open_pet_series = open_pet_series.clone();
        let show_point_under_pet = show_point_under_pet.clone();
        move |(sop, roi): (String, i32)| {
            let Some(set) = structure_sets.get(&sop) else {
                return;
            };
            let Some(point) = set.geometry.roi(roi).and_then(|g| g.target_point()) else {
                return;
            };
            set.selected.set(Some(roi));
            set.hidden.update(|h| {
                h.remove(&roi);
            });
            let reference = set.referenced_series.clone();
            let normal = set.geometry.normal.unwrap_or(Vec3::new(0.0, 0.0, 1.0));
            let active_cell = active.get_untracked().min(MAX_CELLS - 1);
            // Made on a PET: shown where the PET is fused (the active cell
            // first), else the PET fused in the active cell as its card would.
            if is_pet_uid(&reference) {
                let base_in = |c: usize| {
                    pet[c].with_untracked(|d| {
                        d.as_ref()
                            .filter(|d| d.mode == PetMode::Fusion && d.pet_series == reference)
                            .and_then(|d| d.base.as_deref())
                            .map(|b| crate::fusion::mpr_source(b).to_owned())
                    })
                };
                let visible = layout.get_untracked().cells();
                let found = std::iter::once(active_cell)
                    .chain(0..visible)
                    .find_map(|c| Some((c, base_in(c)?)));
                let cell = match found {
                    Some((cell, base)) => {
                        let shows = assignments.with_untracked(|a| a[cell].clone());
                        if shows.as_deref().and_then(vrt_base) == Some(base.as_str()) {
                            target_in_3d(cell, &store_for(&base), point);
                            return;
                        }
                        cell
                    }
                    None => {
                        let tab = panel_tab.get_untracked();
                        open_pet_series(active_cell, reference.clone());
                        panel_tab.set(tab);
                        active_cell
                    }
                };
                let show = show_point_under_pet(cell, &reference, point);
                leptos::task::spawn_local(show);
                return;
            }
            let shows = assignments.with_untracked(|a| a[active_cell].clone());
            if shows.as_deref().is_some_and(|uid| {
                uid.starts_with("mpr:") && crate::fusion::mpr_source(uid) == reference
            }) {
                crosshair.set(Some(Crosshair::on(&store_for(&reference), point)));
                return;
            }
            if keeps_3d_for(&reference, shows.as_deref()) {
                target_in_3d(active_cell, &store_for(&reference), point);
                return;
            }
            let cell = if shows.as_deref() == Some(reference.as_str()) {
                active_cell
            } else {
                cell_for(&reference)
            };
            assign_keeping_overlays(cell, reference.clone());
            let store = store_for(&reference);
            leptos::task::spawn_local(async move {
                let Ok(stack) = wait_stack(&store).await else {
                    return;
                };
                if assignments
                    .try_with_untracked(|a| a[cell].as_deref() == Some(reference.as_str()))
                    != Some(true)
                {
                    return;
                }
                if let Some(slice) = nearest_parallel_slice(&stack, normal, point) {
                    states[cell].try_update(|s| s.show_slice(slice, stack.len()));
                }
            });
        }
    });
    // Another instance of a loaded structure set: replaces it, view kept.
    let on_rt_instance = Callback::new({
        let open_rtstruct = open_rtstruct.clone();
        move |(current, sop): (String, String)| {
            if let Some(set) = structure_sets.get(&current) {
                open_rtstruct(
                    active.get_untracked(),
                    set.rt_series_uid.clone(),
                    Some(sop),
                    false,
                );
            }
        }
    });
    // Region of the report link last followed, and the cell it was shown in:
    // cleared by the next link or when that cell shows another series.
    let highlight = RwSignal::new(None::<Highlight>);
    let highlight_cell = StoredValue::new(None::<usize>);
    Effect::new(move |_| {
        let shown = assignments.with(|a| highlight_cell.get_value().and_then(|c| a[c].clone()));
        let stale = highlight.with_untracked(|h| {
            h.as_ref()
                .is_some_and(|h| shown.as_deref() != Some(h.series_uid.as_str()))
        });
        if stale {
            highlight.set(None);
        }
    });

    // Whether a report link can be followed: its series from the report's
    // evidence or from the series loaded so far (tracked: a link becomes
    // followable once its series is loaded). A segment: its SEG series, or
    // the series under a segmentation already loaded from that instance.
    let link_state_of: LinkStateOf = Callback::new({
        let stores = stores.clone();
        move |(report, target): (Arc<SrDocument>, LinkTarget)| -> Option<LinkState> {
            // The series of every open study: a link to another open study
            // is followed, only one to a study not open is « outside ».
            let study = series.with(|list| {
                let uids = |keep: fn(&SeriesSummary) -> bool| {
                    list.iter()
                        .filter(|s| keep(s))
                        .map(|s| s.series_uid.clone())
                        .collect()
                };
                StudySeries {
                    images: uids(is_image_series),
                    segmentations: uids(|s| s.modality.trim() == "SEG"),
                }
            });
            opened.track();
            let loaded: Vec<SeriesStore> = stores
                .borrow()
                .values()
                .filter(|s| s.mpr().is_none())
                .cloned()
                .collect();
            let stack_of = |s: &SeriesStore| s.stack().and_then(Result::ok);
            // The series of the cell a link would use, for 3D points.
            let cell_series = assignments.with(|a| {
                let cell = target_cell(
                    a,
                    layout.get().cells(),
                    no_slices_uid,
                    last_image_cell.get(),
                    "",
                )?;
                a[cell].clone()
            });
            Some(link_state(
                &target,
                &report,
                &study,
                |lookup| match lookup {
                    Lookup::Instance(sop) => loaded
                        .iter()
                        .find(|s| {
                            stack_of(s).is_some_and(|st| {
                                st.instances.iter().any(|m| m.sop_instance_uid == sop)
                            })
                        })
                        .map(|s| s.series_uid().to_owned()),
                    Lookup::FrameOfReference(uid) => {
                        let in_frame = |s: &&SeriesStore| {
                            s.slide_data().is_none()
                                && stack_of(s).is_some_and(|st| {
                                    st.instances
                                        .first()
                                        .and_then(|m| m.frame_of_reference_uid.as_deref())
                                        == Some(uid)
                                })
                        };
                        loaded
                            .iter()
                            .find(|s| Some(s.series_uid()) == cell_series.as_deref())
                            .filter(in_frame)
                            .or_else(|| loaded.iter().find(in_frame))
                            .map(|s| s.series_uid().to_owned())
                    }
                    Lookup::Segmentation(sop) => loaded
                        .iter()
                        .find(|s| {
                            s.segmentations()
                                .iter()
                                .any(|seg| seg.sop_uid().get().as_deref() == Some(sop))
                        })
                        .map(|s| s.series_uid().to_owned()),
                },
            ))
        }
    });
    // Segmentation export to the PACS and loading of existing SEG series.
    let seg_status = RwSignal::new(None::<Result<String, String>>);
    // SEG series being loaded, for their loading bars.
    let seg_loads = SegLoads::new();
    let seg_busy = RwSignal::new(false);
    // Whether measurements are being saved or loaded (`sr_status` below).
    let sr_busy = RwSignal::new(false);
    // « Affiner… » (BF-30): the dialog of the read-only layer it was pressed on, with the
    // store of its series and the descriptions of the source SEG and of that series. The
    // rules and the work are in `seg_derive`; the changes and the comparison of the
    // derived layers are kept up to date by `seg_derive::watch`.
    let derive_dialog = RwSignal::new(None::<(SeriesStore, SegmentationState, String, String)>);
    let described_series = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .find(|s| s.series_uid == uid)
                .map(|s| s.description.trim().to_owned())
                .filter(|d| !d.is_empty())
        })
    };
    let on_derive_seg = Callback::new(move |(store, seg): (SeriesStore, SegmentationState)| {
        let store = store.source_store();
        let source = seg
            .stored_series_untracked()
            .and_then(|uid| described_series(&uid))
            .unwrap_or_else(|| seg.name().get_untracked());
        let target =
            described_series(store.series_uid()).unwrap_or_else(|| store.series_uid().to_owned());
        derive_dialog.set(Some((store, seg, source, target)));
    });
    let derive_blocked = Signal::derive(move || {
        seg_busy
            .get()
            .then(|| tr("Une segmentation se charge : attendre la fin du chargement.").to_owned())
    });
    // The dialog is unmounted once its source layer is gone (removed, its study closed).
    // A study closed releases its stores (`opened`) before their signals: the dialog goes
    // with them at once.
    let derive_source_present = Memo::new(move |_| {
        derive_dialog.with(|d| {
            d.as_ref().is_some_and(|(store, seg, ..)| {
                opened.with(|o| o.contains(store))
                    && !store.is_disposed()
                    && store.try_segmentations().is_some_and(|l| l.contains(seg))
            })
        })
    });
    crate::seg_derive::watch(opened);
    // `load_seg`, once defined below: the source of a derived layer read back from a draft
    // is loaded again (BF-30 decision 11).
    let reload_seg = StoredValue::new(None::<Callback<(String, String)>>);
    // The series of study `study_uid` searched again after a STOW to it and
    // merged into the open studies: the others are left as they are.
    let refresh_series = {
        let client = client.clone();
        move |study_uid: String| {
            let client = client.clone();
            leptos::task::spawn_local(async move {
                if let Ok(list) = client.search_series(&study_uid).await {
                    let mut list = crate::studies::listed_in(&study_uid, list);
                    // The classes already known are kept.
                    crate::studies::keep_known_classes(
                        &studies.series_of_untracked(&study_uid),
                        &mut list,
                    );
                    crate::waveforms::look_up_classes(&client, &mut list).await;
                    studies.merge_series(&study_uid, list);
                }
            });
        }
    };

    // Series of the visible 3D cells whose volume is built: they need no
    // more frames.
    let vrt_built = Memo::new(move |_| {
        let cells = layout.get().cells();
        assignments.with(|a| {
            a.iter()
                .take(cells)
                .flatten()
                .filter_map(|uid| vrt_base(uid))
                .filter(|base| vrt_volumes.state(base).is_some_and(|s| s.ready().is_some()))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
    });
    // Downloads: the series of the active viewport first, then those of the
    // other viewports in order (an MPR plane counts for its source series),
    // then the series shown nowhere now.
    Effect::new({
        let stores = stores.clone();
        move |_| {
            opened.track();
            let cells = layout.get().cells();
            let active = active.get();
            let built = vrt_built.get();
            let stores = stores.borrow();
            let mut priorities = HashMap::<String, DownloadPriority>::new();
            assignments.with(|shown| {
                for (cell, uid) in shown.iter().enumerate().take(cells) {
                    let Some(store) = uid
                        .as_deref()
                        .and_then(|uid| stores.get(vrt_base(uid).unwrap_or(uid)))
                    else {
                        continue;
                    };
                    // A 3D cell downloads its series as the cell's own while
                    // its volume builds. Built, a series larger than the
                    // frame cache counts as hidden: it would otherwise
                    // download again the frames its volume pushed out of the
                    // cache. A series that fits keeps the cell's priority, so
                    // « MPR » opened from the 3D cell gets back any frame
                    // another series evicted (such a series never fits the
                    // MPR budget anyway).
                    if uid
                        .as_deref()
                        .and_then(vrt_base)
                        .is_some_and(|base| built.iter().any(|b| b == base))
                        && store.larger_than_cache()
                    {
                        continue;
                    }
                    let priority = if cell == active {
                        DownloadPriority::Active
                    } else {
                        DownloadPriority::Shown(cell)
                    };
                    priorities
                        .entry(store.source_store().series_uid().to_owned())
                        .and_modify(|p| *p = (*p).min(priority))
                        .or_insert(priority);
                }
            });
            // A fused PET downloads as the cell showing it.
            let displays: Vec<(usize, Option<PetDisplay>)> =
                (0..cells).map(|c| (c, pet[c].get())).collect();
            let refs: Vec<(usize, Option<&PetDisplay>)> =
                displays.iter().map(|(c, d)| (*c, d.as_ref())).collect();
            for (uid, priority) in pet_priorities(&refs, active) {
                priorities
                    .entry(uid)
                    .and_modify(|p| *p = (*p).min(priority))
                    .or_insert(priority);
            }
            // An overlaid dose too.
            for (c, display) in dose.iter().enumerate().take(cells) {
                let Some(uid) = display.with(|d| {
                    d.as_ref()
                        .filter(|d| d.mode == DoseMode::Fusion)
                        .map(|d| d.dose_series.clone())
                }) else {
                    continue;
                };
                let priority = if c == active {
                    DownloadPriority::Active
                } else {
                    DownloadPriority::Shown(c)
                };
                priorities
                    .entry(uid)
                    .and_modify(|p| *p = (*p).min(priority))
                    .or_insert(priority);
            }
            for store in stores.values().filter(|s| s.mpr().is_none()) {
                let priority = priorities.get(store.series_uid()).copied();
                store.set_download_priority(priority.unwrap_or(DownloadPriority::Hidden));
            }
        }
    });

    // Series shown in the visible cells (images, and what is drawn over
    // them), for the outline of their cards.
    let shown_series = Memo::new({
        let stores = stores.clone();
        move |_| {
            opened.track();
            let active = active.get();
            let cells: Vec<(bool, Vec<String>)> = (0..layout.get().cells())
                .map(|c| {
                    let mut list = Vec::new();
                    let Some(uid) = assignments.with(|a| a[c].clone()) else {
                        return (c == active, list);
                    };
                    let source = cell_source(&uid).to_owned();
                    list.push(source.clone());
                    if let Some(d) = pet[c].get().filter(|d| d.visible) {
                        list.push(d.pet_series);
                    }
                    if let Some(d) = dose[c].get().filter(|d| d.visible) {
                        list.push(d.dose_series);
                    }
                    if !uid.starts_with("mpr:")
                        && let Some(summary) = presentations[c]
                            .get()
                            .and_then(|sop| presentation_states.summary(&sop))
                    {
                        list.push(summary.series_uid);
                    }
                    list.extend(
                        structure_sets
                            .for_series(&source)
                            .into_iter()
                            .map(|s| s.rt_series_uid),
                    );
                    let store = stores.borrow().get(&source).cloned();
                    if let Some(store) = store {
                        for seg in store.segmentations() {
                            if seg.shown().get()
                                && let Some(series) = seg.stored_series()
                            {
                                list.push(series);
                            }
                        }
                        if let Some(series) = store.zones().and_then(|z| z.series_uid().get()) {
                            list.push(series);
                        }
                        let frame = store.stack().and_then(Result::ok).and_then(|s| {
                            s.instances
                                .first()
                                .and_then(|m| m.frame_of_reference_uid.clone())
                        });
                        list.extend(plans.shown_series(frame.as_deref()));
                    }
                    (c == active, list)
                })
                .collect();
            crate::components::series_panel::shown_series(
                cells.iter().map(|(a, l)| (*a, l.as_slice())),
            )
        }
    });

    // Store shown in the active viewport.
    let active_store = {
        let store_for = store_for.clone();
        Signal::derive(move || {
            let uid = assignments.with(|a| a[active.get().min(MAX_CELLS - 1)].clone())?;
            if is_document_uid(&uid) {
                return None;
            }
            Some(store_for(&uid))
        })
    };
    // Cell the right panel describes: the active cell, or while a report or
    // a document is active (read, scrolled, its links followed), the image
    // cell its links go to, so that the segmentations, structures, PET and
    // dose of the images stay listed.
    let panel_cell = Memo::new(move |_| {
        let cell = active.get().min(MAX_CELLS - 1);
        let visible = layout.get().cells();
        assignments
            .with(|a| panel_cell_of(a, visible, cell, last_image_cell.get(), is_document_uid))
    });
    // Store shown in the cell the right panel describes.
    let panel_store = {
        let store_for = store_for.clone();
        Signal::derive(move || {
            let uid = assignments.with(|a| a[panel_cell.get()].clone())?;
            if is_document_uid(&uid) {
                return None;
            }
            Some(store_for(&uid))
        })
    };
    // The PET fused in the panel's cell, when it holds segmentations (a SEG made on the PET,
    // drawn over the series the PET is fused onto): listed in the Segmentation tab too.
    let panel_pet_store = {
        let stores = stores.clone();
        Signal::derive(move || {
            let cell = panel_cell.get();
            let uid = pet[cell].with(|d| {
                d.as_ref()
                    .filter(|d| d.mode == PetMode::Fusion)
                    .map(|d| d.pet_series.clone())
            })?;
            opened.track();
            let store = stores.borrow().get(&uid).cloned()?;
            (!store.segmentations().is_empty()).then_some(store)
        })
    };
    // The PET whose segments' activity the Segmentation tab gives: the one fused in the
    // panel's cell, else the PET the cell shows (or one of its MPR planes), with a
    // segmentation; and what the reader set for the dose estimate.
    let activity_store = Signal::derive(move || {
        panel_pet_store.get().or_else(|| {
            panel_store
                .get()
                .map(|s| s.source_store())
                .filter(|s| is_pet_uid(s.series_uid()) && !s.segmentations().is_empty())
        })
    });
    let dosimetry_settings = RwSignal::new(crate::pet_activity::DosimetrySettings::default());
    // Modality of the series shown in the panel's cell (of the acquired
    // series for an MPR plane); empty when unknown. The segmentation
    // workflows are offered by modality.
    let panel_modality = Memo::new(move |_| {
        let uid =
            panel_store.with(|s| s.as_ref().map(|s| s.source_store().series_uid().to_owned()));
        uid.and_then(|uid| {
            series.with(|list| {
                list.iter()
                    .find(|s| s.series_uid == uid)
                    .map(|s| s.modality.trim().to_owned())
            })
        })
        .unwrap_or_default()
    });

    // Author of the reports and creator of the segmentations (the signed-in
    // user, if any).
    let author = use_context::<CurrentUser>().unwrap_or_default();
    // Segmentation workflows offered (configured, imported in this browser,
    // free) and the one followed: the tools are hidden until one is started.
    let report_settings = use_context::<ReportSettings>().unwrap_or_default();
    // Saving files (a segmentation, a slide's annotations, a document) is allowed.
    let allow_download = report_settings.allow_download;
    let workflows = RwSignal::new(workflows::available(
        &report_settings.workflows,
        workflows::load_imported(),
    ));

    // Reading draft (BF-19): what is not stored on the PACS is kept in this
    // browser and offered back by a banner when the study opens again.
    // Nothing is written while the banner waits for an answer (nor while
    // the lookup runs, nor during a restore), so the draft offered is never
    // overwritten unseen.
    // Workflow followed for the series other than slides (CT, MR…), and the
    // one followed for slides: each kind has its own.
    let workflow = RwSignal::new(None::<Workflow>);
    let slide_workflow = RwSignal::new(None::<Workflow>);
    let drafts_on = report_settings.drafts;
    // One draft per open study (BF-06 decision 8), one banner and one answer
    // for all.
    let draft = DraftSession {
        user: StoredValue::new(author.id.clone()),
        drafted: StoredValue::new(studies.uids_untracked()),
        studies,
        opened,
        annotations,
        key_images,
        banner: RwSignal::new(if drafts_on {
            BannerState::Pending
        } else {
            BannerState::None
        }),
        // Every study of the address waits until its draft is looked up.
        waiting: StoredValue::new(if drafts_on {
            Unanswered::of(&studies.uids_untracked())
        } else {
            Unanswered::default()
        }),
        saved_at: RwSignal::new(None),
        cleared_at: RwSignal::new(None),
        stored: StoredValue::new(BTreeSet::new()),
        cache: StoredValue::new(SliceCache::default()),
        cached: StoredValue::new(Vec::new()),
        latest: StoredValue::new(0),
        status: RwSignal::new(None),
        workflow,
    };
    // The lookup is over (always, without drafts).
    let draft_checked = RwSignal::new(!drafts_on);
    // Each study's draft found (name, summary), the current first.
    let draft_summary = RwSignal::new(None::<Vec<(String, DraftSummary)>>);
    let draft_payload = StoredValue::new(None::<Vec<DraftPayload>>);
    // The studies whose drafts the banner offers (« Ignorer » removes those).
    let draft_offered = StoredValue::new(Vec::<String>::new());
    let draft_rejected = RwSignal::new(None::<String>);
    // Whether the reader answered the banner once (`Answered` rather than
    // `None` once nothing waits).
    let draft_answered = StoredValue::new(false);
    // The banner after a lookup, an answer or a study closed: pending while
    // some study's draft waits for its answer.
    let settle_banner = move || {
        if let Some(state) = draft
            .waiting
            .try_with_value(|w| w.banner(draft_answered.try_get_value().unwrap_or(false)))
        {
            draft.banner.try_set(state);
        }
    };
    if drafts_on {
        leptos::task::spawn_local(async move {
            let _ = idb::purge(js_sys::Date::now()).await;
            let Some(open) = draft.drafted.try_get_value() else {
                return;
            };
            let mut found = Vec::new();
            let mut without = Vec::new();
            for study in open {
                if draft.key_of(&study).is_none() {
                    return;
                }
                match draft.find(&study).await {
                    Some(p) => found.push((study, p)),
                    None => without.push(study),
                }
            }
            // Studies closed meanwhile are no longer offered.
            found.retain(|(study, _)| studies.is_open_untracked(study));
            // Before the drafts a prior opened meanwhile may offer already
            // (`offer_draft`): theirs are kept, these go first.
            if !found.is_empty() {
                let entries: Vec<_> = found
                    .iter()
                    .map(|(study, p)| {
                        (
                            crate::studies::capitalized(&studies.name_of(study)),
                            drafts::summary(&p.record),
                        )
                    })
                    .collect();
                let uids: Vec<String> = found.iter().map(|(s, _)| s.clone()).collect();
                let payloads: Vec<DraftPayload> = found.into_iter().map(|(_, p)| p).collect();
                draft_summary.try_update(|s| {
                    let later = s.take().unwrap_or_default();
                    *s = Some(entries.into_iter().chain(later).collect());
                });
                draft_offered.try_update_value(|o| {
                    let later = std::mem::take(o);
                    *o = uids.into_iter().chain(later).collect();
                });
                draft_payload.try_update_value(|p| {
                    let later = p.take().unwrap_or_default();
                    *p = Some(payloads.into_iter().chain(later).collect());
                });
            }
            // Found without a draft: written from now on.
            draft.waiting.try_update_value(|w| w.answer(&without));
            settle_banner();
            draft_checked.try_set(true);
        });
        // What the draft would hold: rerun at the end of a stroke, a change of
        // segments, answers or name, a store, a measurement.
        let signature = Memo::new(move |_| {
            let layers: Vec<_> = opened.with(|list| {
                list.iter()
                    .flat_map(|s| s.segmentations())
                    .map(|seg| {
                        (
                            seg.id(),
                            seg.settled(),
                            seg.map_generation(),
                            seg.saved_generation(),
                            seg.read_only().get(),
                            seg.name().get(),
                            seg.segments().get(),
                            seg.answers().get(),
                            seg.lung_rads().get(),
                            seg.no_segment().get(),
                        )
                    })
                    .collect()
            });
            (
                layers,
                annotations.unsaved(),
                key_images.version(),
                key_images.description.get(),
            )
        });
        // Written `DRAFT_DEBOUNCE_MS` after the last change; removed at once
        // when nothing is left to store.
        let generation = StoredValue::new(0u64);
        Effect::new(move |_| {
            // Read, not `track`ed: a memo only computes (and finds its
            // sources) when its value is read.
            signature.with(|_| ());
            draft.banner.track();
            let mine = generation.get_value() + 1;
            generation.set_value(mine);
            let delay = if draft.has_unsaved_work() {
                DRAFT_DEBOUNCE_MS
            } else {
                0
            };
            leptos::task::spawn_local(async move {
                sleep(delay).await;
                if generation.try_get_value() == Some(mine) {
                    draft.save().await;
                }
            });
        });
    }
    // « Reprendre »: each layer goes onto its series once its stack is
    // known, if the series still has the images it was drawn on; the
    // measurements are added. The banner stays pending (no write) until done.
    let on_draft_restore = Callback::new({
        let store_for = store_for.clone();
        move |()| {
            let Some(payloads) = draft_payload.try_update_value(Option::take).flatten() else {
                return;
            };
            let answered = draft_offered
                .try_update_value(std::mem::take)
                .unwrap_or_default();
            draft_summary.set(None);
            for payload in &payloads {
                for a in payload.record.annotations.iter().cloned() {
                    annotations.add(a);
                }
                // Unsaved key images come back unsaved (`add_all`, never `toggle`,
                // which would unmark one already there), with their description
                // unless the reader has typed another since.
                key_images.add_all(payload.key_images());
                if !payload.record.key_description.is_empty()
                    && key_images.description.get_untracked().trim().is_empty()
                {
                    key_images
                        .description
                        .set(payload.record.key_description.clone());
                }
            }
            let stores: Vec<Vec<Option<SeriesStore>>> = payloads
                .iter()
                .map(|payload| {
                    payload
                        .record
                        .layers
                        .iter()
                        .map(|l| is_image_uid(&l.series_uid).then(|| store_for(&l.series_uid)))
                        .collect()
                })
                .collect();
            leptos::task::spawn_local(async move {
                let (mut geometry, mut unreadable) = (0, 0);
                // The derived layers restored, and their sources.
                let mut derived = Vec::new();
                for (payload, stores) in payloads.iter().zip(stores) {
                    for (index, store) in stores.into_iter().enumerate() {
                        let Some(store) = store else {
                            geometry += 1;
                            continue;
                        };
                        let current = wait_stack(&store).await.ok().and_then(|stack| {
                            let pixel = stack.instances.first()?.pixel.as_ref()?;
                            let (cols, rows) =
                                (usize::from(pixel.columns), usize::from(pixel.rows));
                            Some(geometry_of(&stack, cols, rows))
                        });
                        if draft.banner.try_get_untracked().is_none() {
                            return;
                        }
                        let Some(current) = current else {
                            geometry += 1;
                            continue;
                        };
                        match restore_layer(payload, index, &current) {
                            Restore::Layer { draft: i, labelmap } => {
                                let layer = &payload.record.layers[i];
                                match layer_for_restore(&store, &layer.name) {
                                    Some(seg) => {
                                        seg.restore_from_draft(layer, labelmap);
                                        store.edit_segmentation(&seg);
                                        if let Some(source) = untrack(|| seg.derived())
                                            .filter(|in_place| !in_place)
                                            .and_then(|_| seg.derived_source())
                                        {
                                            derived.push((store.clone(), seg, source));
                                        }
                                    }
                                    None => geometry += 1,
                                }
                            }
                            Restore::Rejected {
                                reason: RejectReason::Geometry,
                                ..
                            } => geometry += 1,
                            Restore::Rejected { .. } => unreadable += 1,
                        }
                    }
                }
                draft_rejected.try_set(rejected_text(geometry, unreadable));
                // The source of each derived layer, in outline under it (BF-30 decision 11).
                let lost = crate::seg_derive::restore_sources(
                    derived,
                    |uid| series.with_untracked(|l| l.iter().any(|s| s.series_uid == uid)),
                    |series, sop| {
                        if let Some(Some(reload)) = reload_seg.try_get_value() {
                            reload.run((series, sop));
                        }
                    },
                );
                if lost > 0 {
                    seg_status.try_set(Some(Err(trf(
                        "Source introuvable dans l'étude pour {n} segmentation(s) affinée(s) : comparaison indisponible.",
                        &[("n", lost.to_string())],
                    ))));
                }
                // Answered for these studies only: a draft offered since
                // still waits for its own answer.
                draft.waiting.try_update_value(|w| w.answer(&answered));
                draft_answered.try_set_value(true);
                settle_banner();
            });
        }
    });
    // « Ignorer »: the drafts offered are removed; what was done since is
    // saved anew.
    let on_draft_ignore = Callback::new(move |()| {
        draft_payload.set_value(None);
        draft_summary.set(None);
        let offered = draft_offered.try_update_value(std::mem::take);
        leptos::task::spawn_local(async move {
            let Some(offered) = offered else {
                return;
            };
            for study in &offered {
                let Some(key) = draft.key_of(study) else {
                    return;
                };
                if idb::delete(&key).await.is_ok() {
                    draft.stored.try_update_value(|s| s.remove(study));
                    draft.cleared_at.try_set(Some(js_sys::Date::now()));
                }
            }
            // Answered for these studies only (as « Reprendre »).
            draft.waiting.try_update_value(|w| w.answer(&offered));
            draft_answered.try_set_value(true);
            settle_banner();
        });
    });
    // Leaving the viewer for another page of the app: the last changes are
    // written at once (the debounced save would find the workspace gone),
    // and the logo link asks first while something is not stored.
    if drafts_on {
        before_stores.with(|| on_cleanup(move || draft.flush()));
    }
    UNSAVED_WORK.with_borrow_mut(|guard| *guard = Some(Box::new(move || draft.has_unsaved_work())));
    on_cleanup(|| UNSAVED_WORK.with_borrow_mut(|guard| *guard = None));
    // Closing or reloading the tab with unsaved work asks first (with or
    // without drafts).
    {
        let listener = Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(
            move |e: web_sys::BeforeUnloadEvent| {
                if draft.has_unsaved_work() {
                    // Both, for every browser: a non-empty value asks too.
                    e.prevent_default();
                    e.set_return_value(tr("Travail non enregistré sur le PACS"));
                }
            },
        );
        let _ = window()
            .add_event_listener_with_callback("beforeunload", listener.as_ref().unchecked_ref());
        let listener = SendWrapper::new(listener);
        on_cleanup(move || {
            let _ = window().remove_event_listener_with_callback(
                "beforeunload",
                listener.as_ref().unchecked_ref(),
            );
        });
    }
    // The priors panel (BF-06 task 6): the current study's patient's other
    // studies, searched on demand (on the panel's first unfolding, at once
    // when the address opened several), opened beside the current one and
    // closed; the address follows (`history.replaceState`), so that a
    // reload opens the same studies.
    let priors_on = report_settings.priors;
    let priors_search = RwSignal::new(PriorsSearch::Idle);
    let prior_opening = RwSignal::new(None::<String>);
    let current_lookup = StoredValue::new(current_lookup);
    let several_at_start = studies.several_untracked();
    let on_priors_search = Callback::new({
        let client = client.clone();
        move |()| {
            if priors_search.with_untracked(|s| *s == PriorsSearch::Searching) {
                return;
            }
            priors_search.set(PriorsSearch::Searching);
            let client = client.clone();
            leptos::task::spawn_local(async move {
                let known = current_lookup.try_get_value().flatten();
                let series = studies.current().map(|s| s.series).unwrap_or_default();
                let look = client.clone();
                let (outcome, looked) = search_priors(&client, studies, known, |uid| async move {
                    look_up_identity(&look, uid, &series).await
                })
                .await;
                if looked.is_some() {
                    current_lookup.try_set_value(looked);
                }
                priors_search.try_set(outcome);
            });
        }
    });
    if priors_on && several_at_start {
        on_priors_search.run(());
    }
    // The address names the open studies, the current one first; its
    // other parameters (`debug`, `lang`…) and path (base path) are kept.
    let sync_address = move || {
        let uids = studies.uids_untracked();
        if uids.is_empty() {
            return;
        }
        let location = window().location();
        let search = location.search().unwrap_or_default();
        let next = crate::studies::search_with_studies(&search, &uids);
        if next == search {
            return;
        }
        let url = format!(
            "{}{next}{}",
            location.pathname().unwrap_or_default(),
            location.hash().unwrap_or_default()
        );
        if let Ok(history) = window().history() {
            let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url));
        }
    };
    // The draft of study `uid`, found when it opened from the panel, offered
    // by the banner (with those still waiting for an answer): nothing is
    // written until it is answered.
    let offer_draft = move |uid: String, payload: DraftPayload| {
        let entry = (
            crate::studies::capitalized(&studies.name_of(&uid)),
            drafts::summary(&payload.record),
        );
        draft_summary.try_update(|s| s.get_or_insert_with(Vec::new).push(entry));
        draft_payload.try_update_value(|p| p.get_or_insert_with(Vec::new).push(payload));
        draft.waiting.try_update_value(|w| w.wait(&uid));
        draft_offered.try_update_value(|o| o.push(uid));
        draft.banner.try_set(BannerState::Pending);
    };
    // « Ouvrir à côté »: the study goes through the address's admission
    // (its row and first instance against the current study's patient,
    // `studies::admit_one`); its draft is looked up before it opens, so
    // that no save overwrites a draft the reader never saw.
    let on_open_prior = Callback::new({
        let client = client.clone();
        move |uid: String| {
            if prior_opening.get_untracked().is_some()
                || studies.uids_untracked().len() >= crate::studies::MAX_OPEN_STUDIES
                || studies.uids_untracked().contains(&uid)
            {
                return;
            }
            // The search looked the current study up first.
            let Some(current) = current_lookup.get_value() else {
                return;
            };
            prior_opening.set(Some(uid.clone()));
            let client = client.clone();
            leptos::task::spawn_local(async move {
                let other = look_up_study(client, uid.clone(), true).await;
                let notice = match crate::studies::admit_one(&current, other) {
                    Err(notice) => Some(*notice),
                    Ok((study, notice)) => {
                        let found = if drafts_on {
                            draft.find(&uid).await
                        } else {
                            None
                        };
                        let added = draft.drafted.try_update_value(|d| {
                            if !d.contains(&uid) {
                                d.push(uid.clone());
                            }
                        });
                        if added.is_none() {
                            return;
                        }
                        if studies.open(study) {
                            if let Some(payload) = found {
                                offer_draft(uid.clone(), payload);
                            }
                            sync_address();
                            notice
                        } else {
                            // Four open meanwhile.
                            draft.drafted.try_update_value(|d| d.retain(|s| *s != uid));
                            None
                        }
                    }
                };
                study_notices.try_update(|list| {
                    list.retain(|n| n.study_uid() != Some(uid.as_str()));
                    list.extend(notice);
                });
                prior_opening.try_set(None);
            });
        }
    });
    // Study `uid` leaves the workspace (never the current one): its
    // measurements and key images, its cells (empty again), the overlays
    // of its series, its structure sets and plans, then its stores, stopped
    // at once and their owners cleaned up once the cells showing them are
    // gone.
    // The series whose stack was found of the current study's patient
    // (the re-check below), forgotten when their study closes.
    let patient_checked = StoredValue::new(HashSet::<String>::new());
    let release_study = {
        let stores = stores.clone();
        let store_owners = store_owners.clone();
        move |uid: &str| {
            let series: BTreeSet<String> = studies
                .series_of_untracked(uid)
                .into_iter()
                .map(|s| s.series_uid)
                .collect();
            patient_checked.update_value(|c| c.retain(|s| !series.contains(s)));
            let of = |s: &str| studies.study_of(s);
            let measured: Vec<u32> = annotations.list.with_untracked(|l| {
                l.iter()
                    .filter(|a| {
                        oxideviewer_core::comparison::annotation_study(a, of).as_deref()
                            == Some(uid)
                    })
                    .map(|a| a.id)
                    .collect()
            });
            for id in measured {
                annotations.remove(id);
            }
            let keys: Vec<u32> = key_images
                .images_untracked()
                .iter()
                .filter(|k| key_image_study(k, of).as_deref() == Some(uid))
                .map(|k| k.id)
                .collect();
            for id in keys {
                key_images.remove(id);
            }
            let of_study = |s: &str| series.contains(cell_source(s));
            for cell in 0..MAX_CELLS {
                if assignments.with_untracked(|a| a[cell].as_deref().is_some_and(of_study)) {
                    assignments.update(|a| a[cell] = None);
                    states[cell].set(ViewState::default());
                    presentations[cell].set(None);
                    hidden_layers[cell].set(Vec::new());
                }
                if pet[cell].with_untracked(|d| {
                    d.as_ref().is_some_and(|d| {
                        of_study(&d.pet_series) || d.base.as_deref().is_some_and(of_study)
                    })
                }) {
                    pet[cell].set(None);
                }
                if dose[cell].with_untracked(|d| {
                    d.as_ref().is_some_and(|d| {
                        of_study(&d.dose_series) || d.base.as_deref().is_some_and(of_study)
                    })
                }) {
                    dose[cell].set(None);
                }
            }
            for set in structure_sets.sets().get_untracked() {
                if series.contains(&set.rt_series_uid) || series.contains(&set.referenced_series) {
                    structure_sets.remove(&set.sop_uid);
                }
            }
            for plan in plans.list().get_untracked() {
                if series.contains(&plan.series_uid) {
                    plans.remove(&plan.sop_uid);
                }
            }
            // Its links, even of a series no cell showed.
            if sync_links.with_untracked(|l| {
                l.iter()
                    .any(|l| series.contains(&l.a) || series.contains(&l.b))
            }) {
                sync_links
                    .update(|l| l.retain(|l| !series.contains(&l.a) && !series.contains(&l.b)));
            }
            studies.close(uid);
            let released: Vec<SeriesStore> = {
                let mut map = stores.borrow_mut();
                let gone: Vec<String> = map.keys().filter(|k| of_study(k)).cloned().collect();
                gone.iter().filter_map(|k| map.remove(k)).collect()
            };
            opened.update(|list| list.retain(|s| !of_study(s.series_uid())));
            for store in &released {
                store.dispose();
            }
            let owners: Vec<Owner> = {
                let mut map = store_owners.borrow_mut();
                series.iter().filter_map(|s| map.remove(s)).collect()
            };
            crate::data::forget_study_stacks(uid);
            let held = SendWrapper::new((released, owners));
            leptos::task::spawn_local(async move {
                sleep(1000).await;
                let (released, owners) = held.take();
                drop(released);
                for owner in owners {
                    owner.cleanup();
                }
            });
        }
    };
    // A draft of study `uid` still offered leaves the banner (its record
    // stays in IndexedDB untouched, offered again when it opens again).
    let withdraw_offer = move |uid: &str| {
        let offered = draft_offered
            .try_with_value(|o| o.iter().position(|s| s == uid))
            .flatten();
        if let Some(i) = offered {
            draft_offered.update_value(|o| {
                o.remove(i);
            });
            draft_payload.update_value(|p| {
                if let Some(p) = p.as_mut().filter(|p| i < p.len()) {
                    p.remove(i);
                }
            });
            draft_summary.update(|s| {
                if let Some(list) = s.as_mut().filter(|l| i < l.len()) {
                    list.remove(i);
                }
            });
            if draft_offered.with_value(Vec::is_empty) {
                draft_summary.set(None);
                draft_payload.set_value(None);
            }
        }
    };
    // « Fermer »: asked first when the study holds unsaved work; its draft
    // is written first (unless the banner still offers its previous draft,
    // never overwritten unseen), then the study leaves the drafts written
    // from now on (its objects would otherwise go to the current study's).
    // The drafts other studies offer stay offered.
    let on_close_prior = Callback::new({
        let release_study = release_study.clone();
        move |uid: String| {
            if studies.current_uid().as_deref() == Some(uid.as_str())
                || !studies.uids_untracked().contains(&uid)
            {
                return;
            }
            let offered_here = draft_offered.with_value(|o| o.contains(&uid));
            if draft.has_unsaved_work_in(&uid) {
                let study = crate::studies::study_ref(
                    &studies.summary_of(&uid).unwrap_or_default(),
                    crate::i18n::lang(),
                );
                let question = if !drafts_on {
                    "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Elles seront perdues."
                } else if offered_here {
                    "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Elles seront perdues ; son brouillon proposé, non repris, reste dans ce navigateur."
                } else {
                    "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Son brouillon reste dans ce navigateur, sans les zones."
                };
                let ok = window()
                    .confirm_with_message(&trf(question, &[("study", study)]))
                    .unwrap_or(false);
                if !ok {
                    return;
                }
            }
            // Every study whose draft may be written now, this one included
            // unless its previous draft is still offered.
            let writes = if drafts_on { draft.writes_now() } else { None };
            draft.forsake(&uid);
            withdraw_offer(&uid);
            settle_banner();
            release_study(&uid);
            study_notices.update(|list| list.retain(|n| n.study_uid() != Some(uid.as_str())));
            sync_address();
            if let Some(writes) = writes {
                leptos::task::spawn_local(async move { draft.write(writes, || false).await });
            }
        }
    });
    // BF-06, patient safety: a study opened beside the current one was
    // checked on its first instance; each of its stacks is checked again
    // as it arrives, on every instance (images, localizers, videos), and a
    // stack of another patient (or without Patient ID) closes its study at
    // once by the path of « Fermer », without asking and without writing
    // its draft: its cells go empty, what was drawn on it is dropped (never
    // stored on the PACS nor kept in a draft, its own or the current
    // study's), it leaves the address, and a banner says why. The same for
    // a study opened later from the priors panel, the current one's patient
    // read when it runs (looked up by the panel's search).
    {
        let release_study = release_study.clone();
        Effect::new(move |_| {
            let Some(current) = studies.current() else {
                return;
            };
            let refused: Vec<(String, PatientKey)> = opened.with(|list| {
                list.iter()
                    .filter_map(|store| {
                        let study = store.study_uid();
                        if study.is_empty() || study == current.uid() || store.mpr().is_some() {
                            return None;
                        }
                        let stack = store.stack()?.ok()?;
                        let series = store.series_uid().to_owned();
                        if patient_checked.with_value(|c| c.contains(&series)) {
                            return None;
                        }
                        match crate::studies::foreign_patient(
                            &current.patient,
                            stack
                                .instances
                                .iter()
                                .chain(&stack.localizers)
                                .chain(&stack.videos),
                        ) {
                            Some(key) => Some((study.to_owned(), key)),
                            None => {
                                patient_checked.update_value(|c| {
                                    c.insert(series);
                                });
                                None
                            }
                        }
                    })
                    .collect()
            });
            for (uid, other) in refused {
                untrack(|| {
                    let Some(summary) = studies.summary_of(&uid) else {
                        return;
                    };
                    // Nothing of it is written: out of the drafts first, any
                    // save under way given up.
                    draft.forsake(&uid);
                    withdraw_offer(&uid);
                    settle_banner();
                    release_study(&uid);
                    study_notices.update(|list| {
                        list.retain(|n| n.study_uid() != Some(uid.as_str()));
                        list.push(StudyNotice::Refused {
                            study: summary,
                            why: crate::studies::Refusal::OtherPatient,
                            current: current.patient.clone(),
                            other,
                            closed: true,
                        });
                    });
                    sync_address();
                });
            }
        });
    }
    let draft_phase = move || {
        if !drafts_on {
            "off"
        } else if !draft_checked.get() {
            "checking"
        } else {
            match draft.banner.get() {
                BannerState::None => "none",
                BannerState::Pending => "offered",
                BannerState::Answered => "answered",
            }
        }
    };
    let draft_view = move || {
        if let Some(summary) = draft_summary.get() {
            return Some(
                view! {
                    <DraftBanner entries=summary on_restore=on_draft_restore on_ignore=on_draft_ignore />
                }
                .into_any(),
            );
        }
        draft_rejected.get().map(|text| {
            view! {
                <DraftNotice text=text on_close=Callback::new(move |()| draft_rejected.set(None)) />
            }
            .into_any()
        })
    };
    // SEG + SR generated by « Terminer », sent by « Exporter vers le PACS »
    // as long as the segmentation and its answers do not change.
    let generated = StoredValue::new(None::<GeneratedSeg>);
    // « Terminer »: the segmentation (SEG) and the characterizations (SR,
    // verified and complete) are generated, not sent.
    let on_complete = Callback::new({
        let author = author.clone();
        let report_settings = report_settings.clone();
        move |()| {
            let Some(followed) = workflow
                .get_untracked()
                .filter(|w| w.questionnaire.is_some())
            else {
                return;
            };
            let Some(store) = panel_store.get_untracked().map(|s| s.source_store()) else {
                return;
            };
            let (Some(seg), Some(Ok(stack))) = (store.segmentation(), store.stack()) else {
                return;
            };
            generated.set_value(None);
            if seg.voxels().get_untracked() == 0 && !seg.no_segment().get_untracked() {
                seg_status.set(Some(Err(tr(
                    "Aucun segment dessiné : peindre un segment, ou confirmer « Aucun segment à mettre ».",
                )
                .into())));
                return;
            }
            let verifier = Verifier {
                name: author.creator().unwrap_or_else(|| "Anonymous".to_owned()),
                organization: Some(
                    report_settings
                        .institution
                        .clone()
                        .filter(|i| !i.is_empty())
                        .unwrap_or_else(|| "Unknown".to_owned()),
                ),
                datetime: Some(format!("{}{}", dicom_date(), dicom_time())),
            };
            let author = author.clone();
            let institution = report_settings.institution.clone();
            seg_busy.set(true);
            leptos::task::spawn_local(async move {
                let metrics =
                    match values_for_report(&seg, &store, Some(&followed), seg_status).await {
                        Ok(metrics) => metrics,
                        // The viewer was left: nothing of it may be touched.
                        Err(None) => return,
                        Err(Some(e)) => {
                            seg_status.try_set(Some(Err(e)));
                            seg_busy.try_set(false);
                            return;
                        }
                    };
                seg_busy.try_set(false);
                let answers = seg.answers().get_untracked();
                let choices = seg.lung_rads().get_untracked();
                let now = extras_now_of(&seg, &stack, Some(&followed), &metrics);
                if seg.reported_unchanged(&answers, &choices) == Some(true)
                    && !now.as_ref().is_some_and(|now| seg.report_outdated(now))
                {
                    seg_status.try_set(Some(Ok(tr(
                        "Segmentation (SEG) et caractérisations (SR) vérifiées déjà enregistrées sur le PACS, sans changement.",
                    )
                    .into())));
                    return;
                }
                let result = generate_seg_report(
                    &seg,
                    &stack,
                    Some(&followed),
                    &metrics,
                    Some(verifier),
                    &author,
                    institution,
                );
                let status = match result {
                    Ok(g) if g.report.is_none() => Err(tr(
                        "Aucun segment caractérisé : ouvrir le questionnaire d'un segment (?).",
                    )
                    .into()),
                    Ok(g) => {
                        let args = [
                            ("n", g.report.as_ref().map_or(0, |r| r.1).to_string()),
                            ("note", missing_note(g.missing)),
                        ];
                        let message = if g.no_segment {
                            tr("Terminé : rapport (SR) « aucun segment » généré, vérifié et complet, sans segmentation (SEG) ; « Exporter vers le PACS » l'envoie.").into()
                        } else if g.new_seg.is_some() {
                            trf(
                                "Terminé : segmentation (SEG) et {n} caractérisation(s) (SR) générées, vérifiées et complètes ; « Exporter vers le PACS » les envoie.{note}",
                                &args,
                            )
                        } else {
                            trf(
                                "Terminé : {n} caractérisation(s) (SR) générée(s), vérifiée(s) et complète(s), sur la segmentation (SEG) déjà enregistrée ; « Exporter vers le PACS » les envoie.{note}",
                                &args,
                            )
                        };
                        generated.try_set_value(Some(g));
                        Ok(message)
                    }
                    Err(e) => Err(e),
                };
                seg_status.try_set(Some(status));
            });
        }
    });
    // « Exporter vers le PACS »: what « Terminer » generated; otherwise the
    // segmentation and, if segments are characterized, a draft SR (partial,
    // unverified). A SEG unchanged since it was stored is not sent again.
    let on_export = Callback::new({
        let author = author.clone();
        let client = client.clone();
        let refresh_series = refresh_series.clone();
        let report_settings = report_settings.clone();
        move |()| {
            let Some(store) = panel_store.get_untracked().map(|s| s.source_store()) else {
                return;
            };
            let (Some(seg), Some(Ok(stack))) = (store.segmentation(), store.stack()) else {
                return;
            };
            let answers = seg.answers().get_untracked();
            let choices = seg.lung_rads().get_untracked();
            let pending = generated
                .try_update_value(Option::take)
                .flatten()
                .filter(|g| g.seg == seg);
            let no_segment = seg.confirms_no_segment();
            let pending = match pending {
                Some(g)
                    if g.snapshot == seg.snapshot()
                        && g.answers == answers
                        && g.lung_rads == choices
                        && g.no_segment == no_segment =>
                {
                    Some(g)
                }
                Some(_) => {
                    seg_status.set(Some(Err(tr(
                        "La segmentation ou ses caractérisations ont changé depuis « Terminer » : terminer de nouveau avant d'exporter.",
                    )
                    .into())));
                    return;
                }
                None => None,
            };
            seg_busy.set(true);
            // Stored in the study of the segmented series.
            let (client, study_uid, refresh) = (
                client.clone(),
                store.study_uid().to_owned(),
                refresh_series.clone(),
            );
            let (author, institution) = (author.clone(), report_settings.institution.clone());
            leptos::task::spawn_local(async move {
                let g = match pending {
                    Some(g) => g,
                    None => {
                        // A draft SR: generated now, once the values are known.
                        let followed = workflow.get_untracked();
                        let metrics =
                            match values_for_report(&seg, &store, followed.as_ref(), seg_status)
                                .await
                            {
                                Ok(metrics) => metrics,
                                Err(None) => return,
                                Err(Some(e)) => {
                                    seg_status.try_set(Some(Err(e)));
                                    seg_busy.try_set(false);
                                    return;
                                }
                            };
                        let answers = seg.answers().get_untracked();
                        let choices = seg.lung_rads().get_untracked();
                        let now = extras_now_of(&seg, &stack, followed.as_ref(), &metrics);
                        let reported = followed.as_ref().is_none_or(|w| w.questionnaire.is_none())
                            || answers.is_empty()
                            || (seg.reported_unchanged(&answers, &choices).is_some()
                                && !now.as_ref().is_some_and(|now| seg.report_outdated(now)));
                        if seg.stored_unchanged().is_some() && reported && !no_segment {
                            seg_status.try_set(Some(Ok(tr(
                                "Segmentation déjà enregistrée sur le PACS : inchangée, elle n'est pas renvoyée.",
                            )
                            .into())));
                            seg_busy.try_set(false);
                            return;
                        }
                        match generate_seg_report(
                            &seg,
                            &stack,
                            followed.as_ref(),
                            &metrics,
                            None,
                            &author,
                            institution,
                        ) {
                            Ok(g) => g,
                            Err(e) => {
                                seg_status.try_set(Some(Err(e)));
                                seg_busy.try_set(false);
                                return;
                            }
                        }
                    }
                };
                let GeneratedSeg {
                    seg,
                    snapshot,
                    answers,
                    lung_rads,
                    written,
                    new_seg,
                    report,
                    missing,
                    verified,
                    no_segment,
                } = g;
                let parts: Vec<Vec<u8>> = new_seg
                    .iter()
                    .map(|s| s.part10.clone())
                    .chain(report.iter().map(|r| r.0.clone()))
                    .collect();
                let result = store_in_open_study(&client, studies, &study_uid, &parts).await;
                let status = match result {
                    Ok(response) if response.failed.is_empty() => {
                        refresh(study_uid.clone());
                        if let Some(new) = &new_seg {
                            seg.mark_stored(snapshot, &new.series_uid, &new.sop_uid);
                        } else if no_segment && report.is_some() {
                            seg.mark_no_segment_reported();
                        }
                        let state = tr(if verified { "vérifié" } else { "brouillon" });
                        Ok(match (&new_seg, &report) {
                            (None, Some(_)) if no_segment => trf(
                                "Rapport (SR {state}) « aucun segment » enregistré sur le PACS.",
                                &[("state", state.to_owned())],
                            ),
                            (Some(new), None) => trf(
                                "Segmentation enregistrée sur le PACS ({n} frames).",
                                &[("n", new.frames.to_string())],
                            ),
                            (new, Some((_, count))) => {
                                seg.mark_reported(answers, lung_rads, verified, written);
                                let args = [
                                    ("n", count.to_string()),
                                    ("state", state.to_owned()),
                                    ("note", missing_note(missing)),
                                ];
                                if new.is_some() {
                                    trf(
                                        "Segmentation (SEG) et {n} caractérisation(s) (SR {state}) enregistrées sur le PACS.{note}",
                                        &args,
                                    )
                                } else {
                                    trf(
                                        "{n} caractérisation(s) (SR {state}) enregistrée(s) sur le PACS ; la segmentation (SEG), inchangée, n'est pas renvoyée.{note}",
                                        &args,
                                    )
                                }
                            }
                            (None, None) => tr(
                                "Segmentation déjà enregistrée sur le PACS : inchangée, elle n'est pas renvoyée.",
                            )
                            .into(),
                        })
                    }
                    Ok(response) => Err(trf(
                        "Échec : instance refusée par le PACS (code {n}).",
                        &[("n", response.failed.first().map_or(0, |f| f.1).to_string())],
                    )),
                    Err(e) => Err(trf("Échec de l'envoi : {e}", &[("e", e.to_string())])),
                };
                seg_status.try_set(Some(status));
                seg_busy.try_set(false);
            });
        }
    });
    // « Télécharger » (`allowDownload`): the same files as
    // « Exporter vers le PACS » would send — what « Terminer » generated,
    // else the segmentation and a draft SR — saved on the user's computer;
    // a SEG unchanged since it was stored is read back from the PACS.
    // What « Terminer » generated stays to be exported.
    let on_download = report_settings.allow_download.then(|| {
        Callback::new({
            let author = author.clone();
            let client = client.clone();
            let report_settings = report_settings.clone();
            move |()| {
                let Some(store) = panel_store.get_untracked().map(|s| s.source_store()) else {
                    return;
                };
                let (Some(seg), Some(Ok(stack))) = (store.segmentation(), store.stack()) else {
                    return;
                };
                let answers = seg.answers().get_untracked();
                let choices = seg.lung_rads().get_untracked();
                let no_segment = seg.confirms_no_segment();
                let pending = generated.with_value(|g| {
                    g.as_ref().filter(|g| g.seg == seg).map(|g| {
                        (
                            g.snapshot == seg.snapshot()
                                && g.answers == answers
                                && g.lung_rads == choices
                                && g.no_segment == no_segment,
                            g.new_seg.as_ref().map(|s| s.part10.clone()),
                            g.report.as_ref().map(|r| r.0.clone()),
                        )
                    })
                });
                let pending = match pending {
                    Some((true, seg_bytes, report)) => Some((seg_bytes, report)),
                    Some((false, ..)) => {
                        seg_status.set(Some(Err(tr(
                            "La segmentation ou ses caractérisations ont changé depuis « Terminer » : terminer de nouveau avant de télécharger.",
                        )
                        .into())));
                        return;
                    }
                    None => None,
                };
                let name = seg.name().get_untracked();
                // The study of the segmented series (where its SEG is stored).
                let (client, study_uid) = (client.clone(), store.study_uid().to_owned());
                let (author, institution) = (author.clone(), report_settings.institution.clone());
                seg_busy.set(true);
                leptos::task::spawn_local(async move {
                    let (seg_bytes, report) = match pending {
                        Some(files) => files,
                        None => {
                            let followed = workflow.get_untracked();
                            let metrics = match values_for_report(
                                &seg,
                                &store,
                                followed.as_ref(),
                                seg_status,
                            )
                            .await
                            {
                                Ok(metrics) => metrics,
                                Err(None) => return,
                                Err(Some(e)) => {
                                    seg_status.try_set(Some(Err(e)));
                                    seg_busy.try_set(false);
                                    return;
                                }
                            };
                            match generate_seg_report(
                                &seg,
                                &stack,
                                followed.as_ref(),
                                &metrics,
                                None,
                                &author,
                                institution,
                            ) {
                                Ok(g) => (g.new_seg.map(|s| s.part10), g.report.map(|r| r.0)),
                                Err(e) => {
                                    seg_status.try_set(Some(Err(e)));
                                    seg_busy.try_set(false);
                                    return;
                                }
                            }
                        }
                    };
                    // Without new SEG, the SR refers to the one stored.
                    let stored = seg_bytes.is_none().then(|| seg.stored_unchanged()).flatten();
                    let mut unread = None;
                    let seg_bytes = match (seg_bytes, stored) {
                        (Some(bytes), _) => Some(bytes),
                        (None, Some((series_uid, sop_uid))) => {
                            match client.retrieve_instance(&study_uid, &series_uid, &sop_uid).await {
                                Ok(bytes) => Some(bytes),
                                Err(e) => {
                                    unread = Some(e.to_string());
                                    None
                                }
                            }
                        }
                        (None, None) => None,
                    };
                    let files = download::segmentation_download(&name, seg_bytes, report);
                    let names = files
                        .iter()
                        .map(|f| f.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let status = if files.is_empty() {
                        Err(trf(
                            "Téléchargement impossible : {e}",
                            &[("e", unread.unwrap_or_default())],
                        ))
                    } else {
                        match (download::save(files).await, unread) {
                            (Err(e), _) => {
                                Err(trf("Téléchargement impossible : {e}", &[("e", e)]))
                            }
                            (Ok(download::Saved::NotShared), None) => {
                                seg_status.try_set(None);
                                seg_busy.try_set(false);
                                return;
                            }
                            (Ok(_), None) => Ok(trf("Téléchargé : {file}.", &[("file", names)])),
                            (Ok(_), Some(e)) => Err(trf(
                                "La segmentation enregistrée sur le PACS n'a pas pu être relue ({e}) : seules les caractérisations (SR) sont téléchargées.",
                                &[("e", e)],
                            )),
                        }
                    };
                    seg_status.try_set(Some(status));
                    seg_busy.try_set(false);
                });
            }
        })
    });
    // A slide's zones and measurements (ANN) and, with a questionnaire, the
    // answers for each zone (SR): stored in one STOW by « Terminer », saved
    // as files by « Télécharger ».
    let zone_files = {
        let author = author.clone();
        let report_settings = report_settings.clone();
        move |store: &SeriesStore| -> Option<Result<(ZoneLayerState, ZoneFiles), String>> {
            let zones = store.zones()?;
            let measures: Vec<Annotation> = annotations
                .list
                .get_untracked()
                .into_iter()
                .filter(|a| a.series_uid == store.series_uid())
                .collect();
            let files = build_zone_files(
                store,
                &zones,
                measures,
                slide_workflow.get_untracked(),
                &author,
                report_settings.institution.clone(),
            );
            Some(files.map(|f| (zones, f)))
        }
    };
    let on_complete_zones = Callback::new({
        let client = client.clone();
        let refresh_series = refresh_series.clone();
        let zone_files = zone_files.clone();
        move |()| {
            let Some(store) = panel_store.get_untracked() else {
                return;
            };
            let (zones, files) = match zone_files(&store) {
                None => return,
                Some(Ok(done)) => done,
                Some(Err(e)) => {
                    seg_status.set(Some(Err(e)));
                    return;
                }
            };
            let ZoneFiles {
                ann: encoded,
                report,
                zones: zone_count,
                measures,
                characterized,
                missing,
                ..
            } = files;
            let mut parts = vec![encoded.part10.clone()];
            parts.extend(report);
            // What is stored if the STOW succeeds (edits meanwhile are not).
            let snapshot = zones.snapshot();
            seg_busy.set(true);
            // Stored in the slide's study.
            let (client, study_uid, refresh) = (
                client.clone(),
                store.study_uid().to_owned(),
                refresh_series.clone(),
            );
            leptos::task::spawn_local(async move {
                let result = store_in_open_study(&client, studies, &study_uid, &parts).await;
                let status = match result {
                    Ok(response) if response.failed.is_empty() => {
                        refresh(study_uid.clone());
                        zones.sop_uid().try_set(Some(encoded.sop_uid.clone()));
                        zones.series_uid().try_set(Some(encoded.series_uid.clone()));
                        zones.mark_stored(snapshot);
                        let note = if missing > 0 {
                            trf(
                                " {n} zone(s) non caractérisée(s) : absente(s) du SR.",
                                &[("n", missing.to_string())],
                            )
                        } else {
                            String::new()
                        };
                        Ok(trf(
                            "{z} zone(s), {m} mesure(s) (ANN) et {n} caractérisation(s) (SR) enregistrées sur le PACS.{note}",
                            &[
                                ("z", zone_count.to_string()),
                                ("m", measures.to_string()),
                                ("n", characterized.to_string()),
                                ("note", note),
                            ],
                        ))
                    }
                    Ok(response) => Err(trf(
                        "Échec : instance refusée par le PACS (code {n}).",
                        &[("n", response.failed.first().map_or(0, |f| f.1).to_string())],
                    )),
                    Err(e) => Err(trf("Échec de l'envoi : {e}", &[("e", e.to_string())])),
                };
                seg_status.try_set(Some(status));
                seg_busy.try_set(false);
            });
        }
    });
    // « Télécharger » on a slide (`allowDownload`): the ANN and, with
    // answers, the SR that « Terminer » would store, saved as files.
    let on_download_zones = report_settings.allow_download.then(|| {
        Callback::new(move |()| {
            let Some(store) = panel_store.get_untracked() else {
                return;
            };
            let files = match zone_files(&store) {
                None => return,
                Some(Ok((_, files))) => files,
                Some(Err(e)) => {
                    seg_status.set(Some(Err(e)));
                    return;
                }
            };
            let files = download::annotation_download(&files.name, files.ann.part10, files.report);
            let names = files
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            leptos::task::spawn_local(async move {
                seg_status.try_set(match download::save(files).await {
                    Ok(download::Saved::NotShared) => None,
                    Ok(_) => Some(Ok(trf("Téléchargé : {file}.", &[("file", names)]))),
                    Err(e) => Some(Err(trf("Téléchargement impossible : {e}", &[("e", e)]))),
                });
            });
        })
    });
    // The segmentation loaded from SEG instance `sop`, with its series' store.
    let layer_of = {
        let stores = stores.clone();
        move |sop: &str| -> Option<(SeriesStore, SegmentationState)> {
            let loaded: Vec<SeriesStore> = stores
                .borrow()
                .values()
                .filter(|s| s.mpr().is_none())
                .cloned()
                .collect();
            loaded.into_iter().find_map(|store| {
                let seg = store
                    .segmentations()
                    .into_iter()
                    .find(|seg| seg.sop_uid().get_untracked().as_deref() == Some(sop))?;
                Some((store, seg))
            })
        }
    };
    // Every segmentation loaded from SEG instance `sop` (several layers when
    // its segments overlap), with its series' store.
    let layers_of = {
        let stores = stores.clone();
        move |sop: &str| -> Vec<(SeriesStore, SegmentationState)> {
            let loaded: Vec<SeriesStore> = stores
                .borrow()
                .values()
                .filter(|s| s.mpr().is_none())
                .cloned()
                .collect();
            loaded
                .into_iter()
                .flat_map(|store| {
                    store
                        .segmentations()
                        .into_iter()
                        .filter(|seg| seg.sop_uid().get_untracked().as_deref() == Some(sop))
                        .map(move |seg| (store.clone(), seg))
                        .collect::<Vec<_>>()
                })
                .collect()
        }
    };
    // SEG instances being loaded: a second request for one waits for that
    // load instead of adding the segmentation a second time.
    let segs_loading = StoredValue::new(Vec::<String>::new());
    // Loads a SEG series over the series it references, shown in the active
    // cell; `to_middle_slice`: the view then opens on the middle one of the
    // slices holding a segment (double-click), else it is kept (« Charger »).
    // Loaded once: later requests only show it again. The 3D of that series
    // stays as it is, its segments drawn there as surfaces (no middle slice,
    // the camera unmoved).
    let load_seg = {
        let client = client.clone();
        let store_for = store_for.clone();
        let layer_of = layer_of.clone();
        let open_pet_series = open_pet_series.clone();
        let show_point_under_pet = show_point_under_pet.clone();
        // `instance`: the SEG instance to load, by default the series' first.
        move |seg_series_uid: String, to_middle_slice: bool, instance: Option<String>| {
            // Read in its own study, over a series of that study.
            let Some(study_uid) = studies.study_of(&seg_series_uid) else {
                seg_status.set(Some(
                    Err(tr("série absente des études ouvertes").to_owned()),
                ));
                return;
            };
            let (client, store_for, assign) = (client.clone(), store_for.clone(), assign);
            // A loaded segmentation is shown over its series with the names and
            // colours of its segments; no workflow is started.
            panel_tab.set(PanelTab::Segmentation);
            seg_busy.set(true);
            let name = series.with_untracked(|list| {
                list.iter()
                    .find(|s| s.series_uid == seg_series_uid)
                    .map(|s| s.description.trim().to_owned())
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| "Segmentation".to_owned())
            });
            // The cell given to the referenced series, unless it shows its 3D.
            let cell = active.get_untracked();
            let shows_3d_of = move |series: &str| {
                assignments.try_with_untracked(|a| keeps_3d_for(series, a[cell].as_deref()))
                    == Some(true)
            };
            let layer_of = layer_of.clone();
            // The series a SEG lies on, in the cell: a PET is fused onto the CT of its frame
            // of reference as its card would be (the SEG drawn over both), unless the cell
            // fuses it already; any other series is shown as it is.
            let show_point_under_pet = show_point_under_pet.clone();
            let show_source = {
                let open_pet_series = open_pet_series.clone();
                move |source: &str| {
                    if shows_3d_of(source) {
                        return;
                    }
                    if !is_pet_uid(source) {
                        assign(cell, source.to_owned());
                        return;
                    }
                    let fused_here = pet[cell].try_with_untracked(|d| {
                        d.as_ref()
                            .is_some_and(|d| d.mode == PetMode::Fusion && d.pet_series == source)
                    }) == Some(true);
                    if !fused_here {
                        open_pet_series(cell, source.to_owned());
                        // The SEG's legend stays in front of the PET's settings.
                        panel_tab.try_set(PanelTab::Segmentation);
                    }
                }
            };
            leptos::task::spawn_local(async move {
                // The series' first instance; already loaded (or being loaded
                // by an earlier click), it is only shown again.
                let sop = match instance {
                    Some(sop) => Ok(sop),
                    None => client
                        .series_metadata(&study_uid, &seg_series_uid)
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|list| {
                            let first = list.first().map(|i| i.sop_instance_uid.clone());
                            first.ok_or_else(|| "série SEG vide".to_owned())
                        }),
                };
                let sop = match sop {
                    Ok(sop) => sop,
                    Err(e) => {
                        seg_status.try_set(Some(Err(e)));
                        seg_busy.try_set(false);
                        return;
                    }
                };
                // Loaded before this request (not by a load it waited for,
                // which says how it went itself).
                let loaded_before = layer_of(&sop).is_some();
                let result = load_seg_once(
                    segs_loading,
                    &sop,
                    |sop| layer_of(sop).is_some(),
                    load_segmentation(
                        &client,
                        &study_uid,
                        &seg_series_uid,
                        Some(&sop),
                        &name,
                        true,
                        series.with_untracked(|list| seg_source_candidates(list, &study_uid)),
                        |source| {
                            if !is_image_uid(source) {
                                return None;
                            }
                            show_source(source);
                            Some(store_for(source))
                        },
                        seg_loads,
                    ),
                )
                .await;
                let loaded = match result {
                    Some(result) => {
                        let loaded = result
                            .as_ref()
                            .ok()
                            .map(|(_, store, seg)| (store.clone(), seg.clone()));
                        seg_status.try_set(Some(result.map(|(message, ..)| message)));
                        loaded
                    }
                    None => layer_of(&sop).map(|(store, seg)| {
                        show_source(store.series_uid());
                        if !seg.read_only().get_untracked() {
                            store.active_segmentation().set(seg.id());
                        }
                        seg.shown().set(true);
                        if loaded_before {
                            let name = seg.name().get_untracked();
                            seg_status.try_set(Some(Ok(trf(
                                "Segmentation déjà chargée : « {name} ».",
                                &[("name", name)],
                            ))));
                        }
                        (store, seg)
                    }),
                };
                seg_busy.try_set(false);
                // On the middle one of the slices holding a segment, unless
                // the cell shows another series meanwhile (or its 3D, which
                // has no slice).
                if let Some((store, seg)) = loaded
                    && to_middle_slice
                    && let Some(slice) = seg.with_labelmap(|m| m.middle_labelled_slice())
                    && let Ok(stack) = wait_stack(&store).await
                {
                    if assignments
                        .try_with_untracked(|a| a[cell].as_deref() == Some(store.series_uid()))
                        == Some(true)
                    {
                        states[cell].try_update(|s| s.show_slice(slice, stack.len()));
                    } else if is_pet_uid(store.series_uid())
                        && let Some(point) = seg
                            .with_labelmap(|m| m.slice_centroid(slice))
                            .and_then(|(c, r)| Some(stack.plane(slice)?.pixel_to_world(c, r)))
                    {
                        // The SEG of a PET fused onto a CT: the CT's image nearest the
                        // middle of the segments, once the PET has found its CT.
                        show_point_under_pet(cell, store.series_uid(), point).await;
                    }
                }
            });
        }
    };
    reload_seg.set_value(Some(Callback::new({
        let load_seg = load_seg.clone();
        move |(uid, sop): (String, String)| load_seg(uid, false, Some(sop))
    })));

    // A report opened (double-click, drop) loads what it is about once its
    // document is read, in an image cell (the report stays): the SEG of its
    // segments over the series it lies on (which that SEG brings, `load_seg`;
    // nothing if loaded already), else the image series it names, at its
    // first image unless shown already (`sr_links::report_follow`). A later
    // opening wins.
    let report_follows = StoredValue::new(0u64);
    follow_report.set_value(Some(Callback::new({
        let (client, store_for, load_seg) = (client.clone(), store_for.clone(), load_seg.clone());
        let layer_of = layer_of.clone();
        move |sr_series_uid: String| {
            let Some(study_uid) = studies.study_of(&sr_series_uid) else {
                return;
            };
            report_follows.update_value(|n| *n += 1);
            let generation = report_follows.get_value();
            let report = sr_documents.open(&client, &study_uid, &sr_series_uid);
            let (store_for, load_seg, layer_of) =
                (store_for.clone(), load_seg.clone(), layer_of.clone());
            leptos::task::spawn_local(async move {
                let current = move || report_follows.try_get_value() == Some(generation);
                // The document of the instance shown (the newest), once read.
                let mut doc = None;
                for _ in 0..2400 {
                    if !current() {
                        return;
                    }
                    match report.document().try_get_untracked() {
                        Some(Some(Ok(read))) => {
                            doc = Some(read);
                            break;
                        }
                        Some(Some(Err(_))) | None => return,
                        Some(None) => sleep(50).await,
                    }
                }
                let Some(doc) = doc else {
                    return;
                };
                let Some(study) = series.try_with_untracked(|list| {
                    let uids = |keep: fn(&SeriesSummary) -> bool| {
                        list.iter()
                            .filter(|s| keep(s))
                            .map(|s| s.series_uid.clone())
                            .collect()
                    };
                    StudySeries {
                        images: uids(is_image_series),
                        segmentations: uids(|s| s.modality.trim() == "SEG"),
                    }
                }) else {
                    return;
                };
                match report_follow(&doc, &study) {
                    Some(ReportFollow::Segmentation {
                        series_uid,
                        sop_uid,
                    }) => {
                        // Loaded already, or a SEG or a report being loaded (a SEG
                        // card, « Charger les mesures »): left to that load.
                        let loading = segs_loading
                            .try_with_value(|l| l.contains(&sop_uid))
                            .unwrap_or(true)
                            || seg_busy.try_get_untracked() != Some(false)
                            || sr_busy.try_get_untracked() != Some(false);
                        if loading || layer_of(&sop_uid).is_some() {
                            return;
                        }
                        // `load_seg` shows its series in the active cell.
                        active.try_set(cell_for(&series_uid));
                        load_seg(series_uid, true, Some(sop_uid));
                    }
                    Some(ReportFollow::Images { series_uid, image }) => {
                        // Already shown: its view is kept.
                        let cell = cell_for(&series_uid);
                        let shown = assignments.try_with_untracked(|a| {
                            a[cell].as_deref() == Some(series_uid.as_str())
                        }) != Some(false);
                        if shown {
                            return;
                        }
                        assign(cell, series_uid.clone());
                        let Some((sop, frames)) = image else {
                            return;
                        };
                        let Ok(stack) = wait_stack(&store_for(&series_uid)).await else {
                            return;
                        };
                        let shown = assignments.try_with_untracked(|a| {
                            a[cell].as_deref() == Some(series_uid.as_str())
                        }) == Some(true);
                        if current()
                            && shown
                            && let Some(slice) = slice_of(&stack, &sop, &frames)
                        {
                            states[cell].try_update(|s| s.show_slice(slice, stack.len()));
                        }
                    }
                    None => {}
                }
            });
        }
    })));
    let on_open_seg = Callback::new(move |uid: String| load_seg(uid, true, None));

    // A report link: its series in the target cell, at the referenced slice,
    // with its region highlighted; on a slide, the region centred; a segment,
    // its SEG loaded once over its series, at the first slice holding it.
    // Nothing is added to the measurements.
    let link_clicks = StoredValue::new(0u64);
    // Whether click `generation` is still the last one and `cell` still shows
    // `series_uid`.
    let link_current = move |generation: u64, cell: usize, series_uid: &str| {
        link_clicks.try_get_value() == Some(generation)
            && assignments.try_with_untracked(|a| a[cell].as_deref() == Some(series_uid))
                == Some(true)
    };
    let follow_segment = {
        let client = client.clone();
        let store_for = store_for.clone();
        move |seg_series_uid: String, sop: String, segment: u16, generation: u64| {
            // Read in its own study (a link is followed to an open study only).
            let Some(study_uid) = studies.study_of(&seg_series_uid) else {
                return;
            };
            let (client, store_for, layer_of, layers_of) = (
                client.clone(),
                store_for.clone(),
                layer_of.clone(),
                layers_of.clone(),
            );
            // The segmentation is shown with its legend, as by « Charger ».
            panel_tab.set(PanelTab::Segmentation);
            leptos::task::spawn_local(async move {
                let load = async {
                    seg_busy.try_set(true);
                    let name = series.with_untracked(|list| {
                        list.iter()
                            .find(|s| s.series_uid == seg_series_uid)
                            .map(|s| s.description.trim().to_owned())
                            .filter(|d| !d.is_empty())
                            .unwrap_or_else(|| "Segmentation".to_owned())
                    });
                    load_segmentation(
                        &client,
                        &study_uid,
                        &seg_series_uid,
                        Some(&sop),
                        &name,
                        true,
                        series.with_untracked(|list| seg_source_candidates(list, &study_uid)),
                        |source| {
                            if !is_image_uid(source) {
                                return None;
                            }
                            // Shown while the SEG is read, unless another link was followed.
                            if link_clicks.try_get_value() == Some(generation) {
                                assign(cell_for(source), source.to_owned());
                            }
                            Some(store_for(source))
                        },
                        seg_loads,
                    )
                    .await
                };
                if let Some(result) =
                    load_seg_once(segs_loading, &sop, |sop| layer_of(sop).is_some(), load).await
                {
                    seg_status.try_set(Some(result.map(|(message, ..)| message)));
                    seg_busy.try_set(false);
                }
                // The layer holding the segment: a SEG whose segments
                // overlap is loaded as several layers.
                let Some((store, seg)) = layers_of(&sop)
                    .into_iter()
                    .find(|(_, seg)| seg.segment_of_dicom_number(segment).is_some())
                    .or_else(|| layer_of(&sop))
                else {
                    return;
                };
                if link_clicks.try_get_value() != Some(generation) {
                    return;
                }
                let source = store.series_uid().to_owned();
                // Already shown there when loaded by this click: the view is kept.
                let cell = cell_for(&source);
                assign(cell, source.clone());
                if !link_current(generation, cell, &source) {
                    return;
                }
                let Some(number) = seg.segment_of_dicom_number(segment) else {
                    return;
                };
                // The segment shown and selected, on the edited segmentation
                // unless it is only shown.
                if !seg.read_only().get_untracked() {
                    store.active_segmentation().set(seg.id());
                }
                seg.shown().set(true);
                if seg
                    .segments()
                    .with_untracked(|list| list.iter().any(|s| s.number == number && !s.visible))
                {
                    seg.update_segment(number, |s| s.visible = true);
                }
                seg.active().set(number);
                if let Some(slice) = seg.with_labelmap(|m| m.first_slice_with(number)) {
                    let len = store
                        .stack()
                        .and_then(Result::ok)
                        .map_or(0, |stack| stack.len());
                    states[cell].try_update(|s| s.show_slice(slice, len));
                }
            });
        }
    };
    let on_link = Callback::new({
        let store_for = store_for.clone();
        move |click: LinkClick| {
            let LinkClick {
                target, series_uid, ..
            } = click;
            highlight.set(None);
            link_clicks.update_value(|n| *n += 1);
            let generation = link_clicks.get_value();
            if let LinkTarget::Segment {
                sop_instance_uid,
                segment,
            } = target
            {
                follow_segment(series_uid, sop_instance_uid, segment, generation);
                return;
            }
            let cell = cell_for(&series_uid);
            assign(cell, series_uid.clone());
            let store = store_for(&series_uid);
            leptos::task::spawn_local(async move {
                let Ok(stack) = wait_stack(&store).await else {
                    return;
                };
                // Another link followed, or the cell given to another series, meanwhile.
                if !link_current(generation, cell, &series_uid) {
                    return;
                }
                if let Some(slide) = store.slide_data() {
                    if let LinkTarget::Image {
                        sop_instance_uid,
                        region: Some(region),
                        ..
                    } = &target
                        && let Some(centre) = slide_centre(
                            &region.points,
                            slide_level_scale(&slide, sop_instance_uid),
                        )
                    {
                        centre_slide(states[cell], centre, || {
                            link_current(generation, cell, &series_uid)
                        })
                        .await;
                    }
                    return;
                }
                let (slice, outline) = match &target {
                    LinkTarget::Image {
                        sop_instance_uid,
                        frames,
                        region,
                    } => {
                        let Some(slice) = slice_of(&stack, sop_instance_uid, frames) else {
                            return;
                        };
                        let plane = stack.plane(slice);
                        (
                            slice,
                            region.as_ref().map(|r| image_outline(r, plane.as_ref())),
                        )
                    }
                    LinkTarget::World {
                        graphic_type,
                        points,
                        ..
                    } => {
                        let Some(slice) = world_slice(&stack, points) else {
                            return;
                        };
                        (slice, Some(outline_world(graphic_type, points)))
                    }
                    LinkTarget::Segment { .. } => return,
                };
                let len = stack.len();
                states[cell].try_update(|s| s.show_slice(slice, len));
                if let Some(outline) = outline {
                    highlight_cell.try_set_value(Some(cell));
                    highlight.try_set(Some(Highlight {
                        series_uid,
                        slice,
                        outline,
                    }));
                }
            });
        }
    });

    // MPR: three reconstructed planes of the active series, linked by a
    // shared crosshair point.
    let mpr_status = RwSignal::new(None::<String>);
    let mpr_busy = StoredValue::new(false);
    // The MPR of `base` in `cells` (axial, coronal, sagittal): its volume
    // built, a reconstructed store per plane, each cell's view, PR and
    // hidden layers reset, the PET and dose of the active cell carried to
    // the planes, and the reconstructions no cell shows any more released.
    // The layout, the active cell and the crosshair are the caller's.
    let open_mpr_planes = {
        let stores = stores.clone();
        let owner = owner.clone();
        move |base: SeriesStore, cells: [usize; 3]| {
            let (stores, owner) = (stores.clone(), owner.clone());
            // The PET of the cell goes with its planes.
            let source = active.get_untracked().min(MAX_CELLS - 1);
            let source_pet = pet[source].get_untracked();
            let source_dose = dose[source].get_untracked();
            async move {
                let volume = build_mpr(&base).await?;
                // The planes take the series' orientation (kept while the MPR is closed).
                let orientation = mpr_orientations.get_untracked(base.series_uid());
                let planes: Option<Vec<(String, SeriesStore)>> =
                    [MprPlane::Axial, MprPlane::Coronal, MprPlane::Sagittal]
                        .into_iter()
                        .map(|plane| {
                            let store = owner.with(|| {
                                SeriesStore::reslice(&base, volume.clone(), plane, orientation)
                            })?;
                            Some((store.series_uid().to_owned(), store))
                        })
                        .collect();
                let planes = planes.ok_or_else(|| tr("la série ne se charge pas").to_owned())?;
                // The workspace may be gone meanwhile: `try_*`.
                for (cell, (uid, store)) in cells.into_iter().zip(planes) {
                    stores.borrow_mut().insert(uid.clone(), store);
                    assignments.try_update(|a| a[cell] = Some(uid.clone()));
                    states[cell].try_set(ViewState::default());
                    presentations[cell].try_set(None);
                    hidden_layers[cell].try_set(Vec::new());
                    pet[cell].try_set(source_pet.clone().map(|d| match d.mode {
                        PetMode::Fusion => PetDisplay {
                            base: Some(uid.clone()),
                            ..d
                        },
                        PetMode::Alone => d,
                    }));
                    dose[cell].try_set(source_dose.clone().map(|d| match d.mode {
                        DoseMode::Fusion => DoseDisplay {
                            base: Some(uid.clone()),
                            ..d
                        },
                        DoseMode::Alone => d,
                    }));
                }
                // Release reconstructions no viewport shows any more (they hold a volume each).
                let shown: Vec<String> = assignments
                    .try_with_untracked(|a| a.iter().flatten().cloned().collect())
                    .unwrap_or_default();
                stores
                    .borrow_mut()
                    .retain(|uid, _| !uid.starts_with("mpr:") || shown.contains(uid));
                // Measurements on these planes (read back while the MPR was
                // closed, or drawn before it closed) go onto their image.
                crate::mpr_orientations::relocate_onto_open_planes(
                    annotations,
                    base.series_uid(),
                    &stores,
                );
                Ok(volume)
            }
        }
    };
    // The MPR of `base` in a 1 × 3 layout, the crosshair on `focus` (a
    // measurement jumped to), else at the centre of the volume; its planes
    // turned to show `align` (the plane of that measurement) if given.
    let open_mpr = {
        let open_mpr_planes = open_mpr_planes.clone();
        move |base: SeriesStore,
              focus: Option<Vec3>,
              align: Option<oxideviewer_core::annotation::MprPlaneRef>| {
            if base.is_slide() == Some(true) {
                mpr_status.set(Some(
                    tr("MPR indisponible pour une lame de microscopie.").into(),
                ));
                return;
            }
            if base.is_video() == Some(true) {
                mpr_status.set(Some(tr("MPR indisponible pour une vidéo.").into()));
                return;
            }
            if base.mpr().is_some() || mpr_busy.get_value() {
                return;
            }
            mpr_busy.set_value(true);
            mpr_status.set(Some(tr("MPR : chargement des images…").into()));
            let planes = open_mpr_planes(base.clone(), [0, 1, 2]);
            leptos::task::spawn_local(async move {
                let result = planes.await;
                mpr_busy.try_set_value(false);
                let volume = match result {
                    Ok(volume) => volume,
                    Err(e) => {
                        mpr_status.try_set(Some(trf("MPR indisponible : {e}", &[("e", e)])));
                        return;
                    }
                };
                layout.try_set(Layout::new(1, 3));
                active.try_set(0);
                if let Some(plane) = &align {
                    mpr_orientations.align(base.series_uid(), &volume, plane);
                }
                let point = focus.unwrap_or_else(|| volume_center(&volume));
                crosshair.try_set(Some(Crosshair::on(&base, point)));
                mpr_status.try_set(None);
            });
        }
    };
    let on_mpr = Callback::new({
        let open_mpr = open_mpr.clone();
        move |()| {
            let Some(base) = active_store.get_untracked() else {
                mpr_status.set(Some(
                    tr("MPR : aucune série dans le viewport actif.").into(),
                ));
                return;
            };
            let cell = active.get_untracked().min(MAX_CELLS - 1);
            if assignments.with_untracked(|a| a[cell].as_deref().and_then(video_base).is_some()) {
                mpr_status.set(Some(tr("MPR indisponible pour une vidéo.").into()));
                return;
            }
            open_mpr(base, None, None);
        }
    });
    // Modality of a series of the study, as listed.
    let modality_of = move |uid: &str| {
        series.with_untracked(|list| {
            list.iter()
                .find(|s| s.series_uid == uid)
                .map(|s| s.modality.clone())
                .unwrap_or_default()
        })
    };
    // 3D: `cell` shows the volume rendering of `base`, the only 3D cell (a
    // 3D cell elsewhere goes back to its series); its view and settings are
    // kept if they are of this series (else those of its modality, a CT's or
    // an MR's presets), a volume that failed is built again.
    // Its PET and dose are those `carried` (by the cell an opening started
    // from), else the cell's own, when overlaid on `base` (or one of its MPR
    // planes), a dose as isosurfaces; any other is dropped, and of a PET and
    // a dose the PET is kept, the cell saying so (`vrt_overlays_kept`). A
    // cell already showing that 3D takes the overlays carried to it in place
    // of its own (`vrt_overlays_brought`).
    let show_vrt = move |cell: usize, store: &SeriesStore, carried: Carried| {
        vrt_volumes.retry(store);
        let base = store.series_uid().to_owned();
        let uid = vrt_uid(&base);
        assignments.update(|a| {
            for (other, shown) in a.iter_mut().enumerate() {
                if other == cell {
                    continue;
                }
                if let Some(series) = shown.as_deref().and_then(vrt_base).map(str::to_owned) {
                    *shown = Some(series);
                    states[other].set(ViewState::default());
                }
            }
        });
        let own = Carried {
            pet: pet[cell].get_untracked(),
            dose: dose[cell].get_untracked(),
        };
        if assignments.with_untracked(|a| a[cell].as_deref() != Some(uid.as_str())) {
            // Nothing of the 2D cell is drawn in 3D but a PET or a dose on its CT.
            let (kept_pet, kept_dose, note) = vrt_overlays_kept(carried, own, &base);
            let pet_kept = kept_pet.is_some();
            set_overlays(cell, kept_pet, kept_dose, note);
            presentations[cell].set(None);
            hidden_layers[cell].set(Vec::new());
            states[cell].set(ViewState::default());
            // A dose status is of a 2D opening (« dose affichée seule »…).
            let statuses = [pr_status, dose_status, rt_status]
                .into_iter()
                .chain((!pet_kept).then_some(pet_status));
            for status in statuses {
                if status.with_untracked(|s| s.as_ref().is_some_and(|(c, _)| *c == cell)) {
                    status.set(None);
                }
            }
            assignments.update(|a| a[cell] = Some(uid));
        } else if let Some((p, d, note)) = vrt_overlays_brought(carried, own, &base) {
            // Already the 3D of `base`: the overlays brought to it replace its own.
            set_overlays(cell, p, d, note);
        }
        // `can_open_vrt` let only a CT or an MR come here.
        let modality = Modality3d::from_dicom(&modality_of(&base)).unwrap_or(Modality3d::Ct);
        let mut next = vrt_states[cell].get_untracked();
        let changed = match next.as_mut() {
            Some(state) => state.set_base(&base, modality),
            None => {
                next = Some(VrtState::new(base, modality));
                true
            }
        };
        if changed {
            vrt_states[cell].set(next);
        }
        vrt_status.set(None);
    };
    // What the 3D of a PET cell needs to find and load its CT.
    let (vrt_client, vrt_store_for) = (client.clone(), store_for.clone());
    let on_vrt = Callback::new(move |open: VrtOpen| {
        if open == VrtOpen::WithMpr {
            // « MPR + 3D »: the planes of the active cell's acquired series in
            // cells 0–2 of a 2 × 2 grid, its 3D in cell 3, the crosshair at
            // the centre of the volume; the 3D alone in the active cell when
            // the MPR cannot hold the series.
            let Some(store) = active_store.get_untracked() else {
                vrt_status.set(Some(tr("3D : aucune série dans le viewport actif.").into()));
                return;
            };
            if mpr_busy.get_value() {
                return;
            }
            let cell = active.get_untracked().min(MAX_CELLS - 1);
            let before = assignments.with_untracked(|a| a[cell].clone());
            let base = store.source_store();
            let modality = modality_of(base.series_uid());
            mpr_busy.set_value(true);
            vrt_status.set(None);
            mpr_status.set(None);
            // The PET and the dose of the active cell go to the 3D as to the
            // planes: taken before the planes replace them.
            let carried = Carried {
                pet: pet[cell].get_untracked(),
                dose: dose[cell].get_untracked(),
            };
            // Takes the active cell's PET and dose now; runs once awaited.
            let planes = open_mpr_planes(base.clone(), [0, 1, 2]);
            leptos::task::spawn_local(async move {
                let refused = |message: String| {
                    mpr_busy.try_set_value(false);
                    vrt_status.try_set(Some(message));
                };
                let stack = match wait_stack(&base).await {
                    Ok(stack) => stack,
                    Err(e) => return refused(trf("3D indisponible : {e}", &[("e", e)])),
                };
                // Refused in 3D: no planes either.
                if let Err(refusal) = can_open_vrt(&stack, &modality) {
                    return refused(refusal.message());
                }
                if let MprAnd3d::VrtOnly(why) = mpr_and_3d(&stack, mpr_budget_bytes()) {
                    // Too large for the planes, not for the 3D (reduced): the
                    // 3D alone in the active cell, the layout kept.
                    mpr_busy.try_set_value(false);
                    // The cell was given something else meanwhile, or is gone.
                    if assignments.try_with_untracked(|a| a[cell].clone()) != Some(before) {
                        return;
                    }
                    show_vrt(cell, &base, Carried::default());
                    mpr_status.set(Some(vrt_only_message(&why)));
                    return;
                }
                mpr_status.try_set(Some(tr("MPR : chargement des images…").into()));
                let result = planes.await;
                mpr_busy.try_set_value(false);
                let volume = match result {
                    Ok(volume) => volume,
                    Err(e) => {
                        mpr_status.try_set(Some(trf("MPR indisponible : {e}", &[("e", e)])));
                        return;
                    }
                };
                if layout.try_set(Layout::new(2, 2)).is_some() {
                    // Gone meanwhile.
                    return;
                }
                show_vrt(3, &base, carried);
                active.set(3);
                crosshair.set(Some(Crosshair::on(&base, volume_center(&volume))));
                mpr_status.set(None);
            });
            return;
        }
        let cell = active.get_untracked().min(MAX_CELLS - 1);
        let Some(store) = active_store.get_untracked() else {
            vrt_status.set(Some(tr("3D : aucune série dans le viewport actif.").into()));
            return;
        };
        // An MPR plane opens the 3D of its acquired series.
        let base = store.source_store();
        let base_uid = base.series_uid().to_owned();
        let modality = modality_of(&base_uid);
        let before = assignments.with_untracked(|a| a[cell].clone());
        // A PET (a dose) opens the 3D of the CT or MR of its frame of
        // reference, the PET fused (the dose overlaid) into it: the series it
        // was fused onto before « TEP seule » (the dose was overlaid on),
        // else the one `choose_3d_base` picks among the study's CT and MR
        // series (CT first).
        let from_pet = is_pet_uid(&base_uid);
        let from_dose = !from_pet && is_dose_uid(&base_uid);
        let search = (from_pet || from_dose).then(|| {
            // The kept base counts only when it is a CT or an MR (« TEP
            // seule » may have kept a series of another modality).
            let known = if from_pet {
                pet_vrt_base_3d(pet[cell].get_untracked().as_ref(), &base_uid, modality_of)
            } else {
                dose_vrt_base_3d(dose[cell].get_untracked().as_ref(), &base_uid, modality_of)
            };
            let bases: Vec<SeriesSummary> = if known.is_some() {
                Vec::new()
            } else {
                series.with_untracked(|list| vrt_base_series(list))
            };
            (known, bases)
        });
        let (client, store_for) = (vrt_client.clone(), vrt_store_for.clone());
        leptos::task::spawn_local(async move {
            let unavailable = |e: String| {
                vrt_status.try_set(Some(trf("3D indisponible : {e}", &[("e", e)])));
            };
            let stack = match wait_stack(&base).await {
                Ok(stack) => stack,
                Err(e) => return unavailable(e),
            };
            // The cell was given something else meanwhile, or is gone.
            let unchanged =
                || assignments.try_with_untracked(|a| a[cell].clone()) == Some(before.clone());
            if !unchanged() {
                return;
            }
            let Some((known, bases)) = search else {
                match can_open_vrt(&stack, &modality) {
                    Ok(()) => show_vrt(cell, &base, Carried::default()),
                    Err(refusal) => {
                        vrt_status.try_set(Some(refusal.message()));
                    }
                }
                return;
            };
            // The instance a new overlay of the dose shows.
            let instance = from_dose
                .then(|| {
                    let infos = dose_infos(&stack);
                    oxideviewer_core::rtdose::choose_instance(&infos)
                        .map(|i| infos[i].sop_uid.clone())
                })
                .flatten();
            let base_3d_uid = match known {
                Some(uid) => uid,
                None => {
                    let stacks = candidate_stacks(&client, &bases).await;
                    // Before any side effect: the cell may have changed.
                    if !unchanged() {
                        return;
                    }
                    let own = studies.sibling_series(&base_uid);
                    let own: Vec<&str> = own.iter().map(String::as_str).collect();
                    match choose_3d_base(&stack, &base_candidates(&stacks), &own) {
                        Ok(uid) => uid,
                        Err(_) => {
                            let text = if from_pet {
                                tr("3D : aucune CT dans le repère de la TEP.")
                            } else {
                                tr("3D : aucune CT dans le repère de la dose.")
                            };
                            vrt_status.try_set(Some(text.into()));
                            return;
                        }
                    }
                }
            };
            let base_3d = store_for(&base_3d_uid);
            let base_3d_stack = match wait_stack(&base_3d).await {
                Ok(stack) => stack,
                Err(e) => return unavailable(e),
            };
            if !unchanged() {
                return;
            }
            match can_open_vrt(&base_3d_stack, &modality_of(&base_3d_uid)) {
                Ok(()) => {
                    // The tab may have been edited while the series loaded.
                    let carried = if from_pet {
                        let display = pet[cell].try_get_untracked().flatten();
                        Carried {
                            pet: Some(pet_vrt_display(display.as_ref(), &base_uid, &base_3d_uid)),
                            dose: None,
                        }
                    } else {
                        let display = dose[cell].try_get_untracked().flatten();
                        Carried {
                            pet: None,
                            dose: dose_vrt_display(
                                display.as_ref(),
                                &base_uid,
                                &base_3d_uid,
                                instance.as_deref(),
                            ),
                        }
                    };
                    show_vrt(cell, &base_3d, carried);
                }
                Err(refusal) => {
                    vrt_status.try_set(Some(refusal.message()));
                }
            }
        });
    });
    // Whether the active cell shows a 3D: the toolbar's « 3D » becomes « 2D ».
    let active_is_vrt = Memo::new(move |_| {
        let cell = active.get().min(MAX_CELLS - 1);
        assignments.with(|a| a[cell].as_deref().and_then(vrt_base).is_some())
    });
    // « Pixels nets »: the user's preference, for every cell; written as a deviation from
    // the site's (or the application's) smoothing, nothing when it matches it.
    let user_prefs = use_context::<crate::preferences::UserPreferences>();
    let sharp_pixels =
        Signal::derive(move || user_prefs.is_some_and(|p| !p.resolved.with(|r| r.smooth)));
    let on_sharp_pixels = Callback::new(move |()| {
        let Some(prefs) = user_prefs else {
            return;
        };
        let smooth = !prefs.resolved.with_untracked(|r| r.smooth);
        let below = crate::preferences::Resolved::from_layers(
            &prefs.site(),
            &crate::preferences::Preferences::default(),
        )
        .smooth;
        prefs.update(|p| p.display.smooth = (smooth != below).then_some(smooth));
    });
    let on_reset = reset_callback(
        states,
        active,
        active_is_vrt,
        active_store,
        mpr_orientations,
        pet,
        dose,
    );
    // Why the active cell cannot show a slab (BF-04; the « Épaisseur » menu says it), `None`
    // when it can: a grey stack of several images, acquired or an MPR plane.
    let slab_unavailable = Memo::new(move |_| -> Option<String> {
        let cell = active.get().min(MAX_CELLS - 1);
        let uid = assignments.with(|a| a[cell].clone());
        let why = match grey_image_store(uid.as_deref(), is_document_uid, || active_store.get()) {
            Err(why) => why,
            Ok(store) => {
                let stack = store?.stack().and_then(Result::ok)?;
                if stack
                    .instances
                    .first()
                    .is_some_and(oxideviewer_core::rtdose::is_rtdose)
                {
                    "dose RT"
                } else if stack.len() < 2 {
                    "une seule image"
                } else {
                    return None;
                }
            }
        };
        Some(trf(
            "Épaisseur indisponible : {why}",
            &[("why", tr(why).to_owned())],
        ))
    });
    // Why the active cell takes no CT window preset (the « Fenêtres CT » menu says it, its
    // keys do nothing), `None` when it does: a grey image of a CT series, acquired or an MPR
    // plane of one (the modality of the source series), a PET or a dose fused on it or not.
    let window_presets_unavailable = Memo::new(move |_| -> Option<String> {
        let cell = active.get().min(MAX_CELLS - 1);
        let uid = assignments.with(|a| a[cell].clone());
        let why = match grey_image_store(uid.as_deref(), is_document_uid, || active_store.get()) {
            Err(why) => why,
            Ok(store) => match store.and_then(|s| s.source_store().stack()?.ok()) {
                // Modality not known yet: no window the series would then keep as the user's.
                None => "série en chargement",
                Some(stack) => {
                    let modality = stack
                        .instances
                        .first()
                        .and_then(|m| m.raw.str(dicom_dictionary_std::tags::MODALITY));
                    crate::window_presets::refusal(modality.as_deref())?
                }
            },
        };
        Some(trf(
            "Fenêtres CT indisponibles : {why}",
            &[("why", tr(why).to_owned())],
        ))
    });
    // What `K` (or the star) would mark in the active cell (BF-26, decision 3), or why not:
    // the instance shown, the central one of a slab, with the cell's presentation state when it
    // references that image (decision 5).
    let key_candidate = {
        let store_for = store_for.clone();
        Memo::new(move |_| -> Result<KeyImage, KeyRefusal> {
            let cell = active.get().min(MAX_CELLS - 1);
            let uid = assignments
                .with(|a| a[cell].clone())
                .ok_or(KeyRefusal::NoImage)?;
            // A 3D view: a capture of what it shows, in its base series' study.
            if let Some(base) = vrt_base(&uid) {
                let stack = store_for(base)
                    .stack()
                    .and_then(Result::ok)
                    .ok_or(KeyRefusal::NoImage)?;
                return key_images::markable(&Shown {
                    stack: &stack,
                    slice: None,
                    view: key_images::ShownView::Capture {
                        source_series: base,
                    },
                    slab: None,
                    presentation: None,
                });
            }
            if is_document_uid(&uid) {
                return Err(KeyRefusal::Document);
            }
            if video_base(&uid).is_some() {
                return Err(KeyRefusal::Video);
            }
            let store = store_for(&uid);
            if store.is_video() == Some(true) {
                return Err(KeyRefusal::Video);
            }
            let slide = store.is_slide() == Some(true);
            let stack = store
                .stack()
                .and_then(Result::ok)
                .ok_or(KeyRefusal::NoImage)?;
            let (slice, slab) = states[cell].with(|s| (s.slice, s.slab));
            // Only a slab of at least two images is one (`Viewport`'s `effective_slab`).
            let slab = slab.zip(slice).and_then(|(slab, slice)| {
                (store.slab_frames(slice, slab).len() >= 2).then_some(slab)
            });
            let presentation = presentations[cell]
                .get()
                .and_then(|sop| presentation_states.summary(&sop));
            let base = store.source_store();
            let plane_name = store.mpr().map(|(plane, _, _)| format!("{plane:?}"));
            let view = match &plane_name {
                Some(plane_name) => key_images::ShownView::Mpr {
                    base_series: base.series_uid(),
                    plane_name,
                },
                None if slide => key_images::ShownView::Capture {
                    source_series: store.series_uid(),
                },
                None => key_images::ShownView::Native,
            };
            key_images::markable(&Shown {
                stack: &stack,
                slice,
                view,
                slab,
                presentation: presentation.as_ref(),
            })
        })
    };
    // Makes the image of key image `candidate` of cell `cell` (an MPR plane: its values, now;
    // a 3D view or a slide: its pixels, captured) and marks it with `title`; says why not.
    let make_key_image = {
        let store_for = store_for.clone();
        move |cell: usize, candidate: KeyImage, title: oxideviewer_core::kos::KeyObjectTitle| {
            let Some(derived) = candidate.derived.clone() else {
                return;
            };
            let Some(uid) = assignments.with_untracked(|a| a[cell].clone()) else {
                return;
            };
            let source_store = store_for(&derived.source_series);
            let Some(source) = source_store
                .stack()
                .and_then(Result::ok)
                .and_then(|s| s.instances.first().cloned())
            else {
                key_status.set(Some(
                    tr("Image clé : série source indisponible.").to_owned(),
                ));
                return;
            };
            let study = candidate.study_uid.clone();
            let slot = key_images.derived_slot(&study);
            let fail = move |e: String| {
                key_status.try_set(Some(trf("Image clé non créée : {e}", &[("e", e)])));
            };
            let next = slot.1 + 1;
            let done = move |image: KeyImage| {
                key_images.derived_made(&study, &image.series_uid, next);
                key_images.toggle(image, title.clone());
                key_status.try_set(None);
            };
            match &derived.view {
                key_images::DerivedView::Plane { slab, .. } => {
                    let store = store_for(&uid);
                    let Some(slice) = candidate.slice else {
                        return;
                    };
                    let frame = match slab {
                        Some(slab) => match store.slab_frame(slice, *slab) {
                            crate::data::SlabFrame::Ready(frame) => Some(frame),
                            _ => None,
                        },
                        None => store.frame_now(slice),
                    };
                    let Some(frame) = frame.filter(|f| !f.is_color()) else {
                        fail(tr("image en cours de calcul, réessayez").to_owned());
                        return;
                    };
                    let window = states[cell]
                        .with_untracked(|s| s.voi)
                        .map(|v| (v.center, v.width));
                    let oblique = store.mpr().is_some_and(|(_, _, grid)| !grid.is_lattice());
                    match key_images::make_plane_image(
                        candidate,
                        &frame.values,
                        (frame.width, frame.height),
                        window,
                        &source,
                        slot.clone(),
                        oblique,
                    ) {
                        Ok(image) => done(image),
                        Err(e) => fail(e),
                    }
                }
                key_images::DerivedView::Capture => {
                    let what = if vrt_base(&uid).is_some() {
                        "Rendu 3D"
                    } else {
                        "Lame entière"
                    };
                    let derivation = match source.raw.i32(dicom_dictionary_std::tags::SERIES_NUMBER)
                    {
                        Some(n) => format!("{what} de la série {n}"),
                        None => what.to_owned(),
                    };
                    leptos::task::spawn_local(async move {
                        let pixels = crate::capture::viewport_rgb(cell).await;
                        let (rgb, w, h) = match pixels {
                            Ok(p) => p,
                            Err(e) => {
                                fail(e.as_string().unwrap_or_else(|| format!("{e:?}")));
                                return;
                            }
                        };
                        match key_images::make_capture_image(
                            candidate,
                            &rgb,
                            (w, h),
                            &source,
                            slot,
                            derivation,
                        ) {
                            Ok(image) => done(image),
                            Err(e) => fail(e),
                        }
                    });
                }
            }
        }
    };
    // Marks or unmarks it with the current title (`K`, the star), else says why not.
    // An image to make (an MPR plane, a 3D view, a slide) is made, unless that plane is marked
    // with the title already: then it is unmarked.
    let on_key_image = Callback::new(move |()| match key_candidate.get_untracked() {
        Ok(image) => {
            let title = key_images.title_untracked();
            if image.derived.is_some() && !untrack(|| key_images.has_mark(&image, &title)) {
                let cell = active.get_untracked().min(MAX_CELLS - 1);
                make_key_image(cell, image, title);
                return;
            }
            key_images.toggle(image, title);
            key_status.set(None);
        }
        Err(refusal) => key_status.set(Some(refusal.message().to_owned())),
    });
    let key_image_on = Signal::derive(move || {
        let title = key_images.title();
        key_candidate.with(|c| c.as_ref().is_ok_and(|k| key_images.has_mark(k, &title)))
    });
    let key_image_refusal = Signal::derive(move || {
        key_candidate.with(|c| c.as_ref().err().map(|r| r.message().to_owned()))
    });
    // A refusal is about the cell it was given for.
    Effect::new(move |_| {
        active.track();
        assignments.track();
        if key_status.with_untracked(Option::is_some) {
            key_status.set(None);
        }
    });
    // The cells of the other MPR planes of the active cell's base: Shift + a slab of the menu
    // goes to them too (BF-04 task 8).
    let slab_peers = Signal::derive(move || {
        let cells = layout.get().cells();
        let cell = active.get().min(MAX_CELLS - 1);
        assignments
            .with(|a| crate::components::slab_menu::mpr_peer_cells(a, cells, cell))
            .into_iter()
            .map(|c| states[c])
            .collect::<Vec<_>>()
    });
    // « 2D »: the active 3D cell shows its series' slices again, as a 3D cell
    // does when another opens (its 3D view and settings kept for a return).
    let on_2d = Callback::new(move |()| {
        let cell = active.get_untracked().min(MAX_CELLS - 1);
        let Some(series) = assignments
            .with_untracked(|a| a[cell].as_deref().and_then(vrt_base).map(str::to_owned))
        else {
            return;
        };
        states[cell].set(ViewState::default());
        assignments.update(|a| a[cell] = Some(series));
        vrt_status.set(None);
    });
    // The 3D volumes of the series the visible 3D cells show, and only those.
    Effect::new({
        let store_for = store_for.clone();
        move |_| {
            let cells = layout.get().cells();
            let mut used: Vec<String> = assignments.with(|a| {
                a.iter()
                    .take(cells)
                    .flatten()
                    .filter_map(|uid| vrt_base(uid).map(str::to_owned))
                    .collect()
            });
            used.dedup();
            // Reduced to the GPU's texture size: known once a 3D cell has
            // made its renderer.
            if vrt_limits_read.get() {
                for uid in &used {
                    vrt_volumes.ensure(&store_for(uid));
                }
            }
            vrt_volumes.retain(&used);
        }
    });
    // The surface masks of the same series, and only those: what the tabs show of their
    // segmentation layers and of the structure sets drawn on them, built a slice at a time
    // and updated once each stroke is over (`settled`, tracked by `surface_request`).
    Effect::new({
        let store_for = store_for.clone();
        move |_| {
            let cells = layout.get().cells();
            let mut used: Vec<String> = assignments.with(|a| {
                a.iter()
                    .take(cells)
                    .flatten()
                    .filter_map(|uid| vrt_base(uid).map(str::to_owned))
                    .collect()
            });
            used.dedup();
            // Planned within the GPU's texture size, as the volume.
            if vrt_limits_read.get() {
                for uid in &used {
                    if let Some(request) = surface_request(&store_for(uid), structure_sets) {
                        surface_store.ensure(uid, request);
                    }
                }
            }
            surface_store.retain(&used);
        }
    });
    // Moving the crosshair shows, in every MPR viewport, the image through it;
    // scrolling an MPR viewport moves the crosshair along that plane's normal;
    // turning the planes of a base series makes their stacks again
    // (`crate::mpr_orientations`).
    crate::mpr_orientations::crosshair_effects(
        crosshair,
        states,
        assignments,
        stores.clone(),
        mpr_orientations,
        annotations,
    );
    // The slabs of the MPR planes, for the crosshair of the other planes, and the planes drawn
    // in the 3D of their base (BF-04 task 8).
    let shown_cells = Signal::derive(move || layout.get().cells());
    provide_context(crate::mpr_orientations::MprSlabs::new(
        states,
        assignments,
        shown_cells,
        stores.clone(),
    ));
    let plane_outlines = crate::mpr_orientations::plane_outlines(
        crosshair,
        assignments,
        shown_cells,
        stores.clone(),
        mpr_orientations,
    );
    if debug {
        crate::mpr_orientations::install_debug_hooks(
            mpr_orientations,
            states,
            assignments,
            stores.clone(),
        );
    }

    // A segment clicked in the right panel (target button): selected, the
    // active viewport on the middle one of its slices; in an MPR plane, the
    // crosshair on the centre of its pixels in that slice of the source
    // series; in the 3D of its series, the crosshair there too and the
    // camera recentred on it.
    // The long axis' button under a segment: the same, on that slice.
    let show_seg = Callback::new(move |(seg, segment, slice): ShowSlice| {
        let Some(store) = panel_store.get_untracked() else {
            return;
        };
        // A segmentation of the PET fused in the cell: the point of the PET's labelmap, shown
        // on the series the PET is fused onto.
        if let Some(pet_store) = panel_pet_store
            .get_untracked()
            .filter(|p| p.segmentations_untracked().contains(&seg))
        {
            let Some(slice) = slice.or_else(|| seg.with_labelmap(|m| m.middle_slice_with(segment)))
            else {
                return;
            };
            seg.active().set(segment);
            let Some(point) = pet_store
                .stack_untracked()
                .and_then(Result::ok)
                .and_then(|stack| stack.plane(slice))
                .zip(seg.with_labelmap(|m| m.label_centroid(slice, segment)))
                .map(|(plane, (col, row))| plane.pixel_to_world(col, row))
            else {
                return;
            };
            let cell = panel_cell.get_untracked();
            let in_3d = assignments
                .with_untracked(|a| keeps_3d_for(store.series_uid(), a[cell].as_deref()));
            if in_3d {
                target_in_3d(cell, &store, point);
            } else if store.mpr().is_some() {
                crosshair.set(Some(Crosshair::on(&store, point)));
            } else if let Some(stack) = store.stack_untracked().and_then(Result::ok)
                && let Some(normal) = stack.plane(0).map(|p| p.normal())
                && let Some(i) = nearest_parallel_slice(&stack, normal, point)
            {
                states[cell].update(|s| s.show_slice(i, stack.len()));
            }
            return;
        }
        let Some(slice) = slice.or_else(|| seg.with_labelmap(|m| m.middle_slice_with(segment)))
        else {
            return;
        };
        seg.active().set(segment);
        let Some(stack) = store.source_store().stack().and_then(Result::ok) else {
            return;
        };
        let cell = panel_cell.get_untracked();
        let in_3d =
            assignments.with_untracked(|a| keeps_3d_for(store.series_uid(), a[cell].as_deref()));
        if store.mpr().is_some() || in_3d {
            if let Some((col, row)) = seg.with_labelmap(|m| m.label_centroid(slice, segment))
                && let Some(plane) = stack.plane(slice)
            {
                let point = plane.pixel_to_world(col, row);
                if in_3d {
                    target_in_3d(cell, &store, point);
                } else {
                    crosshair.set(Some(Crosshair::on(&store, point)));
                }
            }
        } else {
            states[cell].update(|s| s.show_slice(slice, stack.len()));
        }
    });
    let on_show_seg =
        Callback::new(move |(seg, segment): ShowTarget| show_seg.run((seg, segment, None)));

    // Reference lines: the image of the active viewport, as cut by the others.
    let reference_lines = RwSignal::new(crate::preferences::with_current(|p| p.reference_lines));
    // `active_store` creates the store if no view did yet: `stores` is not
    // tracked, so a store missing here would never be seen.
    let reference = Memo::new(move |_| -> Option<ReferenceSource> {
        if !reference_lines.get() {
            return None;
        }
        let cell = active.get().min(MAX_CELLS - 1);
        // A 3D cell shows no image to cut the others with.
        if assignments.with(|a| a[cell].as_deref().and_then(vrt_base).is_some()) {
            return None;
        }
        let store = active_store.get()?;
        let stack = store.stack()?.ok()?;
        let (slice, slab) = states[cell].with(|s| (s.slice, s.slab));
        let slice = slice?;
        // A slab the cell shows (two images in it at least): its bounds about the line.
        let slab = slab.filter(|s| store.slab_frames(slice, *s).len() >= 2);
        ReferenceSource::new(
            store.series_uid(),
            Some(store.study_uid()),
            &stack,
            slice,
            store.mpr().is_some(),
        )
        .map(|r| r.with_slab(slab.map(|s| s.thickness_mm)))
    });

    // Synchronisation: the other viewports follow the active one.
    // As the user left them (BF-28): the toolbar's toggles write the preference, the automatic
    // ones below (« Synchroniser ici », « Comparer ») do not.
    let sync_slices = RwSignal::new(crate::preferences::with_current(|p| p.sync_slices));
    let sync_voi = RwSignal::new(crate::preferences::with_current(|p| p.sync_voi));
    // The cell Shift + wheel just moved alone and its slice (BF-06): the
    // synchronisation leaves the others where they are for that move.
    let moved_alone = StoredValue::new(None::<(usize, usize)>);
    Effect::new({
        let stores = stores.clone();
        move |_| {
            let (follow_slices, follow_voi) = (sync_slices.get(), sync_voi.get());
            let cell = active.get().min(MAX_CELLS - 1);
            let (slice, voi, color) = states[cell].with(|s| (s.slice, s.voi, s.color));
            let links = sync_links.get();
            let alone = moved_alone.get_value();
            moved_alone.set_value(None);
            if !(follow_slices || follow_voi)
                || (alone.is_some() && alone == slice.map(|s| (cell, s)))
            {
                return;
            }
            let store_of = |cell: usize| {
                let uid = assignments.with_untracked(|a| a[cell].clone())?;
                let store = stores.borrow().get(&uid).cloned()?;
                let stack = store.stack()?.ok()?;
                Some((store, stack))
            };
            let Some((source, stack)) = store_of(cell) else {
                return;
            };
            let Some(slice) = slice.filter(|&s| s < stack.len()) else {
                return;
            };
            let meta = stack.meta(slice);
            let modality = meta.raw.str(dicom_dictionary_std::tags::MODALITY);
            let is_colour = |m: &InstanceMeta| m.pixel.as_ref().is_some_and(|p| p.is_color());
            let colour = is_colour(meta);
            let center = stack
                .plane(slice)
                .zip(meta.pixel.as_ref())
                .map(|(plane, pixel)| {
                    let point = plane.pixel_to_world(
                        f64::from(pixel.columns) / 2.0,
                        f64::from(pixel.rows) / 2.0,
                    );
                    (point, plane.normal())
                });
            for other in (0..layout.get_untracked().cells()).filter(|&c| c != cell) {
                let Some((store, other_stack)) = store_of(other) else {
                    continue;
                };
                let first = other_stack.meta(0);
                // Two series linked by « Synchroniser ici » (frames of
                // reference that differ): by position, with the link's offset.
                let link =
                    crate::sync_links::linked(&links, source.series_uid(), store.series_uid());
                let index = if !follow_slices || source.mpr().is_some() || store.mpr().is_some() {
                    None
                } else if let Some(link) = link {
                    SlicePlace::of(&stack, slice)
                        .and_then(|at| linked_slice(link, source.series_uid(), at, &other_stack))
                } else if meta.frame_of_reference_uid.is_some()
                    && first.frame_of_reference_uid == meta.frame_of_reference_uid
                    && let Some((point, normal)) = center
                {
                    nearest_parallel_slice(&other_stack, normal, point)
                } else {
                    None
                };
                if let Some(index) = index
                    && states[other].with_untracked(|s| s.slice) != Some(index)
                {
                    states[other].update(|s| s.slice = Some(index));
                }
                if !follow_voi {
                    continue;
                }
                let same_modality = first.raw.str(dicom_dictionary_std::tags::MODALITY) == modality;
                match window_sync(colour, is_colour(first), same_modality) {
                    WindowSync::Window
                        if voi.is_some() && states[other].with_untracked(|s| s.voi) != voi =>
                    {
                        // The propagated window counts as the user's.
                        states[other].update(|s| {
                            s.voi = voi;
                            s.user_voi = true;
                        });
                    }
                    WindowSync::Colour if states[other].with_untracked(|s| s.color) != color => {
                        states[other].update(|s| {
                            s.color = color;
                            s.user_color = true;
                        });
                    }
                    _ => {}
                }
            }
        }
    });

    // The stores, for the cells' link offsets.
    let link_stores = stores.clone();
    // A cell as the links weigh it (BF-06 decision 3): the acquired stack it
    // shows (never an MPR plane), its study, frame of reference and shown
    // slice (tracked; `untrack` it in a handler).
    let link_cell = {
        let stores = stores.clone();
        move |cell: usize| -> Option<crate::sync_links::LinkCell> {
            let uid = assignments.with(|a| a.get(cell).cloned().flatten())?;
            // The `stores` map is not reactive: followed through `opened`, so
            // that the menu's note and refusal see a store created after the
            // cell was assigned.
            opened.track();
            let store = stores.borrow().get(&uid).cloned()?;
            if store.mpr().is_some() {
                return None;
            }
            let stack = store.stack()?.ok()?;
            let last = stack.len().checked_sub(1)?;
            let slice = states[cell]
                .with(|s| s.slice)
                .unwrap_or(stack.len() / 2)
                .min(last);
            Some(crate::sync_links::LinkCell {
                study: studies.study_of(&uid),
                frame: stack.meta(0).frame_of_reference_uid.clone(),
                place: SlicePlace::of(&stack, slice),
                series: uid,
            })
        }
    };
    // The active cell and the other visible cells, as the links weigh them.
    let link_cells = {
        let link_cell = link_cell.clone();
        move || -> Option<(crate::sync_links::LinkCell, Vec<crate::sync_links::LinkCell>)> {
            let cell = active.get().min(MAX_CELLS - 1);
            let me = link_cell(cell)?;
            let others = (0..layout.get().cells())
                .filter(|&c| c != cell)
                .filter_map(&link_cell)
                .collect();
            Some((me, others))
        }
    };
    // Why the synchronisation leaves visible cells where they are: series of
    // two studies without a common frame of reference, not linked.
    let sync_note = {
        let link_cells = link_cells.clone();
        Memo::new(move |_| {
            let (me, others) = link_cells()?;
            sync_links
                .with(|links| crate::sync_links::unlinked_frames(&me, &others, links))
                .then(|| tr("Repères différents : utilisez « Synchroniser ici »").to_owned())
        })
    };
    // Why « Synchroniser ici » would link nothing from the active cell.
    let sync_here_refusal = {
        let link_cells = link_cells.clone();
        Memo::new(move |_| {
            let linkable = link_cells().is_some_and(|(me, others)| {
                !crate::sync_links::links_here(&me, &others).is_empty()
            });
            (!linkable).then(|| {
                tr("Aucune case visible d'un autre examen, parallèle et sans repère commun, à lier à la case active")
                    .to_owned()
            })
        })
    };
    // Whether the active cell's series is linked.
    let unlink_available = Memo::new(move |_| {
        let cell = active.get().min(MAX_CELLS - 1);
        let Some(uid) = assignments.with(|a| a[cell].clone()) else {
            return false;
        };
        sync_links.with(|links| links.iter().any(|l| l.involves(&uid)))
    });
    // The slice synchronisation as it was before the first link turned it on: given back
    // once the last link is broken.
    let sync_before_links = StoredValue::new(None::<bool>);
    // « Synchroniser ici » (`L`): the active cell linked with each visible
    // parallel cell of another study without a common frame of reference, at
    // the slices they show; the slices synchronised from then on.
    let on_sync_here = Callback::new({
        let link_cells = link_cells.clone();
        move |()| {
            let Some((me, others)) = untrack(&link_cells) else {
                return;
            };
            let made = crate::sync_links::links_here(&me, &others);
            if made.is_empty() {
                return;
            }
            if sync_links.with_untracked(Vec::is_empty) {
                sync_before_links.set_value(Some(sync_slices.get_untracked()));
            }
            sync_links.update(|links| *links = crate::sync_links::with_links(links, made));
            sync_slices.set(true);
        }
    });
    // « Délier » (or `L` again): the links of the active cell's series broken; the last one
    // gone, the slice synchronisation as it was before them.
    let on_unlink = Callback::new(move |()| {
        let cell = active.get_untracked().min(MAX_CELLS - 1);
        let Some(uid) = assignments.with_untracked(|a| a[cell].clone()) else {
            return;
        };
        if sync_links.with_untracked(|links| links.iter().any(|l| l.involves(&uid))) {
            sync_links.update(|links| *links = crate::sync_links::without(links, &uid));
            if sync_links.with_untracked(Vec::is_empty)
                && let Some(before) = sync_before_links.get_value()
            {
                sync_before_links.set_value(None);
                sync_slices.set(before);
            }
        }
    });
    // Shift + wheel moved `cell` alone: the offsets of its links follow
    // (`sync_links::refit`), the other cells stay where they are.
    let on_slice_alone = Callback::new({
        let link_cell = link_cell.clone();
        move |cell: usize| {
            untrack(|| {
                let Some(me) = link_cell(cell) else {
                    return;
                };
                let Some(place) = me.place else {
                    return;
                };
                let links = sync_links.get();
                if !links.iter().any(|l| l.involves(&me.series)) {
                    return;
                }
                let visible = layout.get().cells();
                let partner_place = |series: &str| {
                    (0..visible)
                        .filter(|&c| c != cell)
                        .filter_map(&link_cell)
                        .find(|c| c.series == series)
                        .and_then(|c| c.place)
                };
                let refitted = crate::sync_links::refit(&links, &me.series, place, partner_place);
                if let Some(slice) = states[cell].with(|s| s.slice) {
                    moved_alone.set_value(Some((cell, slice)));
                }
                sync_links.set(refitted);
            })
        }
    });

    // « Comparer » (BF-06, EF-06.2): the series of the active cell (an MPR
    // plane or a 3D counts as its series), if it is an image series of an
    // open study.
    let compare_left = move || -> Option<SeriesSummary> {
        let cell = active.get().min(MAX_CELLS - 1);
        let uid = assignments.with(|a| a[cell].clone())?;
        let uid = cell_source(&uid).to_owned();
        series.with(|list| {
            list.iter()
                .find(|s| s.series_uid == uid && is_image_series(s))
                .cloned()
        })
    };
    // The studies « Comparer » offers (UID, badge), the most recent prior first.
    let compare_offered = Memo::new(move |_| -> Vec<(String, String)> {
        if studies.len() < 2 {
            return Vec::new();
        }
        let left_study = compare_left()
            .map(|s| s.study_uid)
            .or_else(|| studies.current_uid());
        crate::sync_links::compare_studies(&studies.uids(), left_study.as_deref())
            .into_iter()
            .map(|uid| {
                let label = studies
                    .badge_of(&uid)
                    .map(|b| b.text)
                    .unwrap_or_else(|| uid.clone());
                (uid, label)
            })
            .collect()
    });
    let compare_choice = RwSignal::new(None::<String>);
    let compare_refusal = Memo::new(move |_| {
        if compare_offered.with(Vec::is_empty) {
            Some(tr("Ouvrez un examen antérieur pour comparer").to_owned())
        } else if compare_left().is_none() {
            Some(tr("Aucune série d'images dans la case active").to_owned())
        } else {
            None
        }
    });
    let on_compare = Callback::new({
        let (client, store_for) = (client.clone(), store_for.clone());
        move |()| {
            let Some(left) = untrack(compare_left) else {
                return;
            };
            let offered: Vec<String> = compare_offered
                .get_untracked()
                .into_iter()
                .map(|(uid, _)| uid)
                .collect();
            let Some(prior) = crate::sync_links::compare_target(
                &offered,
                compare_choice.get_untracked().as_deref(),
            ) else {
                return;
            };
            // Candidates: the image series of the prior of the same modality,
            // whose stacks give their normals to `match_series`.
            let candidates: Vec<SeriesSummary> =
                crate::sync_links::same_modality(&left, &studies.series_of_untracked(&prior))
                    .into_iter()
                    .filter(is_image_series)
                    .collect();
            layout.set(Layout::new(1, 2));
            assign(0, left.series_uid.clone());
            sync_slices.set(true);
            let (client, left_store) = (client.clone(), store_for(&left.series_uid));
            leptos::task::spawn_local(async move {
                let Ok(left_stack) = wait_stack(&left_store).await else {
                    return;
                };
                let stacks = candidate_stacks(&client, &candidates).await;
                // The reader put something else on the left meanwhile.
                if assignments.try_with_untracked(|a| a[0].clone())
                    != Some(Some(left.series_uid.clone()))
                {
                    return;
                }
                let facts: Vec<SeriesFacts> = stacks
                    .iter()
                    .map(|(s, stack)| SeriesFacts::of(s, Some(stack)))
                    .collect();
                match match_series(&SeriesFacts::of(&left, Some(&left_stack)), &facts) {
                    Some(index) => {
                        assign(1, stacks[index].0.series_uid.clone());
                        active.try_set(0);
                    }
                    None => {
                        assignments.try_update(|a| a[1] = None);
                        states[1].try_set(ViewState::default());
                        compare_status.try_set(Some((
                            1,
                            trf(
                                "Aucune série correspondante dans l'examen {study} : glissez-en une ici",
                                &[("study", studies.name_of(&prior))],
                            ),
                        )));
                        active.try_set(0);
                    }
                }
            });
        }
    });

    // Double-click in the 3D of `cell`: the crosshair on the picked point
    // (the MPR planes follow it), a structure picked selected in its set
    // (its row in « RT Struct ») and, with slice synchronisation, every stack
    // of its frame of reference on its slice nearest the point, as the
    // synchronisation does between stacks. Driven by the event, not by the
    // crosshair, which the MPR planes also move.
    let on_vrt_pick = Callback::new({
        let stores = stores.clone();
        move |(cell, point, key): (usize, Vec3, Option<SurfaceKey>)| {
            let Some(base) = assignments
                .with_untracked(|a| a[cell].as_deref().and_then(vrt_base).map(str::to_owned))
            else {
                return;
            };
            let Some(source) = stores.borrow().get(&base).cloned() else {
                return;
            };
            crosshair.set(Some(Crosshair::on(&source, point)));
            if let Some(SurfaceKey::Structure { set, roi }) = &key
                && let Some(set) = structure_sets.get(set)
                && set.selected.get_untracked() != Some(*roi)
            {
                set.selected.set(Some(*roi));
            }
            if !sync_slices.get_untracked() {
                return;
            }
            let Some(frame) = source
                .stack()
                .and_then(Result::ok)
                .and_then(|stack| stack.meta(0).frame_of_reference_uid.clone())
            else {
                return;
            };
            for other in (0..layout.get_untracked().cells()).filter(|&c| c != cell) {
                // Neither a 3D nor a report cell: not in `stores`.
                let Some(store) = assignments
                    .with_untracked(|a| a[other].clone())
                    .and_then(|uid| stores.borrow().get(&uid).cloned())
                else {
                    continue;
                };
                // MPR planes follow the crosshair.
                if store.mpr().is_some() {
                    continue;
                }
                let Some(stack) = store.stack().and_then(Result::ok) else {
                    continue;
                };
                if stack.is_empty()
                    || stack.meta(0).frame_of_reference_uid.as_deref() != Some(&frame)
                {
                    continue;
                }
                let shown = states[other].with_untracked(|s| s.slice);
                let Some(normal) = stack
                    .plane(shown.unwrap_or(0).min(stack.len() - 1))
                    .map(|p| p.normal())
                else {
                    continue;
                };
                if let Some(index) = nearest_parallel_slice(&stack, normal, point)
                    && shown != Some(index)
                {
                    states[other].update(|s| s.slice = Some(index));
                }
            }
        }
    });

    // A read-only album hides the segmentation tools: nothing drawn could be
    // saved. Only the measurements panel is shown.
    let writable = WriteAccess::current();
    // Segmentations of the active series to list (a read-only album shows
    // them too, without tools).
    let has_legend = move || {
        panel_store.with(|s| {
            s.as_ref()
                .is_some_and(|s| !shown_segmentations(s).is_empty())
        })
    };
    // The Segmentation tab exists when a segmentation is present: one of the
    // active series, loaded or painted with the workflow (its legend), one
    // loading, or the outcome of the last load or export to read.
    let segmentation_tab =
        move || has_legend() || seg_loads.any() || seg_status.with(Option::is_some);
    // The RT Struct tab exists when the study holds an RTSTRUCT series (or a
    // structure set is loaded).
    let rtstruct_tab = Memo::new(move |_| {
        series.with(|list| list.iter().any(is_rtstruct_series))
            || structure_sets.sets().with(|sets| !sets.is_empty())
    });
    // The « Dose » tab exists when the study holds an RTDOSE series.
    let dose_tab = Memo::new(move |_| series.with(|list| list.iter().any(is_dose_series)));
    // The « Plan » tab exists when the study holds an RTPLAN series.
    let plan_tab = Memo::new(move |_| series.with(|list| list.iter().any(is_rtplan_series)));
    // The « TEP » tab exists when the study holds a PET (PT) series.
    let pet_tab = Memo::new(move |_| series.with(|list| list.iter().any(is_pet_series)));
    // The visible 3D cell, which the « 3D » tab describes (not necessarily the
    // active cell); the tab exists only while one is shown.
    let vrt_cell = Memo::new(move |_| {
        let visible = layout.get().cells();
        assignments.with(|a| {
            (0..visible.min(MAX_CELLS)).find(|&i| a[i].as_deref().and_then(vrt_base).is_some())
        })
    });
    // Whether the active cell is a 3D cell: the « TEP » tab is built once for it,
    // not again whenever another cell's assignment changes.
    let panel_is_vrt = Memo::new(move |_| {
        let cell = panel_cell.get();
        assignments.with(|a| a[cell].as_deref().and_then(vrt_base).is_some())
    });
    // The objects the 3D of the panel's cell does not draw (beyond 16, or
    // without a channel): their rows in « RT Struct » and « Segmentation »
    // say so (`not-in-3d`); none when that cell is not a 3D one.
    let not_in_3d = Memo::new(move |_| {
        let cell = panel_cell.get();
        assignments
            .with(|a| a[cell].as_deref().and_then(vrt_base).map(str::to_owned))
            .and_then(|base| surface_store.state(&base))
            .map_or_else(Vec::new, |scene| scene.left_out)
    });
    // The eye of a row of the « 3D » tab's surfaces: the object's own, as in
    // its tab (a segment of the 3D cell's CT, a structure of its set).
    let on_surface_eye = Callback::new({
        let stores = stores.clone();
        move |key: SurfaceKey| match key {
            SurfaceKey::Structure { set, roi } => {
                if let Some(set) = structure_sets.get(&set) {
                    set.toggle(roi);
                }
            }
            SurfaceKey::Segment { layer, number } => {
                let Some(base) = vrt_cell.get_untracked().and_then(|cell| {
                    assignments.with_untracked(|a| {
                        a[cell].as_deref().and_then(vrt_base).map(str::to_owned)
                    })
                }) else {
                    return;
                };
                let Some(store) = stores.borrow().get(&base).cloned() else {
                    return;
                };
                let seg = untrack(|| store.segmentations())
                    .into_iter()
                    .find(|seg| seg.id() == layer);
                if let Some(seg) = seg {
                    seg.update_segment(number, |s| s.visible = !s.visible);
                }
            }
        }
    });
    // Outcome of the last save or load of measurements, and whether one runs.
    let sr_status = RwSignal::new(None::<Result<String, String>>);
    // The same for the key images (BF-26): saved as KOS, read back from KO
    // series, jumped to (`ko-status`).
    let ko_status = RwSignal::new(None::<Result<String, String>>);
    // Separate flags: a load ending during a save (or a download) must not
    // re-enable « Enregistrer » while the first still runs.
    let ko_saving = RwSignal::new(false);
    let ko_loading = RwSignal::new(false);
    let ko_downloading = RwSignal::new(false);
    let ko_busy =
        Signal::derive(move || ko_saving.get() || ko_loading.get() || ko_downloading.get());
    // The Measurements tab exists when a measurement is drawn or loaded, or
    // while measurements load (or the reason they could not be read).
    let measurements_tab = move || {
        key_images::measurements_tab(
            annotations.list.with(Vec::len),
            key_images.len(),
            sr_busy.get() || ko_busy.get(),
            sr_status.with(|s| matches!(s, Some(Err(_))))
                || ko_status.with(|s| matches!(s, Some(Err(_)))),
        )
    };
    // Which tabs exist: the Workflow tab with write access only.
    let tab_exists = move |tab: PanelTab| match tab {
        PanelTab::Workflow => writable,
        PanelTab::Segmentation => segmentation_tab(),
        PanelTab::RtStruct => rtstruct_tab.get(),
        PanelTab::Plan => plan_tab.get(),
        PanelTab::Dose => dose_tab.get(),
        PanelTab::Pet => pet_tab.get(),
        PanelTab::Vrt => vrt_cell.get().is_some(),
        PanelTab::Measurements => measurements_tab(),
    };
    // The tab shown: the one asked for, else the first that exists (none:
    // the panel says what will appear there).
    let shown_tab = move || shown_panel_tab(panel_tab.get(), tab_exists);
    let is_shown = move |tab: PanelTab| shown_tab() == Some(tab);
    let measurements_shown = move || is_shown(PanelTab::Measurements);
    // The tabs are chosen in a menu (`tab-picker`): its button names the tab shown, the list
    // of the tabs that exist opens under it, closed by a choice, Escape or a click elsewhere;
    // the wheel over the button goes to the next or previous tab.
    let tabs_open = RwSignal::new(false);
    let tab_label = move |tab: PanelTab| -> String {
        match tab {
            PanelTab::Workflow => tr("Workflow").to_owned(),
            PanelTab::Segmentation => tr("Segmentation").to_owned(),
            PanelTab::RtStruct => tr("RT Struct").to_owned(),
            PanelTab::Plan => tr("Plan").to_owned(),
            PanelTab::Dose => tr("Dose").to_owned(),
            PanelTab::Pet => tr("TEP").to_owned(),
            PanelTab::Vrt => tr("3D").to_owned(),
            PanelTab::Measurements => trf(
                "Mesures ({n})",
                &[("n", annotations.list.with(Vec::len).to_string())],
            ),
        }
    };
    let on_tabs_wheel = move |ev: leptos::ev::WheelEvent| {
        if ev.delta_y().abs() < 1.0 {
            return;
        }
        ev.prevent_default();
        let order = PanelTab::ALL
            .into_iter()
            .filter(|&t| untrack(|| tab_exists(t)))
            .collect::<Vec<_>>();
        let Some(current) = untrack(shown_tab) else {
            return;
        };
        let Some(i) = order.iter().position(|&t| t == current) else {
            return;
        };
        let next = if ev.delta_y() > 0.0 {
            (i + 1).min(order.len() - 1)
        } else {
            i.saturating_sub(1)
        };
        panel_tab.set(order[next]);
    };
    let tabs_keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && tabs_open.get_untracked() {
            tabs_open.set(false);
        }
    });
    let tabs_outside = window_event_listener(leptos::ev::pointerdown, move |ev| {
        if !tabs_open.get_untracked() {
            return;
        }
        let inside = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| e.closest(".tab-picker").ok().flatten())
            .is_some();
        if !inside {
            tabs_open.set(false);
        }
    });
    on_cleanup(move || {
        tabs_keys.remove();
        tabs_outside.remove();
    });
    let toggle_label = move || {
        if panel_collapsed.get() {
            tr("Déplier le panneau")
        } else {
            tr("Replier le panneau")
        }
    };
    // Series whose structure sets the active cell draws, for the « RT Struct »
    // tab: its own (the source series of an MPR plane) and its fused PET's.
    let rt_active_series = Signal::derive(move || {
        let mut drawn: Vec<String> = panel_store
            .get()
            .map(|s| s.source_store().series_uid().to_owned())
            .into_iter()
            .collect();
        let cell = panel_cell.get();
        drawn.extend(pet[cell].with(|d| {
            d.as_ref()
                .filter(|d| d.mode == PetMode::Fusion)
                .map(|d| d.pet_series.clone())
        }));
        drawn
    });
    // Starting a workflow shows its tools in the Workflow tab, under its name.
    let on_start_workflow = Callback::new(move |w: Workflow| {
        workflow.set(Some(w));
        panel_tab.set(PanelTab::Workflow);
    });
    let on_start_slide_workflow = Callback::new(move |w: Workflow| {
        slide_workflow.set(Some(w));
        panel_tab.set(PanelTab::Workflow);
    });
    // Leaving the workflow hides the tools; segmentations stay on screen.
    let on_leave_workflow = Callback::new(move |()| {
        if tool.get_untracked().is_segmentation() {
            tool.set(Tool::WindowLevel);
        }
        workflow.set(None);
    });
    let on_leave_slide_workflow = Callback::new(move |()| {
        if matches!(
            tool.get_untracked(),
            Tool::Brush | Tool::Eraser | Tool::Contour
        ) {
            tool.set(Tool::WindowLevel);
        }
        slide_workflow.set(None);
    });
    // The panel's series is a slide (unknown: not a slide).
    let panel_is_slide =
        move || panel_store.with(|s| s.as_ref().is_some_and(|s| s.is_slide() == Some(true)));
    // The followed workflow, when it is for the panel's series.
    let applying_workflow = move || {
        workflow
            .get()
            .filter(|w| panel_modality.with(|m| w.applies_to(false, m)))
    };
    // Why the followed workflow is not for the panel's series' modality.
    let workflow_notice = Signal::derive(move || {
        let followed = workflow.get()?;
        if panel_modality.with(|m| followed.applies_to(false, m)) {
            return None;
        }
        Some(trf(
            "Le workflow « {w} » ne s'applique pas aux séries {m}.",
            &[("w", followed.name), ("m", panel_modality.get())],
        ))
    });
    // Segmentation tools are put down on a series the followed workflow is
    // not for (its panel is replaced by the workflow choice).
    Effect::new(move |_| {
        let applies = workflow.with(|w| {
            w.as_ref()
                .is_none_or(|w| panel_modality.with(|m| w.applies_to(false, m)))
        });
        let slide = panel_store.with(|s| s.as_ref().is_some_and(|s| s.is_slide() == Some(true)));
        if !applies && !slide && tool.get_untracked().is_segmentation() {
            tool.set(Tool::WindowLevel);
        }
    });
    // DICOM tag browser of a series, opened from its thumbnail: on the image
    // a viewport shows (the active one first), else on the thumbnail's.
    let show_tags = RwSignal::new(None::<String>);
    let tags_view = {
        let stores = stores.clone();
        move || {
            let uid = show_tags.get()?;
            // Read in the series' own study.
            let study_uid = studies.study_of(&uid)?;
            let caption = series.with_untracked(|list| {
                list.iter().find(|s| s.series_uid == uid).map(|s| {
                    let number = s
                        .series_number
                        .map(|n| format!("S{n} · "))
                        .unwrap_or_default();
                    let description = if s.description.is_empty() {
                        s.modality.clone()
                    } else {
                        s.description.clone()
                    };
                    format!("{number}{description}")
                })
            })?;
            let first = active.get_untracked().min(MAX_CELLS - 1);
            let start = std::iter::once(first)
                .chain((0..layout.get_untracked().cells().min(MAX_CELLS)).filter(|&c| c != first))
                .find_map(|cell| {
                    if assignments.with_untracked(|a| a[cell].as_deref() != Some(uid.as_str())) {
                        return None;
                    }
                    let store = stores.borrow().get(&uid).cloned()?;
                    let stack = store.stack()?.ok()?;
                    let slice = states[cell]
                        .with_untracked(|s| s.slice)?
                        .min(stack.len().checked_sub(1)?);
                    Some(stack.meta(slice).sop_instance_uid.clone())
                });
            Some(view! {
                <TagBrowser
                    study_uid=study_uid
                    series_uid=uid
                    caption=caption
                    start=start
                    on_close=Callback::new(move |()| show_tags.set(None))
                />
            })
        }
    };
    // What the PET fused and the dose overlaid over a measurement's series
    // read in it, on its slice: one source for the label, the CSV (and the SR).
    let functional_stats = {
        let store_for = store_for.clone();
        move |a: &Annotation, plane: &ImagePlane, meta: &InstanceMeta| -> FunctionalStats {
            // What an overlay volume reads in the measurement.
            let read = |volume: &oxideviewer_core::volume::Volume| -> Option<OverlayValue> {
                match a.kind {
                    AnnotationKind::Probe => {
                        let value = oxideviewer_core::fusion::value_at(volume, *a.points.first()?)?;
                        Some(OverlayValue::Point(f64::from(value)))
                    }
                    kind if kind.is_region() => {
                        let pixel = meta.pixel.as_ref()?;
                        let pixels = oxideviewer_core::annotation::roi_pixels(
                            a,
                            Some(plane),
                            u32::from(pixel.columns),
                            u32::from(pixel.rows),
                        );
                        oxideviewer_core::fusion::volume_stats(volume, plane, pixels)
                            .map(OverlayValue::Region)
                    }
                    _ => None,
                }
            };
            let centre = oxideviewer_core::annotation::centroid(&a.points);
            let shows = |c: usize| {
                assignments.with(|list| list[c].as_deref() == Some(a.series_uid.as_str()))
            };
            // The PETs fused over this series: read from a visible, loaded
            // one (else any loaded one, for the label), their statistics
            // withheld from a report unless one is shown.
            let fused: Vec<CellOverlay<(String, Arc<crate::fusion::PetVolume>)>> = (0..MAX_CELLS)
                .filter_map(|c| {
                    let d = pet[c].with(|d| d.clone().filter(|d| d.mode == PetMode::Fusion))?;
                    pet_volumes.state(&d.pet_series);
                    shows(c).then(|| CellOverlay {
                        visible: d.visible,
                        ready: pet_volumes
                            .ready_untracked(&d.pet_series)
                            .map(|v| (d.pet_series.clone(), v)),
                    })
                })
                .collect();
            let (fused, pet_withheld) = overlay_reading(fused);
            let pet = fused.and_then(|(pet_series, v)| {
                // The PET slice holding the centre of the measurement.
                let source = store_for(&pet_series)
                    .stack()
                    .and_then(Result::ok)
                    .and_then(|stack| {
                        let slice = reports::nearest_frame(&stack, centre?, None)?;
                        reports::source_image(&stack, slice)
                    });
                Some(PetReading {
                    value: read(&v.volume)?,
                    scale: v.scale.clone(),
                    source,
                })
            });
            // The doses overlaid on this series, likewise; one whose RT Dose
            // stack is not loaded yet is loading.
            let dosed: Vec<CellOverlay<_>> = (0..MAX_CELLS)
                .filter_map(|c| {
                    let d = dose[c].with(|d| d.clone().filter(|d| d.mode == DoseMode::Fusion))?;
                    let stack = store_for(&d.dose_series).stack().and_then(Result::ok);
                    let ready = stack.as_ref().and_then(|stack| {
                        let key = dose_key(stack, &d)?;
                        dose_volumes.state_of(&key).and_then(|v| v.ready().cloned())
                    });
                    shows(c).then(|| {
                        let ready = ready.zip(stack).map(|(volume, stack)| {
                            let plan = dose_infos(&stack)
                                .into_iter()
                                .find(|i| i.sop_uid == d.instance)
                                .and_then(|i| i.referenced_plan)
                                .and_then(|sop| dose_plans.state(&sop));
                            let reference =
                                resolved_reference(&d, &volume, plan.as_ref()).map(|r| r.gy);
                            // The frame of the instance shown nearest the measurement.
                            let source = centre
                                .and_then(|c| reports::nearest_frame(&stack, c, Some(&d.instance)))
                                .and_then(|slice| reports::source_image(&stack, slice));
                            (volume, reference, source)
                        });
                        CellOverlay {
                            visible: d.visible,
                            ready,
                        }
                    })
                })
                .collect();
            let (dosed, dose_withheld) = overlay_reading(dosed);
            let dose = dosed.and_then(|(v, reference, source)| {
                Some(DoseReading {
                    value: read(&v.volume)?,
                    reference,
                    units: v.info.units.clone(),
                    error: v.is_error(),
                    source,
                })
            });
            FunctionalStats {
                pet,
                dose,
                pet_withheld,
                dose_withheld,
            }
        }
    };
    let measured = Callback::new({
        let store_for = store_for.clone();
        let stores = stores.clone();
        let functional_stats = functional_stats.clone();
        move |a: Annotation| -> Measured {
            let text_only = |text: String| Measured {
                text,
                ..Measured::default()
            };
            if a.unplaced.is_some() {
                return Measured::default();
            }
            let reconstructed = a.series_uid.starts_with("mpr:");
            if !reconstructed {
                let store = store_for(&a.series_uid);
                if let Some(slide) = store.slide_data() {
                    store.version();
                    return text_only(slide_measure_text(&store, &slide, &a));
                }
            }
            // A closed reconstruction is no store to open: its base is.
            let lookup = |uid: &str| {
                let store = if uid.starts_with("mpr:") {
                    stores.borrow().get(uid).cloned()
                } else {
                    Some(store_for(uid))
                }?;
                // Refresh when frames arrive; without the frame, values show as "—".
                store.version();
                Some(store)
            };
            let Ok(drawn) = drawn_of(&a, lookup) else {
                return Measured::default();
            };
            if a.kind == AnnotationKind::Arrow {
                return text_only(a.label.clone());
            }
            let Some(m) = drawn.measuring(&a) else {
                return Measured::default();
            };
            let on_image = !matches!(drawn, reports::Drawn::OffSlice { slice: None, .. });
            let (stack, meta, plane) = (m.stack, m.meta, m.plane);
            let values = m
                .frame
                .filter(|f| !f.values.is_empty())
                .map(|f| (f.values.as_slice(), f.width, f.height));
            let mut native = NativeQuantity::Other;
            let mut unit = if meta
                .raw
                .str(dicom_dictionary_std::tags::MODALITY)
                .as_deref()
                == Some("CT")
            {
                "HU".to_owned()
            } else if oxideviewer_core::rtdose::is_rtdose(meta) {
                // A dose shown alone: its values are doses.
                let info = oxideviewer_core::rtdose::DoseInfo::from_instance(meta);
                if info.units == oxideviewer_core::rtdose::DoseUnits::Gy
                    && !info.dose_type.is_error()
                {
                    native = NativeQuantity::DoseGy;
                }
                info.units.label()
            } else {
                String::new()
            };
            let mut measurement = measure(&a, plane.as_ref(), values);
            let functional = if stack
                .instances
                .first()
                .is_some_and(oxideviewer_core::pet::is_pet)
            {
                // On a PET shown alone, the values in the unit shown (SUV).
                let info = oxideviewer_core::pet::PetInfo::from_instances(&stack.instances);
                let (scale, _) = oxideviewer_core::pet::PetScale::of(&info);
                measurement = measurement.scaled(scale.factor);
                unit = scale.unit.label();
                if scale.unit == oxideviewer_core::pet::DisplayUnit::SuvBw {
                    native = NativeQuantity::Suv;
                }
                FunctionalStats::default()
            } else {
                plane
                    .as_ref()
                    .filter(|_| on_image)
                    .map(|p| functional_stats(&a, p, meta))
                    .unwrap_or_default()
            };
            // A cell shows the measurement's image as the centre of a slab:
            // its values are that central plane's (BF-04).
            let shown_store = if reconstructed {
                stores.borrow().get(&a.series_uid).cloned()
            } else {
                Some(store_for(&a.series_uid))
            };
            let central_plane = shown_store.is_some_and(|store| {
                let cells = (0..MAX_CELLS)
                    .filter(|&c| {
                        assignments.with(|list| list[c].as_deref() == Some(a.series_uid.as_str()))
                    })
                    .map(|c| states[c].with(|s| (s.slice, s.slab)));
                crate::measure_values::shown_on_slab_centre(cells, a.slice, |i, slab| {
                    store.slab_frames(i, slab).len()
                })
            });
            let values = MeasureValues {
                measurement,
                unit,
                calibrated: plane.is_some(),
                native,
                functional,
                central_plane,
            };
            Measured {
                text: values.label(&a, &measure_words()),
                numbers: values.numbers(),
            }
        }
    });
    let measure_text = Callback::new(move |a: Annotation| measured.run(a).text);
    // Plane `p` of an MPR no cell may show (a measurement or a key image made of it): the MPR
    // of its base series, opened if it is not (in the active cell, or the image cell of a
    // report), its planes turned to `p` (BF-04), the crosshair on `centre`.
    let show_mpr_plane = {
        let store_for = store_for.clone();
        let stores = stores.clone();
        let open_mpr = open_mpr.clone();
        move |p: oxideviewer_core::annotation::MprPlaneRef, centre: Option<Vec3>| {
            let base_uid = p.base_series_uid.clone();
            let open: Option<SeriesStore> = assignments.with_untracked(|cells| {
                cells.iter().flatten().find_map(|uid| {
                    let store = stores.borrow().get(uid).cloned()?;
                    (store.mpr().is_some() && store.source_store().series_uid() == base_uid)
                        .then_some(store)
                })
            });
            match (open, centre) {
                (Some(store), Some(point)) => {
                    if let Some((_, volume, _)) = store.mpr() {
                        mpr_orientations.align(&base_uid, &volume, &p);
                    }
                    crosshair.set(Some(Crosshair::on(&store, point)));
                }
                (Some(_), None) => {}
                (None, _) => {
                    if !is_image_uid(&base_uid) {
                        return;
                    }
                    let cell = active.get_untracked().min(MAX_CELLS - 1);
                    let cell = if assignments
                        .with_untracked(|a| a[cell].as_deref().is_some_and(is_document_uid))
                    {
                        cell_for(&base_uid)
                    } else {
                        cell
                    };
                    assign(cell, base_uid.clone());
                    active.set(cell);
                    open_mpr(store_for(&base_uid), centre, Some(p));
                }
            }
        }
    };
    let on_jump = Callback::new({
        let store_for = store_for.clone();
        let show_mpr_plane = show_mpr_plane.clone();
        move |a: Annotation| {
            // Placed on no image: nowhere to go.
            if a.unplaced.is_some() {
                return;
            }
            // The active cell, unless it shows a report: then the image cell
            // a report link would use.
            let jump_cell = |series_uid: &str| {
                let cell = active.get_untracked().min(MAX_CELLS - 1);
                if assignments.with_untracked(|a| a[cell].as_deref().is_some_and(is_document_uid)) {
                    cell_for(series_uid)
                } else {
                    cell
                }
            };
            // On an MPR plane no cell shows: the MPR of its base series,
            // opened if it is not, the crosshair on the measurement.
            let shown = |uid: &str| {
                assignments.with_untracked(|cells| cells.iter().any(|c| c.as_deref() == Some(uid)))
            };
            let closed = a.series_uid.starts_with("mpr:") && !shown(&a.series_uid);
            if let Some(p) = a.mpr_plane.as_ref().filter(|_| a.is_off_slice() || closed) {
                annotations.selected.set(Some(a.id));
                let centre = oxideviewer_core::annotation::centroid(&a.points);
                show_mpr_plane(p.clone(), centre);
                return;
            }
            // On a slide: centre the measurement, keeping the zoom.
            if store_for(&a.series_uid).slide_data().is_some() {
                let cell = jump_cell(&a.series_uid);
                if assignments
                    .with_untracked(|cells| cells[cell].as_deref() != Some(a.series_uid.as_str()))
                {
                    assign(cell, a.series_uid.clone());
                }
                let n = a.points.len().max(1) as f64;
                let centre = (
                    a.points.iter().map(|p| p.x).sum::<f64>() / n,
                    a.points.iter().map(|p| p.y).sum::<f64>() / n,
                );
                states[cell].update(|s| {
                    if let Some(c) = s.camera.as_mut() {
                        c.center = centre;
                        s.user_camera = true;
                    }
                });
                annotations.selected.set(Some(a.id));
                return;
            }
            // A reconstructed plane is shown by its own cell, if any.
            if a.series_uid.starts_with("mpr:") {
                let cell = assignments.with_untracked(|cells| {
                    cells
                        .iter()
                        .position(|c| c.as_deref() == Some(a.series_uid.as_str()))
                });
                if let Some(cell) = cell {
                    active.set(cell);
                    states[cell].update(|s| s.slice = Some(a.slice));
                }
                return;
            }
            let cell = jump_cell(&a.series_uid);
            if assignments
                .with_untracked(|cells| cells[cell].as_deref() != Some(a.series_uid.as_str()))
            {
                assign(cell, a.series_uid.clone());
            } else if active.get_untracked() != cell {
                active.set(cell);
            }
            let len = store_for(&a.series_uid)
                .stack()
                .and_then(Result::ok)
                .map_or(0, |stack| stack.len());
            states[cell].update(|s| s.show_slice(a.slice, len));
        }
    });

    // Measurements saved to the PACS as a DICOM SR, and loaded back (status
    // and busy flag defined with the panel tabs).
    let on_save_sr = Callback::new({
        let functional_stats = functional_stats.clone();
        let author = author.clone();
        let institution = report_settings.institution.clone();
        let client = client.clone();
        let stores = stores.clone();
        let refresh = refresh_series.clone();
        move |()| {
            // Measurements on slides go to an ANN per slide, the others to one SR per
            // study of their source series (BF-06 decision 5); each study's instances
            // are stored by a STOW of their own on `/studies/{that study}`.
            let (slide_list, list): (Vec<Annotation>, Vec<Annotation>) =
                annotations.list.get_untracked().into_iter().partition(|a| {
                    stores
                        .borrow()
                        .get(&a.series_uid)
                        .is_some_and(|s| s.slide_data().is_some())
                });
            if list.is_empty() && slide_list.is_empty() {
                return;
            }
            let options = SrOptions {
                content_date: dicom_date(),
                content_time: dicom_time(),
                institution: institution.clone(),
                ..SrOptions::default()
            };
            let failed = |e: String| trf("Enregistrement impossible : {e}", &[("e", e)]);
            let mut batches: Vec<StudyBatch<SavedMeasures>> = Vec::new();
            // Reports that could not be written: (study, why).
            let mut unwritten: Vec<(Option<String>, String)> = Vec::new();
            let mut reasons = Vec::new();
            let mut withheld = Vec::new();
            // What the cells show now, untracked (an event, not a view).
            let reports = untrack(|| {
                measurement_reports_of(
                    &list,
                    |uid| stores.borrow().get(uid).cloned(),
                    &functional_stats,
                    author.creator().as_deref(),
                    &options,
                    |series| studies.study_of(series),
                )
            });
            for study_report in reports {
                let report = match study_report.report {
                    Ok(report) => report,
                    Err(e) => {
                        unwritten.push((study_report.study_uid, e));
                        continue;
                    }
                };
                // As written: once stored, the next report of these
                // measurements keeps their UIDs (not before: a store
                // refused leaves them as they were).
                let reported: Vec<Annotation> = report
                    .kept
                    .into_iter()
                    .filter_map(|(id, uid, plane)| {
                        let mut a = list.iter().find(|a| a.id == id)?.clone();
                        if uid.is_some() {
                            a.tracking_uid = uid;
                        }
                        if plane.is_some() {
                            a.mpr_plane = plane;
                        }
                        Some(a)
                    })
                    .collect();
                reasons.extend(report.skipped.iter().map(|(_, e)| *e));
                for w in report.withheld {
                    if !withheld.contains(&w) {
                        withheld.push(w);
                    }
                }
                let count = study_report.ids.len() - report.skipped.len();
                add_to_batch(
                    &mut batches,
                    &report.study_uid,
                    vec![report.encoded.part10],
                    SavedMeasures {
                        reported,
                        slide_ids: Vec::new(),
                    },
                    count,
                    SavedMeasures::merge,
                );
            }
            let mut slides: Vec<String> = slide_list.iter().map(|a| a.series_uid.clone()).collect();
            slides.dedup();
            for uid in slides {
                let Some(store) = stores.borrow().get(&uid).cloned() else {
                    continue;
                };
                let measures: Vec<Annotation> = slide_list
                    .iter()
                    .filter(|a| a.series_uid == uid)
                    .cloned()
                    .collect();
                let ann_options = AnnOptions {
                    series_number: 404,
                    series_description: tr("Mesures").to_owned(),
                    creator: author.creator(),
                    institution: institution.clone(),
                    content_date: options.content_date.clone(),
                    content_time: options.content_time.clone(),
                };
                match slide_ann(&store, &[], &measures, &ann_options) {
                    // In its slide's study (the ANN copies it from the slide).
                    Ok((encoded, source)) => add_to_batch(
                        &mut batches,
                        &source.study_uid,
                        vec![encoded.part10],
                        SavedMeasures {
                            reported: Vec::new(),
                            slide_ids: measures.iter().map(|a| a.id).collect(),
                        },
                        measures.len(),
                        SavedMeasures::merge,
                    ),
                    Err(e) => unwritten.push((Some(store.study_uid().to_owned()), e)),
                }
            }
            let open = studies.uids_untracked();
            order_batches(&mut batches, &open);
            let note = reports::report_note(&reasons, &withheld);
            // One study: the messages and refusals of a single report, as before
            // BF-06 (nothing stored when a part cannot be written).
            let mut involved: Vec<&str> = batches.iter().map(|b| b.study_uid.as_str()).collect();
            for (study, _) in &unwritten {
                if let Some(s) = study.as_deref()
                    && !involved.contains(&s)
                {
                    involved.push(s);
                }
            }
            let single = involved.len() <= 1;
            if (single || batches.is_empty())
                && let Some((_, e)) = unwritten.first()
            {
                sr_status.set(Some(Err(failed(e.clone()))));
                return;
            }
            sr_busy.set(true);
            let (client, refresh) = (client.clone(), refresh.clone());
            let on_slides = !slide_list.is_empty();
            leptos::task::spawn_local(async move {
                // One after the other: each study's STOW on its own path.
                let mut results = Vec::new();
                for batch in &batches {
                    let result =
                        store_in_open_study(&client, studies, &batch.study_uid, &batch.parts).await;
                    results.push(match result {
                        Ok(response) if response.failed.is_empty() => Ok(()),
                        Ok(response) => Err(trf(
                            "Échec : rapport refusé par le PACS (code {n}).",
                            &[("n", response.failed.first().map_or(0, |f| f.1).to_string())],
                        )),
                        Err(e) => Err(trf("Échec de l'envoi : {e}", &[("e", e.to_string())])),
                    });
                }
                let names: Vec<String> = batches
                    .iter()
                    .map(|b| studies.name_of(&b.study_uid))
                    .collect();
                let counts: Vec<usize> = batches.iter().map(|b| b.count).collect();
                let stored: Vec<String> = batches
                    .iter()
                    .zip(&results)
                    .filter(|(_, r)| r.is_ok())
                    .map(|(b, _)| b.study_uid.clone())
                    .collect();
                // Only the measurements of the reports the PACS took.
                for saved in saved_of(batches, &results) {
                    annotations.stored(saved.reported);
                    annotations.mark_saved(&saved.slide_ids);
                }
                for study in stored {
                    refresh(study);
                }
                let status = if single {
                    let saved = counts.first().copied().unwrap_or(0);
                    match results.into_iter().next().unwrap_or(Ok(())) {
                        Ok(()) if on_slides => Ok(trf(
                            "{n} mesure(s) enregistrée(s) sur le PACS (SR, et ANN pour les lames){note}.",
                            &[("n", saved.to_string()), ("note", note)],
                        )),
                        Ok(()) => Ok(trf(
                            "{n} mesure(s) enregistrée(s) sur le PACS en DICOM SR{note}.",
                            &[("n", saved.to_string()), ("note", note)],
                        )),
                        Err(e) => Err(e),
                    }
                } else {
                    let mut outcomes: Vec<StudyOutcome> = names
                        .into_iter()
                        .zip(counts)
                        .zip(results)
                        .map(|((name, n), result)| StudyOutcome {
                            name,
                            detail: trf("{n} mesure(s)", &[("n", n.to_string())]),
                            result,
                        })
                        .collect();
                    outcomes.extend(unwritten.into_iter().map(|(study, e)| StudyOutcome {
                        name: study.map_or_else(
                            || tr("hors des examens ouverts").to_owned(),
                            |s| studies.name_of(&s),
                        ),
                        detail: trf("{n} mesure(s)", &[("n", "0".to_owned())]),
                        result: Err(failed(e)),
                    }));
                    outcome_message(&outcomes, |n, list| {
                        trf(
                            "{n} rapports enregistrés : {list}{note}.",
                            &[("n", n.to_string()), ("list", list), ("note", note)],
                        )
                    })
                };
                sr_status.try_set(Some(status));
                sr_busy.try_set(false);
            });
        }
    });
    // Key images (BF-26). A jump (decision 7): the cell that shows the
    // image's series, else the active cell if it holds images, else the one
    // a report link would use; the image's slice once the stack is there
    // (the jump given up if another one followed or the cell was given to
    // another series meanwhile), then the presentation state the image goes
    // with, if the study holds it (decision 5).
    let key_jumps = StoredValue::new(0u64);
    let on_key_jump = Callback::new({
        let store_for = store_for.clone();
        let show_presentation = show_presentation.clone();
        let show_mpr_plane = show_mpr_plane.clone();
        move |id: u32| {
            let Some(k) = key_images.get(id) else {
                return;
            };
            // An image made of an MPR plane, not in the study's series yet (unsaved, or the
            // list not read again): that plane of the MPR of its base.
            if let Some(d) = k.derived.as_ref().filter(|_| !is_image_uid(&k.series_uid))
                && let key_images::DerivedView::Plane {
                    plane,
                    plane_name,
                    centre,
                    ..
                } = &d.view
            {
                let p = reports::mpr_plane_ref(&d.source_series, plane_name, plane);
                show_mpr_plane(p, Some(*centre));
                return;
            }
            if k.unplaced.is_some() || !is_image_uid(&k.series_uid) {
                return;
            }
            if ko_status.with_untracked(|s| matches!(s, Some(Err(_)))) {
                ko_status.set(None);
            }
            let visible = layout.get_untracked().cells();
            let active_cell = active.get_untracked().min(MAX_CELLS - 1);
            let cell = assignments
                .with_untracked(|a| {
                    key_images::jump_cell(a, visible, active_cell, &k.series_uid, |uid| {
                        !no_slices_uid(uid) && vrt_base(uid).is_none()
                    })
                })
                .unwrap_or_else(|| cell_for(&k.series_uid));
            // Kept as it is when it shows the series already.
            assign(cell, k.series_uid.clone());
            key_jumps.update_value(|n| *n += 1);
            let generation = key_jumps.get_value();
            let current = {
                let series_uid = k.series_uid.clone();
                move || {
                    key_jumps.try_get_value() == Some(generation)
                        && assignments
                            .try_with_untracked(|a| a[cell].as_deref() == Some(series_uid.as_str()))
                            == Some(true)
                }
            };
            let store = store_for(&k.series_uid);
            let show_presentation = show_presentation.clone();
            leptos::task::spawn_local(async move {
                let stack = match wait_stack(&store).await {
                    Ok(stack) => stack,
                    Err(e) => {
                        if current() {
                            ko_status.try_set(Some(Err(trf(
                                "Série d'images indisponible : {e}",
                                &[("e", e)],
                            ))));
                        }
                        return;
                    }
                };
                if !current() {
                    return;
                }
                let Some(slice) = reports::slice_of(&stack, &k.sop_uid, k.frame.unwrap_or(1))
                else {
                    // Deleted since, or a localizer set apart: the series stays.
                    ko_status.try_set(Some(Err(tr("Image absente de la série.").to_owned())));
                    return;
                };
                let len = stack.len();
                states[cell].try_update(|s| s.show_slice(slice, len));
                let Some(pr) = k.presentation else {
                    return;
                };
                // Its PR series indexed first (a PR of no series of the study:
                // not waited for, the row says it is missing).
                if is_pr_uid(&pr.series_uid) {
                    for _ in 0..100 {
                        if !presentation_states.loading(&pr.series_uid) {
                            break;
                        }
                        sleep(100).await;
                        if !current() {
                            return;
                        }
                    }
                }
                if !current() || presentation_states.summary(&pr.sop_uid).is_none() {
                    return;
                }
                if presentations[cell].try_get_untracked().flatten().as_deref()
                    == Some(pr.sop_uid.as_str())
                {
                    return;
                }
                show_presentation(cell, k.series_uid.clone(), pr.sop_uid.clone(), Some(slice));
            });
        }
    });
    // Whether the PR a key image goes with is missing from the study: not
    // among the states indexed once its series is (tracked).
    let key_pr_missing = Callback::new(move |p: key_images::PresentationRef| {
        let pr_series = series.with(|list| {
            list.iter()
                .any(|s| s.series_uid == p.series_uid && is_pr_series(s))
        });
        if pr_series && !presentation_states.indexed(&p.series_uid) {
            return false;
        }
        !presentation_states
            .summaries()
            .with(|l| l.iter().any(|s| s.sop_instance_uid == p.sop_uid))
    });
    // The study each measurement and key image is listed under, only when
    // several studies are open (BF-06): the « Mesures » tab then groups by study.
    let measurement_study = Callback::new(move |a: Annotation| {
        if !studies.several() {
            return None;
        }
        let uid = annotation_study(&a, |series| studies.study_of(series))?;
        studies.tag_of(&uid)
    });
    let key_image_study = Callback::new(move |k: KeyImage| {
        if !studies.several() {
            return None;
        }
        let uid = Some(k.study_uid.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| studies.study_of(&k.series_uid))?;
        studies.tag_of(&uid)
    });
    // The KOS « Enregistrer » and « Télécharger » write of the list: one per
    // title in one new series (decision 1), each copying the patient and
    // study of the first of its images that can be read.
    let key_objects = {
        let author = author.clone();
        let institution = report_settings.institution.clone();
        let client = client.clone();
        let stores = stores.clone();
        move || {
            // One KOS per (study, title), one KO series per study (BF-06 decision 5).
            let write = key_images::documents_to_write(&key_images.images_untracked());
            let description = key_images.description.get_untracked();
            let options = KosOptions {
                content_date: dicom_date(),
                content_time: dicom_time(),
                institution: institution.clone(),
                observer: author.creator(),
                ..KosOptions::default()
            };
            let (client, stores) = (client.clone(), stores.clone());
            async move {
                if write.documents.is_empty() {
                    return Err(trf(
                        "Aucune image clé à enregistrer{note}.",
                        &[("note", key_write_note(&write))],
                    ));
                }
                let loaded = |series_uid: &str| {
                    stores
                        .borrow()
                        .get(series_uid)
                        .and_then(|s| s.stack())
                        .and_then(Result::ok)
                };
                let sources = key_sources(&client, loaded, &write).await?;
                let mut encoded =
                    key_images::encode_documents(&write, &description, &sources, &options)?;
                // The current study first.
                let open = studies.uids_untracked();
                encoded.series.sort_by_key(|s| {
                    open.iter()
                        .position(|o| *o == s.study_uid)
                        .unwrap_or(usize::MAX)
                });
                Ok((write, encoded))
            }
        }
    };
    let on_save_ko = Callback::new({
        let key_objects = key_objects.clone();
        let client = client.clone();
        let refresh = refresh_series.clone();
        move |()| {
            // Each save writes the whole list in new series: only when
            // something is not stored yet, one at a time.
            if ko_busy.get_untracked() || !untrack(|| key_images.has_unsaved()) {
                return;
            }
            ko_saving.set(true);
            ko_status.set(None);
            let objects = key_objects();
            let (client, refresh) = (client.clone(), refresh.clone());
            leptos::task::spawn_local(async move {
                let (write, encoded) = match objects.await {
                    Ok(objects) => objects,
                    Err(e) => {
                        ko_status.try_set(Some(Err(e)));
                        ko_saving.try_set(false);
                        return;
                    }
                };
                // One STOW per study, on its own path, one after the other: the images
                // made for its key images (MPR planes, 3D views) first, then its KOS.
                let mut results = Vec::new();
                let mut made: Vec<Vec<String>> = Vec::new();
                for series in &encoded.series {
                    let pending = key_images.pending_files(&series.study_uid);
                    made.push(pending.iter().map(|(sop, _)| sop.clone()).collect());
                    let parts: Vec<Vec<u8>> = pending
                        .iter()
                        .map(|(_, file)| file.as_ref().clone())
                        .chain(series.files.iter().map(|(_, bytes)| bytes.clone()))
                        .collect();
                    let result =
                        store_in_open_study(&client, studies, &series.study_uid, &parts).await;
                    results.push(match result {
                        Ok(response) => match response.failed.first() {
                            None => Ok(()),
                            Some((_, code)) => Err(trf(
                                "Échec : images clés refusées par le PACS (code {n}).",
                                &[("n", code.to_string())],
                            )),
                        },
                        Err(e) => Err(trf("Échec de l'envoi : {e}", &[("e", e.to_string())])),
                    });
                }
                if !key_images.alive() {
                    return;
                }
                // As written, and only those of the studies the PACS took: one
                // changed meanwhile stays unsaved.
                for ((series, result), made) in encoded.series.iter().zip(&results).zip(&made) {
                    if result.is_ok() {
                        key_images.files_were_stored(made);
                        key_images.mark_stored(&series.images);
                        refresh(series.study_uid.clone());
                    }
                }
                let note = key_write_note(&write);
                let status = if let [series] = encoded.series.as_slice() {
                    results.into_iter().next().unwrap_or(Ok(())).map(|()| {
                        trf(
                            "{n} image(s) clé(s) enregistrée(s) en {d} document(s) KOS{note}.",
                            &[
                                ("n", series.images.len().to_string()),
                                ("d", series.files.len().to_string()),
                                ("note", note),
                            ],
                        )
                    })
                } else {
                    let outcomes: Vec<StudyOutcome> = encoded
                        .series
                        .iter()
                        .zip(results)
                        .map(|(series, result)| StudyOutcome {
                            name: studies.name_of(&series.study_uid),
                            detail: trf(
                                "{n} image(s) clé(s), {d} document(s)",
                                &[
                                    ("n", series.images.len().to_string()),
                                    ("d", series.files.len().to_string()),
                                ],
                            ),
                            result,
                        })
                        .collect();
                    outcome_message(&outcomes, |n, list| {
                        trf(
                            "Images clés enregistrées dans {n} examens : {list}{note}.",
                            &[("n", n.to_string()), ("list", list), ("note", note)],
                        )
                    })
                };
                ko_status.try_set(Some(status));
                ko_saving.try_set(false);
            });
        }
    });
    let on_download_ko = report_settings.allow_download.then(|| {
        let key_objects = key_objects.clone();
        Callback::new(move |()| {
            if ko_busy.get_untracked() {
                return;
            }
            ko_downloading.set(true);
            ko_status.set(None);
            let objects = key_objects();
            leptos::task::spawn_local(async move {
                let status = match objects.await {
                    Ok((_, encoded)) => {
                        // Each study's series tagged by its date (several studies only).
                        let files = download::key_object_download(
                            encoded
                                .series
                                .into_iter()
                                .map(|series| {
                                    // The images made for its key images, then its KOS.
                                    let made = key_images.derived_files(&series.study_uid);
                                    let date = studies
                                        .summary_of(&series.study_uid)
                                        .map(|s| s.study_date.trim().to_owned())
                                        .filter(|d| !d.is_empty())
                                        .unwrap_or(series.study_uid);
                                    let files = made
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, (_, file))| {
                                            (
                                                format!("Image clé reconstruite {}", i + 1),
                                                file.as_ref().clone(),
                                            )
                                        })
                                        .chain(series.files.into_iter().map(|(title, bytes)| {
                                            (title.meaning().to_owned(), bytes)
                                        }))
                                        .collect();
                                    (date, files)
                                })
                                .collect(),
                        );
                        let names = files
                            .iter()
                            .map(|f| f.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        match download::save(files).await {
                            Ok(download::Saved::NotShared) => {
                                ko_status.try_set(None);
                                ko_downloading.try_set(false);
                                return;
                            }
                            Ok(_) => Ok(trf("Téléchargé : {file}.", &[("file", names)])),
                            Err(e) => Err(trf("Téléchargement impossible : {e}", &[("e", e)])),
                        }
                    }
                    Err(e) => Err(e),
                };
                ko_status.try_set(Some(status));
                ko_downloading.try_set(false);
            });
        })
    });
    // A KO series read back (decision 6): each of its instances (QIDO) read
    // and decoded, an unreadable one said without stopping the others; their
    // images added as stored ones, placed on the study's image series
    // (named by the evidence, else looked for in every one), then the first
    // placed one shown.
    let on_load_ko = Callback::new({
        let client = client.clone();
        move |ko_series: String| {
            if ko_loading.get_untracked() {
                return;
            }
            panel_tab.set(PanelTab::Measurements);
            ko_loading.set(true);
            ko_status.set(None);
            let client = client.clone();
            leptos::task::spawn_local(async move {
                let result = load_key_objects(&client, studies, &ko_series, series).await;
                if !key_images.alive() {
                    return;
                }
                let status = result.map(|loaded| {
                    let mut first = None;
                    let (mut listed, mut added, mut unplaced, mut unlisted) = (0, 0, 0, 0);
                    for (doc, images) in &loaded.documents {
                        if key_images.description.get_untracked().trim().is_empty()
                            && let Some(text) = &doc.description
                        {
                            key_images.description.set(text.clone());
                        }
                        let result = key_images.load(images.clone());
                        if first.is_none() {
                            first = images
                                .iter()
                                .position(|k| k.unplaced.is_none())
                                .map(|i| result.ids[i]);
                        }
                        listed += images.len();
                        added += result.added;
                        unplaced += images.iter().filter(|k| k.unplaced.is_some()).count();
                        unlisted += doc.unlisted();
                    }
                    if let Some(id) = first {
                        on_key_jump.run(id);
                    }
                    let mut parts = Vec::new();
                    if listed > added {
                        parts.push(trf(
                            "{n} déjà dans la liste",
                            &[("n", (listed - added).to_string())],
                        ));
                    }
                    if unplaced > 0 {
                        parts.push(trf(
                            "{n} hors de l'étude ou introuvable(s)",
                            &[("n", unplaced.to_string())],
                        ));
                    }
                    if unlisted > 0 {
                        parts.push(trf(
                            "{n} référence(s) non listée(s) (manifeste ou objets autres que des images)",
                            &[("n", unlisted.to_string())],
                        ));
                    }
                    if let Some(e) = loaded.errors.first() {
                        parts.push(trf(
                            "{n} instance(s) illisible(s) ({e})",
                            &[("n", loaded.errors.len().to_string()), ("e", e.clone())],
                        ));
                    }
                    let note = note_of(&parts);
                    trf(
                        "{n} image(s) clé(s) lue(s) dans {d} document(s) KOS{note}.",
                        &[
                            ("n", listed.to_string()),
                            ("d", loaded.documents.len().to_string()),
                            ("note", note),
                        ],
                    )
                });
                ko_status.try_set(Some(status));
                ko_loading.try_set(false);
            });
        }
    });
    // An ANN read back: its slide (from the reference, or found among the SM
    // series of the study) shown in the active cell, then its zones and
    // measurements.
    let load_ann = {
        let client = client.clone();
        let store_for = store_for.clone();
        move |ann_series_uid: String| {
            let (client, store_for) = (client.clone(), store_for.clone());
            // Read in its own study, over a slide of that study.
            let study_uid = studies.study_of(&ann_series_uid);
            async move {
                let study_uid = study_uid.ok_or(tr("série absente des études ouvertes"))?;
                let instances = client
                    .series_metadata(&study_uid, &ann_series_uid)
                    .await
                    .map_err(|e| e.to_string())?;
                let sop = &instances.first().ok_or("série ANN vide")?.sop_instance_uid;
                let bytes = client
                    .retrieve_instance(&study_uid, &ann_series_uid, sop)
                    .await
                    .map_err(|e| e.to_string())?;
                let decoded = decode_ann(&bytes).map_err(|e| e.to_string())?;
                let slide_uid = match decoded
                    .referenced_series_uid
                    .clone()
                    .filter(|u| is_image_uid(u))
                {
                    Some(uid) => uid,
                    None => {
                        let candidates: Vec<String> = series.with_untracked(|list| {
                            list.iter()
                                .filter(|s| s.modality == "SM" && s.study_uid == study_uid)
                                .map(|s| s.series_uid.clone())
                                .collect()
                        });
                        let mut found = None;
                        for uid in candidates {
                            let stack = crate::data::series_stack(&client, &study_uid, &uid).await;
                            if stack.is_ok_and(|s| {
                                s.instances
                                    .iter()
                                    .any(|m| m.sop_instance_uid == decoded.referenced_sop_uid)
                            }) {
                                found = Some(uid);
                                break;
                            }
                        }
                        found.ok_or("lame référencée absente de l'étude")?
                    }
                };
                assign(image_cell_for(&slide_uid), slide_uid.clone());
                let store = store_for(&slide_uid);
                wait_stack(&store).await?;
                let zones = store
                    .zones()
                    .ok_or("la série référencée n'est pas une lame")?;
                zones.replace(
                    decoded.zones.clone(),
                    Default::default(),
                    Some(decoded.sop_uid.clone()),
                );
                zones.series_uid().set(Some(ann_series_uid.clone()));
                let mut loaded_ids = Vec::new();
                for mut a in decoded.measures.clone() {
                    a.series_uid = slide_uid.clone();
                    loaded_ids.push(annotations.add(a));
                }
                annotations.mark_saved(&loaded_ids);
                Ok::<_, String>((zones, decoded.zones.len(), decoded.measures.len()))
            }
        }
    };
    let on_load_ann = Callback::new({
        let load_ann = load_ann.clone();
        move |ann_series_uid: String| {
            if slide_workflow.get_untracked().is_none() {
                slide_workflow.set(
                    workflows.with_untracked(|list| workflows::first_offered(list, true, "SM")),
                );
            }
            panel_tab.set(PanelTab::Workflow);
            seg_busy.set(true);
            let load = load_ann.clone();
            leptos::task::spawn_local(async move {
                let status = match load(ann_series_uid).await {
                    Ok((_, z, m)) => Ok(trf(
                        "{z} zone(s) et {m} mesure(s) chargée(s).",
                        &[("z", z.to_string()), ("m", m.to_string())],
                    )),
                    Err(e) => Err(trf("Chargement impossible : {e}", &[("e", e)])),
                };
                seg_status.try_set(Some(status));
                seg_busy.try_set(false);
            });
        }
    });
    let on_load_sr = Callback::new({
        let client = client.clone();
        let store_for = store_for.clone();
        let stores = stores.clone();
        move |sr_series_uid: String| {
            // Read in its own study; what it references is looked for there.
            let Some(study_uid) = studies.study_of(&sr_series_uid) else {
                sr_status.set(Some(
                    Err(tr("série absente des études ouvertes").to_owned()),
                ));
                return;
            };
            let (client, store_for, stores) = (client.clone(), store_for.clone(), stores.clone());
            // Questionnaires that may have written the report: the followed
            // one first.
            let slide_candidates: Vec<Workflow> = slide_workflow
                .get_untracked()
                .into_iter()
                .chain(workflows.get_untracked())
                .filter(|w| w.questionnaire.is_some() && w.applies_to(true, "SM"))
                .collect();
            let load_ann = load_ann.clone();
            let stores_for_zones = stores.clone();
            let candidates: Vec<Workflow> = workflow
                .get_untracked()
                .into_iter()
                .chain(workflows.get_untracked())
                .filter(|w| w.questionnaire.is_some() && w.applies_to(false, ""))
                .collect();
            // A report open in a cell no longer shown does not count.
            let shown = assignments.with_untracked(|a| {
                shown_in_layout(a, layout.get_untracked().cells(), &sr_series_uid)
            });
            // Loaded from the report's cell: the panels follow the active
            // cell, so the last image cell becomes active again to show what
            // the report brings.
            let visible = layout.get_untracked().cells();
            let image_cell = last_image_cell.get_untracked().filter(|&c| {
                c < visible
                    && assignments
                        .with_untracked(|a| a[c].clone())
                        .is_some_and(|uid| !no_slices_uid(&uid))
            });
            if let Some(cell) = image_cell
                && assignments
                    .with_untracked(|a| a[active.get_untracked().min(MAX_CELLS - 1)].clone())
                    .is_some_and(|uid| is_document_uid(&uid))
            {
                active.set(cell);
            }
            sr_busy.set(true);
            panel_tab.set(PanelTab::Measurements);
            leptos::task::spawn_local(async move {
                let result = async {
                    let instances = client
                        .series_metadata(&study_uid, &sr_series_uid)
                        .await
                        .map_err(|e| e.to_string())?;
                    // The instance chosen in a cell showing the report, else the first.
                    let chosen = shown
                        .then(|| sr_documents.selected_sop(&sr_series_uid))
                        .flatten();
                    let sop_uid = &instances
                        .iter()
                        .find(|i| Some(&i.sop_instance_uid) == chosen.as_ref())
                        .or(instances.first())
                        .ok_or("série SR vide")?
                        .sop_instance_uid;
                    let bytes = client
                        .retrieve_instance(&study_uid, &sr_series_uid, sop_uid)
                        .await
                        .map_err(|e| e.to_string())?;
                    let doc = decode_sr(&bytes).map_err(|e| e.to_string())?;
                    // Answers for the zones of a slide (ANN groups).
                    let zone_report = slide_candidates.iter().find_map(|w| {
                        let q = w.questionnaire.as_ref()?;
                        let answered = zone_answers_from_report(q, &doc.root);
                        (!answered.is_empty()).then(|| (w.clone(), answered))
                    });
                    if let Some((followed, answered)) = zone_report {
                        let q = followed.questionnaire.clone().expect("candidates have one");
                        slide_workflow.try_set(Some(followed));
                        let zones_of = |sop: &str| {
                            stores_for_zones.borrow().values().find_map(|s| {
                                s.zones()
                                    .filter(|z| z.sop_uid().get_untracked().as_deref() == Some(sop))
                            })
                        };
                        let mut applied = 0;
                        for (ann_sop, group_uid, answers) in &answered {
                            if zones_of(ann_sop).is_none()
                                && let Some(ann_series) = doc.series_of(ann_sop)
                            {
                                load_ann(ann_series.to_owned()).await?;
                            }
                            if let Some(zones) = zones_of(ann_sop) {
                                // Read back over zones as stored: the
                                // answers are stored too.
                                let stored = !zones.needs_saving();
                                zones.characterize(group_uid, &q, answers.clone());
                                if stored {
                                    zones.mark_stored(zones.snapshot());
                                }
                                applied += 1;
                            }
                        }
                        panel_tab.set(PanelTab::Workflow);
                        return Ok(SrLoaded::Characterizations(applied));
                    }
                    // A series read without segment: the workflow goes on,
                    // its empty segmentation confirmed as such.
                    if let Some(source) = no_segment_reported(&doc.root) {
                        if let Some(followed) = candidates.first() {
                            workflow.try_set(Some(followed.clone()));
                        }
                        if is_image_uid(&source) {
                            assign(image_cell_for(&source), source.clone());
                            let store = store_for(&source);
                            wait_stack(&store).await?;
                            if let Some(seg) = store
                                .segmentation()
                                .filter(|seg| !seg.read_only().get_untracked())
                                && seg.voxels().get_untracked() == 0
                            {
                                seg.no_segment().set(true);
                                seg.mark_no_segment_reported();
                            }
                        }
                        panel_tab.set(PanelTab::Workflow);
                        return Ok(SrLoaded::NoSegment);
                    }
                    let reported = annotations_from_report(&doc.root);
                    let read = |w: &Workflow| -> Option<(Workflow, Vec<(ImageRef, Answers)>)> {
                        let q = w.questionnaire.as_ref()?;
                        Some((w.clone(), answers_from_report(q, &doc.root)))
                    };
                    let found = candidates
                        .iter()
                        .filter_map(read)
                        .find(|(_, c)| c.iter().any(|(_, a)| !a.choices.is_empty()))
                        .or_else(|| candidates.first().and_then(read));
                    if let Some((followed, characterizations)) =
                        found.filter(|(_, c)| !c.is_empty())
                    {
                        let q = followed
                            .questionnaire
                            .as_ref()
                            .expect("read workflows have a questionnaire");
                        workflow.try_set(Some(followed.clone()));
                        // Each referenced SEG is loaded once, if it is not
                        // loaded yet nor being loaded.
                        let find = |sop: &str| {
                            stores.borrow().values().find_map(|store| {
                                store
                                    .segmentations()
                                    .into_iter()
                                    .find(|seg| {
                                        seg.sop_uid().get_untracked().as_deref() == Some(sop)
                                    })
                                    .map(|seg| (store.clone(), seg))
                            })
                        };
                        let mut applied = 0;
                        let mut characterized_segs = Vec::new();
                        // What each segment group holds besides its answers:
                        // a category flagged as the reader's, measurements.
                        let groups = segment_groups(&doc.root);
                        for (seg_ref, answers) in &characterizations {
                            let sop = seg_ref.sop_instance_uid.as_str();
                            if let Some(seg_series) = doc.series_of(sop) {
                                let name = series.with_untracked(|list| {
                                    list.iter()
                                        .find(|s| s.series_uid == seg_series)
                                        .map(|s| s.description.clone())
                                        .unwrap_or_else(|| "Segmentation".into())
                                });
                                // The SEG's study, else the report's.
                                let seg_study = studies
                                    .study_of(seg_series)
                                    .unwrap_or_else(|| study_uid.clone());
                                let load = load_segmentation(
                                    &client,
                                    &seg_study,
                                    seg_series,
                                    Some(sop),
                                    &name,
                                    false,
                                    series.with_untracked(|list| {
                                        seg_source_candidates(list, &seg_study)
                                    }),
                                    |source| {
                                        if !is_image_uid(source) {
                                            return None;
                                        }
                                        assign(image_cell_for(source), source.to_owned());
                                        Some(store_for(source))
                                    },
                                    seg_loads,
                                );
                                if let Some(result) = load_seg_once(
                                    segs_loading,
                                    sop,
                                    |sop| find(sop).is_some(),
                                    load,
                                )
                                .await
                                {
                                    result?;
                                }
                            }
                            // The workflow goes on with it: a SEG only shown
                            // until now becomes the edited segmentation.
                            if let Some((store, seg)) = find(sop)
                                && seg.read_only().get_untracked()
                            {
                                store.edit_segmentation(&seg);
                            }
                            let number = seg_ref.segment.and_then(|n| {
                                find(sop).and_then(|(_, seg)| {
                                    seg.segment_of_dicom_number(n).map(|number| (seg, number))
                                })
                            });
                            if let Some((seg, number)) = number {
                                seg.characterize(number, q, answers.clone());
                                let group = groups
                                    .iter()
                                    .find(|(r, _)| r == seg_ref)
                                    .map(|(_, group)| *group);
                                // Only a category flagged as the reader's is
                                // their choice; else the proposal, recomputed
                                // once the values are decoded.
                                if let Some(config) = followed.lung_rads.as_deref() {
                                    let choice = group.and_then(|g| {
                                        crate::lung_rads::choice_from_group(config, g)
                                    });
                                    seg.choose_lung_rads(number, choice);
                                }
                                let written = group.map_or_else(ReportedExtra::default, |g| {
                                    ReportedExtra::from_items(&g.children)
                                });
                                applied += 1;
                                characterized_segs.push((seg, number, written));
                            }
                        }
                        // What the report holds is on the PACS: « Terminer »
                        // stores nothing again until it changes.
                        for (seg, _, _) in &characterized_segs {
                            let written: BTreeMap<u8, ReportedExtra> = characterized_segs
                                .iter()
                                .filter(|(other, _, _)| other == seg)
                                .map(|(_, n, extra)| (*n, extra.clone()))
                                .collect();
                            let mut stored = seg.answers().get_untracked();
                            stored.retain(|n, _| written.contains_key(n));
                            let mut choices = seg.lung_rads().get_untracked();
                            choices.retain(|n, _| written.contains_key(n));
                            seg.mark_reported(
                                stored,
                                choices,
                                doc.header.verified == Some(true),
                                written,
                            );
                        }
                        if reported.is_empty() {
                            panel_tab.set(PanelTab::Workflow);
                            return Ok(SrLoaded::Characterizations(applied));
                        }
                    }
                    if reported.is_empty() {
                        return Err("ce rapport ne contient aucune mesure sur une image".to_owned());
                    }
                    let mut loaded = Vec::new();
                    let mut in_space = Vec::new();
                    for r in &reported {
                        if matches!(r.region, RegionRef::Patient { .. }) {
                            in_space.push(r);
                            continue;
                        }
                        let Some(series_uid) = r
                            .image()
                            .and_then(|image| doc.series_of(&image.sop_instance_uid))
                            .filter(|uid| is_image_uid(uid))
                        else {
                            continue;
                        };
                        let store = store_for(series_uid);
                        let stack = wait_stack(&store).await?;
                        if let Some(a) = reports::reported_annotation(r, series_uid, &stack) {
                            loaded.push(a);
                        }
                    }
                    // Measurements in patient space (MPR planes, other
                    // software): placed among the image series of the
                    // report's study, read from their metadata (no series
                    // opened for it).
                    if !in_space.is_empty() {
                        let uids: Vec<String> = series.with_untracked(|list| {
                            list.iter()
                                .filter(|s| is_image_series(s) && s.study_uid == study_uid)
                                .map(|s| s.series_uid.clone())
                                .collect()
                        });
                        let mut stacks = Vec::new();
                        for uid in uids {
                            if let Ok(stack) =
                                crate::data::series_stack(&client, &study_uid, &uid).await
                            {
                                stacks.push((uid, stack));
                            }
                        }
                        let candidates: Vec<reports::Candidate> = stacks
                            .iter()
                            .map(|(uid, stack)| reports::Candidate {
                                series_uid: uid,
                                stack,
                            })
                            .collect();
                        let stack_of = |uid: &str| {
                            stacks
                                .iter()
                                .find(|(u, _)| u == uid)
                                .map(|(_, stack)| stack.as_ref())
                        };
                        for r in in_space {
                            let (
                                RegionRef::Patient {
                                    frame_of_reference_uid,
                                    plane,
                                },
                                RecordPoints::Patient(points),
                            ) = (&r.region, &r.points)
                            else {
                                continue;
                            };
                            let placement = reports::place_in_patient_space(
                                points,
                                frame_of_reference_uid,
                                plane.as_ref(),
                                &candidates,
                            );
                            let Some(mut a) = reports::placed_annotation(r, &placement, stack_of)
                            else {
                                continue;
                            };
                            // The MPR of its base is open: onto its plane there.
                            if let Some(p) = a.mpr_plane.clone().filter(|_| a.is_off_slice()) {
                                let uid = format!("mpr:{}:{}", p.plane_name, p.base_series_uid);
                                let stack = stores
                                    .borrow()
                                    .get(&uid)
                                    .and_then(|s| s.stack())
                                    .and_then(Result::ok);
                                if let Some(stack) = stack {
                                    reports::move_onto(&mut a, &uid, &stack);
                                }
                            }
                            loaded.push(a);
                        }
                    }
                    // Shown first: a measurement on an image, else one on a
                    // closed MPR plane (its jump opens the MPR).
                    let first = loaded
                        .iter()
                        .position(|a| !a.is_off_slice())
                        .or_else(|| loaded.iter().position(|a| a.unplaced.is_none()));
                    let unplaced = loaded.iter().filter(|a| a.unplaced.is_some()).count();
                    let count = loaded.len();
                    // A measurement already there (the same report loaded
                    // again) is not added twice: `add_reported`.
                    let ids = annotations.add_reported(loaded);
                    // Taken once added: the jump selects it by its id.
                    let first = first
                        .and_then(|i| annotations.get(*ids.get(i)?))
                        .map(Box::new);
                    if count == 0 {
                        return Err("aucune image référencée n'est dans l'étude".to_owned());
                    }
                    Ok::<_, String>(SrLoaded::Measurements {
                        first,
                        count,
                        unplaced,
                        total: reported.len(),
                    })
                }
                .await;
                match result {
                    Ok(SrLoaded::NoSegment) => {
                        let text: String = tr(
                            "Rapport « aucun segment » chargé : la série a été lue sans segment à mettre.",
                        )
                        .into();
                        seg_status.try_set(Some(Ok(text.clone())));
                        sr_status.try_set(Some(Ok(text)));
                    }
                    Ok(SrLoaded::Characterizations(n)) => {
                        let text = trf(
                            "{n} caractérisation(s) de segment chargée(s).",
                            &[("n", n.to_string())],
                        );
                        seg_status.try_set(Some(Ok(text.clone())));
                        sr_status.try_set(Some(Ok(text)));
                    }
                    Ok(SrLoaded::Measurements {
                        first,
                        count,
                        unplaced,
                        total,
                    }) => {
                        if let Some(first) = first {
                            on_jump.run(*first);
                        }
                        let missing = total - count;
                        let mut text = if missing > 0 {
                            trf(
                                "{n} mesure(s) chargée(s) ; {m} introuvable(s).",
                                &[("n", count.to_string()), ("m", missing.to_string())],
                            )
                        } else {
                            trf("{n} mesure(s) chargée(s).", &[("n", count.to_string())])
                        };
                        if unplaced > 0 {
                            text.push(' ');
                            text.push_str(&trf(
                                "{n} non placée(s) : aucune image de l'étude ne les porte.",
                                &[("n", unplaced.to_string())],
                            ));
                        }
                        sr_status.try_set(Some(Ok(text)));
                    }
                    Err(e) => {
                        sr_status
                            .try_set(Some(Err(trf("Chargement impossible : {e}", &[("e", e)]))));
                    }
                }
                sr_busy.try_set(false);
            });
        }
    });

    // What the active cell shows, for the shortcuts' popup (BF-28): its first filter.
    if let Some(shortcuts) = use_context::<crate::components::shortcuts_dialog::ShortcutsState>() {
        let store_for = store_for.clone();
        Effect::new(move |_| {
            use crate::shortcuts::ShortcutContext;
            let cell = active.get().min(MAX_CELLS - 1);
            let uid = assignments.with(|a| a[cell].clone());
            let context = match uid.as_deref() {
                Some(u) if vrt_base(u).is_some() => {
                    if vrt_states[cell].with(|s| s.as_ref().is_some_and(|s| s.bev.is_some())) {
                        ShortcutContext::BeamView
                    } else {
                        ShortcutContext::Volume
                    }
                }
                Some(u) if is_waveform_uid(u) || u.starts_with("video:") => ShortcutContext::Media,
                Some(u) if !is_document_uid(u) && store_for(u).is_video() == Some(true) => {
                    ShortcutContext::Media
                }
                _ => ShortcutContext::Image,
            };
            shortcuts.context.set(Some(context));
        });
        on_cleanup(move || shortcuts.context.set(None));
    }
    // « TEP seule » ↔ fusion of the active cell (key T), set once the PET
    // actions exist below.
    let pet_shortcut = StoredValue::new(None::<Callback<usize>>);
    let keys_store_for = store_for.clone();
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        let in_input = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|e| {
                let input_type = e.get_attribute("type").unwrap_or_default();
                field_takes_key(&e.tag_name(), &input_type, &ev.key())
            });
        // What the key does in a 2D and in a 3D cell, from the key table (BF-28).
        let key = ev.key();
        let (image_action, volume_action) = crate::preferences::with_current(|p| {
            (
                p.keymap.action(KeyContext::Image, &key),
                p.keymap.action(KeyContext::Volume, &key),
            )
        });
        // The keys of the plane rotations typed with AltGr (AZERTY) or Option (macOS) still
        // turn the MPR planes.
        let alt_rotation = crate::components::crosshair_layer::rotation_typed_with_alt(
            image_action,
            ev.alt_key(),
            ev.get_modifier_state("AltGraph"),
        );
        if in_input || (ev.alt_key() && !alt_rotation) {
            return;
        }
        // A 3D cell has its own keys (`vrt::key_action`), none of the 2D ones
        // but `V` (the 3D asked for again: a failed volume is retried), `F`
        // (its PET, dose, surfaces and marks hidden or shown), `D` (its
        // dose's isosurfaces ↔ wash, the 2D's lines ↔ wash) and `B` (its
        // beam's-eye view, whose own keys come before `key_action`).
        let active_cell = active.get_untracked().min(MAX_CELLS - 1);
        if assignments.with_untracked(|a| a[active_cell].as_deref().and_then(vrt_base).is_some()) {
            if ev.ctrl_key() || ev.meta_key() {
                return;
            }
            if volume_action == Some(KeyAction::Open3d) {
                on_vrt.run(VrtOpen::Here);
                ev.prevent_default();
                return;
            }
            // A key image of the 3D view: a capture of what it shows.
            if volume_action == Some(KeyAction::KeyImage) {
                ev.prevent_default();
                if ev.repeat() {
                    return;
                }
                on_key_image.run(());
                return;
            }
            // Everything the 3D draws over its CT — the PET fused in it, its
            // dose, the surfaces and marks of its objects — hidden when one of
            // them is shown, else all shown (`vrt::f_key_shows`): the bare CT a
            // key away. The surfaces count once the CT has objects for the 3D.
            if volume_action == Some(KeyAction::Overlays) {
                let pet_shown = pet[active_cell].with_untracked(|d| {
                    d.as_ref()
                        .filter(|d| d.mode == PetMode::Fusion)
                        .map(|d| d.visible)
                });
                let dose_shown =
                    dose[active_cell].with_untracked(|d| d.as_ref().map(|d| d.visible));
                let base = assignments.with_untracked(|a| {
                    a[active_cell]
                        .as_deref()
                        .and_then(vrt_base)
                        .map(str::to_owned)
                });
                let surfaces_on = vrt_states[active_cell]
                    .with_untracked(|s| s.as_ref().is_none_or(|s| s.surfaces_visible));
                let surfaces = base.and_then(|base| {
                    let (mut any, mut open) = (false, false);
                    if let Some(scene) = untrack(|| surface_store.state(&base)) {
                        any |= !scene.candidates.is_empty();
                        open |= scene.candidates.iter().any(|c| c.visible);
                    }
                    for set in untrack(|| structure_sets.for_series(&base)) {
                        let hidden = set.hidden.get_untracked();
                        for roi in mark_rois(&set.geometry) {
                            any = true;
                            open |= !hidden.contains(&roi);
                        }
                    }
                    any.then_some(surfaces_on && open)
                });
                if let Some(shows) = f_key_shows(pet_shown, dose_shown, surfaces) {
                    if pet_shown.is_some() {
                        pet[active_cell].update(|d| {
                            if let Some(d) = d {
                                d.visible = shows;
                            }
                        });
                    }
                    if dose_shown.is_some() {
                        dose[active_cell].update(|d| {
                            if let Some(d) = d {
                                d.visible = shows;
                            }
                        });
                    }
                    if surfaces.is_some() {
                        vrt_states[active_cell].update(|s| {
                            if let Some(s) = s.as_mut() {
                                s.surfaces_visible = shows;
                            }
                        });
                    }
                    ev.prevent_default();
                }
                return;
            }
            if volume_action == Some(KeyAction::DoseStyle) {
                if dose[active_cell].with_untracked(Option::is_some) {
                    dose[active_cell].update(|d| {
                        if let Some(d) = d {
                            toggle_style(d);
                        }
                    });
                    ev.prevent_default();
                }
                return;
            }
            // The CT's frame of reference, once its metadata is read.
            let frame = || {
                assignments
                    .with_untracked(|a| {
                        a[active_cell]
                            .as_deref()
                            .and_then(vrt_base)
                            .map(str::to_owned)
                    })
                    .and_then(|base| untrack(|| keys_store_for(&base).stack()))
                    .and_then(Result::ok)
                    .and_then(|s| {
                        s.instances
                            .first()
                            .and_then(|m| m.frame_of_reference_uid.clone())
                    })
            };
            // A beam's-eye view's keys first (`vrt::bev_key`): ← / → the
            // control points of its beam, or its energy layers for an ion beam
            // with layers (`BevTarget::stepped`; that beam chosen,
            // `Plans::set_point`, bounded), ↑ / ↓ the beams of its plan in file order (chosen: the
            // view follows, `bev_after_selection`; bounded), `B` and Échap back
            // to the camera from before, `1`–`6` to a standard view
            // (`VrtState::show_view`); `R` goes on to `key_action` (the reset).
            let bev =
                vrt_states[active_cell].with_untracked(|s| s.as_ref().and_then(|s| s.bev.clone()));
            // The cell's base (CT or MR), which its refusals name.
            let base = vrt_states[active_cell]
                .with_untracked(|s| s.as_ref().map_or(Modality3d::Ct, |s| s.modality));
            if let Some(bev) = bev
                && let Some(action) = bev_key(&key, volume_action)
            {
                match action {
                    BevKey::Leave => {
                        vrt_states[active_cell].update(|s| {
                            if let Some(s) = s.as_mut() {
                                s.leave_bev();
                            }
                        });
                    }
                    BevKey::LeaveTo(view) => {
                        vrt_turns.update(|n| *n += 1);
                        vrt_states[active_cell].update(|s| {
                            if let Some(s) = s.as_mut() {
                                s.apply_key(VrtKey::View(view));
                            }
                        });
                    }
                    BevKey::Point(step) => {
                        let frame = frame();
                        if let Ok(target) =
                            untrack(|| plans.bev_target(frame.as_deref(), base, &bev))
                            && let Some(next) = target.stepped(step)
                        {
                            // Fast images while the keys come, as for a turn.
                            vrt_turns.update(|n| *n += 1);
                            plans.select(&target.plan, target.number);
                            plans.set_point(next, target.steps().1);
                        }
                    }
                    BevKey::Beam(step) => {
                        let frame = frame();
                        if let Some(next) =
                            untrack(|| plans.bev_step_beam(frame.as_deref(), &bev, step))
                        {
                            vrt_turns.update(|n| *n += 1);
                            plans.select(&next.plan, next.beam);
                        }
                    }
                }
                ev.prevent_default();
                return;
            }
            // `B` looks from a beam (the chosen one, else the first the 3D
            // draws: `Plans::bev_entry`, chosen in its turn).
            if volume_action == Some(KeyAction::BeamView) {
                let frame = frame();
                match untrack(|| plans.bev_entry(frame.as_deref())) {
                    Some(view) => {
                        plans.select(&view.plan, view.beam);
                        vrt_states[active_cell].update(|s| {
                            if let Some(s) = s.as_mut() {
                                s.enter_bev(&view.plan, view.beam);
                            }
                        });
                    }
                    None => vrt_status.set(Some(
                        match base {
                            Modality3d::Ct => tr(
                                "Vue du faisceau : aucun faisceau d'un plan montré dans le repère de la CT.",
                            ),
                            Modality3d::Mr => tr(
                                "Vue du faisceau : aucun faisceau d'un plan montré dans le repère de l'IRM.",
                            ),
                        }
                        .to_owned(),
                    )),
                }
                ev.prevent_default();
                return;
            }
            // `R` resets the window and opacity of its PET too (table and
            // visibility stay, as in 2D), or those of its dose, drawn as
            // isosurfaces again (`vrt::reset_dose_3d`); the view and the 3D
            // settings (the PET's render and threshold, the surfaces' among
            // them) below. `T` does nothing: never a PET alone in 3D.
            if volume_action == Some(KeyAction::Reset) {
                if pet[active_cell].with_untracked(Option::is_some) {
                    pet[active_cell].update(|d| {
                        if let Some(d) = d {
                            d.window = None;
                            d.opacity = DEFAULT_OPACITY;
                        }
                    });
                }
                if dose[active_cell].with_untracked(Option::is_some) {
                    dose[active_cell].update(|d| {
                        if let Some(d) = d {
                            reset_dose_3d(d);
                        }
                    });
                }
            }
            let Some(action) = volume_action.and_then(vrt_key) else {
                return;
            };
            if action.turns_view() {
                // Fast images while the keys come, as for a drag.
                vrt_turns.update(|n| *n += 1);
            }
            vrt_states[active_cell].update(|s| {
                if let Some(s) = s.as_mut() {
                    s.apply_key(action);
                }
            });
            ev.prevent_default();
            return;
        }
        // A video cell (BF-13) has its own keys: play, frames, speed, fit;
        // none of the image keys, `K` refused with a word.
        if let Some(on_video) = video_keys.handler(active_cell) {
            if ev.ctrl_key() || ev.meta_key() {
                return;
            }
            if let Some(key) = video_key(&ev.key()) {
                on_video.run(key);
                ev.prevent_default();
            } else if image_action == Some(KeyAction::KeyImage) {
                key_status.set(Some(KeyRefusal::Video.message().to_owned()));
                ev.prevent_default();
            }
            return;
        }
        if (ev.ctrl_key() || ev.meta_key()) && !alt_rotation {
            // On a slide, undo and redo act on its zones.
            if let Some(zones) = active_store
                .get_untracked()
                .filter(|s| s.slide_data().is_some())
                .and_then(|s| s.zones())
            {
                match (ev.key().to_lowercase().as_str(), ev.shift_key()) {
                    ("z", false) => zones.undo(),
                    ("z", true) | ("y", false) => zones.redo(),
                    _ => return,
                };
                ev.prevent_default();
                return;
            }
            let segmentation = active_store
                .get_untracked()
                .and_then(|s| s.source_store().segmentation());
            match (
                ev.key().to_lowercase().as_str(),
                ev.shift_key(),
                segmentation,
            ) {
                ("z", false, Some(seg)) => seg.undo(),
                ("z", true, Some(seg)) | ("y", false, Some(seg)) => seg.redo(),
                _ => return,
            }
            ev.prevent_default();
            return;
        }
        // Escape cancels a crosshair handle being dragged (BF-04): its orientation or point
        // of before.
        if ev.key() == "Escape" && mpr_handles.cancel() {
            ev.prevent_default();
            return;
        }
        // Keys scroll a report cell as any page: nothing to do for it. A
        // waveform cell takes ← / → (scroll) and Delete (its caliper).
        let shown =
            assignments.with_untracked(|a| a[active.get_untracked().min(MAX_CELLS - 1)].clone());
        if shown.as_deref().is_some_and(is_waveform_uid) {
            let cell = active.get_untracked().min(MAX_CELLS - 1);
            if waveform_documents.key(cell, &ev.key(), ev.shift_key()) {
                ev.prevent_default();
            }
            return;
        }
        if shown.is_some_and(|uid| is_document_uid(&uid)) {
            return;
        }
        // A trace being drawn takes Backspace (its last vertex, not the
        // selection), Enter (closed) and Escape (abandoned): `trace_key`.
        let cell = active.get_untracked().min(MAX_CELLS - 1);
        let effect = traces[cell].with_untracked(|t| trace_key(t.as_ref(), &ev.key()));
        if effect != KeyEffect::NotMine {
            let mut done = None;
            traces[cell].update(|t| done = apply_key(t, effect));
            if let Some(a) = done {
                annotations.add(a);
            }
            ev.prevent_default();
            return;
        }
        let state = target.get_untracked();
        let Some(action) = image_action else {
            return;
        };
        match action {
            KeyAction::NextSlice => state.update(|s| s.step(1)),
            KeyAction::PreviousSlice => state.update(|s| s.step(-1)),
            KeyAction::Reset => on_reset.run(()),
            // Every overlay of the cell: hidden if one is shown, else shown.
            KeyAction::Overlays => {
                let cell = active.get_untracked().min(MAX_CELLS - 1);
                let pet_fused = pet[cell]
                    .with_untracked(|d| d.as_ref().is_some_and(|d| d.mode == PetMode::Fusion));
                let has_dose = dose[cell].with_untracked(Option::is_some);
                if !pet_fused && !has_dose {
                    return;
                }
                let shown = (pet_fused
                    && pet[cell].with_untracked(|d| d.as_ref().is_some_and(|d| d.visible)))
                    || dose[cell].with_untracked(|d| d.as_ref().is_some_and(|d| d.visible));
                if pet_fused {
                    pet[cell].update(|d| {
                        if let Some(d) = d {
                            d.visible = !shown;
                        }
                    });
                }
                if has_dose {
                    dose[cell].update(|d| {
                        if let Some(d) = d {
                            d.visible = !shown;
                        }
                    });
                }
            }
            // PET alone ↔ fused on its anatomical series.
            KeyAction::PetAlone => {
                let cell = active.get_untracked().min(MAX_CELLS - 1);
                if pet[cell].with_untracked(Option::is_none) {
                    return;
                }
                if let Some(toggle) = pet_shortcut.get_value() {
                    toggle.run(cell);
                }
            }
            // Dose wash ↔ isodose lines.
            KeyAction::DoseStyle => {
                let cell = active.get_untracked().min(MAX_CELLS - 1);
                if dose[cell].with_untracked(Option::is_none) {
                    return;
                }
                dose[cell].update(|d| {
                    if let Some(d) = d {
                        toggle_style(d);
                    }
                });
            }
            KeyAction::Invert => state.update(|s| s.invert = !s.invert),
            // With the crosshair tool on an MPR cell, the planes turned in its view (BF-04);
            // by 1° with Shift (`{` / `}`: Shift + `[` / `]` on a QWERTY keyboard).
            KeyAction::PlanesMinus | KeyAction::PlanesPlus => {
                let direction = if action == KeyAction::PlanesPlus {
                    1.0
                } else {
                    -1.0
                };
                let fine = ev.shift_key() || matches!(key.as_str(), "{" | "}");
                let turned = tool.get_untracked() == Tool::Crosshair
                    && !mpr_handles.dragging()
                    && active_store.get_untracked().is_some_and(|store| {
                        crate::components::crosshair_layer::rotate_by(
                            mpr_orientations,
                            &store,
                            state.with_untracked(|s| s.camera),
                            crate::components::crosshair_layer::rotation_step(direction, fine),
                        )
                    });
                if !turned {
                    return;
                }
            }
            // The 3D of the active series.
            KeyAction::Open3d => on_vrt.run(VrtOpen::Here),
            // « Synchroniser ici » (BF-06): the active cell linked with the
            // visible cells of another study without a common frame; `L` on a
            // linked cell breaks its links (« Délier »).
            KeyAction::SyncHere => {
                if ev.repeat() || ev.ctrl_key() || ev.meta_key() {
                    return;
                }
                if unlink_available.get_untracked() {
                    on_unlink.run(());
                } else {
                    on_sync_here.run(());
                }
            }
            // The shown image marked or unmarked as a key image (BF-26); nothing while a
            // measurement is being traced.
            KeyAction::KeyImage => {
                // Held down, the key repeats: one toggle per press, not on/off.
                if ev.repeat() || traces[cell].with_untracked(Option::is_some) {
                    return;
                }
                on_key_image.run(());
            }
            // Only an annotation visible in the active viewport can be deleted.
            KeyAction::DeleteMeasurement => {
                let shown = annotations
                    .selected
                    .get_untracked()
                    .and_then(|id| annotations.get(id))
                    .filter(|a| {
                        let Some(store) = active_store.get_untracked() else {
                            return false;
                        };
                        if store.slide_data().is_some() {
                            return store.series_uid() == a.series_uid;
                        }
                        // What the layer shows (and the pointer grabs).
                        let Some(slice) = state.with_untracked(|s| s.slice) else {
                            return false;
                        };
                        let Some(Ok(stack)) = untrack(|| store.stack()) else {
                            return false;
                        };
                        crate::annotations::is_shown_in_view(
                            a,
                            store.series_uid(),
                            slice,
                            store.source_store().series_uid(),
                            stack.plane(slice).as_ref(),
                            reports::half_step(&stack, slice),
                        )
                    });
                match shown {
                    Some(a) => annotations.remove(a.id),
                    None => return,
                }
            }
            KeyAction::Cine => playing.update(|p| *p = !*p),
            // A tool of the toolbar, when the user gave it a key.
            KeyAction::Tool(t) => {
                if ev.repeat() {
                    return;
                }
                tool.set(t);
            }
            // A 3D action, never resolved in a 2D cell.
            KeyAction::TurnLeft
            | KeyAction::TurnRight
            | KeyAction::TurnUp
            | KeyAction::TurnDown
            | KeyAction::View(_)
            | KeyAction::BeamView => return,
            // A CT window preset (`1` to `5` by default, as its menu); left alone where the
            // menu is greyed.
            KeyAction::WindowPreset(n) => {
                let Some(preset) =
                    crate::window_presets::CT_WINDOW_PRESETS.get(usize::from(n).wrapping_sub(1))
                else {
                    return;
                };
                if window_presets_unavailable.with_untracked(Option::is_some) {
                    return;
                }
                state.update(|s| crate::window_presets::apply(s, preset));
            }
        }
        ev.prevent_default();
    });
    on_cleanup(move || keys.remove());

    // Stacks of the PET series of the study, for the « TEP (n) » badges.
    let pet_stacks = RwSignal::new(Vec::<(SeriesSummary, Arc<ImageStack>)>::new());
    {
        let client = client.clone();
        let asked = StoredValue::new(Vec::<String>::new());
        Effect::new(move |_| {
            let pets: Vec<SeriesSummary> =
                series.with(|list| list.iter().filter(|s| is_pet_series(s)).cloned().collect());
            for s in pets {
                if asked.with_value(|a| a.contains(&s.series_uid)) {
                    continue;
                }
                asked.update_value(|a| a.push(s.series_uid.clone()));
                let client = client.clone();
                leptos::task::spawn_local(async move {
                    if let Ok(stack) =
                        crate::data::series_stack(&client, &s.study_uid, &s.series_uid).await
                    {
                        pet_stacks.try_update(|list| list.push((s, stack)));
                    }
                });
            }
        });
    }
    // The volumes of the PET series fused in some cell (kept for the cells
    // hidden by the layout), and only those.
    Effect::new({
        let store_for = store_for.clone();
        move |_| {
            let used: Vec<String> = pet
                .iter()
                .filter_map(|p| {
                    p.with(|d| {
                        d.as_ref()
                            .filter(|d| d.mode == PetMode::Fusion)
                            .map(|d| d.pet_series.clone())
                    })
                })
                .collect();
            for uid in &used {
                pet_volumes.ensure(&store_for(uid));
            }
            pet_volumes.retain(&used);
        }
    });
    // Shows `series_uid` in `cell` with `display`, on the image closest to the
    // one shown (« TEP seule » and back).
    let switch_pet_series = {
        let store_for = store_for.clone();
        move |cell: usize, series_uid: String, display: PetDisplay| {
            let point = assignments
                .with_untracked(|a| a[cell].clone())
                .and_then(|uid| {
                    let stack = stores.borrow().get(&uid)?.stack()?.ok()?;
                    let slice = states[cell].with_untracked(|s| s.slice)?;
                    let index = slice.min(stack.len().saturating_sub(1));
                    let meta = stack.meta(index);
                    let (plane, pixel) = (stack.plane(index)?, meta.pixel.as_ref()?);
                    let centre = plane.pixel_to_world(
                        f64::from(pixel.columns) / 2.0,
                        f64::from(pixel.rows) / 2.0,
                    );
                    Some((centre, plane.normal()))
                });
            let store = store_for(&series_uid);
            assign(cell, series_uid);
            pet[cell].set(Some(display));
            let Some((centre, normal)) = point else {
                return;
            };
            leptos::task::spawn_local(async move {
                if let Ok(stack) = wait_stack(&store).await
                    && let Some(index) = nearest_parallel_slice(&stack, normal, centre)
                {
                    states[cell].try_update(|s| s.show_slice(index, stack.len()));
                }
            });
        }
    };
    // The layers made by « Affiner… » (BF-30): said, then painted at once. The cell the
    // panel describes shows the copy's series (the PET alone when the copy lies on the PET
    // fused there, `seg_derive::copy_cell`), the workflow chosen in the dialog is followed,
    // even over another one, and the Workflow tab shows its tools on the copy, the edited
    // layer of its store. Nothing of this after a cancelled or failed copy.
    let on_derived = Callback::new({
        let switch_pet_series = switch_pet_series.clone();
        move |(message, store, chosen): (String, SeriesStore, Option<Workflow>)| {
            use crate::seg_derive::CopyCell;
            let Some(cell) = panel_cell.try_get_untracked() else {
                return;
            };
            let copy = store.source_store().series_uid().to_owned();
            let shown = assignments.with_untracked(|a| a[cell].clone());
            let fused = pet[cell].with_untracked(|d| {
                d.as_ref()
                    .filter(|d| d.mode == PetMode::Fusion)
                    .map(|d| (d.pet_series.clone(), d.base.clone()))
            });
            let action = crate::seg_derive::copy_cell(
                shown.as_deref(),
                fused.as_ref().map(|(pet, _)| pet.as_str()),
                &copy,
            );
            let mut message = message;
            if action != CopyCell::Stay {
                let name = described_series(&copy).unwrap_or_else(|| copy.clone());
                message.push(' ');
                message.push_str(&trf(
                    "La copie est sur la série « {s} » : affichée dans la case pour la modifier.",
                    &[("s", name)],
                ));
            }
            match action {
                CopyCell::Stay => {}
                CopyCell::PetAlone => {
                    let base = fused.and_then(|(_, base)| base);
                    let base = base.as_deref().map(crate::fusion::mpr_source);
                    switch_pet_series(cell, copy.clone(), PetDisplay::alone(&copy, base));
                }
                CopyCell::Assign => {
                    assign(cell, copy.clone());
                    if is_pet_uid(&copy) {
                        pet[cell].set(Some(PetDisplay::alone(&copy, None)));
                    }
                }
            }
            if let Some(chosen) = chosen {
                workflow.set(Some(chosen));
            }
            seg_status.set(Some(Ok(message)));
            panel_tab.set(PanelTab::Workflow);
        }
    });
    // Stacks of the RT Dose series of the study, for the « Dose (n) » badges.
    let dose_stacks = RwSignal::new(Vec::<(SeriesSummary, Arc<ImageStack>)>::new());
    {
        let client = client.clone();
        let asked = StoredValue::new(Vec::<String>::new());
        Effect::new(move |_| {
            let doses: Vec<SeriesSummary> =
                series.with(|list| list.iter().filter(|s| is_dose_series(s)).cloned().collect());
            for s in doses {
                if asked.with_value(|a| a.contains(&s.series_uid)) {
                    continue;
                }
                asked.update_value(|a| a.push(s.series_uid.clone()));
                let client = client.clone();
                leptos::task::spawn_local(async move {
                    if let Ok(stack) =
                        crate::data::series_stack(&client, &s.study_uid, &s.series_uid).await
                    {
                        dose_stacks.try_update(|list| list.push((s, stack)));
                    }
                });
            }
        });
    }
    // The volume of the instance each cell shows (kept for the cells hidden
    // by the layout), and only those; the plans they reference.
    Effect::new({
        let (store_for, client) = (store_for.clone(), client.clone());
        move |_| {
            let mut used: Vec<OverlayKey> = Vec::new();
            for d in dose.iter().filter_map(|d| d.get()) {
                let store = store_for(&d.dose_series);
                let Some(Ok(stack)) = store.stack() else {
                    continue;
                };
                let Some(key) = dose_key(&stack, &d) else {
                    continue;
                };
                if let Some(plan) = dose_infos(&stack)
                    .into_iter()
                    .find(|i| i.sop_uid == d.instance)
                    .and_then(|i| i.referenced_plan)
                {
                    // Looked for in the dose's study.
                    dose_plans.request(&client, store.study_uid(), &plan);
                }
                dose_volumes.ensure_key(
                    &store,
                    key.clone(),
                    build_dose,
                    NO_REDUCTION,
                    unreadable_dose,
                );
                used.push(key);
            }
            dose_volumes.retain_keys(&used);
        }
    });
    // Each cell's dose display in step with the type of the instance it
    // shows: a dose error (Dose Type ERROR) gets its signed window, table
    // and levels when opened or chosen in the instance selector, a dose its
    // own back (`fit_to_type`, which writes only on a change).
    for cell_dose in dose {
        let store_for = store_for.clone();
        let shown = Memo::new(move |_| {
            cell_dose.with(|d| {
                d.as_ref()
                    .map(|d| (d.dose_series.clone(), d.instance.clone(), d.error))
            })
        });
        Effect::new(move |_| {
            let Some((series, sop, error)) = shown.get() else {
                return;
            };
            let Some(Ok(stack)) = store_for(&series).stack() else {
                return;
            };
            if let Some(is_error) = instance_is_error(&stack, &sop)
                && is_error != error
            {
                cell_dose.update(|d| {
                    if let Some(d) = d {
                        fit_to_type(d, is_error);
                    }
                });
            }
        });
    }
    // What a cell's viewport needs of its dose besides the display.
    let dose_overlay_of = {
        let store_for = store_for.clone();
        move |cell: usize| -> Option<DoseOverlay> {
            let d = dose[cell].get()?;
            let stack = store_for(&d.dose_series).stack()?.ok()?;
            let key = dose_key(&stack, &d)?;
            let state = dose_volumes.state_of(&key)?;
            let instances = dose_infos(&stack);
            let plan = instances
                .iter()
                .find(|i| i.sop_uid == d.instance)
                .and_then(|i| i.referenced_plan.clone())
                .and_then(|sop| dose_plans.state(&sop));
            let reference = state
                .ready()
                .and_then(|v| resolved_reference(&d, v, plan.as_ref()));
            Some(DoseOverlay {
                state,
                reference,
                instances,
                plan,
            })
        }
    };
    let dose_overlays: [Signal<Option<DoseOverlay>>; MAX_CELLS] = std::array::from_fn(|i| {
        let dose_overlay_of = dose_overlay_of.clone();
        Signal::derive(move || dose_overlay_of(i))
    });
    // Each cell's dose unit in step with the largest value of the instance
    // it shows (mGy below 1 Gy, else Gy) until the user chooses one
    // (`fit_unit`, which writes only on a change).
    for (cell_dose, overlay) in dose.into_iter().zip(dose_overlays) {
        let largest = Memo::new(move |_| {
            if !cell_dose.with(|d| d.as_ref().is_some_and(|d| d.unit_auto)) {
                return None;
            }
            overlay.with(|o| {
                let v = o.as_ref()?.state.ready()?;
                Some((v.automatic_reference(), v.info.units.clone()))
            })
        });
        Effect::new(move |_| {
            let Some((largest, units)) = largest.get() else {
                return;
            };
            let fits = cell_dose.with_untracked(|d| {
                d.as_ref()
                    .is_none_or(|d| !d.unit_auto || d.unit == automatic_unit(largest, &units))
            });
            if !fits {
                cell_dose.update(|d| {
                    if let Some(d) = d {
                        fit_unit(d, largest, &units);
                    }
                });
            }
        });
    }
    // DVH reports: the dialog, the progress of the last analysis (per cell)
    // and the DVHs computed so far (dose instance and structure set).
    let dvh_report = RwSignal::new(None::<DvhReport>);
    let dose_analysis_status = RwSignal::new(None::<(usize, String)>);
    let dvh_cache = StoredValue::new(HashMap::<String, Vec<DvhRow>>::new());
    let dvh_running = StoredValue::new(false);
    let set_name = |set: &StructureSet| match set.header.title() {
        "" => tr("Structure set").to_owned(),
        title => title.to_owned(),
    };
    // Whether the instance the cell's dose shows carries DVHs.
    let dose_file_dvh = {
        let store_for = store_for.clone();
        move |cell: usize| -> bool {
            let Some(d) = dose[cell].get() else {
                return false;
            };
            store_for(&d.dose_series)
                .stack()
                .and_then(Result::ok)
                .and_then(|stack| {
                    stack
                        .instances
                        .iter()
                        .find(|m| m.sop_instance_uid == d.instance)
                        .map(|m| oxideviewer_core::dvh::has_dvh(&m.raw))
                })
                .unwrap_or(false)
        }
    };
    // Loaded structure sets in the frame of reference of the cell's dose.
    let dose_structure_sets = {
        let store_for = store_for.clone();
        move |cell: usize| -> Vec<(String, String)> {
            let Some(d) = dose[cell].get() else {
                return Vec::new();
            };
            let frame_of = |stack: &ImageStack| {
                stack
                    .instances
                    .first()
                    .and_then(|m| m.frame_of_reference_uid.clone())
            };
            let Some(frame) = store_for(&d.dose_series)
                .stack()
                .and_then(Result::ok)
                .and_then(|s| frame_of(&s))
            else {
                return Vec::new();
            };
            structure_sets.sets().with(|sets| {
                sets.iter()
                    .filter(|set| {
                        set.header.frame_of_reference_uids.contains(&frame)
                            || store_for(&set.referenced_series)
                                .stack()
                                .and_then(Result::ok)
                                .and_then(|s| frame_of(&s))
                                == Some(frame.clone())
                    })
                    .map(|set| (set.sop_uid.clone(), set_name(set)))
                    .collect()
            })
        }
    };
    // « HDV du fichier », « Dose par structure », « Calculer l'HDV ».
    let run_dose_analysis = {
        let store_for = store_for.clone();
        move |cell: usize, action: DoseAction| {
            let Some(d) = dose[cell].get_untracked() else {
                return;
            };
            let Some(Ok(stack)) = store_for(&d.dose_series).stack() else {
                return;
            };
            let dose_name = series
                .with_untracked(|list| {
                    list.iter()
                        .find(|s| s.series_uid == d.dose_series)
                        .map(|s| {
                            if s.description.is_empty() {
                                tr("Dose").to_owned()
                            } else {
                                s.description.clone()
                            }
                        })
                })
                .unwrap_or_default();
            let infos = dose_infos(&stack);
            let info = infos.iter().find(|i| i.sop_uid == d.instance).cloned();
            let instance = info.as_ref().map(instance_label).unwrap_or_default();
            let status = move |text: String| dose_analysis_status.set(Some((cell, text)));
            // The 100 % of the objectives in % of the dose: a prescription
            // or the user's dose, never the maximum.
            let reference = dose_overlays[cell]
                .get_untracked()
                .and_then(|o| o.reference)
                .filter(|r| {
                    !matches!(
                        r.source,
                        oxideviewer_core::rtplan::ReferenceSource::Maximum(_)
                    )
                })
                .map(|r| DvhReference {
                    gy: r.gy,
                    source: crate::dose::source_text(&r.source),
                });
            match action {
                DoseAction::FileDvh => {
                    let Some(meta) = stack
                        .instances
                        .iter()
                        .find(|m| m.sop_instance_uid == d.instance)
                    else {
                        return;
                    };
                    let set = oxideviewer_core::dvh::referenced_structure_set(&meta.raw)
                        .and_then(|sop| structure_sets.get(&sop));
                    let rows = file_rows(&meta.raw, set.as_ref().map(|s| s.geometry.as_ref()));
                    let unit = oxideviewer_core::dvh::stored_dvhs(&meta.raw)
                        .first()
                        .map(|s| s.dose_units.label())
                        .unwrap_or_else(|| "Gy".into());
                    let mut subtitle = format!("{dose_name} · {instance}");
                    if let Some(set) = &set {
                        subtitle.push_str(&format!(" · {}", set_name(set)));
                    }
                    dvh_report.set(Some(DvhReport {
                        title: tr("Histogramme dose-volume du RTDOSE").to_owned(),
                        subtitle,
                        source: DvhSource::File,
                        view: DvhView::Chart,
                        reference: reference.clone().filter(|_| unit == "Gy"),
                        unit,
                        rows,
                    }));
                }
                DoseAction::PerStructure(Some(ref sop)) | DoseAction::ComputeDvh(Some(ref sop)) => {
                    let view = if matches!(action, DoseAction::PerStructure(_)) {
                        DvhView::Table
                    } else {
                        DvhView::Chart
                    };
                    let title = match view {
                        DvhView::Table => tr("Dose par structure").to_owned(),
                        DvhView::Chart => tr("Histogramme dose-volume calculé").to_owned(),
                    };
                    let Some(set) = structure_sets.get(sop) else {
                        status(tr("Le RTSTRUCT n'est plus chargé.").to_owned());
                        return;
                    };
                    let Some(volume) =
                        dose_key(&stack, &d).and_then(|k| dose_volumes.ready_of_untracked(&k))
                    else {
                        status(tr("La dose n'est pas encore chargée.").to_owned());
                        return;
                    };
                    let subtitle = format!("{dose_name} · {instance} · {}", set_name(&set));
                    let unit = volume.info.units.label();
                    let report = move |rows: Vec<DvhRow>| DvhReport {
                        title: title.clone(),
                        subtitle: subtitle.clone(),
                        source: DvhSource::Computed,
                        view,
                        reference: reference.clone().filter(|_| unit == "Gy"),
                        unit: unit.clone(),
                        rows,
                    };
                    let cache_key = format!("{}|{}|{}", d.dose_series, d.instance, set.sop_uid);
                    if let Some(rows) = dvh_cache.with_value(|c| c.get(&cache_key).cloned()) {
                        dvh_report.set(Some(report(rows)));
                        return;
                    }
                    let numbers = computable(&set.geometry);
                    if numbers.is_empty() {
                        status(
                            tr("Aucune structure fermée à analyser dans ce RTSTRUCT.").to_owned(),
                        );
                        return;
                    }
                    if dvh_running.get_value() {
                        return;
                    }
                    dvh_running.set_value(true);
                    leptos::task::spawn_local(async move {
                        let mut rows = Vec::new();
                        let total = numbers.len();
                        for (k, number) in numbers.iter().enumerate() {
                            let Some(roi) = set.geometry.roi(*number) else {
                                continue;
                            };
                            dose_analysis_status.try_set(Some((
                                cell,
                                trf(
                                    "Calcul : {name} ({k} / {n})",
                                    &[
                                        ("name", roi.name.clone()),
                                        ("k", (k + 1).to_string()),
                                        ("n", total.to_string()),
                                    ],
                                ),
                            )));
                            // Lets the progress show between structures.
                            sleep(0).await;
                            let dvh = oxideviewer_core::dvh::compute(roi, |p| {
                                volume.volume.sample_linear(p).map(f64::from)
                            });
                            rows.push(DvhRow {
                                roi: Some(roi.number),
                                name: roi.name.clone(),
                                color: roi.color,
                                dvh: dvh.ok_or_else(|| tr("Structure sans volume").to_owned()),
                            });
                        }
                        dvh_running.try_set_value(false);
                        dvh_cache.try_update_value(|c| {
                            c.insert(cache_key, rows.clone());
                        });
                        dose_analysis_status.try_set(Some((
                            cell,
                            trf(
                                "{n} structure(s) analysée(s).",
                                &[("n", rows.len().to_string())],
                            ),
                        )));
                        dvh_report.try_set(Some(report(rows)));
                    });
                }
                _ => {}
            }
        }
    };
    // An analysis waiting for the structure set it opened and for the dose
    // of its cell (dropped and put back when the referenced series replaces
    // the shown one): run once that dose is built.
    let pending_analysis = RwSignal::new(None::<(usize, DoseAction)>);
    Effect::new({
        let store_for = store_for.clone();
        let run_dose_analysis = run_dose_analysis.clone();
        move |_| {
            let Some((cell, action)) = pending_analysis.get() else {
                return;
            };
            let Some(d) = dose[cell].get() else {
                return;
            };
            let Some(Ok(stack)) = store_for(&d.dose_series).stack() else {
                return;
            };
            let ready = dose_key(&stack, &d)
                .and_then(|k| dose_volumes.state_of(&k))
                .is_some_and(|state| state.ready().is_some());
            if ready {
                pending_analysis.set(None);
                untrack(|| run_dose_analysis(cell, action));
            }
        }
    });
    // « Dose par structure » / « Calculer l'HDV » with no structure set
    // loaded: opens the plan the dose references, the structure set that
    // plan (else the dose) references and its series in the cell, then
    // runs the analysis.
    let open_dose_structures = {
        let (client, store_for) = (client.clone(), store_for.clone());
        let (load_plan, load_rtstruct) = (load_plan.clone(), load_rtstruct.clone());
        move |cell: usize, per_structure: bool| {
            let status = move |text: &str| {
                dose_analysis_status.try_set(Some((cell, text.to_owned())));
            };
            let Some(d) = dose[cell].get_untracked() else {
                return;
            };
            let dose_store = store_for(&d.dose_series);
            let Some(Ok(stack)) = dose_store.stack() else {
                return;
            };
            let plan_sop = dose_infos(&stack)
                .into_iter()
                .find(|i| i.sop_uid == d.instance)
                .and_then(|i| i.referenced_plan);
            let dose_set = stack
                .instances
                .iter()
                .find(|m| m.sop_instance_uid == d.instance)
                .and_then(|m| oxideviewer_core::dvh::referenced_structure_set(&m.raw));
            if plan_sop.is_none() && dose_set.is_none() {
                return status(tr("Ni la dose ni son plan ne référencent de RTSTRUCT."));
            }
            pending_analysis.set(None);
            // The plan and structure set are looked for in the dose's study.
            let (client, study_uid) = (client.clone(), dose_store.study_uid().to_owned());
            let (load_plan, load_rtstruct) = (load_plan.clone(), load_rtstruct.clone());
            leptos::task::spawn_local(async move {
                let find = |sop: String| {
                    let (client, study_uid) = (client.clone(), study_uid.clone());
                    async move {
                        crate::sr_documents::with_retries(|| client.find_instance(&study_uid, &sop))
                            .await
                    }
                };
                let mut plan_set = None;
                let mut plan_error = None;
                if let Some(plan_sop) = plan_sop {
                    status(tr("Ouverture du plan référencé…"));
                    match find(plan_sop.clone()).await {
                        Ok(Some(location)) => {
                            match load_plan(location.series_uid, Some(plan_sop)).await {
                                Some(plan) => {
                                    plan_set = plan.plan.referenced_structure_set.clone();
                                }
                                None => {
                                    plan_error = Some(
                                        tr("Le RTPLAN référencé n'a pas pu être lu.").to_owned(),
                                    );
                                }
                            }
                        }
                        Ok(None) => {
                            plan_error = Some(tr("RTPLAN référencé absent de l'étude.").to_owned());
                        }
                        Err(e) => {
                            plan_error =
                                Some(trf("RTPLAN indisponible : {e}", &[("e", e.to_string())]));
                        }
                    }
                }
                let Some(set_sop) = plan_set.or(dose_set) else {
                    let text = plan_error.unwrap_or_else(|| {
                        tr("Ni la dose ni son plan ne référencent de RTSTRUCT.").to_owned()
                    });
                    return status(&text);
                };
                status(tr("Ouverture des structures référencées…"));
                let location = match find(set_sop.clone()).await {
                    Ok(Some(location)) => location,
                    Ok(None) => return status(tr("RTSTRUCT référencé absent de l'étude.")),
                    Err(e) => {
                        return status(&trf(
                            "RTSTRUCT indisponible : {e}",
                            &[("e", e.to_string())],
                        ));
                    }
                };
                // Also shows its series (the CT) in the cell, the dose kept.
                if load_rtstruct(cell, location.series_uid, Some(set_sop.clone()), false)
                    .await
                    .is_none()
                {
                    return status(tr("Le RTSTRUCT référencé n'a pas pu être ouvert."));
                }
                let action = if per_structure {
                    DoseAction::PerStructure(Some(set_sop))
                } else {
                    DoseAction::ComputeDvh(Some(set_sop))
                };
                pending_analysis.try_set(Some((cell, action)));
            });
        }
    };
    let dose_action = Callback::new({
        let client = client.clone();
        let run_dose_analysis = run_dose_analysis.clone();
        move |(cell, action): (usize, DoseAction)| match action {
            DoseAction::PerStructure(None) => open_dose_structures(cell, true),
            DoseAction::ComputeDvh(None) => open_dose_structures(cell, false),
            DoseAction::Choose(None) => put_dose_3d(cell, None),
            DoseAction::Choose(Some(uid)) => {
                let Some(shown) = assignments.with_untracked(|a| a[cell].clone()) else {
                    return;
                };
                // A 3D cell: the dose overlaid on its CT, as isosurfaces
                // (`vrt_dose_kept`), in place of its PET, which the cell says
                // (one functional overlay per 3D cell, spec « vrt-rt-seg-dose » §8).
                let in_3d = vrt_base(&shown).is_some();
                let base = vrt_base(&shown).unwrap_or(&shown).to_owned();
                // The dose read in its own study.
                let Some(study_uid) = studies.study_of(&uid) else {
                    return;
                };
                let client = client.clone();
                leptos::task::spawn_local(async move {
                    let Ok(stack) = crate::data::series_stack(&client, &study_uid, &uid).await
                    else {
                        return;
                    };
                    let infos = dose_infos(&stack);
                    let Some(i) = oxideviewer_core::rtdose::choose_instance(&infos) else {
                        return;
                    };
                    let display = DoseDisplay::fusion(&uid, &infos[i].sop_uid, &base);
                    if !in_3d {
                        dose[cell].try_set(Some(display));
                        return;
                    }
                    // Still that 3D cell.
                    if assignments
                        .try_with_untracked(|a| a[cell].as_deref() == Some(shown.as_str()))
                        != Some(true)
                    {
                        return;
                    }
                    put_dose_3d(cell, vrt_dose_kept(Some(&display), &base));
                });
            }
            DoseAction::Instance(sop) => dose[cell].update(|d| {
                if let Some(d) = d {
                    d.instance = sop;
                }
            }),
            analysis => run_dose_analysis(cell, analysis),
        }
    });
    // RT Dose series of the study and the plans they were computed for.
    let plan_doses = Signal::derive(move || {
        dose_stacks.with(|list| {
            list.iter()
                .map(|(s, stack)| PlanDose {
                    series_uid: s.series_uid.clone(),
                    label: if s.description.is_empty() {
                        tr("Dose").to_owned()
                    } else {
                        s.description.clone()
                    },
                    plans: dose_infos(stack)
                        .into_iter()
                        .filter_map(|i| i.referenced_plan)
                        .collect(),
                })
                .collect()
        })
    });
    // Target button of an isocentre (and a click on a beam's row): the active
    // cell (an image series of the plan's frame of reference, else the first
    // one of the study) on the slice holding it; an MPR plane moves the
    // crosshair; the 3D of a CT of the plan's frame stays, recentred on it
    // (spec « vrt-rtplan » §12).
    let on_show_iso = Callback::new({
        let (client, store_for) = (client.clone(), store_for.clone());
        let assign_keeping_overlays = assign_keeping_overlays.clone();
        move |point: Vec3| {
            let frame = plans.list().with_untracked(|l| {
                l.iter()
                    .find(|p| {
                        p.plan
                            .isocenters()
                            .iter()
                            .any(|i| (i.position - point).norm() < 1e-6)
                    })
                    .and_then(|p| p.plan.frame_of_reference_uid.clone())
            });
            let cell = active.get_untracked().min(MAX_CELLS - 1);
            let shows = assignments.with_untracked(|a| a[cell].clone());
            if let Some(uid) = shows.as_deref().filter(|uid| uid.starts_with("mpr:")) {
                crosshair.set(Some(Crosshair::on(&store_for(uid), point)));
                return;
            }
            let frame_of = |stack: &ImageStack| {
                stack
                    .instances
                    .first()
                    .and_then(|m| m.frame_of_reference_uid.clone())
            };
            let mut candidates: Vec<SeriesSummary> = series.with_untracked(|list| {
                list.iter()
                    .filter(|s| is_image_series(s) && !is_dose_series(s) && !is_pet_series(s))
                    .cloned()
                    .collect()
            });
            candidates.sort_by_key(|s| {
                (
                    s.modality.trim() != "CT",
                    s.series_number.unwrap_or(i32::MAX),
                )
            });
            let (client, store_for) = (client.clone(), store_for.clone());
            let assign_keeping_overlays = assign_keeping_overlays.clone();
            leptos::task::spawn_local(async move {
                // The 3D of a CT of the plan's frame: kept, the crosshair on
                // the isocentre and the camera recentred on it, zoom and
                // rotation kept (`target_in_3d`). A beam's-eye view keeps its
                // camera from the source (the isocentre lies on the beam's
                // axis; the user's framing stays): the crosshair only.
                if let Some(base) = shows.as_deref().and_then(vrt_base) {
                    let store = store_for(base);
                    if let Ok(stack) = wait_stack(&store).await
                        && frame.is_some()
                        && frame_of(&stack) == frame
                    {
                        if assignments.try_with_untracked(|a| a[cell] == shows) != Some(true) {
                            return;
                        }
                        let in_bev = vrt_states[cell]
                            .with_untracked(|s| s.as_ref().is_some_and(|s| s.bev.is_some()));
                        if in_bev {
                            crosshair.set(Some(Crosshair::on(&store, point)));
                        } else {
                            target_in_3d(cell, &store, point);
                        }
                        return;
                    }
                }
                let mut target = None;
                if let Some(uid) = shows.filter(|uid| is_image_uid(uid))
                    && let Ok(stack) = wait_stack(&store_for(&uid)).await
                    && (frame.is_none() || frame_of(&stack) == frame)
                {
                    target = Some((uid, stack));
                }
                if target.is_none() {
                    for s in &candidates {
                        if let Ok(stack) =
                            crate::data::series_stack(&client, &s.study_uid, &s.series_uid).await
                            && frame.is_some()
                            && frame_of(&stack) == frame
                        {
                            target = Some((s.series_uid.clone(), stack));
                            break;
                        }
                    }
                }
                let Some((uid, _)) = target else {
                    plan_status.try_set(Some(Err(tr(
                        "Aucune série d'images dans le repère du plan.",
                    )
                    .to_owned())));
                    return;
                };
                if assignments.try_with_untracked(|a| a[cell].as_deref() != Some(uid.as_str()))
                    == Some(true)
                {
                    assign_keeping_overlays(cell, uid.clone());
                }
                let Ok(stack) = wait_stack(&store_for(&uid)).await else {
                    return;
                };
                let normal = stack
                    .plane(0)
                    .map(|p| p.normal())
                    .unwrap_or(Vec3::new(0.0, 0.0, 1.0));
                match nearest_parallel_slice(&stack, normal, point) {
                    Some(slice) => {
                        states[cell].try_update(|s| s.show_slice(slice, stack.len()));
                    }
                    None => {
                        plan_status
                            .try_set(Some(Err(
                                tr("L'isocentre est hors de la série affichée.").to_owned()
                            )));
                    }
                }
            });
        }
    });
    // « Charger » of the structure set a plan references (« Plan » tab): found
    // by its SOP, then loaded as the dose's « Analyse » does
    // (`load_rtstruct` in the active cell: the 3D of its series stays, its
    // structures drawn there as surfaces; another cell goes to its series);
    // the « Plan » tab stays and says how it went.
    let on_plan_structures = Callback::new({
        let client = client.clone();
        let load_rtstruct = load_rtstruct.clone();
        move |set_sop: String| {
            let active_cell = active.get_untracked().min(MAX_CELLS - 1);
            // Looked for in the study of the plan that references it.
            let Some(study_uid) = plans.list().with_untracked(|l| {
                l.iter()
                    .find(|p| p.plan.referenced_structure_set.as_deref() == Some(set_sop.as_str()))
                    .and_then(|p| studies.study_of(&p.series_uid))
            }) else {
                return;
            };
            plan_status.set(Some(Ok(
                tr("Ouverture des structures référencées…").to_owned()
            )));
            let client = client.clone();
            let load_rtstruct = load_rtstruct.clone();
            leptos::task::spawn_local(async move {
                let fail = |text: String| {
                    plan_status.try_set(Some(Err(text)));
                };
                let location = match crate::sr_documents::with_retries(|| {
                    client.find_instance(&study_uid, &set_sop)
                })
                .await
                {
                    Ok(Some(location)) => location,
                    Ok(None) => {
                        return fail(tr("RTSTRUCT référencé absent de l'étude.").to_owned());
                    }
                    Err(e) => {
                        return fail(trf("RTSTRUCT indisponible : {e}", &[("e", e.to_string())]));
                    }
                };
                // An image cell: a report shown in the active one stays.
                let shows_document = assignments
                    .try_with_untracked(|a| a[active_cell].clone())
                    .flatten()
                    .is_some_and(|uid| is_document_uid(&uid));
                let cell = if shows_document {
                    cell_for(&location.series_uid)
                } else {
                    active_cell
                };
                let Some(set) =
                    load_rtstruct(cell, location.series_uid, Some(set_sop), false).await
                else {
                    return fail(tr("Le RTSTRUCT référencé n'a pas pu être ouvert.").to_owned());
                };
                let name = match set.header.title() {
                    "" => tr("Structure set").to_owned(),
                    title => title.to_owned(),
                };
                let drawn = set
                    .geometry
                    .rois
                    .iter()
                    .filter(|r| r.status == oxideviewer_core::rtstruct::RoiStatus::Shown)
                    .count();
                plan_status.try_set(Some(Ok(trf(
                    "Structures chargées : « {name} », {n} structure(s) affichable(s) sur {total}.",
                    &[
                        ("name", name),
                        ("n", drawn.to_string()),
                        ("total", set.geometry.rois.len().to_string()),
                    ],
                ))));
            });
        }
    });
    plan_structures.set_value(Some(on_plan_structures));
    // The name of a beam clicked in a 3D cell: that beam chosen in the
    // « Plan » tab, shown.
    let on_select_beam = Callback::new(move |(sop, number): (String, Option<i32>)| {
        plans.select(&sop, number);
        panel_tab.set(PanelTab::Plan);
        panel_collapsed.set(false);
    });
    // « Vue du faisceau » of beam `number` of plan `sop` (its button in the
    // « Plan » tab, `B` in a 3D cell, a double-click on its name in 3D): the
    // beam chosen; the 3D cell shown if it is that of a CT or an MR of the
    // plan's frame of reference, else the active cell turned into the 3D of
    // its series if that is a CT or an MR of the frame, else of the frame's
    // first CT, else its first MR (`vrt_base_series`: by series number); that
    // cell then looks from the beam and becomes active. Without such a series,
    // the « Plan » tab says so.
    let on_beam_view = Callback::new({
        let (client, store_for) = (client.clone(), store_for.clone());
        move |(sop, number): (String, Option<i32>)| {
            plans.select(&sop, number);
            let no_3d = move || {
                plan_status.try_set(Some(Err(tr(
                    "Vue du faisceau : aucune CT dans le repère du plan.",
                )
                .to_owned())));
            };
            let Some(frame) = plans
                .get(&sop)
                .and_then(|p| p.plan.frame_of_reference_uid.clone())
            else {
                no_3d();
                return;
            };
            let frame_of = |stack: &ImageStack| {
                stack
                    .instances
                    .first()
                    .and_then(|m| m.frame_of_reference_uid.clone())
            };
            let is_3d_base = move |uid: &str| is_3d_base_modality(&modality_of(uid));
            let enter = move |cell: usize| {
                vrt_states[cell].update(|s| {
                    if let Some(s) = s.as_mut() {
                        s.enter_bev(&sop, number);
                    }
                });
                active.set(cell);
                if plan_status.with_untracked(|s| matches!(s, Some(Err(_)))) {
                    plan_status.set(None);
                }
            };
            // The 3D cell shown, when it is that of a CT or an MR of the frame.
            let visible = layout.get_untracked().cells();
            let shown_3d = assignments.with_untracked(|a| {
                a.iter()
                    .take(visible)
                    .enumerate()
                    .find_map(|(cell, shows)| {
                        shows
                            .as_deref()
                            .and_then(vrt_base)
                            .map(|base| (cell, base.to_owned()))
                    })
            });
            if let Some((cell, base)) = &shown_3d
                && is_3d_base(base)
                && let Some(Ok(stack)) = store_for(base).stack()
                && frame_of(&stack).as_deref() == Some(frame.as_str())
            {
                enter(*cell);
                return;
            }
            // Else the active cell: its series (an MPR plane's acquired one)
            // when it is a CT or an MR of the frame, else the frame's first
            // CT, else its first MR.
            let cell = active.get_untracked().min(MAX_CELLS - 1);
            let own = assignments
                .with_untracked(|a| a[cell].clone())
                .map(|uid| cell_source(&uid).to_owned())
                .filter(|uid| is_image_uid(uid) && is_3d_base(uid));
            let bases: Vec<SeriesSummary> = series.with_untracked(|list| vrt_base_series(list));
            let before = assignments.with_untracked(|a| a[cell].clone());
            let (client, store_for) = (client.clone(), store_for.clone());
            leptos::task::spawn_local(async move {
                let mut target = None;
                if let Some(uid) = own
                    && let Ok(stack) = wait_stack(&store_for(&uid)).await
                    && frame_of(&stack).as_deref() == Some(frame.as_str())
                {
                    target = Some(uid);
                }
                if target.is_none() {
                    for s in &bases {
                        if let Ok(stack) =
                            crate::data::series_stack(&client, &s.study_uid, &s.series_uid).await
                            && frame_of(&stack).as_deref() == Some(frame.as_str())
                        {
                            target = Some(s.series_uid.clone());
                            break;
                        }
                    }
                }
                let Some(uid) = target else {
                    no_3d();
                    return;
                };
                // The cell was given something else meanwhile, or is gone.
                if assignments.try_with_untracked(|a| a[cell].clone()) != Some(before.clone()) {
                    return;
                }
                let store = store_for(&uid);
                let stack = match wait_stack(&store).await {
                    Ok(stack) => stack,
                    Err(e) => {
                        vrt_status.try_set(Some(trf("3D indisponible : {e}", &[("e", e)])));
                        return;
                    }
                };
                if assignments.try_with_untracked(|a| a[cell].clone()) != Some(before) {
                    return;
                }
                if let Err(refusal) = can_open_vrt(&stack, &modality_of(&uid)) {
                    plan_status.try_set(Some(Err(refusal.message())));
                    return;
                }
                if assignments
                    .with_untracked(|a| a[cell].as_deref() != Some(vrt_uid(&uid).as_str()))
                {
                    show_vrt(cell, &store, Carried::default());
                }
                enter(cell);
            });
        }
    });
    // Frames of reference of the series shown in 3D by the visible cells (once
    // their metadata is read): the « Plan » tab steps through the control
    // points of the chosen beam of a plan of one of them.
    let frames_in_3d = {
        let store_for = store_for.clone();
        Memo::new(move |_| {
            let visible = layout.get().cells();
            let bases: Vec<String> = assignments.with(|a| {
                a.iter()
                    .take(visible)
                    .filter_map(|shows| shows.as_deref().and_then(vrt_base).map(str::to_owned))
                    .collect()
            });
            let mut frames: Vec<String> = bases
                .iter()
                .filter_map(|base| {
                    store_for(base)
                        .stack()
                        .and_then(Result::ok)?
                        .instances
                        .first()?
                        .frame_of_reference_uid
                        .clone()
                })
                .collect();
            frames.sort();
            frames.dedup();
            frames
        })
    };
    // Frames of reference of the study's 3D base series (CT and MR) once
    // each one's metadata is read (`None` until then, or when one cannot
    // be): the « Plan » tab says a plan none of them shares has nothing in 3D
    // and offers no beam's-eye view of it (spec « vrt-rtplan »,
    // Anti-objectifs).
    let vrt_frames = {
        let read = RwSignal::new(Vec::<(String, Option<String>)>::new());
        let client = client.clone();
        let asked = StoredValue::new(Vec::<String>::new());
        Effect::new(move |_| {
            let bases: Vec<(String, String)> = series.with(|list| {
                vrt_base_series(list)
                    .into_iter()
                    .map(|s| (s.study_uid, s.series_uid))
                    .collect()
            });
            for (study_uid, uid) in bases {
                if asked.with_value(|a| a.contains(&uid)) {
                    continue;
                }
                asked.update_value(|a| a.push(uid.clone()));
                let client = client.clone();
                leptos::task::spawn_local(async move {
                    if let Ok(stack) = crate::data::series_stack(&client, &study_uid, &uid).await {
                        let frame = stack
                            .instances
                            .first()
                            .and_then(|m| m.frame_of_reference_uid.clone());
                        read.try_update(|list| list.push((uid, frame)));
                    }
                });
            }
        });
        Memo::new(move |_| series.with(|list| read.with(|read| crate::vrt::vrt_frames(list, read))))
    };
    let pet_action = Callback::new(move |(cell, action): (usize, PetAction)| {
        let shown = assignments.with_untracked(|a| a[cell].clone());
        // A 3D cell: the PET fused onto its CT, in place of its dose, which
        // the cell says (one functional overlay per 3D cell), or none; never
        // a PET alone (the 3D is that of a CT), so « TEP seule » and back do
        // nothing.
        if let Some(base) = shown.as_deref().and_then(vrt_base) {
            match action {
                PetAction::Choose(None) => put_pet_3d(cell, None),
                PetAction::Choose(Some(uid)) => {
                    put_pet_3d(cell, Some(PetDisplay::fusion(&uid, base)));
                }
                PetAction::Alone | PetAction::Fuse => {}
            }
            return;
        }
        match action {
            PetAction::Choose(None) => pet[cell].set(None),
            PetAction::Choose(Some(uid)) => {
                if let Some(base) = shown {
                    pet[cell].set(Some(PetDisplay::fusion(&uid, &base)));
                }
            }
            PetAction::Alone => {
                if let Some(d) = pet[cell].get_untracked() {
                    let base = d.base.as_deref().map(crate::fusion::mpr_source);
                    switch_pet_series(
                        cell,
                        d.pet_series.clone(),
                        PetDisplay::alone(&d.pet_series, base),
                    );
                }
            }
            PetAction::Fuse => {
                if let Some(d) = pet[cell].get_untracked()
                    && let Some(base) = d.base.as_deref().map(crate::fusion::mpr_source)
                {
                    let base = base.to_owned();
                    switch_pet_series(cell, base.clone(), PetDisplay::fusion(&d.pet_series, &base));
                }
            }
        }
    });

    pet_shortcut.set_value(Some(Callback::new(move |cell: usize| {
        match pet[cell].with_untracked(|d| d.as_ref().map(|d| (d.mode, d.base.is_some()))) {
            Some((PetMode::Fusion, _)) => pet_action.run((cell, PetAction::Alone)),
            Some((PetMode::Alone, true)) => pet_action.run((cell, PetAction::Fuse)),
            _ => {}
        }
    })));

    // PET series that can be fused over the series of `store` (none on a PET
    // or an MPR plane).
    let pet_available_for = move |store: SeriesStore| -> Signal<Vec<SeriesSummary>> {
        let mpr = store.mpr().is_some();
        Signal::derive(move || {
            if mpr {
                return Vec::new();
            }
            let Some(Ok(base)) = store.stack() else {
                return Vec::new();
            };
            if base
                .instances
                .first()
                .is_none_or(oxideviewer_core::pet::is_pet)
            {
                return Vec::new();
            }
            pet_stacks.with(|list| {
                let refs: Vec<(&str, &ImageStack)> = list
                    .iter()
                    .map(|(s, stack)| (s.series_uid.as_str(), &**stack))
                    .collect();
                let uids = pets_for(&base, &refs);
                list.iter()
                    .filter(|(s, _)| uids.contains(&s.series_uid.as_str()))
                    .map(|(s, _)| s.clone())
                    .collect()
            })
        })
    };
    // The volume of the PET fused in cell `i`.
    let pet_volume_of = move |i: usize| {
        Signal::derive(move || {
            let uid = pet[i].with(|d| {
                d.as_ref()
                    .filter(|d| d.mode == PetMode::Fusion)
                    .map(|d| d.pet_series.clone())
            })?;
            pet_volumes.state(&uid)
        })
    };
    // Dose series that can be overlaid on the series of `store` (none on a
    // PET, a dose or an MPR plane).
    let dose_available_for = move |store: SeriesStore| -> Signal<Vec<SeriesSummary>> {
        let mpr = store.mpr().is_some();
        Signal::derive(move || {
            if mpr {
                return Vec::new();
            }
            let Some(Ok(base)) = store.stack() else {
                return Vec::new();
            };
            let first = base.instances.first();
            if first.is_none_or(|m| {
                oxideviewer_core::pet::is_pet(m) || oxideviewer_core::rtdose::is_rtdose(m)
            }) {
                return Vec::new();
            }
            dose_stacks.with(|list| {
                let refs: Vec<(&str, &ImageStack)> = list
                    .iter()
                    .map(|(s, stack)| (s.series_uid.as_str(), &**stack))
                    .collect();
                let uids = doses_for(&base, &refs);
                list.iter()
                    .filter(|(s, _)| uids.contains(&s.series_uid.as_str()))
                    .map(|(s, _)| s.clone())
                    .collect()
            })
        })
    };

    let cell = {
        let client = client.clone();
        let (open_dose_series, open_plan) = (open_dose_series.clone(), open_plan.clone());
        let cell_stores = link_stores.clone();
        move |i: usize| {
            let store_for = store_for.clone();
            let client = client.clone();
            let stores = cell_stores.clone();
            // A report, document or waveform cell reads its series in the
            // series' own study (such a cell only shows a listed series).
            let study_of = move |series_uid: &str| studies.study_of(series_uid).unwrap_or_default();
            // What the cell shows. A report is rebuilt only when the cell is
            // given another series, so that it keeps its scroll while a link
            // loads a series elsewhere; an image cell, on any assignment (an
            // MPR plane rebuilt under the same UID gets its new store).
            let image_runs = StoredValue::new(0u64);
            let shown = Memo::new(move |_| match assignments.with(|a| a[i].clone()) {
                Some(uid) if vrt_base(&uid).is_some() => {
                    CellContent::Volume(cell_source(&uid).to_owned())
                }
                Some(uid) if video_base(&uid).is_some() => {
                    CellContent::Video(cell_source(&uid).to_owned())
                }
                Some(uid) if is_doc_uid(&uid) => CellContent::Document(uid),
                Some(uid) if is_waveform_uid(&uid) => CellContent::Waveform(uid),
                Some(uid) if is_document_uid(&uid) => CellContent::Report(uid),
                uid => {
                    image_runs.update_value(|n| *n += 1);
                    CellContent::Images(uid, image_runs.get_value())
                }
            });
            // The study the cell shows, once several are open (BF-06): its
            // badge and the colour of its border.
            let badge = Memo::new(move |_| {
                let uid = assignments.with(|a| a[i].clone())?;
                studies.badge_of_series(cell_source(&uid))
            });
            // The offsets of the cell's links (BF-06 decision 3), this cell's
            // slice minus the other's along its normal: the text, and the first
            // in mm for the tests.
            let link_text = Memo::new(move |_| -> Option<(String, f64)> {
                let uid = assignments.with(|a| a[i].clone())?;
                let mine: Vec<SyncLink> =
                    sync_links.with(|l| l.iter().filter(|l| l.involves(&uid)).cloned().collect());
                if mine.is_empty() {
                    return None;
                }
                let store = stores.borrow().get(&uid).cloned()?;
                let stack = store.stack()?.ok()?;
                let last = stack.len().checked_sub(1)?;
                let slice = states[i].with(|s| s.slice).unwrap_or(0).min(last);
                let normal = stack.plane(slice)?.normal();
                let lang = crate::i18n::lang();
                let offsets: Vec<f64> = mine
                    .iter()
                    .map(|l| crate::sync_links::offset_seen_from(l, &uid, normal))
                    .collect();
                let text = offsets
                    .iter()
                    .map(|mm| crate::sync_links::offset_text(*mm, lang))
                    .collect::<Vec<_>>()
                    .join(" · ");
                Some((text, offsets[0]))
            });
            // A PET or a dose fused onto a series of another open study (same
            // frame of reference only, BF-06 decision 4): said in the cell.
            let base_elsewhere = Memo::new(move |_| {
                if !studies.several() {
                    return false;
                }
                let pet_base = pet[i].with(|d| {
                    d.as_ref()
                        .filter(|d| d.mode == PetMode::Fusion)
                        .and_then(|d| Some((d.pet_series.clone(), d.base.clone()?)))
                });
                let dose_base = dose[i].with(|d| {
                    d.as_ref()
                        .filter(|d| d.mode == DoseMode::Fusion)
                        .and_then(|d| Some((d.dose_series.clone(), d.base.clone()?)))
                });
                [pet_base, dose_base]
                    .into_iter()
                    .flatten()
                    .any(|(overlay, base)| {
                        let (a, b) = (
                            studies.study_of(&overlay),
                            studies.study_of(cell_source(&base)),
                        );
                        a.is_some() && b.is_some() && a != b
                    })
            });
            let content = move || {
                match shown.get() {
            CellContent::Report(series_uid) => {
                let report = sr_documents.open(&client, &study_of(&series_uid), &series_uid);
                view! {
                    <SrViewport
                        series=report
                        series_uid=series_uid
                        index=i
                        state=sr_states[i]
                        link_state=link_state_of
                        on_link=on_link
                        on_load_measures=on_load_sr
                    />
                }
                .into_any()
            }
            CellContent::Document(series_uid) => {
                let opened = doc_documents.open(&client, &study_of(&series_uid), &series_uid);
                let description = series.with_untracked(|list| {
                    list.iter()
                        .find(|s| s.series_uid == series_uid)
                        .map(|s| s.description.clone())
                        .unwrap_or_default()
                });
                view! {
                    <DocViewport
                        series=opened
                        series_description=description
                        index=i
                        state=doc_states[i]
                        allow_download=allow_download
                    />
                }
                .into_any()
            }
            CellContent::Waveform(series_uid) => {
                let description = series.with_untracked(|list| {
                    list.iter()
                        .find(|s| s.series_uid == series_uid)
                        .map(|s| s.description.clone())
                        .unwrap_or_default()
                });
                view! {
                    <WaveformCell
                        cells=waveform_documents
                        client=client.clone()
                        study_uid=study_of(&series_uid)
                        series_uid=series_uid
                        series_description=description
                        index=i
                        allow_download=allow_download
                        debug=debug
                    />
                }
                .into_any()
            }
            CellContent::Video(base) => {
                let store = store_for(&base);
                view! {
                    <VideoCell
                        store=store
                        index=i
                        apart=true
                        series_description=description_of(&base)
                        allow_download=allow_download
                        debug=debug
                        keys=video_keys
                    />
                }
                .into_any()
            }
            CellContent::Volume(base) => {
                let store = store_for(&base);
                let volume = {
                    let base = base.clone();
                    Signal::derive(move || vrt_volumes.state(&base))
                };
                // The masks of the CT's surfaces, and the structure sets drawn on it.
                let surfaces = {
                    let base = base.clone();
                    Signal::derive(move || surface_store.state(&base))
                };
                let drawn_sets = Signal::derive(move || structure_sets.for_series(&base));
                // The beams of the shown plans of the CT's frame of reference,
                // and what the cell's beam's-eye view looks from: again when a
                // plan, an eye, the chosen beam or its point changes, never on
                // a rotation (the cell's beam's-eye view is read apart).
                let plan_scene = {
                    let store = store.clone();
                    let bev = Memo::new(move |_| {
                        vrt_states[i].with(|s| s.as_ref().and_then(|s| s.bev.clone()))
                    });
                    // The CT's frame of reference, once its metadata is read.
                    let frame = Memo::new(move |_| {
                        store.stack().and_then(Result::ok).map(|s| {
                            s.instances
                                .first()
                                .and_then(|m| m.frame_of_reference_uid.clone())
                        })
                    });
                    // Its base (CT or MR), which its refusals name.
                    let base = Memo::new(move |_| {
                        vrt_states[i].with(|s| s.as_ref().map_or(Modality3d::Ct, |s| s.modality))
                    });
                    // What the beam's-eye view looks from, or why it cannot
                    // (judged once the frame is known).
                    let bev_target = Memo::new(move |_| {
                        let view = bev.get()?;
                        let frame = frame.get()?;
                        Some(plans.bev_target(frame.as_deref(), base.get(), &view))
                    });
                    // Out of it when its target goes (plan removed or hidden,
                    // beam hidden, frame no longer computable), saying why.
                    Effect::new(move |_| {
                        if let Some(Err(why)) = bev_target.get() {
                            vrt_states[i].update(|s| {
                                if let Some(s) = s.as_mut() {
                                    s.leave_bev();
                                }
                            });
                            vrt_status.set(Some(why));
                        }
                    });
                    // It follows the beam chosen in the « Plan » tab, when
                    // that one can be looked from (`bev_after_selection`).
                    Effect::new(move |_| {
                        let selected = plans.selected().get();
                        untrack(|| {
                            let (Some(view), Some(frame)) = (bev.get(), frame.get()) else {
                                return;
                            };
                            let next = bev_after_selection(Some(&view), selected.as_ref(), |v| {
                                plans.bev_target(frame.as_deref(), base.get_untracked(), v).is_ok()
                            });
                            if let Some(next) = next {
                                vrt_states[i].update(|s| {
                                    if let Some(s) = s.as_mut() {
                                        s.enter_bev(&next.plan, next.beam);
                                    }
                                });
                            }
                        });
                    });
                    Memo::new(move |_| {
                        let frame = frame.get().flatten();
                        let frame = frame.as_deref();
                        PlanScene3d {
                            beams: plans.scene_3d(frame),
                            isocenters: plans
                                .marks(frame)
                                .into_iter()
                                .map(|m| (m.position, m.label))
                                .collect(),
                            bev: bev_target.get().and_then(Result::ok),
                        }
                    })
                };
                view! {
                    <VolumeViewport
                        index=i
                        store=store
                        volume=volume
                        state=vrt_states[i]
                        crosshair=crosshair.into()
                        on_pick=Callback::new(move |(point, key)| on_vrt_pick.run((i, point, key)))
                        limits_read=vrt_limits_read
                        turns=vrt_turns.into()
                        pet=pet[i]
                        pet_volume=pet_volume_of(i)
                        dose=dose[i]
                        dose_overlay=dose_overlays[i]
                        surfaces=surfaces
                        structure_sets=drawn_sets
                        overlay_note=overlay_notes[i].into()
                        plan=plan_scene.into()
                        on_select_beam=on_select_beam
                        on_beam_view=on_beam_view
                        mpr_planes=plane_outlines.into()
                        debug=debug
                    />
                }
                .into_any()
            }
            CellContent::Images(Some(series_uid), _) => {
                let store = store_for(&series_uid);
                // A slide gets its own viewport once its metadata says so
                // (published before the stack, see `SeriesStore::load`).
                let slide = {
                    let store = store.clone();
                    Memo::new(move |_| store.is_slide() == Some(true))
                };
                // So does a video series (BF-13, published before the stack too).
                let video = {
                    let store = store.clone();
                    Memo::new(move |_| store.is_video() == Some(true))
                };
                // The videos of a mixed series, open in the cell apart from its stills.
                let videos_apart = {
                    let store = store.clone();
                    Memo::new(move |_| {
                        store
                            .stack()
                            .and_then(Result::ok)
                            .is_some_and(|s| !s.videos.is_empty() && !s.is_empty())
                    })
                };
                let apart_uid = series_uid.clone();
                let video_description = description_of(&series_uid);
                // The state applied to the cell; never on an MPR plane.
                let mpr = store.mpr().is_some();
                // No list on an MPR plane: an empty one shows no badge.
                let pr_available = {
                    let series_uid = series_uid.clone();
                    Signal::derive(move || {
                        if mpr {
                            Vec::new()
                        } else {
                            presentation_states.for_series(&series_uid)
                        }
                    })
                };
                // RT structure sets of the series (of its source for an MPR plane).
                // Isocentres of the shown plans in the series' frame of reference.
                let plan_marks = {
                    let source = store.source_store();
                    Signal::derive(move || {
                        let frame = source
                            .stack()
                            .and_then(Result::ok)
                            .and_then(|s| s.instances.first().and_then(|m| m.frame_of_reference_uid.clone()));
                        plans.marks(frame.as_deref())
                    })
                };
                // Those made on the PET fused in the cell are drawn over its series too.
                let structures = {
                    let source = store.source_store().series_uid().to_owned();
                    Signal::derive(move || {
                        let fused = pet[i].with(|d| {
                            d.as_ref()
                                .filter(|d| d.mode == PetMode::Fusion)
                                .map(|d| d.pet_series.clone())
                        });
                        structure_sets.for_cell(&source, fused.as_deref())
                    })
                };
                let presentation = Signal::derive(move || {
                    if mpr {
                        return None;
                    }
                    let sop = presentations[i].get()?;
                    presentation_states.decoded(&sop)
                });
                let apart_button = move || {
                    let uid = apart_uid.clone();
                    (videos_apart.get() && !video.get()).then(|| {
                        view! {
                            <button
                                class="video-apart"
                                data-testid="video-apart"
                                title=move || tr("Lire la vidéo de cette série, mise à part de ses images")
                                on:click=move |_| assign(i, video_uid(&uid))
                            >
                                {move || tr("Vidéo")}
                            </button>
                        }
                    })
                };
                let viewport = (move || {
                    let store = store.clone();
                    if video.get() {
                        view! {
                            <VideoCell
                                store=store
                                index=i
                                apart=false
                                series_description=video_description.clone()
                                allow_download=allow_download
                                debug=debug
                                keys=video_keys
                            />
                        }
                        .into_any()
                    } else if slide.get() {
                        view! {
                            <SlideViewport
                                store=store
                                index=i
                                tool=tool.into()
                                state=states[i]
                                debug=debug
                                editing=Signal::derive(move || writable && slide_workflow.get().is_some())
                                seg_tools=seg_tools
                                annotations=annotations
                                label_of=measure_text
                            />
                        }
                        .into_any()
                    } else {
                        view! {
                            <Viewport
                                store=store
                                index=i
                                tool=tool.into()
                                state=states[i]
                                playing=Signal::derive(move || playing.get() && active.get() == i)
                                fps=fps.into()
                                reverse=cine_reverse.into()
                                debug=debug
                                seg_tools=seg_tools
                                annotations=annotations
                                crosshair=crosshair
                                reference=reference.into()
                                highlight=highlight.into()
                                presentation=presentation
                                hidden_layers=hidden_layers[i]
                                pr_available=pr_available
                                pr_applied=Signal::derive(move || presentations[i].get())
                                pr_error=Callback::new(move |sop: String| presentation_states.error_tracked(&sop))
                                on_choose_pr=Callback::new(move |sop: Option<String>| choose_presentation.run((i, sop)))
                                pet=pet[i]
                                pet_volume=pet_volume_of(i)
                                pet_store=pet_store_of.run(i)
                                dose=dose[i]
                                dose_overlay=dose_overlays[i]
                                structures=structures
                                rt_settings=structure_sets.settings().into()
                                plan_marks=plan_marks
                                trace=traces[i]
                                key_images=key_images
                                on_slice_alone=Callback::new(move |()| on_slice_alone.run(i))
                            />
                        }
                        .into_any()
                    }
                })
                .into_any();
                view! { {viewport}{apart_button} }.into_any()
            }
            CellContent::Images(None, _) => view! {
                <div class="viewport empty" data-testid=format!("viewport-{i}")>{move || tr("Glisser une série ici")}</div>
            }
            .into_any(),
        }
            };
            view! {
                <div
                    class="viewport-cell"
                    class:active=move || active.get() == i
                    class:studied=move || badge.with(Option::is_some)
                    data-testid=format!("viewport-cell-{i}")
                    data-study-uid=move || badge.with(|b| b.as_ref().map(|b| b.uid.clone()))
                    data-study-colour=move || badge.with(|b| b.as_ref().map(|b| b.colour.to_string()))
                    on:pointerdown=move |_| active.set(i)
                    on:dragover=|ev: DragEvent| ev.prevent_default()
                    on:drop={
                        let open_presentation = open_presentation.clone();
                        let open_pet_series = open_pet_series.clone();
                        let open_dose_series = open_dose_series.clone();
                        let open_rtstruct = open_rtstruct.clone();
                        let open_plan = open_plan.clone();
                        move |ev: DragEvent| {
                            ev.prevent_default();
                            if let Some(uid) = ev.data_transfer().and_then(|dt| dt.get_data("text/plain").ok()) {
                                if is_dose_uid(&uid) {
                                    open_dose_series(i, uid);
                                } else if is_modality_uid(&uid, "SEG") {
                                    // Loaded in the active cell: this one.
                                    active.set(i);
                                    on_open_seg.run(uid);
                                } else if is_modality_uid(&uid, "ANN") {
                                    active.set(i);
                                    on_load_ann.run(uid);
                                } else if is_modality_uid(&uid, "KO") {
                                    // Read into the list; the cell stays as it is.
                                    active.set(i);
                                    on_load_ko.run(uid);
                                } else if is_rt_uid(&uid) {
                                    open_rtstruct(i, uid, None, true);
                                } else if is_plan_uid(&uid) {
                                    active.set(i);
                                    open_plan(uid);
                                } else if is_pet_uid(&uid) {
                                    open_pet_series(i, uid);
                                } else if is_pr_uid(&uid) {
                                    open_presentation(i, uid);
                                } else {
                                    let report = is_report_uid(&uid).then(|| uid.clone());
                                    assign(i, uid);
                                    if let Some(report) = report
                                        && let Some(Some(follow)) = follow_report.try_get_value()
                                    {
                                        follow.run(report);
                                    }
                                }
                            }
                        }
                    }
                >
                    {content}
                    {move || {
                        badge.get().map(|b| {
                            view! {
                                <span
                                    class="cell-study"
                                    data-testid="cell-study"
                                    data-role=b.role
                                    data-study-uid=b.uid
                                >
                                    {b.text}
                                </span>
                            }
                        })
                    }}
                    {move || {
                        pr_status.get().filter(|(cell, _)| *cell == i).map(|(_, text)| {
                            view! { <p class="cell-status" data-testid="pr-status">{text}</p> }
                        })
                    }}
                    {move || {
                        pet_status.get().filter(|(cell, _)| *cell == i).map(|(_, text)| {
                            view! { <p class="cell-status" data-testid="pet-status">{text}</p> }
                        })
                    }}
                    {move || {
                        dose_status.get().filter(|(cell, _)| *cell == i).map(|(_, text)| {
                            view! { <p class="cell-status" data-testid="dose-status">{text}</p> }
                        })
                    }}
                    {move || {
                        rt_status.get().filter(|(cell, _)| *cell == i).map(|(_, text)| {
                            view! { <p class="cell-status" data-testid="rt-status">{text}</p> }
                        })
                    }}
                    {move || {
                        compare_status.get().filter(|(cell, _)| *cell == i).map(|(_, text)| {
                            view! { <p class="cell-status cell-info" data-testid="compare-no-match">{text}</p> }
                        })
                    }}
                    {move || {
                        let link = link_text.get();
                        let elsewhere = base_elsewhere.get();
                        (link.is_some() || elsewhere).then(|| {
                            view! {
                                <div class="cell-notes">
                                    {link.map(|(text, mm)| view! {
                                        <span class="cell-note" data-testid="sync-offset" data-offset-mm=format!("{mm:.1}")>{text}</span>
                                    })}
                                    {elsewhere.then(|| view! {
                                        <span class="cell-note" data-testid="base-other-study">{move || tr("base : autre examen")}</span>
                                    })}
                                </div>
                            }
                        })
                    }}
                </div>
            }
        }
    };

    // The moving logo of the bottom-right corner: series frames and segmentations coming in.
    crate::activity::watch(crate::activity::Activity::Loading, move || {
        seg_loads.any()
            || opened.with(|stores| {
                stores
                    .iter()
                    .any(|store| !store.is_disposed() && store.progress().is_some())
            })
    });

    view! {
        <SeriesPanel
            series=series.into()
            on_open=on_open
            on_open_seg=on_open_seg
            on_load_ann=on_load_ann
            on_load_ko=on_load_ko
            on_tags=Callback::new(move |uid| show_tags.set(Some(uid)))
            opened=opened.into()
            seg_loads=seg_loads
            presentations=presentation_states
            shown=shown_series
        >
            {priors_on
                .then(|| {
                    view! {
                        <PriorsPanel
                            search=priors_search
                            on_search=on_priors_search
                            on_open=on_open_prior
                            on_close=on_close_prior
                            opening=prior_opening.into()
                            unfolded=several_at_start
                        />
                    }
                })}
        </SeriesPanel>
        <div
            class="viewer-main"
            data-testid="viewer-main"
            data-draft=draft_phase
            data-draft-saved-at=move || draft.saved_at.get().map(|t| t.to_string()).unwrap_or_default()
            data-draft-cleared-at=move || draft.cleared_at.get().map(|t| t.to_string()).unwrap_or_default()
        >
            <StudyNotices notices=study_notices />
            {draft_view}
            <StatusMessage status=draft.status testid="draft-status" />
            <Toolbar
                tool=tool
                target=target
                active=active.into()
                playing=playing
                fps=fps
                reverse=cine_reverse
                layout=layout
                on_mpr=on_mpr
                on_vrt=on_vrt
                on_2d=on_2d
                active_is_vrt=active_is_vrt.into()
                reference_lines=reference_lines
                sync_slices=sync_slices
                sync_voi=sync_voi
                slab_unavailable=slab_unavailable
                slab_peers=slab_peers
                window_presets_unavailable=window_presets_unavailable
                on_reset=on_reset
                sharp_pixels=sharp_pixels
                on_sharp_pixels=on_sharp_pixels
                key_image_on=key_image_on
                key_image_refusal=key_image_refusal
                on_key_image=on_key_image
                compare_offered=compare_offered
                compare_choice=compare_choice
                compare_refusal=compare_refusal
                on_compare=on_compare
                sync_here_refusal=sync_here_refusal
                on_sync_here=on_sync_here
                unlink_available=unlink_available
                on_unlink=on_unlink
                sync_note=sync_note
            />
            {move || mpr_status.get().map(|text| view! { <p class="mpr-status" data-testid="mpr-status">{text}</p> })}
            {move || key_status.get().map(|text| view! { <p class="mpr-status" data-testid="key-image-status">{text}</p> })}
            {move || vrt_status.get().map(|text| view! { <p class="mpr-status" data-testid="vrt-status">{text}</p> })}
            {tags_view}
            <DvhDialog report=dvh_report />
            <div
                class="viewport-grid"
                data-testid="viewport-grid"
                style=move || {
                    let l = layout.get();
                    format!(
                        "grid-template-columns: repeat({}, minmax(0, 1fr)); grid-template-rows: repeat({}, minmax(0, 1fr))",
                        l.cols,
                        l.rows,
                    )
                }
            >
                {move || {
                    let cells = layout.get().cells();
                    if active.get_untracked() >= cells {
                        active.set(0);
                    }
                    (0..cells).map(cell.clone()).collect_view()
                }}
            </div>
        </div>
        <PanelResizer
            width=panel_width
            side=PanelSide::Right
            limits=PANEL_WIDTH
            storage_key=PANEL_WIDTH_KEY
            collapsed=panel_collapsed.into()
            testid="right-panel-resizer"
        />
        <aside
            class="right-panel"
            class:collapsed=move || panel_collapsed.get()
            style=width_style(panel_width, panel_collapsed.into())
            data-testid="right-panel"
        >
            <div class="panel-head">
                <button
                    class="panel-toggle"
                    data-testid="panel-toggle"
                    aria-expanded=move || (!panel_collapsed.get()).to_string()
                    title=toggle_label
                    aria-label=toggle_label
                    on:click=move |_| panel_collapsed.update(|c| *c = !*c)
                >
                    {panel_toggle_icon()}
                </button>
                // No tab yet (nothing to show, the panel says what will appear): no menu.
                <div class="tab-picker" hidden=move || shown_tab().is_none()>
                <button
                    class="tab-current"
                    data-testid="tab-picker"
                    aria-haspopup="true"
                    aria-expanded=move || tabs_open.get().to_string()
                    title=move || tr("Choisir l'onglet (molette : suivant, précédent)")
                    on:click=move |_| tabs_open.update(|o| *o = !*o)
                    on:wheel=on_tabs_wheel
                >
                    <span class="tab-current-label" data-testid="tab-picker-label">
                        {move || shown_tab().map(tab_label).unwrap_or_default()}
                    </span>
                    {move || (shown_tab() == Some(PanelTab::Measurements) && !key_images.is_empty()).then(|| view! {
                        <span class="tab-key-count">{format!(" ★ {}", key_images.len())}</span>
                    })}
                    {chevron_icon()}
                </button>
                <div class="tabs" role="tablist" hidden=move || !tabs_open.get()>
                    {writable.then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-workflow"
                            class:active=move || is_shown(PanelTab::Workflow)
                            aria-selected=move || is_shown(PanelTab::Workflow).to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::Workflow);
                                tabs_open.set(false);
                            }
                        >
                            {move || tr("Workflow")}
                        </button>
                    })}
                    {move || segmentation_tab().then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-segmentation"
                            class:active=move || is_shown(PanelTab::Segmentation)
                            aria-selected=move || is_shown(PanelTab::Segmentation).to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::Segmentation);
                                tabs_open.set(false);
                            }
                        >
                            {move || tr("Segmentation")}
                        </button>
                    })}
                    {move || rtstruct_tab.get().then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-rtstruct"
                            class:active=move || is_shown(PanelTab::RtStruct)
                            aria-selected=move || is_shown(PanelTab::RtStruct).to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::RtStruct);
                                tabs_open.set(false);
                            }
                        >
                            {move || tr("RT Struct")}
                        </button>
                    })}
                    {move || plan_tab.get().then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-plan"
                            class:active=move || is_shown(PanelTab::Plan)
                            aria-selected=move || is_shown(PanelTab::Plan).to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::Plan);
                                tabs_open.set(false);
                            }
                        >
                            {move || tr("Plan")}
                        </button>
                    })}
                    {move || dose_tab.get().then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-dose"
                            class:active=move || is_shown(PanelTab::Dose)
                            aria-selected=move || is_shown(PanelTab::Dose).to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::Dose);
                                tabs_open.set(false);
                            }
                        >
                            {move || tr("Dose")}
                        </button>
                    })}
                    {move || pet_tab.get().then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-pet"
                            class:active=move || is_shown(PanelTab::Pet)
                            aria-selected=move || is_shown(PanelTab::Pet).to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::Pet);
                                tabs_open.set(false);
                            }
                        >
                            {move || tr("TEP")}
                        </button>
                    })}
                    {move || vrt_cell.get().is_some().then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-vrt"
                            class:active=move || is_shown(PanelTab::Vrt)
                            aria-selected=move || is_shown(PanelTab::Vrt).to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::Vrt);
                                tabs_open.set(false);
                            }
                        >
                            {move || tr("3D")}
                        </button>
                    })}
                    {move || measurements_tab().then(|| view! {
                        <button
                            role="tab"
                            data-testid="panel-tab-measurements"
                            class:active=measurements_shown
                            aria-selected=move || measurements_shown().to_string()
                            on:click=move |_| {
                                panel_tab.set(PanelTab::Measurements);
                                tabs_open.set(false);
                            }
                        >
                            {move || trf("Mesures ({n})", &[("n", annotations.list.with(Vec::len).to_string())])}
                            {move || (!key_images.is_empty()).then(|| view! {
                                <span class="tab-key-count" data-testid="panel-tab-key-count" title=move || tr("Images clés")>
                                    {format!(" ★ {}", key_images.len())}
                                </span>
                            })}
                        </button>
                    })}
                </div>
                </div>
            </div>
            <SegLoadingBars loads=seg_loads series=series.into() />
            {move || {
                if !derive_source_present.get() {
                    return None;
                }
                let (store, seg, source, target) = derive_dialog.get()?;
                // Fixed while the dialog is open.
                let modality = series.with_untracked(|list| {
                    list.iter()
                        .find(|s| s.series_uid == store.series_uid())
                        .map(|s| s.modality.trim().to_owned())
                        .unwrap_or_default()
                });
                Some(view! {
                    <SegDeriveDialog
                        store=store
                        source=seg
                        source_description=source
                        series_description=target
                        workflows=workflows.get_untracked()
                        followed=workflow.get_untracked()
                        modality=modality
                        on_close=Callback::new(move |()| derive_dialog.set(None))
                        on_done=on_derived
                    />
                })
            }}
            {move || if measurements_shown() {
                view! {
                    <MeasurementsPanel
                        annotations=annotations
                        measured=measured
                        on_jump=on_jump
                        on_save_sr=on_save_sr
                        status=sr_status
                        busy=sr_busy
                        study_of=measurement_study
                    >
                        <KeyImagesSection
                            key_images=key_images
                            on_jump=on_key_jump
                            on_save=on_save_ko
                            on_download=on_download_ko
                            pr_missing=key_pr_missing
                            status=ko_status
                            busy=ko_busy
                            saving=ko_saving
                            study_of=key_image_study
                        />
                    </MeasurementsPanel>
                }
                .into_any()
            } else if is_shown(PanelTab::RtStruct) {
                view! {
                    <RtStructPanel
                        sets=structure_sets
                        active_series=rt_active_series
                        series=series.into()
                        on_show=on_show_roi
                        on_instance=on_rt_instance
                        status=rt_panel_status
                        not_in_3d=not_in_3d.into()
                    />
                }
                .into_any()
            } else if is_shown(PanelTab::Plan) {
                view! {
                    <PlanPanel
                        plan_series=Signal::derive(move || {
                            series.with(|list| list.iter().filter(|s| is_rtplan_series(s)).cloned().collect())
                        })
                        plans=plans
                        status=plan_status.into()
                        on_open=Callback::new({
                            let open_plan = open_plan.clone();
                            move |uid: String| open_plan(uid)
                        })
                        on_show_iso=on_show_iso
                        on_beam_view=on_beam_view
                        frames_in_3d=frames_in_3d.into()
                        vrt_frames=vrt_frames.into()
                        doses=plan_doses
                        on_open_dose=Callback::new({
                            let open_dose_series = open_dose_series.clone();
                            move |uid: String| open_dose_series(active.get_untracked().min(MAX_CELLS - 1), uid)
                        })
                        structure_sets=Signal::derive(move || {
                            structure_sets.sets().with(|sets| {
                                sets.iter()
                                    .map(|s| {
                                        let name = match s.header.title() {
                                            "" => tr("Structure set").to_owned(),
                                            t => t.to_owned(),
                                        };
                                        (s.sop_uid.clone(), name)
                                    })
                                    .collect()
                            })
                        })
                        on_load_structures=on_plan_structures
                    />
                }
                .into_any()
            } else if is_shown(PanelTab::Dose) {
                // The dose of the panel's cell (rebuilt with the cell and its
                // series).
                let cell = panel_cell.get();
                match panel_store.get().filter(|_| !panel_is_slide()) {
                    Some(store) => {
                        let stack = {
                            let store = store.clone();
                            Signal::derive(move || store.stack().and_then(Result::ok))
                        };
                        let controls = DoseControls::new(stack, dose[cell], dose_overlays[cell], states[cell]);
                        view! {
                            <DosePanel
                                available=dose_available_for(store)
                                display=dose[cell]
                                controls=controls
                                on_action=Callback::new(move |action: DoseAction| dose_action.run((cell, action)))
                                vrt=panel_is_vrt.get()
                                file_dvh=Signal::derive({
                                    let dose_file_dvh = dose_file_dvh.clone();
                                    move || dose_file_dvh(cell)
                                })
                                structure_sets=Signal::derive({
                                    let dose_structure_sets = dose_structure_sets.clone();
                                    move || dose_structure_sets(cell)
                                })
                                analysis_status=Signal::derive(move || {
                                    dose_analysis_status
                                        .get()
                                        .filter(|(c, _)| *c == cell)
                                        .map(|(_, text)| text)
                                })
                            />
                        }
                        .into_any()
                    }
                    None => view! { <DosePanelEmpty /> }.into_any(),
                }
            } else if is_shown(PanelTab::Vrt) {
                // The 3D cell shown: its state and its volume.
                match vrt_cell.get() {
                    Some(cell) => {
                        let base = assignments
                            .with(|a| a[cell].as_deref().and_then(vrt_base).map(str::to_owned))
                            .unwrap_or_default();
                        let volume = {
                            let base = base.clone();
                            Signal::derive(move || {
                                vrt_volumes.state(&base).and_then(|s| s.ready().cloned())
                            })
                        };
                        let pet_fused = Signal::derive(move || {
                            pet[cell].with(|d| d.as_ref().is_some_and(|d| d.mode == PetMode::Fusion))
                        });
                        let dose_fused = Signal::derive(move || {
                            dose[cell].with(|d| d.as_ref().is_some_and(|d| d.mode == DoseMode::Fusion))
                        });
                        let surfaces = Signal::derive(move || surface_store.state(&base));
                        view! {
                            <VrtPanel
                                state=vrt_states[cell]
                                volume=volume
                                pet_fused=pet_fused
                                dose_fused=dose_fused
                                surfaces=surfaces
                                on_surface_eye=on_surface_eye
                            />
                        }
                        .into_any()
                    }
                    None => ().into_any(),
                }
            } else if is_shown(PanelTab::Pet) {
                // The PET of the panel's cell (rebuilt with the cell and its
                // series).
                let cell = panel_cell.get();
                match panel_store.get().filter(|_| !panel_is_slide()) {
                    Some(store) => {
                        let stack = {
                            let store = store.clone();
                            Signal::derive(move || store.stack().and_then(Result::ok))
                        };
                        let controls = PetControls::new(stack, pet[cell], pet_volume_of(cell), states[cell]);
                        // The state of a 3D cell: its tab never offers « TEP seule ».
                        let vrt = panel_is_vrt.get().then_some(vrt_states[cell]);
                        view! {
                            <PetPanel
                                available=pet_available_for(store)
                                display=pet[cell]
                                controls=controls
                                on_action=Callback::new(move |action: PetAction| pet_action.run((cell, action)))
                                vrt=vrt
                                dose_in_3d=Signal::derive(move || dose[cell].with(Option::is_some))
                            />
                        }
                        .into_any()
                    }
                    None => view! { <PetPanelEmpty /> }.into_any(),
                }
            } else if is_shown(PanelTab::Workflow) {
                // The followed workflow: its name, then its tools.
                if panel_is_slide() {
                    let zones = panel_store.get().and_then(|s| s.zones());
                    match slide_workflow.get() {
                        None => view! {
                            <WorkflowChooser workflows=workflows on_start=on_start_slide_workflow slide=true />
                        }
                        .into_any(),
                        Some(followed) => view! {
                            <FollowedWorkflow workflow=followed.clone() slide=true on_leave=on_leave_slide_workflow />
                            {zones.map(|zones| view! {
                                <ZonePanel
                                    zones=zones
                                    tool=tool
                                    settings=seg_tools
                                    workflow=followed
                                    on_complete=on_complete_zones
                                    on_download=on_download_zones
                                    status=seg_status
                                    busy=seg_busy
                                />
                            })}
                        }
                        .into_any(),
                    }
                } else if let Some(followed) = applying_workflow() {
                    view! {
                        <FollowedWorkflow workflow=followed.clone() on_leave=on_leave_workflow />
                        <SegmentationPanel
                            store=panel_store
                            tool=tool
                            settings=seg_tools
                            on_export=on_export
                            on_complete=on_complete
                            on_download=on_download
                            status=seg_status
                            busy=seg_busy
                            workflow=followed
                            on_show=on_show_seg
                            on_show_slice=show_seg
                        />
                    }
                    .into_any()
                } else {
                    // The followed workflow is not for the panel's series'
                    // modality: another one can be chosen for it.
                    view! {
                        <WorkflowChooser
                            workflows=workflows
                            on_start=on_start_workflow
                            slide=false
                            modality=panel_modality
                            notice=workflow_notice
                        />
                    }
                    .into_any()
                }
            } else if is_shown(PanelTab::Segmentation) {
                // The Segmentation tab: the segmentations of the panel's
                // series, read only, whatever the workflow, then those of
                // the PET fused there.
                let pet_segs = panel_pet_store.get().is_some();
                // The cell's own series has segmentations too: both legends, the status
                // under the first; else the PET's alone, with the status.
                let own_segs = pet_segs
                    && panel_store.with(|s| s.as_ref().is_some_and(|s| !shown_segmentations(s).is_empty()));
                view! {
                    {(!pet_segs || own_segs).then(|| view! {
                        <SegmentationLegend
                            store=panel_store
                            status=seg_status
                            on_show=on_show_seg
                            empty_hint=!pet_segs
                            not_in_3d=not_in_3d.into()
                            on_derive=writable.then_some(on_derive_seg)
                            derive_blocked=derive_blocked
                        />
                    })}
                    {pet_segs.then(|| view! {
                        <SegmentationLegend
                            store=panel_pet_store
                            status=if own_segs { RwSignal::new(None) } else { seg_status }
                            on_show=on_show_seg
                            not_in_3d=not_in_3d.into()
                            on_derive=writable.then_some(on_derive_seg)
                            derive_blocked=derive_blocked
                        />
                    })}
                    <PetActivityPanel store=activity_store settings=dosimetry_settings />
                }
                .into_any()
            } else {
                // No tab: what will appear here.
                view! {
                    <section class="segmentation-panel panel-empty" data-testid="panel-empty">
                        <p class="hint">
                            {move || tr("Les segmentations, structures RT, TEP et mesures de l'étude apparaîtront ici.")}
                        </p>
                    </section>
                }
                .into_any()
            }}
        </aside>
        <ActivityIndicator />
    }
}

/// What the 3D cells of `store`'s series (a CT) ask of its surface masks, once its stack is
/// loaded: the segments of its segmentation layers holding something (the edited one:
/// `active_segmentation`, not read only) and the closed structures of the sets of `sets` drawn
/// on it, as their tabs show them. Tracked: layers, eyes, colours, names, fraction windows, the
/// end of each stroke (`settled`, `voxels`: the masks follow it) and labelmaps replaced
/// (`map_generation`).
fn surface_request(store: &SeriesStore, sets: StructureSets) -> Option<SurfaceRequest> {
    let stack = store.stack()?.ok()?;
    let native = native_grid(&stack, 0..stack.len()).ok()?;
    let layers = store.segmentations();
    let active = store.active_segmentation().get();
    let mut edited = None;
    let mut candidates = Vec::new();
    let mut generations = BTreeMap::new();
    // The source segments copied into a shown derived layer: drawn by the copy, not twice
    // (BF-30 decision 10).
    let derived: Vec<(String, std::collections::BTreeSet<u8>, bool)> = layers
        .iter()
        .filter(|seg| seg.derived() == Some(false))
        .filter_map(|seg| {
            let (sop, numbers) = seg.derived_copies()?;
            Some((sop, numbers, seg.shown().get()))
        })
        .collect();
    for seg in &layers {
        seg.settled();
        generations.insert(seg.id(), seg.map_generation());
        let is_edited = seg.id() == active && !seg.read_only().get();
        if is_edited {
            edited = Some(seg.id());
        }
        // A layer that holds nothing (the edited layer before its first stroke) has no
        // object for the 3D, as the « Segmentation » tab lists none of it
        // (`shown_segmentations`): its segments neither take one of the 16 places nor
        // are listed by the « 3D » tab. Its voxels are counted at the end of a stroke,
        // with `settled`: it enters the masks after its first stroke, never during it.
        if seg.sop_uid().with(Option::is_none) && seg.voxels().get() == 0 {
            continue;
        }
        let iso = seg
            .fraction_display()
            .with(|display| layer_iso(seg.is_fractional(), display));
        let (name, shown) = (seg.name().get(), seg.shown().get());
        let copied = match seg.sop_uid().get() {
            Some(sop) if seg.read_only().get() => {
                crate::seg_derive::copied_into_shown(&derived, &sop)
            }
            _ => Default::default(),
        };
        candidates.extend(
            seg.segments()
                .with(|segments| {
                    segment_candidates(seg.id(), &name, segments, shown, is_edited, iso)
                })
                .into_iter()
                .filter(|c| {
                    !matches!(c.key, SurfaceKey::Segment { number, .. } if copied.contains(&number))
                }),
        );
    }
    let drawn = sets.for_series(store.series_uid());
    for set in &drawn {
        let title = match set.header.title() {
            "" => tr("Structure set").to_string(),
            t => t.to_string(),
        };
        candidates.extend(set.hidden.with(|hidden| {
            structure_candidates(&set.sop_uid, &title, &set.geometry, hidden, &native)
        }));
    }
    let geometry = |sop: &str| {
        drawn
            .iter()
            .find(|s| s.sop_uid == sop)
            .map(|s| s.geometry.clone())
    };
    Some(SurfaceRequest::of(
        candidates,
        edited,
        generations,
        geometry,
        native,
        layers,
    ))
}

/// The tab of the right panel shown when `wanted` is asked for: itself if it
/// exists, else the first one that exists, in their order; `None` when no tab
/// exists.
fn shown_panel_tab(wanted: PanelTab, exists: impl Fn(PanelTab) -> bool) -> Option<PanelTab> {
    if exists(wanted) {
        return Some(wanted);
    }
    PanelTab::ALL.into_iter().find(|&tab| exists(tab))
}

/// What a grid cell shows: a report, a document, the 3D of a series, or a
/// series of images (none: empty) with the count of assignment changes that
/// rebuilt it.
#[derive(Clone, PartialEq)]
enum CellContent {
    Report(String),
    /// The 3D of a series (`vrt:<series>`), by its series.
    Volume(String),
    /// An encapsulated document (DOC).
    Document(String),
    /// A waveform series (ECG, audio…).
    Waveform(String),
    /// The videos a mixed series sets apart (`video:<series>`), by its series.
    Video(String),
    Images(Option<String>, u64),
}

/// The store of a cell showing grey images (`Ok(None)` while it is not known yet), or why the
/// cell shows none (the « Épaisseur » and « Fenêtres CT » menus): no series, a 3D, a video, a
/// report or document (`is_document_uid`), a whole slide, colour images. `store` is only asked
/// for a series cell, never for a 3D, video or document pseudo-UID.
fn grey_image_store(
    uid: Option<&str>,
    is_document_uid: impl Fn(&str) -> bool,
    store: impl FnOnce() -> Option<SeriesStore>,
) -> Result<Option<SeriesStore>, &'static str> {
    let Some(uid) = uid else {
        return Err("aucune série");
    };
    if vrt_base(uid).is_some() {
        return Err("vue 3D");
    }
    if video_base(uid).is_some() {
        return Err("vidéo");
    }
    if is_document_uid(uid) {
        return Err("rapport ou document");
    }
    let Some(store) = store() else {
        return Ok(None);
    };
    if store.is_slide() == Some(true) {
        return Err("lame entière");
    }
    if store.is_video() == Some(true) {
        return Err("vidéo");
    }
    let colour = store.stack().and_then(Result::ok).is_some_and(|stack| {
        stack
            .instances
            .first()
            .is_some_and(|m| m.pixel.as_ref().is_some_and(|p| p.is_color()))
    });
    if colour {
        return Err("images couleur");
    }
    Ok(Some(store))
}

/// Whether one of the `cells` cells of the layout shows `series_uid`.
/// Whether a key pressed in a form field is the field's, not a shortcut's:
/// every key of a text field or list, only the arrows, Home, End, Page Up,
/// Page Down and space of a slider or box (so `F` still hides the PET
/// after its opacity slider was dragged).
fn field_takes_key(tag: &str, input_type: &str, key: &str) -> bool {
    match tag {
        "TEXTAREA" | "SELECT" => true,
        "INPUT" => match input_type.to_ascii_lowercase().as_str() {
            "range" | "checkbox" | "radio" | "button" | "color" => matches!(
                key,
                "ArrowUp"
                    | "ArrowDown"
                    | "ArrowLeft"
                    | "ArrowRight"
                    | "Home"
                    | "End"
                    | "PageUp"
                    | "PageDown"
                    | " "
                    | "Enter"
            ),
            _ => true,
        },
        _ => false,
    }
}

fn shown_in_layout(assignments: &[Option<String>], cells: usize, series_uid: &str) -> bool {
    assignments
        .iter()
        .take(cells)
        .any(|a| a.as_deref() == Some(series_uid))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(modality: &str) -> SeriesSummary {
        SeriesSummary {
            series_uid: "1.2".into(),
            modality: modality.into(),
            ..SeriesSummary::default()
        }
    }

    #[test]
    fn waveform_series_are_not_image_series() {
        for m in crate::waveforms::WAVEFORM_MODALITIES {
            assert!(!is_image_series(&summary(m)), "{m}");
        }
        for m in ["CT", "MR", "PT", "US", "ES", "SM", "RTDOSE"] {
            assert!(is_image_series(&summary(m)), "{m}");
        }
    }

    #[test]
    fn a_video_cell_takes_no_link_nor_jump() {
        let cells = vec![Some("video:1.2".to_owned()), Some("1.3".to_owned()), None];
        let no_slices = |uid: &str| shows_no_slices(uid, |u| u == "9.9");
        assert!(no_slices("video:1.2"));
        assert!(no_slices("9.9"));
        assert!(!no_slices("1.2"));
        assert!(!no_slices("mpr:axial:1.2"));
        // A link goes to the image cell, not the video one, even when the
        // video cell was the last active one.
        assert_eq!(
            crate::sr_links::target_cell(&cells, 3, no_slices, Some(0), "1.2"),
            Some(1)
        );
        // A key image jump from the active video cell picks another cell.
        assert_eq!(
            crate::key_images::jump_cell(&cells, 3, 0, "1.2", |u| !no_slices(u)),
            None
        );
        assert_eq!(
            crate::key_images::jump_cell(&cells, 3, 1, "1.2", |u| !no_slices(u)),
            Some(1)
        );
    }

    #[test]
    fn a_waveform_modality_of_pictures_or_documents_opens_as_before() {
        let with = |modality: &str, classes: &[&str]| SeriesSummary {
            sop_classes: Some(classes.iter().map(|c| c.to_string()).collect()),
            ..summary(modality)
        };
        let secondary_capture = "1.2.840.10008.5.1.4.1.1.7";
        let pdf = "1.2.840.10008.5.1.4.1.1.104.1";
        let twelve_lead = "1.2.840.10008.5.1.4.1.1.9.1.1";
        // Pictures of a tracing: an image series.
        let pictures = with("ECG", &[secondary_capture]);
        assert!(is_image_series(&pictures));
        assert!(!is_document_series(&pictures));
        // A PDF report of a hemodynamic study: a document.
        let report = with("HD", &[pdf]);
        assert!(crate::documents::is_doc_series(&report));
        assert!(is_document_series(&report));
        assert!(!is_image_series(&report));
        // Waveforms: their own cell.
        let ecg = with("ECG", &[twelve_lead]);
        assert!(!is_image_series(&ecg));
        assert!(is_document_series(&ecg));
        assert!(!crate::documents::is_doc_series(&ecg));
    }

    #[test]
    fn waveform_series_open_like_documents() {
        for m in ["ECG", "HD", "AU", "EEG", "SR", "DOC"] {
            assert!(is_document_series(&summary(m)), "{m}");
        }
        for m in ["CT", "SEG", "PR", "RTSTRUCT"] {
            assert!(!is_document_series(&summary(m)), "{m}");
        }
    }

    #[test]
    fn a_report_measures_a_large_oblique_image_at_once() {
        use crate::data::test_axial_stack;
        use oxideviewer_core::mpr::MprOrientation;
        use oxideviewer_core::volume::MprPlane;
        use oxideviewer_core::volume::Volume;
        use std::sync::Arc;
        // 384² × 32 voxels of 1 × 1 × 2 mm; the axial plane tilted by 30° in the coronal
        // view: 384 × 364 px, more than one step of the stepped reslicing.
        let (n, slices) = (384usize, 32usize);
        let stack = test_axial_stack(n as u16, slices);
        let frames: Vec<Vec<f32>> = (0..slices)
            .map(|k| (0..n * n).map(|i| (i % n) as f32 + k as f32).collect())
            .collect();
        let views: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        let volume = Arc::new(Volume::from_stack(&stack, &views, usize::MAX).unwrap());
        let base = SeriesStore::loaded_for_test(stack);
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Coronal, 0.5);
        let axial = SeriesStore::reslice(&base, volume.clone(), MprPlane::Axial, turned).unwrap();
        let (_, _, grid) = axial.mpr().unwrap();
        let (w, h) = grid.size(&volume);
        assert!(!grid.is_lattice() && w as usize * h as usize > 1 << 17);
        let stack = axial.stack_untracked().unwrap().unwrap();
        let slice = stack.len() / 2;
        let a = Annotation {
            kind: oxideviewer_core::annotation::AnnotationKind::EllipseRoi,
            series_uid: axial.series_uid().to_owned(),
            sop_uid: stack.meta(slice).sop_instance_uid.clone(),
            frame: 1,
            slice,
            ..Annotation::default()
        };
        let lookup = |uid: &str| {
            if uid == axial.series_uid() {
                Some(axial.clone())
            } else {
                (uid == base.series_uid()).then(|| base.clone())
            }
        };
        let Ok(reports::Drawn::Mpr { frame, .. }) = drawn_of(&a, lookup) else {
            panic!("drawn on the MPR plane");
        };
        assert_eq!(frame.unwrap().values, volume.reslice_grid(&grid, slice).0);
    }

    /// A questionnaire of one labelling question, its workflow, and the
    /// answers naming a segment by its first choice.
    fn questionnaire_workflow() -> (Workflow, Answers) {
        let q = Questionnaire::from_json(&serde_json::json!([{
            "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
            "isSegmentationLabel": true,
            "choices": [{"value": "1", "schemeDesignator": "L", "meaning": "Tumeur"}]
        }]))
        .unwrap();
        let mut answers = Answers::default();
        answers
            .choices
            .insert(q.questions[0].key(), q.questions[0].choices[0].code.clone());
        let workflow = Workflow {
            id: "config:0".into(),
            name: "Test".into(),
            questionnaire: Some(std::sync::Arc::new(q)),
            ..Workflow::free()
        };
        (workflow, answers)
    }

    #[test]
    fn seg_report_of_a_prior_names_the_prior_study() {
        use oxideviewer_core::sr::decode_sr;
        let stack = crate::data::test_axial_stack_of("7.7", "7.7.3", "p", "PAT-1", 8, 2);
        let seg = SegmentationState::new(8, 8, 2);
        seg.edit(|m| {
            m.set(2, 2, 1, 1);
            1
        });
        let (workflow, answers) = questionnaire_workflow();
        seg.answers().update(|a| {
            a.insert(1, answers);
        });
        let g = generate_seg_report(
            &seg,
            &stack,
            Some(&workflow),
            &BTreeMap::new(),
            None,
            &CurrentUser::default(),
            None,
        )
        .unwrap();
        let new_seg = g.new_seg.unwrap();
        let report = decode_sr(&g.report.unwrap().0).unwrap();
        // The SR is of the prior (its source), and its evidence is the
        // prior's SEG: never the workspace's current study.
        assert_eq!(report.study_uid, "7.7");
        assert_eq!(report.evidence.len(), 1);
        assert_eq!(report.evidence[0].study_uid, "7.7");
        assert_eq!(report.evidence[0].sop_instance_uid, new_seg.sop_uid);
    }

    #[test]
    fn no_segment_report_of_a_prior_names_the_prior_study() {
        use oxideviewer_core::sr::decode_sr;
        let stack = crate::data::test_axial_stack_of("7.7", "7.7.3", "p", "PAT-1", 8, 3);
        let seg = SegmentationState::new(8, 8, 3);
        seg.no_segment().set(true);
        let (workflow, _) = questionnaire_workflow();
        let g = generate_seg_report(
            &seg,
            &stack,
            Some(&workflow),
            &BTreeMap::new(),
            None,
            &CurrentUser::default(),
            None,
        )
        .unwrap();
        assert!(g.no_segment && g.new_seg.is_none());
        let report = decode_sr(&g.report.unwrap().0).unwrap();
        assert_eq!(report.study_uid, "7.7");
        // Every image of the prior's series, in the prior's study.
        assert_eq!(report.evidence.len(), 3);
        assert!(
            report
                .evidence
                .iter()
                .all(|e| e.study_uid == "7.7" && e.series_uid == "7.7.3")
        );
    }

    #[test]
    fn zone_files_of_a_prior_name_the_prior_study() {
        use oxideviewer_core::sr::decode_sr;
        use oxideviewer_core::zone::Polygon;
        let instance = InstanceMeta::from_json(
            &oxideviewer_core::json::DicomJson::from_value(serde_json::json!({
                "0020000D": {"vr": "UI", "Value": ["7.7"]},
                "0020000E": {"vr": "UI", "Value": ["7.7.8"]},
                "00080018": {"vr": "UI", "Value": ["sm.1"]},
                "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.6"]},
                "00080060": {"vr": "CS", "Value": ["SM"]},
                "00100020": {"vr": "LO", "Value": ["PAT-1"]},
                "00080008": {"vr": "CS", "Value": ["ORIGINAL", "PRIMARY", "VOLUME", "NONE"]},
                "00280008": {"vr": "IS", "Value": ["1"]},
                "00280010": {"vr": "US", "Value": [256]},
                "00280011": {"vr": "US", "Value": [256]},
                "00280002": {"vr": "US", "Value": [3]},
                "00280004": {"vr": "CS", "Value": ["RGB"]},
                "00280100": {"vr": "US", "Value": [8]},
                "00480006": {"vr": "UL", "Value": ["256"]},
                "00480007": {"vr": "UL", "Value": ["256"]},
                "00480001": {"vr": "FL", "Value": [0.064]},
                "00480002": {"vr": "FL", "Value": [0.064]},
                "52009229": {"vr": "SQ", "Value": [{
                    "00289110": {"vr": "SQ", "Value": [{
                        "00280030": {"vr": "DS", "Value": [0.00025, 0.00025]}
                    }]}
                }]}
            }))
            .unwrap(),
        )
        .unwrap();
        let store = SeriesStore::slide_for_test(vec![instance]);
        assert_eq!(store.study_uid(), "7.7");
        let zones = store.zones().unwrap();
        let uid = zones.add_zone("Zone 1");
        zones.update_zone(&uid, |z| {
            crate::zones::apply_op(
                z,
                &crate::zones::ZoneOp::Add(Polygon {
                    exterior: vec![(10.0, 10.0), (50.0, 10.0), (50.0, 50.0), (10.0, 50.0)],
                    holes: Vec::new(),
                }),
                0.1,
            )
        });
        let (workflow, answers) = questionnaire_workflow();
        zones.answers().update(|a| {
            a.insert(uid.clone(), answers);
        });
        let files = build_zone_files(
            &store,
            &zones,
            Vec::new(),
            Some(workflow),
            &CurrentUser::default(),
            None,
        )
        .unwrap();
        let report = decode_sr(&files.report.unwrap()).unwrap();
        assert_eq!(report.study_uid, "7.7");
        assert_eq!(report.evidence.len(), 1);
        assert_eq!(report.evidence[0].study_uid, "7.7");
        assert_eq!(report.evidence[0].sop_instance_uid, files.ann.sop_uid);
    }

    #[test]
    fn measurement_reports_are_one_per_study() {
        use oxideviewer_core::sr::decode_sr;
        let current = SeriesStore::loaded_for_test(crate::data::test_axial_stack_of(
            "1.1", "1.1.3", "c", "PAT-1", 8, 4,
        ));
        let prior = SeriesStore::loaded_for_test(crate::data::test_axial_stack_of(
            "7.7", "7.7.3", "p", "PAT-1", 8, 4,
        ));
        let length = |id: u32, store: &SeriesStore, slice: usize| {
            let stack = store.stack_untracked().unwrap().unwrap();
            let z = 2.0 * slice as f64;
            Annotation {
                id,
                kind: AnnotationKind::Length,
                series_uid: store.series_uid().to_owned(),
                sop_uid: stack.meta(slice).sop_instance_uid.clone(),
                frame: 1,
                slice,
                points: vec![Vec3::new(-2.0, -2.0, z), Vec3::new(2.0, 1.0, z)],
                ..Annotation::default()
            }
        };
        // Drawn in turn on the prior and the current study; the third one's
        // study known only through its series.
        let mut on_prior = length(1, &prior, 1);
        on_prior.study_uid = Some("7.7".into());
        let list = [on_prior, length(2, &current, 2), length(3, &prior, 3)];
        let stores = |uid: &str| {
            [&current, &prior]
                .into_iter()
                .find(|s| s.series_uid() == uid)
                .cloned()
        };
        let study_of = |series: &str| match series {
            "1.1.3" => Some("1.1".to_owned()),
            "7.7.3" => Some("7.7".to_owned()),
            _ => None,
        };
        let reports = measurement_reports_of(
            &list,
            stores,
            |_, _, _| FunctionalStats::default(),
            None,
            &SrOptions::default(),
            study_of,
        );
        assert_eq!(reports.len(), 2);
        let studies: Vec<Option<&str>> = reports.iter().map(|r| r.study_uid.as_deref()).collect();
        assert_eq!(studies, [Some("7.7"), Some("1.1")]);
        assert_eq!(reports[0].ids, [1, 3]);
        assert_eq!(reports[1].ids, [2]);
        for r in &reports {
            let report = r.report.as_ref().unwrap();
            let study = r.study_uid.as_deref().unwrap();
            assert_eq!(report.study_uid, study);
            assert!(report.skipped.is_empty());
            let doc = decode_sr(&report.encoded.part10).unwrap();
            // Its study, and evidence of its own instances only.
            assert_eq!(doc.study_uid, study);
            assert!(!doc.evidence.is_empty());
            assert!(doc.evidence.iter().all(|e| e.study_uid == study));
        }
        let prior_doc = decode_sr(&reports[0].report.as_ref().unwrap().encoded.part10).unwrap();
        let mut sops: Vec<&str> = prior_doc
            .evidence
            .iter()
            .map(|e| e.sop_instance_uid.as_str())
            .collect();
        sops.sort();
        assert_eq!(sops, ["p.1", "p.3"]);
    }

    #[test]
    fn sliders_and_boxes_leave_letter_shortcuts_to_the_viewer() {
        assert!(!field_takes_key("INPUT", "range", "f"));
        assert!(!field_takes_key("INPUT", "checkbox", "t"));
        assert!(field_takes_key("INPUT", "range", "ArrowLeft"));
        assert!(field_takes_key("INPUT", "checkbox", " "));
        assert!(field_takes_key("INPUT", "number", "f"));
        assert!(field_takes_key("INPUT", "", "f"));
        assert!(field_takes_key("TEXTAREA", "", "f"));
        assert!(field_takes_key("SELECT", "", "f"));
        assert!(!field_takes_key("DIV", "", "f"));
    }

    #[test]
    fn only_the_cells_of_the_layout_are_shown() {
        let cells = [Some("a".to_owned()), None, Some("b".to_owned())];
        assert!(shown_in_layout(&cells, 3, "b"));
        assert!(
            !shown_in_layout(&cells, 2, "b"),
            "cell 2 is outside a 2-cell layout"
        );
        assert!(!shown_in_layout(&cells, 3, "c"));
        assert!(shown_in_layout(&cells, 9, "a"));
    }

    #[test]
    fn the_panel_shows_the_asked_tab_else_the_first_that_exists() {
        use PanelTab::*;
        let only = |tabs: &'static [PanelTab]| move |t: PanelTab| tabs.contains(&t);
        assert_eq!(shown_panel_tab(Pet, only(&[Workflow, Pet])), Some(Pet));
        // Read only: the Workflow tab gives way to the next one.
        assert_eq!(
            shown_panel_tab(Workflow, only(&[Segmentation, Measurements])),
            Some(Segmentation)
        );
        assert_eq!(
            shown_panel_tab(Workflow, only(&[RtStruct, Measurements])),
            Some(RtStruct)
        );
        // The last measurement deleted: back to the first tab.
        assert_eq!(
            shown_panel_tab(Measurements, only(&[Workflow, Pet])),
            Some(Workflow)
        );
        assert_eq!(shown_panel_tab(Segmentation, only(&[])), None);
        // The Dose tab sits between RT Struct and TEP.
        assert_eq!(shown_panel_tab(Workflow, only(&[Dose, Pet])), Some(Dose));
    }

    #[test]
    fn study_uids_splits_commas_and_drops_blanks() {
        assert_eq!(study_uids(Some("1.2, 3.4,,".into())), vec!["1.2", "3.4"]);
        assert!(study_uids(None).is_empty());
    }

    #[test]
    fn study_uids_rejects_non_uid_values() {
        // Path traversal, query injection and other non-UID characters are
        // dropped, so only the valid UID survives.
        assert_eq!(
            study_uids(Some("../../api/x, 1.2.3?inject=1, 1.2.3".into())),
            vec!["1.2.3"]
        );
        assert!(study_uids(Some("//evil".into())).is_empty());
        assert!(is_dicom_uid("1.2.840.10008"));
        assert!(!is_dicom_uid(&"1".repeat(65)));
    }

    #[test]
    fn non_image_modalities_are_not_displayable() {
        let s = |m: &str| SeriesSummary {
            modality: m.into(),
            ..Default::default()
        };
        assert!(is_image_series(&s("CT")));
        assert!(!is_image_series(&s("SEG")));
        assert!(!is_image_series(&s("SR")));
        assert!(is_sr_series(&s("SR")));
        assert!(!is_sr_series(&s("CT")));
        assert!(!is_sr_series(&s("SEG")));
    }
}
