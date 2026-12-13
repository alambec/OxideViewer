//! Right panel: segmentation tools, segments of the active series with their
//! measurements (`segment_metrics`) and, when the workflow declares
//! Lung-RADS, each one's retained category and the exam's (`lung_rads`),
//! display settings, undo/redo. While the
//! active cell is a 3D one, the legend's rows of the segments it leaves out
//! (beyond 16 surfaces) say so (`not-in-3d`).

use std::collections::BTreeMap;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::lung_rads::{Category, LungRadsConfig};
use oxideviewer_core::mpr::PlaneGrid;
use oxideviewer_core::questionnaire::Questionnaire;
use oxideviewer_core::seg::metrics::SegmentMetrics;
use oxideviewer_core::seg::{InterpolationAxis, Segment};
use oxideviewer_core::volume::Volume;

use crate::components::confirm_dialog::{ConfirmDialog, Confirmation};
use crate::components::heatmap_settings::HeatmapSettings;
use crate::components::icons::{cross_icon, download_icon, eye_icon, target_icon};
use crate::components::questionnaire_dialog::{DialogMetrics, QuestionnaireDialog};
use crate::components::seg_refine_tools::SegRefineTools;
use crate::components::status_message::StatusMessage;
use crate::components::viewport::Tool;
use crate::data::SeriesStore;
use crate::i18n::{lang, tr, trf};
use crate::lung_rads::{exam, retained_categories};
use crate::seg_derive::{
    Comparison, LEGEND_FILTER_FROM, delta_text, kind_text, modified_text, text_matches,
};
use crate::segment_metrics::{has_values, layer_metrics, summary};
use crate::segmentation::{Interpolated, SegToolSettings, SegmentationState};
use crate::vrt_surfaces::SurfaceKey;
use crate::workflows::Workflow;

