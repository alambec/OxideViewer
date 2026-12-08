//! The « Affiner » group of the segmentation panel (BF-30, EF-30.5):
//! islands, holes, margin and smoothing of the active segment of the edited
//! layer (`seg_refine`). Each button sends the segment's box to a worker;
//! the group is busy until its result is applied, as one entry of the
//! history, and the panel's status says what changed.

use leptos::prelude::*;
use oxideviewer_core::seg::{GridSpacing, MorphOp};

use crate::data::SeriesStore;
use crate::i18n::{lang, tr};
use crate::seg_refine::{
    RefineError, RefineSettings, RefineTool, field_value, holes_op, islands_op, margin_op, refine,
    smooth_op, status_text,
};
use crate::segmentation::SegmentationState;

/// The steps of the series' grid, for distances and volumes in mm.
fn spacing_of(store: &SeriesStore, seg: &SegmentationState) -> GridSpacing {
    match store.stack_untracked().and_then(Result::ok) {
        Some(stack) => {
            let planes: Vec<_> = (0..stack.len()).map(|k| stack.plane(k)).collect();
            GridSpacing::from_planes(&planes)
        }
        None => GridSpacing::uniform(1.0, 1.0, 1.0, seg.dims().2),
    }
}

/// A number input whose value goes into `value` as typed.
fn number_field(
    testid: &'static str,
    label: &'static str,
    value: RwSignal<f64>,
    step: &'static str,
) -> impl IntoView {
    view! {
        <input
            type="number"
            step=step
            data-testid=testid
            aria-label=move || tr(label)
            value=value.get_untracked().to_string()
            on:input=move |ev| value.set(field_value(&event_target_value(&ev)))
        />
    }
}

