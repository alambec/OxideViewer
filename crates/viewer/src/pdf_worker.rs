//! PDF pages rendered off the main thread: a Web Worker running the
//! `pdf_worker` binary (`hayro`, see `oxideviewer_core::pdf`), started the
//! first time a PDF opens (its module is large: the standard fonts are in
//! it) and shared by every open PDF. The page keeps each PDF's bytes, so a
//! worker that dies (a page `hayro` cannot handle) is replaced and the PDFs
//! reopened in the new one. There is no main-thread fallback: it would link
//! `hayro` and its fonts (some 4 MB) into the app's own module, loaded by
//! every session for a path almost never taken; after [`MAX_RESTARTS`], or
//! when no worker can start, opening and drawing fail with
//! [`UNAVAILABLE`] (the document can still be downloaded).
//!
//! Messages, page → worker: `{op: "open", doc, data}` (the bytes, a copy
//! transferred), `{op: "render", id, doc, page, scale}`, `{op: "close", doc}`;
//! worker → page: `{ready: true}` once it listens, `{op: "opened", doc,
//! pages, title}` (`pages`: width, height of each page in points) or `{op:
//! "opened", doc, error}`, `{op: "rendered", id, width, height, rgba}` (RGBA
//! transferred) or `{op: "rendered", id, error}`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use futures::channel::oneshot;
use js_sys::{Array, Float32Array, Object, Uint8Array, Uint8ClampedArray};
use oxideviewer_core::pdf::{PageSize, PdfFile};
use wasm_bindgen::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent, Worker, WorkerOptions, WorkerType};

use crate::decode_worker::{WorkerFiles, bootstrap_url_of, compile_module_of, get, number, set};

const PDF_WORKER: WorkerFiles = WorkerFiles {
    script: "pdf_worker.js",
    wasm: "pdf_worker_bg.wasm",
    version_meta: "meta[name=pdf-worker-version]",
};

/// Workers replaced after a crash before PDFs are given up.
pub const MAX_RESTARTS: u32 = 3;
/// Why a PDF is not drawn when no worker runs.
pub const UNAVAILABLE: &str = "rendu PDF indisponible (le worker de rendu ne démarre pas)";

/// What a PDF holds once parsed.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLayout {
    pub pages: Vec<PageSize>,
    /// Title of the document information dictionary.
    pub title: Option<String>,
}

/// A rendered page, its pixels kept as a JS array (drawn as they are).
#[derive(Debug, Clone)]
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Uint8ClampedArray,
}

impl PageImage {
    /// The pixels as `ImageData`, to put on a canvas.
    pub fn image_data(&self) -> Option<web_sys::ImageData> {
        web_sys::ImageData::new_with_js_u8_clamped_array_and_sh(&self.rgba, self.width, self.height)
            .ok()
    }
}

/// `pages` as the flat list of a message: width, height of each.
fn pages_to_floats(pages: &[PageSize]) -> Vec<f32> {
    pages.iter().flat_map(|p| [p.width, p.height]).collect()
}

/// Pages of a flat list of sizes; `None` when it is not one (odd length, a
/// size that is not positive and finite).
fn pages_from_floats(floats: &[f32]) -> Option<Vec<PageSize>> {
    let (pairs, rest) = floats.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|&[width, height]| {
            (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
                .then_some(PageSize { width, height })
        })
        .collect()
}

// --- Worker side ----------------------------------------------------------

thread_local! {
    /// PDFs opened in this worker.
    static FILES: RefCell<HashMap<u32, PdfFile>> = RefCell::new(HashMap::new());
}

fn open_here(doc: u32, data: &[u8]) -> Result<PdfLayout, String> {
    let file = PdfFile::open(data).map_err(|e| e.to_string())?;
    let layout = PdfLayout {
        pages: file.page_sizes(),
        title: file.title(),
    };
    FILES.with_borrow_mut(|files| files.insert(doc, file));
    Ok(layout)
}

fn render_here(doc: u32, page: usize, scale: f32) -> Result<(u32, u32, Vec<u8>), String> {
    FILES.with_borrow(|files| {
        let file = files
            .get(&doc)
            .ok_or_else(|| "document PDF inconnu".to_owned())?;
        let page = file.render(page, scale).map_err(|e| e.to_string())?;
        Ok((page.width, page.height, page.rgba))
    })
}

fn close_here(doc: u32) {
    FILES.with_borrow_mut(|files| files.remove(&doc));
}

