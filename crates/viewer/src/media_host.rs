//! The media cells (waveforms and videos, BF-13) as the app's module sees
//! them: an element the media cells' module (`media_cell`, binary
//! `src/bin/media_cell.rs`) mounts its cell in, the series fetched (and a
//! waveform decoded) for it, and its keys. The ECG paper, the stacked
//! channels, the audio player and the video player are not linked in the
//! app's module, which every session loads: the module is loaded the first
//! time a study holds a waveform or a video series ([`preload`]), its glue
//! by a `<script>` (same origin, as the CSP wants) then its wasm, both
//! versioned by `<meta name="media-cell-version">`
//! (`hooks/worker-version.sh`, which also gives the glue's init function to
//! `window.oxideviewerMediaCellInit`). The protocol is `media_cell`'s.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures::FutureExt;
use futures::future::{LocalBoxFuture, Shared};
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array, Uint32Array};
use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::waveform::is_waveform_class;
use oxideviewer_dicomweb::{DicomWebClient, DicomWebError};
use send_wrapper::SendWrapper;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::future_to_promise;

use crate::components::video_viewport::VideoKeys;
use crate::data::SeriesStore;
use crate::decode_worker::{WorkerFiles, decode_waveform_message, set};
use crate::i18n::{lang, tr, trf};
use crate::media_cell::API_GLOBAL;
use crate::sr_documents::{SrInstance, order_instances, with_retries};
use crate::video::VideoKey;

const MEDIA_CELL: WorkerFiles = WorkerFiles {
    script: "media_cell.js",
    wasm: "media_cell_bg.wasm",
    version_meta: "meta[name=media-cell-version]",
};
/// Global the build hook gives the glue's init function to.
const INIT_GLOBAL: &str = "oxideviewerMediaCellInit";

type Loading = Shared<LocalBoxFuture<'static, Result<JsValue, String>>>;

thread_local! {
    static MODULE: RefCell<Option<Loading>> = const { RefCell::new(None) };
    static NEXT_WORKSPACE: Cell<u32> = const { Cell::new(0) };
}

fn unavailable() -> String {
    tr("le module des courbes et vidéos ne se charge pas").to_owned()
}

/// Loads the module (`page_module`).
async fn load() -> Result<JsValue, String> {
    crate::page_module::load(&MEDIA_CELL, INIT_GLOBAL, API_GLOBAL, unavailable).await
}

/// The module's functions, loading it the first time (again after a
/// failure).
pub async fn module() -> Result<JsValue, String> {
    let loading = MODULE.with_borrow_mut(|m| {
        m.get_or_insert_with(|| load().boxed_local().shared())
            .clone()
    });
    let result = loading.await;
    if result.is_err() {
        MODULE.with_borrow_mut(|m| *m = None);
    }
    result
}

/// The module's functions once loaded.
fn ready() -> Option<JsValue> {
    MODULE.with_borrow(|m| m.as_ref().and_then(|l| l.peek().cloned()?.ok()))
}

/// Starts loading the module (the study holds a waveform series, or a
/// series card found videos).
pub fn preload() {
    leptos::task::spawn_local(async {
        let _ = module().await;
    });
}

/// Calls the module's function `name`.
fn call(api: &JsValue, name: &str, args: &[JsValue]) -> JsValue {
    let Some(f) = Reflect::get(api, &name.into())
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok())
    else {
        return JsValue::UNDEFINED;
    };
    f.apply(&JsValue::NULL, &args.iter().collect::<Array>())
        .unwrap_or(JsValue::UNDEFINED)
}

/// The waveform cells of a workspace: their series and views live in the
/// module, under this workspace's number, until it goes.
#[derive(Clone, Copy)]
pub struct WaveformCells {
    workspace: u32,
}

impl WaveformCells {
    /// To be called by the workspace: its cleanup forgets its series.
    pub fn new() -> WaveformCells {
        let workspace = NEXT_WORKSPACE.with(|n| {
            n.set(n.get() + 1);
            n.get()
        });
        on_cleanup(move || {
            if let Some(api) = ready() {
                call(&api, "reset", &[workspace.into()]);
            }
        });
        WaveformCells { workspace }
    }

    /// A key pressed while cell `cell` is active: whether its waveform cell
    /// took it.
    pub fn key(&self, cell: usize, key: &str, shift: bool) -> bool {
        ready().is_some_and(|api| {
            call(
                &api,
                "key",
                &[
                    self.workspace.into(),
                    (cell as u32).into(),
                    key.into(),
                    shift.into(),
                ],
            )
            .is_truthy()
        })
    }
}

