//! WebCodecs for the video cell (BF-13, decision 1): hand-written bindings
//! of the few members used (`VideoDecoder`, `EncodedVideoChunk`,
//! `VideoFrame`, `drawImage` of a frame), without `web_sys_unstable_apis`,
//! and [`VideoSession`], one decoder fed by `core::video::plan_seek`.
//!
//! Every `VideoFrame` the decoder outputs is either shown (one at a time),
//! kept in the bounded reserve (`video::FrameReserve`), or closed at once;
//! the shown one is closed when another replaces it, everything when the
//! session closes (the cell unmounts or changes instance): a frame left
//! open holds the decoder's memory and stalls it. [`open_frames`] counts
//! them (`data-video-open-frames`).
//!
//! [`VideoBackend`] is what the cell drives: this session, or the software
//! decoder of MPEG-2 (`video_soft::SoftSession`, in a worker), with one
//! contract — a frame by presentation rank, a reserve of 8 decoded frames
//! at most, a play paced by the clock with the frames skipped counted,
//! everything closed when the cell closes it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use js_sys::{Object, Promise, Reflect, Uint8Array};
use oxideviewer_core::video::{DecoderState, SeekPlan, Video, VideoIndex, plan_seek};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::CanvasRenderingContext2d;

use crate::video::{Closable, FrameReserve, FrameStep, MAX_DECODE_QUEUE, RESERVE_FRAMES};

#[wasm_bindgen]
extern "C" {
    /// WebCodecs' `VideoDecoder`.
    #[derive(Clone, Debug)]
    #[wasm_bindgen(js_name = VideoDecoder)]
    pub type VideoDecoder;

    #[wasm_bindgen(catch, constructor, js_class = VideoDecoder)]
    fn new(init: &Object) -> Result<VideoDecoder, JsValue>;

    #[wasm_bindgen(catch, method, js_class = VideoDecoder)]
    fn configure(this: &VideoDecoder, config: &Object) -> Result<(), JsValue>;

    #[wasm_bindgen(catch, method, js_class = VideoDecoder)]
    fn decode(this: &VideoDecoder, chunk: &EncodedVideoChunk) -> Result<(), JsValue>;

    #[wasm_bindgen(catch, method, js_class = VideoDecoder)]
    fn flush(this: &VideoDecoder) -> Result<Promise, JsValue>;

    #[wasm_bindgen(catch, method, js_class = VideoDecoder)]
    fn reset(this: &VideoDecoder) -> Result<(), JsValue>;

    #[wasm_bindgen(catch, method, js_class = VideoDecoder)]
    fn close(this: &VideoDecoder) -> Result<(), JsValue>;

    #[wasm_bindgen(method, getter, js_class = VideoDecoder, js_name = decodeQueueSize)]
    fn decode_queue_size(this: &VideoDecoder) -> u32;

    #[wasm_bindgen(method, getter, js_class = VideoDecoder)]
    fn state(this: &VideoDecoder) -> String;

    #[wasm_bindgen(catch, static_method_of = VideoDecoder, js_class = VideoDecoder, js_name = isConfigSupported)]
    fn is_config_supported(config: &Object) -> Result<Promise, JsValue>;

    /// WebCodecs' `EncodedVideoChunk`.
    #[wasm_bindgen(js_name = EncodedVideoChunk)]
    pub type EncodedVideoChunk;

    #[wasm_bindgen(catch, constructor, js_class = EncodedVideoChunk)]
    fn new(init: &Object) -> Result<EncodedVideoChunk, JsValue>;

    /// WebCodecs' `VideoFrame`.
    #[wasm_bindgen(js_name = VideoFrame)]
    pub type VideoFrame;

    #[wasm_bindgen(method, getter, js_class = VideoFrame)]
    fn timestamp(this: &VideoFrame) -> f64;

    #[wasm_bindgen(method, getter, js_class = VideoFrame, js_name = displayWidth)]
    fn display_width(this: &VideoFrame) -> u32;

    #[wasm_bindgen(method, getter, js_class = VideoFrame, js_name = displayHeight)]
    fn display_height(this: &VideoFrame) -> u32;

    #[wasm_bindgen(method, js_class = VideoFrame, js_name = close)]
    fn close_frame(this: &VideoFrame);

    /// A `CanvasRenderingContext2D`, for its `drawImage` of a `VideoFrame`
    /// (web-sys has it only under its unstable APIs).
    #[wasm_bindgen(js_name = CanvasRenderingContext2D)]
    type Context2d;

    #[wasm_bindgen(catch, method, js_class = CanvasRenderingContext2D, js_name = drawImage)]
    fn draw_video_frame(
        this: &Context2d,
        frame: &VideoFrame,
        dx: f64,
        dy: f64,
        dw: f64,
        dh: f64,
    ) -> Result<(), JsValue>;
}

