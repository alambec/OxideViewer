//! Presentation states of the study: index of its PR series (one metadata
//! request per series), states decoded on demand (one Part 10 request per
//! instance), and the pure rules that open a PR series in a cell and follow
//! the shown image. Created under the workspace `Owner`, like `SrDocuments`:
//! the index and the decoded states outlive the grid cells.

use std::collections::HashMap;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::image::{ModalityLut, VoiWindow};
use oxideviewer_core::pr::{
    ImagePresentation, PresentationState, PresentationSummary, decode_pr, order_newest_first,
    voi_on_image_values,
};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_dicomweb::DicomWebClient;

use crate::i18n::tr;
use crate::sr_documents::with_retries;

/// Whether a series holds presentation states.
pub fn is_pr_series(series: &SeriesSummary) -> bool {
    series.modality.trim() == "PR"
}

/// Why a PR series cannot be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// The series lists no presentation state.
    NoPresentation,
    /// None of its presentation states can be displayed.
    Unsupported,
    /// Its newest state references no series of the study.
    OutsideStudy,
}

impl OpenError {
    /// Message shown in the cell.
    pub fn message(self) -> &'static str {
        match self {
            OpenError::NoPresentation => tr("Aucun état de présentation dans cette série"),
            OpenError::Unsupported => tr("État de présentation non pris en charge"),
            OpenError::OutsideStudy => tr("Série référencée absente de l'étude"),
        }
    }
}

/// What opening PR series `pr_series_uid` shows: (image series, SOP Instance
/// UID of the state). The newest supported state of the series, on the
/// series of the study (`study_series`) it references the most.
pub fn open_target(
    summaries: &[PresentationSummary],
    pr_series_uid: &str,
    study_series: &[String],
) -> Result<(String, String), OpenError> {
    let mut own: Vec<PresentationSummary> = summaries
        .iter()
        .filter(|s| s.series_uid == pr_series_uid)
        .cloned()
        .collect();
    if own.is_empty() {
        return Err(OpenError::NoPresentation);
    }
    own.retain(|s| s.kind.is_supported());
    order_newest_first(&mut own);
    let newest = own.first().ok_or(OpenError::Unsupported)?;
    // Most referenced series of the study; on a tie, the one referenced first.
    let mut best: Option<(&str, usize)> = None;
    for r in &newest.references {
        if !study_series.contains(&r.series_uid) {
            continue;
        }
        let count = newest.references_series(&r.series_uid);
        if best.is_none_or(|(_, most)| count > most) {
            best = Some((&r.series_uid, count));
        }
    }
    best.map(|(series, _)| (series.to_owned(), newest.sop_instance_uid.clone()))
        .ok_or(OpenError::OutsideStudy)
}

/// Slices of `stack` (in stack order) that `pr` references: its references
/// are indexed by instance once, then each frame is looked up.
pub fn referenced_slices(stack: &ImageStack, pr: &PresentationState) -> Vec<usize> {
    // Instance → frame lists of its selectors (an empty list: every frame).
    let mut by_instance: HashMap<&str, Vec<&[u32]>> = HashMap::new();
    for r in &pr.references {
        by_instance
            .entry(r.sop_uid.as_str())
            .or_default()
            .push(&r.frames);
    }
    stack
        .frames
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            stack
                .instances
                .get(f.instance)
                .and_then(|m| by_instance.get(m.sop_instance_uid.as_str()))
                .is_some_and(|lists| {
                    lists
                        .iter()
                        .any(|frames| frames.is_empty() || frames.contains(&f.frame))
                })
        })
        .map(|(slice, _)| slice)
        .collect()
}

/// The state's window on the image's values, and whether it could be
/// brought onto them (else it is applied as given, see
/// [`oxideviewer_core::pr::Notice::WindowNotRescaled`]).
pub fn pr_window(
    voi: VoiWindow,
    pr_lut: Option<ModalityLut>,
    image_lut: ModalityLut,
) -> (VoiWindow, bool) {
    match voi_on_image_values(voi, pr_lut, image_lut) {
        Some(w) => (w, true),
        None => (voi, false),
    }
}

