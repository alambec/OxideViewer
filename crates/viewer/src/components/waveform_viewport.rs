//! Grid cell showing a waveform series (BF-13): a bar (title, instance
//! selector, CSV download) over the waveform of the selected instance,
//! decoded in the decoding worker (`waveforms::WaveformSeries`). An ECG is
//! drawn on millimetre paper (`ecg_view::EcgView`); the other waveforms
//! (hemodynamic, EEG, respiration…) as stacked channels (`StackedView`,
//! here), one row per channel with its unit, its own scale and gain, a time
//! axis and calipers; an audio waveform (Basic Voice, General Audio) in the
//! player (`audio_player::AudioPlayer`, Web Audio), saved as WAV. Read
//! only: nothing is written.
//!
//! The drawing helpers shared with `EcgView` are here: the canvas covers
//! the visible part of the page only (`waveforms::canvas_size`), redrawn
//! on scroll, so a zoomed page never makes a huge canvas.

use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::ecg::{Caliper, LeadMap, StackedPage, csv, stacked_page};
use oxideviewer_core::sr::view::{format_date, format_time};
use oxideviewer_core::waveform::{
    MultiplexGroup, WaveformDocument, WaveformKind, WaveformNote, to_wav,
};
use send_wrapper::SendWrapper;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, HtmlElement, PointerEvent};

use crate::components::audio_player::AudioPlayer;
use crate::components::ecg_view::EcgView;
use crate::components::icons::download_icon;
use crate::components::viewport::device_pixel_ratio;
use crate::download::{DownloadFile, save};
use crate::i18n::{tr, trf};
use crate::sr_documents::instance_labels;
use crate::waveforms::{
    CHANNEL_GAINS, Drag, STACKED_WINDOW_S, WaveKey, WaveformDocuments, WaveformSeries,
    WaveformViewState, canvas_size, csv_name, drag_to, format_number, press, release, shown_number,
    wav_name,
};

/// Colour of the tracings (dark enough for the e2e to find them).
pub(crate) const TRACE: &str = "#111111";
/// Colours of a caliper, and of the selected one.
pub(crate) const CALIPER: &str = "#0b63c5";
pub(crate) const CALIPER_SELECTED: &str = "#e65100";

/// Observes the size of an element (CSS pixels) into `size`, disconnected
/// when the component goes.
pub(crate) fn observe_size(node: NodeRef<html::Div>, size: RwSignal<(f64, f64)>) {
    type Observer = SendWrapper<(web_sys::ResizeObserver, Closure<dyn FnMut()>)>;
    let observer = StoredValue::new(None::<Observer>);
    Effect::new(move |_| {
        let Some(el) = node.get() else { return };
        if observer.with_value(Option::is_some) {
            return;
        }
        let target = el.clone();
        let callback = Closure::<dyn FnMut()>::new(move || {
            let s = (
                f64::from(target.client_width()),
                f64::from(target.client_height()),
            );
            if size.get_untracked() != s {
                size.set(s);
            }
        });
        if let Ok(resize) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            resize.observe(&el);
            observer.set_value(Some(SendWrapper::new((resize, callback))));
        }
    });
    on_cleanup(move || {
        observer.try_with_value(|o| {
            if let Some(o) = o {
                o.0.disconnect();
            }
        });
    });
}

/// A canvas sized to `width` × `height` CSS pixels (device pixels within
/// `waveforms::canvas_size`), its context scaled to CSS pixels and
/// cleared; the scale from CSS to device pixels.
pub(crate) fn prepare_canvas(
    canvas: &HtmlCanvasElement,
    width: f64,
    height: f64,
) -> Option<(CanvasRenderingContext2d, f64)> {
    let (w, h, scale) = canvas_size(width, height, device_pixel_ratio());
    if canvas.width() != w {
        canvas.set_width(w);
    }
    if canvas.height() != h {
        canvas.set_height(h);
    }
    let style = web_sys::HtmlElement::style(canvas);
    let _ = style.set_property("width", &format!("{width}px"));
    let _ = style.set_property("height", &format!("{height}px"));
    let ctx: CanvasRenderingContext2d = canvas.get_context("2d").ok()??.dyn_into().ok()?;
    ctx.set_transform(scale, 0.0, 0.0, scale, 0.0, 0.0).ok()?;
    ctx.clear_rect(0.0, 0.0, width, height);
    Some((ctx, scale))
}

