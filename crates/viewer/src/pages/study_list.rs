//! `/` — study list: QIDO-RS search with filters, sorting, paging and series.

use std::time::Duration;

use leptos::prelude::*;
use leptos_router::components::A;
use oxideviewer_core::study::{SeriesSummary, StudySummary};
use oxideviewer_dicomweb::DicomWebClient;

use crate::format::{format_da, format_person_name};
use crate::i18n::{tr, trf};
use crate::study_filters::{SortKey, StudyFilters, sort_studies};

const PAGE_SIZE: u32 = 25;
/// Quiet time after the last keystroke before a search is sent.
const DEBOUNCE: Duration = Duration::from_millis(300);
const COLUMNS: usize = 6;

#[component]
pub fn StudyListPage() -> impl IntoView {
    let client = expect_context::<DicomWebClient>();
    let filters = RwSignal::new(StudyFilters::default());
    let debounced = RwSignal::new(StudyFilters::default());
    let page = RwSignal::new(0u32);
    let sort = RwSignal::new((SortKey::StudyDate, false));
    let expanded = RwSignal::new(None::<String>);

    // Copy `filters` into `debounced` once typing pauses; each keystroke
    // cancels the pending copy. `try_*` accessors: the timeout may fire after
    // the page is gone.
    let pending = StoredValue::new(None::<TimeoutHandle>);
    Effect::new(move |_| {
        let current = filters.get();
        if let Some(handle) = pending.get_value() {
            handle.clear();
        }
        let handle = set_timeout_with_handle(
            move || {
                if debounced.try_get_untracked().is_some_and(|d| d != current) {
                    page.try_set(0);
                    debounced.try_set(current);
                }
            },
            DEBOUNCE,
        )
        .ok();
        pending.set_value(handle);
    });
    on_cleanup(move || {
        if let Some(handle) = pending.try_get_value().flatten() {
            handle.clear();
        }
    });

    // Every search starts immediately; only the response of the latest one is
    // kept, so a slow older query neither delays nor overwrites a newer one.
    let results = RwSignal::new(None::<Result<Vec<StudySummary>, String>>);
    let generation = StoredValue::new(0u64);
    Effect::new(move |_| {
        let query = debounced.get().to_query(page.get(), PAGE_SIZE);
        let current = generation.get_value() + 1;
        generation.set_value(current);
        let client = client.clone();
        leptos::task::spawn_local(async move {
            let result = client
                .search_studies(&query)
                .await
                .map_err(|e| e.to_string());
            if generation.try_get_value() == Some(current) {
                results.try_set(Some(result));
            }
        });
    });

    let page_rows = move || {
        results.get().map(|result| {
            result.map(|mut studies| {
                let has_next = studies.len() > PAGE_SIZE as usize;
                studies.truncate(PAGE_SIZE as usize);
                let (key, ascending) = sort.get();
                sort_studies(&mut studies, key, ascending);
                (studies, has_next)
            })
        })
    };
    let has_next = move || matches!(page_rows(), Some(Ok((_, true))));

    let filter_input = move |kind: &'static str,
                             testid: &'static str,
                             placeholder: &'static str,
                             get: fn(&StudyFilters) -> &String,
                             set: fn(&mut StudyFilters) -> &mut String| {
        view! {
            <input
                type=kind
                data-testid=testid
                placeholder=move || tr(placeholder)
                prop:value=move || filters.with(|f| get(f).clone())
                on:input=move |ev| filters.update(|f| *set(f) = event_target_value(&ev))
            />
        }
    };
    let text_filter =
        move |testid, placeholder, get, set| filter_input("text", testid, placeholder, get, set);
    let date_filter = move |testid, get, set| filter_input("date", testid, "", get, set);

    view! {
        <section class="study-list">
            <div class="study-list-head">
                <h1>
                    {move || tr("Liste d'études")}
                    <span class="count">
                        {move || match page_rows() {
                            Some(Ok((studies, _))) => trf("{n} étude(s)", &[("n", studies.len().to_string())]),
                            _ => String::new(),
                        }}
                    </span>
                </h1>
                <a
                    class="button workflow-builder-home"
                    data-testid="home-workflow-builder"
                    href=crate::base_path::href("/workflow-builder.html")
                    // A static page, not a route: the router lets it load.
                    rel="external"
                    title=move || tr("Guide et éditeur de workflow sans code : créer le fichier JSON d'un questionnaire")
                >
                    <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
                        <path
                            d="M2.5 3h5M2.5 6.5h3M2.5 10h4M10.5 13.5l-2.2.5.5-2.2 4.4-4.4a1.2 1.2 0 0 1 1.7 1.7z"
                            fill="none"
                            stroke="currentColor"
                            stroke-width="1.4"
                            stroke-linecap="round"
                            stroke-linejoin="round"
                        />
                    </svg>
                    {move || tr("Éditeur de workflow")}
                </a>
            </div>
            <table class="study-table">
                <colgroup>
                    <col style="width: 18%" />
                    <col style="width: 14%" />
                    <col style="width: 20%" />
                    <col style="width: 24%" />
                    <col style="width: 10%" />
                    <col style="width: 14%" />
                </colgroup>
                <thead>
                    <tr>
                        <SortHeader label="Patient" key=SortKey::PatientName sort=sort />
                        <SortHeader label="ID patient" key=SortKey::PatientId sort=sort />
                        <SortHeader label="Date" key=SortKey::StudyDate sort=sort />
                        <SortHeader label="Description" key=SortKey::Description sort=sort />
                        <SortHeader label="Modalités" key=SortKey::Modalities sort=sort />
                        <SortHeader label="Accession" key=SortKey::Accession sort=sort />
                    </tr>
                    <tr class="filters">
                        <th>{text_filter("filter-patient-name", "Nom", |f| &f.patient_name, |f| &mut f.patient_name)}</th>
                        <th>{text_filter("filter-patient-id", "ID", |f| &f.patient_id, |f| &mut f.patient_id)}</th>
                        <th>
                            <div class="range">
                                {date_filter("filter-date-from", |f| &f.date_from, |f| &mut f.date_from)}
                                {date_filter("filter-date-to", |f| &f.date_to, |f| &mut f.date_to)}
                            </div>
                        </th>
                        <th>
                            {text_filter("filter-description", "Description", |f| &f.description, |f| &mut f.description)}
                        </th>
                        <th>{text_filter("filter-modalities", "CT, MR…", |f| &f.modalities, |f| &mut f.modalities)}</th>
                        <th>{text_filter("filter-accession", "N° accession", |f| &f.accession, |f| &mut f.accession)}</th>
                    </tr>
                </thead>
                <tbody>
                    {move || match page_rows() {
                        Some(Ok((studies, _))) => {
                            studies
                                .into_iter()
                                .map(|study| view! { <StudyRow study=study expanded=expanded /> })
                                .collect_view()
                                .into_any()
                        }
                        _ => ().into_any(),
                    }}
                </tbody>
            </table>
            {move || match page_rows() {
                None => {
                    view! { <p class="list-state" data-testid="study-list-loading">{tr("Chargement…")}</p> }
                        .into_any()
                }
                Some(Err(e)) => {
                    view! {
                        <p class="list-state error" data-testid="study-list-error">
                            {tr("Impossible d'interroger le PACS : ")} {e}
                        </p>
                    }
                        .into_any()
                }
                Some(Ok((studies, _))) if studies.is_empty() => {
                    view! {
                        <p class="list-state" data-testid="study-list-empty">
                            {tr("Aucune étude ne correspond aux filtres.")}
                        </p>
                    }
                        .into_any()
                }
                Some(Ok(_)) => ().into_any(),
            }}
            <div class="pager">
                <button
                    data-testid="prev-page"
                    disabled=move || page.get() == 0
                    on:click=move |_| page.update(|p| *p = p.saturating_sub(1))
                >
                    {move || tr("Précédent")}
                </button>
                <span>{move || trf("Page {n}", &[("n", (page.get() + 1).to_string())])}</span>
                <button
                    data-testid="next-page"
                    disabled=move || !has_next()
                    on:click=move |_| page.update(|p| *p += 1)
                >
                    {move || tr("Suivant")}
                </button>
            </div>
        </section>
    }
}

