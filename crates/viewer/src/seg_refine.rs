//! « Affiner » (BF-30, EF-30.5): islands, holes, margin and smoothing of
//! the active segment of an editable layer. Pure rules first (what is
//! refused and why, the operation each tool asks, what the status says),
//! tested natively; then the work: the segment's box is cropped on this
//! thread (`SegmentationState::morph_job`), computed by `core::seg::morph`
//! in a worker of its own (`decode_worker::refine_off_thread`, whatever its
//! size: the morphology is linked into the worker's module only, and
//! without workers the tool is refused), and its edit applied as one entry
//! of the history unless a slice of its box was written meanwhile
//! (`SegmentationState::finish_morph`).

use leptos::prelude::*;
use oxideviewer_core::seg::{HoleMode, MorphOp, MorphRules, MorphSummary, Segment, VoxelBox};

use crate::decode_worker::MorphFailure;
use crate::i18n::{Lang, decimal_in, translate};
use crate::segment_metrics::number_text;
use crate::segmentation::SegmentationState;

/// Largest box sent to a worker, in voxels: 64 Mi. One byte each crosses,
/// about eleven are needed there for the distances (~700 MiB), within what
/// a worker gets on a tablet (iPad Safari).
pub const MAX_BOX_VOXELS: usize = 64 << 20;

/// Smallest radius of a margin or a smoothing (mm); the largest is
/// `core::seg::morph::MAX_RADIUS_MM`.
pub const MIN_RADIUS_MM: f64 = 0.1;

/// The four tools of the group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefineTool {
    Islands,
    Holes,
    Margin,
    Smooth,
}

impl RefineTool {
    /// The tool asking `op`.
    pub fn of(op: &MorphOp) -> RefineTool {
        match op {
            MorphOp::KeepLargestIsland | MorphOp::RemoveIslandsUnder { .. } => RefineTool::Islands,
            MorphOp::FillHoles(_) => RefineTool::Holes,
            MorphOp::Grow { .. } | MorphOp::Shrink { .. } => RefineTool::Margin,
            MorphOp::Smooth { .. } => RefineTool::Smooth,
        }
    }
}

/// The settings of the group, kept for the workspace.
#[derive(Debug, Clone, Copy)]
pub struct RefineSettings {
    /// « Garder le plus grand » (else « Retirer ceux de moins de … »).
    pub keep_largest: RwSignal<bool>,
    /// Volume under which an island is removed (mm³).
    pub islands_mm3: RwSignal<f64>,
    /// Holes filled in 3D (else per slice).
    pub holes_3d: RwSignal<bool>,
    /// Margin in mm: positive grows, negative shrinks.
    pub margin_mm: RwSignal<f64>,
    /// Radius of the smoothing (mm).
    pub smooth_mm: RwSignal<f64>,
    /// Whether the segment may take other (unlocked, shown) segments, not
    /// only the background.
    pub overwrite: RwSignal<bool>,
}

impl RefineSettings {
    pub fn new() -> RefineSettings {
        RefineSettings {
            keep_largest: RwSignal::new(true),
            islands_mm3: RwSignal::new(50.0),
            holes_3d: RwSignal::new(false),
            margin_mm: RwSignal::new(2.0),
            smooth_mm: RwSignal::new(2.0),
            overwrite: RwSignal::new(false),
        }
    }
}

impl Default for RefineSettings {
    fn default() -> Self {
        RefineSettings::new()
    }
}

