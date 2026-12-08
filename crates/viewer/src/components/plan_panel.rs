//! « Plan » tab of the right panel: the RT Plans of the study, and for each
//! one read: its header, prescription and dose references, fractionation,
//! the structure set it references (« Charger » when it is not loaded,
//! `on_load_structures`), beams (radiation, energy, gantry, collimator,
//! couch, meterset; the eye of each, `LoadedPlan::hidden_beams`, and its
//! « Vue du faisceau », `on_beam_view`; its field and what the 3D says of it,
//! `beam_field_text` and `beam_notes` at its shown control point; its applicator
//! and blocks, `applicator_text`, `blocks_text`; an ion beam's line,
//! `ion_text`: layers, spots, meterset in its Primary Dosimeter Unit, scan
//! mode, snout, range shifter, virtual source-axis distances; the control
//! points of the chosen one, `ControlPoints` — its energy layers for an ion
//! beam with layers, `plan-layer` —, while a 3D cell shows a CT or an MR of
//! the plan's frame), isocentres (go to one; their markers on the images) and
//! the doses computed for it; a plan no CT or MR of the study shares the frame
//! of says so.

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::rtplan::{RtPlan, field};
use oxideviewer_core::study::SeriesSummary;

use crate::components::icons::{beam_view_icon, cross_icon, eye_icon, target_icon};
use crate::i18n::{tr, trf};
use crate::plans::{
    LoadedPlan, Plans, accessories_text, angle, applicator_text, approval_text, beam_field_text,
    beam_meterset_text, beam_notes, bev_refusal, blocks_text, class_text, gantry_text, gy_text,
    ion_layers, ion_text, layer_text, layers_text, point_text, position_text, prescription_text,
    radiation_text, step_count, step_point, tilt_text,
};

/// A dose series and the plan it was computed for.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanDose {
    pub series_uid: String,
    pub label: String,
    /// SOP Instance UIDs of the plans its instances reference.
    pub plans: Vec<String>,
}

