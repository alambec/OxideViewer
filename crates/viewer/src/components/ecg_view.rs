//! An ECG on millimetre paper (EF-13.2), in a waveform cell: every position
//! comes from `core::ecg` (`ecg_page`, `median_page`, `EcgPage::{grid,
//! trace, pulse_px, caliper…}`), this only draws it in a canvas 2D and
//! reads the pointer. The paper is a page of `PAGE_S` seconds in the layout
//! chosen (`3x4+1`, `6x2`, `12x1`, one lead), at 25 or 50 mm/s and 5, 10 or
//! 20 mm/mV; a nominal millimetre is `PX_PER_MM` CSS pixels times the zoom
//! (fitted to the width by default). The 1 mV, 200 ms calibration pulse of
//! each row goes through the tracings' mapping. Calipers (`ecg-caliper`)
//! read Δt, the rate and ΔV; ← / → and a drag scroll a longer recording;
//! the device's measurements, statements and marks are listed under the
//! paper. With `?debug=1`, `window.oxideviewerEcgPage(cell)` gives the page
//! in CSS pixels for the e2e.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::ecg::{
    EcgLayout, EcgPage, EcgScale, GAINS_MM_MV, LeadMap, Mark, PAGE_S, SPEEDS_MM_S,
    device_measurements, device_texts, ecg_page, marks, median_page,
};
use oxideviewer_core::waveform::{MultiplexGroup, WaveformDocument};
use wasm_bindgen::closure::Closure;
use web_sys::{CanvasRenderingContext2d, PointerEvent, WheelEvent};

use crate::components::waveform_viewport::{
    TRACE, caliper_row, caliper_text, channel_name, content_point, draw_caliper, notes_view,
    observe_size, on_scrollbar, prepare_canvas, stroke_lines,
};
use crate::i18n::{tr, trf};
use crate::waveforms::{
    Drag, FIT_MARGIN_PX, WaveKey, WaveZoom, WaveformDocuments, WaveformViewState, drag_to,
    effective_zoom, format_number, measure_name, next_zoom, press, release, shown_number,
};

/// Space around the page in its scrolled area, CSS pixels.
const PAD: f64 = FIT_MARGIN_PX;
/// Room left for a vertical scroll bar when the page is fitted.
const SCROLLBAR_PX: f64 = 16.0;
/// Colours of the paper.
const PAPER: &str = "#ffffff";
const OUTSIDE: &str = "#eef0f3";
const MINOR: &str = "#f6cccc";
const MAJOR: &str = "#e39696";
const MARK: &str = "#1565c0";

thread_local! {
    /// The page of each ECG cell, as JSON, for `oxideviewerEcgPage`.
    static DEBUG_PAGES: RefCell<HashMap<usize, String>> = RefCell::new(HashMap::new());
}

/// Installs `window.oxideviewerEcgPage(cell)` once.
fn install_debug_hook() {
    thread_local! {
        static INSTALLED: RefCell<bool> = const { RefCell::new(false) };
    }
    if INSTALLED.with(|i| i.replace(true)) {
        return;
    }
    let hook = Closure::<dyn Fn(u32) -> wasm_bindgen::JsValue>::new(|cell: u32| {
        DEBUG_PAGES
            .with(|p| p.borrow().get(&(cell as usize)).cloned())
            .and_then(|json| js_sys::JSON::parse(&json).ok())
            .unwrap_or(wasm_bindgen::JsValue::NULL)
    });
    let _ = js_sys::Reflect::set(&window(), &"oxideviewerEcgPage".into(), hook.as_ref());
    hook.forget();
}

