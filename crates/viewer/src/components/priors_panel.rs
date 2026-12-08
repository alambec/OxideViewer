//! « Examens antérieurs » (BF-06, EF-06.1): a folding section at the top of
//! the series panel listing the current study's patient's other studies,
//! found by Patient ID ([`search_priors`]), each opened beside the current
//! one (« Ouvrir à côté ») or closed (« Fermer »). The search runs when the
//! section is first unfolded, or at once when the address opened several
//! studies; never otherwise (a study alone makes no study search).
//!
//! What a row shows: the study's date, description and, only when the
//! server gives them (never the IDC proxy), its modalities and number of
//! series. The opening and the closing are the workspace's
//! (`pages/viewer.rs`): the same admission as the address, the drafts.

use leptos::prelude::*;
use oxideviewer_core::comparison::StudyDate;
use oxideviewer_core::study::StudySummary;
use oxideviewer_dicomweb::{DicomWebClient, StudyQuery};

use crate::i18n::{lang, tr, trf};
use crate::studies::{
    LookedUp, MAX_LISTED_STUDIES, MAX_OPEN_STUDIES, OpenStudies, PriorList, date_format, prior_list,
};

/// Where the search of the patient's studies is.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum PriorsSearch {
    /// Not asked yet (the section never unfolded).
    #[default]
    Idle,
    Searching,
    /// The current study has no Patient ID: no comparison.
    NoPatientId,
    /// The search failed (network, server): « Réessayer ».
    Failed(String),
    Found(PriorList),
}

impl PriorsSearch {
    /// Its word for the section's `data-state`.
    pub fn word(&self) -> &'static str {
        match self {
            PriorsSearch::Idle => "idle",
            PriorsSearch::Searching => "searching",
            PriorsSearch::NoPatientId => "no-patient-id",
            PriorsSearch::Failed(_) => "error",
            PriorsSearch::Found(_) => "found",
        }
    }
}

/// Searches the current study's patient's studies: the current study's own
/// row and first instance first (`current`, else looked up with
/// `look_up`: a study opened alone holds only its UID), which give its
/// patient (made known to `studies`, for the badges), then
/// `/studies?PatientID=…&limit=201` (never the issuer as a filter), the
/// rows filtered and sorted by [`prior_list`]. Returns the search's outcome
/// and the current study as looked up, for the admission of the studies
/// opened from the list.
pub async fn search_priors<F, Fut>(
    client: &DicomWebClient,
    studies: OpenStudies,
    current: Option<LookedUp>,
    look_up: F,
) -> (PriorsSearch, Option<LookedUp>)
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<LookedUp, String>>,
{
    let Some(open) = studies.current() else {
        return (
            PriorsSearch::Failed(tr("examen courant absent").into()),
            None,
        );
    };
    let looked = match current {
        Some(looked) => looked,
        None => match look_up(open.uid().to_owned()).await {
            Ok(looked) => looked,
            Err(e) => return (PriorsSearch::Failed(e), None),
        },
    };
    let patients = looked.patients();
    if patients.is_empty() {
        return (PriorsSearch::NoPatientId, Some(looked));
    }
    let summary = looked.summary();
    studies.identify_current(summary.clone(), looked.patient());
    let query = StudyQuery {
        patient_id: Some(patients[0].id.trim().to_owned()),
        limit: Some(MAX_LISTED_STUDIES as u32 + 1),
        ..Default::default()
    };
    match client.search_studies(&query).await {
        Ok(rows) => (
            PriorsSearch::Found(prior_list(&summary, &patients, rows)),
            Some(looked),
        ),
        Err(e) => (PriorsSearch::Failed(e.to_string()), Some(looked)),
    }
}

/// What a row says of the study besides its date: its modalities and its
/// number of series, each only when the server gave it.
pub fn row_facts(study: &StudySummary) -> String {
    let mut facts = Vec::new();
    let modalities: Vec<&str> = study
        .modalities
        .iter()
        .map(|m| m.trim())
        .filter(|m| !m.is_empty())
        .collect();
    if !modalities.is_empty() {
        facts.push(modalities.join(", "));
    }
    if let Some(n) = study.num_series {
        facts.push(trf("{n} série(s)", &[("n", n.to_string())]));
    }
    facts.join(" · ")
}