/// Whether the window of `p` cannot be brought onto the image's values.
pub fn window_not_rescaled(
    p: Option<&ImagePresentation>,
    pr_lut: Option<ModalityLut>,
    image_lut: ModalityLut,
) -> bool {
    p.and_then(|p| p.voi)
        .is_some_and(|voi| !pr_window(voi.window(), pr_lut, image_lut).1)
}

/// The window to write for the shown image, `None` if nothing changes: the
/// state's window (brought onto the image's values) on an image it applies
/// to, else the image's initial window; never over a window of the user.
pub fn window_for(
    p: Option<&ImagePresentation>,
    user_voi: bool,
    current: Option<VoiWindow>,
    initial: VoiWindow,
    pr_lut: Option<ModalityLut>,
    image_lut: ModalityLut,
) -> Option<VoiWindow> {
    voi_update(p, user_voi, current, Some(initial), pr_lut, image_lut).flatten()
}

/// What the window becomes on the shown image, `None` if nothing changes:
/// like [`window_for`], but `initial` may be unknown yet (no window in the
/// metadata, frame not decoded). The state's window then still applies; on
/// an image it does not set the window of, the window is cleared
/// (`Some(None)`) so that the image's own is chosen once its frame is there.
pub fn voi_update(
    p: Option<&ImagePresentation>,
    user_voi: bool,
    current: Option<VoiWindow>,
    initial: Option<VoiWindow>,
    pr_lut: Option<ModalityLut>,
    image_lut: ModalityLut,
) -> Option<Option<VoiWindow>> {
    if user_voi {
        return None;
    }
    let target = match p.and_then(|p| p.voi) {
        Some(voi) => Some(pr_window(voi.window(), pr_lut, image_lut).0),
        None => initial,
    };
    (current != target).then_some(target)
}

type Loaded<T> = Option<Result<T, String>>;

/// Index of a PR series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Indexed {
    Loading,
    Ready,
    Failed,
}

/// The presentation states of the study.
#[derive(Clone, Copy)]
pub struct PresentationStates {
    summaries: RwSignal<Vec<PresentationSummary>>,
    series: RwSignal<HashMap<String, Indexed>>,
    documents: RwSignal<HashMap<String, Loaded<Arc<PresentationState>>>>,
}

impl Default for PresentationStates {
    fn default() -> Self {
        PresentationStates::new()
    }
}

impl PresentationStates {
    /// To be called by the workspace: its owner keeps the index.
    pub fn new() -> PresentationStates {
        PresentationStates {
            summaries: RwSignal::new(Vec::new()),
            series: RwSignal::new(HashMap::new()),
            documents: RwSignal::new(HashMap::new()),
        }
    }

    /// Reads the metadata of the PR series of `series` not indexed yet, each
    /// in its own study (`SeriesSummary::study_uid`).
    pub fn index(&self, client: &DicomWebClient, series: &[SeriesSummary]) {
        let (summaries, indexed) = (self.summaries, self.series);
        for s in series.iter().filter(|s| is_pr_series(s)) {
            let uid = s.series_uid.clone();
            if indexed.with_untracked(|m| m.contains_key(&uid)) {
                continue;
            }
            indexed.update(|m| _ = m.insert(uid.clone(), Indexed::Loading));
            let (client, study_uid) = (client.clone(), s.study_uid.clone());
            leptos::task::spawn_local(async move {
                let result = with_retries(|| client.series_metadata(&study_uid, &uid)).await;
                let state = match result {
                    Ok(metas) => {
                        let found: Vec<PresentationSummary> = metas
                            .iter()
                            .filter_map(|m| PresentationSummary::from_json(&m.raw))
                            .collect();
                        summaries.try_update(|list| list.extend(found));
                        Indexed::Ready
                    }
                    Err(_) => Indexed::Failed,
                };
                indexed.try_update(|m| _ = m.insert(uid, state));
            });
        }
    }

