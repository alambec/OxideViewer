//! Audio player of a waveform cell (BF-13, EF-13.3): Basic Voice and
//! General Audio played through Web Audio. The waveform of each channel
//! (min/max per column of device pixels, `core::ecg::decimate` on the
//! samples normalised for playback), a cursor, play/pause (`audio-play`),
//! a click on the waveform to seek, the volume (`audio-volume`) and the
//! time. Space plays or pauses, ← / → seek by 1 s, Shift by 5 s, in the
//! active cell (`WaveformDocuments::register_keys`).
//!
//! The samples are the core's (`MultiplexGroup::normalized`: the linear
//! sample over half its range, `UB` centred on 128, G.711 expanded), in an
//! `AudioBuffer` at the file's rate (`createBuffer` takes 3 000 to
//! 768 000 Hz; another rate is refused and said). The `AudioContext` is
//! created by the first press of play (browsers start sound only on a
//! gesture), then an `AudioBufferSourceNode` per start, through a
//! `GainNode`; all stopped and the context closed when the player goes.
//! With `?debug=1`, `window.oxideviewerAudioBuffer(cell)` gives the buffer's
//! rate, length and per channel the sums of its samples and of their
//! magnitudes, for the e2e.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::ecg::decimate;
use oxideviewer_core::waveform::{
    MultiplexGroup, SampleInterpretation, WaveformDocument, WaveformNote,
};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    AudioBuffer, AudioBufferOptions, AudioBufferSourceNode, AudioContext, AudioContextState,
    AudioScheduledSourceNode, CanvasRenderingContext2d, GainNode, PointerEvent,
};

use crate::components::viewport::device_pixel_ratio;
use crate::components::waveform_viewport::{
    channel_name, client_point, notes_list, observe_size, prepare_canvas,
};
use crate::i18n::{tr, trf};
use crate::waveforms::{WaveKey, WaveformDocuments, canvas_size, shown_number};

/// Sampling rates an `AudioBuffer` accepts (Web Audio, `createBuffer`).
pub const MIN_SAMPLE_RATE_HZ: f64 = 3_000.0;
pub const MAX_SAMPLE_RATE_HZ: f64 = 768_000.0;
/// Channels an `AudioBuffer` is sure to take.
pub const MAX_CHANNELS: usize = 32;
/// Seconds ← / → seek by, and with Shift.
pub const SEEK_STEP_S: f64 = 1.0;
pub const SEEK_PAGE_S: f64 = 5.0;
/// Least and greatest height of a channel's waveform, CSS pixels.
const MIN_ROW_PX: f64 = 48.0;
const MAX_ROW_PX: f64 = 160.0;
/// Colours of the waveform: still to play, played, the cursor.
const WAVE: &str = "#8a94a3";
const PLAYED: &str = "#0b63c5";
const CURSOR: &str = "#e65100";

/// Why a waveform cannot be played.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioRefusal {
    /// Outside 3 000–768 000 Hz, or not a number.
    SampleRate(f64),
    NoSamples,
    TooManyChannels(usize),
}

impl AudioRefusal {
    fn text(&self) -> String {
        match self {
            AudioRefusal::SampleRate(hz) => trf(
                "Lecture impossible : fréquence d'échantillonnage de {hz} Hz, hors des 3 000 à 768 000 Hz que le navigateur lit",
                &[("hz", shown_number(*hz, 1))],
            ),
            AudioRefusal::NoSamples => tr("Lecture impossible : aucun échantillon").to_owned(),
            AudioRefusal::TooManyChannels(n) => trf(
                "Lecture impossible : {n} canaux, plus que les 32 que le navigateur est sûr de lire",
                &[("n", n.to_string())],
            ),
        }
    }
}

/// The rate of the `AudioBuffer` of a group sampled at `hz`.
pub fn buffer_rate(hz: f64) -> Result<f32, AudioRefusal> {
    if hz.is_finite() && (MIN_SAMPLE_RATE_HZ..=MAX_SAMPLE_RATE_HZ).contains(&hz) {
        Ok(hz as f32)
    } else {
        Err(AudioRefusal::SampleRate(hz))
    }
}

