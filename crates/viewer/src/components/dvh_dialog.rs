//! Dialog of a dose-volume histogram report: the cumulative curves of the
//! structures (volume in % against dose; the pointer reads the volume of
//! every structure at its dose; a rectangle dragged on the chart zooms on
//! it, « Retour » goes back to the previous window), their statistics and
//! the dose objectives of their structures (« Objectifs » tab: those of
//! `config.json` and those the user adds; each one marked on the chart),
//! with PNG (chart as shown + tables) and CSV exports.

use std::collections::BTreeSet;

use leptos::prelude::*;
use oxideviewer_core::dvh::objective::{self, Marker, Metric};
use wasm_bindgen::JsCast;

use crate::components::icons::{back_icon, cross_icon, eye_icon};
use crate::config::ReportSettings;
use crate::dose_objectives::{
    ObjectiveOrigin, ObjectiveRow, UserObjective, load_user, objective_rows, objectives_csv,
    reference_text, save_user, tally,
};
use crate::download::{DownloadFile, file_stem, save};
use crate::dvh::{
    DvhReport, DvhSource, DvhView, DvhWindow, Plot, curve_path, nice_ticks, stats_cells, stats_csv,
    tick_label, ticks_between,
};
use crate::i18n::{tr, trf};

/// Table under the chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DvhTab {
    Statistics,
    Objectives,
}

/// Size of the chart (SVG user units) and its plot area.
const PLOT: Plot = Plot {
    width: 680.0,
    height: 340.0,
    left: 56.0,
    right: 16.0,
    top: 14.0,
    bottom: 42.0,
};
const WIDTH: f64 = PLOT.width;
const HEIGHT: f64 = PLOT.height;
const LEFT: f64 = PLOT.left;
const RIGHT: f64 = PLOT.right;
const TOP: f64 = PLOT.top;
const BOTTOM: f64 = PLOT.bottom;

/// Position of a pointer event in the chart's SVG user units.
fn svg_point(ev: &web_sys::MouseEvent) -> Option<(f64, f64)> {
    let target = ev
        .current_target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())?;
    let rect = target.get_bounding_client_rect();
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    Some((
        (f64::from(ev.client_x()) - rect.left()) / rect.width() * WIDTH,
        (f64::from(ev.client_y()) - rect.top()) / rect.height() * HEIGHT,
    ))
}