/// Entry point of the worker binary: answers the page's messages one at a
/// time and says when it listens (messages sent before would be lost).
pub fn run_worker() {
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let reply = scope.clone();
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let data = event.data();
        let Some(doc) = number(&data, "doc").map(|d| d as u32) else {
            return;
        };
        match get(&data, "op").as_string().as_deref() {
            Some("open") => {
                let bytes = get(&data, "data")
                    .dyn_into::<Uint8Array>()
                    .map(|a| a.to_vec())
                    .unwrap_or_default();
                let msg = Object::new();
                set(&msg, "op", "opened");
                set(&msg, "doc", doc);
                match open_here(doc, &bytes) {
                    Ok(layout) => {
                        let pages = Float32Array::from(&pages_to_floats(&layout.pages)[..]);
                        set(&msg, "pages", pages);
                        if let Some(title) = layout.title {
                            set(&msg, "title", title);
                        }
                    }
                    Err(e) => set(&msg, "error", e),
                }
                let _ = reply.post_message(&msg);
            }
            Some("render") => {
                let msg = Object::new();
                set(&msg, "op", "rendered");
                set(&msg, "id", get(&data, "id"));
                let page = number(&data, "page").unwrap_or(0.0).max(0.0) as usize;
                let scale = number(&data, "scale").unwrap_or(1.0) as f32;
                match render_here(doc, page, scale) {
                    Ok((width, height, rgba)) => {
                        let array = Uint8ClampedArray::from(&rgba[..]);
                        drop(rgba);
                        set(&msg, "width", width);
                        set(&msg, "height", height);
                        set(&msg, "rgba", array.clone());
                        let _ =
                            reply.post_message_with_transfer(&msg, &Array::of1(&array.buffer()));
                    }
                    Err(e) => {
                        set(&msg, "error", e);
                        let _ = reply.post_message(&msg);
                    }
                }
            }
            Some("close") => close_here(doc),
            _ => {}
        }
    });
    scope.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let ready = Object::new();
    set(&ready, "ready", true);
    let _ = scope.post_message(&ready);
}

// --- Page side --------------------------------------------------------------

type OpenReply = Result<PdfLayout, String>;
type RenderReply = Result<PageImage, String>;
/// Handlers of the worker's messages and errors, kept while it runs.
type Handlers = (
    Closure<dyn FnMut(MessageEvent)>,
    Closure<dyn FnMut(JsValue)>,
);

/// The page's side of the worker.
#[derive(Default)]
struct State {
    worker: Option<Worker>,
    /// Bumped with each worker: events of a replaced one are ignored.
    serial: u32,
    ready: bool,
    /// Messages for the worker until it is ready, with what they transfer.
    queue: Vec<(Object, Array)>,
    /// The worker module, compiled once.
    module: Option<JsValue>,
    compiling: bool,
    restarts: u32,
    /// No worker (cannot start, or crashed too often): PDFs are not drawn.
    broken: bool,
    next_doc: u32,
    next_id: u32,
    /// Bytes of each open PDF, to reopen it in a new worker.
    docs: HashMap<u32, Rc<Vec<u8>>>,
    /// PDFs opened in the current worker.
    opened: HashSet<u32>,
    open_waiting: HashMap<u32, Vec<oneshot::Sender<OpenReply>>>,
    render_waiting: HashMap<u32, oneshot::Sender<RenderReply>>,
    handlers: Option<Handlers>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// `worker` while PDFs can be drawn, `none` once given up; for the tests.
pub fn renderer_in_use() -> &'static str {
    if STATE.with_borrow(|s| s.broken) {
        "none"
    } else {
        "worker"
    }
}

/// Fails every request waiting for the worker.
fn fail_waiting(state: &mut State, why: &str) {
    for (_, senders) in state.open_waiting.drain() {
        for sender in senders {
            let _ = sender.send(Err(why.to_owned()));
        }
    }
    for (_, sender) in state.render_waiting.drain() {
        let _ = sender.send(Err(why.to_owned()));
    }
}

/// The worker died: its waiting requests fail, the next one starts another
/// (or the main thread takes over).
fn worker_failed(serial: u32) {
    STATE.with_borrow_mut(|state| {
        if state.serial != serial {
            return;
        }
        if let Some(worker) = state.worker.take() {
            worker.terminate();
        }
        state.ready = false;
        state.queue.clear();
        state.opened.clear();
        state.handlers = None;
        state.restarts += 1;
        if state.restarts > MAX_RESTARTS {
            state.broken = true;
        }
        fail_waiting(state, "le rendu du PDF s'est interrompu");
    });
}

