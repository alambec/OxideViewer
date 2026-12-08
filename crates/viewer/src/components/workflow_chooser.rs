//! The « Workflow » tab: choice of the workflow (free or a questionnaire),
//! import of a `characteristicOptionsList` file, then the followed workflow
//! with the way back to the choice. The tools of the « Segmentation » tab are
//! only shown once a workflow is started.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::status_message::StatusMessage;
use crate::i18n::{tr, trf};
use crate::workflows::{self, Workflow};

/// Name of a workflow in the interface.
pub fn workflow_name(workflow: &Workflow) -> String {
    if workflow.is_free() {
        tr("Segmentation libre (sans questionnaire)").into()
    } else {
        workflow.name.clone()
    }
}

/// What a workflow says of Lung-RADS under its summary: that a category is
/// proposed for each nodule, or why its `lungRads` was refused (it goes on
/// without Lung-RADS).
fn lung_rads_line(workflow: &Workflow) -> Option<AnyView> {
    if let Some(e) = workflow.lung_rads_warning.clone() {
        return Some(
            view! {
                <p class="seg-status error" data-testid="workflow-lung-rads-warning" role="status">
                    {move || trf("Lung-RADS désactivé pour ce workflow : {e}", &[("e", e.clone())])}
                </p>
            }
            .into_any(),
        );
    }
    workflow.lung_rads.as_ref()?;
    Some(
        view! {
            <p class="hint" data-testid="workflow-lung-rads">
                {move || tr("Catégorie Lung-RADS v2022 proposée pour chaque nodule.")}
            </p>
        }
        .into_any(),
    )
}

/// What following a workflow produces, shown under its name.
fn workflow_summary(workflow: &Workflow, slide: bool) -> String {
    // The workflow's own description, as written, in every language.
    if let Some(description) = &workflow.description {
        return description.clone();
    }
    match (&workflow.questionnaire, slide) {
        (Some(q), false) => trf(
            "{n} question(s) par segment, enregistrées en SR avec la SEG.",
            &[("n", q.questions.len().to_string())],
        ),
        (Some(q), true) => trf(
            "{n} question(s) par zone, enregistrées en SR avec les annotations (ANN).",
            &[("n", q.questions.len().to_string())],
        ),
        (None, false) => tr("Segments nommés librement, exportés en SEG.").into(),
        (None, true) => tr("Zones nommées librement, enregistrées en annotations (ANN).").into(),
    }
}

/// Reads the file chosen in a file input as text, with its name.
async fn read_file(input: web_sys::HtmlInputElement) -> Result<(String, String), String> {
    let file = input
        .files()
        .and_then(|files| files.get(0))
        .ok_or("aucun fichier choisi")?;
    let text = wasm_bindgen_futures::JsFuture::from(file.text())
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok((file.name(), text.as_string().unwrap_or_default()))
}