impl Default for WaveformCells {
    fn default() -> Self {
        WaveformCells::new()
    }
}

/// An instance as the module reads it (`media_cell::instance_from_js`).
fn instance_to_js(instance: &SrInstance) -> JsValue {
    let number = instance
        .instance_number
        .map_or(JsValue::NULL, |n| JsValue::from_f64(f64::from(n)));
    Array::of4(
        &instance.sop_uid.as_str().into(),
        &instance.content_date.as_str().into(),
        &instance.content_time.as_str().into(),
        &number,
    )
    .into()
}

/// The instances of a waveform storage class among `metas`; all of them
/// when none is (a class the core does not know is still tried).
fn waveform_instances(metas: Vec<InstanceMeta>) -> Vec<InstanceMeta> {
    let is_waveform = |m: &InstanceMeta| is_waveform_class(m.sop_class_uid.trim_end_matches('\0'));
    if metas.iter().any(is_waveform) {
        metas.into_iter().filter(is_waveform).collect()
    } else {
        metas
    }
}

/// How the module gets series `series_uid`: its instances, newest first,
/// and each instance decoded by the decoding worker.
fn source(client: DicomWebClient, study_uid: String, series_uid: String) -> Object {
    let source = Object::new();
    let instances = {
        let (client, study_uid, series_uid) =
            (client.clone(), study_uid.clone(), series_uid.clone());
        Closure::<dyn Fn() -> Promise>::new(move || {
            let (client, study_uid, series_uid) =
                (client.clone(), study_uid.clone(), series_uid.clone());
            future_to_promise(async move {
                let metas = with_retries(|| client.series_metadata(&study_uid, &series_uid))
                    .await
                    .map_err(|e| JsValue::from_str(&e.to_string()))?;
                // A picture of the tracing beside it is no waveform.
                let metas = waveform_instances(metas);
                let list: Array = order_instances(&metas).iter().map(instance_to_js).collect();
                Ok(list.into())
            })
        })
    };
    let document = Closure::<dyn Fn(String) -> Promise>::new(move |sop: String| {
        let (client, study_uid, series_uid) =
            (client.clone(), study_uid.clone(), series_uid.clone());
        future_to_promise(async move {
            let bytes = with_retries(|| client.retrieve_instance(&study_uid, &series_uid, &sop))
                .await
                .map_err(|e| JsValue::from_str(&e.to_string()))?;
            decode_waveform_message(bytes)
                .await
                .map_err(|e| JsValue::from_str(&e))
        })
    });
    set(&source, "instances", instances.into_js_value());
    set(&source, "document", document.into_js_value());
    source
}

/// Where the module stands for one cell.
#[derive(Clone, PartialEq)]
enum Phase {
    Loading,
    Mounted,
    Failed(String),
}

/// The module's cell mounted in an element of the app: its handle once
/// mounted.
type Handle = Rc<RefCell<Option<(JsValue, u32)>>>;