    /// Every presentation state of the study indexed so far.
    pub fn summaries(&self) -> Signal<Vec<PresentationSummary>> {
        self.summaries.into()
    }

    /// States referencing at least one image of `series_uid`, newest first (tracked).
    pub fn for_series(&self, series_uid: &str) -> Vec<PresentationSummary> {
        let mut list: Vec<PresentationSummary> = self.summaries.with(|l| {
            l.iter()
                .filter(|s| s.references_series(series_uid) > 0)
                .cloned()
                .collect()
        });
        order_newest_first(&mut list);
        list
    }

    /// Summary of state `sop_uid`, if indexed (untracked; `None` once disposed).
    pub fn summary(&self, sop_uid: &str) -> Option<PresentationSummary> {
        self.summaries
            .try_with_untracked(|l| l.iter().find(|s| s.sop_instance_uid == sop_uid).cloned())
            .flatten()
    }

    /// Where opening PR series `pr_series_uid` goes ([`open_target`]);
    /// `None` once disposed.
    pub fn open_target(
        &self,
        pr_series_uid: &str,
        study_series: &[String],
    ) -> Option<Result<(String, String), OpenError>> {
        self.summaries
            .try_with_untracked(|l| open_target(l, pr_series_uid, study_series))
    }

    /// Whether the metadata of PR series `series_uid` is still to be read:
    /// not indexed yet, or loading (untracked; `false` once disposed).
    pub fn loading(&self, series_uid: &str) -> bool {
        self.series
            .try_with_untracked(|m| matches!(m.get(series_uid), None | Some(Indexed::Loading)))
            .unwrap_or(false)
    }

    /// Whether the metadata of PR series `series_uid` could not be read
    /// (untracked; `false` once disposed).
    pub fn failed_untracked(&self, series_uid: &str) -> bool {
        self.series
            .try_with_untracked(|m| m.get(series_uid) == Some(&Indexed::Failed))
            .unwrap_or(false)
    }

    /// Whether PR series `series_uid` is indexed, or could not be (tracked).
    pub fn indexed(&self, series_uid: &str) -> bool {
        self.series
            .with(|m| matches!(m.get(series_uid), Some(Indexed::Ready | Indexed::Failed)))
    }

    /// Whether the metadata of PR series `series_uid` could not be read (tracked).
    pub fn failed(&self, series_uid: &str) -> bool {
        self.series
            .with(|m| m.get(series_uid) == Some(&Indexed::Failed))
    }

    /// Whether PR series `series_uid` is indexed and none of its states can
    /// be displayed (tracked).
    pub fn unsupported(&self, series_uid: &str) -> bool {
        let ready = self
            .series
            .with(|m| m.get(series_uid) == Some(&Indexed::Ready));
        ready
            && self.summaries.with(|l| {
                !l.iter()
                    .any(|s| s.series_uid == series_uid && s.kind.is_supported())
            })
    }

    /// Decoded state `summary` of study `study_uid` (its PR series' study),
    /// retrieved the first time; `None` while it loads.
    pub fn document(
        &self,
        client: &DicomWebClient,
        study_uid: &str,
        summary: &PresentationSummary,
    ) -> Signal<Option<Result<Arc<PresentationState>, String>>> {
        let documents = self.documents;
        let sop = summary.sop_instance_uid.clone();
        if !documents.with_untracked(|d| d.contains_key(&sop)) {
            documents.update(|d| _ = d.insert(sop.clone(), None));
            let (client, study_uid, series_uid, sop) = (
                client.clone(),
                study_uid.to_owned(),
                summary.series_uid.clone(),
                sop.clone(),
            );
            leptos::task::spawn_local(async move {
                let result = async {
                    let bytes =
                        with_retries(|| client.retrieve_instance(&study_uid, &series_uid, &sop))
                            .await
                            .map_err(|e| e.to_string())?;
                    decode_pr(&bytes).map(Arc::new).map_err(|e| e.to_string())
                }
                .await;
                documents.try_update(|d| _ = d.insert(sop, Some(result)));
            });
        }
        Signal::derive(move || documents.with(|d| d.get(&sop).cloned().flatten()))
    }

