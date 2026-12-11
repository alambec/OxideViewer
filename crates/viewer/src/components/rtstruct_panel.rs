//! « RT Struct » tab: the structure sets loaded in the workspace, those of
//! the active series first, each structure with its colour, name, type, a
//! target button (go to it) and an eye button (hide or show it everywhere,
//! the 3D view included). While the active cell is a 3D one, the rows of the
//! structures it leaves out (beyond 16 surfaces) say so (`not-in-3d`).

use leptos::prelude::*;
use oxideviewer_core::rtstruct::{RoiStatus, RtNotice};
use oxideviewer_core::study::SeriesSummary;

use crate::components::confirm_dialog::{ConfirmDialog, Confirmation};
use crate::components::icons::{cross_icon, eye_icon, target_icon};
use crate::components::status_message::StatusMessage;
use crate::i18n::{tr, trf};
use crate::rtstruct::{MAX_FILL_OPACITY, StructureSet, StructureSets, instance_label};
use crate::vrt_surfaces::SurfaceKey;

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Why a structure is not drawn, translated.
fn status_reason(status: RoiStatus) -> Option<&'static str> {
    match status {
        RoiStatus::Shown => None,
        RoiStatus::OtherFrame => Some(tr("Structure dans un autre repère que la série")),
        RoiStatus::NoContour => Some(tr("Structure sans contour")),
        RoiStatus::Unsupported => Some(tr("Contours non pris en charge")),
    }
}

/// A notice of the decoder or of the geometry, translated.
pub fn notice_text(notice: &RtNotice) -> String {
    match notice {
        RtNotice::MalformedContour { roi, index } => trf(
            "Structure {roi} : contour {n} illisible, ignoré",
            &[("roi", roi.to_string()), ("n", (index + 1).to_string())],
        ),
        RtNotice::PointCount { roi, index } => trf(
            "Structure {roi} : nombre de points du contour {n} incohérent",
            &[("roi", roi.to_string()), ("n", (index + 1).to_string())],
        ),
        RtNotice::MissingContours { roi } => trf(
            "Structure {roi} : aucun contour",
            &[("roi", roi.to_string())],
        ),
        RtNotice::OrphanContours { roi } => trf(
            "Contours d'une structure {roi} non déclarée, ignorés",
            &[("roi", roi.to_string())],
        ),
        RtNotice::UnsupportedKind { roi, kind } => trf(
            "Structure {roi} : contours {kind} non affichés",
            &[("roi", roi.to_string()), ("kind", kind.clone())],
        ),
        RtNotice::NonPlanar { roi, index } => trf(
            "Structure {roi} : contour {n} non plan, ignoré",
            &[("roi", roi.to_string()), ("n", (index + 1).to_string())],
        ),
    }
}

/// `DD/MM/YYYY` of a DICOM date, else nothing.
fn format_date(da: &str) -> String {
    match (da.get(0..4), da.get(4..6), da.get(6..8)) {
        (Some(y), Some(m), Some(d)) => format!("{d}/{m}/{y}"),
        _ => String::new(),
    }
}