/// Why a refinement cannot be made or applied (French source, translated
/// by [`RefineError::text`]).
#[derive(Debug, Clone, PartialEq)]
pub enum RefineError {
    /// Refused before anything is computed: the reason.
    Refused(&'static str),
    /// The box is larger than [`MAX_BOX_VOXELS`].
    TooLarge { voxels: usize },
    /// The worker did not give a result.
    Worker(MorphFailure),
    /// A slice of the box was written while the worker computed: dropped.
    Stale,
    /// The result would leave the segment empty: not applied.
    WouldEmpty,
    /// The layer left its series meanwhile.
    Gone,
    /// A segment the result may take was locked or hidden meanwhile.
    ProtectedMeanwhile,
    /// A stroke is in progress: its history entry would mix with it.
    StrokeInProgress,
}

/// A refinement sent to a worker: what its result is checked against when
/// it comes back.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingMorph {
    /// The box sent.
    pub region: VoxelBox,
    /// A `next_stamp` taken once the box was cropped: a slice of the box
    /// stamped after it was written meanwhile.
    pub mark: u64,
    /// The segment refined.
    pub active: u8,
    /// Its voxels when sent (all in the box).
    pub segment_voxels: u64,
    /// The painting rules the worker followed: a label they let it take
    /// and that is protected now makes the result stale.
    pub rules: MorphRules,
}

/// Why the tools cannot act on the active segment `active` of a layer, or
/// `None` when they can (decision 12).
pub fn refusal(
    read_only: bool,
    shown: bool,
    active: u8,
    segments: &[Segment],
) -> Option<&'static str> {
    if read_only {
        return Some("la couche est en lecture seule");
    }
    if !shown {
        return Some("la couche est masquée");
    }
    let segment = segments.iter().find(|s| s.number == active && active != 0);
    match segment {
        None => Some("aucun segment actif"),
        Some(s) if s.locked => Some("le segment actif est verrouillé"),
        Some(s) if !s.visible => Some("le segment actif est masqué"),
        Some(_) => None,
    }
}

/// The operation of « Îlots ».
pub fn islands_op(keep_largest: bool, mm3: f64) -> Result<MorphOp, RefineError> {
    if keep_largest {
        return Ok(MorphOp::KeepLargestIsland);
    }
    if mm3.is_nan() {
        return Err(RefineError::Refused(MISSING));
    }
    if mm3.is_finite() && mm3 >= 0.0 {
        Ok(MorphOp::RemoveIslandsUnder { mm3 })
    } else {
        Err(RefineError::Refused("volume négatif ou invalide"))
    }
}

/// The operation of « Trous ».
pub fn holes_op(volume: bool) -> MorphOp {
    MorphOp::FillHoles(if volume {
        HoleMode::Volume
    } else {
        HoleMode::PerSlice
    })
}

fn radius_ok(mm: f64) -> bool {
    mm.is_finite() && (MIN_RADIUS_MM..=oxideviewer_core::seg::morph::MAX_RADIUS_MM).contains(&mm)
}

const RADIUS: &str = "rayon hors de 0,1 à 50 mm";
const MISSING: &str = "valeur manquante ou illisible";

/// The number typed in a field; NaN when it is empty or unreadable (the
/// tool then says so, never using the value typed before).
pub fn field_value(text: &str) -> f64 {
    text.trim().parse().unwrap_or(f64::NAN)
}

/// The operation of « Marge »: `mm > 0` grows, `mm < 0` shrinks.
pub fn margin_op(mm: f64) -> Result<MorphOp, RefineError> {
    match mm {
        mm if mm.is_nan() => Err(RefineError::Refused(MISSING)),
        mm if radius_ok(mm) => Ok(MorphOp::Grow { mm }),
        mm if radius_ok(-mm) => Ok(MorphOp::Shrink { mm: -mm }),
        _ => Err(RefineError::Refused(RADIUS)),
    }
}

/// The operation of « Lisser ».
pub fn smooth_op(mm: f64) -> Result<MorphOp, RefineError> {
    if mm.is_nan() {
        Err(RefineError::Refused(MISSING))
    } else if radius_ok(mm) {
        Ok(MorphOp::Smooth { mm })
    } else {
        Err(RefineError::Refused(RADIUS))
    }
}

/// Whether a box is too large to send to a worker.
pub fn too_large(region: &VoxelBox) -> bool {
    region
        .size
        .iter()
        .try_fold(1usize, |n, &s| n.checked_mul(s))
        .is_none_or(|n| n > MAX_BOX_VOXELS)
}

