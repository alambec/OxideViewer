//! Modal questionnaire characterising one segment (or one zone of a
//! slide): one list per shown question (follow-up questions appear with the
//! answers they depend on) and a free comment. For a segment, its
//! measurements above the questions and, when the workflow declares
//! Lung-RADS, the category proposed from the answers being given, why, and
//! the reader's own choice (`crate::lung_rads`).

use std::collections::BTreeMap;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::lung_rads::{Category, LungRadsConfig};
use oxideviewer_core::questionnaire::{Answers, Questionnaire};
use oxideviewer_core::seg::metrics::SegmentMetrics;

use crate::i18n::{lang, tr, trf};
use crate::lung_rads::{category_of_label, propose, proposed_attr, reason_text, retained};
use crate::segment_metrics::summary;
use crate::segmentation::SegmentationState;

/// Measurements of a layer's segments, as the questionnaire shows them.
#[derive(Clone, Copy)]
pub struct DialogMetrics {
    pub metrics: Memo<BTreeMap<u8, SegmentMetrics>>,
    /// Modality value unit (`HU` on a CT).
    pub unit: &'static str,
    /// Whether the frames have values (a colour series has none).
    pub has_values: bool,
}

/// Questionnaire of one segment of a CT segmentation.
#[component]
pub fn QuestionnaireDialog(
    seg: SegmentationState,
    number: u8,
    questionnaire: Arc<Questionnaire>,
    on_close: Callback<()>,
    /// The layer's measurements, shown above the questions.
    #[prop(default = None)]
    metrics: Option<DialogMetrics>,
    /// The workflow's Lung-RADS roles: the category is proposed in the form.
    #[prop(default = None)]
    lung_rads: Option<Arc<LungRadsConfig>>,
) -> impl IntoView {
    let initial = seg
        .answers()
        .with_untracked(|a| a.get(&number).cloned())
        .unwrap_or_default();
    let label = seg.segments().with_untracked(|s| {
        s.iter()
            .find(|s| s.number == number)
            .map(|s| s.label.clone())
            .unwrap_or_default()
    });
    let on_save = {
        let questionnaire = questionnaire.clone();
        let seg = seg.clone();
        Callback::new(move |answers: Answers| seg.characterize(number, &questionnaire, answers))
    };
    let segment = Signal::derive(move || {
        metrics.and_then(|m| m.metrics.with(|all| all.get(&number).cloned()))
    });
    let measurements = metrics.map(|m| {
        Signal::derive(move || {
            segment
                .get()
                .map(|s| summary(&s, m.unit, m.has_values, lang()))
                .map(|t| {
                    let mut parts = vec![t.size, t.axes];
                    parts.extend(t.note);
                    parts.extend(t.values);
                    parts.extend(t.solid);
                    parts.join(" · ")
                })
        })
    });
    let lung_rads = lung_rads.map(|config| LungRadsForm {
        config,
        metrics: segment,
        initial: seg.lung_rads().with_untracked(|c| c.get(&number).copied()),
        on_choice: Callback::new(move |choice| seg.choose_lung_rads(number, choice)),
    });
    view! {
        <QuestionnaireForm
            initial=initial
            questionnaire=questionnaire
            title=label
            aria="Caractérisation du segment"
            on_save=on_save
            on_close=on_close
            measurements=measurements
            lung_rads=lung_rads
        />
    }
}

/// The Lung-RADS block of a segment's questionnaire.
#[derive(Clone)]
pub struct LungRadsForm {
    pub config: Arc<LungRadsConfig>,
    /// The segment's measurements (`None`: nothing painted yet).
    pub metrics: Signal<Option<SegmentMetrics>>,
    /// The reader's category when the form opens (`None`: the proposal).
    pub initial: Option<Category>,
    /// Records the reader's category when the form is saved.
    pub on_choice: Callback<Option<Category>>,
}

/// The category proposed for the answers being given, why, and the
/// reader's choice, which a changed answer never overrides: the new
/// proposal shows beside it (EF-21.3, EF-21.4, EF-21.7).
fn lung_rads_block(
    form: LungRadsForm,
    questionnaire: Arc<Questionnaire>,
    draft: RwSignal<Answers>,
    choice: RwSignal<Option<Category>>,
) -> impl IntoView {
    let LungRadsForm {
        config, metrics, ..
    } = form;
    let proposal = {
        let config = config.clone();
        Memo::new(move |_| draft.with(|a| metrics.with(|m| propose(&config, a, m.as_ref()))))
    };
    let reason = move || {
        draft.with(|a| {
            metrics.with(|m| {
                proposal.with(|p| reason_text(&config, &questionnaire, a, p, m.as_ref(), lang()))
            })
        })
    };
    let retained_label = move || {
        proposal
            .with(|p| retained(p, choice.get()))
            .map_or("", Category::label)
    };
    let options = Category::ALL
        .into_iter()
        .map(|c| {
            view! {
                <option value=c.label() selected=move || choice.get() == Some(c)>
                    {c.label()}
                </option>
            }
        })
        .collect_view();
    view! {
        <div
            class="lung-rads"
            data-testid="lung-rads"
            data-proposed=move || proposal.with(proposed_attr)
            data-retained=retained_label
        >
            <h4>"Lung-RADS v2022"</h4>
            <p class="lung-rads-reason" data-testid="lung-rads-reason">{reason}</p>
            <label class="question">
                <span>{move || tr("Catégorie retenue")}</span>
                <span class="lung-rads-choice">
                    <select
                        data-testid="lung-rads-choice"
                        prop:value=move || choice.get().map_or("", Category::label)
                        on:change=move |ev| choice.set(category_of_label(&event_target_value(&ev)))
                    >
                        <option value="" selected=move || choice.get().is_none()>
                            {move || tr("Proposition")}
                        </option>
                        {options}
                    </select>
                    // The reader chose: what the grid proposes stays in view.
                    {move || choice.get().map(|_| {
                        let proposed = proposal.with(|p| match p {
                            oxideviewer_core::lung_rads::Proposal::Category { category, .. } => {
                                category.label().to_owned()
                            }
                            _ => tr("aucune").to_owned(),
                        });
                        view! {
                            <span class="hint" data-testid="lung-rads-proposal">
                                {trf("proposé : {c}", &[("c", proposed)])}
                            </span>
                        }
                    })}
                </span>
            </label>
            <p class="hint" data-testid="lung-rads-note">
                {move || tr("Proposition selon la grille du dépistage initial de Lung-RADS v2022 : les examens antérieurs ne sont pas pris en compte.")}
            </p>
        </div>
    }
}