/// The group, acting on `seg` (the edited layer of `store`, the native
/// series of the active cell).
#[component]
pub fn SegRefineTools(
    store: SeriesStore,
    seg: SegmentationState,
    settings: RefineSettings,
    /// The panel's status line (`seg-status`).
    status: RwSignal<Option<Result<String, String>>>,
) -> impl IntoView {
    let refining = seg.refining();
    let run = Callback::new(move |op: Result<MorphOp, RefineError>| {
        if refining.get_untracked().is_some() {
            return;
        }
        let op = match op {
            Ok(op) => op,
            Err(e) => {
                status.set(Some(Err(e.text(lang()))));
                return;
            }
        };
        status.set(None);
        let spacing = spacing_of(&store, &seg);
        let overwrite = settings.overwrite.get_untracked();
        let still_there = {
            let (store, seg) = (store.clone(), seg.clone());
            move || {
                !store.is_disposed()
                    && store
                        .try_segmentations()
                        .is_some_and(|list| list.contains(&seg))
            }
        };
        let seg = seg.clone();
        leptos::task::spawn_local(async move {
            let result = refine(seg, spacing, op, overwrite, still_there).await;
            let lang = lang();
            status.try_set(Some(
                result
                    .map(|summary| status_text(&op, &summary, lang))
                    .map_err(|e| e.text(lang)),
            ));
        });
    });
    let busy = move || refining.get().is_some();
    let button = move |testid: &'static str,
                       label: &'static str,
                       title: &'static str,
                       tool: RefineTool,
                       op: Callback<(), Result<MorphOp, RefineError>>| {
        view! {
            <button
                type="button"
                data-testid=testid
                title=move || tr(title)
                disabled=busy
                aria-busy=move || (refining.get() == Some(tool)).to_string()
                on:click=move |_| run.run(op.run(()))
            >
                {move || tr(if refining.get() == Some(tool) { "Calcul…" } else { label })}
            </button>
        }
    };
    let RefineSettings {
        keep_largest,
        islands_mm3,
        holes_3d,
        margin_mm,
        smooth_mm,
        overwrite,
    } = settings;
    let help = RwSignal::new(false);
    view! {
        <fieldset class="seg-refine" data-testid="seg-refine" data-busy=move || busy().to_string()>
            <legend>
                {move || tr("Affiner le segment actif")}
                <button
                    type="button"
                    class="seg-refine-help"
                    data-testid="seg-refine-help"
                    title=move || tr("Que font ces outils ?")
                    aria-label=move || tr("Que font ces outils ?")
                    aria-haspopup="dialog"
                    on:click=move |_| help.set(true)
                >
                    "?"
                </button>
            </legend>
            <RefineHelp open=help />
            <div class="seg-refine-row">
                <select
                    data-testid="seg-refine-islands-mode"
                    aria-label=move || tr("Îlots à retirer")
                    on:change=move |ev| keep_largest.set(event_target_value(&ev) == "largest")
                >
                    <option value="largest" selected=keep_largest.get_untracked()>{move || tr("Garder le plus grand")}</option>
                    <option value="under" selected=!keep_largest.get_untracked()>{move || tr("Retirer ceux de moins de…")}</option>
                </select>
                {move || (!keep_largest.get()).then(|| view! {
                    {number_field("seg-refine-islands-mm3", "Volume (mm³)", islands_mm3, "any")}
                    <span class="unit">"mm³"</span>
                })}
                {button(
                    "seg-refine-islands",
                    "Îlots",
                    "Garde la plus grande composante du segment actif, ou retire celles de moins du volume donné",
                    RefineTool::Islands,
                    Callback::new(move |()| islands_op(keep_largest.get_untracked(), islands_mm3.get_untracked())),
                )}
            </div>
            <div class="seg-refine-row">
                <select
                    data-testid="seg-refine-holes-mode"
                    aria-label=move || tr("Trous à remplir")
                    on:change=move |ev| holes_3d.set(event_target_value(&ev) == "volume")
                >
                    <option value="slice" selected=!holes_3d.get_untracked()>{move || tr("par coupe")}</option>
                    <option value="volume" selected=holes_3d.get_untracked()>{move || tr("en 3D")}</option>
                </select>
                {button(
                    "seg-refine-holes",
                    "Remplir les trous",
                    "Remplit les régions que le segment actif entoure, dans chaque coupe ou en 3D",
                    RefineTool::Holes,
                    Callback::new(move |()| Ok(holes_op(holes_3d.get_untracked()))),
                )}
            </div>
            <div class="seg-refine-row">
                {number_field("seg-refine-margin-mm", "Marge (mm)", margin_mm, "0.5")}
                <span class="unit">"mm"</span>
                {button(
                    "seg-refine-margin",
                    "Marge",
                    "Agrandit (+) ou réduit (−) le segment actif de la distance donnée",
                    RefineTool::Margin,
                    Callback::new(move |()| margin_op(margin_mm.get_untracked())),
                )}
            </div>
            <div class="seg-refine-row">
                {number_field("seg-refine-smooth-mm", "Rayon de lissage (mm)", smooth_mm, "0.5")}
                <span class="unit">"mm"</span>
                {button(
                    "seg-refine-smooth",
                    "Lisser",
                    "Fermeture puis ouverture de ce rayon : comble les creux, retire les fuites plus étroites que deux rayons",
                    RefineTool::Smooth,
                    Callback::new(move |()| smooth_op(smooth_mm.get_untracked())),
                )}
            </div>
            <label class="setting" title=move || tr("Sans cette case, seul le fond est pris ; jamais un segment verrouillé ou masqué")>
                <input
                    type="checkbox"
                    data-testid="seg-refine-overwrite"
                    prop:checked=move || overwrite.get()
                    on:change=move |ev| overwrite.set(event_target_checked(&ev))
                />
                {move || tr("Écraser les autres segments")}
            </label>
            <p class="hint">{move || tr("Voisinage 6-connexe (par les faces) ; distances en mm.")}</p>
        </fieldset>
    }
}

