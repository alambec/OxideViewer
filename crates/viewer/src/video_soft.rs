//! The software MPEG-2 backend of the video cell (BF-13 task 7): no
//! browser decodes MPEG-2, so the worker of the decode module that indexed
//! the video keeps its stream and its decoder (`decode_worker::SoftVideo`,
//! `core::video::Mpeg2Decoder`) and answers one frame request at a time
//! with an RGBA picture, transferred. [`SoftSession`] is the page's side:
//! `video::SoftPlayer` decides what to ask and keeps the reserve, the
//! pictures are drawn in the cell's 2D canvas through a canvas of their
//! size (`putImageData`, then `drawImage` with the cell's camera, as a
//! WebCodecs `VideoFrame`).
//!
//! Nothing is decoded on the main thread (G4). When the worker dies (a
//! panic, a lack of memory: wasm has no unwinding), the cell says so and
//! keeps the last picture; the worker is not restarted for that video (it
//! would die on the same frame), and every other use gets a worker of its
//! own.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use js_sys::{Object, Uint8Array, Uint8ClampedArray};
use oxideviewer_core::video::Video;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData, MessageEvent};

use crate::decode_worker::{SoftWorker, get, number, set};
use crate::i18n::{tr, trf};
use crate::video::{Closable, FrameStep, SoftPlayer, SoftStep};
use crate::video_codec::count_open_frames;

thread_local! {
    /// The session opened last (`?debug=1`: `abort_last_worker`).
    static LAST: RefCell<Weak<RefCell<Inner>>> = const { RefCell::new(Weak::new()) };
}

/// `?debug=1`, `oxideviewerVideoAbortWorker()`: has the worker of the
/// software session opened last die as on a panic (G4, e2e); `false` when
/// there is none.
pub fn abort_last_worker() -> bool {
    LAST.with_borrow(|last| {
        let Some(inner) = last.upgrade() else {
            return false;
        };
        let s = inner.borrow();
        let msg = Object::new();
        set(&msg, "videoAbort", true);
        s.worker.as_ref().is_some_and(|w| w.post(&msg))
    })
}

/// A picture the worker sent, counted as an open frame until let go.
pub struct SoftFrame {
    image: ImageData,
}

impl SoftFrame {
    fn new(image: ImageData) -> SoftFrame {
        count_open_frames(1);
        SoftFrame { image }
    }
}

impl Closable for SoftFrame {
    fn close(self) {
        count_open_frames(-1);
    }
}

struct Inner {
    video: Rc<Video>,
    player: SoftPlayer<SoftFrame>,
    worker: Option<SoftWorker>,
    /// A canvas of the picture's size holding the shown frame, and which.
    canvas: Option<HtmlCanvasElement>,
    painted: Option<usize>,
    /// Worker time of the last frame, and the sum and count of all.
    decode_ms: Option<f64>,
    decode_total: (f64, u32),
    concealed: usize,
    /// The worker died: said by the cell, nothing more decoded.
    error: Option<String>,
    /// The last frame asked for that could not be decoded.
    frame_error: Option<String>,
    on_change: Rc<dyn Fn()>,
}

/// One MPEG-2 video's decoding worker and pictures; cheap to clone.
#[derive(Clone)]
pub struct SoftSession(Rc<RefCell<Inner>>);

impl SoftSession {
    /// The session of `video` (its index; its stream is the worker's),
    /// decoded by `worker`; `on_change` is called when the shown frame,
    /// the counts or the errors change.
    pub fn open(video: Rc<Video>, mut worker: SoftWorker, on_change: impl Fn() + 'static) -> Self {
        let frames = video.index.frames();
        let session = SoftSession(Rc::new(RefCell::new(Inner {
            video,
            player: SoftPlayer::new(frames),
            worker: None,
            canvas: None,
            painted: None,
            decode_ms: None,
            decode_total: (0.0, 0),
            concealed: 0,
            error: None,
            frame_error: None,
            on_change: Rc::new(on_change),
        })));
        let weak = Rc::downgrade(&session.0);
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new({
            let weak = weak.clone();
            move |event: MessageEvent| on_answer(&weak, &event.data())
        });
        let on_error = Closure::<dyn FnMut(JsValue)>::new(move |_: JsValue| died(&weak));
        worker.listen(on_message, on_error);
        session.0.borrow_mut().worker = Some(worker);
        LAST.with_borrow_mut(|last| *last = Rc::downgrade(&session.0));
        session
    }

    fn notify(&self) {
        let on_change = self.0.borrow().on_change.clone();
        on_change();
    }

    /// Posts the requests of `step`, then says a change.
    fn carry_out(&self, step: SoftStep) {
        let mut lost = false;
        {
            let s = self.0.borrow();
            if let Some(worker) = &s.worker {
                for frame in &step.requests {
                    let msg = Object::new();
                    set(&msg, "videoFrame", *frame as f64);
                    lost |= !worker.post(&msg);
                }
            }
        }
        if lost {
            died(&Rc::downgrade(&self.0));
        } else if step.changed {
            self.0.borrow_mut().frame_error = None;
            self.notify();
        }
    }

    pub fn error(&self) -> Option<String> {
        let s = self.0.borrow();
        s.error.clone().or_else(|| s.frame_error.clone())
    }