/// Strokes polylines.
pub(crate) fn stroke_lines(ctx: &CanvasRenderingContext2d, lines: &[Vec<[f64; 2]>]) {
    ctx.begin_path();
    for line in lines {
        let mut points = line.iter();
        if let Some(first) = points.next() {
            ctx.move_to(first[0], first[1]);
            if line.len() == 1 {
                ctx.line_to(first[0] + 0.5, first[1]);
            }
            for p in points {
                ctx.line_to(p[0], p[1]);
            }
        }
    }
    ctx.stroke();
}

/// What a caliper reads: Δt, its rate and ΔV in `unit`.
pub(crate) fn caliper_text(caliper: &Caliper, unit: &str, decimals: usize) -> String {
    let mut parts = vec![format!("{} ms", shown_number(caliper.interval_ms(), 0))];
    if let Some(bpm) = caliper.rate_bpm() {
        parts.push(format!("{} bpm", shown_number(bpm, 0)));
    }
    let dv = shown_number(caliper.amplitude_mv(), decimals);
    parts.push(if unit.is_empty() {
        format!("Δ {dv}")
    } else {
        format!("Δ {dv} {unit}")
    });
    parts.join(" · ")
}

/// Draws a caliper from `a` to `b` with guides from `top` to `bottom` and
/// its reading above.
pub(crate) fn draw_caliper(
    ctx: &CanvasRenderingContext2d,
    [a, b]: [[f64; 2]; 2],
    (top, bottom): (f64, f64),
    text: &str,
    selected: bool,
) {
    let color = if selected { CALIPER_SELECTED } else { CALIPER };
    ctx.set_stroke_style_str(color);
    ctx.set_fill_style_str(color);
    ctx.set_line_width(1.0);
    ctx.begin_path();
    for x in [a[0], b[0]] {
        ctx.move_to(x, top);
        ctx.line_to(x, bottom);
    }
    ctx.stroke();
    let _ = ctx.set_line_dash(&js_sys::Array::of2(&4.0.into(), &3.0.into()));
    ctx.begin_path();
    ctx.move_to(a[0], a[1]);
    ctx.line_to(b[0], b[1]);
    ctx.stroke();
    let _ = ctx.set_line_dash(&js_sys::Array::new());
    for p in [a, b] {
        ctx.begin_path();
        let _ = ctx.arc(p[0], p[1], 3.5, 0.0, std::f64::consts::TAU);
        ctx.fill();
    }
    ctx.set_font("600 11px sans-serif");
    let x = a[0].min(b[0]);
    let _ = ctx.fill_text(text, x + 2.0, top + 11.0);
}

/// A pointer's client position in fractional CSS pixels (`clientX` read
/// as a number: web-sys rounds it to an integer).
pub(crate) fn client_point(ev: &PointerEvent) -> [f64; 2] {
    let read = |name: &str, fallback: i32| {
        js_sys::Reflect::get(ev, &name.into())
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(f64::from(fallback))
    };
    [
        read("clientX", ev.client_x()),
        read("clientY", ev.client_y()),
    ]
}

/// A pointer's position in an element's scrolled content, CSS pixels.
pub(crate) fn content_point(el: &HtmlElement, ev: &PointerEvent) -> [f64; 2] {
    let rect = el.get_bounding_client_rect();
    let [x, y] = client_point(ev);
    [
        x - rect.left() + f64::from(el.scroll_left()),
        y - rect.top() + f64::from(el.scroll_top()),
    ]
}

/// Whether a press falls on the element's scroll bars.
pub(crate) fn on_scrollbar(el: &HtmlElement, ev: &PointerEvent) -> bool {
    let rect = el.get_bounding_client_rect();
    let [x, y] = client_point(ev);
    x - rect.left() > f64::from(el.client_width()) || y - rect.top() > f64::from(el.client_height())
}