/// Mounts the module's cell by `function` (`mountWaveform`, `mountVideo`)
/// with `props` in `node` once the module is loaded; unmounted with the
/// calling component. The module follows the app's language.
fn mount_media(
    node: NodeRef<html::Div>,
    function: &'static str,
    props: impl FnOnce() -> Object + 'static,
) -> (RwSignal<Phase>, SendWrapper<Handle>) {
    let phase = RwSignal::new(Phase::Loading);
    // `alive` keeps a module that loads after the cell went from mounting it.
    let alive = Rc::new(Cell::new(true));
    let handle: Handle = Rc::new(RefCell::new(None));
    let props = SendWrapper::new(RefCell::new(Some(props)));
    let shared = SendWrapper::new((alive.clone(), handle.clone()));
    Effect::new(move |_| {
        let Some(el) = node.get() else { return };
        let Some(props) = props.borrow_mut().take() else {
            return;
        };
        let props = props();
        let (alive, handle) = (*shared).clone();
        leptos::task::spawn_local(async move {
            match module().await {
                Ok(api) if alive.get() => {
                    set(&props, "lang", lang().code());
                    match call(&api, function, &[el.into(), props.into()]).as_f64() {
                        Some(h) if h > 0.0 => {
                            *handle.borrow_mut() = Some((api, h as u32));
                            phase.try_set(Phase::Mounted);
                        }
                        _ => {
                            phase.try_set(Phase::Failed(unavailable()));
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    phase.try_set(Phase::Failed(e));
                }
            }
        });
    });
    Effect::new(move |_| {
        let code = lang().code();
        if let Some(api) = ready() {
            call(&api, "setLang", &[code.into()]);
        }
    });
    let gone = SendWrapper::new((alive, handle.clone()));
    on_cleanup(move || {
        let (alive, handle) = &*gone;
        alive.set(false);
        if let Some((api, h)) = handle.borrow_mut().take() {
            call(&api, "unmount", &[h.into()]);
        }
    });
    (phase, SendWrapper::new(handle))
}

/// What the app shows while the module loads, or why it failed.
fn phase_view(
    phase: RwSignal<Phase>,
    loading: &'static str,
    loading_id: &'static str,
    failed: &'static str,
    failed_id: &'static str,
) -> impl IntoView {
    move || {
        match phase.get() {
        Phase::Loading => Some(
            view! { <p class="doc-state" data-testid=loading_id>{tr(loading)}</p> }.into_any(),
        ),
        Phase::Mounted => None,
        Phase::Failed(e) => Some(
            view! { <p class="doc-state error" data-testid=failed_id>{trf(failed, &[("e", e)])}</p> }
                .into_any(),
        ),
    }
    }
}

/// Grid cell showing a waveform series: the module's cell, mounted once
/// the module is loaded.
#[component]
pub fn WaveformCell(
    cells: WaveformCells,
    client: DicomWebClient,
    study_uid: String,
    series_uid: String,
    /// Series description, the file name of a download.
    series_description: String,
    index: usize,
    /// The waveform can be saved as a file (`allowDownload`).
    allow_download: bool,
    debug: bool,
) -> impl IntoView {
    let node = NodeRef::<html::Div>::new();
    let (phase, _) = mount_media(node, "mountWaveform", move || {
        let props = Object::new();
        set(&props, "workspace", cells.workspace);
        set(&props, "index", index as u32);
        set(&props, "seriesUid", series_uid.as_str());
        set(&props, "description", series_description.as_str());
        set(&props, "allowDownload", allow_download);
        set(&props, "debug", debug);
        set(
            &props,
            "source",
            source(client, study_uid, series_uid.clone()),
        );
        props
    });
    view! {
        <div class="media-host waveform-host">
            {phase_view(
                phase,
                "Chargement de la courbe…",
                "waveform-loading",
                "Courbe illisible : {e}",
                "waveform-error",
            )}
            <div class="media-mount" node_ref=node></div>
        </div>
    }
}

/// A rejection of a video request: `[message, tooLarge]` (`video_load`).
fn video_rejection(e: DicomWebError) -> JsValue {
    let too_large = matches!(e, DicomWebError::TooLarge { .. });
    Array::of2(&e.to_string().into(), &too_large.into()).into()
}

/// Calls `on_progress(received, total | null)`.
fn progress_to(on_progress: Function) -> impl FnMut(u64, Option<u64>) {
    move |received, total| {
        let total = total.map_or(JsValue::NULL, |t| JsValue::from_f64(t as f64));
        let _ = on_progress.call2(&JsValue::NULL, &JsValue::from_f64(received as f64), &total);
    }
}

/// How the module fetches the videos of study `study_uid`
/// (`video_load::VideoFetch`).
fn video_source(client: DicomWebClient, study_uid: String) -> Object {
    let source = Object::new();
    let bulk = {
        let client = client.clone();
        Closure::<dyn Fn(String, f64, Function) -> Promise>::new(
            move |uri: String, max: f64, on_progress: Function| {
                let client = client.clone();
                future_to_promise(async move {
                    let mut progress = progress_to(on_progress);
                    let parts = client
                        .retrieve_bulk_parts(&uri, max as u64, &mut progress)
                        .await
                        .map_err(video_rejection)?;
                    // The parts end to end in one array: it goes on to the
                    // worker as it is.
                    let total: usize = parts.iter().map(Vec::len).sum();
                    let bytes = Uint8Array::new_with_length(total as u32);
                    let mut at = 0u32;
                    let mut lengths = Vec::with_capacity(parts.len());
                    for part in &parts {
                        let len = part.len() as u32;
                        bytes.subarray(at, at + len).copy_from(part);
                        at += len;
                        lengths.push(len);
                    }
                    let reply = Object::new();
                    set(&reply, "bytes", bytes);
                    set(&reply, "lengths", Uint32Array::from(lengths.as_slice()));
                    Ok(reply.into())
                })
            },
        )
    };
    let part10 = {
        let (client, study_uid) = (client.clone(), study_uid.clone());
        Closure::<dyn Fn(String, String, f64, Function) -> Promise>::new(
            move |series_uid: String, sop_uid: String, max: f64, on_progress: Function| {
                let (client, study_uid) = (client.clone(), study_uid.clone());
                future_to_promise(async move {
                    let mut progress = progress_to(on_progress);
                    let file = client
                        .retrieve_instance_capped(
                            &study_uid,
                            &series_uid,
                            &sop_uid,
                            max as u64,
                            &mut progress,
                        )
                        .await
                        .map_err(video_rejection)?;
                    Ok(Uint8Array::from(file.as_slice()).into())
                })
            },
        )
    };
    let frame = Closure::<dyn Fn(String, String) -> Promise>::new(
        move |series_uid: String, sop_uid: String| {
            let (client, study_uid) = (client.clone(), study_uid.clone());
            future_to_promise(async move {
                let mut frames = client
                    .retrieve_encoded_frames(&study_uid, &series_uid, &sop_uid, &[1], true)
                    .await
                    .map_err(video_rejection)?;
                if frames.is_empty() {
                    return Ok(JsValue::NULL);
                }
                let frame = frames.swap_remove(0);
                let syntax = frame
                    .transfer_syntax
                    .as_deref()
                    .map_or(JsValue::NULL, JsValue::from_str);
                Ok(Array::of2(&Uint8Array::from(frame.data.as_slice()).into(), &syntax).into())
            })
        },
    );
    let worker_module = Closure::<dyn Fn() -> Promise>::new(|| {
        future_to_promise(async {
            crate::decode_worker::worker_module().await.ok_or_else(|| {
                Array::of2(
                    &"le worker de décodage n'a pas pu indexer la vidéo".into(),
                    &false.into(),
                )
                .into()
            })
        })
    });
    set(&source, "bulk", bulk.into_js_value());
    set(&source, "part10", part10.into_js_value());
    set(&source, "frame", frame.into_js_value());
    set(&source, "workerModule", worker_module.into_js_value());
    source
}

/// The DICOM JSON of each video instance of `store`, as the module reads
/// them.
fn videos_to_js(videos: &[String]) -> JsValue {
    videos
        .iter()
        .map(|v| JsValue::from_str(v))
        .collect::<Array>()
        .into()
}

/// Grid cell of a video (the videos of a video series, or those a mixed
/// series sets apart): the module's cell, mounted once the module is
/// loaded; the workspace's keys go to it through `keys`.
#[component]
pub fn VideoCell(
    store: SeriesStore,
    index: usize,
    /// The cell shows the videos a mixed series sets apart (`video:`).
    apart: bool,
    series_description: String,
    allow_download: bool,
    debug: bool,
    keys: VideoKeys,
) -> impl IntoView {
    let client = expect_context::<DicomWebClient>();
    let study_uid = store.study_uid().to_owned();
    // The videos of the series, once its metadata is in.
    let videos = Memo::new(move |_| {
        let _ = store.stack();
        store
            .videos()
            .iter()
            .map(|m| m.raw.to_json_string())
            .collect::<Vec<_>>()
    });
    let node = NodeRef::<html::Div>::new();
    let (phase, handle) = mount_media(node, "mountVideo", move || {
        let props = Object::new();
        set(&props, "index", index as u32);
        set(&props, "apart", apart);
        set(&props, "description", series_description.as_str());
        set(&props, "allowDownload", allow_download);
        set(&props, "debug", debug);
        set(&props, "videos", videos.with_untracked(|v| videos_to_js(v)));
        set(&props, "source", video_source(client, study_uid));
        props
    });
    {
        let handle = handle.clone();
        // Again once mounted: the metadata may have come while the module
        // loaded.
        Effect::new(move |_| {
            let list = videos.with(|v| videos_to_js(v));
            if phase.get() != Phase::Mounted {
                return;
            }
            if let Some((api, h)) = handle.borrow().as_ref() {
                call(api, "setVideos", &[(*h).into(), list]);
            }
        });
    }
    let on_key = Callback::new(move |key: VideoKey| {
        if let Some((api, h)) = handle.borrow().as_ref() {
            call(api, "videoKey", &[(*h).into(), key.code().into()]);
        }
    });
    let token = keys.take(index, on_key);
    on_cleanup(move || keys.release(index, token));
    view! {
        <div class="media-host video-host">
            {phase_view(
                phase,
                "Chargement de la vidéo…",
                "video-loading",
                "Vidéo illisible : {e}",
                "video-module-error",
            )}
            <div class="media-mount" node_ref=node></div>
        </div>
    }
}