/// What a worker's refusal (the name of a `MorphError`) means.
fn worker_refusal(code: &str) -> &'static str {
    match code {
        "Background" => "aucun segment actif",
        "Protected" => "le segment actif est verrouillé ou masqué",
        "Radius" => RADIUS,
        "Volume" => "volume négatif ou invalide",
        "Spacing" => "la géométrie de la série ne s'y prête pas",
        _ => "zone de calcul invalide",
    }
}

impl RefineError {
    /// The status line saying it.
    pub fn text(&self, lang: Lang) -> String {
        let refused =
            |why: String| translate(lang, "Affinage impossible : {e}").replace("{e}", &why);
        match self {
            RefineError::Refused(why) => refused(translate(lang, why).to_owned()),
            RefineError::TooLarge { voxels } => refused(
                translate(
                    lang,
                    "la zone de calcul est trop grande ({n} Mi voxels ; {max} Mi au plus)",
                )
                .replace("{n}", &voxels.div_ceil(1 << 20).to_string())
                .replace("{max}", &(MAX_BOX_VOXELS >> 20).to_string()),
            ),
            RefineError::Worker(MorphFailure::NoWorker) => refused(
                translate(
                    lang,
                    "les outils d'affinage s'exécutent dans un worker, indisponible ici",
                )
                .to_owned(),
            ),
            RefineError::Worker(MorphFailure::Died) => refused(
                translate(lang, "le calcul s'est interrompu (mémoire insuffisante ?)").to_owned(),
            ),
            RefineError::Worker(MorphFailure::Unreadable) => {
                refused(translate(lang, "résultat du calcul illisible").to_owned())
            }
            RefineError::Worker(MorphFailure::Refused(code)) => {
                refused(translate(lang, worker_refusal(code)).to_owned())
            }
            RefineError::Stale => translate(
                lang,
                "Résultat abandonné : le segment a changé pendant le calcul.",
            )
            .to_owned(),
            RefineError::WouldEmpty => translate(
                lang,
                "Rien n'a été changé : le résultat viderait le segment.",
            )
            .to_owned(),
            RefineError::ProtectedMeanwhile => translate(
                lang,
                "Résultat abandonné : un segment a été verrouillé ou masqué pendant le calcul.",
            )
            .to_owned(),
            RefineError::StrokeInProgress => translate(
                lang,
                "Résultat abandonné : un trait était en cours ; relancer l'outil.",
            )
            .to_owned(),
            RefineError::Gone => {
                translate(lang, "Résultat abandonné : la couche a été retirée.").to_owned()
            }
        }
    }
}

/// What the status says once `op` is applied: « 2 îlots retirés
/// (184 mm³) ».
pub fn status_text(op: &MorphOp, summary: &MorphSummary, lang: Lang) -> String {
    let mm3 = |v: f64| number_text(v, 0, true, lang);
    let mm = |v: f64| decimal_in(&format!("{v}"), lang);
    let (added, removed) = (summary.added, summary.removed);
    let n = summary.regions;
    let text = |key: &'static str| translate(lang, key);
    match *op {
        MorphOp::KeepLargestIsland | MorphOp::RemoveIslandsUnder { .. } => match n {
            0 => text("Aucun îlot à retirer.").to_owned(),
            1 => text("1 îlot retiré ({v} mm³)").replace("{v}", &mm3(removed.mm3)),
            _ => text("{n} îlots retirés ({v} mm³)")
                .replace("{n}", &n.to_string())
                .replace("{v}", &mm3(removed.mm3)),
        },
        MorphOp::FillHoles(_) => match n {
            0 => text("Aucun trou à remplir.").to_owned(),
            1 => text("1 trou rempli ({v} mm³)").replace("{v}", &mm3(added.mm3)),
            _ => text("{n} trous remplis ({v} mm³)")
                .replace("{n}", &n.to_string())
                .replace("{v}", &mm3(added.mm3)),
        },
        _ if added.voxels == 0 && removed.voxels == 0 => text("Aucun changement.").to_owned(),
        MorphOp::Grow { mm: r } => text("Marge +{r} mm : {v} mm³ ajoutés")
            .replace("{r}", &mm(r))
            .replace("{v}", &mm3(added.mm3)),
        MorphOp::Shrink { mm: r } => text("Marge −{r} mm : {v} mm³ retirés")
            .replace("{r}", &mm(r))
            .replace("{v}", &mm3(removed.mm3)),
        MorphOp::Smooth { mm: r } => text("Lissage {r} mm : +{a} mm³, −{b} mm³")
            .replace("{r}", &mm(r))
            .replace("{a}", &mm3(added.mm3))
            .replace("{b}", &mm3(removed.mm3)),
    }
}