fn to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn from_hex(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.strip_prefix('#')?;
    let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// What a target button shows: a segment (by number) of a segmentation.
pub type ShowTarget = (SegmentationState, u8);

/// A slice to show a segment on (`None`: its middle one).
pub type ShowSlice = (SegmentationState, u8, Option<usize>);

/// What the rows of a layer show of its measurements.
#[derive(Clone, Copy)]
struct MetricsView {
    metrics: Memo<BTreeMap<u8, SegmentMetrics>>,
    /// Modality value unit (`HU` on a CT).
    unit: &'static str,
    /// Whether the frames have values (a colour series has none to wait for).
    has_values: bool,
    /// Shows a segment's long axis slice.
    on_axis: Callback<ShowSlice>,
}

/// A measurement for the `data-*` attributes.
fn attr_value(v: f64) -> String {
    format!("{v:.2}")
}

/// Measurements of segment `number` under its row: volume, then mean
/// diameter and axes (a button to the long axis' slice), values, solid
/// component; nothing until it holds a pixel.
fn metrics_line(view: MetricsView, seg: SegmentationState, number: u8) -> impl IntoView {
    let active = seg.active();
    move || {
        let m = view.metrics.with(|all| all.get(&number).cloned())?;
        let text = summary(&m, view.unit, view.has_values, lang());
        let slice = m.axis_slice;
        let seg = seg.clone();
        let pending = m.values.is_none() && view.has_values;
        let axis_label = move || tr("Aller à la coupe du grand axe");
        Some(view! {
            <div
                class="segment-metrics"
                data-testid="segment-metrics"
                data-segment=number.to_string()
                data-volume-mm3=attr_value(m.volume_mm3)
                data-long-mm=attr_value(m.long_axis_mm)
                data-short-mm=attr_value(m.short_axis_mm)
                data-mean-diameter-mm=attr_value(m.mean_diameter_mm)
                data-mean-value=m.values.as_ref().map(|v| attr_value(v.mean))
                data-std-dev=m.values.as_ref().map(|v| attr_value(v.std_dev))
                data-solid-volume-mm3=m.solid.as_ref().filter(|_| !pending).map(|s| attr_value(s.volume_mm3))
                data-solid-mean-diameter-mm=m.solid.as_ref().filter(|_| !pending).map(|s| attr_value(s.mean_diameter_mm))
                data-pending=pending.to_string()
                data-in-pixels=m.in_pixels.to_string()
                data-axis-slice=slice.to_string()
                data-components=m.components_on_axis_slice.to_string()
            >
                <span>{text.size}</span>
                " · "
                <button
                    class="link"
                    data-testid="segment-axis-slice"
                    title=axis_label
                    aria-label=axis_label
                    on:click=move |ev| {
                        ev.stop_propagation();
                        active.set(number);
                        view.on_axis.run((seg.clone(), number, Some(slice)));
                    }
                >
                    {text.axes}
                </button>
                {text.note.map(|note| view! { " · " <span class="metrics-note">{note}</span> })}
                {text.values.map(|values| view! {
                    " · "
                    <span class:metrics-note=pending>{values}</span>
                })}
                {text.solid.map(|solid| view! { <span class="segment-solid">{solid}</span> })}
            </div>
        })
    }
}

/// Under segment `number` of a layer derived from a SEG (BF-30): once
/// changed since the derivation, what was added and removed against its
/// source and their Dice (`seg-delta`), or only that it changed while the
/// comparison is unavailable (`seg-modified`).
fn delta_line(seg: SegmentationState, number: u8) -> AnyView {
    let (modified, comparison) = (seg.modified(), seg.comparison());
    (move || {
        if seg.derived() != Some(false) || !modified.with(|m| m.contains(&number)) {
            return None;
        }
        let delta = comparison.with(|c| match c {
            Comparison::Ready(deltas) => deltas.get(&number).copied().filter(|d| d.changed()),
            _ => None,
        });
        Some(match delta {
            Some(delta) => view! {
                <div
                    class="seg-delta"
                    data-testid="seg-delta"
                    data-number=number.to_string()
                    data-added-mm3=attr_value(delta.added.mm3)
                    data-removed-mm3=attr_value(delta.removed.mm3)
                    data-source-mm3=attr_value(delta.source.mm3)
                    data-current-mm3=attr_value(delta.current.mm3)
                    data-dice=format!("{:.4}", delta.dice())
                    title=tr("Par rapport à la source : volume ajouté, volume retiré, Dice")
                >
                    {delta_text(&delta, lang())}
                </div>
            }
            .into_any(),
            None => view! {
                <div class="seg-delta pending" data-testid="seg-modified" data-number=number.to_string()>
                    {tr("modifié")}
                </div>
            }
            .into_any(),
        })
    })
    .into_any()
}

/// In the header of a layer derived from a SEG: how many of its segments
/// changed since the derivation, and why the comparison with the source is
/// not shown when it is not (`seg-derived-summary`).
fn derived_summary(seg: SegmentationState) -> AnyView {
    let (modified, comparison, segments) = (seg.modified(), seg.comparison(), seg.segments());
    (move || {
        if seg.derived() != Some(false) {
            return None;
        }
        let count = modified.with(|m| m.len());
        let total = segments.with(Vec::len);
        let (state, note) = comparison.with(|c| match c {
            Comparison::Ready(_) => ("ready", None),
            Comparison::Pending | Comparison::None => ("pending", Some("Comparaison en cours…")),
            Comparison::SourceNotShown => (
                "source-not-shown",
                Some("Comparaison indisponible : la source n'est plus affichée (un double-clic sur sa carte la recharge)."),
            ),
            Comparison::SourceNotFound => (
                "source-not-found",
                Some("Comparaison indisponible : source introuvable dans l'étude."),
            ),
        });
        Some(view! {
            <div
                class="seg-derived-summary"
                data-testid="seg-derived-summary"
                data-modified=count.to_string()
                data-total=total.to_string()
                data-comparison=state
            >
                <span>{modified_text(count, total, lang())}</span>
                {note.map(|note| view! { <span class="hint">{tr(note)}</span> })}
            </div>
        })
    })
    .into_any()
}

/// Button showing the middle slice of segment `number` of `seg`.
fn show_button(
    testid: &'static str,
    seg: SegmentationState,
    number: u8,
    on_show: Callback<ShowTarget>,
    before: impl Fn() + 'static,
) -> impl IntoView {
    let label = move || tr("Aller à la coupe du milieu du segment");
    view! {
        <button
            class="icon"
            data-testid=testid
            title=label
            aria-label=label
            on:click=move |ev| {
                ev.stop_propagation();
                before();
                on_show.run((seg.clone(), number));
            }
        >
            {target_icon()}
        </button>
    }
}

/// Button hiding and showing segment `number` of `seg`.
fn visibility_button(testid: &'static str, seg: SegmentationState, number: u8) -> impl IntoView {
    let segments = seg.segments();
    let shown = Signal::derive(move || {
        segments.with(|s| s.iter().any(|s| s.number == number && s.visible))
    });
    let label = move || {
        tr(if shown.get() {
            "Masquer le segment"
        } else {
            "Afficher le segment"
        })
    };
    view! {
        <button
            class="icon"
            data-testid=testid
            aria-pressed=move || shown.get().to_string()
            title=label
            aria-label=label
            on:click=move |ev| {
                ev.stop_propagation();
                seg.update_segment(number, |s| s.visible = !s.visible);
            }
        >
            {eye_icon(shown)}
        </button>
    }
}

/// « Opacité » slider and « Contour » box of a segmentation's display, with
/// the given test ids (the workflow panel and the legend each have theirs).
fn display_settings(
    opacity: RwSignal<f32>,
    outline: RwSignal<bool>,
    opacity_testid: &'static str,
    outline_testid: &'static str,
) -> impl IntoView {
    // The look chosen here is that of the next new layers (BF-28): kept once the slider is
    // let go (`change`, not each step of `input`) or the box ticked.
    let preferences = use_context::<crate::preferences::UserPreferences>();
    view! {
        <label class="setting">
            {move || tr("Opacité")}
            <input
                type="range"
                data-testid=opacity_testid
                min="0"
                max="1"
                step="0.05"
                prop:value=move || opacity.get().to_string()
                on:input=move |ev| {
                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                        opacity.set(v);
                    }
                }
                on:change=move |ev| {
                    if let (Ok(v), Some(p)) = (event_target_value(&ev).parse::<f32>(), preferences) {
                        p.update(|prefs| prefs.segmentation.opacity = Some(v.clamp(0.0, 1.0)));
                    }
                }
            />
        </label>
        <label class="setting">
            <input
                type="checkbox"
                data-testid=outline_testid
                prop:checked=move || outline.get()
                on:change=move |ev| {
                    let on = event_target_checked(&ev);
                    outline.set(on);
                    if let Some(p) = preferences {
                        p.update(|prefs| prefs.segmentation.outline = Some(on));
                    }
                }
            />
            {move || tr("Contour")}
        </label>
    }
}