/// The samples of each channel as the `AudioBuffer` takes them, in
/// [−1, 1] (`MultiplexGroup::normalized`), with the buffer's rate.
pub fn playback_channels(group: &MultiplexGroup) -> Result<(f32, Vec<Vec<f32>>), AudioRefusal> {
    let rate = buffer_rate(group.sampling_hz)?;
    let channels = group.channels.len();
    if channels > MAX_CHANNELS {
        return Err(AudioRefusal::TooManyChannels(channels));
    }
    let length = group.channels.iter().map(|c| c.values.len()).max();
    if length.unwrap_or(0) == 0 || u32::try_from(length.unwrap_or(0)).is_err() {
        return Err(AudioRefusal::NoSamples);
    }
    Ok((
        rate,
        (0..channels)
            .map(|c| group.normalized(c))
            .collect::<Vec<_>>(),
    ))
}

/// The position, in seconds, of a click `x_px` from the left of a waveform
/// `width_px` wide showing `duration_s`.
pub fn position_from_click(x_px: f64, width_px: f64, duration_s: f64) -> f64 {
    if !(width_px > 0.0 && duration_s > 0.0 && x_px.is_finite()) {
        return 0.0;
    }
    (x_px / width_px).clamp(0.0, 1.0) * duration_s
}

/// The position after ← / → (`forward`), by 5 s with Shift (`page`),
/// within the recording.
pub fn seek_by_key(position_s: f64, duration_s: f64, forward: bool, page: bool) -> f64 {
    let step = if page { SEEK_PAGE_S } else { SEEK_STEP_S };
    let to = if forward {
        position_s + step
    } else {
        position_s - step
    };
    to.clamp(0.0, duration_s.max(0.0))
}

/// A time as `m:ss.d`.
pub fn format_clock(seconds: f64) -> String {
    let tenths = (seconds.max(0.0) * 10.0).round() as u64;
    let (minutes, rest) = (tenths / 600, tenths % 600);
    format!("{minutes}:{:02}.{}", rest / 10, rest % 10)
}

/// What the player of a G.711 waveform says of its reading (`None` for
/// the other interpretations).
fn g711_note(interpretation: SampleInterpretation) -> Option<(&'static str, &'static str)> {
    match interpretation {
        SampleInterpretation::Ab => Some((
            tr("A-law G.711 lu selon PS3.3 C.10.9.1.5, sans inversion des bits pairs"),
            tr(
                "La norme DICOM stocke l'A-law sans l'inversion des bits pairs de la transmission téléphonique ; un appareil qui écrirait l'octet de la ligne téléphonique sonnerait brouillé, et aucun fichier réel ne permet de le vérifier",
            ),
        )),
        SampleInterpretation::Mb => Some((
            tr("μ-law G.711 lu selon PS3.3 C.10.9.1.5"),
            tr(
                "Le μ-law n'a pas d'inversion alternée des bits : le code DICOM est celui du tableau 2 de G.711",
            ),
        )),
        _ => None,
    }
}

/// The Web Audio objects of a player.
#[derive(Default)]
struct Engine {
    context: Option<AudioContext>,
    gain: Option<GainNode>,
    buffer: Option<AudioBuffer>,
    source: Option<AudioBufferSourceNode>,
    /// The `onended` of `source`, kept alive while it may fire.
    ended: Option<Closure<dyn FnMut()>>,
    /// Context time and position when `source` started.
    started_at: f64,
    started_from: f64,
    /// Bumped at every start and stop: an `ended` of a source since
    /// replaced does nothing.
    generation: u64,
}

impl Engine {
    /// The buffer of the samples, made the first time.
    fn buffer(&mut self, rate: f32, channels: &[Vec<f32>]) -> Result<AudioBuffer, JsValue> {
        if let Some(buffer) = &self.buffer {
            return Ok(buffer.clone());
        }
        let length = channels.iter().map(Vec::len).max().unwrap_or(0) as u32;
        let options = AudioBufferOptions::new(length, rate);
        options.set_number_of_channels(channels.len() as u32);
        let buffer = AudioBuffer::new(&options)?;
        for (i, samples) in channels.iter().enumerate() {
            buffer.copy_to_channel(samples, i as i32)?;
        }
        self.buffer = Some(buffer.clone());
        Ok(buffer)
    }

    /// Stops the source playing, if any, without its `ended`.
    fn stop(&mut self) {
        self.generation += 1;
        if let Some(source) = self.source.take() {
            AudioScheduledSourceNode::set_onended(&source, None);
            let _ = AudioScheduledSourceNode::stop(&source);
            let _ = source.disconnect();
        }
        self.ended = None;
    }