    /// State `sop_uid` once decoded (tracked); `None` while it loads or if it failed.
    pub fn decoded(&self, sop_uid: &str) -> Option<Arc<PresentationState>> {
        self.documents
            .with(|d| d.get(sop_uid).cloned().flatten().and_then(Result::ok))
    }

    /// State `sop_uid` once decoded (untracked; `None` once disposed).
    pub fn decoded_untracked(&self, sop_uid: &str) -> Option<Arc<PresentationState>> {
        self.documents
            .try_with_untracked(|d| d.get(sop_uid).cloned().flatten().and_then(Result::ok))
            .flatten()
    }

    /// Error of state `sop_uid`, if it could not be read (tracked).
    pub fn error_tracked(&self, sop_uid: &str) -> Option<String> {
        self.documents
            .with(|d| d.get(sop_uid).cloned().flatten().and_then(Result::err))
    }

    /// Forgets the failure of state `sop_uid`, so that the next
    /// [`PresentationStates::document`] reads it again (an explicit choice of
    /// the user). Does nothing for a state decoded or still loading.
    pub fn retry(&self, sop_uid: &str) {
        self.documents.try_update(|d| {
            if matches!(d.get(sop_uid), Some(Some(Err(_)))) {
                d.remove(sop_uid);
            }
        });
    }