#[component]
fn SegmentRow(
    seg: SegmentationState,
    segment: Segment,
    /// Shows the middle slice of a segment (target button).
    on_show: Callback<ShowTarget>,
    /// Opens the questionnaire of a segment, when one is configured.
    #[prop(optional)]
    on_characterize: Option<Callback<u8>>,
    /// Questionnaire of the workflow: once its label question is answered,
    /// the answer names the segment, which is no longer typed.
    #[prop(optional)]
    questionnaire: Option<Arc<Questionnaire>>,
    /// Measurements of the layer's segments.
    #[prop(default = None)]
    metrics: Option<MetricsView>,
    /// Retained Lung-RADS category of the layer's segments (workflow with
    /// `lungRads`).
    #[prop(default = None)]
    lung_rads: Option<Memo<BTreeMap<u8, Category>>>,
) -> impl IntoView {
    let number = segment.number;
    let metrics = metrics.map(|m| metrics_line(m, seg.clone(), number));
    let delta = delta_line(seg.clone(), number);
    let lung_rads = lung_rads.map(|retained| {
        let category = move || retained.with(|r| r.get(&number).map_or("", |c| c.label()));
        view! {
            <span
                class="segment-lung-rads"
                class:none=move || category().is_empty()
                data-testid="segment-lung-rads"
                data-category=category
                title=move || tr("Catégorie Lung-RADS retenue du segment")
            >
                {move || {
                    let c = category();
                    format!("LR {}", if c.is_empty() { "–" } else { c })
                }}
            </span>
        }
    });
    let active = seg.active();
    let answers = seg.answers();
    let named = {
        let seg = seg.clone();
        Memo::new(move |_| {
            questionnaire
                .as_ref()
                .is_some_and(|q| seg.named_by_answers(number, q))
        })
    };
    let (s1, s2, s3, s4, s5, s6) = (
        seg.clone(),
        seg.clone(),
        seg.clone(),
        seg.clone(),
        seg.clone(),
        seg,
    );
    view! {
        <li
            class="segment-row"
            class:active=move || active.get() == number
            class:hidden-segment=!segment.visible
            data-testid="segment-row"
            on:click=move |_| active.set(number)
        >
            <input
                type="color"
                data-testid="segment-color"
                aria-label=move || tr("Couleur du segment")
                prop:value=to_hex(segment.color)
                on:input=move |ev| {
                    if let Some(rgb) = from_hex(&event_target_value(&ev)) {
                        s1.update_segment(number, |s| s.color = rgb);
                    }
                }
            />
            <input
                type="text"
                class="segment-label"
                class:named=move || named.get()
                data-testid="segment-label"
                data-named=move || named.get().to_string()
                aria-label=move || tr("Nom du segment")
                readonly=move || named.get()
                title=move || named.get().then(|| tr("Nom donné par la caractérisation : modifier la caractérisation pour le changer"))
                prop:value=segment.label.clone()
                on:change=move |ev| {
                    let label = event_target_value(&ev);
                    if !named.get_untracked() && !label.trim().is_empty() {
                        s2.update_segment(number, |s| s.label = label.trim().to_owned());
                    }
                }
            />
            {on_characterize.map(|open| {
                let answered = move || answers.with(|a| a.contains_key(&number));
                view! {
                    <button
                        class="icon characterize"
                        class:todo=move || !answered()
                        data-testid="segment-characterize"
                        data-answered=move || answered().to_string()
                        title=move || tr(if answered() { "Modifier la caractérisation" } else { "À caractériser" })
                        on:click=move |ev| {
                            ev.stop_propagation();
                            open.run(number);
                        }
                    >
                        {move || if answered() { "✎" } else { "?" }}
                    </button>
                }
            })}
            {show_button("segment-show", s6, number, on_show, move || active.set(number))}
            {visibility_button("segment-visible", s3, number)}
            <button
                class="icon"
                data-testid="segment-lock"
                aria-pressed=segment.locked.to_string()
                title=move || tr(if segment.locked { "Déverrouiller" } else { "Verrouiller" })
                on:click=move |ev| {
                    ev.stop_propagation();
                    s4.update_segment(number, |s| s.locked = !s.locked);
                }
            >
                {if segment.locked { "🔒" } else { "🔓" }}
            </button>
            <button
                class="icon"
                data-testid="segment-delete"
                title=move || tr("Supprimer le segment")
                on:click=move |ev| {
                    ev.stop_propagation();
                    s5.remove_segment(number);
                }
            >
                "✕"
            </button>
            {metrics}
            {delta}
            {lung_rads}
        </li>
    }
}