/// The page in CSS pixels of its area, as the e2e reads it.
fn debug_json(
    page: &EcgPage,
    leads: &LeadMap,
    group: &MultiplexGroup,
    scroll: (f64, f64),
    scale: f64,
) -> String {
    let px = |mm: f64| page.px(mm);
    let panels: Vec<_> = page
        .panels
        .iter()
        .map(|p| {
            serde_json::json!({
                "lead": channel_name(leads, group, p.channel),
                "channel": p.channel,
                "rhythm": p.rhythm,
                "row": p.row,
                "column": p.column,
                "x": px(p.x_mm),
                "y": px(p.y_mm),
                "width": px(p.width_mm),
                "height": px(p.height_mm),
                "baseline": px(p.baseline_mm),
                "start_s": p.start_s,
                "end_s": p.end_s,
            })
        })
        .collect();
    let pulses: Vec<_> = page
        .pulses
        .iter()
        .map(|p| serde_json::json!({ "row": p.row, "points": page.pulse_px(p) }))
        .collect();
    serde_json::json!({
        "layout": page.shown.key(),
        "fell_back": page.fell_back,
        "px_per_mm": page.scale.px_per_mm(),
        "px_per_s": page.scale.px_per_s(),
        "px_per_mv": page.scale.px_per_mv(),
        "speed_mm_s": page.scale.speed_mm_s,
        "gain_mm_mv": page.scale.gain_mm_mv,
        "start_s": page.start_s,
        "end_s": page.end_s,
        "width": page.width_px(),
        "height": page.height_px(),
        // A page point (x, y) is at ((x + pad − scroll x) × scale, (y + pad − scroll y) × scale)
        // in the canvas.
        "pad": PAD,
        "scroll": [scroll.0, scroll.1],
        "scale": scale,
        "panels": panels,
        "pulses": pulses,
    })
    .to_string()
}

/// Draws the visible part of the page: paper, pulses, tracings, labels,
/// the device's marks and the calipers.
#[allow(clippy::too_many_arguments)]
fn draw_ecg(
    ctx: &CanvasRenderingContext2d,
    view: (f64, f64),
    scroll: (f64, f64),
    page: &EcgPage,
    group: &MultiplexGroup,
    leads: &LeadMap,
    group_marks: &[Mark],
    state: &WaveformViewState,
) {
    let (w, h) = view;
    ctx.set_fill_style_str(OUTSIDE);
    ctx.fill_rect(0.0, 0.0, w, h);
    let _ = ctx.translate(PAD - scroll.0, PAD - scroll.1);
    // The visible rectangle, in page pixels.
    let (x0, y0) = (scroll.0 - PAD, scroll.1 - PAD);
    let (x1, y1) = (x0 + w, y0 + h);
    let (pw, ph) = (page.width_px(), page.height_px());
    ctx.set_fill_style_str(PAPER);
    ctx.fill_rect(0.0, 0.0, pw, ph);
    // Millimetre paper: minor lines first, the large squares over them.
    let grid = page.grid();
    ctx.set_line_width(1.0);
    for major in [false, true] {
        ctx.set_stroke_style_str(if major { MAJOR } else { MINOR });
        ctx.begin_path();
        for &(x, m) in &grid.vertical {
            if m == major && x >= x0 - 1.0 && x <= x1 + 1.0 {
                ctx.move_to(x, 0.0_f64.max(y0));
                ctx.line_to(x, ph.min(y1));
            }
        }
        for &(y, m) in &grid.horizontal {
            if m == major && y >= y0 - 1.0 && y <= y1 + 1.0 {
                ctx.move_to(0.0_f64.max(x0), y);
                ctx.line_to(pw.min(x1), y);
            }
        }
        ctx.stroke();
    }
    ctx.set_stroke_style_str(TRACE);
    ctx.set_line_width(1.25);
    ctx.set_line_join("round");
    for pulse in &page.pulses {
        stroke_lines(ctx, &[page.pulse_px(pulse)]);
    }
    ctx.set_fill_style_str(TRACE);
    ctx.set_font("600 11px sans-serif");
    for panel in &page.panels {
        let (px, py) = (page.px(panel.x_mm), page.px(panel.y_mm));
        let (pw, ph) = (page.px(panel.width_mm), page.px(panel.height_mm));
        if px > x1 || px + pw < x0 || py > y1 || py + ph < y0 {
            continue;
        }
        stroke_lines(ctx, &page.trace(panel, group));
        let _ = ctx.fill_text(
            &channel_name(leads, group, panel.channel),
            px + 3.0,
            py + 12.0,
        );
        // A column change: a short bar on the baseline.
        if panel.column > 0 {
            let base = page.px(panel.baseline_mm);
            ctx.begin_path();
            ctx.move_to(px, base - page.px(2.0));
            ctx.line_to(px, base + page.px(2.0));
            ctx.stroke();
        }
    }
    // The device's marks: a triangle at the top of the panels of their
    // channels, at their times.
    ctx.set_fill_style_str(MARK);
    for mark in group_marks {
        for panel in &page.panels {
            if !(mark.channels.is_empty() || mark.channels.contains(&panel.channel)) {
                continue;
            }
            for &t in &mark.times_s {
                if t < panel.start_s || t > panel.end_s {
                    continue;
                }
                let x = page.point_px(panel, t, 0.0)[0];
                let y = page.px(panel.y_mm) + 2.0;
                ctx.begin_path();
                ctx.move_to(x - 4.0, y);
                ctx.line_to(x + 4.0, y);
                ctx.line_to(x, y + 6.0);
                ctx.close_path();
                ctx.fill();
            }
        }
    }
    for (i, c) in state.calipers.iter().enumerate() {
        let Some(ends) = page.caliper_px(c) else {
            continue;
        };
        let panel = page
            .panels
            .iter()
            .filter(|p| p.channel == c.channel && p.rhythm == c.rhythm)
            .find(|p| c.start.t_s >= p.start_s && c.start.t_s <= p.end_s);
        let Some(panel) = panel else { continue };
        let top = page.px(panel.y_mm);
        draw_caliper(
            ctx,
            ends,
            (top, top + page.px(panel.height_mm)),
            &caliper_text(c, "mV", 2),
            state.selected == Some(i),
        );
    }
}