/// The unit of a channel as the file gives it (UCUM code), `""` without.
pub(crate) fn unit_of(group: &MultiplexGroup, channel: usize) -> String {
    group
        .channels
        .get(channel)
        .and_then(|c| c.units.as_ref())
        .map_or_else(String::new, |u| u.value.clone())
}

/// Name of a channel: its lead or label, else « Canal n ».
pub(crate) fn channel_name(leads: &LeadMap, group: &MultiplexGroup, channel: usize) -> String {
    leads
        .name(channel)
        .map(str::to_owned)
        .or_else(|| group.channels.get(channel)?.label.clone())
        .unwrap_or_else(|| trf("Canal {n}", &[("n", (channel + 1).to_string())]))
}

/// What a note of the decoder says.
fn note_text(note: &WaveformNote) -> String {
    let n = |v: usize| (v + 1).to_string();
    match note {
        WaveformNote::UnknownClass(uid) => trf(
            "classe {uid} hors des classes de courbes : lue pour sa séquence de courbes",
            &[("uid", uid.clone())],
        ),
        WaveformNote::PaddingIgnored { group, value } => trf(
            "courbe {g} : valeur de remplissage {v} ignorée (de vrais échantillons la prennent)",
            &[("g", n(*group)), ("v", value.to_string())],
        ),
        WaveformNote::PaddingUnreadable { group } => trf(
            "courbe {g} : valeur de remplissage illisible, ignorée",
            &[("g", n(*group))],
        ),
        WaveformNote::NoChannelDefinitions { group } => trf(
            "courbe {g} : canaux sans définition (ni libellé ni unité)",
            &[("g", n(*group))],
        ),
        WaveformNote::ChannelDefinitionCount {
            group,
            defined,
            channels,
        } => trf(
            "courbe {g} : {d} définitions pour {c} canaux",
            &[
                ("g", n(*group)),
                ("d", defined.to_string()),
                ("c", channels.to_string()),
            ],
        ),
        WaveformNote::Uncalibrated { group, channel } => trf(
            "courbe {g}, canal {c} : sans sensibilité, valeurs brutes",
            &[("g", n(*group)), ("c", n(*channel))],
        ),
        WaveformNote::UnitNotUcum { group, channel } => trf(
            "courbe {g}, canal {c} : unité hors UCUM",
            &[("g", n(*group)), ("c", n(*channel))],
        ),
        WaveformNote::NotVoltage { group, channel } => trf(
            "courbe {g}, canal {c} : unité qui n'est pas une tension, tracée sans échelle en mV",
            &[("g", n(*group)), ("c", n(*channel))],
        ),
        WaveformNote::ExcessData { group, bytes } => trf(
            "courbe {g} : {b} octets de données en trop, ignorés",
            &[("g", n(*group)), ("b", bytes.to_string())],
        ),
        WaveformNote::EmptyAnnotations(count) => trf(
            "{n} annotations vides ignorées",
            &[("n", count.to_string())],
        ),
    }
}

/// The decoder's notes, in a fold (nothing when there is none).
pub(crate) fn notes_view(doc: &WaveformDocument) -> Option<impl IntoView + use<>> {
    notes_list(doc.notes.clone())
}

/// Notes of the decoder, in a fold (nothing when there is none).
pub(crate) fn notes_list(notes: Vec<WaveformNote>) -> Option<impl IntoView + use<>> {
    if notes.is_empty() {
        return None;
    }
    let count = notes.len();
    let items = notes
        .iter()
        .map(|n| view! { <li>{note_text(n)}</li> })
        .collect_view();
    Some(view! {
        <details class="waveform-notes" data-testid="waveform-notes" data-count=count.to_string()>
            <summary>{trf("Remarques de lecture ({n})", &[("n", count.to_string())])}</summary>
            <ul>{items}</ul>
        </details>
    })
}