#[component]
pub fn PlanPanel(
    /// RTPLAN series of the study.
    plan_series: Signal<Vec<SeriesSummary>>,
    plans: Plans,
    /// Outcome of the last opening.
    status: Signal<Option<Result<String, String>>>,
    /// Reads the newest plan of a series.
    on_open: Callback<String>,
    /// Shows an isocentre in the active cell.
    on_show_iso: Callback<Vec3>,
    /// Looks at the CT (else the MR) of the plan's frame of reference from a beam's source:
    /// (plan SOP, beam number).
    on_beam_view: Callback<(String, Option<i32>)>,
    /// Frames of reference of the series shown in 3D by the visible cells: the
    /// chosen beam of a plan of one of them has its control points' slider.
    frames_in_3d: Signal<Vec<String>>,
    /// Frames of reference of the study's CT and MR series, once each one's
    /// metadata is read (`None` until then): a plan of none of them has
    /// nothing in 3D (no beam, no beam's-eye view), which its card says.
    vrt_frames: Signal<Option<Vec<String>>>,
    /// RT Dose series of the study and the plans they reference.
    doses: Signal<Vec<PlanDose>>,
    /// Overlays a dose series.
    on_open_dose: Callback<String>,
    /// Names of the loaded structure sets: (SOP, name).
    structure_sets: Signal<Vec<(String, String)>>,
    /// Loads the structure set a plan references (its SOP Instance UID).
    on_load_structures: Callback<String>,
) -> impl IntoView {
    let loaded = plans.list();
    // Series not read yet.
    let unread = Memo::new(move |_| {
        let read: Vec<String> = loaded.with(|l| l.iter().map(|p| p.series_uid.clone()).collect());
        plan_series.with(|list| {
            list.iter()
                .filter(|s| !read.contains(&s.series_uid))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    view! {
        <section class="segmentation-panel plan-panel" data-testid="plan-panel" aria-label=move || tr("Plan RT")>
            <h2>{move || tr("Plan RT")}</h2>
            {move || {
                let list = unread.get();
                (!list.is_empty()).then(|| view! {
                    <ul class="plan-unread">
                        {list.into_iter().map(|s| {
                            let uid = s.series_uid.clone();
                            let label = if s.description.is_empty() { tr("Plan").to_owned() } else { s.description.clone() };
                            view! {
                                <li class="plan-unread-row" data-testid="plan-series" data-series=s.series_uid.clone()>
                                    <span class="plan-unread-label">{label}</span>
                                    <button
                                        type="button"
                                        class="pet-preset"
                                        data-testid="plan-open"
                                        on:click=move |_| on_open.run(uid.clone())
                                    >
                                        {move || tr("Lire")}
                                    </button>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                })
            }}
            <For each=move || loaded.get() key=|p| p.sop_uid.clone() let:p>
                <PlanCard
                    loaded=p
                    plans=plans
                    on_show_iso=on_show_iso
                    on_beam_view=on_beam_view
                    frames_in_3d=frames_in_3d
                    vrt_frames=vrt_frames
                    doses=doses
                    on_open_dose=on_open_dose
                    structure_sets=structure_sets
                    on_load_structures=on_load_structures
                />
            </For>
            {move || status.get().map(|s| {
                let (class, text) = match s {
                    Ok(t) => ("pet-status-line", t),
                    Err(t) => ("pet-status-line error", t),
                };
                view! { <p class=class data-testid="plan-status">{text}</p> }
            })}
        </section>
    }
}

#[component]
fn PlanCard(
    loaded: LoadedPlan,
    plans: Plans,
    on_show_iso: Callback<Vec3>,
    on_beam_view: Callback<(String, Option<i32>)>,
    frames_in_3d: Signal<Vec<String>>,
    vrt_frames: Signal<Option<Vec<String>>>,
    doses: Signal<Vec<PlanDose>>,
    on_open_dose: Callback<String>,
    structure_sets: Signal<Vec<(String, String)>>,
    on_load_structures: Callback<String>,
) -> impl IntoView {
    let plan = loaded.plan.clone();
    // A 3D cell shows a CT or an MR of the plan's frame of reference.
    let in_3d = {
        let frame = plan.frame_of_reference_uid.clone();
        Memo::new(move |_| {
            frame
                .as_ref()
                .is_some_and(|f| frames_in_3d.with(|frames| frames.contains(f)))
        })
    };
    // No CT or MR of the study lies in the plan's frame of reference (judged
    // once every one's metadata is read; a plan without a frame has none): nothing
    // of it in 3D, no beam's-eye view.
    let no_3d = {
        let frame = plan.frame_of_reference_uid.clone();
        Memo::new(move |_| {
            vrt_frames.with(|frames| {
                frames
                    .as_ref()
                    .is_some_and(|frames| frame.as_ref().is_none_or(|f| !frames.contains(f)))
            })
        })
    };
    let shown = loaded.shown;
    let hidden_beams = loaded.hidden_beams;
    let sop = loaded.sop_uid.clone();
    let remove_sop = sop.clone();
    let doses_sop = sop.clone();
    let eye_label = move || {
        tr(if shown.get() {
            "Masquer les isocentres"
        } else {
            "Afficher les isocentres"
        })
    };
    let sub = header_line(&plan);
    let status = approval_text(&plan.approval_status);
    let facts = facts(&plan);
    // The structure set it references: its name once loaded, else « non
    // chargé » and « Charger » (`on_load_structures`).
    let referenced_set = plan.referenced_structure_set.clone();
    let set_state = move || {
        let sop = referenced_set.clone()?;
        let name = structure_sets
            .with(|sets| sets.iter().find(|(s, _)| *s == sop).map(|(_, n)| n.clone()));
        Some((sop, name))
    };
    let beams = plan
        .beams
        .iter()
        .enumerate()
        .map(|(index, b)| {
            let meterset = plan.beam_meterset(b.number);
            let mu = beam_meterset_text(&plan, b);
            let mut first = vec![radiation_text(b)];
            first.push(tr(if b.is_arc() { "arc" } else { "statique" }).to_owned());
            first.push(trf("bras {a}", &[("a", gantry_text(b))]));
            if let Some(c) = b.collimator {
                first.push(trf("coll. {a}", &[("a", angle(c))]));
            }
            if let Some(c) = b.couch {
                first.push(trf("table {a}", &[("a", angle(c))]));
            }
            let table = b.table_top();
            first.extend(tilt_text(Some(table.pitch), Some(table.roll)));
            let mut second = Vec::new();
            if let Some(d) = meterset.and_then(|m| m.dose) {
                second.push(trf("{d}/fraction", &[("d", gy_text(d))]));
            }
            if let Some(p) = plan.position_of(b) {
                second.push(p.to_owned());
            }
            if let Some(sad) = b.source_axis_distance {
                second.push(trf("DSA {d} mm", &[("d", format!("{sad:.0}"))]));
            }
            if let Some(ssd) = b.ssd {
                second.push(trf("DSP {d} mm", &[("d", format!("{ssd:.1}"))]));
            }
            second.push(trf("{n} points de contrôle", &[("n", b.control_points.to_string())]));
            second.extend(layers_text(b));
            second.extend(applicator_text(b));
            second.extend(blocks_text(b));
            let accessories = accessories_text(b);
            if !accessories.is_empty() {
                second.push(accessories);
            }
            if !b.machine.is_empty() {
                second.push(b.machine.clone());
            }
            let ion_line = ion_text(&plan, b);
            let setup = !b.is_treatment();
            // A click takes the active cell to the image of the beam (the
            // slice of its isocentre), where it is drawn highlighted.
            let number = b.number;
            let iso = b.isocenter;
            let beam_sop = sop.clone();
            let selected = {
                let beam_sop = beam_sop.clone();
                Memo::new(move |_| {
                    plans
                        .selected()
                        .with(|s| s.as_ref() == Some(&(beam_sop.clone(), number)))
                })
            };
            let go = move || {
                if let Some(p) = iso {
                    plans.select(&beam_sop, number);
                    on_show_iso.run(p);
                }
            };
            let go_key = go.clone();
            // Its eye: neither its 2D axis nor its 3D lines nor its beam's-eye
            // view while closed.
            let visible = Memo::new(move |_| hidden_beams.with(|h| !h.contains(&number)));
            let toggle = move || {
                hidden_beams.update(|h| match h.iter().position(|n| *n == number) {
                    Some(i) => {
                        h.remove(i);
                    }
                    None => h.push(number),
                });
            };
            let eye_title = move || {
                tr(if visible.get() {
                    "Masquer ce faisceau"
                } else {
                    "Afficher ce faisceau"
                })
            };
            // « Vue du faisceau »: from any cell (the workspace finds the CT
            // or the MR); disabled, with the reason, for a beam whose frame is
            // refused, of a plan no CT or MR of the study shares the frame of,
            // or hidden.
            let refusal = bev_refusal(&plan, b);
            let bev_block = Memo::new(move |_| {
                refusal
                    .clone()
                    .or_else(|| {
                        no_3d.get().then(|| {
                            tr("Vue du faisceau : aucune CT dans le repère du plan.").to_owned()
                        })
                    })
                    .or_else(|| {
                        (!visible.get())
                            .then(|| tr("Vue du faisceau : le faisceau est masqué.").to_owned())
                    })
            });
            let bev_title =
                move || bev_block.get().unwrap_or_else(|| tr("Vue du faisceau").to_owned());
            let bev_key = (sop.clone(), number);
            // Its control points (its energy layers for an ion beam with
            // layers) under it while it is chosen and a 3D cell shows a CT or
            // an MR of the plan's frame, when it has several.
            let points = step_count(b);
            let layered = ion_layers(b).is_some();
            let steps = Memo::new(move |_| points > 1 && selected.get() && in_3d.get());
            let steps_plan = plan.clone();
            // The point shown (the chosen beam's, else its first; the first of
            // the shown layer of an ion beam): its field when it is read (a
            // refusal is a note), and what the 3D says of it; each follows a
            // `Memo`, the slider changes texts only.
            let shown_point = {
                let plan = plan.clone();
                Memo::new(move |_| {
                    let step = if selected.get() { plans.point().get() } else { 0 };
                    plan.beams.get(index).map_or(0, |b| step_point(b, step))
                })
            };
            let field = {
                let plan = plan.clone();
                Memo::new(move |_| {
                    let a = field(plan.beams.get(index)?, shown_point.get());
                    a.is_ok().then(|| beam_field_text(&a))
                })
            };
            let notes = {
                let plan = plan.clone();
                Memo::new(move |_| {
                    plan.beams
                        .get(index)
                        .map(|b| beam_notes(&plan, b, shown_point.get()))
                        .unwrap_or_default()
                })
            };
            view! {
                <li
                    class="plan-beam"
                    class:setup=setup
                    class:selected=move || selected.get()
                    class:beam-hidden=move || !visible.get()
                    class:inert=iso.is_none()
                    data-testid="plan-beam"
                    data-beam=b.number.map(|n| n.to_string()).unwrap_or_default()
                    data-arc=b.is_arc().to_string()
                    role="button"
                    tabindex=if iso.is_some() { "0" } else { "-1" }
                    aria-pressed=move || selected.get().to_string()
                    aria-disabled=iso.is_none().to_string()
                    title=move || tr(if iso.is_some() { "Aller à l'image de ce faisceau" } else { "Faisceau sans isocentre" })
                    on:click=move |_| go()
                    on:keydown=move |ev| {
                        if ev.key() == "Enter" || ev.key() == " " {
                            ev.prevent_default();
                            go_key();
                        }
                    }
                >
                    <div class="plan-beam-head">
                        <span class="plan-beam-name">
                            {b.number.map(|n| format!("{n} · ")).unwrap_or_default()}{b.display_name()}
                            {setup.then(|| view! { <span class="plan-tag">{tr("mise en place")}</span> })}
                        </span>
                        <span class="plan-beam-mu" data-testid="plan-beam-mu">{mu}</span>
                        <button
                            type="button"
                            class="icon plan-beam-eye"
                            data-testid="plan-beam-visible"
                            aria-pressed=move || visible.get().to_string()
                            title=eye_title
                            aria-label=eye_title
                            on:click=move |ev| {
                                ev.stop_propagation();
                                toggle();
                            }
                            on:keydown=|ev| ev.stop_propagation()
                        >
                            {eye_icon(visible.into())}
                        </button>
                        <button
                            type="button"
                            class="icon plan-beam-bev"
                            data-testid="plan-beam-bev"
                            disabled=move || bev_block.with(Option::is_some)
                            title=bev_title
                            aria-label=bev_title
                            on:click=move |ev| {
                                ev.stop_propagation();
                                on_beam_view.run(bev_key.clone());
                            }
                            on:keydown=|ev| ev.stop_propagation()
                        >
                            {beam_view_icon()}
                        </button>
                    </div>
                    <div class="plan-beam-meta">{first.join(" · ")}</div>
                    <div class="plan-beam-meta dim">{second.join(" · ")}</div>
                    {ion_line.map(|line| view! {
                        <div class="plan-beam-meta dim plan-beam-ion" data-testid="plan-beam-ion">{line}</div>
                    })}
                    <Show when=move || field.with(Option::is_some)>
                        <div class="plan-beam-meta plan-beam-field" data-testid="plan-beam-field">
                            {move || field.get().unwrap_or_default()}
                        </div>
                    </Show>
                    {move || {
                        notes
                            .get()
                            .into_iter()
                            .map(|n| view! { <div class="plan-beam-note" data-testid="plan-beam-note">{n}</div> })
                            .collect_view()
                    }}
                </li>
                {move || steps.get().then(|| view! {
                    <ControlPoints plan=steps_plan.clone() beam=index points=points layers=layered plans=plans />
                })}
            }
        })
        .collect_view();
    let isocenters = plan
        .isocenters()
        .into_iter()
        .enumerate()
        .map(|(i, iso)| {
            let position = iso.position;
            view! {
                <li class="plan-iso" data-testid="plan-iso" data-position=format!("{:.1},{:.1},{:.1}", position.x, position.y, position.z)>
                    <div>
                        <div class="plan-iso-position">{format!("ISO {} · {}", i + 1, position_text(position))}</div>
                        <div class="plan-beam-meta dim">{iso.beams.join(", ")}</div>
                    </div>
                    <button
                        type="button"
                        class="icon"
                        data-testid="plan-iso-show"
                        title=move || tr("Aller à l'isocentre")
                        aria-label=move || tr("Aller à l'isocentre")
                        on:click=move |_| on_show_iso.run(position)
                    >
                        {target_icon()}
                    </button>
                </li>
            }
        })
        .collect_view();
    let brachy = (plan.brachy_setups > 0).then(|| {
        view! {
            <p class="pet-status-line">
                {trf("Curiethérapie : {n} application(s), non détaillée(s).", &[("n", plan.brachy_setups.to_string())])}
            </p>
        }
    });
    let beam_count = plan.beams.len();
    let label = plan.display_label();
    view! {
        <article class="plan-card" data-testid="plan" data-sop=sop>
            <header class="plan-card-head">
                <div class="plan-title">
                    <strong data-testid="plan-label">{label}</strong>
                    {(!status.is_empty()).then(|| view! { <span class="plan-tag" data-testid="plan-approval">{status}</span> })}
                </div>
                <div class="plan-actions">
                    <button
                        type="button"
                        class="icon"
                        data-testid="plan-iso-visible"
                        aria-pressed=move || shown.get().to_string()
                        title=eye_label
                        aria-label=eye_label
                        on:click=move |_| shown.update(|s| *s = !*s)
                    >
                        {eye_icon(shown.into())}
                    </button>
                    <button
                        type="button"
                        class="icon"
                        data-testid="plan-remove"
                        title=move || tr("Retirer de l'affichage")
                        aria-label=move || tr("Retirer de l'affichage")
                        on:click=move |_| plans.remove(&remove_sop)
                    >
                        {cross_icon()}
                    </button>
                </div>
            </header>
            {(!sub.is_empty()).then(|| view! { <p class="plan-sub">{sub}</p> })}
            <dl class="pet-suv plan-facts" data-testid="plan-facts">
                {facts.into_iter().map(|(k, v)| view! { <dt>{k}</dt><dd>{v}</dd> }).collect_view()}
                {move || set_state().map(|(set_sop, name)| {
                    let loaded = name.is_some();
                    view! {
                        <dt>{tr("Structures")}</dt>
                        <dd class="plan-structures-row">
                            <span data-testid="plan-structures">
                                {name.unwrap_or_else(|| tr("non chargé").to_owned())}
                            </span>
                            {(!loaded).then(|| view! {
                                <button
                                    type="button"
                                    class="pet-preset"
                                    data-testid="plan-structures-load"
                                    title=move || tr("Charger les structures référencées par le plan")
                                    on:click=move |_| on_load_structures.run(set_sop.clone())
                                >
                                    {move || tr("Charger")}
                                </button>
                            })}
                        </dd>
                    }
                })}
            </dl>
            {move || no_3d.get().then(|| view! {
                <p class="pet-status-line" data-testid="plan-frame-note">
                    {tr("Aucune CT de l'étude dans le repère du plan : ni faisceau en 3D, ni vue du faisceau.")}
                </p>
            })}
            {brachy}
            {(beam_count > 0).then(|| view! {
                <h3 class="dose-analysis-title">{trf("Faisceaux ({n})", &[("n", beam_count.to_string())])}</h3>
                <ul class="plan-beams">{beams}</ul>
                <h3 class="dose-analysis-title">{tr("Isocentres")}</h3>
                <ul class="plan-isos">{isocenters}</ul>
            })}
            {move || {
                let linked: Vec<PlanDose> = doses.with(|d| d.iter().filter(|d| d.plans.contains(&doses_sop)).cloned().collect());
                (!linked.is_empty()).then(|| view! {
                    <h3 class="dose-analysis-title">{tr("Doses du plan")}</h3>
                    <ul class="plan-unread">
                        {linked.into_iter().map(|d| {
                            let uid = d.series_uid.clone();
                            view! {
                                <li class="plan-unread-row" data-testid="plan-dose" data-series=d.series_uid.clone()>
                                    <span class="plan-unread-label">{d.label.clone()}</span>
                                    <button
                                        type="button"
                                        class="pet-preset"
                                        data-testid="plan-dose-open"
                                        on:click=move |_| on_open_dose.run(uid.clone())
                                    >
                                        {move || tr("Superposer")}
                                    </button>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                })
            }}
        </article>
    }
}

/// The control points of the chosen beam (`plan-cp-group`, spec « vrt-rtplan »
/// §11): a slider from 1 to `points` (`plan-cp`) and the point in words
/// (`plan-cp-text`, `point_text`), on `Plans::point`; for an ion beam with
/// energy layers (`layers`) the same on its layers (`plan-layer-group`,
/// `plan-layer`, `plan-layer-text`, `layer_text`). Each follows a `Memo` of
/// its part: dragging changes the value and the text, never the tree (nor the
/// tab's, nor the 3D cell's).
#[component]
fn ControlPoints(
    plan: Arc<RtPlan>,
    beam: usize,
    points: usize,
    layers: bool,
    plans: Plans,
) -> impl IntoView {
    let last = points.saturating_sub(1);
    let point = Memo::new(move |_| plans.point().get().min(last));
    let text = Memo::new(move |_| {
        plan.beams
            .get(beam)
            .map(|b| match layers {
                true => layer_text(b, point.get()).unwrap_or_default(),
                false => point_text(&plan, b, point.get()),
            })
            .unwrap_or_default()
    });
    let (group, slider, text_id) = match layers {
        true => ("plan-layer-group", "plan-layer", "plan-layer-text"),
        false => ("plan-cp-group", "plan-cp", "plan-cp-text"),
    };
    view! {
        <li class="plan-cp-group" data-testid=group>
            <label class="plan-cp-row">
                <span class="plan-cp-label">
                    {move || tr(if layers { "Couche d'énergie" } else { "Point de contrôle" })}
                </span>
                <input
                    type="range"
                    min="1"
                    max=points.to_string()
                    step="1"
                    data-testid=slider
                    aria-valuetext=move || text.get()
                    prop:value=move || (point.get() + 1).to_string()
                    on:input=move |ev| {
                        if let Ok(k) = event_target_value(&ev).parse::<usize>() {
                            plans.set_point(k.saturating_sub(1), points);
                        }
                    }
                />
            </label>
            <div class="plan-cp-text" data-testid=text_id>{move || text.get()}</div>
            <div class="plan-cp-help">{move || tr("Agit sur la 3D et la vue du faisceau")}</div>
        </li>
    }
}

/// Name or description, date, intent and geometry of a plan.
fn header_line(plan: &RtPlan) -> String {
    let mut parts = Vec::new();
    if !plan.name.trim().is_empty() && plan.name.trim() != plan.display_label() {
        parts.push(plan.name.trim().to_owned());
    }
    if !plan.description.trim().is_empty() {
        parts.push(plan.description.trim().to_owned());
    }
    let date = oxideviewer_core::overlay::format_da(&plan.date);
    if !date.is_empty() {
        parts.push(date);
    }
    parts.join(" · ")
}

/// Facts of a plan: prescription, references, intent, geometry, reviewer,
/// and a private SOP class read as an RT Plan (`class_text`).
fn facts(plan: &RtPlan) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(p) = prescription_text(plan) {
        out.push((tr("Prescription").to_owned(), p));
    }
    for r in &plan.dose_references {
        let name = match r.description.trim() {
            "" => r.kind.clone(),
            d => d.to_owned(),
        };
        let mut values = Vec::new();
        if let Some(d) = r.target_prescription_dose {
            values.push(trf("prescrit {d}", &[("d", gy_text(d))]));
        }
        if let Some(d) = r.target_minimum_dose {
            values.push(trf("min. {d}", &[("d", gy_text(d))]));
        }
        if let Some(d) = r.organ_at_risk_maximum_dose.or(r.delivery_maximum_dose) {
            values.push(trf("max. {d}", &[("d", gy_text(d))]));
        }
        if !values.is_empty() {
            out.push((name, values.join(", ")));
        }
    }
    for g in plan
        .fraction_groups
        .iter()
        .filter(|_| plan.fraction_groups.len() > 1)
    {
        out.push((
            trf("Groupe {n}", &[("n", g.number.unwrap_or(0).to_string())]),
            trf(
                "{f} fractions, {b} faisceau(x)",
                &[
                    ("f", g.fractions_planned.unwrap_or(0).to_string()),
                    ("b", g.beams.len().to_string()),
                ],
            ),
        ));
    }
    if !plan.intent.is_empty() {
        out.push((tr("Intention").to_owned(), plan.intent.clone()));
    }
    if !plan.geometry.is_empty() {
        out.push((tr("Géométrie").to_owned(), plan.geometry.clone()));
    }
    if !plan.reviewer.is_empty() {
        out.push((tr("Relu par").to_owned(), plan.reviewer.clone()));
    }
    if let Some(class) = class_text(plan) {
        out.push((tr("Classe").to_owned(), class));
    }
    out
}