thread_local! {
    /// `VideoFrame`s output and not closed yet, every session together.
    static OPEN_FRAMES: Cell<i64> = const { Cell::new(0) };
}

/// Decoded frames not closed yet, every video cell together (`?debug=1`:
/// `data-video-open-frames`, `oxideviewerVideoOpenFrames()`).
pub fn open_frames() -> i64 {
    OPEN_FRAMES.with(Cell::get)
}

/// Counts `delta` more decoded frames held (`open_frames`): WebCodecs'
/// `VideoFrame`s, and the pictures a software decoder sent
/// (`video_soft::SoftFrame`).
pub(crate) fn count_open_frames(delta: i64) {
    OPEN_FRAMES.with(|n| n.set(n.get() + delta));
}

/// A decoded frame, closed exactly once.
pub struct Frame(VideoFrame);

impl Frame {
    fn new(frame: VideoFrame) -> Frame {
        count_open_frames(1);
        Frame(frame)
    }
}

impl Closable for Frame {
    fn close(self) {
        self.0.close_frame();
        count_open_frames(-1);
    }
}

/// Whether this browser has WebCodecs' `VideoDecoder`.
pub fn has_webcodecs() -> bool {
    Reflect::has(&js_sys::global(), &JsValue::from_str("VideoDecoder")).unwrap_or(false)
}

fn set(object: &Object, key: &str, value: &JsValue) {
    let _ = Reflect::set(object, &JsValue::from_str(key), value);
}

/// The `VideoDecoderConfig` of a video: its codec string, coded size,
/// `avcC`/`hvcC` description (MP4), and the colour space of its stream —
/// else BT.601 under 720 lines: Chromium ignores the VUI and assumes
/// BT.709 otherwise (BF-13 task 0).
pub fn decoder_config(index: &VideoIndex) -> Object {
    let config = Object::new();
    set(&config, "codec", &JsValue::from_str(&index.codec_string));
    set(&config, "codedWidth", &JsValue::from(index.coded.0));
    set(&config, "codedHeight", &JsValue::from(index.coded.1));
    let (dw, dh) = index.display();
    set(&config, "displayAspectWidth", &JsValue::from(dw));
    set(&config, "displayAspectHeight", &JsValue::from(dh));
    if let Some(description) = &index.description {
        set(
            &config,
            "description",
            &Uint8Array::from(description.as_slice()).into(),
        );
    }
    let space = index.color_space();
    let color = Object::new();
    set(&color, "primaries", &JsValue::from_str(space.primaries));
    set(&color, "transfer", &JsValue::from_str(space.transfer));
    set(&color, "matrix", &JsValue::from_str(space.matrix));
    set(&color, "fullRange", &JsValue::from_bool(space.full_range));
    set(&config, "colorSpace", &color);
    // Frames out as soon as the stream allows (no frame threads holding them).
    set(&config, "optimizeForLatency", &JsValue::TRUE);
    config
}