/// Date and time of the recording.
pub(crate) fn recorded_at(doc: &WaveformDocument) -> String {
    let (date, time) = match doc.acquisition_datetime.as_deref() {
        Some(dt) if dt.len() >= 8 => (Some(dt[..8].to_owned()), dt.get(8..).map(str::to_owned)),
        _ => (doc.content_date.clone(), doc.content_time.clone()),
    };
    [
        date.as_deref().map(format_date),
        time.as_deref().map(format_time),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// Kind of waveform, as the bar says it.
fn kind_name(doc: &WaveformDocument) -> &'static str {
    match doc.kind {
        WaveformKind::Ecg => tr("ECG"),
        WaveformKind::Audio => tr("Audio"),
        WaveformKind::Other => tr("Courbes"),
    }
}

/// Saves the shown group: a sound as WAV (16-bit PCM, `core::waveform::to_wav`),
/// anything else as CSV.
fn download_group(doc: &WaveformDocument, group: usize, series_description: &str) {
    let Some(g) = doc.groups.get(group) else {
        return;
    };
    let file = if doc.kind == WaveformKind::Audio {
        match to_wav(g) {
            Ok(data) => DownloadFile {
                name: wav_name(series_description, &doc.modality),
                mime: "audio/wav",
                data,
            },
            Err(e) => {
                leptos::logging::warn!("son non enregistré : {e}");
                return;
            }
        }
    } else {
        DownloadFile {
            name: csv_name(series_description, &doc.modality),
            mime: "text/csv",
            data: csv(g, &LeadMap::of(g)).into_bytes(),
        }
    };
    leptos::task::spawn_local(async move {
        if let Err(e) = save(vec![file]).await {
            leptos::logging::warn!("courbe non enregistrée : {e}");
        }
    });
}

#[component]
pub fn WaveformViewport(
    series: WaveformSeries,
    /// Series description, the file name of the CSV.
    series_description: String,
    index: usize,
    documents: WaveformDocuments,
    /// The waveform can be saved as a file (`allowDownload`).
    allow_download: bool,
    debug: bool,
) -> impl IntoView {
    let instances = series.instances();
    let selected = series.selected();
    let document = series.document();
    let state = documents.state(index);
    // What belongs to another instance goes when this one is shown.
    Effect::new(move |_| {
        if let Some(Ok(doc)) = document.get() {
            let sop = doc.sop_uid.clone();
            if state.with_untracked(|s| s.sop.as_deref() != Some(sop.as_str())) {
                state.update(|s| s.for_instance(&sop));
            }
        }
    });
    let instance_select = move || {
        let list = match instances.get() {
            Some(Ok(list)) if list.len() > 1 => list,
            _ => return None,
        };
        let labels = instance_labels(&list);
        let options = list
            .into_iter()
            .zip(labels)
            .map(|(instance, label)| {
                let sop = instance.sop_uid.clone();
                view! {
                    <option
                        value=instance.sop_uid
                        prop:selected=move || selected.with(|s| s.as_deref() == Some(sop.as_str()))
                    >
                        {label}
                    </option>
                }
            })
            .collect_view();
        Some(view! {
            <select
                class="doc-instance-select"
                data-testid="waveform-instance"
                title=tr("Instance de la courbe")
                on:change=move |ev| selected.set(Some(event_target_value(&ev)))
            >
                {options}
            </select>
        })
    };
    let download_button = {
        let description = series_description.clone();
        move || {
            if !allow_download {
                return None;
            }
            let Some(Ok(doc)) = document.get() else {
                return None;
            };
            let description = description.clone();
            let audio = doc.kind == WaveformKind::Audio;
            Some(view! {
                <button
                    class="doc-download"
                    data-testid="waveform-download"
                    title=move || if audio {
                        tr("Enregistrer le son affiché (WAV 16 bits)")
                    } else {
                        tr("Enregistrer les échantillons de la courbe affichée (CSV)")
                    }
                    on:click=move |_| {
                        let group = state
                            .with_untracked(|s| s.group)
                            .or(doc.display_group())
                            .unwrap_or(0);
                        download_group(&doc, group, &description);
                    }
                >
                    {download_icon()}
                    <span>{move || tr("Télécharger")}</span>
                </button>
            })
        }
    };
    let title = {
        let description = series_description.clone();
        move || {
            if description.trim().is_empty() {
                match document.get() {
                    Some(Ok(doc)) => kind_name(&doc).to_owned(),
                    _ => String::new(),
                }
            } else {
                description.clone()
            }
        }
    };
    let meta = move || match document.get() {
        Some(Ok(doc)) => {
            let mut parts = vec![kind_name(&doc).to_owned()];
            if let Some(name) = doc.patient_name.as_deref() {
                let name = oxideviewer_core::overlay::format_person_name(name);
                if !name.is_empty() {
                    parts.push(name);
                }
            }
            let when = recorded_at(&doc);
            if !when.is_empty() {
                parts.push(when);
            }
            let device = [doc.manufacturer.as_deref(), doc.model.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            if !device.is_empty() {
                parts.push(device);
            }
            parts.join(" · ")
        }
        _ => String::new(),
    };
    let body = move || {
        if let Some(Err(e)) = instances.get() {
            return view! {
                <p class="doc-state error" data-testid="waveform-error">
                    {trf("Courbe illisible : {e}", &[("e", e)])}
                </p>
            }
            .into_any();
        }
        match document.get() {
            None => view! {
                <p class="doc-state" data-testid="waveform-loading">{tr("Chargement de la courbe…")}</p>
            }
            .into_any(),
            Some(Err(e)) => view! {
                <p class="doc-state error" data-testid="waveform-error">
                    {trf("Courbe illisible : {e}", &[("e", e)])}
                </p>
            }
            .into_any(),
            Some(Ok(doc)) => match doc.kind {
                WaveformKind::Ecg => view! {
                    <EcgView doc=doc state=state index=index documents=documents debug=debug />
                }
                .into_any(),
                // The player's waveform shows the channels: no stacked view.
                WaveformKind::Audio => {
                    let group = doc.display_group().unwrap_or(0);
                    view! {
                        <AudioPlayer doc=doc group=group index=index documents=documents debug=debug />
                    }
                    .into_any()
                }
                WaveformKind::Other => view! {
                    <StackedView doc=doc state=state index=index documents=documents />
                }
                .into_any(),
            },
        }
    };
    view! {
        <div
            class="waveform-viewport"
            data-testid=format!("waveform-viewport-{index}")
            data-kind=move || match document.get() {
                Some(Ok(doc)) => match doc.kind {
                    WaveformKind::Ecg => "ecg",
                    WaveformKind::Audio => "audio",
                    WaveformKind::Other => "other",
                },
                _ => "",
            }
            data-sop=move || match document.get() {
                Some(Ok(doc)) => doc.sop_uid.clone(),
                _ => String::new(),
            }
        >
            <div class="doc-bar">
                <div class="doc-heading">
                    <span class="doc-title" data-testid="waveform-title" title=title.clone()>{title.clone()}</span>
                    <span class="doc-meta" data-testid="waveform-meta">{meta}</span>
                </div>
                {instance_select}
                {download_button}
            </div>
            <div class="waveform-body">{body}</div>
        </div>
    }
}

/// Height of the time axis under the stacked channels.
const AXIS_PX: f64 = 22.0;
/// Least height of a stacked row.
const MIN_ROW_PX: f64 = 36.0;

/// The page of the stacked channels of `group` for the state and a view of
/// `width` × `height` CSS pixels (headers aside).
fn stacked_for(
    group: &MultiplexGroup,
    state: &WaveformViewState,
    width: f64,
    height: f64,
) -> StackedPage {
    let n = group.channels.len().max(1) as f64;
    let row = ((height - AXIS_PX) / n).max(MIN_ROW_PX);
    let window = STACKED_WINDOW_S.min(group.duration_s()).max(1e-3);
    stacked_page(
        group,
        width.max(10.0),
        row,
        state.start_s,
        window,
        &state.gains,
    )
}

/// Draws the stacked channels, the time axis and the calipers.
fn draw_stacked(
    ctx: &CanvasRenderingContext2d,
    page: &StackedPage,
    group: &MultiplexGroup,
    state: &WaveformViewState,
) {
    let height = page.rows.last().map_or(0.0, |r| r.y_px + r.height_px);
    ctx.set_fill_style_str("#ffffff");
    ctx.fill_rect(0.0, 0.0, page.width_px, height + AXIS_PX);
    ctx.set_font("10px sans-serif");
    for (i, row) in page.rows.iter().enumerate() {
        // Row separator, zero line, the range at the right.
        ctx.set_stroke_style_str("#d0d4da");
        ctx.set_line_width(1.0);
        ctx.begin_path();
        ctx.move_to(0.0, row.y_px + row.height_px - 0.5);
        ctx.line_to(page.width_px, row.y_px + row.height_px - 0.5);
        ctx.stroke();
        if row.min < 0.0 && row.max > 0.0 {
            ctx.set_stroke_style_str("#eceff3");
            let y = page.y_px(i, 0.0);
            ctx.begin_path();
            ctx.move_to(0.0, y);
            ctx.line_to(page.width_px, y);
            ctx.stroke();
        }
        ctx.set_fill_style_str("#6b7280");
        let unit = unit_of(group, row.channel);
        let _ = ctx.fill_text(
            &format!("{} {unit}", shown_number(row.max, 1)),
            page.width_px - 70.0,
            row.y_px + 11.0,
        );
        let _ = ctx.fill_text(
            &format!("{} {unit}", shown_number(row.min, 1)),
            page.width_px - 70.0,
            row.y_px + row.height_px - 4.0,
        );
        ctx.set_stroke_style_str(TRACE);
        ctx.set_line_width(1.2);
        stroke_lines(ctx, &page.trace(i, group));
    }
    // Time axis: a tick per second (per tenth under 2 s).
    let span = page.end_s - page.start_s;
    let step = if span <= 2.0 { 0.1 } else { 1.0 };
    ctx.set_stroke_style_str("#6b7280");
    ctx.set_fill_style_str("#374151");
    ctx.set_line_width(1.0);
    let mut k = (page.start_s / step).ceil() as i64;
    while (k as f64) * step <= page.end_s + 1e-9 {
        let t = k as f64 * step;
        let x = page.x_px(t).round() + 0.5;
        ctx.begin_path();
        ctx.move_to(x, height);
        ctx.line_to(x, height + 5.0);
        ctx.stroke();
        let _ = ctx.fill_text(&format!("{} s", shown_number(t, 1)), x + 2.0, height + 15.0);
        k += 1;
    }
    for (i, c) in state.calipers.iter().enumerate() {
        let (Some(ends), Some(row)) = (
            page.caliper_px(c),
            page.rows.iter().find(|r| r.channel == c.channel),
        ) else {
            continue;
        };
        let text = caliper_text(c, &unit_of(group, c.channel), 1);
        draw_caliper(
            ctx,
            ends,
            (row.y_px, row.y_px + row.height_px),
            &text,
            state.selected == Some(i),
        );
    }
}

/// The channels of a waveform that is not an ECG, stacked one per row.
#[component]
pub fn StackedView(
    doc: Arc<WaveformDocument>,
    state: RwSignal<WaveformViewState>,
    index: usize,
    documents: WaveformDocuments,
) -> impl IntoView {
    let group_index = {
        let doc = doc.clone();
        Memo::new(move |_| {
            state
                .with(|s| s.group)
                .filter(|g| *g < doc.groups.len())
                .or(doc.display_group())
        })
    };
    let area_ref = NodeRef::<html::Div>::new();
    let canvas_ref = NodeRef::<html::Canvas>::new();
    let area_size = RwSignal::new((0.0f64, 0.0f64));
    observe_size(area_ref, area_size);
    let page = {
        let doc = doc.clone();
        Memo::new(move |_| {
            let group = doc.groups.get(group_index.get()?)?;
            let (w, h) = area_size.get();
            state.with(|s| Some(stacked_for(group, s, w, h)))
        })
    };
    {
        let doc = doc.clone();
        Effect::new(move |_| {
            let Some(page) = page.get() else { return };
            let Some(group) = group_index.get().and_then(|g| doc.groups.get(g)) else {
                return;
            };
            let Some(canvas) = canvas_ref.get() else {
                return;
            };
            let height = page.rows.last().map_or(0.0, |r| r.y_px + r.height_px) + AXIS_PX;
            let Some((ctx, _)) = prepare_canvas(&canvas, page.width_px, height) else {
                return;
            };
            state.with(|s| draw_stacked(&ctx, &page, group, s));
        });
    }
    // Keys of the cell: ← / → scroll, Delete removes the selected caliper.
    let keys = {
        let doc = doc.clone();
        Callback::new(move |key: WaveKey| {
            let group = group_index.get_untracked().and_then(|g| doc.groups.get(g));
            let window = group.map_or(STACKED_WINDOW_S, |g| STACKED_WINDOW_S.min(g.duration_s()));
            let mut took = false;
            state.update(|s| took = s.key(key, group, window));
            took
        })
    };
    let registration = documents.register_keys(index, keys);
    on_cleanup(move || documents.unregister_keys(index, registration));

    let drag = StoredValue::new(None::<Drag>);
    let point = move |ev: &PointerEvent| {
        let canvas = canvas_ref.get_untracked()?;
        let rect = canvas.get_bounding_client_rect();
        let [x, y] = client_point(ev);
        Some([x - rect.left(), y - rect.top()])
    };
    let on_down = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        let (Some(p), Some(page)) = (point(&ev), page.get_untracked()) else {
            return;
        };
        let mut d = None;
        state.update(|s| d = Some(press(&page, s, p)));
        drag.set_value(d);
        if let Some(canvas) = canvas_ref.get_untracked() {
            let _ = canvas.set_pointer_capture(ev.pointer_id());
        }
        ev.prevent_default();
    };
    let on_move = {
        let doc = doc.clone();
        move |ev: PointerEvent| {
            let Some(d) = drag.get_value() else { return };
            let (Some(p), Some(page)) = (point(&ev), page.get_untracked()) else {
                return;
            };
            let Some(group) = group_index.get_untracked().and_then(|g| doc.groups.get(g)) else {
                return;
            };
            let window = page.end_s - page.start_s;
            state.update(|s| drag_to(&page, s, d, p, group, window));
        }
    };
    let on_up = move |_: PointerEvent| {
        if let Some(d) = drag.get_value() {
            drag.set_value(None);
            state.update(|s| release(s, d));
        }
    };
    // Headers of the rows: name, unit, gain.
    let headers = {
        let doc = doc.clone();
        move || {
            let page = page.get()?;
            let group = doc.groups.get(group_index.get()?)?;
            let leads = LeadMap::of(group);
            let rows = page
                .rows
                .iter()
                .map(|row| {
                    let c = row.channel;
                    let name = channel_name(&leads, group, c);
                    let unit = unit_of(group, c);
                    let unit_attr = unit.clone();
                    let gain = move || state.with(|s| s.gains.get(c).copied().unwrap_or(1.0));
                    let options = CHANNEL_GAINS
                        .iter()
                        .map(|g| {
                            let g = *g;
                            view! {
                                <option value=g.to_string() prop:selected=move || gain() == g>
                                    {format!("× {}", shown_number(g, 2))}
                                </option>
                            }
                        })
                        .collect_view();
                    view! {
                        <div
                            class="waveform-row-header"
                            data-testid="waveform-row"
                            data-channel=c.to_string()
                            data-unit=unit_attr
                            style:height=format!("{}px", row.height_px)
                        >
                            <span class="waveform-row-name" title=name.clone()>{name.clone()}</span>
                            <span class="waveform-row-unit">{unit}</span>
                            <select
                                class="waveform-gain"
                                data-testid=format!("waveform-gain-{c}")
                                title=tr("Gain du canal")
                                on:change=move |ev| {
                                    if let Ok(g) = event_target_value(&ev).parse::<f64>() {
                                        state.update(|s| {
                                            if s.gains.len() <= c {
                                                s.gains.resize(c + 1, 1.0);
                                            }
                                            s.gains[c] = g;
                                        });
                                    }
                                }
                            >
                                {options}
                            </select>
                        </div>
                    }
                })
                .collect_view();
            Some(rows)
        }
    };
    let calipers = {
        let doc = doc.clone();
        move || {
            let group = doc.groups.get(group_index.get()?)?;
            let list = state.with(|s| s.calipers.clone());
            if list.is_empty() {
                return None;
            }
            let rows = list
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let text = caliper_text(c, &unit_of(group, c.channel), 1);
                    caliper_row(i, c, text, state)
                })
                .collect_view();
            Some(
                view! { <ul class="waveform-calipers" data-testid="waveform-calipers">{rows}</ul> },
            )
        }
    };
    let info = {
        let doc = doc.clone();
        move || {
            let group = doc.groups.get(group_index.get()?)?;
            Some(format!(
                "{} Hz · {} s · {}",
                shown_number(group.sampling_hz, 1),
                shown_number(group.duration_s(), 2),
                trf("{n} canal(aux)", &[("n", group.channels.len().to_string())]),
            ))
        }
    };
    let notes = notes_view(&doc);
    view! {
        <div
            class="stacked-view"
            data-testid="stacked-view"
            data-waveform-channels=move || page.with(|p| p.as_ref().map_or(0, |p| p.rows.len()).to_string())
            data-waveform-start=move || state.with(|s| s.start_s.to_string())
        >
            <div class="waveform-controls">
                <span class="waveform-info" data-testid="waveform-info">{info}</span>
                <button
                    class="ecg-tool"
                    class:active=move || state.with(|s| s.caliper_tool)
                    data-testid="waveform-caliper"
                    aria-pressed=move || state.with(|s| s.caliper_tool).to_string()
                    title=move || tr("Compas : glisser sur un canal mesure le temps et l'amplitude")
                    on:click=move |_| state.update(|s| s.caliper_tool = !s.caliper_tool)
                >
                    {move || tr("Compas")}
                </button>
                <button
                    class="ecg-tool"
                    data-testid="waveform-clear-calipers"
                    disabled=move || state.with(|s| s.calipers.is_empty())
                    on:click=move |_| state.update(|s| {
                        s.calipers.clear();
                        s.selected = None;
                    })
                >
                    {move || tr("Effacer les compas")}
                </button>
            </div>
            <div class="stacked-scroll">
                <div class="stacked-headers">{headers}</div>
                <div class="stacked-area" node_ref=area_ref>
                    <canvas
                        class="stacked-canvas"
                        data-testid="stacked-canvas"
                        node_ref=canvas_ref
                        class:caliper=move || state.with(|s| s.caliper_tool)
                        on:pointerdown=on_down
                        on:pointermove=on_move
                        on:pointerup=on_up
                        on:pointercancel=on_up
                    ></canvas>
                </div>
            </div>
            {calipers}
            {notes}
        </div>
    }
}

/// A row of the calipers' list, with its remove button.
pub(crate) fn caliper_row(
    i: usize,
    c: &Caliper,
    text: String,
    state: RwSignal<WaveformViewState>,
) -> impl IntoView + use<> {
    view! {
        <li
            class="waveform-caliper-row"
            class:selected=move || state.with(|s| s.selected == Some(i))
            data-testid="caliper-row"
            data-interval-ms=format_number(c.interval_ms(), 1)
            data-rate-bpm=c.rate_bpm().map(|r| format_number(r, 1)).unwrap_or_default()
            data-amplitude=format_number(c.amplitude_mv(), 3)
            on:click=move |_| state.update(|s| s.selected = Some(i))
        >
            <span>{text}</span>
            <button
                class="icon-button"
                data-testid="caliper-remove"
                title=move || tr("Supprimer le compas")
                aria-label=move || tr("Supprimer le compas")
                on:click=move |ev| {
                    ev.stop_propagation();
                    state.update(|s| {
                        if i < s.calipers.len() {
                            s.calipers.remove(i);
                            s.selected = None;
                        }
                    });
                }
            >
                "×"
            </button>
        </li>
    }
}