/// Clickable column header; clicking the sorted column flips the direction.
#[component]
fn SortHeader(label: &'static str, key: SortKey, sort: RwSignal<(SortKey, bool)>) -> impl IntoView {
    let arrow = move || match sort.get() {
        (k, true) if k == key => " ▲",
        (k, false) if k == key => " ▼",
        _ => "",
    };
    view! {
        <th
            class="sortable"
            class:sorted=move || sort.get().0 == key
            aria-sort=move || match sort.get() {
                (k, true) if k == key => "ascending",
                (k, false) if k == key => "descending",
                _ => "none",
            }
        >
            <button
                class="th-button"
                on:click=move |_| {
                    sort.update(|(k, ascending)| {
                        if *k == key {
                            *ascending = !*ascending;
                        } else {
                            *k = key;
                            *ascending = true;
                        }
                    })
                }
            >
                {move || tr(label)}
                {arrow}
            </button>
        </th>
    }
}

#[component]
fn StudyRow(study: StudySummary, expanded: RwSignal<Option<String>>) -> impl IntoView {
    let uid = study.study_uid.clone();
    let is_expanded = {
        let uid = uid.clone();
        Memo::new(move |_| expanded.get().as_deref() == Some(uid.as_str()))
    };
    let toggle = {
        let uid = uid.clone();
        move || {
            expanded.update(|current| {
                *current = if current.as_deref() == Some(uid.as_str()) {
                    None
                } else {
                    Some(uid.clone())
                };
            })
        }
    };
    let toggle_from_button = {
        let toggle = toggle.clone();
        move |ev: leptos::ev::MouseEvent| {
            ev.stop_propagation();
            toggle();
        }
    };
    let detail = move || {
        is_expanded
            .get()
            .then(|| view! { <SeriesPanel study_uid=uid.clone() /> })
    };
    view! {
        <tr
            class="study-row"
            class:expanded=is_expanded
            data-testid="study-row"
            data-study-uid=study.study_uid.clone()
            on:click=move |_| toggle()
        >
            <td>
                <button
                    class="row-toggle"
                    aria-label=move || tr("Afficher les séries de l'étude")
                    aria-expanded=move || is_expanded.get().to_string()
                    on:click=toggle_from_button
                >
                    {move || if is_expanded.get() { "▾" } else { "▸" }}
                </button>
                {format_person_name(&study.patient_name)}
            </td>
            <td>{study.patient_id.clone()}</td>
            <td>{format_da(&study.study_date)}</td>
            <td>{study.description.clone()}</td>
            <td>{study.modalities.join(", ")}</td>
            <td>{study.accession_number.clone()}</td>
        </tr>
        {detail}
    }
}