/// Name of a multiplex group in its tab.
fn group_name(group: &MultiplexGroup, index: usize) -> String {
    if group.median {
        return tr("Battement médian").to_owned();
    }
    match group.label.as_deref().map(str::trim) {
        Some(l) if l.eq_ignore_ascii_case("RHYTHM") => tr("Rythme").to_owned(),
        Some(l) if !l.is_empty() => l.to_owned(),
        _ => trf("Groupe {n}", &[("n", (index + 1).to_string())]),
    }
}

/// The acquisition of a group: frequency, duration, channels, filters.
fn acquisition_line(group: &MultiplexGroup) -> String {
    let mut parts = vec![
        format!("{} Hz", shown_number(group.sampling_hz, 1)),
        format!("{} s", shown_number(group.duration_s(), 2)),
        trf("{n} canal(aux)", &[("n", group.channels.len().to_string())]),
    ];
    if let Some(f) = group.channels.first().map(|c| c.filters) {
        let mut filters = Vec::new();
        if let Some(v) = f.low_hz {
            filters.push(trf("passe-haut {f} Hz", &[("f", shown_number(v, 3))]));
        }
        if let Some(v) = f.high_hz {
            filters.push(trf("passe-bas {f} Hz", &[("f", shown_number(v, 3))]));
        }
        if let Some(v) = f.notch_hz {
            filters.push(trf("coupe-bande {f} Hz", &[("f", shown_number(v, 3))]));
        }
        if !filters.is_empty() {
            parts.push(format!("{}{}", tr("filtres : "), filters.join(", ")));
        }
    }
    parts.join(" · ")
}