#[component]
fn StructureSetView(
    set: StructureSet,
    /// The set is drawn on the active cell's series.
    on_active: bool,
    series: Signal<Vec<SeriesSummary>>,
    on_show: Callback<(String, i32)>,
    on_instance: Callback<(String, String)>,
    /// The cross of the set: (SOP, title), removed once confirmed.
    on_remove: Callback<(String, String)>,
    /// The objects the active 3D cell leaves out.
    not_in_3d: Signal<Vec<SurfaceKey>>,
) -> impl IntoView {
    let title = {
        let t = set.header.title();
        if t.is_empty() {
            tr("Structure set").to_string()
        } else {
            t.to_string()
        }
    };
    let referenced = set.referenced_series.clone();
    let series_number = move || {
        series.with(|list| {
            list.iter()
                .find(|s| s.series_uid == referenced)
                .and_then(|s| s.series_number)
        })
    };
    let date = format_date(&set.header.date);
    let meta = move || {
        let on = match series_number() {
            Some(n) => trf("série n° {n}", &[("n", n.to_string())]),
            None => tr("série de référence").to_string(),
        };
        let place = if on_active {
            on
        } else {
            trf("sur la {on}, pas dans la case active", &[("on", on)])
        };
        [date.clone(), place]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let sop = set.sop_uid.clone();
    let remove = (sop.clone(), title.clone());
    let instances = set.instances.clone();
    let selector = (instances.len() > 1).then(|| {
        let current = sop.clone();
        let instance_sop = sop.clone();
        view! {
            <select
                class="rt-instance-select"
                data-testid="rt-instance-select"
                aria-label=move || tr("Instance du structure set")
                on:change=move |ev| on_instance.run((instance_sop.clone(), event_target_value(&ev)))
            >
                {instances
                    .iter()
                    .map(|i| {
                        view! {
                            <option value=i.sop_uid.clone() selected=i.sop_uid == current>
                                {instance_label(i)}
                            </option>
                        }
                    })
                    .collect_view()}
            </select>
        }
    });
    let notices: Vec<String> = set
        .header
        .notices
        .iter()
        .chain(&set.geometry.notices)
        .map(notice_text)
        .collect();
    let notices_view = (!notices.is_empty()).then(|| {
        let count = notices.len();
        view! {
            <details class="rt-notices" data-testid="rt-notices">
                <summary>{move || trf("{n} avis", &[("n", count.to_string())])}</summary>
                <ul>{notices.iter().map(|n| view! { <li>{n.clone()}</li> }).collect_view()}</ul>
            </details>
        }
    });
    let (hidden, selected) = (set.hidden, set.selected);
    // « Tout montrer » / « Tout masquer », when the set has drawable structures.
    let visibility = (!set.drawable().is_empty()).then(|| {
        let (for_show, for_hide) = (set.clone(), set.clone());
        let (shown_set, hidden_set) = (set.clone(), set.clone());
        view! {
            <div class="rt-visibility">
                <button
                    type="button"
                    class="pet-preset"
                    data-testid="rt-show-all"
                    prop:disabled=move || shown_set.all_shown()
                    on:click=move |_| for_show.show_all()
                >
                    {move || tr("Tout montrer")}
                </button>
                <button
                    type="button"
                    class="pet-preset"
                    data-testid="rt-hide-all"
                    prop:disabled=move || hidden_set.all_hidden()
                    on:click=move |_| for_hide.hide_all()
                >
                    {move || tr("Tout masquer")}
                </button>
            </div>
        }
    });
    let rows = set
        .geometry
        .rois
        .iter()
        .map(|roi| {
            let number = roi.number;
            let shown_status = roi.status == RoiStatus::Shown;
            let shown = Signal::derive(move || hidden.with(|h| !h.contains(&number)));
            let kind = roi.interpreted_type.clone().unwrap_or_default();
            let reason = status_reason(roi.status);
            let show_sop = sop.clone();
            let key = SurfaceKey::Structure {
                set: sop.clone(),
                roi: number,
            };
            let left_out = Signal::derive(move || not_in_3d.with(|keys| keys.contains(&key)));
            let title = move || {
                reason.or_else(|| {
                    left_out
                        .get()
                        .then(|| tr("Non montrée en 3D (16 objets au plus)"))
                })
            };
            let buttons = shown_status.then(|| {
                let target_label = move || tr("Aller à la structure");
                let eye_label = move || {
                    tr(if shown.get() {
                        "Masquer la structure"
                    } else {
                        "Afficher la structure"
                    })
                };
                view! {
                    <button
                        class="icon"
                        data-testid="rt-roi-show"
                        title=target_label
                        aria-label=target_label
                        on:click=move |ev| {
                            ev.stop_propagation();
                            on_show.run((show_sop.clone(), number));
                        }
                    >
                        {target_icon()}
                    </button>
                    <button
                        class="icon"
                        data-testid="rt-roi-visible"
                        aria-pressed=move || shown.get().to_string()
                        title=eye_label
                        aria-label=eye_label
                        on:click=move |ev| {
                            ev.stop_propagation();
                            hidden.update(|h| {
                                if !h.remove(&number) {
                                    h.insert(number);
                                }
                            });
                        }
                    >
                        {eye_icon(shown)}
                    </button>
                }
            });
            // A structure selected elsewhere (a click on its contour) comes
            // into view in the list.
            let row_ref = NodeRef::<leptos::html::Li>::new();
            Effect::new(move |was: Option<bool>| {
                let now = selected.get() == Some(number);
                if now
                    && was == Some(false)
                    && let Some(el) = row_ref.get_untracked()
                {
                    let options = web_sys::ScrollIntoViewOptions::new();
                    options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                    el.scroll_into_view_with_scroll_into_view_options(&options);
                }
                now
            });
            view! {
                <li
                    node_ref=row_ref
                    class="legend-segment rt-roi-row"
                    class:active=move || selected.get() == Some(number)
                    class:hidden-segment=move || !shown_status || !shown.get()
                    class:not-in-3d=move || left_out.get()
                    data-testid="rt-roi-row"
                    data-roi=number
                    data-status=roi.status.key()
                    title=title
                    on:click=move |_| {
                        if shown_status {
                            selected.set(Some(number));
                        }
                    }
                >
                    <span
                        class="legend-swatch"
                        data-testid="rt-roi-color"
                        data-color=hex(roi.color)
                        style=format!("background: {}", hex(roi.color))
                    ></span>
                    <span class="legend-label" data-testid="rt-roi-name">{roi.name.clone()}</span>
                    <span class="rt-roi-type" data-testid="rt-roi-type">{kind}</span>
                    {buttons}
                </li>
            }
        })
        .collect_view();
    view! {
        <div class="seg-legend-layer rt-set" class:other-series=!on_active data-testid="rt-set" data-sop=sop.clone()>
            <div class="seg-legend-header">
                <h3 data-testid="rt-set-title">{title}</h3>
                <button
                    class="icon rt-remove"
                    data-testid="rt-remove"
                    title=move || tr("Retirer ce structure set")
                    aria-label=move || tr("Retirer ce structure set")
                    on:click=move |_| on_remove.run(remove.clone())
                >
                    {cross_icon()}
                </button>
            </div>
            <p class="rt-set-meta" data-testid="rt-set-meta">{meta}</p>
            {selector}
            {visibility}
            <ul class="segments">{rows}</ul>
            {notices_view}
        </div>
    }
}

#[component]
pub fn RtStructPanel(
    sets: StructureSets,
    /// Series whose sets the active cell draws (the source series of an MPR
    /// plane, the PET fused there).
    active_series: Signal<Vec<String>>,
    /// Series of the study (numbers of the referenced series).
    series: Signal<Vec<SeriesSummary>>,
    /// Target button of a structure: (structure set SOP, ROI number).
    on_show: Callback<(String, i32)>,
    /// Another instance chosen for a structure set: (current SOP, new SOP).
    on_instance: Callback<(String, String)>,
    /// Outcome of the last load.
    status: RwSignal<Option<Result<String, String>>>,
    /// The structures the active cell's 3D leaves out (beyond 16 surfaces):
    /// their rows say so; empty when that cell is not a 3D one.
    not_in_3d: Signal<Vec<SurfaceKey>>,
) -> impl IntoView {
    let settings = sets.settings();
    // The structure set whose cross was pressed, removed once confirmed.
    let pending = RwSignal::new(None::<Confirmation>);
    let removing = StoredValue::new(None::<String>);
    let on_remove = Callback::new(move |(sop, title): (String, String)| {
        removing.set_value(Some(sop));
        pending.set(Some(Confirmation {
            title: tr("Retirer le structure set").to_owned(),
            message: trf(
                "Retirer « {name} » de l'affichage ? Il reste sur le PACS : un double-clic sur sa série le recharge.",
                &[("name", title)],
            ),
            confirm: tr("Retirer").to_owned(),
        }));
    });
    let on_confirm = Callback::new(move |()| {
        if let Some(sop) = removing.get_value() {
            sets.remove(&sop);
        }
    });
    let ordered = move || {
        let active = active_series.get();
        let mut list: Vec<(StructureSet, bool)> = sets
            .sets()
            .get()
            .into_iter()
            .map(|s| {
                let on = active.contains(&s.referenced_series);
                (s, on)
            })
            .collect();
        list.sort_by_key(|(_, on)| !on);
        list
    };
    view! {
        <section class="segmentation-panel rt-panel" data-testid="rt-panel" aria-label=move || tr("Structures RT")>
            <ConfirmDialog pending=pending on_confirm=on_confirm />
            <h2>{move || tr("Structures RT")}</h2>
            {move || {
                let list = ordered();
                if list.is_empty() {
                    view! {
                        <p class="rt-empty" data-testid="rt-empty">
                            {move || tr("Aucun RTSTRUCT chargé : double-cliquer une série RTSTRUCT.")}
                        </p>
                    }
                    .into_any()
                } else {
                    list.into_iter()
                        .map(|(set, on_active)| {
                            view! {
                                <StructureSetView
                                    set=set
                                    on_active=on_active
                                    series=series
                                    on_show=on_show
                                    on_instance=on_instance
                                    on_remove=on_remove
                                    not_in_3d=not_in_3d
                                />
                            }
                        })
                        .collect_view()
                        .into_any()
                }
            }}
            {move || (!sets.sets().with(Vec::is_empty)).then(|| view! {
                <label class="rt-fill">
                    {move || tr("Remplissage")}
                    <input
                        type="range"
                        data-testid="rt-fill"
                        min="0"
                        max=MAX_FILL_OPACITY
                        step="0.05"
                        prop:value=move || settings.get().fill_opacity.to_string()
                        on:input=move |ev| {
                            if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                settings.update(|s| s.fill_opacity = v.clamp(0.0, MAX_FILL_OPACITY));
                            }
                        }
                    />
                </label>
            })}
            <StatusMessage status=status testid="rt-panel-status" />
        </section>
    }
}