    /// The frame shown and its display size (the index's: the sample
    /// aspect ratio applied, as WebCodecs' `displayWidth`).
    pub fn shown(&self) -> Option<(usize, (u32, u32))> {
        let s = self.0.borrow();
        s.player.shown().map(|f| (f, s.video.index.display()))
    }

    pub fn pending(&self) -> Option<usize> {
        self.0.borrow().player.pending()
    }

    pub fn decode_ms(&self) -> Option<f64> {
        self.0.borrow().decode_ms
    }

    pub fn decode_mean_ms(&self) -> Option<f64> {
        let (sum, n) = self.0.borrow().decode_total;
        (n > 0).then(|| sum / f64::from(n))
    }

    pub fn concealed(&self) -> usize {
        self.0.borrow().concealed
    }

    /// Draws the shown frame at (x, y, w, h) of `ctx`.
    pub fn draw(&self, ctx: &CanvasRenderingContext2d, at: (f64, f64, f64, f64)) -> bool {
        let mut s = self.0.borrow_mut();
        let Some(shown) = s.player.shown() else {
            return false;
        };
        if s.painted != Some(shown) {
            let Some(image) = s.player.shown_item().map(|f| f.image.clone()) else {
                return false;
            };
            if s.canvas.is_none() {
                s.canvas = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.create_element("canvas").ok())
                    .and_then(|c| c.dyn_into::<HtmlCanvasElement>().ok());
            }
            let Some(canvas) = &s.canvas else {
                return false;
            };
            if canvas.width() != image.width() || canvas.height() != image.height() {
                canvas.set_width(image.width());
                canvas.set_height(image.height());
            }
            let painted = canvas
                .get_context("2d")
                .ok()
                .flatten()
                .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
                .is_some_and(|c| c.put_image_data(&image, 0.0, 0.0).is_ok());
            if !painted {
                return false;
            }
            s.painted = Some(shown);
        }
        s.canvas.as_ref().is_some_and(|canvas| {
            ctx.draw_image_with_html_canvas_element_and_dw_and_dh(canvas, at.0, at.1, at.2, at.3)
                .is_ok()
        })
    }

    /// Shows frame `frame` (presentation rank): at once when it is shown or
    /// kept, else once the worker answers.
    pub fn seek(&self, frame: usize) {
        let step = self.0.borrow_mut().player.seek(frame);
        self.carry_out(step);
    }

    /// While playing: shows the newest frame ready up to `due` after the
    /// last shown, and has the worker read ahead.
    pub fn play_to(&self, due: usize, last: Option<usize>) -> FrameStep {
        let (frame, step) = self.0.borrow_mut().player.play_to(due, last);
        self.carry_out(step);
        frame
    }

    /// Closes the pictures and the worker; the session does nothing after.
    pub fn close(&self) {
        let mut s = self.0.borrow_mut();
        s.player.close();
        // Dropped: terminated.
        s.worker = None;
        s.canvas = None;
        s.painted = None;
    }
}

/// An answer of the worker: a picture for the player, or why the frame
/// could not be decoded; the decoder's counts.
fn on_answer(weak: &Weak<RefCell<Inner>>, data: &JsValue) {
    let Some(inner) = weak.upgrade() else {
        return;
    };
    let session = SoftSession(inner);
    let Some(frame) = number(data, "videoFrame").map(|f| f as usize) else {
        return;
    };
    let image = get(data, "rgba")
        .dyn_into::<Uint8Array>()
        .ok()
        .zip(number(data, "width").zip(number(data, "height")))
        .and_then(|(rgba, (w, h))| {
            let clamped = Uint8ClampedArray::new(&rgba.buffer());
            ImageData::new_with_js_u8_clamped_array_and_sh(&clamped, w as u32, h as u32).ok()
        });
    let mut counts_changed = false;
    let step = {
        let mut s = session.0.borrow_mut();
        if let Some(ms) = number(data, "decodeMs") {
            s.decode_ms = Some(ms);
            s.decode_total.0 += ms;
            s.decode_total.1 += 1;
        }
        if let Some(concealed) = number(data, "concealed").map(|n| n as usize)
            && concealed != s.concealed
        {
            s.concealed = concealed;
            counts_changed = true;
        }
        let awaited = s.player.pending() == Some(frame);
        if image.is_none() && awaited {
            let why = get(data, "frameError")
                .as_string()
                .unwrap_or_else(|| tr("image illisible").to_owned());
            s.frame_error = Some(why);
            counts_changed = true;
        }
        s.player.answer(frame, image.map(SoftFrame::new))
    };
    if counts_changed && !step.changed {
        session.notify();
    }
    session.carry_out(step);
}

/// The worker died (or cannot be posted to): it is let go, the cell says
/// it.
fn died(weak: &Weak<RefCell<Inner>>) {
    let Some(inner) = weak.upgrade() else {
        return;
    };
    let session = SoftSession(inner);
    {
        let mut s = session.0.borrow_mut();
        if s.worker.is_none() || s.player.is_closed() {
            return;
        }
        s.worker = None;
        s.player.fail();
        s.error = Some(trf(
            "le décodage MPEG-2 s'est arrêté (flux corrompu ou mémoire insuffisante) ; image {n} gardée",
            &[(
                "n",
                s.player
                    .shown()
                    .map_or("–".to_owned(), |f| (f + 1).to_string()),
            )],
        ));
    }
    session.notify();
}