#[component]
pub fn EcgView(
    doc: Arc<WaveformDocument>,
    state: RwSignal<WaveformViewState>,
    index: usize,
    documents: WaveformDocuments,
    debug: bool,
) -> impl IntoView {
    if debug {
        install_debug_hook();
    }
    let groups = doc.groups.len();
    let group_index = {
        let doc = doc.clone();
        Memo::new(move |_| {
            state
                .with(|s| s.group)
                .filter(|g| *g < groups)
                .or(doc.display_group())
        })
    };
    let group_of = {
        let doc = doc.clone();
        move |g: Option<usize>| g.and_then(|g| doc.groups.get(g).cloned())
    };
    let leads = {
        let doc = doc.clone();
        Memo::new(move |_| {
            group_index
                .get()
                .and_then(|g| doc.groups.get(g))
                .map(LeadMap::of)
        })
    };
    let all_marks = Arc::new(marks(&doc));
    let paper_ref = NodeRef::<html::Div>::new();
    let scroller_ref = NodeRef::<html::Div>::new();
    let canvas_ref = NodeRef::<html::Canvas>::new();
    let paper_size = RwSignal::new((0.0f64, 0.0f64));
    let scroll = RwSignal::new((0.0f64, 0.0f64));
    observe_size(paper_ref, paper_size);
    let settings = Memo::new(move |_| {
        state.with(|s| {
            (
                s.layout,
                s.rhythm,
                s.speed_mm_s,
                s.gain_mm_mv,
                s.zoom,
                s.start_s,
            )
        })
    });
    let page = {
        let doc = doc.clone();
        Memo::new(move |_| {
            let group = doc.groups.get(group_index.get()?)?;
            let leads = leads.get()?;
            let (layout, rhythm, speed, gain, zoom, start) = settings.get();
            let make = |zoom: f64| {
                let scale = EcgScale {
                    speed_mm_s: speed,
                    gain_mm_mv: gain,
                    zoom,
                };
                if group.median {
                    median_page(group, &leads, scale)
                } else {
                    ecg_page(group, &leads, layout, rhythm, scale, start)
                }
            };
            let width = (paper_size.get().0 - SCROLLBAR_PX).max(0.0);
            let zoom = effective_zoom(zoom, make(1.0).width_px(), width);
            Some(make(zoom))
        })
    };
    // Draws whenever the page, the calipers, the view or its scroll change.
    {
        let doc = doc.clone();
        let all_marks = all_marks.clone();
        Effect::new(move |_| {
            let Some(page) = page.get() else { return };
            let (Some(g), Some(leads)) = (group_index.get(), leads.get()) else {
                return;
            };
            let Some(group) = doc.groups.get(g) else {
                return;
            };
            paper_size.track();
            let scroll = scroll.get();
            let (Some(canvas), Some(scroller)) = (canvas_ref.get(), scroller_ref.get()) else {
                return;
            };
            let view = (
                f64::from(scroller.client_width()),
                f64::from(scroller.client_height()),
            );
            let Some((ctx, scale)) = prepare_canvas(&canvas, view.0, view.1) else {
                return;
            };
            let group_marks: Vec<Mark> =
                all_marks.iter().filter(|m| m.group == g).cloned().collect();
            state.with(|s| draw_ecg(&ctx, view, scroll, &page, group, &leads, &group_marks, s));
            if debug {
                let json = debug_json(&page, &leads, group, scroll, scale);
                DEBUG_PAGES.with(|p| p.borrow_mut().insert(index, json));
            }
        });
    }
    on_cleanup(move || {
        DEBUG_PAGES.with(|p| p.borrow_mut().remove(&index));
    });
    // The page's window in the group, for scrolling.
    let window_of = |group: &MultiplexGroup| {
        if group.median {
            group.duration_s()
        } else {
            PAGE_S
        }
    };
    // Keys of the cell: ← / → scroll, Delete removes the selected caliper.
    let keys = {
        let group_of = group_of.clone();
        Callback::new(move |key: WaveKey| {
            let group = group_of(group_index.get_untracked());
            let window = group.as_ref().map_or(PAGE_S, window_of);
            let mut took = false;
            state.update(|s| took = s.key(key, group.as_ref(), window));
            took
        })
    };
    let registration = documents.register_keys(index, keys);
    on_cleanup(move || documents.unregister_keys(index, registration));

    // Pointer: calipers and scrolling (`waveforms::press`).
    let drag = StoredValue::new(None::<Drag>);
    let page_point = move |ev: &PointerEvent| {
        let el = scroller_ref.get_untracked()?;
        let [x, y] = content_point(&el, ev);
        Some([x - PAD, y - PAD])
    };
    let on_down = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        let Some(el) = scroller_ref.get_untracked() else {
            return;
        };
        if on_scrollbar(&el, &ev) {
            return;
        }
        let (Some(p), Some(page)) = (page_point(&ev), page.get_untracked()) else {
            return;
        };
        let mut d = None;
        state.update(|s| d = Some(press(&page, s, p)));
        drag.set_value(d);
        let _ = el.set_pointer_capture(ev.pointer_id());
        ev.prevent_default();
    };
    let on_move = {
        let group_of = group_of.clone();
        move |ev: PointerEvent| {
            let Some(d) = drag.get_value() else { return };
            let (Some(p), Some(page)) = (page_point(&ev), page.get_untracked()) else {
                return;
            };
            let Some(group) = group_of(group_index.get_untracked()) else {
                return;
            };
            let window = window_of(&group);
            state.update(|s| drag_to(&page, s, d, p, &group, window));
        }
    };
    let on_up = move |_: PointerEvent| {
        if let Some(d) = drag.get_value() {
            drag.set_value(None);
            state.update(|s| release(s, d));
        }
    };
    // Ctrl + wheel zooms; the wheel alone scrolls the area.
    let current_zoom = Memo::new(move |_| page.with(|p| p.as_ref().map_or(1.0, |p| p.scale.zoom)));
    let on_wheel = move |ev: WheelEvent| {
        if !(ev.ctrl_key() || ev.meta_key()) {
            return;
        }
        ev.prevent_default();
        let z = next_zoom(current_zoom.get_untracked(), ev.delta_y() < 0.0);
        state.update(|s| s.zoom = WaveZoom::Factor(z));
    };

    // Controls.
    let tabs = {
        let doc = doc.clone();
        move || {
            if doc.groups.len() < 2 {
                return None;
            }
            let buttons = doc
                .groups
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    view! {
                        <button
                            class="ecg-tab"
                            class:active=move || group_index.get() == Some(i)
                            data-testid="ecg-group"
                            data-group=i.to_string()
                            data-median=g.median.to_string()
                            on:click=move |_| state.update(|s| s.select_group(Some(i)))
                        >
                            {group_name(g, i)}
                        </button>
                    }
                })
                .collect_view();
            Some(view! { <div class="ecg-tabs" role="tablist">{buttons}</div> })
        }
    };
    let median = {
        let group_of = group_of.clone();
        Memo::new(move |_| group_of(group_index.get()).is_some_and(|g| g.median))
    };
    let layout_select = {
        let group_of = group_of.clone();
        move || {
            if median.get() {
                return None;
            }
            let group = group_of(group_index.get())?;
            let leads = leads.get()?;
            let current = state.with(|s| s.layout.key());
            let mut options = vec![
                ("3x4+1".to_owned(), "3 × 4 + 1".to_owned()),
                ("6x2".to_owned(), "6 × 2".to_owned()),
                ("12x1".to_owned(), "12 × 1".to_owned()),
            ];
            for &c in &leads.order {
                options.push((EcgLayout::Single(c).key(), channel_name(&leads, &group, c)));
            }
            let options = options
                .into_iter()
                .map(|(key, label)| {
                    let selected = key == current;
                    view! { <option value=key prop:selected=selected>{label}</option> }
                })
                .collect_view();
            Some(view! {
                <select
                    class="ecg-select"
                    data-testid="ecg-layout"
                    title=tr("Disposition des dérivations")
                    on:change=move |ev| {
                        if let Some(layout) = EcgLayout::parse(&event_target_value(&ev)) {
                            state.update(|s| s.layout = layout);
                        }
                    }
                >
                    {options}
                </select>
            })
        }
    };
    let rhythm_select = {
        let group_of = group_of.clone();
        move || {
            let page = page.get()?;
            if page.shown != EcgLayout::ThreeByFour || median.get() {
                return None;
            }
            let group = group_of(group_index.get())?;
            let leads = leads.get()?;
            let current = page.rhythm;
            let options = leads
                .order
                .iter()
                .map(|&c| {
                    view! {
                        <option value=c.to_string() prop:selected=current == Some(c)>
                            {channel_name(&leads, &group, c)}
                        </option>
                    }
                })
                .collect_view();
            Some(view! {
                <label class="ecg-field">
                    <span>{move || tr("Rythme")}</span>
                    <select
                        class="ecg-select"
                        data-testid="ecg-rhythm-lead"
                        title=tr("Dérivation de la bande de rythme")
                        on:change=move |ev| {
                            if let Ok(c) = event_target_value(&ev).parse::<usize>() {
                                state.update(|s| s.rhythm = Some(c));
                            }
                        }
                    >
                        {options}
                    </select>
                </label>
            })
        }
    };
    let speed_select = move || {
        let current = state.with(|s| s.speed_mm_s);
        let options = SPEEDS_MM_S
            .iter()
            .map(|&v| {
                view! { <option value=v.to_string() prop:selected=v == current>{format!("{} mm/s", shown_number(v, 2))}</option> }
            })
            .collect_view();
        view! {
            <select
                class="ecg-select"
                data-testid="ecg-speed"
                title=tr("Vitesse du papier")
                on:change=move |ev| {
                    if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                        state.update(|s| s.speed_mm_s = v);
                    }
                }
            >
                {options}
            </select>
        }
    };
    let gain_select = move || {
        let current = state.with(|s| s.gain_mm_mv);
        let options = GAINS_MM_MV
            .iter()
            .map(|&v| {
                view! { <option value=v.to_string() prop:selected=v == current>{format!("{} mm/mV", shown_number(v, 2))}</option> }
            })
            .collect_view();
        view! {
            <select
                class="ecg-select"
                data-testid="ecg-gain"
                title=tr("Gain")
                on:change=move |ev| {
                    if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                        state.update(|s| s.gain_mm_mv = v);
                    }
                }
            >
                {options}
            </select>
        }
    };
    let zoom_controls = move || {
        let percent = (current_zoom.get() * 100.0).round();
        view! {
            <div class="ecg-zoom">
                <button
                    class="ecg-tool"
                    data-testid="ecg-zoom-out"
                    title=tr("Zoom arrière")
                    aria-label=tr("Zoom arrière")
                    on:click=move |_| {
                        let z = next_zoom(current_zoom.get_untracked(), false);
                        state.update(|s| s.zoom = WaveZoom::Factor(z));
                    }
                >
                    "−"
                </button>
                <span
                    class="ecg-zoom-value"
                    data-testid="ecg-zoom"
                    title=tr("Le millimètre affiché est nominal (96 pixels CSS par pouce) multiplié par le zoom : la taille réelle de l'écran n'est pas connue")
                >
                    {format!("{percent} %")}
                </span>
                <button
                    class="ecg-tool"
                    data-testid="ecg-zoom-in"
                    title=tr("Zoom avant")
                    aria-label=tr("Zoom avant")
                    on:click=move |_| {
                        let z = next_zoom(current_zoom.get_untracked(), true);
                        state.update(|s| s.zoom = WaveZoom::Factor(z));
                    }
                >
                    "+"
                </button>
                <button
                    class="ecg-tool"
                    class:active=move || state.with(|s| s.zoom == WaveZoom::Fit)
                    data-testid="ecg-zoom-fit"
                    title=tr("Ajuster à la largeur")
                    on:click=move |_| state.update(|s| s.zoom = WaveZoom::Fit)
                >
                    {move || tr("Ajuster")}
                </button>
                <button
                    class="ecg-tool"
                    data-testid="ecg-zoom-actual"
                    title=tr("Millimètre nominal (100 %)")
                    on:click=move |_| state.update(|s| s.zoom = WaveZoom::Factor(1.0))
                >
                    "1:1"
                </button>
            </div>
        }
    };
    let caliper_controls = move || {
        view! {
            <button
                class="ecg-tool"
                class:active=move || state.with(|s| s.caliper_tool)
                data-testid="ecg-caliper"
                aria-pressed=move || state.with(|s| s.caliper_tool).to_string()
                title=move || tr("Compas : glisser sur un tracé mesure l'intervalle, la fréquence et l'amplitude")
                on:click=move |_| state.update(|s| s.caliper_tool = !s.caliper_tool)
            >
                {move || tr("Compas")}
            </button>
            <button
                class="ecg-tool"
                data-testid="ecg-clear-calipers"
                disabled=move || state.with(|s| s.calipers.is_empty())
                on:click=move |_| state.update(|s| {
                    s.calipers.clear();
                    s.selected = None;
                })
            >
                {move || tr("Effacer les compas")}
            </button>
        }
    };

    // Under the paper: acquisition, measurements, statements, marks, calipers.
    let acquisition = {
        let group_of = group_of.clone();
        move || group_of(group_index.get()).map(|g| acquisition_line(&g))
    };
    let fell_back = move || {
        page.with(|p| p.as_ref().is_some_and(|p| p.fell_back && !p.panels.is_empty()))
            .then(|| {
                view! {
                    <p class="ecg-note" data-testid="ecg-fell-back">
                        {move || tr("Les douze dérivations standard ne sont pas toutes là : un canal par rangée")}
                    </p>
                }
            })
    };
    let measurements = {
        let rows = device_measurements(&doc);
        (!rows.is_empty()).then(|| {
            let rows = rows
                .into_iter()
                .map(|m| {
                    let name = m
                        .measure
                        .map_or_else(|| m.name.clone(), |k| measure_name(k).to_owned());
                    let unit = m
                        .units
                        .as_ref()
                        .map_or_else(String::new, |u| u.value.clone());
                    let key = m.measure.map(|k| format!("{k:?}")).unwrap_or_default();
                    let unit_attr = unit.clone();
                    view! {
                        <tr
                            data-testid="ecg-measurement"
                            data-measure=key
                            data-value=format_number(m.value, 3)
                            data-unit=unit_attr
                        >
                            <td>{name}</td>
                            <td class="number">{shown_number(m.value, 2)}</td>
                            <td>{unit}</td>
                        </tr>
                    }
                })
                .collect_view();
            view! {
                <section class="ecg-section">
                    <h4>{move || tr("Mesures de l'appareil")}</h4>
                    <table class="ecg-measurements" data-testid="ecg-measurements">
                        <tbody>{rows}</tbody>
                    </table>
                </section>
            }
        })
    };
    let texts = {
        let texts = device_texts(&doc);
        (!texts.is_empty()).then(|| {
            let items = texts
                .into_iter()
                .map(|t| view! { <li>{t}</li> })
                .collect_view();
            view! {
                <section class="ecg-section">
                    <h4>{move || tr("Texte de l'appareil, non validé")}</h4>
                    <ul class="ecg-device-texts" data-testid="ecg-device-texts">{items}</ul>
                </section>
            }
        })
    };
    let marks_view = {
        let doc = doc.clone();
        move || {
            let g = group_index.get()?;
            let group = doc.groups.get(g)?;
            let leads = leads.get()?;
            let list: Vec<&Mark> = all_marks.iter().filter(|m| m.group == g).collect();
            if list.is_empty() {
                return None;
            }
            let items = list
                .into_iter()
                .map(|m| {
                    let channels = if m.channels.is_empty() {
                        tr("tous les canaux").to_owned()
                    } else {
                        m.channels
                            .iter()
                            .map(|&c| channel_name(&leads, group, c))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    let times = m
                        .times_s
                        .iter()
                        .map(|t| format!("{} ms", shown_number(t * 1000.0, 0)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let times_attr = m
                        .times_s
                        .iter()
                        .map(|t| format_number(t * 1000.0, 1))
                        .collect::<Vec<_>>()
                        .join(",");
                    let channels_attr = channels.clone();
                    view! {
                        <li data-testid="ecg-mark" data-label=m.label.clone() data-times-ms=times_attr data-channels=channels_attr>
                            <span class="ecg-mark-label">{m.label.clone()}</span>
                            " · " {channels} " · " {times}
                        </li>
                    }
                })
                .collect_view();
            Some(view! {
                <section class="ecg-section">
                    <h4>{move || tr("Repères de l'appareil")}</h4>
                    <ul class="ecg-marks" data-testid="ecg-marks">{items}</ul>
                </section>
            })
        }
    };
    let calipers = move || {
        let list = state.with(|s| s.calipers.clone());
        if list.is_empty() {
            return None;
        }
        let rows = list
            .iter()
            .enumerate()
            .map(|(i, c)| caliper_row(i, c, caliper_text(c, "mV", 2), state))
            .collect_view();
        Some(view! {
            <section class="ecg-section">
                <h4>{move || tr("Compas")}</h4>
                <ul class="waveform-calipers" data-testid="ecg-calipers">{rows}</ul>
            </section>
        })
    };
    let notes = notes_view(&doc);

    let leads_attr = {
        let group_of = group_of.clone();
        move || {
            let (Some(page), Some(group), Some(leads)) =
                (page.get(), group_of(group_index.get()), leads.get())
            else {
                return String::new();
            };
            page.panels
                .iter()
                .map(|p| channel_name(&leads, &group, p.channel))
                .collect::<Vec<_>>()
                .join(",")
        }
    };
    let rhythm_attr = {
        let group_of = group_of.clone();
        move || {
            let (Some(page), Some(group), Some(leads)) =
                (page.get(), group_of(group_index.get()), leads.get())
            else {
                return String::new();
            };
            page.rhythm
                .map(|c| channel_name(&leads, &group, c))
                .unwrap_or_default()
        }
    };
    view! {
        <div
            class="ecg-view"
            data-testid="ecg-view"
            data-ecg-layout=move || page.with(|p| p.as_ref().map(|p| p.shown.key()).unwrap_or_default())
            data-ecg-speed=move || state.with(|s| s.speed_mm_s.to_string())
            data-ecg-gain=move || state.with(|s| s.gain_mm_mv.to_string())
            data-ecg-leads=leads_attr
            data-ecg-rhythm=rhythm_attr
            data-ecg-px-per-mm=move || page.with(|p| p.as_ref().map(|p| p.scale.px_per_mm().to_string()).unwrap_or_default())
            data-ecg-group=move || group_index.get().map(|g| g.to_string()).unwrap_or_default()
            data-ecg-start=move || page.with(|p| p.as_ref().map(|p| p.start_s.to_string()).unwrap_or_default())
            data-ecg-calipers=move || state.with(|s| s.calipers.len().to_string())
        >
            {tabs}
            <div class="waveform-controls ecg-controls">
                {layout_select}
                {rhythm_select}
                {speed_select}
                {gain_select}
                {zoom_controls}
                {caliper_controls}
            </div>
            <div class="ecg-paper" node_ref=paper_ref>
                <canvas class="ecg-canvas" data-testid="ecg-canvas" node_ref=canvas_ref></canvas>
                <div
                    class="ecg-scroller"
                    class:caliper=move || state.with(|s| s.caliper_tool)
                    data-testid="ecg-paper"
                    node_ref=scroller_ref
                    on:scroll=move |ev| {
                        let el: web_sys::HtmlElement = event_target(&ev);
                        scroll.set((f64::from(el.scroll_left()), f64::from(el.scroll_top())));
                    }
                    on:pointerdown=on_down
                    on:pointermove=on_move
                    on:pointerup=on_up
                    on:pointercancel=on_up
                    on:wheel=on_wheel
                >
                    <div
                        class="ecg-sizer"
                        style:width=move || page.with(|p| format!("{}px", p.as_ref().map_or(0.0, |p| p.width_px() + 2.0 * PAD)))
                        style:height=move || page.with(|p| format!("{}px", p.as_ref().map_or(0.0, |p| p.height_px() + 2.0 * PAD)))
                    ></div>
                </div>
            </div>
            <div class="ecg-info">
                <p class="ecg-acquisition" data-testid="ecg-acquisition" title=tr("Le tracé est celui du fichier : la visionneuse ne le filtre pas")>
                    {acquisition}
                </p>
                {fell_back}
                <div class="ecg-sections">
                    {measurements}
                    {texts}
                    {marks_view}
                    {calipers}
                </div>
                {notes}
            </div>
        </div>
    }
}
