//! The « Affiner une segmentation » dialog (BF-30, decision 3): the
//! segments of a SEG loaded read only, from every layer of its instance,
//! with their type and volume, checked (the visible ones at first) to be
//! copied into an editable layer; a filter from `DIALOG_FILTER_FROM`
//! segments; the threshold of a FRACTIONAL source; the copy in steps with
//! its progress and « Annuler »; then what was made. Escape closes it, or
//! cancels the copy while it runs.

use std::collections::BTreeSet;

use leptos::prelude::*;
use oxideviewer_core::seg::SourceSegRef;

use crate::components::workflow_chooser::workflow_name;
use crate::data::SeriesStore;
use crate::i18n::{lang, tr, trf};
use crate::seg_derive::{
    DIALOG_FILTER_FROM, DeriveAsk, DeriveEnd, STEP_MS, SourceSegment, VolumeCount,
    default_selection, filter_matches, source_layers, source_segments,
};
use crate::segment_metrics::number_text;
use crate::segmentation::{FractionDisplay, SegmentationState};
use crate::workflows::{self, Workflow};

fn to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// Where the dialog is.
#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Choosing,
    /// Copying: slices read and to read.
    Running(usize, usize),
    /// Done: what the dialog says.
    Done(Vec<String>),
}

/// The stored fraction (`× 255`) a threshold in percent stands for.
fn stored_threshold(percent: f64) -> u8 {
    FractionDisplay {
        lower: (percent / 100.0).clamp(0.0, 1.0) as f32,
        ..FractionDisplay::default()
    }
    .lowest_stored()
}

