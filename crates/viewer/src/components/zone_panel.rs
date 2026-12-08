//! Zones of a slide: drawing tools (contour, brush, eraser), the list of
//! zones with their questionnaire, display settings, undo/redo and
//! "Terminer" (ANN + SR to the PACS).

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::questionnaire::Questionnaire;
use oxideviewer_core::zone::Zone;

use crate::components::icons::download_icon;
use crate::components::questionnaire_dialog::QuestionnaireForm;
use crate::components::status_message::StatusMessage;
use crate::components::viewport::Tool;
use crate::i18n::{tr, trf};
use crate::segmentation::SegToolSettings;
use crate::workflows::Workflow;
use crate::zones::ZoneLayerState;

fn to_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn from_hex(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.strip_prefix('#')?;
    let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

#[component]
fn ZoneRow(
    zones: ZoneLayerState,
    zone: Zone,
    /// Opens the questionnaire of a zone, when one is configured.
    #[prop(optional)]
    on_characterize: Option<Callback<String>>,
    /// Questionnaire of the workflow: once its label question is answered,
    /// the answer names the zone, which is no longer typed.
    #[prop(optional)]
    questionnaire: Option<Arc<Questionnaire>>,
) -> impl IntoView {
    let uid = zone.uid.clone();
    let active = zones.active();
    let answers = zones.answers();
    let named = {
        let (zones, uid) = (zones.clone(), uid.clone());
        Memo::new(move |_| {
            questionnaire
                .as_ref()
                .is_some_and(|q| zones.named_by_answers(&uid, q))
        })
    };
    let (z1, z2, z3, z4, z5) = (
        zones.clone(),
        zones.clone(),
        zones.clone(),
        zones.clone(),
        zones,
    );
    let (u0, u1, u2, u3, u4, u5, u6, u7) = (
        uid.clone(),
        uid.clone(),
        uid.clone(),
        uid.clone(),
        uid.clone(),
        uid.clone(),
        uid.clone(),
        uid,
    );
    let empty = zone.geometry.is_empty();
    view! {
        <li
            class="segment-row zone-row"
            class:active=move || active.get().as_deref() == Some(u0.as_str())
            data-testid="zone-row"
            data-empty=empty.to_string()
            on:click=move |_| active.set(Some(u1.clone()))
        >
            <input
                type="color"
                data-testid="zone-color"
                aria-label=move || tr("Couleur de la zone")
                prop:value=to_hex(zone.color)
                on:input=move |ev| {
                    if let Some(rgb) = from_hex(&event_target_value(&ev)) {
                        z1.update_zone(&u2, |z| z.color = rgb);
                    }
                }
            />
            <input
                type="text"
                class="segment-label"
                class:named=move || named.get()
                data-testid="zone-label"
                data-named=move || named.get().to_string()
                aria-label=move || tr("Nom de la zone")
                readonly=move || named.get()
                title=move || named.get().then(|| tr("Nom donné par la caractérisation : modifier la caractérisation pour le changer"))
                prop:value=zone.label.clone()
                on:change=move |ev| {
                    let label = event_target_value(&ev);
                    if !named.get_untracked() && !label.trim().is_empty() {
                        z2.update_zone(&u3, |z| z.label = label.trim().to_owned());
                    }
                }
            />
            {on_characterize.map(|open| {
                let key = u4.clone();
                let answered = Memo::new(move |_| answers.with(|a| a.contains_key(&key)));
                view! {
                    <button
                        class="icon characterize"
                        class:todo=move || !answered.get()
                        data-testid="zone-characterize"
                        data-answered=move || answered.get().to_string()
                        title=move || tr(if answered.get() { "Modifier la caractérisation" } else { "À caractériser" })
                        on:click=move |ev| {
                            ev.stop_propagation();
                            open.run(u4.clone());
                        }
                    >
                        {move || if answered.get() { "✎" } else { "?" }}
                    </button>
                }
            })}
            <button
                class="icon"
                data-testid="zone-visible"
                aria-pressed=zone.visible.to_string()
                title=move || tr(if zone.visible { "Masquer" } else { "Afficher" })
                on:click=move |ev| {
                    ev.stop_propagation();
                    z3.update_zone(&u5, |z| z.visible = !z.visible);
                }
            >
                {if zone.visible { "◉" } else { "○" }}
            </button>
            <button
                class="icon"
                data-testid="zone-lock"
                aria-pressed=zone.locked.to_string()
                title=move || tr(if zone.locked { "Déverrouiller" } else { "Verrouiller" })
                on:click=move |ev| {
                    ev.stop_propagation();
                    z4.update_zone(&u6, |z| z.locked = !z.locked);
                }
            >
                {if zone.locked { "🔒" } else { "🔓" }}
            </button>
            <button
                class="icon"
                data-testid="zone-delete"
                title=move || tr("Supprimer la zone")
                on:click=move |ev| {
                    ev.stop_propagation();
                    z5.remove_zone(&u7);
                }
            >
                "✕"
            </button>
        </li>
    }
}

#[component]
pub fn ZonePanel(
    zones: ZoneLayerState,
    tool: RwSignal<Tool>,
    settings: SegToolSettings,
    /// Workflow followed for slides.
    workflow: Workflow,
    /// Stores the zones (ANN) and, with a questionnaire, the answers (SR).
    on_complete: Callback<()>,
    /// Saves the same files on the user's computer; `None` (`allowDownload`
    /// off, the default): no download button.
    on_download: Option<Callback<()>>,
    status: RwSignal<Option<Result<String, String>>>,
    busy: RwSignal<bool>,
) -> impl IntoView {
    let tool_button = move |testid: &'static str, label: &'static str, t: Tool| {
        view! {
            <button
                data-testid=testid
                class:active=move || tool.get() == t
                aria-pressed=move || (tool.get() == t).to_string()
                on:click=move |_| tool.set(t)
            >
                {move || tr(label)}
            </button>
        }
    };
    let questionnaire: Option<Arc<Questionnaire>> = workflow.questionnaire.clone();
    let has_questionnaire = questionnaire.is_some();
    let row_questionnaire = questionnaire.clone();
    // Zone whose questionnaire is open.
    let characterizing = RwSignal::new(None::<String>);
    let on_characterize =
        has_questionnaire.then(|| Callback::new(move |uid: String| characterizing.set(Some(uid))));
    let radius = settings.radius_px;
    let (list, add, undo, redo) = (zones.clone(), zones.clone(), zones.clone(), zones.clone());
    let (opacity, outline) = (zones.opacity(), zones.outline());
    let can = {
        let zones = zones.clone();
        move || zones.can_undo_redo()
    };
    let has_content = {
        let zones = zones.clone();
        move || zones.has_content()
    };
    let todo = {
        let zones = zones.clone();
        move || {
            let answers = zones.answers().get();
            zones.zones().with(|list| {
                list.iter()
                    .filter(|z| !z.geometry.is_empty() && !answers.contains_key(&z.uid))
                    .count()
            })
        }
    };
    let dialog_zones = zones.clone();
    let download_has_content = has_content.clone();

    view! {
        <section class="segmentation-panel zone-panel" data-testid="zone-panel" aria-label=move || tr("Zones")>
            <h2>{move || tr("Zones")}</h2>
            <div class="seg-tools">
                {tool_button("tool-contour", "Contour", Tool::Contour)}
                {tool_button("tool-brush", "Pinceau", Tool::Brush)}
                {tool_button("tool-eraser", "Gomme", Tool::Eraser)}
            </div>
            {move || {
                let hint = match tool.get() {
                    Tool::Contour => tr("Tracer un contour fermé : il est ajouté à la zone au relâchement (Maj : retirer)."),
                    Tool::Brush | Tool::Eraser => tr("La précision du tracé suit le zoom : zoomer pour un bord plus fin."),
                    _ => return None,
                };
                Some(view! { <p class="hint">{hint}</p> })
            }}
            <label class="setting">
                {move || tr("Rayon (px écran)")}
                <input
                    type="range"
                    data-testid="zone-radius"
                    min="2"
                    max="100"
                    step="1"
                    prop:value=move || radius.get().to_string()
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                            radius.set(v.clamp(2.0, 100.0));
                        }
                    }
                />
                <span class="setting-value">{move || format!("{:.0}", radius.get())}</span>
            </label>
            <ul class="segments">
                {move || {
                    list.zones()
                        .get()
                        .into_iter()
                        .map(|zone| match (on_characterize, row_questionnaire.clone()) {
                            (Some(open), Some(q)) => view! { <ZoneRow zones=list.clone() zone=zone on_characterize=open questionnaire=q /> }.into_any(),
                            (Some(open), None) => view! { <ZoneRow zones=list.clone() zone=zone on_characterize=open /> }.into_any(),
                            (None, _) => view! { <ZoneRow zones=list.clone() zone=zone /> }.into_any(),
                        })
                        .collect_view()
                }}
            </ul>
            <button data-testid="add-zone" on:click=move |_| {
                add.add_zone(tr("Zone {n}"));
                if !matches!(tool.get_untracked(), Tool::Brush | Tool::Contour) {
                    tool.set(Tool::Contour);
                }
            }>
                {move || tr("+ Zone")}
            </button>
            <label class="setting">
                {move || tr("Opacité")}
                <input
                    type="range"
                    data-testid="zone-opacity"
                    min="0"
                    max="1"
                    step="0.05"
                    prop:value=move || opacity.get().to_string()
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                            opacity.set(v);
                        }
                    }
                />
            </label>
            <label class="setting">
                <input
                    type="checkbox"
                    data-testid="zone-outline"
                    prop:checked=move || outline.get()
                    on:change=move |ev| outline.set(event_target_checked(&ev))
                />
                {move || tr("Contour")}
            </label>
            <div class="seg-history">
                <button
                    data-testid="undo"
                    title=move || tr("Annuler (Ctrl+Z)")
                    disabled={
                        let can = can.clone();
                        move || !can().0
                    }
                    on:click=move |_| {
                        undo.undo();
                    }
                >
                    {move || tr("↶ Annuler")}
                </button>
                <button
                    data-testid="redo"
                    title=move || tr("Rétablir (Ctrl+Maj+Z)")
                    disabled=move || !can().1
                    on:click=move |_| {
                        redo.redo();
                    }
                >
                    {move || tr("↷ Rétablir")}
                </button>
            </div>
            {move || {
                let uid = characterizing.get()?;
                let questionnaire = questionnaire.clone()?;
                let zones = dialog_zones.clone();
                let (initial, label) = (
                    zones.answers().with_untracked(|a| a.get(&uid).cloned()).unwrap_or_default(),
                    zones
                        .zones()
                        .with_untracked(|l| l.iter().find(|z| z.uid == uid).map(|z| z.label.clone()))
                        .unwrap_or_default(),
                );
                let on_save = {
                    let questionnaire = questionnaire.clone();
                    Callback::new(move |answers| zones.characterize(&uid, &questionnaire, answers))
                };
                Some(view! {
                    <QuestionnaireForm
                        initial=initial
                        questionnaire=questionnaire
                        title=label
                        aria="Caractérisation de la zone"
                        on_save=on_save
                        on_close=Callback::new(move |()| characterizing.set(None))
                    />
                })
            }}
            {move || (has_questionnaire && todo() > 0).then(|| view! {
                <p class="hint" data-testid="todo-count">
                    {trf("{n} zone(s) à caractériser.", &[("n", todo().to_string())])}
                </p>
            })}
            <button
                class="primary"
                data-testid="complete-zones"
                title=move || tr(if has_questionnaire {
                    "Envoie les zones et les mesures (ANN) et les caractérisations (SR) au PACS"
                } else {
                    "Envoie les zones et les mesures (ANN) au PACS"
                })
                disabled=move || busy.get() || !has_content()
                on:click=move |_| on_complete.run(())
            >
                {move || tr(if busy.get() {
                    "Envoi…"
                } else if has_questionnaire {
                    "Terminer : ANN + SR"
                } else {
                    "Enregistrer les zones (ANN)"
                })}
            </button>
            {on_download.map(|on_download| {
                let has_content = download_has_content.clone();
                view! {
                    <button
                        class="download"
                        data-testid="download-zones"
                        title=move || tr(if has_questionnaire {
                            "Télécharge les zones et les mesures (ANN) et leurs caractérisations (SR) en fichiers DICOM"
                        } else {
                            "Télécharge les zones et les mesures (ANN) en fichier DICOM"
                        })
                        disabled=move || busy.get() || !has_content()
                        on:click=move |_| on_download.run(())
                    >
                        {download_icon()}
                        {move || tr("Télécharger")}
                    </button>
                }
            })}
            <StatusMessage status=status testid="seg-status" />
        </section>
    }
}