/// The dialog of `report` while it is `Some`; Escape, a click outside or
/// « Fermer » clear it.
#[component]
pub fn DvhDialog(report: RwSignal<Option<DvhReport>>) -> impl IntoView {
    let close = move || report.set(None);
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if report.with_untracked(Option::is_some) && ev.key() == "Escape" {
            ev.prevent_default();
            ev.stop_propagation();
            close();
        }
    });
    on_cleanup(move || keys.remove());
    // Rows hidden from the chart, the dose under the pointer, the windows
    // zoomed into (the shown one last; none: the whole chart) and the
    // rectangle being dragged (start, current; SVG user units).
    let hidden = RwSignal::new(BTreeSet::<usize>::new());
    let pointer = RwSignal::new(None::<f64>);
    let zooms = RwSignal::new(Vec::<DvhWindow>::new());
    let drag = RwSignal::new(None::<((f64, f64), (f64, f64))>);
    // Objectives: configured, the user's (kept by this browser), checked
    // on the report; the table shown and the last refused entry.
    let rules = StoredValue::new(
        use_context::<ReportSettings>()
            .map(|s| s.dose_objectives)
            .unwrap_or_default(),
    );
    let user = RwSignal::new(load_user());
    let objectives = Memo::new(move |_| {
        report.with(|r| {
            r.as_ref()
                .map(|r| user.with(|u| rules.with_value(|rules| objective_rows(r, rules, u))))
                .unwrap_or_default()
        })
    });
    let tab = RwSignal::new(DvhTab::Statistics);
    let entry_error = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        report.track();
        hidden.set(BTreeSet::new());
        pointer.set(None);
        zooms.set(Vec::new());
        drag.set(None);
        tab.set(DvhTab::Statistics);
        entry_error.set(None);
    });
    let back = move || {
        zooms.update(|z| {
            z.pop();
        });
        pointer.set(None);
    };
    move || {
        report.get().map(|r| {
            let unit = r.unit.clone();
            let axis_end = nice_ticks(r.max_dose(), 7).last().copied().unwrap_or(1.0);
            let full = DvhWindow::full(axis_end);
            let window = Memo::new(move |_| zooms.with(|z| z.last().copied().unwrap_or(full)));
            let chart = (r.view == DvhView::Chart).then(|| {
                let curves = r
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| {
                        let dvh = row.dvh.as_ref().ok()?.clone();
                        let [cr, cg, cb] = row.color;
                        let d = move || {
                            let w = window.get();
                            curve_path(&dvh, |d| PLOT.x(d, &w), |p| PLOT.y(p, &w))
                        };
                        Some(view! {
                            <path
                                class="dvh-curve"
                                data-testid="dvh-curve"
                                data-roi=row.roi.map(|n| n.to_string()).unwrap_or_default()
                                d=d
                                stroke=format!("rgb({cr}, {cg}, {cb})")
                                style:display=move || if hidden.with(|h| h.contains(&i)) { "none" } else { "inline" }
                            />
                        })
                    })
                    .collect_view();
                let unit_axis = unit.clone();
                let dose_at = move |x: f64| {
                    let w = window.get_untracked();
                    let dose = PLOT.dose_at(x, &w);
                    (w.dose.0..=w.dose.1).contains(&dose).then_some(dose)
                };
                let on_down = move |ev: leptos::ev::PointerEvent| {
                    if ev.button() != 0 {
                        return;
                    }
                    let Some(p) = svg_point(&ev) else { return };
                    ev.prevent_default();
                    if let Some(target) = ev
                        .current_target()
                        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                    {
                        let _ = target.set_pointer_capture(ev.pointer_id());
                    }
                    let p = PLOT.clamp(p);
                    drag.set(Some((p, p)));
                };
                let on_move = move |ev: leptos::ev::PointerEvent| {
                    let Some(p) = svg_point(&ev) else { return };
                    pointer.set(dose_at(p.0));
                    if let Some((start, _)) = drag.get_untracked() {
                        drag.set(Some((start, PLOT.clamp(p))));
                    }
                };
                let on_up = move |ev: leptos::ev::PointerEvent| {
                    let Some((start, _)) = drag.get_untracked() else { return };
                    drag.set(None);
                    let Some(end) = svg_point(&ev) else { return };
                    if let Some(zoom) = PLOT.select(&window.get_untracked(), start, end) {
                        zooms.update(|z| z.push(zoom));
                        pointer.set(dose_at(end.0));
                    }
                };
                view! {
                    <svg
                        class="dvh-chart"
                        class:zoomed=move || zooms.with(|z| !z.is_empty())
                        data-testid="dvh-chart"
                        data-zoom=move || zooms.with(Vec::len).to_string()
                        data-dose-min=move || format!("{:.3}", window.get().dose.0)
                        data-dose-max=move || format!("{:.3}", window.get().dose.1)
                        data-percent-min=move || format!("{:.3}", window.get().percent.0)
                        data-percent-max=move || format!("{:.3}", window.get().percent.1)
                        viewBox=format!("0 0 {WIDTH} {HEIGHT}")
                        on:pointerdown=on_down
                        on:pointermove=on_move
                        on:pointerup=on_up
                        on:pointercancel=move |_| drag.set(None)
                        on:pointerleave=move |_| if drag.get_untracked().is_none() { pointer.set(None) }
                    >
                        <defs>
                            <clipPath id="dvh-plot-clip">
                                <rect x=LEFT y=TOP width=WIDTH - LEFT - RIGHT height=HEIGHT - TOP - BOTTOM />
                            </clipPath>
                        </defs>
                        // Grid and axes.
                        {move || {
                            let w = window.get();
                            let (ticks, step) = ticks_between(w.percent.0, w.percent.1, 5);
                            ticks.into_iter().map(|p| view! {
                                <line class="dvh-grid" x1=LEFT x2=WIDTH - RIGHT y1=PLOT.y(p, &w) y2=PLOT.y(p, &w) />
                                <text class="dvh-tick" data-testid="dvh-percent-tick" x=LEFT - 8.0 y=PLOT.y(p, &w) text-anchor="end" dominant-baseline="middle">{tick_label(p, step)}</text>
                            }).collect_view()
                        }}
                        {move || {
                            let w = window.get();
                            let (ticks, step) = ticks_between(w.dose.0, w.dose.1, 7);
                            ticks.into_iter().map(|d| view! {
                                <line class="dvh-grid" x1=PLOT.x(d, &w) x2=PLOT.x(d, &w) y1=TOP y2=HEIGHT - BOTTOM />
                                <text class="dvh-tick" data-testid="dvh-dose-tick" x=PLOT.x(d, &w) y=HEIGHT - BOTTOM + 16.0 text-anchor="middle">{tick_label(d, step)}</text>
                            }).collect_view()
                        }}
                        <line class="dvh-axis" x1=LEFT x2=WIDTH - RIGHT y1=HEIGHT - BOTTOM y2=HEIGHT - BOTTOM />
                        <line class="dvh-axis" x1=LEFT x2=LEFT y1=TOP y2=HEIGHT - BOTTOM />
                        <text class="dvh-axis-title" x=(LEFT + WIDTH - RIGHT) / 2.0 y=HEIGHT - 6.0 text-anchor="middle">
                            {move || trf("Dose ({u})", &[("u", unit_axis.clone())])}
                        </text>
                        <text
                            class="dvh-axis-title"
                            x=14.0
                            y=(TOP + HEIGHT - BOTTOM) / 2.0
                            text-anchor="middle"
                            transform=format!("rotate(-90 14 {})", (TOP + HEIGHT - BOTTOM) / 2.0)
                        >
                            {move || tr("Volume (%)")}
                        </text>
                        <g clip-path="url(#dvh-plot-clip)">{curves}</g>
                        {move || pointer.get().map(|d| {
                            let x = PLOT.x(d, &window.get());
                            view! { <line class="dvh-pointer" x1=x x2=x y1=TOP y2=HEIGHT - BOTTOM /> }
                        })}
                        {move || drag.get().map(|((x0, y0), (x1, y1))| view! {
                            <rect
                                class="dvh-selection"
                                data-testid="dvh-selection"
                                x=x0.min(x1)
                                y=y0.min(y1)
                                width=(x1 - x0).abs()
                                height=(y1 - y0).abs()
                            />
                        })}
                        // Catches the pointer over the whole plot.
                        <rect class="dvh-hit" x=LEFT y=TOP width=WIDTH - LEFT - RIGHT height=HEIGHT - TOP - BOTTOM />
                        // Objectives, over it for their tooltips.
                        <g clip-path="url(#dvh-plot-clip)">
                            {move || {
                                let w = window.get();
                                objectives
                                    .get()
                                    .into_iter()
                                    .filter(|o| !hidden.with(|h| h.contains(&o.row)))
                                    .filter_map(|o| objective_marker(&o, &w))
                                    .collect_view()
                            }}
                        </g>
                    </svg>
                }
            });
            let rows = r.rows.clone();
            let chart_view = r.view == DvhView::Chart;
            let unit_head = unit.clone();
            let stats = stats_csv(&r);
            let csv = move || format!("{stats}{}", objectives_csv(&objectives.get_untracked()));
            let reference_line = reference_text(&r);
            let structures: Vec<String> = {
                let mut names: Vec<String> = Vec::new();
                for row in &r.rows {
                    if !names.iter().any(|n| n.eq_ignore_ascii_case(&row.name)) {
                        names.push(row.name.clone());
                    }
                }
                names
            };
            let file_name = format!("{}.csv", file_stem(&r.title, "hdv"));
            let source = match r.source {
                DvhSource::File => "file",
                DvhSource::Computed => "computed",
            };
            let title = r.title.clone();
            let label = r.title.clone();
            view! {
                <div class="modal-backdrop" data-testid="dvh-backdrop" on:click=move |_| close()>
                    <div
                        class="modal dvh-dialog"
                        role="dialog"
                        aria-modal="true"
                        aria-label=label
                        data-testid="dvh-dialog"
                        data-source=source
                        data-view=if chart_view { "chart" } else { "table" }
                        on:click=|ev| ev.stop_propagation()
                    >
                        <header class="dvh-header">
                            <div>
                                <h3 data-testid="dvh-title">{title}</h3>
                                <p class="dvh-subtitle">{r.subtitle.clone()}</p>
                            </div>
                            <div class="dvh-header-actions">
                            {move || zooms.with(|z| !z.is_empty()).then(|| view! {
                                <button
                                    type="button"
                                    class="dvh-back"
                                    data-testid="dvh-zoom-back"
                                    title=move || tr("Revenir au zoom précédent")
                                    on:click=move |_| back()
                                >
                                    {back_icon()}
                                    <span>{move || tr("Retour")}</span>
                                </button>
                            })}
                            <button
                                type="button"
                                class="icon"
                                data-testid="dvh-close-icon"
                                title=move || tr("Fermer")
                                aria-label=move || tr("Fermer")
                                on:click=move |_| close()
                            >
                                {cross_icon()}
                            </button>
                            </div>
                        </header>
                        {chart}
                        {move || (chart_view && pointer.get().is_none()).then(|| view! {
                            <p class="dvh-readout dvh-hint" data-testid="dvh-hint">
                                {tr("Glisser sur le graphique pour zoomer sur une zone.")}
                            </p>
                        })}
                        {move || (chart_view && pointer.get().is_some()).then(|| {
                            let d = pointer.get().unwrap_or(0.0);
                            view! {
                                <p class="dvh-readout" data-testid="dvh-readout">
                                    {trf("À {d} {u} : volume recevant au moins cette dose", &[("d", format!("{d:.1}")), ("u", unit.clone())])}
                                </p>
                            }
                        })}
                        <div class="dvh-tabs" role="tablist">
                            <button
                                type="button"
                                role="tab"
                                data-testid="dvh-tab-statistics"
                                class:active=move || tab.get() == DvhTab::Statistics
                                aria-selected=move || (tab.get() == DvhTab::Statistics).to_string()
                                on:click=move |_| tab.set(DvhTab::Statistics)
                            >
                                {move || tr("Statistiques")}
                            </button>
                            <button
                                type="button"
                                role="tab"
                                data-testid="dvh-tab-objectives"
                                class:active=move || tab.get() == DvhTab::Objectives
                                aria-selected=move || (tab.get() == DvhTab::Objectives).to_string()
                                on:click=move |_| tab.set(DvhTab::Objectives)
                            >
                                {move || tr("Objectifs")}
                                {move || {
                                    let (passed, failed, unknown) = tally(&objectives.get());
                                    let count = |n: usize, class: &'static str, title: &'static str| {
                                        (n > 0).then(|| view! {
                                            <span
                                                class=format!("dvh-count {class}")
                                                data-testid=format!("dvh-count-{class}")
                                                title=tr(title)
                                            >
                                                {n}
                                            </span>
                                        })
                                    };
                                    view! {
                                        {count(passed, "passed", "Conforme")}
                                        {count(failed, "failed", "Non conforme")}
                                        {count(unknown, "unknown", "Non évaluable")}
                                    }
                                }}
                            </button>
                        </div>
                        <div
                            class="dvh-table-wrap"
                            style:display=move || if tab.get() == DvhTab::Statistics { "block" } else { "none" }
                        >
                            <table class="dvh-table" data-testid="dvh-table">
                                <thead>
                                    <tr>
                                        {chart_view.then(|| view! { <th class="dvh-eye-col"></th> })}
                                        <th>{move || tr("Structure")}</th>
                                        {move || {
                                            let u = unit_head.clone();
                                            ["Volume (cm³)", "Dmin", "Dmoy", "Dmax", "D98", "D95", "D50", "D2"]
                                                .into_iter()
                                                .enumerate()
                                                .map(|(k, h)| {
                                                    let label = if k == 0 { tr("Volume (cm³)").to_owned() } else { format!("{} ({u})", tr(h)) };
                                                    view! { <th class="num">{label}</th> }
                                                })
                                                .collect_view()
                                        }}
                                        {move || pointer.get().map(|_| view! { <th class="num dvh-at">{tr("V (%)")}</th> })}
                                    </tr>
                                </thead>
                                <tbody>
                                    {rows.into_iter().enumerate().map(|(i, row)| {
                                        let [cr, cg, cb] = row.color;
                                        let shown = Signal::derive(move || !hidden.with(|h| h.contains(&i)));
                                        let stats = row.dvh.as_ref().ok().map(|d| d.stats);
                                        let curve = row.dvh.clone().ok();
                                        let cells = match stats {
                                            Some(s) => stats_cells(&s)
                                                .into_iter()
                                                .map(|(_, v)| view! { <td class="num">{v}</td> })
                                                .collect_view()
                                                .into_any(),
                                            None => {
                                                let text = row.dvh.as_ref().err().cloned().unwrap_or_default();
                                                view! { <td class="dvh-error" colspan="8">{text}</td> }.into_any()
                                            }
                                        };
                                        view! {
                                            <tr
                                                data-testid="dvh-row"
                                                data-roi=row.roi.map(|n| n.to_string()).unwrap_or_default()
                                                data-name=row.name.clone()
                                                data-volume=stats.and_then(|s| s.volume_cm3).map(|v| format!("{v:.3}")).unwrap_or_default()
                                                data-mean=stats.map(|s| format!("{:.3}", s.mean)).unwrap_or_default()
                                                data-max=stats.map(|s| format!("{:.3}", s.max)).unwrap_or_default()
                                                data-d50=stats.map(|s| format!("{:.3}", s.d50)).unwrap_or_default()
                                                class:dimmed=move || !shown.get()
                                            >
                                                {chart_view.then(|| view! {
                                                    <td class="dvh-eye-col">
                                                        <button
                                                            type="button"
                                                            class="icon"
                                                            data-testid="dvh-row-visible"
                                                            aria-pressed=move || shown.get().to_string()
                                                            title=move || tr(if shown.get() { "Masquer la courbe" } else { "Afficher la courbe" })
                                                            on:click=move |_| hidden.update(|h| if !h.remove(&i) { h.insert(i); })
                                                        >
                                                            {eye_icon(shown)}
                                                        </button>
                                                    </td>
                                                })}
                                                <td class="dvh-name">
                                                    <span class="legend-swatch" style=format!("background: rgb({cr}, {cg}, {cb})")></span>
                                                    {row.name.clone()}
                                                </td>
                                                {cells}
                                                {move || pointer.get().map(|d| view! {
                                                    <td class="num dvh-at" data-testid="dvh-at">
                                                        {curve.as_ref().map(|c| format!("{:.1}", c.percent_at(d))).unwrap_or_default()}
                                                    </td>
                                                })}
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                        {move || (tab.get() == DvhTab::Objectives).then(|| objectives_panel(
                            objectives,
                            user,
                            entry_error,
                            reference_line.clone(),
                            structures.clone(),
                        ))}
                        <div class="modal-actions">
                            <button
                                type="button"
                                data-testid="dvh-png"
                                on:click=move |_| {
                                    let report = report.get_untracked();
                                    let hidden = hidden.get_untracked();
                                    export_png(report, hidden, objectives.get_untracked());
                                }
                            >
                                {move || tr("Exporter en PNG")}
                            </button>
                            <button
                                type="button"
                                data-testid="dvh-csv"
                                on:click=move |_| {
                                    let file = DownloadFile {
                                        name: file_name.clone(),
                                        mime: "text/csv",
                                        data: csv().into_bytes(),
                                    };
                                    leptos::task::spawn_local(async move {
                                        let _ = save(vec![file]).await;
                                    });
                                }
                            >
                                {move || tr("Exporter en CSV")}
                            </button>
                            <button type="button" data-testid="dvh-close" on:click=move |_| close()>
                                {move || tr("Fermer")}
                            </button>
                        </div>
                    </div>
                </div>
            }
        })
    }
}

/// Saves the PNG of the open dialog (`dvh_png`), in the browser only.
fn export_png(report: Option<DvhReport>, hidden: BTreeSet<usize>, objectives: Vec<ObjectiveRow>) {
    let Some(report) = report else { return };
    #[cfg(target_arch = "wasm32")]
    leptos::task::spawn_local(async move {
        if let Err(e) = crate::dvh_png::export(report, hidden, objectives).await {
            web_sys::console::warn_2(&"DVH PNG export failed".into(), &e);
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (report, hidden, objectives);
}

/// Half size of an objective's diamond (SVG user units).
const MARK: f64 = 5.0;

/// The mark of an evaluated objective on the chart in `window`: a diamond
/// at its dose and volume, or, for Dmax, Dmin and Dmean, a dashed line at
/// its dose with the diamond at 0 %, 100 % or 50 %; filled with the
/// structure's colour, outlined with the verdict's; its tooltip names it.
fn objective_marker(o: &ObjectiveRow, window: &DvhWindow) -> Option<AnyView> {
    let evaluation = o.result.as_ref().ok()?;
    let (dose, percent, line) = match evaluation.marker {
        Marker::Point { dose, percent } => (dose, percent, false),
        Marker::Dose { dose } => {
            let percent = match o.objective.metric {
                Metric::Dmin => 100.0,
                Metric::Dmean => 50.0,
                _ => 0.0,
            };
            (dose, percent, true)
        }
    };
    let (x, y) = (PLOT.x(dose, window), PLOT.y(percent, window));
    // A diamond on an edge of the plot (0 %, 100 %) is moved inside it, so
    // the clip does not halve it; one outside the window stays outside.
    let inside = |v: f64, lo: f64, hi: f64| {
        if (lo - 0.5..=hi + 0.5).contains(&v) {
            v.clamp(lo + MARK + 1.0, hi - MARK - 1.0)
        } else {
            v
        }
    };
    let (dx, dy) = (
        inside(x, LEFT, WIDTH - RIGHT),
        inside(y, TOP, HEIGHT - BOTTOM),
    );
    let [r, g, b] = o.color;
    let color = format!("rgb({r}, {g}, {b})");
    let verdict = o.verdict();
    let label = format!(
        "{} · {} · {} ({})",
        o.structure,
        o.objective,
        o.verdict_text(),
        o.value_text()
    );
    Some(
        view! {
            <g
                class=format!("dvh-objective-mark {}", verdict.key())
                data-testid="dvh-objective-marker"
                data-status=verdict.key()
                data-structure=o.structure.clone()
                data-objective=o.objective.to_string()
                data-x=format!("{x:.1}")
                data-y=format!("{y:.1}")
            >
                <title>{label}</title>
                {line.then(|| view! {
                    <line class="dvh-objective-line" x1=x x2=x y1=TOP y2=HEIGHT - BOTTOM stroke=color.clone() />
                })}
                <path
                    class="dvh-objective-diamond"
                    d=format!("M{dx:.1} {:.1} L{:.1} {dy:.1} L{dx:.1} {:.1} L{:.1} {dy:.1} Z", dy - MARK, dx + MARK, dy + MARK, dx - MARK)
                    fill=color
                />
            </g>
        }
        .into_any(),
    )
}

/// The objective typed for `structure`, added to the user's list; why not
/// (translated) when it is refused or already listed for that structure.
fn add_objective(
    structure: &str,
    text: &str,
    shown: &[ObjectiveRow],
    user: RwSignal<Vec<UserObjective>>,
) -> Result<(), String> {
    let parsed = objective::parse(text).map_err(|e| {
        trf(
            "Objectif refusé : {e}.",
            &[("e", tr(e.message()).to_owned())],
        )
    })?;
    if shown
        .iter()
        .any(|o| o.structure.eq_ignore_ascii_case(structure) && o.objective == parsed)
    {
        return Err(tr("Cet objectif est déjà listé pour cette structure.").to_owned());
    }
    user.update(|list| {
        list.push(UserObjective {
            structure: structure.to_owned(),
            objective: parsed.to_string(),
        });
        save_user(list);
    });
    Ok(())
}

/// The « Objectifs » tab: the reference of the objectives in % of the
/// dose, one row per objective (value, margin, verdict; the user's can be
/// removed), and the entry of a new objective for a structure.
fn objectives_panel(
    objectives: Memo<Vec<ObjectiveRow>>,
    user: RwSignal<Vec<UserObjective>>,
    entry_error: RwSignal<Option<String>>,
    reference_line: String,
    structures: Vec<String>,
) -> impl IntoView {
    let structure = RwSignal::new(structures.first().cloned().unwrap_or_default());
    let text = RwSignal::new(String::new());
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let shown = objectives.get_untracked();
        match add_objective(
            &structure.get_untracked(),
            &text.get_untracked(),
            &shown,
            user,
        ) {
            Ok(()) => {
                text.set(String::new());
                entry_error.set(None);
            }
            Err(e) => entry_error.set(Some(e)),
        }
    };
    let remove = move |k: usize| {
        user.update(|list| {
            if k < list.len() {
                list.remove(k);
            }
            save_user(list);
        });
    };
    view! {
        <div class="dvh-objectives" data-testid="dvh-objectives" role="tabpanel">
            <p class="dvh-readout" data-testid="dvh-reference">{reference_line}</p>
            {move || {
                let rows = objectives.get();
                if rows.is_empty() {
                    return view! {
                        <p class="dvh-readout dvh-empty" data-testid="dvh-objectives-empty">
                            {tr("Aucun objectif pour ces structures : en ajouter ci-dessous, ou dans config.json (doseObjectives).")}
                        </p>
                    }
                    .into_any();
                }
                view! {
                    <div class="dvh-table-wrap">
                        <table class="dvh-table dvh-objective-table" data-testid="dvh-objective-table">
                            <thead>
                                <tr>
                                    <th>{tr("Structure")}</th>
                                    <th>{tr("Objectif")}</th>
                                    <th class="num">{tr("Obtenu")}</th>
                                    <th class="num">{tr("Marge")}</th>
                                    <th>{tr("Résultat")}</th>
                                    <th class="dvh-eye-col"></th>
                                </tr>
                            </thead>
                            <tbody>
                                {rows.into_iter().map(|o| {
                                    let [r, g, b] = o.color;
                                    let verdict = o.verdict();
                                    let why = o.result.as_ref().err().cloned();
                                    view! {
                                        <tr
                                            data-testid="dvh-objective"
                                            data-structure=o.structure.clone()
                                            data-objective=o.objective.to_string()
                                            data-status=verdict.key()
                                            data-value=o.result.as_ref().ok().map(|e| format!("{:.3}", e.value)).unwrap_or_default()
                                            data-origin=match o.origin { ObjectiveOrigin::Config => "config", ObjectiveOrigin::User(_) => "user" }
                                        >
                                            <td class="dvh-name">
                                                <span class="legend-swatch" style=format!("background: rgb({r}, {g}, {b})")></span>
                                                {o.structure.clone()}
                                            </td>
                                            <td>{o.objective.to_string()}</td>
                                            <td class="num">{o.value_text()}</td>
                                            <td class="num">{o.margin_text()}</td>
                                            <td class="dvh-verdict-cell">
                                                <span class=format!("dvh-verdict {}", verdict.key())>{tr(verdict.label())}</span>
                                                {why.map(|w| view! { <span class="dvh-why">{w}</span> })}
                                            </td>
                                            <td class="dvh-eye-col">
                                                {match o.origin {
                                                    ObjectiveOrigin::User(k) => view! {
                                                        <button
                                                            type="button"
                                                            class="icon"
                                                            data-testid="dvh-objective-remove"
                                                            title=tr("Retirer l'objectif")
                                                            aria-label=tr("Retirer l'objectif")
                                                            on:click=move |_| remove(k)
                                                        >
                                                            {cross_icon()}
                                                        </button>
                                                    }.into_any(),
                                                    ObjectiveOrigin::Config => view! {
                                                        <span class="dvh-origin" title=tr("Objectif de config.json")>"config"</span>
                                                    }.into_any(),
                                                }}
                                            </td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                }
                .into_any()
            }}
            <form class="dvh-objective-form" data-testid="dvh-objective-form" on:submit=submit>
                <select
                    data-testid="dvh-objective-structure"
                    aria-label=move || tr("Structure")
                    prop:value=move || structure.get()
                    on:change=move |ev| structure.set(event_target_value(&ev))
                >
                    {structures.into_iter().map(|name| view! { <option value=name.clone()>{name.clone()}</option> }).collect_view()}
                </select>
                <input
                    type="text"
                    data-testid="dvh-objective-input"
                    placeholder="D95% >= 57 Gy"
                    aria-label=move || tr("Objectif")
                    spellcheck="false"
                    autocomplete="off"
                    prop:value=move || text.get()
                    on:input=move |ev| {
                        text.set(event_target_value(&ev));
                        entry_error.set(None);
                    }
                />
                <button type="submit" data-testid="dvh-objective-add">{move || tr("Ajouter")}</button>
            </form>
            {move || entry_error.get().map(|e| view! {
                <p class="dvh-readout dvh-objective-error" data-testid="dvh-objective-error" role="alert">{e}</p>
            })}
            <p class="dvh-readout dvh-syntax">
                {move || tr("Syntaxe : Dmax<45Gy, Dmean<20Gy, D95%>=57Gy, D2cc<50Gy, V20Gy<30%, V95%>=98% ; une dose en % est un pourcentage de la dose de référence.")}
            </p>
        </div>
    }
}