#[component]
pub fn SegDeriveDialog(
    /// The store of the series the source lies on (never an MPR plane's).
    store: SeriesStore,
    /// The layer whose « Affiner… » was pressed: one layer of the source
    /// instance, which may have several.
    source: SegmentationState,
    /// Series Description of the source SEG.
    source_description: String,
    /// Description of the series the copy goes on.
    series_description: String,
    on_close: Callback<()>,
    /// The workflows of the workspace: those for the series' modality
    /// offered, to be followed on the copy.
    workflows: Vec<Workflow>,
    /// The workflow followed, chosen at first when it is for the series.
    followed: Option<Workflow>,
    /// Modality of the series the copy goes on (empty: unknown).
    modality: String,
    /// What to tell once layers are made (`seg-status`), with the store
    /// that holds them (`store`), to be shown where it can be painted, and
    /// the workflow chosen to follow on them.
    on_done: Callback<(String, SeriesStore, Option<Workflow>)>,
) -> impl IntoView {
    // The workflows offered for the copy's series, the followed one or else
    // the first chosen, as the workflow choice does.
    let offered = workflows::offered(&workflows, false, &modality);
    let workflow_id = RwSignal::new(
        workflows::default_choice(&workflows, followed.as_ref(), false, &modality)
            .map(|w| w.id)
            .unwrap_or_default(),
    );
    let chosen_workflow = {
        let offered = offered.clone();
        move || {
            let id = workflow_id.get_untracked();
            offered
                .iter()
                .find(|w| w.id == id)
                .or(offered.first())
                .cloned()
        }
    };
    let sop = source.sop_uid().get_untracked().unwrap_or_default();
    let reference = SourceSegRef {
        series_uid: source.stored_series_untracked().unwrap_or_default(),
        sop_class_uid: dicom_dictionary_std::uids::SEGMENTATION_STORAGE.to_owned(),
        sop_instance_uid: sop.clone(),
    };
    let layers = source_layers(&store, &sop);
    let rows: Vec<SourceSegment> = source_segments(
        &layers
            .iter()
            .map(|l| l.segments().get_untracked())
            .collect::<Vec<_>>(),
    );
    let fractional = layers.iter().any(SegmentationState::is_fractional);
    let selection = RwSignal::new(default_selection(&rows));
    let filter = RwSignal::new(String::new());
    let percent =
        RwSignal::new((f64::from(source.fraction_display().get_untracked().lower) * 100.0).round());
    let phase = RwSignal::new(Phase::Choosing);
    let error = RwSignal::new(None::<String>);
    // The copy running: each start takes the next number, a cancel or a
    // close moves it on, and a copy goes on only while it is the current
    // one (gone with the dialog, which stops it too).
    let run_id = StoredValue::new(0u64);
    // Volumes of the segments, counted in steps once the dialog is open.
    let volumes = RwSignal::new(None::<VolumeCount>);
    {
        let layers = layers.clone();
        let store = store.clone();
        leptos::task::spawn_local(async move {
            let Some(Ok(stack)) = store.stack_untracked() else {
                return;
            };
            let planes: Vec<_> = (0..stack.len()).map(|k| stack.plane(k)).collect();
            let per_voxel = oxideviewer_core::seg::voxel_volumes(&planes);
            let mut count = VolumeCount::default();
            for layer in &layers {
                let slices = layer.dims().2.min(per_voxel.len());
                let mut k = 0;
                while k < slices {
                    let deadline = crate::components::viewport::now_ms() + STEP_MS;
                    while k < slices && crate::components::viewport::now_ms() < deadline {
                        let map = layer.labelmap_ref();
                        if map.is_allocated(k) {
                            let fractions = layer.fractions_ref();
                            count.add_slice(
                                map.slice(k),
                                fractions.as_ref().map(|f| f.slice(k)),
                                per_voxel[k],
                            );
                        }
                        k += 1;
                    }
                    if volumes.try_with_untracked(|_| ()).is_none() {
                        return;
                    }
                    crate::pages::viewer::yield_now().await;
                }
            }
            volumes.try_set(Some(count));
        });
    }
    let shown_rows = {
        let rows = rows.clone();
        move || {
            filter.with(|q| {
                rows.iter()
                    .filter(|r| filter_matches(r, q))
                    .cloned()
                    .collect::<Vec<_>>()
            })
        }
    };
    let running = move || matches!(phase.get(), Phase::Running(..));
    let cancel = move || {
        run_id.update_value(|r| *r += 1);
        phase.set(Phase::Choosing);
        error.set(Some(tr("Annulé : rien n'a été créé.").to_owned()));
    };
    let close = move || {
        run_id.try_update_value(|r| *r += 1);
        on_close.run(());
    };
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() != "Escape" {
            return;
        }
        ev.prevent_default();
        ev.stop_propagation();
        if phase.try_with_untracked(|p| matches!(p, Phase::Running(..))) == Some(true) {
            cancel();
        } else {
            close();
        }
    });
    on_cleanup(move || keys.remove());
    let start = {
        let store = store.clone();
        let reference = reference.clone();
        let source_description = source_description.clone();
        move || {
            let selection: Vec<u8> = selection.get_untracked().into_iter().collect();
            if selection.is_empty() || running() {
                return;
            }
            let pct = percent.get_untracked().clamp(1.0, 100.0);
            let ask = DeriveAsk {
                store: store.clone(),
                source: reference.clone(),
                source_description: source_description.clone(),
                selection,
                threshold: stored_threshold(pct),
                percent: fractional.then_some(pct as u8),
            };
            let Some(mine) = run_id.try_update_value(|r| {
                *r += 1;
                *r
            }) else {
                return;
            };
            let current = move || run_id.try_get_value() == Some(mine);
            error.set(None);
            phase.set(Phase::Running(0, 0));
            let done_store = store.clone();
            let chosen_workflow = chosen_workflow.clone();
            leptos::task::spawn_local(async move {
                let end = crate::seg_derive::run(ask, move |(done, total)| {
                    current() && phase.try_set(Phase::Running(done, total)).is_none()
                })
                .await;
                if !current() {
                    // Cancelled, closed, or another copy started since.
                    return;
                }
                match end {
                    DeriveEnd::Done { lines, .. } => {
                        on_done.run((lines.join(" "), done_store, chosen_workflow()));
                        phase.try_set(Phase::Done(lines));
                    }
                    DeriveEnd::Cancelled => {}
                    DeriveEnd::Failed(reason) => {
                        phase.try_set(Phase::Choosing);
                        error.try_set(Some(trf("Affinage impossible : {e}", &[("e", reason)])));
                    }
                }
            });
        }
    };
    let total = rows.len();
    let count_text = move || {
        trf(
            "{n} segment(s) coché(s) sur {total}",
            &[
                ("n", selection.with(BTreeSet::len).to_string()),
                ("total", total.to_string()),
            ],
        )
    };
    // The rows shown by the filter, checked or not at once.
    let check_shown = {
        let shown_rows = shown_rows.clone();
        move |how: fn(&SourceSegment) -> bool| {
            let shown = untrack(&shown_rows);
            selection.update(|s| {
                for row in &shown {
                    if how(row) {
                        s.insert(row.number);
                    } else {
                        s.remove(&row.number);
                    }
                }
            });
        }
    };
    let (all, none, visible) = (check_shown.clone(), check_shown.clone(), check_shown);
    let threshold_now = move || {
        if fractional {
            stored_threshold(percent.get().clamp(1.0, 100.0))
        } else {
            1
        }
    };
    // Texts in the language of the moment the dialog opens: it lives a few
    // seconds, and fixed texts keep its code small (BF-30, module size).
    let running_signal = Signal::derive(running);
    let rows_view = move || {
        shown_rows()
            .into_iter()
            .map(|row| derive_row(row, selection, volumes, threshold_now, running_signal))
            .collect_view()
    };
    let start = Callback::new(move |()| start());
    let close = Callback::new(move |()| close());
    let cancel_or_close = Callback::new(move |()| {
        if running() {
            cancel();
        } else {
            close.run(());
        }
    });
    let nothing_to_run = Signal::derive(move || running() || selection.with(BTreeSet::is_empty));
    let filter_view = (total >= DIALOG_FILTER_FROM).then(|| {
        view! {
            <input
                type="search"
                class="seg-derive-filter"
                data-testid="seg-derive-filter"
                placeholder=tr("Filtrer par nom ou type")
                prop:value=move || filter.get()
                on:input=move |ev| filter.set(event_target_value(&ev))
            />
        }
        .into_any()
    });
    let threshold_view = fractional.then(|| {
        view! {
            <label class="setting">
                {tr("Seuil (%)")}
                <input
                    type="number"
                    data-testid="seg-derive-threshold"
                    min="1"
                    max="100"
                    step="1"
                    disabled=running
                    prop:value=move || percent.get().to_string()
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                            percent.set(v.clamp(1.0, 100.0));
                        }
                    }
                />
            </label>
            <p class="hint">{tr("Source fractionnaire : un voxel est copié si sa fraction atteint le seuil ; la copie est binaire.")}</p>
        }
        .into_any()
    });
    let phase_view = move || match phase.get() {
        Phase::Running(done, total) => view! {
            <progress
                data-testid="seg-derive-progress"
                data-done=done.to_string()
                data-total=total.to_string()
                max=total.max(1).to_string()
                value=done.to_string()
            ></progress>
        }
        .into_any(),
        Phase::Done(lines) => view! {
            <div class="seg-derive-summary" data-testid="seg-derive-summary">
                {lines.into_iter().map(|l| view! { <p>{l}</p> }).collect_view()}
            </div>
        }
        .into_any(),
        Phase::Choosing => ().into_any(),
    };
    let actions = move || {
        match phase.get() {
        Phase::Done(_) => {
            dialog_button("seg-derive-close", "primary", "Fermer", Signal::stored(false), close)
        }
        _ => view! {
            {dialog_button("seg-derive-cancel", "", "Annuler", Signal::stored(false), cancel_or_close)}
            {dialog_button("seg-derive-run", "primary", "Affiner", nothing_to_run, start)}
        }
        .into_any(),
    }
    };
    let workflow_view = (!offered.is_empty()).then(|| {
        let options = offered
            .iter()
            .map(|w| {
                let id = w.id.clone();
                let selected = id == workflow_id.get_untracked();
                view! { <option value=id selected=selected>{workflow_name(w)}</option> }
            })
            .collect_view();
        view! {
            <label class="setting workflow-select">
                {tr("Workflow")}
                <select
                    data-testid="seg-derive-workflow"
                    title=tr("Workflow suivi sur la copie : ses outils s'ouvrent une fois la copie faite")
                    disabled=running
                    on:change=move |ev| workflow_id.set(event_target_value(&ev))
                >
                    {options}
                </select>
            </label>
        }
        .into_any()
    });
    let title = tr("Affiner une segmentation");
    view! {
        <div class="modal-backdrop" on:click=move |_| if !running_signal.get_untracked() { close.run(()) }>
            <div
                class="modal seg-derive-dialog"
                role="dialog"
                aria-modal="true"
                aria-label=title
                data-testid="seg-derive-dialog"
                on:click=|ev| ev.stop_propagation()
            >
                <h3>{title}</h3>
                <p class="seg-derive-source" data-testid="seg-derive-source">{source_description}</p>
                <p class="hint">
                    {trf("Copie éditable sur la série « {s} » ; la source reste inchangée.", &[("s", series_description)])}
                </p>
                {filter_view}
                <div class="seg-derive-actions">
                    {dialog_button("seg-derive-all", "", "Tout cocher", running_signal, Callback::new(move |()| all(|_| true)))}
                    {dialog_button("seg-derive-none", "", "Tout décocher", running_signal, Callback::new(move |()| none(|_| false)))}
                    {dialog_button("seg-derive-visible", "", "Cocher les visibles", running_signal, Callback::new(move |()| visible(|r| r.visible)))}
                </div>
                <ul class="seg-derive-rows">{rows_view}</ul>
                <p class="hint" data-testid="seg-derive-count">{count_text}</p>
                {threshold_view}
                {workflow_view}
                {phase_view}
                {move || error.get().map(|e| view! { <p class="status err" data-testid="seg-derive-error">{e}</p> })}
                <div class="modal-actions">{actions}</div>
            </div>
        </div>
    }
}