/// Whether the browser decodes `index` (`VideoDecoder.isConfigSupported`,
/// never the browser's name); `Err` with why not.
pub async fn check_support(index: &VideoIndex) -> Result<(), String> {
    use crate::i18n::{tr, trf};
    let refused = || {
        trf(
            "Ce navigateur ne décode pas la vidéo {codec} ({string})",
            &[
                ("codec", index.codec.name().to_owned()),
                ("string", index.codec_string.clone()),
            ],
        )
    };
    if !has_webcodecs() {
        return Err(
            tr("Ce navigateur n'a pas WebCodecs : la vidéo ne peut pas être lue ici").to_owned(),
        );
    }
    let promise =
        VideoDecoder::is_config_supported(&decoder_config(index)).map_err(|_| refused())?;
    let answer = wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map_err(|_| refused())?;
    let supported = Reflect::get(&answer, &JsValue::from_str("supported"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if supported { Ok(()) } else { Err(refused()) }
}

fn message(e: &JsValue) -> String {
    e.dyn_ref::<js_sys::Error>()
        .map(|e| String::from(e.message()))
        .or_else(|| e.as_string())
        .unwrap_or_else(|| format!("{e:?}"))
}

struct Inner {
    video: Rc<Video>,
    config: Object,
    decoder: Option<VideoDecoder>,
    state: DecoderState,
    reserve: FrameReserve<Frame>,
    shown: Option<(usize, Frame)>,
    /// The frame asked for and not shown yet, and when it was asked (ms).
    target: Option<(usize, f64)>,
    /// When units were last sent (ms): a target still missing once the
    /// queue is empty is forced out by a flush.
    sent_at: f64,
    flushing: bool,
    /// Time from asking a frame to showing it, ms.
    decode_ms: Option<f64>,
    error: Option<String>,
    closed: bool,
    on_change: Rc<dyn Fn()>,
    // Kept alive while the decoder may call them.
    _output: Option<Closure<dyn FnMut(VideoFrame)>>,
    _error: Option<Closure<dyn FnMut(JsValue)>>,
}

/// One video's decoder and decoded frames; cheap to clone. Closed (frames
/// and decoder) by [`VideoSession::close`], or when the last clone goes.
#[derive(Clone)]
pub struct VideoSession(Rc<RefCell<Inner>>);

impl VideoSession {
    /// A decoder for `video` (whose support was checked); `on_change` is
    /// called when the shown frame changes or the decoder fails.
    pub fn open(video: Rc<Video>, on_change: impl Fn() + 'static) -> VideoSession {
        let config = decoder_config(&video.index);
        let session = VideoSession(Rc::new(RefCell::new(Inner {
            video,
            config,
            decoder: None,
            state: DecoderState::default(),
            reserve: FrameReserve::new(RESERVE_FRAMES),
            shown: None,
            target: None,
            sent_at: 0.0,
            flushing: false,
            decode_ms: None,
            error: None,
            closed: false,
            on_change: Rc::new(on_change),
            _output: None,
            _error: None,
        })));
        session.start_decoder();
        session
    }

    fn notify(&self) {
        let on_change = self.0.borrow().on_change.clone();
        on_change();
    }

    /// Creates and configures the decoder; on failure the error is kept.
    fn start_decoder(&self) {
        let weak = Rc::downgrade(&self.0);
        let output = Closure::<dyn FnMut(VideoFrame)>::new({
            let weak = weak.clone();
            move |frame: VideoFrame| on_output(&weak, Frame::new(frame))
        });
        let error = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let session = VideoSession(inner);
            {
                let mut s = session.0.borrow_mut();
                if s.closed {
                    return;
                }
                s.error = Some(message(&e));
                s.decoder = None;
                s.state = DecoderState::default();
                s.target = None;
            }
            session.notify();
        });
        let init = Object::new();
        set(&init, "output", output.as_ref());
        set(&init, "error", error.as_ref());
        let mut s = self.0.borrow_mut();
        let made = VideoDecoder::new(&init).and_then(|d| d.configure(&s.config).map(|()| d));
        match made {
            Ok(decoder) => {
                s.decoder = Some(decoder);
                s.state = DecoderState::default();
            }
            Err(e) => s.error = Some(message(&e)),
        }
        s._output = Some(output);
        s._error = Some(error);
    }

    pub fn index(&self) -> VideoIndex {
        self.0.borrow().video.index.clone()
    }

    pub fn error(&self) -> Option<String> {
        self.0.borrow().error.clone()
    }

    /// The frame shown and its display size.
    pub fn shown(&self) -> Option<(usize, (u32, u32))> {
        let s = self.0.borrow();
        s.shown
            .as_ref()
            .map(|(f, frame)| (*f, (frame.0.display_width(), frame.0.display_height())))
    }

    /// The frame asked for and not shown yet.
    pub fn pending(&self) -> Option<usize> {
        self.0.borrow().target.map(|(f, _)| f)
    }

    pub fn decode_ms(&self) -> Option<f64> {
        self.0.borrow().decode_ms
    }

    /// Frames waiting in the reserve.
    pub fn reserved(&self) -> usize {
        self.0.borrow().reserve.len()
    }

    /// Draws the shown frame at (x, y, w, h) of `ctx`.
    pub fn draw(&self, ctx: &CanvasRenderingContext2d, at: (f64, f64, f64, f64)) -> bool {
        let s = self.0.borrow();
        match &s.shown {
            Some((_, frame)) => ctx
                .unchecked_ref::<Context2d>()
                .draw_video_frame(&frame.0, at.0, at.1, at.2, at.3)
                .is_ok(),
            None => false,
        }
    }

    /// Shows frame `frame` (presentation rank): at once when it is shown or
    /// in the reserve, else once decoded (`plan_seek`).
    pub fn seek(&self, frame: usize, now_ms: f64) {
        let frames = self.0.borrow().video.index.frames();
        if frames == 0 || self.0.borrow().closed {
            return;
        }
        let frame = frame.min(frames - 1);
        if self
            .0
            .borrow()
            .shown
            .as_ref()
            .is_some_and(|(f, _)| *f == frame)
        {
            self.0.borrow_mut().target = None;
            return;
        }
        let taken = self.0.borrow_mut().reserve.take(frame);
        if let Some(ready) = taken {
            self.show(frame, ready, Some(0.0));
            return;
        }
        if self.0.borrow().target.is_some_and(|(f, _)| f == frame) {
            return;
        }
        self.0.borrow_mut().target = Some((frame, now_ms));
        self.decode_towards(frame, now_ms, None, true);
    }

    /// While playing: shows the newest decoded frame up to `due` after the
    /// last shown (`last`, `None` after a seek or a loop), keeps the decoder
    /// ahead, and restarts it when `due` cannot come out of what it holds.
    pub fn play_to(&self, due: usize, last: Option<usize>, now_ms: f64) -> FrameStep {
        let frames = self.0.borrow().video.index.frames();
        if frames == 0 || self.0.borrow().closed {
            return FrameStep {
                show: None,
                dropped: 0,
            };
        }
        let due = due.min(frames - 1);
        let step = {
            let s = self.0.borrow();
            let shown = s.shown.as_ref().map(|(f, _)| *f);
            crate::video::next_frame(due, last, |f| shown == Some(f) || s.reserve.contains(f))
        };
        if let Some(f) = step.show {
            let taken = self.0.borrow_mut().reserve.take(f);
            if let Some(ready) = taken {
                self.show(f, ready, None);
            }
            // Older frames will not be shown any more.
            self.0.borrow_mut().reserve.close_where(|g| g < f);
        }
        let shown = self.0.borrow().shown.as_ref().map(|(f, _)| *f);
        if shown != Some(due) {
            let plan = {
                let s = self.0.borrow();
                plan_seek(&s.video.index, &s.state, due as u32)
            };
            let restart = matches!(plan, Some(SeekPlan::Restart { .. }));
            let targeted = self.0.borrow().target.is_some_and(|(f, _)| f == due);
            if restart && !targeted {
                self.0.borrow_mut().target = Some((due, now_ms));
                self.decode_towards(due, now_ms, None, true);
            }
        }
        // Ahead: what the reserve and the queue have room for.
        let ahead = (due + RESERVE_FRAMES).min(frames - 1);
        let room = {
            let s = self.0.borrow();
            let queued = s.decoder.as_ref().map_or(0, |d| d.decode_queue_size());
            (RESERVE_FRAMES as u32)
                .saturating_sub(s.reserve.len() as u32)
                .min(MAX_DECODE_QUEUE.saturating_sub(queued))
        };
        if room > 0 {
            self.decode_towards(ahead, now_ms, Some(room), false);
        }
        step
    }

    /// Sends the decoder what frame `frame` needs: a restart when the plan
    /// says so and `restart` allows it, at most `room` units of a
    /// continuation.
    fn decode_towards(&self, frame: usize, now_ms: f64, room: Option<u32>, restart: bool) {
        if self.0.borrow().decoder.is_none() {
            if self.0.borrow().error.is_some() {
                return;
            }
            self.start_decoder();
        }
        let plan = {
            let s = self.0.borrow();
            plan_seek(&s.video.index, &s.state, frame as u32)
        };
        let Some(plan) = plan else {
            return;
        };
        let restarting = matches!(plan, SeekPlan::Restart { .. });
        if restarting && !restart {
            return;
        }
        let mut s = self.0.borrow_mut();
        let Some(decoder) = s.decoder.clone() else {
            return;
        };
        if restarting {
            // Whatever it holds is dropped; it wants its configuration and a
            // key again.
            if decoder.reset().is_err() || decoder.configure(&s.config).is_err() {
                return;
            }
            s.flushing = false;
        }
        let units = plan.units();
        let end = match room {
            Some(room) => units.end.min(units.start.saturating_add(room)),
            None => units.end,
        };
        let first = if restarting { Some(units.start) } else { None };
        for d in units.start..end {
            let Some(unit) = s.video.index.units.get(d as usize) else {
                break;
            };
            let data = if first == Some(d) {
                s.video.key_chunk(d as usize)
            } else {
                std::borrow::Cow::Borrowed(s.video.chunk(d as usize))
            };
            let init = Object::new();
            set(
                &init,
                "type",
                &JsValue::from_str(if unit.key { "key" } else { "delta" }),
            );
            set(&init, "timestamp", &JsValue::from_f64(unit.time_us as f64));
            set(&init, "data", &Uint8Array::from(&data[..]).into());
            let sent = EncodedVideoChunk::new(&init).and_then(|c| decoder.decode(&c));
            if let Err(e) = sent {
                s.error = Some(message(&e));
                drop(s);
                self.notify();
                return;
            }
        }
        let complete = end == units.end;
        let mut next = if complete {
            plan.sent(&s.state)
        } else {
            match plan {
                SeekPlan::Restart { from_key, .. } => DecoderState {
                    started_at: Some(from_key),
                    next: end,
                    output: None,
                },
                SeekPlan::Continue { .. } => DecoderState {
                    next: end.max(s.state.next),
                    ..s.state
                },
            }
        };
        if restarting {
            next.output = None;
        }
        s.state = next;
        s.sent_at = now_ms;
        if complete && plan.flush() {
            s.flushing = true;
            drop(s);
            self.flush(&decoder);
        }
    }

    /// Asks the decoder for every frame it holds; a key comes next.
    fn flush(&self, decoder: &VideoDecoder) {
        let Ok(promise) = decoder.flush() else {
            return;
        };
        let weak = Rc::downgrade(&self.0);
        wasm_bindgen_futures::spawn_local(async move {
            // A reset meanwhile rejects it: nothing to do then.
            let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().flushing = false;
            }
        });
    }

    /// Called at each animation frame while a frame is awaited: a decoder
    /// that holds the frame longer than the stream's reordering says (its
    /// queue empty for a while) is made to output it by a flush.
    pub fn poll(&self, now_ms: f64) {
        let decoder = {
            let mut s = self.0.borrow_mut();
            let waiting = s.target.is_some() && !s.flushing && !s.closed;
            let idle = s
                .decoder
                .as_ref()
                .is_some_and(|d| d.decode_queue_size() == 0);
            if !(waiting && idle && now_ms - s.sent_at > 120.0) {
                return;
            }
            s.flushing = true;
            // After a flush it wants a key: the next plan restarts.
            s.state.started_at = None;
            s.decoder.clone()
        };
        if let Some(decoder) = decoder {
            self.flush(&decoder);
        }
    }

    fn show(&self, frame: usize, ready: Frame, decode_ms: Option<f64>) {
        {
            let mut s = self.0.borrow_mut();
            if let Some((_, old)) = s.shown.take() {
                old.close();
            }
            s.shown = Some((frame, ready));
            if s.target.is_some_and(|(f, _)| f == frame) {
                s.target = None;
            }
            if let Some(ms) = decode_ms {
                s.decode_ms = Some(ms);
            }
        }
        self.notify();
    }

    /// Closes the frames and the decoder; the session does nothing after.
    pub fn close(&self) {
        let mut s = self.0.borrow_mut();
        if s.closed {
            return;
        }
        s.closed = true;
        s.reserve.clear();
        if let Some((_, frame)) = s.shown.take() {
            frame.close();
        }
        if let Some(decoder) = s.decoder.take() {
            let _ = decoder.reset();
            let _ = decoder.close();
        }
        s.target = None;
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.reserve.clear();
        if let Some((_, frame)) = self.shown.take() {
            frame.close();
        }
        if let Some(decoder) = self.decoder.take() {
            let _ = decoder.reset();
            let _ = decoder.close();
        }
    }
}