fn on_worker_message(serial: u32, data: JsValue) {
    STATE.with_borrow_mut(|state| {
        if state.serial != serial {
            return;
        }
        if get(&data, "ready").as_bool() == Some(true) {
            state.ready = true;
            if let Some(worker) = &state.worker {
                for (msg, transfer) in state.queue.drain(..) {
                    let _ = worker.post_message_with_transfer(&msg, &transfer);
                }
            }
            return;
        }
        match get(&data, "op").as_string().as_deref() {
            Some("opened") => {
                let Some(doc) = number(&data, "doc").map(|d| d as u32) else {
                    return;
                };
                let reply = match get(&data, "error").as_string() {
                    Some(e) => {
                        state.opened.remove(&doc);
                        Err(e)
                    }
                    None => get(&data, "pages")
                        .dyn_into::<Float32Array>()
                        .ok()
                        .and_then(|a| pages_from_floats(&a.to_vec()))
                        .map(|pages| PdfLayout {
                            pages,
                            title: get(&data, "title").as_string(),
                        })
                        .ok_or_else(|| "réponse du rendu PDF illisible".to_owned()),
                };
                for sender in state.open_waiting.remove(&doc).unwrap_or_default() {
                    let _ = sender.send(reply.clone());
                }
            }
            Some("rendered") => {
                let Some(id) = number(&data, "id").map(|d| d as u32) else {
                    return;
                };
                let Some(sender) = state.render_waiting.remove(&id) else {
                    return;
                };
                let reply = match get(&data, "error").as_string() {
                    Some(e) => Err(e),
                    None => match (
                        number(&data, "width"),
                        number(&data, "height"),
                        get(&data, "rgba").dyn_into::<Uint8ClampedArray>(),
                    ) {
                        (Some(w), Some(h), Ok(rgba))
                            if f64::from(rgba.length()) == w * h * 4.0 && w >= 1.0 && h >= 1.0 =>
                        {
                            Ok(PageImage {
                                width: w as u32,
                                height: h as u32,
                                rgba,
                            })
                        }
                        _ => Err("page rendue illisible".to_owned()),
                    },
                };
                let _ = sender.send(reply);
            }
            _ => {}
        }
    });
}

/// Starts a worker if none runs; `false` when the main thread must draw.
fn ensure_worker() -> bool {
    let (start, module) =
        STATE.with_borrow(|s| (!s.broken && s.worker.is_none(), s.module.clone()));
    if STATE.with_borrow(|s| s.broken) {
        return false;
    }
    if !start {
        return true;
    }
    let Some(script_url) = bootstrap_url_of(&PDF_WORKER) else {
        STATE.with_borrow_mut(|s| s.broken = true);
        return false;
    };
    let options = WorkerOptions::new();
    options.set_type(WorkerType::Classic);
    let Ok(worker) = Worker::new_with_options(&script_url, &options) else {
        STATE.with_borrow_mut(|s| s.broken = true);
        return false;
    };
    let serial = STATE.with_borrow_mut(|s| {
        s.serial += 1;
        s.serial
    });
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        on_worker_message(serial, event.data());
    });
    let on_error = Closure::<dyn FnMut(JsValue)>::new(move |_: JsValue| worker_failed(serial));
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    STATE.with_borrow_mut(|s| {
        s.worker = Some(worker.clone());
        s.ready = false;
        s.handlers = Some((on_message, on_error));
    });
    match module {
        Some(module) => {
            let _ = worker.post_message(&module);
        }
        None => compile_and_send(),
    }
    true
}

/// Compiles the module (once) and sends it to the current worker.
fn compile_and_send() {
    if STATE.with_borrow(|s| s.compiling) {
        return;
    }
    STATE.with_borrow_mut(|s| s.compiling = true);
    wasm_bindgen_futures::spawn_local(async {
        let compiled = compile_module_of(&PDF_WORKER).await;
        STATE.with_borrow_mut(|s| {
            s.compiling = false;
            match compiled {
                Ok(module) => {
                    if let Some(worker) = &s.worker {
                        let _ = worker.post_message(&module);
                    }
                    s.module = Some(module);
                }
                Err(e) => {
                    leptos::logging::warn!(
                        "module de rendu PDF non compilé ({e:?}) : rendu sur le thread principal"
                    );
                    if let Some(worker) = s.worker.take() {
                        worker.terminate();
                    }
                    s.broken = true;
                    fail_waiting(s, "rendu PDF indisponible");
                }
            }
        });
    });
}

/// Posts `msg` to the worker, or queues it until the worker listens.
fn post(state: &mut State, msg: Object, transfer: Array) {
    match (&state.worker, state.ready) {
        (Some(worker), true) => {
            let _ = worker.post_message_with_transfer(&msg, &transfer);
        }
        _ => state.queue.push((msg, transfer)),
    }
}