/// Series of an expanded study, loaded on demand, and the button that opens the viewer.
#[component]
fn SeriesPanel(study_uid: String) -> impl IntoView {
    let client = expect_context::<DicomWebClient>();
    let series = {
        let study_uid = study_uid.clone();
        LocalResource::new(move || {
            let client = client.clone();
            let study_uid = study_uid.clone();
            async move {
                let mut series = client
                    .search_series(&study_uid)
                    .await
                    .map_err(|e| e.to_string())?;
                series.sort_by_key(|s| s.series_number.unwrap_or(i32::MAX));
                Ok::<Vec<SeriesSummary>, String>(series)
            }
        })
    };
    // Encode the UID: a study description or UID from the server cannot then
    // smuggle extra query parameters (`&lang=…`) into the link.
    let encoded_uid = String::from(js_sys::encode_uri_component(&study_uid));
    let viewer_url = crate::base_path::href(&format!("/viewer?StudyInstanceUIDs={encoded_uid}"));
    view! {
        <tr class="detail">
            <td colspan=COLUMNS.to_string()>
                {move || match series.get() {
                    None => view! { <p>{tr("Chargement des séries…")}</p> }.into_any(),
                    Some(Err(e)) => {
                        view! { <p class="list-state error">{tr("Séries indisponibles : ")} {e}</p> }
                            .into_any()
                    }
                    Some(Ok(list)) => {
                        view! {
                            <table class="series-table">
                                <thead>
                                    <tr>
                                        <th>{tr("N°")}</th>
                                        <th>{tr("Description")}</th>
                                        <th>{tr("Modalité")}</th>
                                        <th>{tr("Instances")}</th>
                                    </tr>
                                </thead>
                                <tbody>
                                    {list
                                        .into_iter()
                                        .map(|s| {
                                            view! {
                                                <tr data-testid="series-row">
                                                    <td>{s.series_number.map(|n| n.to_string())}</td>
                                                    <td>{s.description}</td>
                                                    <td>{s.modality}</td>
                                                    <td>{s.num_instances.map(|n| n.to_string())}</td>
                                                </tr>
                                            }
                                        })
                                        .collect_view()}
                                </tbody>
                            </table>
                        }
                            .into_any()
                    }
                }}
                <A href=viewer_url attr:class="button primary" attr:data-testid="open-study">
                    {move || tr("Ouvrir")}
                </A>
            </td>
        </tr>
    }
}