/// A frame the decoder output: shown when asked for, kept in the reserve
/// when it may be shown soon, else closed.
fn on_output(weak: &Weak<RefCell<Inner>>, frame: Frame) {
    let Some(inner) = weak.upgrade() else {
        frame.close();
        return;
    };
    let session = VideoSession(inner);
    let (number, target) = {
        let mut s = session.0.borrow_mut();
        if s.closed {
            drop(s);
            frame.close();
            return;
        }
        let Some(number) = s
            .video
            .index
            .frame_of_timestamp(frame.0.timestamp().round() as i64)
        else {
            drop(s);
            frame.close();
            return;
        };
        // What the decoder output since it started (outputs of before a
        // reset, if any, say nothing of it).
        let started = s.state.started_at.unwrap_or(0);
        let decode = s.video.index.frame(number).map_or(0, |u| u.decode);
        if decode >= started {
            s.state.output = Some(
                s.state
                    .output
                    .map_or(number as u32, |o| o.max(number as u32)),
            );
        }
        (number, s.target)
    };
    match target {
        Some((wanted, asked)) if wanted == number => {
            let now = crate::components::viewport::now_ms();
            session.show(number, frame, Some(now - asked));
        }
        _ => {
            let mut s = session.0.borrow_mut();
            let shown = s.shown.as_ref().map(|(f, _)| *f);
            if shown == Some(number) {
                drop(s);
                frame.close();
                return;
            }
            let around = target.map(|(f, _)| f).or(shown).unwrap_or(0);
            s.reserve.insert(number, frame, around);
        }
    }
}