    /// The position while a source plays, within `duration`.
    fn position(&self, duration: f64) -> Option<f64> {
        let context = self.context.as_ref()?;
        self.source.as_ref()?;
        Some((self.started_from + context.current_time() - self.started_at).clamp(0.0, duration))
    }
}

/// Draws the waveform in device pixels: per row (`row_px` high) and
/// column its min/max, played (left of `played`, a fraction of the width)
/// or not, then the cursor.
fn draw_wave(
    ctx: &CanvasRenderingContext2d,
    columns: &[Vec<Option<(f32, f32)>>],
    row_px: f64,
    played: f64,
    scale: f64,
) {
    let _ = ctx.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    let Some(canvas) = ctx.canvas() else { return };
    let (width, height) = (f64::from(canvas.width()), f64::from(canvas.height()));
    let cursor = played.clamp(0.0, 1.0) * width;
    ctx.set_fill_style_str("#ffffff");
    ctx.fill_rect(0.0, 0.0, width, height);
    for (r, cols) in columns.iter().enumerate() {
        let top = r as f64 * row_px;
        let middle = top + row_px / 2.0;
        let half = row_px / 2.0 - 2.0 * scale;
        ctx.set_fill_style_str("#d0d4da");
        ctx.fill_rect(0.0, (top + row_px - scale).round(), width, scale.max(1.0));
        for (left, color) in [(false, WAVE), (true, PLAYED)] {
            ctx.set_fill_style_str(color);
            for (x, c) in cols.iter().enumerate() {
                let Some((lo, hi)) = *c else { continue };
                if ((x as f64) < cursor) != left {
                    continue;
                }
                let y0 = middle - f64::from(hi) * half;
                let y1 = middle - f64::from(lo) * half;
                ctx.fill_rect(x as f64, y0, 1.0, (y1 - y0).max(1.0));
            }
        }
    }
    ctx.set_fill_style_str(CURSOR);
    let w = (1.5 * scale).max(1.0);
    ctx.fill_rect(
        cursor.round().clamp(0.0, (width - w).max(0.0)),
        0.0,
        w,
        height,
    );
}

/// What `oxideviewerAudioBuffer(cell)` answers for a cell.
type DebugAnswer = Box<dyn Fn() -> JsValue>;

thread_local! {
    /// What `oxideviewerAudioBuffer(cell)` answers, per cell, with the
    /// token of its registration.
    static DEBUG_BUFFERS: RefCell<HashMap<usize, (u64, DebugAnswer)>> =
        RefCell::new(HashMap::new());
    static DEBUG_TOKEN: RefCell<u64> = const { RefCell::new(0) };
}

/// Installs `window.oxideviewerAudioBuffer(cell)` once.
fn install_debug_hook() {
    thread_local! {
        static INSTALLED: RefCell<bool> = const { RefCell::new(false) };
    }
    if INSTALLED.with(|i| i.replace(true)) {
        return;
    }
    let hook = Closure::<dyn Fn(u32) -> JsValue>::new(|cell: u32| {
        DEBUG_BUFFERS.with(|b| {
            b.borrow()
                .get(&(cell as usize))
                .map_or(JsValue::NULL, |(_, f)| f())
        })
    });
    let _ = js_sys::Reflect::set(&window(), &"oxideviewerAudioBuffer".into(), hook.as_ref());
    hook.forget();
}

/// The buffer as the e2e reads it: rate, length, and per channel its
/// length, the sum of its samples and of their magnitudes.
fn buffer_json(buffer: &AudioBuffer) -> JsValue {
    let channels: Vec<_> = (0..buffer.number_of_channels())
        .map(|c| {
            let data = buffer.get_channel_data(c).unwrap_or_default();
            let sum: f64 = data.iter().map(|&v| f64::from(v)).sum();
            let abs_sum: f64 = data.iter().map(|&v| f64::from(v).abs()).sum();
            serde_json::json!({ "length": data.len(), "sum": sum, "absSum": abs_sum })
        })
        .collect();
    let json = serde_json::json!({
        "sampleRate": buffer.sample_rate(),
        "length": buffer.length(),
        "numberOfChannels": buffer.number_of_channels(),
        "channels": channels,
    });
    js_sys::JSON::parse(&json.to_string()).unwrap_or(JsValue::NULL)
}