/// A button of the dialog: one piece of code for all of them.
fn dialog_button(
    testid: &'static str,
    class: &'static str,
    label: &'static str,
    disabled: Signal<bool>,
    on_click: Callback<()>,
) -> AnyView {
    view! {
        <button
            type="button"
            class=class
            data-testid=testid
            disabled=move || disabled.get()
            on:click=move |_| on_click.run(())
        >
            {tr(label)}
        </button>
    }
    .into_any()
}

/// One segment of the source in the dialog: colour, label, type, volume at
/// the threshold, box.
fn derive_row(
    row: SourceSegment,
    selection: RwSignal<BTreeSet<u8>>,
    volumes: RwSignal<Option<VolumeCount>>,
    threshold: impl Fn() -> u8 + Send + Sync + 'static,
    running: Signal<bool>,
) -> AnyView {
    let number = row.number;
    let checked = move || selection.with(|s| s.contains(&number));
    let volume = move || {
        volumes.with(|v| {
            v.as_ref().map(|v| {
                format!(
                    "{} mm³",
                    number_text(v.mm3(number, threshold()), 0, true, lang())
                )
            })
        })
    };
    view! {
        <li
            class="seg-derive-row"
            class:hidden-segment=!row.visible
            data-testid="seg-derive-row"
            data-number=number.to_string()
            data-checked=move || checked().to_string()
        >
            <label>
                <input
                    type="checkbox"
                    data-testid="seg-derive-check"
                    prop:checked=checked
                    disabled=move || running.get()
                    on:change=move |ev| {
                        let on = event_target_checked(&ev);
                        selection.update(|s| {
                            if on {
                                s.insert(number);
                            } else {
                                s.remove(&number);
                            }
                        });
                    }
                />
                <span class="legend-swatch" style=format!("background: {}", to_hex(row.color))></span>
                <span class="seg-derive-label" data-testid="seg-derive-label">{row.label}</span>
                <span class="seg-derive-kind" data-testid="seg-derive-kind">{row.kind}</span>
                <span class="seg-derive-volume" data-testid="seg-derive-volume">{volume}</span>
            </label>
        </li>
    }
    .into_any()
}