    /// Error of state `sop_uid`, if it could not be read (untracked).
    pub fn error(&self, sop_uid: &str) -> Option<String> {
        self.documents
            .try_with_untracked(|d| d.get(sop_uid).cloned().flatten().and_then(Result::err))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::image::VoiFunction;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::pr::{ImageSelector, LutShape, PrKind, PrVoi, Shutter, Spatial};
    use oxideviewer_core::study::InstanceMeta;

    fn selector(series: &str, sop: &str, frames: &[u32]) -> ImageSelector {
        ImageSelector {
            series_uid: series.into(),
            sop_uid: sop.into(),
            frames: frames.to_vec(),
        }
    }

    fn summary(
        sop: &str,
        pr_series: &str,
        kind: PrKind,
        time: &str,
        references: Vec<ImageSelector>,
    ) -> PresentationSummary {
        PresentationSummary {
            sop_instance_uid: sop.into(),
            sop_class_uid: String::new(),
            series_uid: pr_series.into(),
            kind,
            label: sop.to_uppercase(),
            description: String::new(),
            creation_date: "20261103".into(),
            creation_time: time.into(),
            creator: String::new(),
            instance_number: None,
            references,
        }
    }

    fn study(series: &[&str]) -> Vec<String> {
        series.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn open_target_takes_the_newest_supported_pr() {
        let list = [
            summary(
                "old",
                "pr",
                PrKind::Grayscale,
                "080000",
                vec![selector("ct", "1", &[])],
            ),
            summary(
                "new",
                "pr",
                PrKind::Grayscale,
                "100000",
                vec![selector("mr", "a", &[]), selector("ct", "2", &[])],
            ),
            // Newer, but not displayable.
            summary(
                "fusion",
                "pr",
                PrKind::Unsupported("1.2.840.10008.5.1.4.1.1.11.4".into()),
                "120000",
                vec![selector("ct", "1", &[])],
            ),
            // Newer, but in another PR series.
            summary(
                "other",
                "pr2",
                PrKind::Grayscale,
                "130000",
                vec![selector("ct", "1", &[])],
            ),
            summary(
                "most",
                "pr3",
                PrKind::Grayscale,
                "090000",
                vec![
                    selector("ct", "1", &[]),
                    selector("mr", "a", &[]),
                    selector("mr", "b", &[]),
                ],
            ),
        ];
        assert_eq!(
            open_target(&list, "pr", &study(&["ct", "mr"])),
            Ok(("mr".into(), "new".into())),
            "ties: the series referenced first"
        );
        assert_eq!(
            open_target(&list, "pr3", &study(&["ct", "mr"])),
            Ok(("mr".into(), "most".into())),
            "the series it references the most"
        );
        assert_eq!(
            open_target(&list, "none", &study(&["ct"])),
            Err(OpenError::NoPresentation)
        );
    }

    #[test]
    fn open_target_skips_series_outside_the_study() {
        let list = [summary(
            "pr1",
            "pr",
            PrKind::Grayscale,
            "100000",
            vec![
                selector("gone", "1", &[]),
                selector("gone", "2", &[]),
                selector("gone", "3", &[]),
                selector("ct", "4", &[]),
            ],
        )];
        assert_eq!(
            open_target(&list, "pr", &study(&["ct", "mr"])),
            Ok(("ct".into(), "pr1".into()))
        );
        assert_eq!(
            open_target(&list, "pr", &study(&["mr"])),
            Err(OpenError::OutsideStudy)
        );
    }

    #[test]
    fn open_target_of_an_unsupported_series_is_an_error() {
        let list = [summary(
            "fusion",
            "pr",
            PrKind::Unsupported("1.2.840.10008.5.1.4.1.1.11.4".into()),
            "100000",
            vec![selector("ct", "1", &[])],
        )];
        assert_eq!(
            open_target(&list, "pr", &study(&["ct"])),
            Err(OpenError::Unsupported)
        );
    }

    fn instance(sop: &str, frames: u32, z: f64) -> InstanceMeta {
        let v = serde_json::json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["ct"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00280008": {"vr": "IS", "Value": [frames]},
            "00280010": {"vr": "US", "Value": [4]},
            "00280011": {"vr": "US", "Value": [4]},
            "00280100": {"vr": "US", "Value": [16]},
            "00200032": {"vr": "DS", "Value": [0, 0, z]},
            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
            "00280030": {"vr": "DS", "Value": [1, 1]}
        });
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    fn state(references: Vec<ImageSelector>) -> PresentationState {
        PresentationState {
            sop_instance_uid: "pr1".into(),
            sop_class_uid: oxideviewer_core::pr::GSPS_SOP_CLASS.into(),
            series_uid: "pr".into(),
            kind: PrKind::Grayscale,
            label: String::new(),
            description: String::new(),
            creation_date: String::new(),
            creation_time: String::new(),
            creator: String::new(),
            instance_number: None,
            references,
            modality_lut: None,
            voi: Vec::new(),
            presentation_lut: LutShape::Identity,
            shutter: Shutter::default(),
            displayed_areas: Vec::new(),
            spatial: Spatial::default(),
            layers: Vec::new(),
            annotations: Vec::new(),
            overlays: Vec::new(),
            palette: None,
            notices: Vec::new(),
        }
    }

    #[test]
    fn referenced_slices_follow_the_stack_order() {
        // Stack: c (1 frame), a (3 frames), b (1 frame).
        let stack = ImageStack::from_series(vec![
            instance("c", 1, 0.0),
            instance("a", 3, 1.0),
            instance("b", 1, 2.0),
        ]);
        let pr = state(vec![
            selector("ct", "b", &[]),
            selector("ct", "a", &[3, 1]),
            selector("ct", "zz", &[]),
        ]);
        assert_eq!(referenced_slices(&stack, &pr), [1, 3, 4]);
        // An instance referenced twice: the union of its selectors.
        let split = state(vec![selector("ct", "a", &[2]), selector("ct", "a", &[1])]);
        assert_eq!(referenced_slices(&stack, &split), [1, 2]);
        let whole = state(vec![selector("ct", "a", &[2]), selector("ct", "a", &[])]);
        assert_eq!(referenced_slices(&stack, &whole), [1, 2, 3]);
        assert!(referenced_slices(&stack, &state(Vec::new())).is_empty());
    }

    fn window(center: f64, width: f64) -> VoiWindow {
        VoiWindow {
            center,
            width,
            function: VoiFunction::Linear,
        }
    }

    fn presentation(voi: Option<VoiWindow>) -> ImagePresentation {
        ImagePresentation {
            voi: voi.map(PrVoi::Window),
            shape: LutShape::Identity,
            shutter: Shutter::default(),
            displayed_area: None,
            spatial: Spatial::default(),
            graphics: Vec::new(),
            texts: Vec::new(),
            overlays: Vec::new(),
            shutter_overlay: None,
            palette: None,
        }
    }

    #[test]
    fn voi_waits_for_the_image_window_when_unknown() {
        let lung = window(-600.0, 1500.0);
        let initial = window(40.0, 400.0);
        let lut = ModalityLut::default();
        let pr = presentation(Some(lung));
        // Not referenced, image window unknown yet: clear the state's window.
        assert_eq!(
            voi_update(None, false, Some(lung), None, None, lut),
            Some(None)
        );
        // Already cleared: nothing to do.
        assert_eq!(voi_update(None, false, None, None, None, lut), None);
        // Referenced without a window of its own: the same.
        assert_eq!(
            voi_update(
                Some(&presentation(None)),
                false,
                Some(lung),
                None,
                None,
                lut
            ),
            Some(None)
        );
        // The state's window does not need the image's.
        assert_eq!(
            voi_update(Some(&pr), false, Some(initial), None, None, lut),
            Some(Some(lung))
        );
        assert_eq!(
            voi_update(Some(&pr), false, Some(lung), None, None, lut),
            None
        );
        // Known: as `window_for`.
        assert_eq!(
            voi_update(None, false, Some(lung), Some(initial), None, lut),
            Some(Some(initial))
        );
        // Never over the user's window.
        assert_eq!(voi_update(None, true, Some(lung), None, None, lut), None);
    }

    #[test]
    fn voi_follows_the_image_without_user_window() {
        let lung = window(-600.0, 1500.0);
        let initial = window(40.0, 400.0);
        let image_lut = ModalityLut::default();
        let pr = presentation(Some(lung));
        // An image the state applies to: its window.
        assert_eq!(
            window_for(Some(&pr), false, Some(initial), initial, None, image_lut),
            Some(lung)
        );
        // Not referenced: back to the image's own window.
        assert_eq!(
            window_for(None, false, Some(lung), initial, None, image_lut),
            Some(initial)
        );
        // Referenced, without a window in the state: the image's own.
        assert_eq!(
            window_for(
                Some(&presentation(None)),
                false,
                Some(lung),
                initial,
                None,
                image_lut
            ),
            Some(initial)
        );
        // The user's window always wins.
        assert_eq!(
            window_for(Some(&pr), true, Some(initial), initial, None, image_lut),
            None
        );
        assert_eq!(
            window_for(None, true, Some(lung), initial, None, image_lut),
            None
        );
        // Already the right window: nothing to write.
        assert_eq!(
            window_for(Some(&pr), false, Some(lung), initial, None, image_lut),
            None
        );
        assert_eq!(
            window_for(None, false, Some(initial), initial, None, image_lut),
            None
        );
        // No window yet (just reset): the state's.
        assert_eq!(
            window_for(Some(&pr), false, None, initial, None, image_lut),
            Some(lung)
        );
        // The state's own rescale: its window on the image's values.
        let pr_lut = ModalityLut {
            slope: 1.0,
            intercept: -1024.0,
        };
        let raw = ModalityLut {
            slope: 1.0,
            intercept: 0.0,
        };
        assert_eq!(
            window_for(Some(&pr), false, None, initial, Some(pr_lut), raw),
            Some(window(424.0, 1500.0))
        );
        assert!(!window_not_rescaled(Some(&pr), Some(pr_lut), raw));
        // A decreasing relation: the state's window as given, and a notice.
        let reversed = ModalityLut {
            slope: -1.0,
            intercept: 0.0,
        };
        assert_eq!(
            window_for(Some(&pr), false, None, initial, Some(reversed), raw),
            Some(lung)
        );
        assert!(window_not_rescaled(Some(&pr), Some(reversed), raw));
        assert!(!window_not_rescaled(None, Some(reversed), raw));
        assert!(!window_not_rescaled(
            Some(&presentation(None)),
            Some(reversed),
            raw
        ));
    }
}