#[component]
pub fn WorkflowChooser(
    /// Workflows offered; imported ones are added to it.
    workflows: RwSignal<Vec<Workflow>>,
    /// Starts the segmentation with the chosen workflow.
    on_start: Callback<Workflow>,
    /// The active series is a slide: only the workflows for slides are
    /// offered (`Workflow::applies_to`).
    #[prop(optional, into)]
    slide: Signal<bool>,
    /// Modality of the active series: only the workflows for it are
    /// offered; empty when unknown.
    #[prop(optional, into)]
    modality: Signal<String>,
    /// Shown above the choice, e.g. why the followed workflow is left.
    #[prop(optional, into)]
    notice: Signal<Option<String>>,
) -> impl IntoView {
    // Workflows offered for the kind and modality of the active series.
    let shown =
        move || workflows.with(|list| modality.with(|m| workflows::offered(list, slide.get(), m)));
    let selected = RwSignal::new(
        workflows
            .with_untracked(|list| {
                modality.with_untracked(|m| {
                    workflows::offered(list, slide.get_untracked(), m)
                        .first()
                        .map(|w| w.id.clone())
                })
            })
            .unwrap_or_default(),
    );
    // The selected workflow, or the first offered one when the selection is
    // not offered for the active series (another modality).
    let chosen = move || {
        let id = selected.get();
        let shown = shown();
        let first = shown.first().cloned();
        shown.into_iter().find(|w| w.id == id).or(first)
    };
    let chosen_id = move || chosen().map(|w| w.id).unwrap_or_default();
    let status = RwSignal::new(None::<Result<String, String>>);
    let on_import = move |ev: leptos::ev::Event| {
        let Some(input) = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
        else {
            return;
        };
        leptos::task::spawn_local(async move {
            let result = read_file(input.clone())
                .await
                .and_then(|(name, text)| workflows::parse_import(&name, &text));
            // The same file can be chosen again after a fix.
            input.set_value("");
            match result {
                Ok(imported) => {
                    let first = imported.first().map(|w| w.id.clone());
                    let count = imported.len();
                    workflows.update(|list| workflows::merge(list, imported));
                    workflows.with_untracked(|list| workflows::save_imported(list));
                    if let Some(id) = first {
                        selected.set(id);
                    }
                    status.set(Some(Ok(trf(
                        "{n} workflow(s) importé(s).",
                        &[("n", count.to_string())],
                    ))));
                }
                Err(e) => status.set(Some(Err(trf("Import impossible : {e}", &[("e", e)])))),
            }
        });
    };
    let remove = move |_| {
        let id = untrack(chosen_id);
        workflows.update(|list| list.retain(|w| w.id != id || !w.is_imported()));
        workflows.with_untracked(|list| {
            workflows::save_imported(list);
            let offered =
                modality.with_untracked(|m| workflows::offered(list, slide.get_untracked(), m));
            if let Some(first) = offered.first() {
                selected.set(first.id.clone());
            }
        });
        status.set(None);
    };

    view! {
        <section class="segmentation-panel workflow-chooser" data-testid="workflow-chooser" aria-label=move || tr("Workflow")>
            <h2>{move || tr("Workflow")}</h2>
            {move || notice.get().map(|text| view! {
                <p class="seg-status" data-testid="workflow-notice" role="status">{text}</p>
            })}
            <p class="hint">{move || tr("Choisir le workflow à suivre pour segmenter la série active.")}</p>
            <label class="setting workflow-select">
                {move || tr("Workflow")}
                <select
                    data-testid="workflow-select"
                    prop:value=chosen_id
                    on:change=move |ev| {
                        selected.set(event_target_value(&ev));
                        status.set(None);
                    }
                >
                    {move || {
                        shown()
                            .into_iter()
                            .map(|w| {
                                let name = workflow_name(&w);
                                let id = w.id.clone();
                                view! {
                                    <option value=w.id.clone() selected=move || chosen_id() == id>
                                        {name}
                                    </option>
                                }
                            })
                            .collect_view()
                    }}
                </select>
            </label>
            {move || {
                chosen().map(|w| {
                    let summary = workflow_summary(&w, slide.get());
                    view! {
                        <p class="hint" data-testid="workflow-summary">{summary}</p>
                        {lung_rads_line(&w)}
                    }
                })
            }}
            <div class="workflow-actions">
                <label class="button" title=move || tr("Fichier JSON contenant un characteristicOptionsList")>
                    {move || tr("Importer un workflow…")}
                    <input
                        type="file"
                        class="visually-hidden"
                        accept=".json,application/json"
                        data-testid="workflow-import"
                        on:change=on_import
                    />
                </label>
                <a
                    class="button workflow-builder-link"
                    data-testid="workflow-builder"
                    href=crate::base_path::href("/workflow-builder.html")
                    target="_blank"
                    rel="noopener"
                    title=move || tr("Guide et éditeur de workflow sans code, dans un nouvel onglet : créer le fichier JSON à importer")
                >
                    {move || tr("Créer")}
                    <svg class="btn-icon" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
                        <path
                            d="M9 2.5h4.5V7M13.5 2.5L7.5 8.5M6 3.5H3.5a1 1 0 0 0-1 1v8a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V10"
                            fill="none"
                            stroke="currentColor"
                            stroke-width="1.5"
                            stroke-linecap="round"
                            stroke-linejoin="round"
                        />
                    </svg>
                </a>
                {move || chosen().filter(Workflow::is_imported).map(|_| view! {
                    <button
                        data-testid="workflow-remove"
                        title=move || tr("Retirer ce workflow importé de ce navigateur")
                        on:click=remove
                    >
                        {move || tr("Retirer")}
                    </button>
                })}
            </div>
            <button
                class="primary"
                data-testid="start-segmentation"
                disabled=move || chosen().is_none()
                on:click=move |_| {
                    if let Some(w) = chosen() {
                        on_start.run(w);
                    }
                }
            >
                {move || tr("Démarrer la segmentation")}
            </button>
            <StatusMessage status=status testid="workflow-status" />
        </section>
    }
}

/// The workflow being followed: its name, what it produces and the way back
/// to the choice (what was drawn is kept).
#[component]
pub fn FollowedWorkflow(
    workflow: Workflow,
    /// A workflow for slides (zones) rather than segments.
    #[prop(optional)]
    slide: bool,
    /// Goes back to the choice of the workflow.
    on_leave: Callback<()>,
) -> impl IntoView {
    // Closures, so that both follow the interface language.
    let label = {
        let workflow = workflow.clone();
        move || workflow_name(&workflow)
    };
    let warning = lung_rads_line(&workflow);
    let summary = move || workflow_summary(&workflow, slide);
    let leave_title = if slide {
        "Revenir au choix du workflow ; les zones sont conservées"
    } else {
        "Revenir au choix du workflow ; les segmentations sont conservées"
    };
    view! {
        <section class="segmentation-panel followed-workflow" data-testid="followed-workflow" aria-label=move || tr("Workflow")>
            <h2>{move || tr("Workflow")}</h2>
            <div class="workflow-header">
                <span data-testid="workflow-name" title=move || tr("Workflow suivi")>{label}</span>
                <button
                    data-testid="change-workflow"
                    title=move || tr(leave_title)
                    on:click=move |_| on_leave.run(())
                >
                    {move || tr("Changer")}
                </button>
            </div>
            <p class="hint" data-testid="workflow-summary">{summary}</p>
            {warning}
        </section>
    }
}