/// The section, folded at first unless `unfolded` (the address opened
/// several studies, whose search the workspace starts at once).
#[component]
pub fn PriorsPanel(
    search: RwSignal<PriorsSearch>,
    /// Starts the search, or tries it again.
    on_search: Callback<()>,
    /// Opens a listed study beside the current one.
    on_open: Callback<String>,
    /// Closes an open study (asks first if it holds unsaved work).
    on_close: Callback<String>,
    /// The study being opened, if any.
    opening: Signal<Option<String>>,
    #[prop(optional)] unfolded: bool,
) -> impl IntoView {
    let studies = expect_context::<OpenStudies>();
    let open = RwSignal::new(unfolded);
    let toggle = move |_| {
        let now = !open.get_untracked();
        open.set(now);
        if now && search.with_untracked(|s| *s == PriorsSearch::Idle) {
            on_search.run(());
        }
    };
    let full = Memo::new(move |_| studies.len() >= MAX_OPEN_STUDIES);
    let row = move |study: StudySummary| {
        let uid = study.study_uid.clone();
        let is_current = studies.current_uid().as_deref() == Some(uid.as_str());
        let is_open = {
            let uid = uid.clone();
            Memo::new(move |_| studies.is_open(&uid))
        };
        let colour = {
            let uid = uid.clone();
            move || {
                studies
                    .badge_of(&uid)
                    .map(|b| b.colour.to_string())
                    .unwrap_or_default()
            }
        };
        let date = StudyDate::parse(&study.study_date)
            .map(|d| d.format(date_format(lang())))
            .unwrap_or_else(|| tr("Sans date").to_owned());
        let facts = row_facts(&study);
        let description = study.description.trim().to_owned();
        let action = {
            let uid = uid.clone();
            move || {
                let uid = uid.clone();
                if is_current {
                    return view! {
                        <span class="prior-current" data-testid="prior-current">
                            {tr("Examen courant")}
                        </span>
                    }
                    .into_any();
                }
                if is_open.get() {
                    let close = uid.clone();
                    return view! {
                        <button
                            class="prior-action"
                            data-testid=format!("prior-close-{uid}")
                            on:click=move |_| on_close.run(close.clone())
                        >
                            {tr("Fermer")}
                        </button>
                    }
                    .into_any();
                }
                let busy = {
                    let uid = uid.clone();
                    move || opening.with(|o| o.as_deref() == Some(uid.as_str()))
                };
                let title = move || {
                    full.get().then(|| {
                        trf(
                            "Au plus {max} examens ouverts ensemble",
                            &[("max", MAX_OPEN_STUDIES.to_string())],
                        )
                    })
                };
                let target = uid.clone();
                view! {
                    <button
                        class="prior-action"
                        data-testid=format!("prior-open-{uid}")
                        disabled=move || full.get() || opening.with(Option::is_some)
                        title=title
                        on:click=move |_| on_open.run(target.clone())
                    >
                        {move || if busy() { tr("Ouverture…") } else { tr("Ouvrir à côté") }}
                    </button>
                }
                .into_any()
            }
        };
        view! {
            <li
                class="prior-row"
                class:open=move || is_open.get()
                data-testid=format!("prior-row-{uid}")
                data-study-uid=uid.clone()
                data-current=is_current.to_string()
                data-open=move || is_open.get().to_string()
                data-study-colour=colour
            >
                <div class="prior-row-text">
                    <span class="prior-date" data-testid="prior-date">{date}</span>
                    {(!description.is_empty())
                        .then(|| view! { <span class="prior-description">{description}</span> })}
                    {(!facts.is_empty())
                        .then(|| view! { <span class="prior-facts" data-testid="prior-facts">{facts}</span> })}
                </div>
                {action}
            </li>
        }
    };
    let body = move || {
        if !open.get() {
            return ().into_any();
        }
        match search.get() {
            PriorsSearch::Idle | PriorsSearch::Searching => view! {
                <p class="priors-state" data-testid="priors-searching">{tr("Recherche…")}</p>
            }
            .into_any(),
            PriorsSearch::NoPatientId => view! {
                <p class="priors-state" data-testid="priors-no-patient-id">
                    {tr("Patient sans identifiant : comparaison impossible")}
                </p>
            }
            .into_any(),
            PriorsSearch::Failed(e) => view! {
                <p class="priors-state error" data-testid="priors-error">
                    {trf("Recherche impossible : {e}", &[("e", e)])}
                </p>
                <button
                    class="prior-action"
                    data-testid="priors-retry"
                    on:click=move |_| on_search.run(())
                >
                    {tr("Réessayer")}
                </button>
            }
            .into_any(),
            PriorsSearch::Found(list) if list.rows.len() < 2 => view! {
                <p class="priors-state" data-testid="priors-none">{tr("Aucun autre examen")}</p>
            }
            .into_any(),
            PriorsSearch::Found(list) => {
                let truncated = list.truncated.then(|| {
                    view! {
                        <p class="priors-state" data-testid="priors-truncated">
                            {trf(
                                "Plus de {n} examens : seuls {n} sont listés.",
                                &[("n", MAX_LISTED_STUDIES.to_string())],
                            )}
                        </p>
                    }
                });
                view! {
                    <ul class="prior-list">{list.rows.into_iter().map(row).collect_view()}</ul>
                    {truncated}
                }
                .into_any()
            }
        }
    };
    let toggle_label = move || {
        tr(if open.get() {
            "Replier les examens antérieurs"
        } else {
            "Déplier les examens antérieurs"
        })
    };
    view! {
        <section
            class="priors-panel"
            data-testid="priors-panel"
            data-expanded=move || open.get().to_string()
            data-state=move || search.with(PriorsSearch::word)
        >
            <button
                class="priors-head"
                data-testid="priors-toggle"
                aria-expanded=move || open.get().to_string()
                title=toggle_label
                on:click=toggle
            >
                <span class="series-study-fold" aria-hidden="true">
                    {move || if open.get() { "▾" } else { "▸" }}
                </span>
                {move || tr("Examens antérieurs")}
            </button>
            {body}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_tells_only_what_the_server_gave() {
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let bare = StudySummary::default();
        assert_eq!(row_facts(&bare), "");
        let full = StudySummary {
            modalities: vec!["CT".into(), " ".into(), "SEG".into()],
            num_series: Some(3),
            ..StudySummary::default()
        };
        assert_eq!(row_facts(&full), "CT, SEG · 3 série(s)");
        let count = StudySummary {
            num_series: Some(1),
            ..StudySummary::default()
        };
        assert_eq!(row_facts(&count), "1 série(s)");
        assert_eq!(PriorsSearch::default().word(), "idle");
    }
}