/// Asks the worker to open `doc` (a copy of its bytes) if it has not yet.
fn open_in_worker(state: &mut State, doc: u32) {
    if state.opened.contains(&doc) {
        return;
    }
    let Some(bytes) = state.docs.get(&doc).cloned() else {
        return;
    };
    let data = Uint8Array::from(&bytes[..]);
    let msg = Object::new();
    set(&msg, "op", "open");
    set(&msg, "doc", doc);
    set(&msg, "data", data.clone());
    post(state, msg, Array::of1(&data.buffer()));
    state.opened.insert(doc);
}

/// A PDF open for drawing; closed when dropped.
pub struct PdfDoc {
    doc: u32,
}

impl Drop for PdfDoc {
    fn drop(&mut self) {
        let doc = self.doc;
        let _ = STATE.try_with(|state| {
            let mut state = state.borrow_mut();
            state.docs.remove(&doc);
            if state.opened.remove(&doc) {
                let msg = Object::new();
                set(&msg, "op", "close");
                set(&msg, "doc", doc);
                post(&mut state, msg, Array::new());
            }
        });
    }
}

/// Parses `data` in the worker: its pages and title.
pub async fn open_pdf(data: Rc<Vec<u8>>) -> Result<(PdfDoc, PdfLayout), String> {
    let doc = STATE.with_borrow_mut(|s| {
        s.next_doc += 1;
        s.docs.insert(s.next_doc, data.clone());
        s.next_doc
    });
    let handle = PdfDoc { doc };
    for _ in 0..=MAX_RESTARTS {
        if !ensure_worker() {
            break;
        }
        let (sender, receiver) = oneshot::channel();
        STATE.with_borrow_mut(|s| {
            s.open_waiting.entry(doc).or_default().push(sender);
            open_in_worker(s, doc);
        });
        match receiver.await {
            Ok(Ok(layout)) => return Ok((handle, layout)),
            // The PDF itself is at fault: no other worker would do better.
            Ok(Err(e)) if STATE.with_borrow(|s| s.worker.is_some()) => return Err(e),
            // The worker died: try another.
            _ => continue,
        }
    }
    Err(UNAVAILABLE.to_owned())
}

impl PdfDoc {
    /// Page `page` (0-based) at `scale` pixels per point.
    pub async fn render(&self, page: usize, scale: f32) -> Result<PageImage, String> {
        let doc = self.doc;
        if !ensure_worker() {
            return Err(UNAVAILABLE.to_owned());
        }
        {
            let (sender, receiver) = oneshot::channel();
            STATE.with_borrow_mut(|s| {
                s.next_id += 1;
                let id = s.next_id;
                s.render_waiting.insert(id, sender);
                open_in_worker(s, doc);
                let msg = Object::new();
                set(&msg, "op", "render");
                set(&msg, "id", id);
                set(&msg, "doc", doc);
                set(&msg, "page", page as u32);
                set(&msg, "scale", scale);
                post(s, msg, Array::new());
            });
            receiver
                .await
                .unwrap_or_else(|_| Err("le rendu du PDF s'est interrompu".to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_sizes_survive_their_trip_through_a_message() {
        let pages = vec![
            PageSize {
                width: 595.0,
                height: 842.0,
            },
            PageSize {
                width: 842.0,
                height: 595.0,
            },
        ];
        assert_eq!(pages_from_floats(&pages_to_floats(&pages)), Some(pages));
        assert_eq!(pages_from_floats(&[1.0]), None);
        assert_eq!(pages_from_floats(&[1.0, 0.0]), None);
        assert_eq!(pages_from_floats(&[f32::NAN, 1.0]), None);
        assert_eq!(pages_from_floats(&[]), Some(Vec::new()));
    }

    #[test]
    fn a_pdf_opens_renders_and_closes_in_the_worker_functions() {
        let pdf = oxideviewer_core::pdf::simple_pdf("T", &["0 0 1 rg 0 0 595 842 re f".into()]);
        let layout = open_here(77, &pdf).unwrap();
        assert_eq!(layout.pages.len(), 1);
        assert_eq!(layout.title.as_deref(), Some("T"));
        let (w, h, rgba) = render_here(77, 0, 0.1).unwrap();
        assert_eq!((w, h), (59, 84));
        assert_eq!(&rgba[..4], &[0, 0, 255, 255]);
        close_here(77);
        assert!(render_here(77, 0, 0.1).is_err());
    }
}