/// The « ? » of the group: what each tool does, its modes and what it never
/// touches. Escape, a click outside or « Fermer » closes it.
#[component]
fn RefineHelp(open: RwSignal<bool>) -> impl IntoView {
    let close = move || open.set(false);
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if open.get_untracked() && ev.key() == "Escape" {
            ev.prevent_default();
            ev.stop_propagation();
            close();
        }
    });
    on_cleanup(move || keys.remove());
    // The dialog itself takes the focus, so that it opens at its top (a
    // focused « Fermer » would scroll it to its end).
    let dialog_ref = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(dialog) = dialog_ref.get() {
            let _ = dialog.focus();
        }
    });
    move || {
        open.get().then(|| {
            view! {
                <div class="modal-backdrop" data-testid="seg-refine-help-backdrop" on:click=move |_| close()>
                    <div
                        class="modal seg-refine-help-dialog"
                        role="dialog"
                        aria-modal="true"
                        aria-label=move || tr("Affiner le segment actif")
                        data-testid="seg-refine-help-dialog"
                        tabindex="-1"
                        node_ref=dialog_ref
                        on:click=|ev| ev.stop_propagation()
                    >
                        <h3>{move || tr("Affiner le segment actif")}</h3>
                        <p>
                            {move || tr("Ces outils corrigent la forme du segment actif, celui choisi dans la légende, et de lui seul : les retouches habituelles d'une segmentation automatique. Chaque opération s'annule en une seule étape.")}
                        </p>
                        <h4>{move || tr("Îlots")}</h4>
                        <p>
                            {move || tr("Un îlot est un morceau du segment détaché du reste : des voxels qui ne le touchent par aucune face.")}
                        </p>
                        <ul>
                            <li>
                                <strong>{move || tr("Garder le plus grand")}</strong>
                                " — "
                                {move || tr("ne conserve que le plus gros morceau et retire tous les autres.")}
                            </li>
                            <li>
                                <strong>{move || tr("Retirer ceux de moins de…")}</strong>
                                " — "
                                {move || tr("retire seulement les morceaux plus petits que le volume donné, en mm³ (des taches parasites, par exemple), et garde les autres.")}
                            </li>
                        </ul>
                        <h4>{move || tr("Remplir les trous")}</h4>
                        <ul>
                            <li>
                                <strong>{move || tr("par coupe")}</strong>
                                " — "
                                {move || tr("dans chaque coupe, toute zone de fond que le segment entoure complètement, sans toucher le bord de l'image, est remplie : un anneau devient un disque, et un tube creux est rempli même s'il est ouvert à ses extrémités.")}
                            </li>
                            <li>
                                <strong>{move || tr("en 3D")}</strong>
                                " — "
                                {move || tr("seules les cavités fermées dans toutes les directions sont remplies : l'intérieur d'un tube ouvert à ses extrémités reste vide.")}
                            </li>
                        </ul>
                        <h4>{move || tr("Marge")}</h4>
                        <p>
                            {move || tr("Agrandit le segment de la distance donnée en mm (valeur positive) ou le réduit (valeur négative), dans les trois directions.")}
                        </p>
                        <h4>{move || tr("Lisser")}</h4>
                        <p>
                            {move || tr("Ferme puis ouvre le segment avec une boule de ce rayon : comble les creux et les fentes étroites, puis retire les fuites et les excroissances plus étroites que deux rayons.")}
                        </p>
                        <h4>{move || tr("Écraser les autres segments")}</h4>
                        <p>
                            {move || tr("Sans cette case, les outils ne prennent que du fond : un voxel d'un autre segment lui reste. Cochée, ils peuvent prendre les voxels des autres segments. Un segment verrouillé ou masqué n'est jamais modifié, et un résultat qui viderait le segment est abandonné.")}
                        </p>
                        <h4>{move || tr("Voisinage et distances")}</h4>
                        <p>
                            {move || tr("Deux voxels se touchent quand ils partagent une face (6-connexité) : un voxel relié au reste seulement par une arête ou un coin forme un îlot à part. Distances et volumes tiennent compte de la taille réelle des voxels.")}
                        </p>
                        <div class="modal-actions">
                            <button
                                type="button"
                                data-testid="seg-refine-help-close"
                                on:click=move |_| close()
                            >
                                {move || tr("Fermer")}
                            </button>
                        </div>
                    </div>
                </div>
            }
        })
    }
}