/// Editable segmentations of a series (read-only ones are in the legend):
/// the one being edited and its name; the target and eye buttons are on
/// its segments.
#[component]
fn SegmentationLayers(store: SeriesStore) -> impl IntoView {
    let active = store.active_segmentation();
    let list = {
        let store = store.clone();
        move || {
            store
                .segmentations()
                .into_iter()
                .filter(|seg| !seg.read_only().get())
                .collect::<Vec<_>>()
        }
    };
    let add = store.clone();
    // A segmentation holding something is removed once confirmed.
    let pending = RwSignal::new(None::<Confirmation>);
    let removing = StoredValue::new(None::<u32>);
    let on_confirm = {
        let store = store.clone();
        Callback::new(move |()| {
            if let Some(id) = removing.get_value() {
                store.remove_segmentation(id);
            }
        })
    };
    view! {
        <div class="seg-layers" data-testid="seg-layers">
            <ConfirmDialog pending=pending on_confirm=on_confirm />
            <div class="seg-layers-header">
                <h3>{move || tr("Segmentations")}</h3>
                <button
                    data-testid="add-segmentation"
                    title=move || tr("Nouvelle segmentation superposée")
                    on:click=move |_| {
                        let n = add.segmentations().len() + 1;
                        add.add_segmentation(&format!("Segmentation {n}"));
                    }
                >
                    {move || tr("+ Nouvelle")}
                </button>
            </div>
            <ul class="segments">
                {move || {
                    list()
                        .into_iter()
                        .map(|seg| {
                            let id = seg.id();
                            let name = seg.name();
                            let store = store.clone();
                            view! {
                                <li
                                    class="segment-row layer-row"
                                    class:active=move || active.get() == id
                                    data-testid="seg-layer"
                                    on:click=move |_| active.set(id)
                                >
                                    <input
                                        type="text"
                                        class="segment-label"
                                        data-testid="seg-layer-name"
                                        aria-label=move || tr("Nom de la segmentation")
                                        prop:value=move || name.get()
                                        on:change=move |ev| {
                                            let value = event_target_value(&ev);
                                            if !value.trim().is_empty() {
                                                name.set(value.trim().to_owned());
                                            }
                                        }
                                    />
                                    <button
                                        class="icon"
                                        data-testid="seg-layer-delete"
                                        title=move || tr("Supprimer la segmentation")
                                        on:click=move |ev| {
                                            ev.stop_propagation();
                                            if seg.has_content() {
                                                removing.set_value(Some(id));
                                                pending.set(Some(Confirmation {
                                                    title: tr("Supprimer la segmentation").to_owned(),
                                                    message: tr("Supprimer cette segmentation ? Les modifications non exportées seront perdues.").to_owned(),
                                                    confirm: tr("Supprimer").to_owned(),
                                                }));
                                            } else {
                                                store.remove_segmentation(id);
                                            }
                                        }
                                    >
                                        "✕"
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </div>
    }
}

/// Segmentations of `store` (its source series for an MPR plane) that hold
/// something: loaded from a SEG, exported or painted. Tracked.
pub fn shown_segmentations(store: &SeriesStore) -> Vec<SegmentationState> {
    store
        .source_store()
        .segmentations()
        .into_iter()
        .filter(|seg| seg.sop_uid().with(Option::is_some) || seg.voxels().get() > 0)
        .collect()
}

/// Segmentations of the active series, read only: the name of each, and the
/// name and colour of its segments, each with a target button showing its
/// middle slice and an eye button hiding it: all those holding something;
/// with `workflow`, the read-only ones only (SEGs loaded from the PACS), the
/// status being shown by the workflow's panel.
#[component]
pub fn SegmentationLegend(
    /// Series shown in the active viewport.
    store: Signal<Option<SeriesStore>>,
    /// Outcome of the last load or export: `Ok(message)` or `Err(message)`.
    status: RwSignal<Option<Result<String, String>>>,
    /// Shows the middle slice of a segment (target button).
    on_show: Callback<ShowTarget>,
    /// A workflow is followed: its panel lists the editable segmentations.
    #[prop(optional)]
    workflow: bool,
    /// With nothing to list, says so rather than showing nothing (the
    /// « Segmentation » tab).
    #[prop(optional)]
    empty_hint: bool,
    /// The segments the active cell's 3D leaves out (beyond 16 surfaces):
    /// their rows say so; empty when that cell is not a 3D one.
    not_in_3d: Signal<Vec<SurfaceKey>>,
    /// « Affiner… » on a read-only layer (BF-30): opens the derive dialog
    /// on it, with the store of its series.
    /// Absent: no « Affiner… » (no write access).
    #[prop(default = None)]
    on_derive: Option<Callback<(SeriesStore, SegmentationState)>>,
    /// Why « Affiner… » cannot be pressed now (a SEG loading), if so.
    #[prop(optional, into)]
    derive_blocked: Option<Signal<Option<String>>>,
) -> impl IntoView {
    let layers = move || {
        store
            .get()
            .map(|s| shown_segmentations(&s))
            .unwrap_or_default()
            .into_iter()
            .filter(|seg| !workflow || seg.read_only().get())
            .collect::<Vec<_>>()
    };
    let status_shown = move || !workflow && status.with(Option::is_some);
    let visible = move || status_shown() || !layers().is_empty();
    // Selected segmentation, by (source series, id): the one last clicked,
    // else the first listed; its active segment is the one framed.
    let picked = RwSignal::new(None::<(String, u32)>);
    let selected = Memo::new(move |_| {
        let series = store
            .get()
            .map(|s| s.source_store().series_uid().to_owned())?;
        let layers = layers();
        let picked = picked.get();
        layers
            .iter()
            .find(|seg| picked.as_ref() == Some(&(series.clone(), seg.id())))
            .or(layers.first())
            .map(SegmentationState::id)
    });
    // The segmentation whose cross was pressed, removed once confirmed.
    let pending = RwSignal::new(None::<Confirmation>);
    let removing = StoredValue::new(None::<(SeriesStore, u32)>);
    let ask_removal = move |seg: SegmentationState| {
        let Some(owner) = store.get_untracked().map(|s| s.source_store()) else {
            return;
        };
        let name = seg.name().get_untracked();
        let message = if seg.read_only().get_untracked() {
            trf(
                "Retirer « {name} » de l'affichage ? Elle reste sur le PACS : un double-clic sur sa série la recharge.",
                &[("name", name)],
            )
        } else {
            trf(
                "Retirer « {name} » ? Ce qui n'a pas été enregistré sur le PACS sera perdu.",
                &[("name", name)],
            )
        };
        removing.set_value(Some((owner, seg.id())));
        pending.set(Some(Confirmation {
            title: tr("Retirer la segmentation").to_owned(),
            message,
            confirm: tr("Retirer").to_owned(),
        }));
    };
    let on_confirm = Callback::new(move |()| {
        if let Some((owner, id)) = removing.get_value() {
            owner.remove_segmentation(id);
            // The message of its loading no longer applies.
            status.set(None);
        }
    });
    // Selects a segmentation: when it can be edited, it becomes the edited
    // one of its series.
    let select = move |id: u32| {
        let Some(owner) = store.get_untracked().map(|s| s.source_store()) else {
            return;
        };
        let editable = owner
            .segmentations()
            .iter()
            .any(|seg| seg.id() == id && !seg.read_only().get_untracked());
        if editable && owner.active_segmentation().get_untracked() != id {
            owner.active_segmentation().set(id);
        }
        picked.set(Some((owner.series_uid().to_owned(), id)));
    };
    move || {
        if !visible() {
            return empty_hint.then(|| {
                view! {
                    <section class="segmentation-panel seg-legend-empty" data-testid="seg-legend-empty" aria-label=move || tr("Segmentations")>
                        <h2>{move || tr("Segmentations")}</h2>
                        <p class="hint">{move || tr("Aucune segmentation sur la série active.")}</p>
                    </section>
                }
                .into_any()
            });
        }
        Some({
            view! {
                <section class="segmentation-panel seg-legend" data-testid="seg-legend" aria-label=move || tr("Segmentations")>
                    <ConfirmDialog pending=pending on_confirm=on_confirm />
                    <h2>{move || tr("Segmentations")}</h2>
                    {move || {
                        layers()
                            .into_iter()
                            .map(|seg| {
                                let (name, segments, active, opacity, outline) = (
                                    seg.name(),
                                    seg.segments(),
                                    seg.active(),
                                    seg.opacity(),
                                    seg.outline(),
                                );
                                let id = seg.id();
                                let heat = seg.clone();
                                let is_selected = move || selected.get() == Some(id);
                                // « Affiner… » on a layer loaded read only from a SEG.
                                let derive_button = on_derive
                                    .filter(|_| seg.sop_uid().with_untracked(Option::is_some))
                                    .map(|on_derive| {
                                        let seg = seg.clone();
                                        let read_only = seg.read_only();
                                        let blocked = move || derive_blocked.and_then(|b| b.get());
                                        move || read_only.get().then(|| {
                                            let seg = seg.clone();
                                        view! {
                                            <button
                                                class="seg-derive"
                                                data-testid="seg-derive"
                                                disabled=move || blocked().is_some()
                                                title=move || blocked().unwrap_or_else(|| tr("Créer une copie éditable de segments de cette segmentation, pour les corriger").to_owned())
                                                on:click=move |ev| {
                                                    ev.stop_propagation();
                                                    if let Some(owner) = store.get_untracked().map(|s| s.source_store()) {
                                                        on_derive.run((owner, seg.clone()));
                                                    }
                                                }
                                            >
                                                {tr("Affiner…")}
                                            </button>
                                        }
                                            .into_any()
                                        })
                                        .into_any()
                                    });
                                let summary = derived_summary(seg.clone());
                                // A long list: a filter, and all of it shown or hidden at once.
                                let query = RwSignal::new(String::new());
                                let many = move || segments.with(Vec::len) >= LEGEND_FILTER_FROM;
                                let matches = move |s: &Segment| {
                                    query.with(|q| text_matches(&s.label, &kind_text(s), q))
                                };
                                let show_all = move |visible: bool| {
                                    segments.update(|list| {
                                        for s in list.iter_mut().filter(|s| matches(s)) {
                                            s.visible = visible;
                                        }
                                    });
                                };
                                let filter_bar = move || {
                                    many().then(|| view! {
                                        <div class="seg-filter-bar" on:click=|ev| ev.stop_propagation()>
                                            <input
                                                type="search"
                                                data-testid="seg-filter"
                                                placeholder=tr("Filtrer les segments")
                                                prop:value=move || query.get()
                                                on:input=move |ev| query.set(event_target_value(&ev))
                                            />
                                            <button type="button" data-testid="seg-show-all" on:click=move |_| show_all(true)>
                                                {tr("Tout montrer")}
                                            </button>
                                            <button type="button" data-testid="seg-hide-all" on:click=move |_| show_all(false)>
                                                {tr("Tout masquer")}
                                            </button>
                                        </div>
                                    }
                                    .into_any())
                                };
                                view! {
                                    <div
                                        class="seg-legend-layer"
                                        class:selected=is_selected
                                        data-testid="seg-legend-layer"
                                        data-selected=move || is_selected().to_string()
                                        title=move || tr("Cliquer pour sélectionner cette segmentation")
                                        on:click=move |_| select(id)
                                    >
                                        <div class="seg-legend-header">
                                            <h3 data-testid="seg-legend-name">{move || name.get()}</h3>
                                            {derive_button}
                                            {(!workflow).then(|| {
                                                let seg = seg.clone();
                                                view! {
                                                    <button
                                                        class="icon seg-legend-remove"
                                                        data-testid="seg-legend-remove"
                                                        title=move || tr("Retirer cette segmentation")
                                                        aria-label=move || tr("Retirer cette segmentation")
                                                        on:click=move |ev| {
                                                            ev.stop_propagation();
                                                            ask_removal(seg.clone());
                                                        }
                                                    >
                                                        {cross_icon()}
                                                    </button>
                                                }
                                            })}
                                        </div>
                                        {summary}
                                        // Its own display, above its segments.
                                        <div class="seg-legend-display" data-testid="seg-legend-display">
                                            {display_settings(
                                                opacity,
                                                outline,
                                                "seg-legend-opacity",
                                                "seg-legend-outline",
                                            )}
                                        </div>
                                        {filter_bar}
                                        <ul class="segments">
                                            {move || {
                                                segments
                                                    .get()
                                                    .into_iter()
                                                    .filter(|s| matches(s))
                                                    .map(|segment| {
                                                        let number = segment.number;
                                                        let (show, eye) = (seg.clone(), seg.clone());
                                                        let delta = delta_line(seg.clone(), number);
                                                        // One row reads as selected: the active
                                                        // segment of the selected segmentation.
                                                        let is_active = move || is_selected() && active.get() == number;
                                                        let key = SurfaceKey::Segment { layer: id, number };
                                                        let left_out = move || not_in_3d.with(|keys| keys.contains(&key));
                                                        view! {
                                                        <li
                                                            class="legend-segment"
                                                            class:active=is_active
                                                            class:hidden-segment=!segment.visible
                                                            class:not-in-3d=left_out.clone()
                                                            data-testid="legend-segment"
                                                            data-active=move || is_active().to_string()
                                                            title=move || if left_out() {
                                                                tr("Non montré en 3D (16 objets au plus)")
                                                            } else {
                                                                tr("Cliquer pour sélectionner ce segment")
                                                            }
                                                            // Bubbles up to the segmentation, selected too.
                                                            on:click=move |_| active.set(number)
                                                        >
                                                            <span
                                                                class="legend-swatch"
                                                                data-testid="legend-color"
                                                                data-color=to_hex(segment.color)
                                                                style=format!("background: {}", to_hex(segment.color))
                                                            ></span>
                                                            <span class="legend-label" data-testid="legend-label">{segment.label}</span>
                                                            {show_button("legend-segment-show", show, number, on_show, move || {
                                                                select(id);
                                                                active.set(number);
                                                            })}
                                                            {visibility_button("legend-segment-visible", eye, number)}
                                                            {delta}
                                                        </li>
                                                    }})
                                                    .collect_view()
                                            }}
                                        </ul>
                                        // A heatmap: its window, under its segments.
                                        {move || heat.heatmap().get().then(|| view! { <HeatmapSettings seg=heat.clone() /> })}
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                    {move || status_shown().then(|| view! { <StatusMessage status=status testid="seg-status" /> })}
                </section>
            }
            .into_any()
        })
    }
}

#[component]
pub fn SegmentationPanel(
    /// Series shown in the active viewport.
    store: Signal<Option<SeriesStore>>,
    tool: RwSignal<Tool>,
    settings: SegToolSettings,
    /// Sends the active segmentation to the PACS.
    on_export: Callback<()>,
    /// Sends the active segmentation and its questionnaire report.
    on_complete: Callback<()>,
    /// Saves the active segmentation and its report as files; without it
    /// (`allowDownload` off, the default) no download button is shown.
    #[prop(default = None)]
    on_download: Option<Callback<()>>,
    /// Outcome of the last export or load: `Ok(message)` or `Err(message)`.
    status: RwSignal<Option<Result<String, String>>>,
    busy: RwSignal<bool>,
    /// Workflow being followed: its questionnaire characterises the segments.
    workflow: Workflow,
    /// Shows the middle slice of a segment (target button).
    on_show: Callback<ShowTarget>,
    /// Shows a segment on a slice (its long axis' one).
    on_show_slice: Callback<ShowSlice>,
) -> impl IntoView {
    // In an MPR plane, the source series' segmentation is edited; a
    // read-only one never is.
    let segmentation = move || {
        let store = store.get()?.source_store();
        store.stack()?.ok()?;
        store.segmentation().filter(|seg| !seg.read_only().get())
    };
    let tool_button = move |testid: &'static str, label: &'static str, value: Tool| {
        view! {
            <button
                class="tool"
                class:active=move || tool.get() == value
                aria-pressed=move || (tool.get() == value).to_string()
                data-testid=testid
                on:click=move |_| tool.set(value)
            >
                {move || tr(label)}
            </button>
        }
    };
    let number_input = move |testid: &'static str, value: Signal<f64>, set: Callback<f64>| {
        view! {
            <input
                type="number"
                data-testid=testid
                prop:value=move || value.get().to_string()
                on:input=move |ev| {
                    if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                        set.run(v);
                    }
                }
            />
        }
    };
    let questionnaire = workflow.questionnaire;
    let lung_config: Option<Arc<LungRadsConfig>> = workflow.lung_rads;
    let has_questionnaire = questionnaire.is_some();
    let row_questionnaire = questionnaire.clone();
    // Segment whose questionnaire is open.
    let editing = RwSignal::new(None::<u8>);
    let on_characterize =
        has_questionnaire.then(|| Callback::new(move |n: u8| editing.set(Some(n))));
    let radius = settings.radius_mm;
    let threshold = settings.threshold;
    // Retained Lung-RADS categories of the edited layer's segments.
    let retained_of = {
        let config = lung_config.clone();
        move |seg: &SegmentationState, store: &SeriesStore| {
            let config = config.clone()?;
            let metrics = layer_metrics(seg, store);
            let (answers, choices) = (seg.answers(), seg.lung_rads());
            Some(Memo::new(move |_| {
                metrics.with(|m| {
                    answers.with(|a| choices.with(|c| retained_categories(&config, a, c, m)))
                })
            }))
        }
    };
    // The exam's category, the highest retained (EF-21.6).
    let exam_view = lung_config.is_some().then(|| {
        let retained_of = retained_of.clone();
        let retained = Memo::new(move |_| {
            let seg = segmentation()?;
            let store = store.get()?.source_store();
            retained_of(&seg, &store)
        });
        let category = move || {
            retained
                .get()
                .and_then(|r| exam(&r.get()))
                .map_or("", Category::label)
        };
        view! {
            <p
                class="lung-rads-exam"
                data-testid="lung-rads-exam"
                data-category=category
                title=move || tr("Catégorie Lung-RADS la plus haute des segments (choix du lecteur, sinon proposition)")
            >
                {move || {
                    let c = category();
                    let c = if c.is_empty() { tr("aucune").to_owned() } else { c.to_owned() };
                    trf("Lung-RADS de l'examen : {c}", &[("c", c)])
                }}
            </p>
        }
    });

    view! {
        <section class="segmentation-panel" data-testid="segmentation-panel" aria-label=move || tr("Segmentation")>
            <h2>{move || tr("Segmentation")}</h2>
            {exam_view}
            <div class="seg-tools">
                {tool_button("tool-brush", "Pinceau", Tool::Brush)}
                {tool_button("tool-eraser", "Gomme", Tool::Eraser)}
                {tool_button("tool-threshold", "Seuil", Tool::ThresholdBrush)}
                {tool_button("tool-scissors", "Ciseaux", Tool::Scissors)}
                {tool_button("tool-fill", "Remplir", Tool::Fill)}
                {tool_button("tool-contour", "Crayon", Tool::Contour)}
            </div>
            {move || (tool.get() == Tool::Contour).then(|| view! {
                <p class="hint">{move || tr("Tracer un contour fermé : il est rempli au relâchement (Maj : effacer).")}</p>
            })}
            <label class="setting">
                {move || tr("Rayon (mm)")}
                {number_input(
                    "brush-radius",
                    Signal::derive(move || radius.get()),
                    Callback::new(move |v: f64| radius.set(v.clamp(0.5, 200.0))),
                )}
            </label>
            <label class="setting">
                {move || tr("Seuil")}
                {number_input(
                    "threshold-min",
                    Signal::derive(move || f64::from(threshold.get().0)),
                    Callback::new(move |v: f64| threshold.update(|t| t.0 = v as f32)),
                )}
                "–"
                {number_input(
                    "threshold-max",
                    Signal::derive(move || f64::from(threshold.get().1)),
                    Callback::new(move |v: f64| threshold.update(|t| t.1 = v as f32)),
                )}
            </label>
            {move || {
                let store = store.get()?.source_store();
                store.stack()?.ok()?;
                Some(view! { <SegmentationLayers store=store /> })
            }}
            {move || match segmentation() {
                None => view! { <p class="hint">{move || tr("Aucune série segmentable dans le viewport actif.")}</p> }.into_any(),
                Some(seg) => {
                    let (add, undo, redo, interpolate, refined) =
                        (seg.clone(), seg.clone(), seg.clone(), seg.clone(), seg.clone());
                    let can = {
                        let seg = seg.clone();
                        Memo::new(move |_| seg.can_undo_redo())
                    };
                    let opacity = seg.opacity();
                    let outline = seg.outline();
                    let segments = seg.segments();
                    let row_questionnaire = row_questionnaire.clone();
                    let lung_rads = store
                        .get_untracked()
                        .and_then(|store| retained_of(&seg, &store.source_store()));
                    let metrics = store.get_untracked().and_then(|store| {
                        let store = store.source_store();
                        let stack = store.stack()?.ok()?;
                        Some(MetricsView {
                            metrics: layer_metrics(&seg, &store),
                            unit: crate::reports::value_unit(stack.instances.first()?),
                            has_values: has_values(&stack),
                            on_axis: on_show_slice,
                        })
                    });
                    view! {
                        {derived_summary(seg.clone())}
                        <ul class="segments">
                            {move || {
                                segments
                                    .get()
                                    .into_iter()
                                    .map(|segment| match (on_characterize, row_questionnaire.clone()) {
                                        (Some(open), Some(q)) => view! { <SegmentRow seg=seg.clone() segment=segment on_show=on_show on_characterize=open questionnaire=q metrics=metrics lung_rads=lung_rads /> }.into_any(),
                                        (Some(open), None) => view! { <SegmentRow seg=seg.clone() segment=segment on_show=on_show on_characterize=open metrics=metrics lung_rads=lung_rads /> }.into_any(),
                                        (None, _) => view! { <SegmentRow seg=seg.clone() segment=segment on_show=on_show metrics=metrics lung_rads=lung_rads /> }.into_any(),
                                    })
                                    .collect_view()
                            }}
                        </ul>
                        <button data-testid="add-segment" on:click=move |_| add.add_segment()>
                            {move || tr("+ Segment")}
                        </button>
                        {display_settings(opacity, outline, "seg-opacity", "seg-outline")}
                        <button
                            data-testid="interpolate"
                            title=move || tr("Remplit les coupes vides entre deux coupes contourées du segment actif, dans l'orientation de la vue active (axiale, coronale, sagittale ou oblique)")
                            on:click=move |_| {
                                let setup = store.get_untracked().and_then(|view| interpolation_setup(&view));
                                let (spacing, preferred, native, oblique) = match setup {
                                    Some(s) => (s.spacing, s.preferred, Some(s.native), s.oblique),
                                    None => ((1.0, 1.0, 1.0), None, None, None),
                                };
                                let oblique = oblique.as_ref().map(|(volume, grid)| (volume.as_ref(), grid));
                                status.set(Some(match interpolate.interpolate_in(spacing, preferred, oblique) {
                                    Ok((0, _)) => Ok(tr("Interpolation : aucune coupe à compléter.").into()),
                                    Ok((n, Interpolated::Oblique)) => Ok(trf(
                                        "Interpolation : {n} coupe(s) {orientation} complétée(s).",
                                        &[("n", n.to_string()), ("orientation", tr("obliques").to_owned())],
                                    )),
                                    Ok((n, Interpolated::Axis(axis))) => Ok(match native {
                                        Some(native) => trf(
                                            "Interpolation : {n} coupe(s) {orientation} complétée(s).",
                                            &[("n", n.to_string()), ("orientation", orientation_of(axis.direction(&native)))],
                                        ),
                                        None => trf("Interpolation : {n} coupe(s) complétée(s).", &[("n", n.to_string())]),
                                    }),
                                    Err(e) => Err(e),
                                }));
                            }
                        >
                            {move || tr("Interpoler entre les coupes")}
                        </button>
                        {store.get_untracked().map(|store| view! {
                            <SegRefineTools
                                store=store.source_store()
                                seg=refined.clone()
                                settings=settings.refine
                                status=status
                            />
                        })}
                        <div class="seg-history">
                            <button
                                data-testid="undo"
                                title=move || tr("Annuler (Ctrl+Z)")
                                disabled=move || !can.get().0
                                on:click=move |_| undo.undo()
                            >
                                {move || tr("↶ Annuler")}
                            </button>
                            <button
                                data-testid="redo"
                                title=move || tr("Rétablir (Ctrl+Maj+Z)")
                                disabled=move || !can.get().1
                                on:click=move |_| redo.redo()
                            >
                                {move || tr("↷ Rétablir")}
                            </button>
                        </div>
                    }
                        .into_any()
                }
            }}
            {move || {
                let number = editing.get()?;
                let seg = segmentation()?;
                let questionnaire = questionnaire.clone()?;
                let metrics = store.get_untracked().and_then(|store| {
                    let store = store.source_store();
                    let stack = store.stack()?.ok()?;
                    Some(DialogMetrics {
                        metrics: layer_metrics(&seg, &store),
                        unit: crate::reports::value_unit(stack.instances.first()?),
                        has_values: has_values(&stack),
                    })
                });
                Some(view! {
                    <QuestionnaireDialog
                        seg=seg
                        number=number
                        questionnaire=questionnaire
                        on_close=Callback::new(move |()| editing.set(None))
                        metrics=metrics
                        lung_rads=lung_config.clone()
                    />
                })
            }}
            {has_questionnaire.then(|| view! {
                // Nothing drawn yet: the reader can state that there is
                // nothing to draw, and « Terminer » then reports the series
                // without segment.
                {move || {
                    let seg = segmentation()?;
                    (seg.voxels().get() == 0).then(|| {
                        let confirmed = seg.no_segment();
                        view! {
                            <button
                                class="no-segment"
                                class:active=move || confirmed.get()
                                data-testid="confirm-no-segment"
                                aria-pressed=move || confirmed.get().to_string()
                                title=move || tr("Confirme que la série ne contient aucun segment à mettre : « Terminer » génère alors un SR sans segmentation")
                                disabled=move || busy.get()
                                on:click=move |_| {
                                    confirmed.update(|c| *c = !*c);
                                    status.set(None);
                                }
                            >
                                {move || tr(if confirmed.get() { "✓ Aucun segment à mettre" } else { "Aucun segment à mettre" })}
                            </button>
                        }
                    })
                }}
                <button
                    class="primary"
                    data-testid="complete-seg"
                    title=move || tr("Génère la segmentation (SEG) et les caractérisations (SR), vérifiées et complètes ; « Exporter vers le PACS » les envoie")
                    disabled=move || busy.get() || segmentation().is_none()
                    on:click=move |_| on_complete.run(())
                >
                    {move || tr("Terminer : SEG + SR")}
                </button>
                {move || {
                    let seg = segmentation()?;
                    if seg.confirms_no_segment() {
                        return None;
                    }
                    let total = seg.segments().with(Vec::len);
                    let done = seg.answers().with(|a| a.len());
                    (done < total).then(|| view! {
                        <p class="hint" data-testid="todo-count">
                            {trf("{n} segment(s) à caractériser.", &[("n", (total - done).to_string())])}
                        </p>
                    })
                }}
            })}
            <button
                class="primary"
                data-testid="export-seg"
                disabled=move || busy.get() || segmentation().is_none()
                on:click=move |_| on_export.run(())
            >
                {move || tr(if busy.get() { "Envoi…" } else { "Exporter vers le PACS" })}
            </button>
            {on_download.map(|on_download| view! {
                <button
                    class="download"
                    data-testid="download-seg"
                    title=move || tr("Télécharge la segmentation (SEG) et ses caractérisations (SR) en fichiers DICOM")
                    disabled=move || busy.get() || segmentation().is_none()
                    on:click=move |_| on_download.run(())
                >
                    {download_icon()}
                    {move || tr("Télécharger")}
                </button>
            })}
            <StatusMessage status=status testid="seg-status" />
        </section>
    }
}

/// The grid an interpolation works on, from the active cell ([`interpolation_setup`]).
struct InterpolationSetup {
    /// Column, row and slice spacing in mm.
    spacing: (f64, f64, f64),
    /// The axis of the view's planes (`None` on an oblique plane).
    preferred: Option<InterpolationAxis>,
    /// The plane of the grid's images.
    native: ImagePlane,
    /// On an oblique MPR plane: the volume of the grid's stack and the view's grid.
    oblique: Option<(Arc<Volume>, PlaneGrid)>,
}

/// What « Interpoler entre les coupes » needs from the series of the active cell `view` (a
/// native stack, or an MPR plane of one): the grid's column, row and slice spacing in mm, the
/// axis of the view's planes in that grid (`None` on an oblique plane), the plane of the
/// grid's images and, on an oblique plane, its volume and grid.
fn interpolation_setup(view: &SeriesStore) -> Option<InterpolationSetup> {
    let stack = view.source_store().stack()?.ok()?;
    let native = stack.plane(0)?;
    let slice = crate::rtstruct::geometry_reference(&stack)
        .spacing
        .unwrap_or(1.0);
    let spacing = (native.col_spacing, native.row_spacing, slice);
    let view_normal = view.stack()?.ok()?.plane(0).map(|p| p.normal());
    let preferred = view_normal.and_then(|n| InterpolationAxis::of_view(&native, n));
    let oblique = view
        .mpr()
        .and_then(|(_, volume, grid)| (!grid.is_lattice()).then_some((volume, grid)));
    Some(InterpolationSetup {
        spacing,
        preferred,
        native,
        oblique,
    })
}

/// The orientation (« axiales », « coronales », « sagittales ») of planes that follow one
/// another along `direction` (patient space, LPS): by its largest component.
fn orientation_of(direction: Vec3) -> String {
    let (x, y, z) = (direction.x.abs(), direction.y.abs(), direction.z.abs());
    if z >= x && z >= y {
        tr("axiales")
    } else if y >= x {
        tr("coronales")
    } else {
        tr("sagittales")
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colors_roundtrip() {
        assert_eq!(to_hex([230, 25, 75]), "#e6194b");
        assert_eq!(from_hex("#e6194b"), Some([230, 25, 75]));
        assert_eq!(from_hex("e6194b"), None);
        assert_eq!(from_hex("#e619"), None);
    }
}