/// What decodes a video cell's frames: WebCodecs (H.264, HEVC), or the
/// software MPEG-2 decoder of a worker (BF-13 task 7). Both keep the same
/// contract (see the module).
#[derive(Clone)]
pub enum VideoBackend {
    WebCodecs(VideoSession),
    Software(crate::video_soft::SoftSession),
}

impl VideoBackend {
    /// `webcodecs` or `software` (`data-video-decoder`).
    pub fn kind(&self) -> &'static str {
        match self {
            VideoBackend::WebCodecs(_) => "webcodecs",
            VideoBackend::Software(_) => "software",
        }
    }

    /// Why it does not decode (any more), or the last frame it could not.
    pub fn error(&self) -> Option<String> {
        match self {
            VideoBackend::WebCodecs(s) => s.error(),
            VideoBackend::Software(s) => s.error(),
        }
    }

    /// The frame shown and its display size.
    pub fn shown(&self) -> Option<(usize, (u32, u32))> {
        match self {
            VideoBackend::WebCodecs(s) => s.shown(),
            VideoBackend::Software(s) => s.shown(),
        }
    }

    /// The frame asked for and not shown yet.
    pub fn pending(&self) -> Option<usize> {
        match self {
            VideoBackend::WebCodecs(s) => s.pending(),
            VideoBackend::Software(s) => s.pending(),
        }
    }

    /// `data-video-decode-ms`: from asking a frame to showing it
    /// (WebCodecs), the time the worker took for the last frame (software).
    pub fn decode_ms(&self) -> Option<f64> {
        match self {
            VideoBackend::WebCodecs(s) => s.decode_ms(),
            VideoBackend::Software(s) => s.decode_ms(),
        }
    }

    /// Mean time per frame in the worker (software only).
    pub fn decode_mean_ms(&self) -> Option<f64> {
        match self {
            VideoBackend::WebCodecs(_) => None,
            VideoBackend::Software(s) => s.decode_mean_ms(),
        }
    }

    /// Slices concealed (left black) so far (software only, G5).
    pub fn concealed(&self) -> usize {
        match self {
            VideoBackend::WebCodecs(_) => 0,
            VideoBackend::Software(s) => s.concealed(),
        }
    }

    /// Draws the shown frame at (x, y, w, h) of `ctx`.
    pub fn draw(&self, ctx: &CanvasRenderingContext2d, at: (f64, f64, f64, f64)) -> bool {
        match self {
            VideoBackend::WebCodecs(s) => s.draw(ctx, at),
            VideoBackend::Software(s) => s.draw(ctx, at),
        }
    }

    /// Shows frame `frame` (presentation rank).
    pub fn seek(&self, frame: usize, now_ms: f64) {
        match self {
            VideoBackend::WebCodecs(s) => s.seek(frame, now_ms),
            VideoBackend::Software(s) => s.seek(frame),
        }
    }

    /// While playing: the newest frame ready up to `due` after `last`.
    pub fn play_to(&self, due: usize, last: Option<usize>, now_ms: f64) -> FrameStep {
        match self {
            VideoBackend::WebCodecs(s) => s.play_to(due, last, now_ms),
            VideoBackend::Software(s) => s.play_to(due, last),
        }
    }

    /// At each animation frame while a frame is awaited.
    pub fn poll(&self, now_ms: f64) {
        if let VideoBackend::WebCodecs(s) = self {
            s.poll(now_ms);
        }
    }

    /// Closes the frames and the decoder (the worker, for the software one).
    pub fn close(&self) {
        match self {
            VideoBackend::WebCodecs(s) => s.close(),
            VideoBackend::Software(s) => s.close(),
        }
    }
}