/// The player of the group `group` of an audio waveform.
#[component]
pub fn AudioPlayer(
    doc: Arc<WaveformDocument>,
    group: usize,
    index: usize,
    documents: WaveformDocuments,
    debug: bool,
) -> impl IntoView {
    let Some(g) = doc.groups.get(group) else {
        return ().into_any();
    };
    let interpretation = g.interpretation;
    let duration = g.duration_s();
    let names: Vec<String> = {
        let leads = oxideviewer_core::ecg::LeadMap::of(g);
        (0..g.channels.len())
            .map(|c| channel_name(&leads, g, c))
            .collect()
    };
    let info = format!(
        "{} Hz · {} · {}",
        shown_number(g.sampling_hz, 1),
        trf("{n} canal(aux)", &[("n", g.channels.len().to_string())]),
        interpretation.as_str(),
    );
    // An uncalibrated sound is expected: no physical unit to say.
    let notes = notes_list(
        doc.notes
            .iter()
            .filter(|n| !matches!(n, WaveformNote::Uncalibrated { .. }))
            .cloned()
            .collect(),
    );
    let note = g711_note(interpretation).map(|(text, title)| {
        view! { <span class="audio-g711-note" data-testid="audio-g711-note" title=title>{text}</span> }
    });
    let (rate, channels) = match playback_channels(g) {
        Ok((rate, channels)) => (rate, Arc::new(channels)),
        Err(refusal) => {
            return view! {
                <div class="audio-player" data-testid="audio-player" data-audio-refused="true">
                    <div class="waveform-controls">
                        <span class="waveform-info" data-testid="waveform-info">{info}</span>
                        {note}
                    </div>
                    <p class="doc-state error" data-testid="audio-refused">{refusal.text()}</p>
                    {notes}
                </div>
            }
            .into_any();
        }
    };
    let row_count = channels.len().max(1);

    let engine = StoredValue::new_local(Engine::default());
    let playing = RwSignal::new(false);
    let position = RwSignal::new(0.0f64);
    let volume = RwSignal::new(1.0f64);
    let failure = RwSignal::new(None::<String>);

    // The position follows the context's clock while a source plays.
    fn follow(
        engine: StoredValue<Engine, LocalStorage>,
        playing: RwSignal<bool>,
        position: RwSignal<f64>,
        duration: f64,
    ) {
        if !playing.try_get_untracked().unwrap_or(false) {
            return;
        }
        if let Some(Some(p)) = engine.try_with_value(|e| e.position(duration)) {
            position.set(p);
        }
        request_animation_frame(move || follow(engine, playing, position, duration));
    }

    let start = {
        let channels = channels.clone();
        move |from: f64| -> Result<(), JsValue> {
            let from = if from >= duration - 1e-6 { 0.0 } else { from };
            let ended = Closure::<dyn FnMut()>::new({
                let generation = engine.with_value(|e| e.generation) + 1;
                move || {
                    let mine = engine
                        .try_with_value(|e| e.generation == generation)
                        .unwrap_or(false);
                    if mine {
                        engine.update_value(|e| {
                            e.source = None;
                        });
                        playing.set(false);
                        position.set(duration);
                    }
                }
            });
            engine
                .try_update_value(|e| -> Result<(), JsValue> {
                    e.stop();
                    if e.context.is_none() {
                        let context = AudioContext::new()?;
                        let gain = context.create_gain()?;
                        gain.gain().set_value(volume.get_untracked() as f32);
                        gain.connect_with_audio_node(&context.destination())?;
                        e.context = Some(context);
                        e.gain = Some(gain);
                    }
                    let buffer = e.buffer(rate, &channels)?;
                    let (Some(context), Some(gain)) = (e.context.clone(), e.gain.clone()) else {
                        return Ok(());
                    };
                    if context.state() == AudioContextState::Suspended {
                        let _ = context.resume();
                    }
                    let source = context.create_buffer_source()?;
                    source.set_buffer(Some(&buffer));
                    source.connect_with_audio_node(&gain)?;
                    AudioScheduledSourceNode::set_onended(
                        &source,
                        Some(ended.as_ref().unchecked_ref()),
                    );
                    source.start_with_when_and_grain_offset(0.0, from)?;
                    // `stop` bumped the generation the closure expects.
                    e.started_at = context.current_time();
                    e.started_from = from;
                    e.source = Some(source);
                    e.ended = Some(ended);
                    Ok(())
                })
                .unwrap_or(Ok(()))?;
            position.set(from);
            if !playing.get_untracked() {
                playing.set(true);
                request_animation_frame(move || follow(engine, playing, position, duration));
            }
            Ok(())
        }
    };
    let start = StoredValue::new_local(start);
    let pause = move || {
        let at = engine
            .try_with_value(|e| e.position(duration))
            .flatten()
            .unwrap_or_else(|| position.get_untracked());
        engine.try_update_value(Engine::stop);
        playing.set(false);
        position.set(at);
    };
    let report = move |result: Result<(), JsValue>| match result {
        Ok(()) => failure.set(None),
        Err(e) => {
            let message = e
                .dyn_ref::<js_sys::Error>()
                .map(|e| String::from(e.message()))
                .or_else(|| e.as_string())
                .unwrap_or_default();
            playing.set(false);
            failure.set(Some(trf(
                "Le navigateur n'a pas pu lire le son : {e}",
                &[("e", message)],
            )));
        }
    };
    let toggle = move || {
        if playing.get_untracked() {
            pause();
        } else {
            let from = position.get_untracked();
            report(start.with_value(|s| s(from)));
        }
    };
    let seek = move |to: f64| {
        let to = to.clamp(0.0, duration);
        if playing.get_untracked() {
            report(start.with_value(|s| s(to)));
        } else {
            position.set(to);
        }
    };
    Effect::new(move |_| {
        let v = volume.get() as f32;
        engine.with_value(|e| {
            if let Some(gain) = &e.gain {
                gain.gain().set_value(v);
            }
        });
    });

    // Keys of the cell: Space, ← / → (Shift: 5 s).
    let keys = Callback::new(move |key: WaveKey| match key {
        WaveKey::PlayPause => {
            toggle();
            true
        }
        WaveKey::Scroll { forward, page } => {
            let from = engine
                .try_with_value(|e| e.position(duration))
                .flatten()
                .unwrap_or_else(|| position.get_untracked());
            seek(seek_by_key(from, duration, forward, page));
            true
        }
        WaveKey::Delete | WaveKey::Deselect => false,
    });
    let registration = documents.register_keys(index, keys);

    if debug {
        install_debug_hook();
        let channels = channels.clone();
        let answer: DebugAnswer = Box::new(move || {
            engine
                .try_update_value(|e| e.buffer(rate, &channels).ok())
                .flatten()
                .map_or(JsValue::NULL, |b| buffer_json(&b))
        });
        let token = DEBUG_TOKEN.with(|t| {
            let mut t = t.borrow_mut();
            *t += 1;
            *t
        });
        DEBUG_BUFFERS.with(|b| b.borrow_mut().insert(index, (token, answer)));
        on_cleanup(move || {
            DEBUG_BUFFERS.with(|b| {
                let mut b = b.borrow_mut();
                if b.get(&index).is_some_and(|(t, _)| *t == token) {
                    b.remove(&index);
                }
            });
        });
    }
    on_cleanup(move || {
        documents.unregister_keys(index, registration);
        engine.try_update_value(|e| {
            e.stop();
            if let Some(gain) = e.gain.take() {
                let _ = gain.disconnect();
            }
            if let Some(context) = e.context.take() {
                let _ = context.close();
            }
            e.buffer = None;
        });
    });

    // The waveform: a row per channel, min/max per device pixel column.
    let area_ref = NodeRef::<html::Div>::new();
    let canvas_ref = NodeRef::<html::Canvas>::new();
    let area_size = RwSignal::new((0.0f64, 0.0f64));
    observe_size(area_ref, area_size);
    // Width and height of the canvas (CSS pixels) and of a row.
    let geometry = Memo::new(move |_| {
        let (w, h) = area_size.get();
        let row = (h / row_count as f64).clamp(MIN_ROW_PX, MAX_ROW_PX);
        (w, row * row_count as f64, row)
    });
    let columns = {
        let channels = channels.clone();
        Memo::new(move |_| {
            let (w, height, _) = geometry.get();
            let (device, _, _) = canvas_size(w.max(1.0), height, device_pixel_ratio());
            channels
                .iter()
                .map(|c| decimate(c, device as usize))
                .collect::<Vec<_>>()
        })
    };
    Effect::new(move |_| {
        let Some(canvas) = canvas_ref.get() else {
            return;
        };
        let (w, height, row) = geometry.get();
        if w <= 0.0 {
            return;
        }
        let Some((ctx, scale)) = prepare_canvas(&canvas, w, height) else {
            return;
        };
        let at = position.get();
        columns
            .with(|columns| draw_wave(&ctx, columns, row * scale, at / duration.max(1e-9), scale));
    });
    let on_down = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        let Some(canvas) = canvas_ref.get_untracked() else {
            return;
        };
        let rect = canvas.get_bounding_client_rect();
        let [x, _] = client_point(&ev);
        seek(position_from_click(x - rect.left(), rect.width(), duration));
        ev.prevent_default();
    };
    let labels = names
        .iter()
        .map(|name| {
            view! {
                <div
                    class="audio-channel"
                    data-testid="audio-channel"
                    title=name.clone()
                    style:height=move || format!("{}px", geometry.get().2)
                >
                    {name.clone()}
                </div>
            }
        })
        .collect_view();
    let channel_count = channels.len();
    view! {
        <div
            class="audio-player"
            data-testid="audio-player"
            data-audio-playing=move || playing.get().to_string()
            data-audio-position-ms=move || ((position.get() * 1000.0).round() as i64).to_string()
            data-audio-duration-ms=((duration * 1000.0).round() as i64).to_string()
            data-audio-channels=channel_count.to_string()
            data-audio-rate=rate.to_string()
        >
            <div class="waveform-controls audio-controls">
                <button
                    class="audio-play"
                    data-testid="audio-play"
                    aria-pressed=move || playing.get().to_string()
                    title=move || if playing.get() { tr("Pause (Espace)") } else { tr("Lecture (Espace)") }
                    on:click=move |_| toggle()
                >
                    {move || if playing.get() { tr("Pause") } else { tr("Lecture") }}
                </button>
                <span class="audio-time" data-testid="audio-time">
                    {move || crate::i18n::decimal(&format!("{} / {}", format_clock(position.get()), format_clock(duration)))}
                </span>
                <label class="audio-volume-field">
                    <span>{move || tr("Volume sonore")}</span>
                    <input
                        type="range"
                        class="audio-volume"
                        data-testid="audio-volume"
                        min="0"
                        max="100"
                        step="1"
                        prop:value=move || ((volume.get() * 100.0).round() as i64).to_string()
                        on:input=move |ev| {
                            if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                volume.set((v / 100.0).clamp(0.0, 1.0));
                            }
                        }
                    />
                </label>
                <span class="waveform-info" data-testid="waveform-info">{info}</span>
                {note}
            </div>
            {move || failure.get().map(|f| view! { <p class="doc-state error" data-testid="audio-error">{f}</p> })}
            <div class="audio-wave">
                <div class="audio-channels">{labels}</div>
                <div class="audio-area" node_ref=area_ref>
                    <canvas
                        class="audio-canvas"
                        data-testid="audio-canvas"
                        node_ref=canvas_ref
                        title=move || tr("Cliquer pour se placer ; Espace : lecture ou pause ; ← / → : 1 s, Maj : 5 s")
                        on:pointerdown=on_down
                    ></canvas>
                </div>
            </div>
            {notes}
        </div>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::waveform::{Channel, Filters, Originality, g711};

    fn group(interpretation: SampleInterpretation, hz: f64, values: Vec<f32>) -> MultiplexGroup {
        MultiplexGroup {
            label: None,
            originality: Some(Originality::Original),
            time_offset_ms: 0.0,
            trigger_time_offset_ms: None,
            trigger_sample_position: None,
            sampling_hz: hz,
            samples: values.len(),
            interpretation,
            median: false,
            channels: vec![Channel {
                label: Some("Voix".into()),
                source: None,
                status: Vec::new(),
                units: None,
                sensitivity: None,
                correction: 1.0,
                baseline: 0.0,
                offset_s: 0.0,
                filters: Filters::default(),
                values,
            }],
        }
    }

    #[test]
    fn position_from_click() {
        // Half the waveform of 3 s: 1.5 s; outside clamped.
        assert_eq!(super::position_from_click(400.0, 800.0, 3.0), 1.5);
        assert_eq!(super::position_from_click(0.0, 800.0, 3.0), 0.0);
        assert_eq!(super::position_from_click(-5.0, 800.0, 3.0), 0.0);
        assert_eq!(super::position_from_click(900.0, 800.0, 3.0), 3.0);
        // No width or no sound: the start.
        assert_eq!(super::position_from_click(10.0, 0.0, 3.0), 0.0);
        assert_eq!(super::position_from_click(10.0, 800.0, 0.0), 0.0);
        assert_eq!(super::position_from_click(f64::NAN, 800.0, 3.0), 0.0);
    }

    #[test]
    fn seek_by_keys_is_clamped() {
        assert_eq!(seek_by_key(1.0, 3.0, true, false), 2.0);
        assert_eq!(seek_by_key(2.5, 3.0, true, false), 3.0);
        assert_eq!(seek_by_key(0.5, 3.0, false, false), 0.0);
        assert_eq!(seek_by_key(1.0, 30.0, true, true), 6.0);
        assert_eq!(seek_by_key(4.0, 30.0, false, true), 0.0);
        assert_eq!(seek_by_key(1.0, 0.0, true, true), 0.0);
        assert_eq!(format_clock(0.0), "0:00.0");
        assert_eq!(format_clock(1.54), "0:01.5");
        assert_eq!(format_clock(65.0), "1:05.0");
        assert_eq!(format_clock(59.96), "1:00.0");
    }

    #[test]
    fn normalised_samples_stay_in_unit_range() {
        // 16 bits signed: the extremes and 0.
        let ss = group(
            SampleInterpretation::Ss,
            44_100.0,
            vec![-32768.0, 32767.0, 0.0, 16384.0],
        );
        let (rate, channels) = playback_channels(&ss).unwrap();
        assert_eq!(rate, 44_100.0);
        assert_eq!(channels, [vec![-1.0, 32767.0 / 32768.0, 0.0, 0.5]]);
        // μ-law: every code expanded, over 32 768.
        let codes: Vec<f32> = (0..=255u8).map(|c| f32::from(g711::mu_law(c))).collect();
        let mb = group(SampleInterpretation::Mb, 8_000.0, codes);
        let (rate, channels) = playback_channels(&mb).unwrap();
        assert_eq!(rate, 8_000.0);
        assert!(channels[0].iter().all(|v| (-1.0..=1.0).contains(v)));
        assert_eq!(channels[0][0x80], 32124.0 / 32768.0);
        assert_eq!(channels[0][0x00], -32124.0 / 32768.0);
        assert_eq!(channels[0][0xFF], 0.0);
        // A gap is silent; UB is centred on 128.
        let ub = group(
            SampleInterpretation::Ub,
            8_000.0,
            vec![0.0, 128.0, 255.0, f32::NAN],
        );
        let (_, channels) = playback_channels(&ub).unwrap();
        assert_eq!(channels, [vec![-1.0, 0.0, 127.0 / 128.0, 0.0]]);
    }

    #[test]
    fn refuses_an_unsupported_sample_rate() {
        assert_eq!(buffer_rate(8_000.0), Ok(8_000.0));
        assert_eq!(buffer_rate(3_000.0), Ok(3_000.0));
        assert_eq!(buffer_rate(768_000.0), Ok(768_000.0));
        for hz in [2_999.0, 768_001.0, 0.0, -8_000.0, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(buffer_rate(hz), Err(AudioRefusal::SampleRate(_))),
                "{hz}"
            );
        }
        let slow = group(SampleInterpretation::Ss, 500.0, vec![0.0; 10]);
        assert_eq!(
            playback_channels(&slow).unwrap_err(),
            AudioRefusal::SampleRate(500.0)
        );
        let empty = group(SampleInterpretation::Ss, 8_000.0, Vec::new());
        assert_eq!(
            playback_channels(&empty).unwrap_err(),
            AudioRefusal::NoSamples
        );
        let mut many = group(SampleInterpretation::Ss, 8_000.0, vec![0.0; 4]);
        many.channels = vec![many.channels[0].clone(); 33];
        assert_eq!(
            playback_channels(&many).unwrap_err(),
            AudioRefusal::TooManyChannels(33)
        );
    }
}