/// Runs `op` on the active segment of `seg`: its box goes to a worker, and
/// the edit coming back is applied as one entry of the history.
/// `still_there`: whether the layer is still on its series when the result
/// comes back.
pub async fn refine(
    seg: SegmentationState,
    spacing: oxideviewer_core::seg::GridSpacing,
    op: MorphOp,
    overwrite: bool,
    still_there: impl Fn() -> bool,
) -> Result<MorphSummary, RefineError> {
    let (job, pending) = seg.morph_job(op, overwrite, &spacing)?;
    seg.refining().try_set(Some(RefineTool::of(&op)));
    let reply = crate::decode_worker::refine_off_thread(job).await;
    seg.refining().try_set(None);
    if !still_there() {
        return Err(RefineError::Gone);
    }
    seg.finish_morph(pending, reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_worker::MorphJob;
    use oxideviewer_core::seg::{GridSpacing, MorphOutcome, MultiSliceEdit, Volume};

    /// What the worker does with a job, the edit crossing as flat arrays.
    fn worker(job: &MorphJob) -> Result<MorphOutcome, MorphFailure> {
        oxideviewer_core::seg::morph::run(&job.input, &job.spacing, &job.rules, &job.op)
            .map(|out| MorphOutcome {
                edit: MultiSliceEdit::from_parts(out.edit.into_parts()).unwrap(),
                summary: out.summary,
            })
            .map_err(|e| MorphFailure::Refused(format!("{e:?}")))
    }

    /// A layer of 20 × 20 × 6 at 1 × 1 × 2 mm: segment 1 is a 4 × 4 × 2
    /// block (slices 1–2) and a 1-voxel island on slice 4; segment 2 a
    /// voxel apart.
    fn layer() -> (SegmentationState, GridSpacing) {
        let seg = SegmentationState::new(20, 20, 6);
        seg.segments().update(|s| s.push(Segment::new(2)));
        seg.begin_stroke(1);
        seg.edit(|map| {
            for k in 1..3 {
                for r in 5..9 {
                    for c in 5..9 {
                        map.set(c, r, k, 1);
                    }
                }
            }
            map.set(15, 15, 4, 1);
            map.set(0, 0, 0, 2);
            33
        });
        seg.end_stroke();
        (seg, GridSpacing::uniform(1.0, 1.0, 2.0, 6))
    }

    fn count(seg: &SegmentationState, label: u8) -> usize {
        seg.with_labelmap(|m| m.count(label))
    }

    #[test]
    fn refused_on_locked_hidden_or_read_only() {
        let mut segments = vec![Segment::new(1), Segment::new(2), Segment::new(3)];
        segments[1].locked = true;
        segments[2].visible = false;
        assert_eq!(refusal(false, true, 1, &segments), None);
        assert_eq!(
            refusal(false, true, 2, &segments),
            Some("le segment actif est verrouillé")
        );
        assert_eq!(
            refusal(false, true, 3, &segments),
            Some("le segment actif est masqué")
        );
        assert_eq!(
            refusal(true, true, 1, &segments),
            Some("la couche est en lecture seule")
        );
        assert_eq!(
            refusal(false, false, 1, &segments),
            Some("la couche est masquée")
        );
        assert_eq!(
            refusal(false, true, 0, &segments),
            Some("aucun segment actif")
        );
        assert_eq!(
            refusal(false, true, 9, &segments),
            Some("aucun segment actif")
        );

        // On a layer: nothing is cropped, nothing sent.
        let (seg, spacing) = layer();
        seg.update_segment(1, |s| s.locked = true);
        assert_eq!(
            seg.morph_job(MorphOp::KeepLargestIsland, false, &spacing)
                .err(),
            Some(RefineError::Refused("le segment actif est verrouillé"))
        );
        seg.update_segment(1, |s| {
            s.locked = false;
            s.visible = false;
        });
        assert_eq!(
            seg.morph_job(MorphOp::KeepLargestIsland, false, &spacing)
                .err(),
            Some(RefineError::Refused("le segment actif est masqué"))
        );
        seg.update_segment(1, |s| s.visible = true);
        seg.read_only().set(true);
        assert_eq!(
            seg.morph_job(MorphOp::KeepLargestIsland, false, &spacing)
                .err(),
            Some(RefineError::Refused("la couche est en lecture seule"))
        );
        seg.read_only().set(false);
        seg.active().set(3);
        assert_eq!(
            seg.morph_job(MorphOp::KeepLargestIsland, false, &spacing)
                .err(),
            Some(RefineError::Refused("aucun segment actif"))
        );
        // A segment without voxel.
        seg.add_segment();
        assert_eq!(
            seg.morph_job(MorphOp::KeepLargestIsland, false, &spacing)
                .err(),
            Some(RefineError::Refused("le segment actif est vide"))
        );
        // Options out of range.
        assert_eq!(margin_op(0.0), Err(RefineError::Refused(RADIUS)));
        assert_eq!(margin_op(-50.5), Err(RefineError::Refused(RADIUS)));
        assert_eq!(margin_op(-2.0), Ok(MorphOp::Shrink { mm: 2.0 }));
        assert_eq!(margin_op(0.1), Ok(MorphOp::Grow { mm: 0.1 }));
        assert_eq!(smooth_op(0.05), Err(RefineError::Refused(RADIUS)));
        assert_eq!(smooth_op(50.0), Ok(MorphOp::Smooth { mm: 50.0 }));
        assert!(islands_op(false, -1.0).is_err());
        // A cleared or unreadable field.
        assert!(field_value("").is_nan() && field_value("abc").is_nan());
        assert_eq!(field_value("2.5"), 2.5);
        for op in [
            margin_op(f64::NAN),
            smooth_op(f64::NAN),
            islands_op(false, f64::NAN),
        ] {
            assert_eq!(op, Err(RefineError::Refused(MISSING)));
        }
        assert_eq!(islands_op(true, -1.0), Ok(MorphOp::KeepLargestIsland));
        assert_eq!(holes_op(true), MorphOp::FillHoles(HoleMode::Volume));
        assert_eq!(
            RefineError::Refused("le segment actif est verrouillé").text(Lang::En),
            "Cannot refine: the active segment is locked"
        );
    }

    #[test]
    fn every_box_goes_to_the_worker() {
        // A small box and a large one (past the 512 Ki voxels the plan
        // kept on this thread) both become a job: nothing runs here.
        let (seg, spacing) = layer();
        let (job, pending) = seg
            .morph_job(MorphOp::KeepLargestIsland, false, &spacing)
            .unwrap();
        assert_eq!(job.input.region.start, [5, 5, 1]);
        assert_eq!(job.input.region.size, [11, 11, 4]);
        assert_eq!(job.input.labels.len(), 11 * 11 * 4);
        assert_eq!(job.spacing.positions, [2.0, 4.0, 6.0, 8.0]);
        assert_eq!(job.rules.active, 1);
        assert!(!job.rules.overwrite);
        assert_eq!(pending.region, job.input.region);
        assert_eq!(count(&seg, 1), 33);

        let big = SegmentationState::new(128, 128, 64);
        big.begin_stroke(0);
        big.edit(|map| {
            for k in 0..64 {
                for r in 0..128 {
                    for c in 0..128 {
                        map.set(c, r, k, 1);
                    }
                }
            }
            1
        });
        big.end_stroke();
        let spacing = GridSpacing::uniform(0.7, 0.7, 2.5, 64);
        let (job, _) = big
            .morph_job(MorphOp::Grow { mm: 5.0 }, true, &spacing)
            .unwrap();
        assert_eq!(job.input.labels.len(), 128 * 128 * 64);
        assert!(job.rules.overwrite);
        assert_eq!(job.op, MorphOp::Grow { mm: 5.0 });

        // Only a box past what a worker can take is refused.
        let region = |size: [usize; 3]| VoxelBox {
            grid: size,
            start: [0; 3],
            size,
        };
        assert!(!too_large(&region([512, 512, 256])));
        assert!(too_large(&region([512, 512, 257])));
        assert!(too_large(&region([usize::MAX, 2, 1])));
        assert_eq!(
            RefineError::TooLarge {
                voxels: (64 << 20) + 1
            }
            .text(Lang::Fr),
            "Affinage impossible : la zone de calcul est trop grande (65 Mi voxels ; 64 Mi au plus)"
        );
    }

    #[test]
    fn refused_without_workers() {
        let (seg, spacing) = layer();
        let before = seg.with_labelmap(Clone::clone);
        let (_, pending) = seg
            .morph_job(MorphOp::KeepLargestIsland, false, &spacing)
            .unwrap();
        for failure in [MorphFailure::NoWorker, MorphFailure::Died] {
            let error = seg
                .finish_morph(pending.clone(), Err(failure.clone()))
                .unwrap_err();
            assert_eq!(error, RefineError::Worker(failure));
            assert!(seg.with_labelmap(|m| *m == before));
        }
        // Nothing was recorded: one undo takes back the first stroke (its
        // slice 1).
        seg.undo();
        assert_eq!(
            seg.with_labelmap(|m| (m.slice_labelled(1), m.slice_labelled(2))),
            (0, 16)
        );
        assert_eq!(
            RefineError::Worker(MorphFailure::NoWorker).text(Lang::Fr),
            "Affinage impossible : les outils d'affinage s'exécutent dans un worker, indisponible ici"
        );
        assert_eq!(
            RefineError::Worker(MorphFailure::Refused("Spacing".into())).text(Lang::En),
            "Cannot refine: the series' geometry does not allow it"
        );
    }

    #[test]
    fn stale_result_is_dropped() {
        let (seg, spacing) = layer();
        let (job, pending) = seg
            .morph_job(MorphOp::KeepLargestIsland, false, &spacing)
            .unwrap();
        let reply = worker(&job);
        // A stroke on a slice of the box (slice 3, empty before) while the
        // worker computes: the result is dropped, the stroke stays.
        seg.begin_stroke(3);
        seg.edit(|map| {
            map.set(6, 6, 3, 1);
            1
        });
        seg.end_stroke();
        assert_eq!(seg.finish_morph(pending, reply), Err(RefineError::Stale));
        assert_eq!(count(&seg, 1), 34);
        assert_eq!(seg.with_labelmap(|m| m.get(15, 15, 4)), 1);
        assert_eq!(
            RefineError::Stale.text(Lang::Fr),
            "Résultat abandonné : le segment a changé pendant le calcul."
        );

        // A write outside the box's slices does not hold it back; applied,
        // it is one entry of the history.
        let (job, pending) = seg
            .morph_job(MorphOp::KeepLargestIsland, false, &spacing)
            .unwrap();
        assert_eq!(job.input.region.size[2], 4);
        let reply = worker(&job);
        seg.begin_stroke(0);
        seg.edit(|map| {
            map.set(19, 19, 0, 2);
            1
        });
        seg.end_stroke();
        let summary = seg.finish_morph(pending, reply).unwrap();
        assert_eq!(summary.regions, 1);
        assert_eq!(seg.with_labelmap(|m| m.get(15, 15, 4)), 0);
        assert_eq!(count(&seg, 1), 33);
        assert_eq!(count(&seg, 2), 2);
        seg.undo();
        assert_eq!(seg.with_labelmap(|m| m.get(15, 15, 4)), 1);
        assert_eq!(count(&seg, 2), 2, "the stroke before stays");
        seg.redo();
        assert_eq!(count(&seg, 1), 33);

        // A segment locked meanwhile is not written.
        let (job, pending) = seg
            .morph_job(MorphOp::Grow { mm: 1.0 }, false, &spacing)
            .unwrap();
        let reply = worker(&job);
        seg.update_segment(1, |s| s.locked = true);
        assert_eq!(
            seg.finish_morph(pending, reply),
            Err(RefineError::Refused("le segment actif est verrouillé"))
        );
        assert_eq!(count(&seg, 1), 33);
        seg.update_segment(1, |s| s.locked = false);

        // Another segment the result takes, locked or hidden meanwhile
        // (overwriting on): never written over. Segment 2 lies against the
        // block (column 9, rows 5–8, slices 1–2).
        seg.begin_stroke(1);
        seg.edit(|map| {
            for k in 1..3 {
                for r in 5..9 {
                    map.set(9, r, k, 2);
                }
            }
            8
        });
        seg.end_stroke();
        for hide in [false, true] {
            let (job, pending) = seg
                .morph_job(MorphOp::Grow { mm: 1.0 }, true, &spacing)
                .unwrap();
            let reply = worker(&job);
            assert!(reply.as_ref().unwrap().summary.added.voxels > 0);
            seg.update_segment(2, |s| {
                if hide {
                    s.visible = false
                } else {
                    s.locked = true
                }
            });
            assert_eq!(
                seg.finish_morph(pending, reply),
                Err(RefineError::ProtectedMeanwhile)
            );
            assert_eq!(count(&seg, 2), 10, "segment 2 untouched");
            seg.update_segment(2, |s| {
                s.visible = true;
                s.locked = false;
            });
        }
        assert_eq!(
            RefineError::ProtectedMeanwhile.text(Lang::Fr),
            "Résultat abandonné : un segment a été verrouillé ou masqué pendant le calcul."
        );
        // Unlocking one meanwhile holds nothing back.
        seg.update_segment(2, |s| s.locked = true);
        let (job, pending) = seg
            .morph_job(MorphOp::Grow { mm: 1.0 }, true, &spacing)
            .unwrap();
        let reply = worker(&job);
        seg.update_segment(2, |s| s.locked = false);
        assert!(seg.finish_morph(pending, reply).is_ok());
        assert_eq!(count(&seg, 2), 10);
    }

    #[test]
    fn a_result_during_a_stroke_is_dropped() {
        let (seg, spacing) = layer();
        let before = seg.with_labelmap(Clone::clone);
        // A stroke begun on a slice of the box, nothing written yet.
        let (job, pending) = seg
            .morph_job(MorphOp::KeepLargestIsland, false, &spacing)
            .unwrap();
        seg.begin_stroke(2);
        assert_eq!(
            seg.finish_morph(pending, worker(&job)),
            Err(RefineError::StrokeInProgress)
        );
        seg.end_stroke();
        assert!(seg.with_labelmap(|m| *m == before));
        // The same in an MPR plane.
        let (job, pending) = seg
            .morph_job(MorphOp::KeepLargestIsland, false, &spacing)
            .unwrap();
        seg.begin_voxel_stroke();
        assert_eq!(
            seg.finish_morph(pending, worker(&job)),
            Err(RefineError::StrokeInProgress)
        );
        seg.end_voxel_stroke();
        assert!(seg.with_labelmap(|m| *m == before));
        assert_eq!(
            RefineError::StrokeInProgress.text(Lang::Fr),
            "Résultat abandonné : un trait était en cours ; relancer l'outil."
        );
    }

    #[test]
    fn a_result_that_empties_the_segment_is_refused() {
        let (seg, spacing) = layer();
        let before = seg.with_labelmap(Clone::clone);
        let (job, pending) = seg
            .morph_job(MorphOp::RemoveIslandsUnder { mm3: 1000.0 }, false, &spacing)
            .unwrap();
        let reply = worker(&job);
        assert_eq!(
            seg.finish_morph(pending, reply),
            Err(RefineError::WouldEmpty)
        );
        assert!(seg.with_labelmap(|m| *m == before));
        // Under a smaller volume, only the island goes.
        let (job, pending) = seg
            .morph_job(MorphOp::RemoveIslandsUnder { mm3: 10.0 }, false, &spacing)
            .unwrap();
        let summary = seg.finish_morph(pending, worker(&job)).unwrap();
        assert_eq!((summary.regions, summary.removed.voxels), (1, 1));
        assert_eq!(count(&seg, 1), 32);
    }

    #[test]
    fn status_says_what_changed() {
        let volume = |voxels: u64, mm3: f64| Volume { voxels, mm3 };
        let summary = |added: Volume, removed: Volume, regions: usize| MorphSummary {
            added,
            removed,
            regions,
        };
        let none = Volume::default();
        let islands = summary(none, volume(92, 184.0), 2);
        assert_eq!(
            status_text(&MorphOp::KeepLargestIsland, &islands, Lang::Fr),
            "2 îlots retirés (184 mm³)"
        );
        assert_eq!(
            status_text(
                &MorphOp::RemoveIslandsUnder { mm3: 50.0 },
                &islands,
                Lang::En
            ),
            "2 islands removed (184 mm³)"
        );
        assert_eq!(
            status_text(
                &MorphOp::KeepLargestIsland,
                &summary(none, volume(1, 2.4), 1),
                Lang::Fr
            ),
            "1 îlot retiré (2 mm³)"
        );
        assert_eq!(
            status_text(
                &MorphOp::KeepLargestIsland,
                &summary(none, none, 0),
                Lang::Fr
            ),
            "Aucun îlot à retirer."
        );
        let holes = summary(volume(600, 1234.4), none, 3);
        assert_eq!(
            status_text(&holes_op(false), &holes, Lang::Fr),
            "3 trous remplis (1\u{a0}234 mm³)"
        );
        assert_eq!(
            status_text(&holes_op(true), &holes, Lang::En),
            "3 holes filled (1,234 mm³)"
        );
        assert_eq!(
            status_text(&holes_op(true), &summary(none, none, 0), Lang::Fr),
            "Aucun trou à remplir."
        );
        assert_eq!(
            status_text(
                &MorphOp::Grow { mm: 2.5 },
                &summary(volume(10, 560.0), none, 0),
                Lang::Fr
            ),
            "Marge +2,5 mm : 560 mm³ ajoutés"
        );
        assert_eq!(
            status_text(
                &MorphOp::Shrink { mm: 2.0 },
                &summary(none, volume(10, 58.2), 0),
                Lang::En
            ),
            "Margin −2 mm: 58 mm³ removed"
        );
        assert_eq!(
            status_text(
                &MorphOp::Smooth { mm: 3.0 },
                &summary(volume(4, 12.0), volume(9, 30.0), 0),
                Lang::Fr
            ),
            "Lissage 3 mm : +12 mm³, −30 mm³"
        );
        assert_eq!(
            status_text(
                &MorphOp::Smooth { mm: 3.0 },
                &summary(none, none, 0),
                Lang::De
            ),
            translate(Lang::De, "Aucun changement.")
        );
        assert_eq!(
            status_text(
                &MorphOp::Grow { mm: 3.0 },
                &summary(none, none, 0),
                Lang::Fr
            ),
            "Aucun changement."
        );
    }
}