/// The questionnaire as a modal form, saved through `on_save`.
#[component]
pub fn QuestionnaireForm(
    initial: Answers,
    questionnaire: Arc<Questionnaire>,
    /// Name of what is characterised (segment, zone).
    title: String,
    /// Accessible name of the dialog, translated.
    aria: &'static str,
    on_save: Callback<Answers>,
    on_close: Callback<()>,
    /// Measurements of what is characterised, shown above the questions.
    #[prop(default = None)]
    measurements: Option<Signal<Option<String>>>,
    /// Lung-RADS of a segment (workflow with `lungRads`).
    #[prop(default = None)]
    lung_rads: Option<LungRadsForm>,
) -> impl IntoView {
    let draft = RwSignal::new(questionnaire.normalize(&initial));
    let choice = RwSignal::new(lung_rads.as_ref().and_then(|l| l.initial));
    let on_choice = lung_rads.as_ref().map(|l| l.on_choice);
    let label = title;
    let questions = {
        let q = questionnaire.clone();
        move || {
            let answers = draft.get();
            q.visible(&answers)
                .into_iter()
                .map(|i| {
                    let question = q.questions[i].clone();
                    let chosen = answers.choices.get(&question.key()).cloned();
                    let q = q.clone();
                    let options = question
                        .choices
                        .iter()
                        .enumerate()
                        .map(|(j, choice)| {
                            view! {
                                <option value=j.to_string() selected=chosen.as_ref() == Some(&choice.code)>
                                    {choice.code.meaning.clone()}
                                </option>
                            }
                        })
                        .collect_view();
                    let choices = question.choices.clone();
                    let key = question.key();
                    view! {
                        <label class="question" data-testid="question">
                            <span>{question.text().to_owned()}</span>
                            <select
                                data-testid=format!("question-{i}")
                                on:change=move |ev| {
                                    let Ok(j) = event_target_value(&ev).parse::<usize>() else { return };
                                    let Some(choice) = choices.get(j) else { return };
                                    draft.update(|a| {
                                        a.choices.insert(key.clone(), choice.code.clone());
                                        *a = q.normalize(a);
                                    });
                                }
                            >
                                {options}
                            </select>
                        </label>
                    }
                })
                .collect_view()
        }
    };
    let measurements = measurements.map(|text| {
        move || {
            text.get().map(|text| {
                view! {
                    <p class="hint questionnaire-metrics" data-testid="questionnaire-metrics" title=move || tr("Mesures du segment")>
                        {text}
                    </p>
                }
            })
        }
    });
    let lung_rads =
        lung_rads.map(|form| lung_rads_block(form, questionnaire.clone(), draft, choice));
    let save = move |_| {
        on_save.run(draft.get_untracked());
        if let Some(on_choice) = on_choice {
            on_choice.run(choice.get_untracked());
        }
        on_close.run(());
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div
                class="modal"
                role="dialog"
                aria-modal="true"
                aria-label=move || tr(aria)
                data-testid="questionnaire-dialog"
                on:click=|ev| ev.stop_propagation()
            >
                <h3>{move || tr("Caractérisation · ")} {label}</h3>
                {measurements}
                <div class="questions">{questions}</div>
                {lung_rads}
                <label class="question">
                    <span>{move || tr("Commentaire")}</span>
                    <textarea
                        data-testid="question-comment"
                        rows="3"
                        prop:value=move || draft.with(|a| a.comment.clone())
                        on:input=move |ev| draft.update(|a| a.comment = event_target_value(&ev))
                    ></textarea>
                </label>
                <div class="modal-actions">
                    <button data-testid="questionnaire-cancel" on:click=move |_| on_close.run(())>
                        {move || tr("Annuler")}
                    </button>
                    <button class="primary" data-testid="questionnaire-save" on:click=save>
                        {move || tr("Enregistrer")}
                    </button>
                </div>
            </div>
        </div>
    }
}
